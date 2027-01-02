//! Pluggable byte-stream transport and target-OS URI mapping for local and
//! remote (SSH, WSL, container) LSP sessions.
use super::{file_uri, navigation};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use url::Url;

/// Lifecycle hooks for an external process or remote channel backing an LSP `Client`.
pub trait TransportControl: Send + 'static {
    /// Return a termination diagnostic if the underlying server exited unexpectedly.
    fn poll_exit(&mut self) -> Option<String> {
        None
    }

    /// Forcefully close or terminate the server after shutdown or on drop.
    fn terminate(&mut self) {}
}

struct NoopControl;
impl TransportControl for NoopControl {}

/// Bidirectional JSON-RPC byte stream paired with lifecycle control.
pub struct Connection {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub control: Box<dyn TransportControl>,
}

impl Connection {
    pub fn new(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        control: impl TransportControl,
    ) -> Self {
        Self {
            reader: Box::new(reader),
            writer: Box::new(writer),
            control: Box::new(control),
        }
    }

    pub fn streams(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
    ) -> Self {
        Self::new(reader, writer, NoopControl)
    }
}

/// Rules used to convert workspace paths to and from `file://` URIs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UriFlavor {
    /// Native host OS rules (`Url::from_file_path` and `navigation::local_path`).
    #[default]
    Host,
    /// Remote or local POSIX paths (`/srv/app/main.rs` <-> `file:///srv/app/main.rs`),
    /// usable even when the client runs on Windows.
    Posix,
}

impl UriFlavor {
    pub fn encode_path(self, path: &Path) -> Result<String, String> {
        match self {
            Self::Host => file_uri(path),
            Self::Posix => {
                let text = path
                    .to_str()
                    .ok_or_else(|| format!("Invalid POSIX LSP path: {}", path.display()))?;
                posix_file_uri(text)
            }
        }
    }

    pub fn decode_uri(self, uri: &str) -> Option<PathBuf> {
        match self {
            Self::Host => navigation::local_path(uri),
            Self::Posix => posix_path_from_uri(uri).map(PathBuf::from),
        }
    }
}

/// Encode an absolute POSIX path (`/` or `/dir/file`) as a `file://` URI without
/// consulting the client host OS path conventions.
pub fn posix_file_uri(path: &str) -> Result<String, String> {
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return Err(format!("Invalid POSIX LSP path: {path}"));
    }
    if path == "/" {
        return Ok("file:///".into());
    }
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    let segments: Vec<&str> = trimmed[1..].split('/').collect();
    if segments
        .iter()
        .any(|seg| seg.is_empty() || matches!(*seg, "." | ".."))
    {
        return Err(format!("Invalid POSIX LSP path: {path}"));
    }
    let mut url = Url::parse("file:///").expect("static file root URL");
    {
        let mut out = url.path_segments_mut().expect("file URL has path segments");
        out.clear();
        for seg in segments {
            out.push(seg);
        }
    }
    Ok(url.into())
}

fn decode_percent_utf8(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = char::from(*bytes.get(i + 1)?).to_digit(16)?;
            let lo = char::from(*bytes.get(i + 2)?).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Decode a `file:///...` document URI into a normalized absolute POSIX path,
/// rejecting hosts, queries, fragments, encoded slashes, traversal, and control bytes.
pub fn posix_path_from_uri(input: &str) -> Option<String> {
    if input.len() > 16384
        || input.trim() != input
        || input.contains('\\')
        || input.chars().any(char::is_control)
    {
        return None;
    }
    let raw = input.split_once(':')?.1;
    if !raw.starts_with("///") || raw.starts_with("////") || raw.contains(['?', '#']) {
        return None;
    }
    let bytes = raw.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'%' {
            let pair = bytes.get(i + 1..i + 3)?;
            if !pair.iter().all(u8::is_ascii_hexdigit)
                || pair.eq_ignore_ascii_case(b"2f")
                || pair.eq_ignore_ascii_case(b"5c")
                || pair.eq_ignore_ascii_case(b"00")
            {
                return None;
            }
        }
    }
    // Check raw segments before `Url::parse` collapses `.` or `..` components.
    for raw_seg in raw[3..].split('/') {
        if raw_seg.is_empty() {
            return None;
        }
        let decoded = decode_percent_utf8(raw_seg)?;
        if matches!(decoded.as_str(), "." | "..") {
            return None;
        }
    }
    let url = Url::parse(input).ok()?;
    if url.scheme() != "file"
        || url.host_str().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path().starts_with("//")
        || url.path().ends_with('/')
    {
        return None;
    }
    let mut out = String::new();
    for raw_seg in url.path().strip_prefix('/')?.split('/') {
        if raw_seg.is_empty() {
            return None;
        }
        let decoded = decode_percent_utf8(raw_seg)?;
        if decoded.is_empty()
            || matches!(decoded.as_str(), "." | "..")
            || decoded.contains('/')
            || decoded.chars().any(char::is_control)
        {
            return None;
        }
        out.push('/');
        out.push_str(&decoded);
    }
    (!out.is_empty()).then_some(out)
}

/// Session parameters for connecting `Client` over an arbitrary `Connection`.
#[derive(Clone, Debug)]
pub struct ConnectOptions {
    pub root: PathBuf,
    pub workspace_name: Option<String>,
    pub uri_flavor: UriFlavor,
    /// Send the client OS PID in `initialize.params.processId`. Must be `false`
    /// (`null`) for remote servers so they do not watch a foreign machine's PID.
    pub local_process_id: bool,
    pub rust_analyzer: bool,
    /// Explicit `initialize.params.initializationOptions` override. When `None`
    /// and `rust_analyzer` is `true`, the merged `"rust-analyzer"` settings section is sent.
    pub initialization_options: Option<Value>,
    /// Custom `workspace/configuration` settings deep-merged over Devet's defaults.
    pub settings: Value,
}

impl ConnectOptions {
    pub fn local(root: impl Into<PathBuf>, rust_analyzer: bool) -> Self {
        Self {
            root: root.into(),
            workspace_name: None,
            uri_flavor: UriFlavor::Host,
            local_process_id: true,
            rust_analyzer,
            initialization_options: None,
            settings: json!({}),
        }
    }

    pub fn remote_posix(root: impl Into<PathBuf>, rust_analyzer: bool) -> Self {
        Self {
            root: root.into(),
            workspace_name: None,
            uri_flavor: UriFlavor::Posix,
            local_process_id: false,
            rust_analyzer,
            initialization_options: None,
            settings: json!({}),
        }
    }

    pub fn with_initialization_options(mut self, options: Value) -> Self {
        self.initialization_options = Some(options);
        self
    }

    pub fn with_settings(mut self, settings: Value) -> Self {
        self.settings = settings;
        self
    }

    /// Opt-in helper enabling `rust-analyzer` save checks, build scripts, and
    /// procedural macro expansion on top of Devet's safe defaults.
    ///
    /// Build scripts and procedural macros execute code during analysis, so this
    /// remains disabled by default and should only be enabled from trusted user
    /// configuration or explicitly trusted workspaces.
    pub fn with_full_rust_analysis(mut self) -> Self {
        super::merge_json(
            &mut self.settings,
            &json!({
                "rust-analyzer": {
                    "checkOnSave": true,
                    "cargo": { "buildScripts": { "enable": true } },
                    "procMacro": { "enable": true }
                }
            }),
        );
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::{Client, Event, read_frame, write_frame};
    use serde_json::json;
    use std::{
        collections::VecDeque,
        io,
        sync::{
            Arc, Condvar, Mutex,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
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

    impl Read for MemoryPipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let (lock, cvar) = &*self.0;
            let mut state = lock.lock().unwrap();
            while state.0.is_empty() && !state.1 {
                state = cvar.wait(state).unwrap();
            }
            if state.0.is_empty() {
                return Ok(0);
            }
            let n = buf.len().min(state.0.len());
            for slot in &mut buf[..n] {
                *slot = state.0.pop_front().unwrap();
            }
            Ok(n)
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

    struct TrackedControl {
        terminated: Arc<AtomicBool>,
        peer_out: MemoryPipe,
    }

    impl TransportControl for TrackedControl {
        fn poll_exit(&mut self) -> Option<String> {
            self.terminated
                .load(Ordering::SeqCst)
                .then(|| "closed".into())
        }

        fn terminate(&mut self) {
            self.terminated.store(true, Ordering::SeqCst);
            self.peer_out.close();
        }
    }

    #[test]
    fn posix_uris_round_trip_unicode_and_reject_spoofed_or_traversal_inputs() {
        for path in [
            "/srv/app/main.rs",
            "/home/ubuntu/my project/测试 #1?.rs",
            "/etc/systemd/system/job:1.service",
        ] {
            let uri = posix_file_uri(path).unwrap();
            assert!(uri.starts_with("file:///"), "{uri}");
            assert_eq!(posix_path_from_uri(&uri).as_deref(), Some(path));
        }
        assert_eq!(posix_file_uri("/").unwrap(), "file:///");
        assert_eq!(posix_path_from_uri("file:///"), None);

        for bad_path in [
            "",
            "relative/a.rs",
            "/srv/../etc/passwd",
            "/srv//a.rs",
            "/a\0b",
        ] {
            assert!(posix_file_uri(bad_path).is_err(), "{bad_path}");
        }
        for bad_uri in [
            "http:///srv/a.rs",
            "file://remote-host/srv/a.rs",
            "file:///srv/a.rs?query=1",
            "file:///srv/a.rs#L10",
            "file:///srv/a%2fb.rs",
            "file:///srv/a%2Fb.rs",
            "file:///srv/a%00b.rs",
            "file:///srv/../etc/passwd",
            "file:///srv/dir/",
            r"file:///srv\a.rs",
        ] {
            assert_eq!(posix_path_from_uri(bad_uri), None, "{bad_uri}");
        }
    }

    #[test]
    fn remote_posix_client_streams_jsonrpc_null_pid_and_diagnostics_without_os_process() {
        let client_to_server = MemoryPipe::default();
        let server_to_client = MemoryPipe::default();
        let terminated = Arc::new(AtomicBool::new(false));

        let mut server_reader = io::BufReader::new(client_to_server.clone());
        let mut server_writer = server_to_client.clone();
        let server_out_for_ctrl = server_to_client.clone();

        let server_thread = thread::spawn(move || {
            let init = read_frame(&mut server_reader).unwrap();
            assert_eq!(init["method"], "initialize");
            assert!(init["params"]["processId"].is_null());
            assert_eq!(init["params"]["rootUri"], "file:///srv/my%20project");
            assert_eq!(init["params"]["workspaceFolders"][0]["name"], "my project");

            write_frame(
                &mut server_writer,
                &json!({
                    "jsonrpc": "2.0",
                    "id": init["id"],
                    "result": {
                        "capabilities": {
                            "textDocumentSync": 2,
                            "documentHighlightProvider": true
                        }
                    }
                }),
            )
            .unwrap();
            let initialized = read_frame(&mut server_reader).unwrap();
            assert_eq!(initialized["method"], "initialized");

            let opened = read_frame(&mut server_reader).unwrap();
            assert_eq!(opened["method"], "textDocument/didOpen");
            let doc_uri = opened["params"]["textDocument"]["uri"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(
                doc_uri,
                "file:///srv/my%20project/src/%E6%B5%8B%E8%AF%95%201.rs"
            );

            write_frame(
                &mut server_writer,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/publishDiagnostics",
                    "params": {
                        "uri": doc_uri,
                        "version": 1,
                        "diagnostics": [{"message": "unused variable"}]
                    }
                }),
            )
            .unwrap();

            let shutdown = read_frame(&mut server_reader).unwrap();
            assert_eq!(shutdown["method"], "shutdown");
            write_frame(
                &mut server_writer,
                &json!({
                    "jsonrpc": "2.0",
                    "id": shutdown["id"],
                    "result": null
                }),
            )
            .unwrap();
            let exit = read_frame(&mut server_reader).unwrap();
            assert_eq!(exit["method"], "exit");
        });

        let (events_tx, events_rx) = mpsc::channel();
        let client = Client::connect(
            ConnectOptions::remote_posix("/srv/my project", true),
            Connection::new(
                server_to_client,
                client_to_server,
                TrackedControl {
                    terminated: terminated.clone(),
                    peer_out: server_out_for_ctrl,
                },
            ),
            move |event| {
                let _ = events_tx.send(event);
            },
        );

        let remote_file = Path::new("/srv/my project/src/测试 1.rs");
        client.open(remote_file, "rust", 1, "fn main() {}\n");

        let mut saw_ready = false;
        let mut diag_path = None;
        for _ in 0..8 {
            match events_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                Event::Ready => saw_ready = true,
                Event::Diagnostics { path, version, .. } => {
                    assert_eq!(version, Some(1));
                    diag_path = Some(path);
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_ready);
        assert_eq!(diag_path.as_deref(), Some(remote_file));

        client.shutdown();
        server_thread.join().unwrap();
        assert!(terminated.load(Ordering::SeqCst));
    }

    #[test]
    fn remote_posix_flavor_decodes_diagnostics_inlays_hierarchies_and_file_operations() {
        use crate::lsp::{
            diagnostics, files, inlay,
            navigation::{self, Direction},
            workspace_diagnostics,
        };

        let report = diagnostics::decode_for(
            &json!({
                "kind": "full",
                "resultId": "r1",
                "items": [{
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}},
                    "message": "ok"
                }],
                "relatedDocuments": {
                    "file:///srv/app/src/Main.rs": {"kind": "unchanged", "resultId": "r2"}
                }
            }),
            UriFlavor::Posix,
        )
        .unwrap();
        assert_eq!(report.related[0].0, Path::new("/srv/app/src/Main.rs"));

        // POSIX workspace diagnostics preserve case sensitivity (`Main.rs` vs `main.rs`).
        let ws = workspace_diagnostics::decode_for(
            &json!({
                "items": [
                    {"uri": "file:///srv/app/src/Main.rs", "version": 1, "kind": "full", "items": []},
                    {"uri": "file:///srv/app/src/main.rs", "version": 1, "kind": "full", "items": []}
                ]
            }),
            UriFlavor::Posix,
        )
        .unwrap();
        assert_eq!(ws.len(), 2);

        let hint = json!({
            "position": {"line": 1, "character": 4},
            "label": [{
                "value": "Config",
                "location": {
                    "uri": "file:///srv/app/src/config.rs",
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 6}}
                }
            }]
        });
        assert_eq!(
            inlay::decode_for(json!([hint.clone()]), UriFlavor::Posix)
                .unwrap()
                .len(),
            1
        );
        assert!(
            inlay::resolved_for(&hint, &json!({"tooltip": "Config type"}), UriFlavor::Posix)
                .is_ok()
        );

        let item = json!({
            "name": "serve",
            "kind": 12,
            "uri": "file:///srv/app/src/server.rs",
            "range": {"start": {"line": 2, "character": 0}, "end": {"line": 5, "character": 1}},
            "selectionRange": {"start": {"line": 2, "character": 3}, "end": {"line": 2, "character": 8}}
        });
        let roots = navigation::roots_for(&json!([item.clone()]), UriFlavor::Posix).unwrap();
        assert_eq!(roots[0].path, Path::new("/srv/app/src/server.rs"));
        let edges = navigation::children_for(
            Direction::Incoming,
            &json!([{"from": item, "fromRanges": []}]),
            UriFlavor::Posix,
        )
        .unwrap();
        assert_eq!(edges[0].item.path, Path::new("/srv/app/src/server.rs"));

        let caps = files::Capabilities::from_server_with_flavor(
            Path::new("/srv/app"),
            UriFlavor::Posix,
            &json!({
                "workspace": {
                    "fileOperations": {
                        "didRename": {"filters": [{"pattern": {"glob": "**/*.rs"}}]}
                    }
                }
            }),
        );
        let packets = caps.packets(
            &[files::Change::Rename(
                PathBuf::from("/srv/app/src/old.rs"),
                PathBuf::from("/srv/app/src/new.rs"),
                false,
            )],
            false,
        );
        assert_eq!(
            packets[0].1["files"][0]["newUri"],
            "file:///srv/app/src/new.rs"
        );
    }

    #[test]
    fn configurable_settings_enable_rust_macros_and_stream_did_change_configuration() {
        let client_to_server = MemoryPipe::default();
        let server_to_client = MemoryPipe::default();
        let mut server_reader = io::BufReader::new(client_to_server.clone());
        let mut server_writer = server_to_client.clone();

        let (cfg_done_tx, cfg_done_rx) = mpsc::channel();
        let server_thread = thread::spawn(move || {
            let init = read_frame(&mut server_reader).unwrap();
            let init_opts = &init["params"]["initializationOptions"];
            assert_eq!(init_opts["checkOnSave"], true);
            assert_eq!(init_opts["procMacro"]["enable"], true);
            assert_eq!(init_opts["cargo"]["buildScripts"]["enable"], true);
            // Preserves default inlayHints & lens configuration alongside overrides.
            assert_eq!(init_opts["inlayHints"]["typeHints"]["enable"], true);
            assert_eq!(init_opts["lens"]["enable"], true);

            write_frame(
                &mut server_writer,
                &json!({
                    "jsonrpc": "2.0",
                    "id": init["id"],
                    "result": { "capabilities": { "textDocumentSync": 1 } }
                }),
            )
            .unwrap();
            assert_eq!(
                read_frame(&mut server_reader).unwrap()["method"],
                "initialized"
            );

            // Server queries `workspace/configuration` for both Rust and Python sections.
            write_frame(
                &mut server_writer,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 77,
                    "method": "workspace/configuration",
                    "params": {
                        "items": [
                            { "section": "rust-analyzer.procMacro" },
                            { "section": "python.analysis.typeCheckingMode" },
                            { "section": "unknown.section" }
                        ]
                    }
                }),
            )
            .unwrap();
            let cfg_reply = read_frame(&mut server_reader).unwrap();
            assert_eq!(
                cfg_reply["result"],
                json!([{ "enable": true }, "strict", null])
            );
            cfg_done_tx.send(()).unwrap();

            // Dynamic settings hot-reload triggers `workspace/didChangeConfiguration`.
            let changed = read_frame(&mut server_reader).unwrap();
            assert_eq!(changed["method"], "workspace/didChangeConfiguration");
            assert_eq!(
                changed["params"]["settings"]["python"]["analysis"]["typeCheckingMode"],
                "basic"
            );

            let shutdown = read_frame(&mut server_reader).unwrap();
            write_frame(
                &mut server_writer,
                &json!({ "jsonrpc": "2.0", "id": shutdown["id"], "result": null }),
            )
            .unwrap();
            assert_eq!(read_frame(&mut server_reader).unwrap()["method"], "exit");
        });

        let mut options = ConnectOptions::remote_posix("/srv/workspace", true)
            .with_settings(json!({
                "python": { "analysis": { "typeCheckingMode": "strict" } }
            }))
            .with_full_rust_analysis();
        options.workspace_name = Some("remote-crate".into());

        let (ready_tx, ready_rx) = mpsc::channel();
        let client = Client::connect(
            options,
            Connection::streams(server_to_client, client_to_server),
            move |event| {
                if matches!(event, Event::Ready) {
                    let _ = ready_tx.send(());
                }
            },
        );
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        cfg_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        client.update_settings(json!({
            "python": { "analysis": { "typeCheckingMode": "basic" } }
        }));
        client.shutdown();
        server_thread.join().unwrap();
    }

    #[test]
    fn update_settings_during_initialize_pushes_did_change_configuration_after_initialized() {
        let client_to_server = MemoryPipe::default();
        let server_to_client = MemoryPipe::default();
        let mut server_reader = io::BufReader::new(client_to_server.clone());
        let mut server_writer = server_to_client.clone();
        let (init_seen_tx, init_seen_rx) = mpsc::channel();
        let (release_init_tx, release_init_rx) = mpsc::channel();

        let server_thread = thread::spawn(move || {
            let init = read_frame(&mut server_reader).unwrap();
            assert_eq!(init["method"], "initialize");
            // Safe defaults remain off unless explicitly opted in.
            assert_eq!(
                init["params"]["initializationOptions"]["procMacro"]["enable"],
                false
            );
            assert_eq!(
                init["params"]["initializationOptions"]["checkOnSave"],
                false
            );

            init_seen_tx.send(()).unwrap();
            release_init_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap();

            write_frame(
                &mut server_writer,
                &json!({
                    "jsonrpc": "2.0",
                    "id": init["id"],
                    "result": { "capabilities": { "textDocumentSync": 1 } }
                }),
            )
            .unwrap();

            // `initialized` must arrive first, followed immediately by the coalesced
            // `workspace/didChangeConfiguration`, before any queued `didOpen`.
            assert_eq!(
                read_frame(&mut server_reader).unwrap()["method"],
                "initialized"
            );
            let changed = read_frame(&mut server_reader).unwrap();
            assert_eq!(changed["method"], "workspace/didChangeConfiguration");
            assert_eq!(
                changed["params"]["settings"]["rust-analyzer"]["inlayHints"]["typeHints"]["enable"],
                false
            );
            assert_eq!(
                changed["params"]["settings"]["python"]["analysis"]["typeCheckingMode"],
                "strict"
            );
            assert_eq!(
                changed["params"]["settings"]["rust-analyzer"]["procMacro"]["enable"],
                false
            );

            let opened = read_frame(&mut server_reader).unwrap();
            assert_eq!(opened["method"], "textDocument/didOpen");
            assert_eq!(
                opened["params"]["textDocument"]["uri"],
                "file:///srv/workspace/src/lib.rs"
            );

            let shutdown = read_frame(&mut server_reader).unwrap();
            write_frame(
                &mut server_writer,
                &json!({ "jsonrpc": "2.0", "id": shutdown["id"], "result": null }),
            )
            .unwrap();
            assert_eq!(read_frame(&mut server_reader).unwrap()["method"], "exit");
        });

        let options = ConnectOptions::remote_posix("/srv/workspace", true);
        let (ready_tx, ready_rx) = mpsc::channel();
        let client = Client::connect(
            options,
            Connection::streams(server_to_client, client_to_server),
            move |event| {
                if matches!(event, Event::Ready) {
                    let _ = ready_tx.send(());
                }
            },
        );

        // Wait until `initialize` is on the wire, then enqueue two full settings snapshots
        // (the first temporarily enabling `procMacro.enable`, the second removing it and
        // setting `typeHints.enable: false` + `typeCheckingMode: "strict"`) while `self.sync` is `None`.
        init_seen_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        client.update_settings(json!({
            "rust-analyzer": { "procMacro": { "enable": true } }
        }));
        client.update_settings(json!({
            "rust-analyzer": { "inlayHints": { "typeHints": { "enable": false } } },
            "python": { "analysis": { "typeCheckingMode": "strict" } }
        }));
        client.open(
            Path::new("/srv/workspace/src/lib.rs"),
            "rust",
            1,
            "pub fn answer() -> usize { 42 }\n".into(),
        );
        release_init_tx.send(()).unwrap();

        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        client.shutdown();
        server_thread.join().unwrap();
    }
}
