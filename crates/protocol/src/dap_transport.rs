//! Pluggable byte-stream transport and bidirectional host <-> remote POSIX
//! source-path sandboxing for the Debug Adapter Protocol (DAP).
//!
//! Enables `devet-protocol::dap::Client` to drive remote debug adapters over
//! SSH channels, UNIX/TCP sockets, or in-memory test pipes without spawning a
//! local OS child process or exposing local host paths outside `client_root`.
use super::{ConsoleEntry, FunctionPoint, Launch, PointSettings, RunTarget, SessionPreferences};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// Lifecycle hook for an external or local debug-adapter transport.
pub trait DapTransportControl: Send {
    /// Poll whether the underlying adapter transport or process has exited.
    /// - `None`: still running
    /// - `Some(Ok(true))`: exited cleanly (exit code 0 / clean channel close)
    /// - `Some(Ok(false))`: exited with a non-zero status
    /// - `Some(Err(msg))`: transport failure description
    fn poll_exit(&mut self) -> Option<Result<bool, String>> {
        None
    }

    /// True only when the debuggee runs on the same OS host as this client,
    /// permitting local OS process-synchronization handles.
    fn is_local_process(&self) -> bool {
        false
    }

    /// Finalize or terminate the transport when the DAP worker shuts down.
    /// `attached` is `true` for attach sessions (where a local debuggee must not be killed).
    fn finish(&mut self, _attached: bool) {}
}

struct NoopDapControl;
impl DapTransportControl for NoopDapControl {}

/// Byte-stream connection to a local or remote DAP adapter.
pub struct DapConnection {
    pub(super) reader: Box<dyn BufRead + Send>,
    pub(super) writer: Box<dyn Write + Send>,
    pub(super) stderr: Option<Box<dyn io::Read + Send>>,
    pub(super) control: Box<dyn DapTransportControl>,
}

impl DapConnection {
    /// Wrap arbitrary `Read` and `Write` byte streams (such as an SSH channel,
    /// forwarded socket, or in-memory pipe).
    pub fn streams(
        reader: impl io::Read + Send + 'static,
        writer: impl Write + Send + 'static,
    ) -> Self {
        Self {
            reader: Box::new(BufReader::new(reader)),
            writer: Box::new(writer),
            stderr: None,
            control: Box::new(NoopDapControl),
        }
    }

    /// Attach an optional out-of-band stderr byte stream forwarded to the debug console.
    pub fn with_stderr(mut self, stderr: impl io::Read + Send + 'static) -> Self {
        self.stderr = Some(Box::new(stderr));
        self
    }

    /// Attach a custom transport lifecycle controller.
    pub fn with_control(mut self, control: impl DapTransportControl + 'static) -> Self {
        self.control = Box::new(control);
        self
    }
}

/// Normalize an absolute POSIX directory path (`"/"` or `"/srv/workspace"`),
/// rejecting backslashes, `.` / `..` segments, empty internal segments, and control chars.
pub fn normalize_remote_posix_root(input: &str) -> Result<String, String> {
    if input.is_empty()
        || !input.starts_with('/')
        || input.contains('\\')
        || input.chars().any(char::is_control)
    {
        return Err(format!("Invalid remote POSIX root: {input}"));
    }
    if input == "/" {
        return Ok("/".into());
    }
    let trimmed = input.strip_suffix('/').unwrap_or(input);
    let mut parts = Vec::new();
    for seg in trimmed[1..].split('/') {
        if seg.is_empty() || matches!(seg, "." | "..") {
            return Err(format!("Invalid remote POSIX root: {input}"));
        }
        parts.push(seg);
    }
    Ok(format!("/{}", parts.join("/")))
}

fn normalize_remote_posix_file(input: &str) -> Option<String> {
    if input.is_empty()
        || input.len() > 4096
        || !input.starts_with('/')
        || input.ends_with('/')
        || input.contains('\\')
        || input.chars().any(char::is_control)
    {
        return None;
    }
    let mut parts = Vec::new();
    for seg in input[1..].split('/') {
        if seg.is_empty() || matches!(seg, "." | "..") {
            return None;
        }
        parts.push(seg);
    }
    (!parts.is_empty()).then(|| format!("/{}", parts.join("/")))
}

#[cfg(windows)]
fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (upper.len() == 4
        && (upper.starts_with("COM") || upper.starts_with("LPT"))
        && matches!(upper.as_bytes()[3], b'1'..=b'9'))
        || matches!(
            stem,
            "COM\u{00b9}"
                | "COM\u{00b2}"
                | "COM\u{00b3}"
                | "LPT\u{00b9}"
                | "LPT\u{00b2}"
                | "LPT\u{00b3}"
        )
}

fn is_safe_host_segment(seg: &str) -> bool {
    if seg.is_empty()
        || matches!(seg, "." | "..")
        || seg.contains(['/', '\\', ':'])
        || seg.chars().any(char::is_control)
    {
        return false;
    }
    #[cfg(windows)]
    {
        if seg.ends_with(['.', ' '])
            || seg
                .chars()
                .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return false;
        }
        let stem = seg.split('.').next().unwrap_or(seg).trim_end_matches(' ');
        if is_windows_reserved_stem(stem) {
            return false;
        }
    }
    let mut comps = Path::new(seg).components();
    matches!(comps.next(), Some(Component::Normal(os)) if os.to_str() == Some(seg))
        && comps.next().is_none()
}

/// Bidirectional source-path translator between client workspace `PathBuf`s and
/// the debug adapter's filesystem namespace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DapPathMapper {
    /// Local host session: paths pass through unchanged.
    #[default]
    Identity,
    /// Remote POSIX session: translates `<client_root>/<rel>` <-> `<remote_root>/<rel>`,
    /// scrubbing outbound paths outside `client_root` so host usernames/drives never leak,
    /// and stripping inbound `"path"` fields outside `remote_root` so a remote adapter
    /// cannot trick the client into opening arbitrary local host files.
    RemotePosix {
        client_root: PathBuf,
        remote_root: String,
    },
}

impl DapPathMapper {
    pub fn remote_posix(
        client_root: impl Into<PathBuf>,
        remote_root: &str,
    ) -> Result<Self, String> {
        let client_root = client_root.into();
        if client_root.as_os_str().is_empty() {
            return Err("Client workspace root must not be empty".into());
        }
        Ok(Self::RemotePosix {
            client_root,
            remote_root: normalize_remote_posix_root(remote_root)?,
        })
    }

    /// Translate a client source path string into the wire path sent to the adapter.
    pub fn client_to_wire(&self, raw: &str) -> String {
        let Self::RemotePosix {
            client_root,
            remote_root,
        } = self
        else {
            return raw.to_owned();
        };
        let path = Path::new(raw);
        if let Ok(rel) = path.strip_prefix(client_root) {
            let mut segments = Vec::new();
            let mut valid = true;
            for comp in rel.components() {
                match comp {
                    Component::Normal(part) => match part.to_str() {
                        Some(s)
                            if !s.is_empty()
                                && !matches!(s, "." | "..")
                                && !s.contains(['/', '\\'])
                                && !s.chars().any(char::is_control) =>
                        {
                            segments.push(s);
                        }
                        _ => {
                            valid = false;
                            break;
                        }
                    },
                    _ => {
                        valid = false;
                        break;
                    }
                }
            }
            if valid && !segments.is_empty() {
                let joined = segments.join("/");
                return if remote_root == "/" {
                    format!("/{joined}")
                } else {
                    format!("{remote_root}/{joined}")
                };
            }
        }
        // Also accept an already-normalized remote POSIX path inside `remote_root`.
        if let Some(norm) = normalize_remote_posix_file(raw)
            && is_under_posix_root(&norm, remote_root)
        {
            return norm;
        }
        // Never leak a local host drive or home directory outside `client_root`.
        let leaf = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| {
                !n.is_empty() && !n.contains(['/', '\\', ':']) && !n.chars().any(char::is_control)
            })
            .unwrap_or("unmapped");
        format!("/__devet_unmapped__/{leaf}")
    }

    /// Translate a wire `Source.path` from the adapter into a client `PathBuf`.
    /// Returns `None` in `RemotePosix` mode if the path is malformed, contains
    /// traversal or host-unsafe path prefixes/components, or escapes `client_root`.
    pub fn wire_to_client(&self, raw: &str) -> Option<PathBuf> {
        let Self::RemotePosix {
            client_root,
            remote_root,
        } = self
        else {
            return Some(PathBuf::from(raw));
        };
        let norm = normalize_remote_posix_file(raw)?;
        let suffix = strip_posix_root(&norm, remote_root)?;
        let mut out = client_root.clone();
        let mut seg_count = 0usize;
        for seg in suffix.split('/') {
            if !is_safe_host_segment(seg) {
                return None;
            }
            out.push(seg);
            seg_count += 1;
        }
        if seg_count == 0 || !out.starts_with(client_root) {
            return None;
        }
        let rel = out.strip_prefix(client_root).ok()?;
        let mut rel_count = 0usize;
        for comp in rel.components() {
            if !matches!(comp, Component::Normal(_)) {
                return None;
            }
            rel_count += 1;
        }
        (rel_count == seg_count).then_some(out)
    }

    pub(super) fn rewrite_outbound(&self, packet: &mut Value) {
        if matches!(self, Self::Identity) || packet["type"] != "request" {
            return;
        }
        if let Some(source) = packet
            .get_mut("arguments")
            .and_then(|a| a.get_mut("source"))
        {
            self.map_outbound_source(source);
        }
    }

    pub(super) fn rewrite_inbound(&self, packet: &mut Value) {
        if matches!(self, Self::Identity) {
            return;
        }
        match packet["type"].as_str() {
            Some("response") => {
                let Some(body) = packet.get_mut("body") else {
                    return;
                };
                if let Some(frames) = body.get_mut("stackFrames").and_then(Value::as_array_mut) {
                    for frame in frames {
                        if let Some(src) = frame.get_mut("source") {
                            self.map_inbound_source(src);
                        }
                    }
                }
                if let Some(bps) = body.get_mut("breakpoints").and_then(Value::as_array_mut) {
                    for bp in bps {
                        if let Some(src) = bp.get_mut("source") {
                            self.map_inbound_source(src);
                        }
                    }
                }
                if let Some(sources) = body.get_mut("sources").and_then(Value::as_array_mut) {
                    for src in sources {
                        self.map_inbound_source(src);
                    }
                }
            }
            Some("event") => {
                let Some(body) = packet.get_mut("body") else {
                    return;
                };
                if let Some(src) = body.get_mut("source") {
                    self.map_inbound_source(src);
                }
                if let Some(src) = body
                    .get_mut("breakpoint")
                    .and_then(|bp| bp.get_mut("source"))
                {
                    self.map_inbound_source(src);
                }
            }
            _ => {}
        }
    }

    fn map_outbound_source(&self, source: &mut Value) {
        let Some(raw) = source.get("path").and_then(Value::as_str) else {
            return;
        };
        let mapped = self.client_to_wire(raw);
        source["path"] = Value::String(mapped);
    }

    fn map_inbound_source(&self, source: &mut Value) {
        let Some(obj) = source.as_object_mut() else {
            return;
        };
        let Some(raw) = obj.get("path").and_then(Value::as_str).map(str::to_owned) else {
            return;
        };
        match self.wire_to_client(&raw) {
            Some(client_path) => {
                obj.insert(
                    "path".into(),
                    json!(client_path.to_string_lossy().into_owned()),
                );
            }
            None => {
                obj.remove("path");
                if !obj.contains_key("name")
                    && let Some(leaf) = raw
                        .rsplit(['/', '\\'])
                        .next()
                        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                {
                    obj.insert("name".into(), Value::String(leaf.to_owned()));
                }
            }
        }
    }
}

fn is_under_posix_root(file: &str, root: &str) -> bool {
    strip_posix_root(file, root).is_some()
}

fn strip_posix_root<'a>(file: &'a str, root: &str) -> Option<&'a str> {
    if root == "/" {
        file.strip_prefix('/').filter(|s| !s.is_empty())
    } else {
        file.strip_prefix(root)?
            .strip_prefix('/')
            .filter(|s| !s.is_empty())
    }
}

/// Configuration for connecting `dap::Client` over an external `DapConnection`.
#[derive(Clone)]
pub struct DapConnectOptions {
    pub launch: Launch,
    pub settings: PointSettings,
    pub attach: bool,
    pub functions: Vec<FunctionPoint>,
    pub target: Option<RunTarget>,
    pub history: Option<Arc<Vec<ConsoleEntry>>>,
    pub preferences: SessionPreferences,
    pub path_mapper: DapPathMapper,
}

impl DapConnectOptions {
    pub fn new(launch: Launch) -> Self {
        Self {
            launch,
            settings: PointSettings::new(),
            attach: false,
            functions: Vec::new(),
            target: None,
            history: None,
            preferences: SessionPreferences::default(),
            path_mapper: DapPathMapper::Identity,
        }
    }

    pub fn with_settings(mut self, settings: PointSettings) -> Self {
        self.settings = settings;
        self
    }

    pub fn with_attach(mut self, attach: bool) -> Self {
        self.attach = attach;
        self
    }

    pub fn with_functions(mut self, functions: Vec<FunctionPoint>) -> Self {
        self.functions = functions;
        self
    }

    pub fn with_target(mut self, target: Option<RunTarget>) -> Self {
        self.target = target;
        self
    }

    pub fn with_history(mut self, history: Option<Arc<Vec<ConsoleEntry>>>) -> Self {
        self.history = history;
        self
    }

    pub fn with_preferences(mut self, preferences: SessionPreferences) -> Self {
        self.preferences = preferences;
        self
    }

    /// Translate client `launch.root` paths to and from `remote_root` on the wire.
    pub fn with_remote_posix_root(mut self, remote_root: &str) -> Result<Self, String> {
        self.path_mapper = DapPathMapper::remote_posix(self.launch.root.clone(), remote_root)?;
        Ok(self)
    }

    pub fn with_path_mapper(mut self, mapper: DapPathMapper) -> Self {
        self.path_mapper = mapper;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dap::{Client, Control, Phase},
        lsp::{read_frame, write_frame},
    };
    use std::{
        collections::VecDeque,
        sync::{Condvar, Mutex, mpsc},
        thread,
        time::Duration,
    };

    #[derive(Clone, Default)]
    struct MemoryPipe(Arc<(Mutex<(VecDeque<u8>, bool)>, Condvar)>);

    impl MemoryPipe {
        fn close(&self) {
            let (lock, cvar) = &*self.0;
            lock.lock().unwrap().1 = true;
            cvar.notify_all();
        }
    }

    impl io::Read for MemoryPipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let (lock, cvar) = &*self.0;
            let mut state = lock.lock().unwrap();
            while state.0.is_empty() && !state.1 {
                state = cvar.wait(state).unwrap();
            }
            state.0.read(buf)
        }
    }

    impl Write for MemoryPipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let (lock, cvar) = &*self.0;
            let mut state = lock.lock().unwrap();
            if state.1 {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
            }
            state.0.extend(buf);
            cvar.notify_all();
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for MemoryPipe {
        fn drop(&mut self) {
            if Arc::strong_count(&self.0) <= 2 {
                self.close();
            }
        }
    }

    #[test]
    fn remote_adapter_cannot_escape_client_root_via_traversal_or_foreign_host_paths() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let client_root = base.join("workspace");
        let mapper = DapPathMapper::remote_posix(&client_root, "/srv/app").unwrap();

        // Valid workspace file maps cleanly in both directions.
        let local_main = client_root.join("src").join("main.rs");
        assert_eq!(
            mapper.client_to_wire(&local_main.to_string_lossy()),
            "/srv/app/src/main.rs"
        );
        assert_eq!(
            mapper.wire_to_client("/srv/app/src/main.rs"),
            Some(local_main)
        );

        // Outbound path outside `client_root` never leaks host drive/username.
        let leaked = base.join("secret-user-dir").join("keys.rs");
        let scrubbed = mapper.client_to_wire(&leaked.to_string_lossy());
        assert_eq!(scrubbed, "/__devet_unmapped__/keys.rs");
        assert!(!scrubbed.contains("secret-user-dir"));

        // Inbound traversal, sibling-prefix, Windows drive/colon prefix, ADS, or `/etc/passwd` are stripped.
        for hostile in [
            "/srv/app/../etc/passwd",
            "/srv/app_sibling/src/main.rs",
            "/etc/passwd",
            r"C:\Users\alice\.ssh\id_rsa",
            "/srv/app/src/a:b.rs",
            "/srv/app/C:/Windows/win.ini",
            "/srv/app/src/lib.rs:Zone.Identifier",
            "/srv/app/src/\0bad.rs",
            "",
        ] {
            let mapped = mapper.wire_to_client(hostile);
            assert!(
                mapped.as_ref().is_none_or(|p| p.starts_with(&client_root)),
                "mapped path escaped client_root for {hostile}: {mapped:?}"
            );
            assert_eq!(mapped, None, "{hostile}");
        }
        #[cfg(windows)]
        for win_hostile in [
            "/srv/app/src/CON",
            "/srv/app/src/NUL.rs",
            "/srv/app/src/COM1.txt",
            "/srv/app/src/trailing.",
            "/srv/app/src/trailing ",
            "/srv/app/src/wild?.rs",
        ] {
            assert_eq!(mapper.wire_to_client(win_hostile), None, "{win_hostile}");
        }

        let mut frame_reply = json!({
            "type": "response",
            "command": "stackTrace",
            "body": {
                "stackFrames": [
                    { "id": 1, "name": "main", "source": { "path": "/srv/app/src/lib.rs" }, "line": 12, "column": 1 },
                    { "id": 2, "name": "libc", "source": { "path": "/etc/passwd" }, "line": 1, "column": 1 }
                ]
            }
        });
        mapper.rewrite_inbound(&mut frame_reply);
        assert_eq!(
            frame_reply["body"]["stackFrames"][0]["source"]["path"],
            client_root
                .join("src")
                .join("lib.rs")
                .to_string_lossy()
                .as_ref()
        );
        assert!(
            frame_reply["body"]["stackFrames"][1]["source"]
                .get("path")
                .is_none()
        );
        assert_eq!(
            frame_reply["body"]["stackFrames"][1]["source"]["name"],
            "passwd"
        );
    }

    #[test]
    fn stream_dap_client_translates_remote_posix_breakpoints_frames_and_detaches_cleanly() {
        let client_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("remote_fixture");
        let local_file = client_root.join("src").join("worker.rs");

        let client_to_adapter = MemoryPipe::default();
        let adapter_to_client = MemoryPipe::default();
        let stderr_pipe = MemoryPipe::default();
        let mut server_reader = BufReader::new(client_to_adapter.clone());
        let mut server_writer = adapter_to_client.clone();
        let mut stderr_writer = stderr_pipe.clone();

        let adapter_thread = thread::spawn(move || {
            let init = read_frame(&mut server_reader).unwrap();
            assert_eq!(init["command"], "initialize");
            write_frame(
                &mut server_writer,
                &json!({
                    "seq": 1,
                    "type": "response",
                    "request_seq": init["seq"],
                    "success": true,
                    "command": "initialize",
                    "body": { "supportsConfigurationDoneRequest": true }
                }),
            )
            .unwrap();
            write_frame(
                &mut server_writer,
                &json!({ "seq": 2, "type": "event", "event": "initialized" }),
            )
            .unwrap();

            // `attach` and `setBreakpoints` arrive; verify `setBreakpoints` carries remote POSIX path.
            let mut attach_seq = None;
            let mut cfg_done_seq = None;
            while attach_seq.is_none() || cfg_done_seq.is_none() {
                let req = read_frame(&mut server_reader).unwrap();
                match req["command"].as_str().unwrap() {
                    "attach" => {
                        attach_seq = req["seq"].as_u64();
                    }
                    "setBreakpoints" => {
                        assert_eq!(
                            req["arguments"]["source"]["path"],
                            "/remote/srv/src/worker.rs"
                        );
                        write_frame(
                            &mut server_writer,
                            &json!({
                                "seq": 3,
                                "type": "response",
                                "request_seq": req["seq"],
                                "success": true,
                                "command": "setBreakpoints",
                                "body": {
                                    "breakpoints": [{
                                        "id": 101,
                                        "verified": true,
                                        "line": 24,
                                        "source": { "path": "/remote/srv/src/worker.rs" }
                                    }]
                                }
                            }),
                        )
                        .unwrap();
                    }
                    "configurationDone" => {
                        cfg_done_seq = req["seq"].as_u64();
                    }
                    other => panic!("unexpected setup command: {other}"),
                }
            }

            write_frame(
                &mut server_writer,
                &json!({
                    "seq": 4,
                    "type": "response",
                    "request_seq": cfg_done_seq.unwrap(),
                    "success": true,
                    "command": "configurationDone"
                }),
            )
            .unwrap();
            write_frame(
                &mut server_writer,
                &json!({
                    "seq": 5,
                    "type": "response",
                    "request_seq": attach_seq.unwrap(),
                    "success": true,
                    "command": "attach"
                }),
            )
            .unwrap();
            let _ = stderr_writer.write_all(b"remote lldb attached\n");

            // Emit stopped event -> respond to threads & stackTrace with remote POSIX path
            // plus one hostile traversal frame that must be scrubbed.
            write_frame(
                &mut server_writer,
                &json!({
                    "seq": 6,
                    "type": "event",
                    "event": "stopped",
                    "body": { "reason": "breakpoint", "threadId": 7 }
                }),
            )
            .unwrap();

            loop {
                let req = read_frame(&mut server_reader).unwrap();
                match req["command"].as_str().unwrap() {
                    "threads" => {
                        write_frame(
                            &mut server_writer,
                            &json!({
                                "seq": 7,
                                "type": "response",
                                "request_seq": req["seq"],
                                "success": true,
                                "command": "threads",
                                "body": { "threads": [{ "id": 7, "name": "remote-worker" }] }
                            }),
                        )
                        .unwrap();
                    }
                    "stackTrace" => {
                        write_frame(
                            &mut server_writer,
                            &json!({
                                "seq": 8,
                                "type": "response",
                                "request_seq": req["seq"],
                                "success": true,
                                "command": "stackTrace",
                                "body": {
                                    "totalFrames": 2,
                                    "stackFrames": [
                                        {
                                            "id": 500,
                                            "name": "handle_job",
                                            "source": { "name": "worker.rs", "path": "/remote/srv/src/worker.rs" },
                                            "line": 24,
                                            "column": 5
                                        },
                                        {
                                            "id": 501,
                                            "name": "runtime_entry",
                                            "source": { "name": "entry.c", "path": "/usr/src/../etc/shadow" },
                                            "line": 9,
                                            "column": 1
                                        }
                                    ]
                                }
                            }),
                        )
                        .unwrap();
                    }
                    "scopes" => {
                        write_frame(
                            &mut server_writer,
                            &json!({
                                "seq": 9,
                                "type": "response",
                                "request_seq": req["seq"],
                                "success": true,
                                "command": "scopes",
                                "body": { "scopes": [] }
                            }),
                        )
                        .unwrap();
                    }
                    "disconnect" => {
                        assert_eq!(req["arguments"]["terminateDebuggee"], false);
                        write_frame(
                            &mut server_writer,
                            &json!({
                                "seq": 10,
                                "type": "response",
                                "request_seq": req["seq"],
                                "success": true,
                                "command": "disconnect"
                            }),
                        )
                        .unwrap();
                        server_writer.close();
                        break;
                    }
                    _ => {}
                }
            }
        });

        let mut points = crate::dap::Points::new();
        points.insert(local_file.clone(), vec![24]);
        let launch = Launch {
            adapter: PathBuf::new(),
            args: Vec::new(),
            root: client_root,
            adapter_id: "lldb-dap".into(),
            arguments: json!({ "pid": 9001 }),
            points,
        };
        let options = DapConnectOptions::new(launch)
            .with_attach(true)
            .with_remote_posix_root("/remote/srv")
            .unwrap();
        let conn =
            DapConnection::streams(adapter_to_client, client_to_adapter).with_stderr(stderr_pipe);

        let (snap_tx, snap_rx) = mpsc::channel();
        let client = Client::connect(options, conn, move |snap| {
            let _ = snap_tx.send(snap);
        })
        .unwrap();

        // Wait until Paused snapshot arrives with translated local frame path.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut paused_snap = None;
        while std::time::Instant::now() < deadline {
            let snap = snap_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            if snap.phase == Phase::Paused && !snap.frames.is_empty() {
                paused_snap = Some(snap);
                break;
            }
        }
        let paused = paused_snap.expect("expected paused snapshot with remote stack frames");
        assert_eq!(paused.verified.get(&local_file), Some(&vec![24]));
        assert_eq!(paused.frames[0].path.as_ref(), Some(&local_file));
        assert_eq!(paused.frames[1].path, None);

        client.send(Control::Stop).unwrap();
        let mut final_snap = None;
        while let Ok(snap) = snap_rx.recv_timeout(Duration::from_secs(3)) {
            if snap.phase == Phase::Ended {
                final_snap = Some(snap);
                break;
            }
        }
        let ended = final_snap.expect("expected ended snapshot after detach");
        assert!(ended.detached, "ended snapshot info: {}", ended.info);
        adapter_thread.join().unwrap();
    }
}
