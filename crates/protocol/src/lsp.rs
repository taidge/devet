//! One language server per workspace/language. Only the dispatcher mutates
//! protocol state. Blocking stdio lives on separate threads so a stalled server
//! cannot prevent cancellation, initialization timeouts, or child cleanup.
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender, SyncSender},
    thread,
    time::{Duration, Instant},
};
use url::Url;
#[path = "lsp_apply.rs"]
mod apply;
#[path = "lsp_files.rs"]
pub mod files;
pub use apply::ApplyReply;
#[path = "lsp_diagnostics.rs"]
pub mod diagnostics;
#[path = "lsp_inlay.rs"]
pub mod inlay;
#[path = "lsp_lens.rs"]
pub mod lens;
#[path = "lsp_links.rs"]
pub mod links;
#[path = "lsp_list.rs"]
mod list;
#[path = "lsp_navigation.rs"]
pub mod navigation;
#[path = "lsp_semantic.rs"]
mod semantic;
#[path = "lsp_transport.rs"]
pub mod transport;
#[path = "lsp_workspace_diagnostics.rs"]
pub mod workspace_diagnostics;
pub use semantic::{SemanticLegend, SemanticSnapshot};
pub use transport::{ConnectOptions, Connection, TransportControl, UriFlavor};

#[derive(Clone, Debug)]
pub struct Server {
    pub executable: PathBuf,
    pub args: Vec<String>,
}

#[derive(Debug)]
pub enum Event {
    FileOperations(files::Capabilities),
    ApplyEdit {
        label: Option<String>,
        edit: Value,
        reply: ApplyReply,
    },
    ApplyCancelled,
    Ready,
    Features {
        navigation: navigation::Capabilities,
        hover: bool,
        inlay: bool,
        inlay_resolve: bool,
        lenses: bool,
        lens_resolve: bool,
        links: bool,
        link_resolve: bool,
        pull_diagnostics: bool,
        workspace_diagnostics: bool,
        inter_file: bool,
        outline: bool,
        semantic: Option<SemanticLegend>,
    },
    RefreshInlayHints,
    RefreshCodeLens,
    RefreshDiagnostics,
    InlayHints {
        token: u64,
        data: Option<Vec<Value>>,
    },
    RefreshSemanticTokens,
    SemanticTokens {
        token: u64,
        data: Option<SemanticSnapshot>,
    },
    /// Emitted before Ready for every signature provider, including those
    /// that can only be invoked explicitly.
    SignatureTriggers {
        triggers: Vec<String>,
        retriggers: Vec<String>,
    },
    Diagnostics {
        path: PathBuf,
        version: Option<i64>,
        items: Value,
    },
    Reply {
        token: u64,
        result: Result<Value, String>,
    },
    Stopped(String),
}

enum Op {
    Open(PathBuf, String, i64, String),
    Change(PathBuf, i64, String),
    Save(PathBuf, String),
    Close(PathBuf),
    FileNotice(&'static str, Value),
    Request(u64, String, Value),
    Symbols(u64, String),
    Semantic(u64, PathBuf),
    SemanticDelta(u64, PathBuf, SemanticSnapshot),
    SemanticRecovery(u64, PathBuf),
    Outline(u64, PathBuf, Duration),
    DocumentList(u64, PathBuf, &'static str, Option<String>),
    WorkspaceDiagnostics(u64, Vec<(PathBuf, String)>),
    Inlay(u64, PathBuf, Value),
    Highlights(u64, PathBuf, usize, usize),
    UpdateSettings(Value),
    Cancel(u64),
}

enum Input {
    Work(Op),
    Incoming(Value),
    ApplyResult(Result<(), String>),
    Failed(String),
    Stop,
}

pub struct Client {
    tx: apply::Channel,
    dispatcher: Option<thread::JoinHandle<()>>,
}

impl Client {
    pub fn start(
        root: &Path,
        server: Server,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        let rust = server_is_rust_analyzer(&server);
        Self::start_with_options(ConnectOptions::local(root, rust), server, notify)
    }

    /// Launch a local language server process with explicit `ConnectOptions`
    /// (such as custom `workspace/configuration` settings or full `rust-analyzer` analysis).
    pub fn start_with_options(
        options: ConnectOptions,
        server: Server,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = apply::Channel::new();
        let events = tx.clone();
        let dispatcher = thread::spawn(move || {
            if let Err(reason) = run_with_options(options, server, &notify, events, rx) {
                notify(Event::Stopped(reason));
            }
        });
        Self {
            tx,
            dispatcher: Some(dispatcher),
        }
    }

    /// Connect an LSP dispatcher over any bidirectional byte stream (such as an SSH
    /// `exec` channel or an in-memory test pipe) using explicit URI and PID rules.
    pub fn connect(
        options: ConnectOptions,
        connection: Connection,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = apply::Channel::new();
        let events = tx.clone();
        let dispatcher = thread::spawn(move || {
            if let Err(reason) = run_connection(options, connection, &notify, events, rx) {
                notify(Event::Stopped(reason));
            }
        });
        Self {
            tx,
            dispatcher: Some(dispatcher),
        }
    }

    pub fn open(&self, path: &Path, language: &str, version: i64, text: &str) {
        self.post(Op::Open(path.into(), language.into(), version, text.into()));
    }
    pub fn change(&self, path: &Path, version: i64, text: &str) {
        self.post(Op::Change(path.into(), version, text.into()));
    }
    pub fn save(&self, path: &Path, text: &str) {
        self.post(Op::Save(path.into(), text.into()));
    }
    pub fn close(&self, path: &Path) {
        self.post(Op::Close(path.into()));
    }
    /// Preserve the order of document synchronization and successful file
    /// operations by sharing the dispatcher's single outbound queue.
    pub fn notify_files(&self, method: &'static str, params: Value) {
        self.post(Op::FileNotice(method, params));
    }
    pub fn request(&self, token: u64, method: &str, params: Value) {
        self.post(Op::Request(token, method.into(), params));
    }
    pub fn workspace_symbols(&self, token: u64, query: &str) {
        self.post(Op::Symbols(token, query.to_owned()));
    }
    pub fn semantic_tokens(&self, token: u64, path: &Path) {
        self.post(Op::Semantic(token, path.to_owned()));
    }
    /// Only reuse a snapshot validated against the previous version of this
    /// document, from this client. A server may still return a full result.
    pub fn semantic_tokens_delta(&self, token: u64, path: &Path, previous: SemanticSnapshot) {
        self.post(Op::SemanticDelta(token, path.to_owned(), previous));
    }
    /// One full replacement after an unusable delta. Even ContentModified
    /// must not retrigger this request without another document change.
    pub fn recover_semantic_tokens(&self, token: u64, path: &Path) {
        self.post(Op::SemanticRecovery(token, path.to_owned()));
    }
    pub fn outline(&self, token: u64, path: &Path) {
        self.outline_after(token, path, Duration::from_millis(190));
    }
    /// Debounce by path without superseding outlines or semantic tokens.
    pub fn code_lens(&self, token: u64, path: &Path) {
        self.post(Op::DocumentList(token, path.to_owned(), lens::METHOD, None));
    }
    /// Requests for links use their own debounce key for each document.
    pub fn document_links(&self, token: u64, path: &Path) {
        self.post(Op::DocumentList(
            token,
            path.to_owned(),
            links::METHOD,
            None,
        ));
    }
    /// Pass the opaque result ID of the last accepted report for this path.
    pub fn pull_diagnostics(&self, token: u64, path: &Path, previous: Option<String>) {
        self.post(Op::DocumentList(
            token,
            path.to_owned(),
            diagnostics::METHOD,
            previous,
        ));
    }
    /// Previous IDs are server-local and only refer to accepted reports.
    pub fn workspace_diagnostics(&self, token: u64, previous: Vec<(PathBuf, String)>) {
        self.post(Op::WorkspaceDiagnostics(token, previous));
    }
    pub fn outline_after(&self, token: u64, path: &Path, delay: Duration) {
        self.post(Op::Outline(
            token,
            path.to_owned(),
            delay.min(Duration::from_secs(5)),
        ));
    }
    pub fn inlay_hints(&self, token: u64, path: &Path, range: Value) {
        self.post(Op::Inlay(token, path.to_owned(), range));
    }
    /// Query a zero-based UTF-16 position. Results keep the caller's token
    /// and use Event::Reply, independently of interactive completions.
    pub fn highlights(&self, token: u64, path: &Path, line: usize, character: usize) {
        self.post(Op::Highlights(token, path.to_owned(), line, character));
    }
    /// Replace the live `workspace/configuration` settings snapshot over safe defaults
    /// and notify the language server via `workspace/didChangeConfiguration`. Keys
    /// removed by the caller revert to `default_settings()`. If the `initialize`
    /// handshake is still in flight, the notification is deferred and flushed right
    /// after `initialized` before replaying queued document operations.
    pub fn update_settings(&self, settings: Value) {
        if settings.is_object() && json_size(&settings, 1024 * 1024).is_some() {
            self.post(Op::UpdateSettings(settings));
        }
    }
    pub fn cancel(&self, token: u64) {
        self.post(Op::Cancel(token));
    }
    fn post(&self, op: Op) {
        let _ = self.tx.send(Input::Work(op));
    }

    /// Use on application exit. Ordinary tab/workspace changes can drop the
    /// client and let the same shutdown handshake finish in the background.
    pub fn shutdown(mut self) {
        let _ = self.tx.send(Input::Stop);
        if let Some(worker) = self.dispatcher.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.dispatcher.is_some() {
            let _ = self.tx.send(Input::Stop);
        }
    }
}

pub(crate) fn read_frame(reader: &mut impl BufRead) -> io::Result<Value> {
    let invalid = |msg| io::Error::new(io::ErrorKind::InvalidData, msg);
    let mut remaining = 8192;
    let mut length = None;
    loop {
        let mut line = String::new();
        let n = (&mut *reader).take(remaining).read_line(&mut line)?;
        if n == 0 && remaining > 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "stream closed before next message",
            ));
        }
        if !line.ends_with('\n') {
            return Err(invalid("incomplete or oversized message headers"));
        }
        remaining -= n as u64;
        if line.trim().is_empty() {
            break;
        }
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("malformed message header"))?;
        if key.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return Err(invalid("duplicate Content-Length"));
            }
            length = value
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| *n <= 64 * 1024 * 1024);
            if length.is_none() {
                return Err(invalid("invalid or oversized message body"));
            }
        }
    }
    let mut bytes = vec![0; length.ok_or_else(|| invalid("missing Content-Length"))?];
    reader.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub(crate) fn write_frame(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    write!(writer, "Content-Length: {}\r\n\r\n", bytes.len())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

// Measure serialized provider payloads without allocating another buffer.
// Never truncate opaque data that may need to round-trip back to the server.
fn json_size(value: &Value, limit: usize) -> Option<usize> {
    struct Remaining(usize);
    impl Write for Remaining {
        fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(chunk.len())
                .ok_or(io::ErrorKind::WriteZero)?;
            Ok(chunk.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut space = Remaining(limit);
    serde_json::to_writer(&mut space, value).ok()?;
    Some(limit - space.0)
}

struct Process(Child);

impl TransportControl for Process {
    fn poll_exit(&mut self) -> Option<String> {
        match self.0.try_wait() {
            Ok(Some(status)) => Some(format!("Language server exited: {status}")),
            _ => None,
        }
    }

    fn terminate(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn server_is_rust_analyzer(server: &Server) -> bool {
    server
        .executable
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.to_ascii_lowercase().contains("rust-analyzer"))
        || server.args.iter().any(|arg| arg.contains("rust-analyzer"))
}

fn run_with_options(
    options: ConnectOptions,
    server: Server,
    notify: &dyn Fn(Event),
    tx: apply::Channel,
    rx: Receiver<Input>,
) -> Result<(), String> {
    let mut cmd = Command::new(&server.executable);
    cmd.args(&server.args)
        .current_dir(&options.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{}: {e}", server.executable.display()))?;
    let stdout = child.stdout.take().unwrap();
    let stdin = child.stdin.take().unwrap();
    run_connection(
        options,
        Connection::new(stdout, stdin, Process(child)),
        notify,
        tx,
        rx,
    )
}

fn workspace_folder_name(root: &Path, flavor: UriFlavor) -> String {
    if flavor == UriFlavor::Posix
        && let Some(text) = root.to_str()
    {
        let trimmed = text.trim_end_matches('/');
        let name = trimmed.rsplit('/').next().unwrap_or_default();
        return if name.is_empty() {
            "/".into()
        } else {
            name.to_owned()
        };
    }
    root.file_name()
        .unwrap_or(root.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn run_connection(
    options: ConnectOptions,
    connection: Connection,
    notify: &dyn Fn(Event),
    tx: apply::Channel,
    rx: Receiver<Input>,
) -> Result<(), String> {
    let Connection {
        reader,
        mut writer,
        mut control,
    } = connection;
    let folder_name = options
        .workspace_name
        .unwrap_or_else(|| workspace_folder_name(&options.root, options.uri_flavor));
    let folder = json!({
        "uri": options.uri_flavor.encode_path(&options.root)?,
        "name": folder_name,
    });
    let mut stdout = BufReader::new(reader);
    let incoming = tx.clone();
    thread::spawn(move || {
        loop {
            match read_frame(&mut stdout) {
                Ok(msg) => {
                    if incoming.send(Input::Incoming(msg)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = incoming.send(Input::Failed(format!("LSP read failed: {e}")));
                    break;
                }
            }
        }
    });
    let (wire, writes) = mpsc::sync_channel(256);
    let replies = tx.clone();
    thread::spawn(move || {
        for message in writes {
            if let Err(e) = write_frame(&mut writer, &message) {
                let _ = tx.send(Input::Failed(format!("LSP write failed: {e}")));
                break;
            }
        }
    });

    let mut session = Session::connected(wire, notify, folder, replies);
    session.uri_flavor = options.uri_flavor;
    session.local_process_id = options.local_process_id;
    session.apply_settings_overlay(&options.settings);
    // Keep the native or remote workspace path, including any Windows verbatim prefix.
    session.file_operations =
        files::Capabilities::for_root_with_flavor(&options.root, options.uri_flavor);
    let init_options = options.initialization_options.unwrap_or_else(|| {
        if options.rust_analyzer {
            session.settings["rust-analyzer"].clone()
        } else {
            Value::Null
        }
    });
    session.initialize_with_options(options.rust_analyzer, init_options)?;
    let started = Instant::now();
    loop {
        if session.sync.is_none() && started.elapsed() > Duration::from_secs(60) {
            control.terminate();
            return Err("Language server initialization timed out".into());
        }
        session.expire()?;
        let wait = session
            .symbols
            .as_ref()
            .map_or(Duration::from_millis(250), |(due, _, _)| {
                due.saturating_duration_since(Instant::now())
            });
        let wait = session.highlight_wait(session.inlay_wait(session.document_wait(wait)));
        let wait = session.workspace_wait(wait);
        match rx.recv_timeout(wait) {
            Ok(Input::Work(op)) => session.work(op)?,
            Ok(Input::Incoming(msg)) => session.receive(msg)?,
            Ok(Input::ApplyResult(result)) => session.apply_result(result)?,
            Ok(Input::Failed(error)) => {
                control.terminate();
                return Err(error);
            }
            Ok(Input::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                if session.sync.is_some() {
                    session.stop(&rx, &mut *control);
                }
                control.terminate();
                return Ok(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(reason) = control.poll_exit() {
                    return Err(reason);
                }
            }
        }
    }
}

fn file_uri(path: &Path) -> Result<String, String> {
    Url::from_file_path(path)
        .map(String::from)
        .map_err(|_| format!("Invalid LSP path: {}", path.display()))
}

fn rust_settings() -> Value {
    json!({
        "checkOnSave": false,
        "cargo": { "buildScripts": { "enable": false } },
        "procMacro": { "enable": false },
        "workspace": {"symbol":{"search":{"kind":"all_symbols"}}},
        "inlayHints": {"typeHints":{"enable":true},"parameterHints":{"enable":true}},
        "lens": {
            "enable": true, "location": "above_name",
            "run":{"enable":true}, "debug":{"enable":true}, "updateTest":{"enable":false},
            "implementations":{"enable":true},
            "references":{
                "adt":{"enable":true}, "trait":{"enable":true},
                "method":{"enable":true}, "enumVariant":{"enable":true}
            }
        },
    })
}

pub fn rust_default_settings() -> Value {
    rust_settings()
}

pub(crate) fn merge_json(target: &mut Value, overlay: &Value) {
    if let (Value::Object(dst), Value::Object(src)) = (&mut *target, overlay) {
        for (k, v) in src {
            match dst.get_mut(k) {
                Some(existing) if existing.is_object() && v.is_object() => merge_json(existing, v),
                _ => {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
    } else if overlay.is_object() {
        *target = overlay.clone();
    }
}

fn default_settings() -> Value {
    json!({ "rust-analyzer": rust_settings() })
}

fn configuration_from(settings: &Value, item: &Value) -> Value {
    let mut current = settings;
    if let Some(section) = item["section"].as_str().filter(|s| !s.is_empty()) {
        for key in section.split('.') {
            let Some(next) = current.get(key) else {
                return Value::Null;
            };
            current = next;
        }
    }
    current.clone()
}

#[cfg(test)]
fn configuration(item: &Value) -> Value {
    configuration_from(&default_settings(), item)
}

// Keep the provider's order. The two lists have separate budgets and may
// overlap, since a server can repeat a trigger in retriggerCharacters.
fn signature_characters(value: &Value) -> Vec<String> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|text| {
            let mut chars = text.chars();
            let ch = chars.next()?;
            (chars.next().is_none() && !ch.is_control() && seen.insert(ch)).then_some(text)
        })
        .take(64)
        .map(str::to_owned)
        .collect()
}

struct SyncOptions {
    navigation: navigation::Capabilities,
    open_close: bool,
    change: u64,
    save: Option<bool>, // None disables didSave, Some(true) includes text.
    prepare_rename: bool,
    formatting: bool,
    document_symbols: bool,
    workspace_symbols: bool,
    hover: bool,
    semantic: bool,
    semantic_delta: bool,
    inlay: bool,
    inlay_resolve: bool,
    lenses: bool,
    lens_resolve: bool,
    links: bool,
    link_resolve: bool,
    diagnostics: Option<diagnostics::Provider>,
    signature: bool,
    actions: bool,
    resolve_action: bool,
}

impl SyncOptions {
    fn from_server(caps: &Value) -> Result<Self, String> {
        if let Some(encoding) = caps["positionEncoding"].as_str()
            && !encoding.eq_ignore_ascii_case("utf-16")
        {
            return Err(format!("Unsupported LSP position encoding: {encoding}"));
        }
        let sync = &caps["textDocumentSync"];
        let kind = sync
            .as_u64()
            .or_else(|| sync["change"].as_u64())
            .unwrap_or(0);
        let save = &sync["save"];
        let provider = |v: &Value| *v == true || v.is_object();
        Ok(Self {
            navigation: navigation::Capabilities::from_server(caps),
            prepare_rename: caps["renameProvider"]["prepareProvider"] == true,
            formatting: provider(&caps["documentFormattingProvider"]),
            document_symbols: provider(&caps["documentSymbolProvider"]),
            workspace_symbols: provider(&caps["workspaceSymbolProvider"]),
            hover: provider(&caps["hoverProvider"]),
            semantic: provider(&caps["semanticTokensProvider"]["full"]),
            semantic_delta: caps["semanticTokensProvider"]["full"]["delta"] == true,
            inlay: provider(&caps["inlayHintProvider"]),
            inlay_resolve: caps["inlayHintProvider"]["resolveProvider"] == true,
            lenses: provider(&caps["codeLensProvider"]),
            lens_resolve: caps["codeLensProvider"]["resolveProvider"] == true,
            links: provider(&caps["documentLinkProvider"]),
            link_resolve: caps["documentLinkProvider"]["resolveProvider"] == true,
            diagnostics: diagnostics::Provider::parse(&caps["diagnosticProvider"]),
            signature: provider(&caps["signatureHelpProvider"]),
            actions: provider(&caps["codeActionProvider"]),
            resolve_action: caps["codeActionProvider"]["resolveProvider"] == true,
            open_close: sync["openClose"].as_bool().unwrap_or(kind > 0),
            change: kind,
            save: if save.is_object() {
                Some(save["includeText"].as_bool().unwrap_or(false))
            } else if *save == true || sync.is_number() && kind > 0 {
                Some(false)
            } else {
                None
            },
        })
    }

    fn unsupported(&self, method: &str) -> Option<&'static str> {
        match method {
            "textDocument/formatting" if !self.formatting => Some("document formatting"),
            OUTLINE if !self.document_symbols => Some("document symbols"),
            "workspace/symbol" if !self.workspace_symbols => Some("workspace symbols"),
            "textDocument/hover" if !self.hover => Some("hover information"),
            semantic::METHOD if !self.semantic => Some("semantic tokens"),
            semantic::DELTA if !self.semantic_delta => Some("incremental semantic tokens"),
            inlay::METHOD if !self.inlay => Some("inlay hints"),
            inlay::RESOLVE if !self.inlay_resolve => Some("resolving inlay hints"),
            lens::METHOD if !self.lenses => Some("code lenses"),
            lens::RESOLVE if !self.lens_resolve => Some("resolving code lenses"),
            links::METHOD if !self.links => Some("document links"),
            links::RESOLVE if !self.link_resolve => Some("resolving document links"),
            diagnostics::METHOD if self.diagnostics.is_none() => Some("pull diagnostics"),
            workspace_diagnostics::METHOD
                if !self.diagnostics.as_ref().is_some_and(|p| p.workspace) =>
            {
                Some("workspace diagnostics")
            }
            "textDocument/signatureHelp" if !self.signature => Some("signature help"),
            "textDocument/codeAction" if !self.actions => Some("code actions"),
            "codeAction/resolve" if !self.resolve_action => Some("resolving code actions"),
            _ => self.navigation.unsupported(method),
        }
    }
}

/// End of the previous LF-normalized snapshot in LSP's zero-based UTF-16 coordinates.
fn end(text: &str) -> Value {
    let line = text.bytes().filter(|&b| b == b'\n').count();
    let character = text
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .encode_utf16()
        .count();
    json!({ "line": line, "character": character })
}

const INIT: u64 = 1;
const SHUTDOWN: u64 = 0;
const OUTLINE: &str = "textDocument/documentSymbol";

struct Pending {
    token: u64,
    incremental: Option<semantic::Incremental>,
    workspace: Option<Box<workspace_diagnostics::Batch>>,
    started: Instant,
    packet: Value,
    retries: u8,
    retry_at: Option<Instant>,
    revision: u64,
}

struct Session<'a> {
    wire: SyncSender<Value>,
    replies: apply::Channel,
    applying: Option<apply::Request>,
    notify: &'a dyn Fn(Event),
    folder: Value,
    uri_flavor: UriFlavor,
    local_process_id: bool,
    settings: Value,
    pending_settings_notify: bool,
    sync: Option<SyncOptions>,
    file_operations: files::Capabilities,
    queue: Vec<Op>,
    ends: HashMap<PathBuf, Value>,
    next_id: u64,
    revision: u64,
    pending: HashMap<u64, Pending>, // keyed by JSON-RPC ID
    // Debounce on the dispatcher thread, without sleeping on the event loop
    // or starting a new thread on every keystroke.
    symbols: Option<(Instant, u64, String)>,
    documents: HashMap<(&'static str, PathBuf), semantic::Scheduled>,
    inlays: HashMap<u64, inlay::Request>,
    highlights: HashMap<PathBuf, navigation::Request>,
    workspace: Option<workspace_diagnostics::Scheduled>,
}

impl<'a> Session<'a> {
    #[cfg(test)]
    fn new(wire: SyncSender<Value>, notify: &'a dyn Fn(Event), folder: Value) -> Self {
        Self::connected(wire, notify, folder, apply::Channel::new().0)
    }

    fn connected(
        wire: SyncSender<Value>,
        notify: &'a dyn Fn(Event),
        folder: Value,
        replies: apply::Channel,
    ) -> Self {
        Self {
            wire,
            replies,
            applying: None,
            notify,
            folder,
            uri_flavor: UriFlavor::Host,
            local_process_id: true,
            settings: default_settings(),
            pending_settings_notify: false,
            sync: None,
            file_operations: files::Capabilities::default(),
            queue: Vec::new(),
            ends: HashMap::new(),
            next_id: INIT + 1,
            revision: 0,
            pending: HashMap::new(),
            symbols: None,
            documents: HashMap::new(),
            inlays: HashMap::new(),
            highlights: HashMap::new(),
            workspace: None,
        }
    }

    pub(super) fn encode_uri(&self, path: &Path) -> Result<String, String> {
        self.uri_flavor.encode_path(path)
    }

    pub(super) fn decode_uri(&self, uri: &str) -> Option<PathBuf> {
        self.uri_flavor.decode_uri(uri)
    }

    fn apply_settings_overlay(&mut self, overlay: &Value) {
        if overlay.is_object() {
            merge_json(&mut self.settings, overlay);
        }
    }

    fn send(&self, value: Value) -> Result<(), String> {
        self.wire
            .try_send(value)
            .map_err(|e| format!("Language server write queue: {e}"))
    }

    #[cfg(test)]
    fn initialize(&self, rust: bool) -> Result<(), String> {
        self.initialize_with_options(
            rust,
            if rust {
                self.settings["rust-analyzer"].clone()
            } else {
                Value::Null
            },
        )
    }

    fn initialize_with_options(
        &self,
        rust: bool,
        initialization_options: Value,
    ) -> Result<(), String> {
        let process_id = if self.local_process_id {
            json!(std::process::id())
        } else {
            Value::Null
        };
        let mut packet = json!({
            "jsonrpc": "2.0", "id": INIT, "method": "initialize",
            "params": {
                "processId": process_id,
                "clientInfo": { "name": "Devet", "version": env!("CARGO_PKG_VERSION") },
                "rootUri": self.folder["uri"],
                "workspaceFolders": [self.folder],
                "initializationOptions": initialization_options,
                "capabilities": {
                    "general": { "positionEncodings": ["utf-16"] },
                    "workspace": {
                        "configuration": true, "workspaceFolders": true,
                        "applyEdit": true,
                        "fileOperations": files::client_capabilities(),
                        "semanticTokens":{"refreshSupport":true},
                        "inlayHint":{"refreshSupport":true},
                        "codeLens":{"refreshSupport":true},
                        "diagnostics":{"refreshSupport":true},
                        "symbol":{"symbolKind":{"valueSet": (1..=26).collect::<Vec<_>>()}},
                        "workspaceEdit": { "documentChanges": true, "resourceOperations":["create","rename","delete"], "changeAnnotationSupport":{"groupsOnLabel":false} }
                    },
                    "textDocument": {
                        "synchronization": { "didSave": true },
                        "semanticTokens":semantic::capabilities(),
                        "callHierarchy":{"dynamicRegistration":false},
                        "typeHierarchy":{"dynamicRegistration":false},
                        "documentHighlight":{"dynamicRegistration":false},
                        "selectionRange":{"dynamicRegistration":false},
                        "linkedEditingRange":{"dynamicRegistration":false},
                        "inlayHint":{"dynamicRegistration":false,
                            "resolveSupport":{"properties":[
                                "tooltip","textEdits","label.tooltip","label.location","label.command"
                            ]}
                        },
                        "completion": {
                            "completionItem": { "snippetSupport": true, "insertReplaceSupport": true },
                            "completionList": { "itemDefaults": ["editRange", "insertTextFormat"] }
                        },
                        "definition": { "linkSupport": true },
                        "declaration": { "linkSupport": true },
                        "typeDefinition": { "linkSupport": true },
                        "implementation": { "linkSupport": true },
                        "hover": {"contentFormat":["plaintext","markdown"]},
                        "signatureHelp": {
                            "dynamicRegistration":false,
                            "contextSupport":true,
                            "signatureInformation":{
                                "documentationFormat":["plaintext","markdown"],
                                "parameterInformation":{"labelOffsetSupport":true},
                                "activeParameterSupport":true
                            }
                        },
                        "codeAction":{
                            "codeActionLiteralSupport":{"codeActionKind":{"valueSet":[
                                "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                                "refactor.rewrite", "source", "source.organizeImports", "source.fixAll"
                            ]}},
                            "dataSupport":true,"isPreferredSupport":true,"honorsChangeAnnotations":true,
                            "resolveSupport":{"properties":["edit"]}
                        },
                        "rename": { "prepareSupport": true, "prepareSupportDefaultBehavior": 1, "honorsChangeAnnotations":true },
                        "references": {},
                        "formatting": { "dynamicRegistration": false },
                        "documentSymbol": {
                            "hierarchicalDocumentSymbolSupport": true,
                            "symbolKind": { "valueSet": (1..=26).collect::<Vec<_>>() }
                        },
                        "publishDiagnostics": {
                            "versionSupport": true, "dataSupport":true, "relatedInformation":true
                        },
                        "codeLens":{"dynamicRegistration":false},
                        "documentLink":{"dynamicRegistration":false,"tooltipSupport":true}
                    }
                }
            }
        });
        packet["params"]["capabilities"]["textDocument"]["diagnostic"] = json!({
            "dynamicRegistration":false,"relatedDocumentSupport":true,
            "dataSupport":true,"relatedInformation":true
        });
        if rust {
            // rust-analyzer gates generation of runnable and reference lenses
            // on this client-side command list in addition to its lens settings.
            packet["params"]["capabilities"]["experimental"] = json!({
                "commands":{"commands":["rust-analyzer.runSingle","rust-analyzer.debugSingle","rust-analyzer.showReferences"]}
            });
        }
        self.send(packet)
    }

    fn notice(&self, method: &str, params: Value) -> Result<(), String> {
        // Move rather than reserialize whole document snapshots between envelopes.
        let mut msg = json!({"jsonrpc": "2.0", "method": method});
        msg["params"] = params;
        self.send(msg)
    }

    fn publish(&self, p: Pending, result: Result<Value, String>) {
        let token = p.token;
        let event = match p.packet["method"].as_str() {
            Some(semantic::METHOD | semantic::DELTA) => Event::SemanticTokens {
                token,
                data: result.as_ref().ok().and_then(|body| {
                    semantic::snapshot(
                        body,
                        match p.incremental.as_ref() {
                            Some(semantic::Incremental::Delta(base)) => Some(base),
                            _ => None,
                        },
                        self.sync.as_ref().is_some_and(|sync| sync.semantic_delta),
                    )
                }),
            },
            Some(inlay::METHOD) => Event::InlayHints {
                token,
                data: result
                    .ok()
                    .and_then(|v| inlay::decode_for(v, self.uri_flavor)),
            },
            Some(inlay::RESOLVE) => Event::Reply {
                token,
                result: result.and_then(inlay::bounded_reply),
            },
            Some(lens::METHOD) => Event::Reply {
                token,
                result: result.and_then(|v| lens::LIST.bounded_list(v)),
            },
            Some(links::METHOD) => Event::Reply {
                token,
                result: result.and_then(|v| links::LIST.bounded_list(v)),
            },
            Some(lens::RESOLVE | links::RESOLVE) => Event::Reply {
                token,
                result: result.and_then(list::bounded_reply),
            },
            Some(diagnostics::METHOD) => Event::Reply {
                token,
                result: result.and_then(diagnostics::bounded_reply),
            },
            Some(workspace_diagnostics::METHOD) => Event::Reply {
                token,
                result: result.and_then(|value| {
                    p.workspace
                        .ok_or("Missing workspace diagnostic request")?
                        .finish(value)
                }),
            },
            _ => Event::Reply { token, result },
        };
        (self.notify)(event);
    }

    fn expire(&mut self) -> Result<(), String> {
        self.dispatch_highlights(Instant::now())?;
        self.dispatch_symbols(Instant::now())?;
        self.dispatch_documents(Instant::now())?;
        self.dispatch_inlays(Instant::now())?;
        self.dispatch_workspace(Instant::now())?;
        while let Some((&id, _)) = self
            .pending
            .iter()
            .find(|(_, p)| p.started.elapsed() > Duration::from_secs(30))
        {
            let expired = self.pending.remove(&id).unwrap();
            self.notice("$/cancelRequest", json!({ "id": id }))?;
            self.publish(expired, Err("Language server request timed out".into()));
        }
        self.retry_due(Instant::now())
    }

    // An index rebuild can invalidate a read while the editor still has the
    // same buffer. Keep the original timeout and token, but use a fresh wire ID.
    fn retry_due(&mut self, now: Instant) -> Result<(), String> {
        while let Some((&id, _)) = self
            .pending
            .iter()
            .find(|(_, p)| p.retry_at.is_some_and(|t| t <= now))
        {
            let mut p = self.pending.remove(&id).unwrap();
            if p.revision != self.revision {
                self.publish(p, Err("Content modified".into()));
                continue;
            }
            p.retry_at = None;
            let next = self.next_id;
            self.next_id += 1;
            p.packet["id"] = json!(next);
            if p.workspace.is_some() {
                p.workspace = Some(workspace_diagnostics::Batch::start(
                    &mut p.packet,
                    next,
                    self.uri_flavor,
                ));
            }
            self.send(p.packet.clone())?;
            self.pending.insert(next, p);
        }
        Ok(())
    }

    fn dispatch_symbols(&mut self, now: Instant) -> Result<(), String> {
        if let Some((_, token, query)) = self.symbols.take_if(|(due, _, _)| *due <= now) {
            self.work(Op::Request(
                token,
                "workspace/symbol".into(),
                json!({"query":query}),
            ))?;
        }
        Ok(())
    }

    fn work(&mut self, op: Op) -> Result<(), String> {
        if let Op::WorkspaceDiagnostics(token, previous) = op {
            return self.schedule_workspace(token, previous);
        }
        if matches!(&op, Op::Request(_, method, _) if method == workspace_diagnostics::METHOD) {
            self.cancel_workspace()?;
        }
        if let Op::Inlay(token, path, range) = op {
            self.inlays.insert(token, inlay::Request::new(path, range));
            return Ok(());
        }
        if let Op::Semantic(token, path) = op {
            self.schedule_semantic(token, path, None);
            return Ok(());
        }
        if let Op::SemanticDelta(token, path, previous) = op {
            self.schedule_semantic(token, path, Some(semantic::Incremental::Delta(previous)));
            return Ok(());
        }
        if let Op::SemanticRecovery(token, path) = op {
            self.schedule_semantic(token, path, Some(semantic::Incremental::Recovery));
            return Ok(());
        }
        if let Op::Outline(token, path, delay) = op {
            self.documents
                .insert((OUTLINE, path), semantic::Scheduled::new(token, delay));
            return Ok(());
        }
        if let Op::Symbols(token, query) = op {
            self.symbols = Some((Instant::now() + Duration::from_millis(200), token, query));
            return Ok(());
        }
        if let Op::UpdateSettings(overlay) = op {
            if overlay.is_object() {
                self.settings = default_settings();
                self.apply_settings_overlay(&overlay);
                if self.sync.is_some() {
                    self.pending_settings_notify = false;
                    self.notice(
                        "workspace/didChangeConfiguration",
                        json!({ "settings": self.settings }),
                    )?;
                } else {
                    self.pending_settings_notify = true;
                }
            }
            return Ok(());
        }
        if let Op::Cancel(token) = op {
            let _ = self.workspace.take_if(|job| job.token == token);
            self.highlights.retain(|_, request| request.token != token);
            self.inlays.remove(&token);
            self.documents.retain(|_, job| job.token != token);
            let _ = self.symbols.take_if(|(_, t, _)| *t == token);
            self.queue.retain(|op| !matches!(op,
                Op::Request(t, ..) | Op::Highlights(t, ..) | Op::DocumentList(t, ..) if *t == token
            ));
            if let Some((&id, _)) = self.pending.iter().find(|(_, p)| p.token == token) {
                self.pending.remove(&id);
                self.notice("$/cancelRequest", json!({ "id": id }))?;
            }
            return Ok(());
        }
        if let Op::Request(token, method, params) = &op
            && let Err(error) = match method.as_str() {
                inlay::RESOLVE => inlay::validate_request_for(params, self.uri_flavor),
                lens::METHOD | lens::RESOLVE => {
                    lens::LIST.validate_request_for(method, params, self.uri_flavor)
                }
                links::METHOD | links::RESOLVE => {
                    links::LIST.validate_request_for(method, params, self.uri_flavor)
                }
                diagnostics::METHOD => diagnostics::validate_request_for(params, self.uri_flavor),
                workspace_diagnostics::METHOD => {
                    workspace_diagnostics::validate_request_for(params, self.uri_flavor)
                }
                _ => navigation::validate_ranges_request_for(method, params, self.uri_flavor),
            }
        {
            (self.notify)(Event::Reply {
                token: *token,
                result: Err(error),
            });
            return Ok(());
        }
        if self.sync.is_none() {
            if let Op::DocumentList(_, path, method, _) = &op {
                self.queue.retain(|prior| {
                    !matches!(prior,
                        Op::DocumentList(_,old,previous,_) if old==path && previous==method
                    )
                });
            }
            if let Op::Highlights(_, path, ..) = &op {
                self.queue
                    .retain(|prior| !matches!(prior,Op::Highlights(_,old,..) if old==path));
            }
            // A slow initialize need not retain a full buffer per keystroke.
            // Never coalesce across a request, save or other ordering boundary.
            if let Op::Change(path, ..) = &op
                && matches!(self.queue.last(), Some(Op::Change(old, ..)) if path == old)
            {
                self.queue.pop();
            }
            self.queue.push(op);
            return Ok(());
        }
        if let Op::DocumentList(token, path, method, previous) = op {
            let delay = if method == diagnostics::METHOD {
                180
            } else {
                160
            };
            let mut job = semantic::Scheduled::new(token, Duration::from_millis(delay));
            job.previous = previous;
            self.documents.insert((method, path), job);
            return Ok(());
        }
        if let Op::Highlights(token, path, line, character) = op {
            self.cancel_navigation(&path, false)?;
            self.highlights
                .insert(path, navigation::Request::new(token, line, character));
            return Ok(());
        }
        if !matches!(op, Op::Request(..)) {
            self.revision += 1;
        }
        if let Op::Open(path, ..) | Op::Change(path, ..) | Op::Close(path) = &op {
            self.documents.retain(|(method, document), job| {
                if document == path
                    && matches!(*method, lens::METHOD | links::METHOD | diagnostics::METHOD)
                {
                    (self.notify)(Event::Reply {
                        token: job.token,
                        result: Err("Content modified".into()),
                    });
                    return false;
                }
                true
            });
            self.cancel_navigation(path, true)?;
        }
        let sync = self
            .sync
            .as_ref()
            .expect("operations queued until initialized");
        match op {
            Op::FileNotice(method, params) => {
                if self.file_operations.supports_notice(method) {
                    self.notice(method, params)?;
                }
            }
            Op::Open(path, language, version, text) => {
                let uri = self.encode_uri(&path)?;
                if sync.change == 2 {
                    self.ends.insert(path, end(&text));
                }
                if sync.open_close {
                    let mut params = json!({
                        "textDocument": { "uri": uri, "languageId": language, "version": version }
                    });
                    params["textDocument"]["text"] = Value::String(text);
                    self.notice("textDocument/didOpen", params)?;
                }
            }
            Op::Change(path, version, text) if sync.change > 0 => {
                let uri = self.encode_uri(&path)?;
                let mut change = json!({});
                if sync.change == 2 {
                    let last = self
                        .ends
                        .insert(path, end(&text))
                        .ok_or("Change before didOpen")?;
                    change["range"] =
                        json!({ "start": { "line": 0, "character": 0 }, "end": last });
                }
                change["text"] = Value::String(text);
                let mut params = json!({"textDocument": { "uri": uri, "version": version }});
                params["contentChanges"] = Value::Array(vec![change]);
                self.notice("textDocument/didChange", params)?;
            }
            Op::Save(path, text) => {
                if let Some(include) = sync.save {
                    let mut params = json!({ "textDocument": { "uri": self.encode_uri(&path)? } });
                    if include {
                        params["text"] = Value::String(text);
                    }
                    self.notice("textDocument/didSave", params)?;
                }
            }
            Op::Close(path) => {
                self.inlays.retain(|_, req| req.path != path);
                self.documents.retain(|(_, document), _| *document != path);
                self.ends.remove(&path);
                if sync.open_close {
                    self.notice(
                        "textDocument/didClose",
                        json!({ "textDocument": { "uri": self.encode_uri(&path)? } }),
                    )?;
                }
            }
            Op::Request(token, method, _)
                if method == "textDocument/prepareRename" && !sync.prepare_rename =>
            {
                // Older providers implement only rename. Let the editor find
                // the identifier, but still delegate the edits to the server.
                (self.notify)(Event::Reply {
                    token,
                    result: Ok(json!({"defaultBehavior":true})),
                });
            }
            Op::Request(token, method, mut params) => {
                if files::is_request(&method) && !self.file_operations.supports(&method) {
                    (self.notify)(Event::Reply {
                        token,
                        result: Err("File operation registration is no longer active".into()),
                    });
                    return Ok(());
                }
                if let Some(feature) = sync.unsupported(&method) {
                    if matches!(method.as_str(), semantic::METHOD | semantic::DELTA) {
                        (self.notify)(Event::SemanticTokens { token, data: None });
                    } else if method == inlay::METHOD {
                        (self.notify)(Event::InlayHints { token, data: None });
                    } else {
                        (self.notify)(Event::Reply {
                            token,
                            result: Err(format!("The language server does not support {feature}")),
                        });
                    }
                    return Ok(());
                }
                if matches!(
                    method.as_str(),
                    diagnostics::METHOD | workspace_diagnostics::METHOD
                ) && let Some(provider) = &sync.diagnostics
                {
                    provider.configure(&mut params);
                }
                self.send_request(token, &method, params, None)?;
            }
            Op::Change(..)
            | Op::UpdateSettings(_)
            | Op::Cancel(_)
            | Op::Symbols(..)
            | Op::Semantic(..)
            | Op::SemanticDelta(..)
            | Op::SemanticRecovery(..)
            | Op::Outline(..)
            | Op::DocumentList(..)
            | Op::WorkspaceDiagnostics(..)
            | Op::Highlights(..)
            | Op::Inlay(..) => {}
        }
        Ok(())
    }

    fn send_request(
        &mut self,
        token: u64,
        method: &str,
        params: Value,
        incremental: Option<semantic::Incremental>,
    ) -> Result<(), String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut packet = json!({"jsonrpc":"2.0","id":id,"method":method});
        packet["params"] = params;
        let workspace = (method == workspace_diagnostics::METHOD)
            .then(|| workspace_diagnostics::Batch::start(&mut packet, id, self.uri_flavor));
        if workspace.is_some() && !workspace_diagnostics::fits(&packet["params"]) {
            (self.notify)(Event::Reply {
                token,
                result: Err("Workspace diagnostic request is too large".into()),
            });
            return Ok(());
        }
        self.send(packet.clone())?;
        self.pending.insert(
            id,
            Pending {
                token,
                incremental,
                workspace,
                started: Instant::now(),
                packet,
                retries: 0,
                retry_at: None,
                revision: self.revision,
            },
        );
        Ok(())
    }

    fn receive(&mut self, mut msg: Value) -> Result<(), String> {
        if let Some(method) = msg["method"].as_str() {
            if method == "workspace/applyEdit" {
                if msg.get("id").is_none() {
                    return Ok(());
                }
                let id = msg["id"].take();
                return self.apply_edit(id, msg["params"].take());
            }
            if let Some(id) = msg.get("id") {
                return self.respond(id, method, &msg["params"]);
            }
            if method == "$/cancelRequest" {
                return self.cancel_apply(&msg["params"]["id"]);
            }
            if method == "$/progress" {
                return self.workspace_progress(&mut msg["params"]);
            }
            if method == "textDocument/publishDiagnostics" {
                let p = &mut msg["params"];
                if let Some(path) = p["uri"].as_str().and_then(|u| self.decode_uri(u))
                    && p["diagnostics"].is_array()
                {
                    (self.notify)(Event::Diagnostics {
                        path,
                        version: p["version"].as_i64(),
                        items: p["diagnostics"].take(),
                    });
                }
            }
            return Ok(());
        }
        let Some(id) = msg["id"].as_u64() else {
            return Ok(());
        };
        let result = if !msg["error"].is_null() {
            Err(msg["error"]["message"]
                .as_str()
                .unwrap_or("Language server error")
                .to_owned())
        } else {
            msg.get_mut("result")
                .map(Value::take)
                .ok_or_else(|| "Invalid JSON-RPC response".to_owned())
        };
        if id == INIT && self.sync.is_none() {
            let init = result?;
            if !init["capabilities"].is_object() {
                return Err("Missing language server capabilities".into());
            }
            let sync = SyncOptions::from_server(&init["capabilities"])?;
            self.file_operations.initialize(&init["capabilities"]);
            if !self.file_operations.is_empty() {
                (self.notify)(Event::FileOperations(self.file_operations.clone()));
            }
            let semantic = if sync.semantic {
                SemanticLegend::parse(&init["capabilities"]["semanticTokensProvider"]["legend"])
            } else {
                None
            };
            if sync.hover
                || sync.inlay
                || sync.lenses
                || sync.links
                || sync.diagnostics.is_some()
                || sync.document_symbols
                || semantic.is_some()
                || sync.navigation != navigation::Capabilities::default()
            {
                (self.notify)(Event::Features {
                    navigation: sync.navigation,
                    hover: sync.hover,
                    inlay: sync.inlay,
                    inlay_resolve: sync.inlay_resolve,
                    lenses: sync.lenses,
                    lens_resolve: sync.lens_resolve,
                    links: sync.links,
                    link_resolve: sync.link_resolve,
                    pull_diagnostics: sync.diagnostics.is_some(),
                    workspace_diagnostics: sync.diagnostics.as_ref().is_some_and(|p| p.workspace),
                    inter_file: sync.diagnostics.as_ref().is_some_and(|p| p.inter_file),
                    outline: sync.document_symbols,
                    semantic,
                });
            }
            if sync.signature {
                let provider = &init["capabilities"]["signatureHelpProvider"];
                (self.notify)(Event::SignatureTriggers {
                    triggers: signature_characters(&provider["triggerCharacters"]),
                    retriggers: signature_characters(&provider["retriggerCharacters"]),
                });
            }
            self.sync = Some(sync);
            self.notice("initialized", json!({}))?;
            if std::mem::take(&mut self.pending_settings_notify) {
                self.notice(
                    "workspace/didChangeConfiguration",
                    json!({ "settings": self.settings }),
                )?;
            }
            for op in std::mem::take(&mut self.queue) {
                self.work(op)?;
            }
            (self.notify)(Event::Ready);
        } else if let Some(p) = self.pending.get_mut(&id) {
            if p.retry_at.is_some() {
                return Ok(());
            }
            let retrigger = matches!(
                p.packet["method"].as_str(),
                Some(diagnostics::METHOD | workspace_diagnostics::METHOD)
            ) && msg["error"]["code"] == -32802
                && msg["error"]["data"]["retriggerRequest"] == true;
            if (msg["error"]["code"] == -32801 || retrigger)
                && p.incremental.is_none()
                && p.revision == self.revision
                && p.retries < 3
                && matches!(
                    p.packet["method"].as_str(),
                    Some(
                        "textDocument/definition"
                            | "textDocument/declaration"
                            | "textDocument/typeDefinition"
                            | "textDocument/implementation"
                            | "textDocument/hover"
                            | "textDocument/signatureHelp"
                            | "textDocument/codeAction"
                            | "codeAction/resolve"
                            | "textDocument/completion"
                            | "textDocument/references"
                            | OUTLINE
                            | navigation::HIGHLIGHTS
                            | navigation::SELECTION
                            | navigation::LINKED
                            | navigation::PREPARE_CALLS
                            | navigation::PREPARE_TYPES
                            | navigation::INCOMING
                            | navigation::OUTGOING
                            | navigation::SUPERTYPES
                            | navigation::SUBTYPES
                            | semantic::METHOD
                            | inlay::METHOD
                            | inlay::RESOLVE
                            | lens::METHOD
                            | lens::RESOLVE
                            | links::METHOD
                            | links::RESOLVE
                            | diagnostics::METHOD
                            | workspace_diagnostics::METHOD
                            | "workspace/symbol"
                            | "textDocument/formatting"
                            | "textDocument/prepareRename"
                            | "textDocument/rename"
                    )
                )
            {
                p.retries += 1;
                p.retry_at =
                    Some(Instant::now() + Duration::from_millis(120 * u64::from(p.retries)));
                return Ok(());
            }
            let completed = self.pending.remove(&id).unwrap();
            self.publish(completed, result);
        }
        Ok(())
    }

    fn respond(&mut self, id: &Value, method: &str, params: &Value) -> Result<(), String> {
        let result = match method {
            "client/registerCapability" | "client/unregisterCapability" if self.sync.is_some() => {
                return self.register_file_operations(id, method, params);
            }
            "workspace/codeLens/refresh" => {
                if self.sync.as_ref().is_some_and(|caps|caps.lenses) {(self.notify)(Event::RefreshCodeLens);}
                Value::Null
            }
            "workspace/inlayHint/refresh" => {
                if self.sync.as_ref().is_some_and(|caps|caps.inlay) {(self.notify)(Event::RefreshInlayHints);}
                Value::Null
            }
            "workspace/semanticTokens/refresh" => {
                if self.sync.as_ref().is_some_and(|caps|caps.semantic) {(self.notify)(Event::RefreshSemanticTokens);}
                Value::Null
            }
            "workspace/diagnostic/refresh" => {
                if self.sync.as_ref().is_some_and(|caps|caps.diagnostics.is_some()) {
                    (self.notify)(Event::RefreshDiagnostics);
                }
                Value::Null
            }
            "workspace/configuration" => Value::Array(
                params["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|item| configuration_from(&self.settings, item))
                    .collect(),
            ),
            "workspace/workspaceFolders" => json!([self.folder]),
            "window/workDoneProgress/create" | "window/showMessageRequest" => Value::Null,
            _ => return self.send(json!({
                "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not supported" }
            })),
        };
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    fn stop(&self, rx: &Receiver<Input>, control: &mut dyn TransportControl) {
        if self
            .send(json!({ "jsonrpc": "2.0", "id": SHUTDOWN, "method": "shutdown" }))
            .is_err()
        {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(450);
        while Instant::now() < deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Input::Incoming(msg))
                    if msg["id"] == SHUTDOWN && msg.get("method").is_none() =>
                {
                    let _ = self.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
                    while Instant::now() < deadline && control.poll_exit().is_none() {
                        thread::sleep(Duration::from_millis(10));
                    }
                    return;
                }
                Ok(Input::Failed(_)) | Err(_) => return,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn byte_framing_handles_unicode_and_rejects_broken_frames() {
        let msg = json!({ "result": "中文😀é" });
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &msg).unwrap();
        bytes.extend_from_slice(b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: 2\r\n\r\n{}");
        let mut reader = bytes.as_slice();
        assert_eq!(read_frame(&mut reader).unwrap(), msg);
        assert_eq!(read_frame(&mut reader).unwrap(), json!({}));
        assert_eq!(
            read_frame(&mut reader).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        for input in [
            "\r\n",
            "Content-Length: 42\r\n\r\n{}",
            "Content-Length: 999999999\r\n\r\n",
            "Content-Length: 2\r\ncontent-length: 2\r\n\r\n{}",
        ] {
            assert!(read_frame(&mut input.as_bytes()).is_err());
        }
    }

    #[test]
    fn capabilities_and_configuration_agree_on_rust_settings() {
        let (tx, rx) = mpsc::sync_channel(10);
        let mut session = Session::new(tx, &|_| {}, json!({"uri": "file:///tmp", "name": "tmp"}));
        session.initialize(true).unwrap();
        let init = rx.try_recv().unwrap();
        let params = &init["params"];
        let caps = &params["capabilities"];
        assert_eq!(caps["general"]["positionEncodings"], json!(["utf-16"]));
        assert_eq!(caps["workspace"]["applyEdit"], true);
        assert_eq!(caps["workspace"]["workspaceEdit"]["documentChanges"], true);
        assert_eq!(
            caps["workspace"]["workspaceEdit"]["resourceOperations"],
            json!(["create", "rename", "delete"])
        );
        assert_eq!(
            caps["workspace"]["workspaceEdit"]["changeAnnotationSupport"]["groupsOnLabel"],
            false
        );
        assert_eq!(
            caps["textDocument"]["codeAction"]["honorsChangeAnnotations"],
            true
        );
        assert_eq!(caps["textDocument"]["rename"]["prepareSupport"], true);
        assert_eq!(
            caps["textDocument"]["rename"]["honorsChangeAnnotations"],
            true
        );
        assert_eq!(
            caps["textDocument"]["documentSymbol"]["hierarchicalDocumentSymbolSupport"],
            true
        );
        assert!(caps["textDocument"]["formatting"].is_object());
        assert_eq!(
            caps["textDocument"]["hover"]["contentFormat"][0],
            "plaintext"
        );
        let signature = &caps["textDocument"]["signatureHelp"];
        assert_eq!(signature["dynamicRegistration"], false);
        assert_eq!(signature["contextSupport"], true);
        let information = &signature["signatureInformation"];
        assert_eq!(information["activeParameterSupport"], true);
        assert_eq!(
            information["parameterInformation"]["labelOffsetSupport"],
            true
        );
        assert_eq!(
            information["documentationFormat"],
            json!(["plaintext", "markdown"])
        );
        assert_eq!(
            caps["textDocument"]["codeAction"]["resolveSupport"]["properties"],
            json!(["edit"])
        );
        assert_eq!(
            caps["textDocument"]["completion"]["completionItem"]["snippetSupport"],
            true
        );
        assert_eq!(
            caps["textDocument"]["completion"]["completionList"]["itemDefaults"],
            json!(["editRange", "insertTextFormat"])
        );
        assert_eq!(caps["workspace"]["inlayHint"]["refreshSupport"], true);
        assert!(caps["textDocument"]["inlayHint"].is_object());
        assert_eq!(params["initializationOptions"]["checkOnSave"], false);
        session.receive(json!({"id": "config", "method": "workspace/configuration", "params": {
            "items": [{"section":"rust-analyzer"}, {"section":"rust-analyzer.cargo.buildScripts.enable"},
                {"section":"rust-analyzer.procMacro.enable"}, {"section":"not.a.setting"}]
        }})).unwrap();
        let reply = rx.try_recv().unwrap();
        assert_eq!(reply["id"], "config");
        assert_eq!(
            reply["result"],
            json!([params["initializationOptions"], false, false, null])
        );
        session
            .receive(json!({"id": 99, "method": "unknown"}))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["error"]["code"], -32601);
        assert!(SyncOptions::from_server(&json!({"positionEncoding":"utf-8"})).is_err());
    }

    fn path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("测试 1.rs")
    }

    #[test]
    fn queued_document_requests_respect_boolean_and_options_providers() {
        for provider in [json!(false), Value::Null, json!(true), json!({})] {
            let (tx, rx) = mpsc::sync_channel(8);
            let replies = RefCell::new(Vec::new());
            let notify = |event| {
                if let Event::Reply { token, result } = event {
                    assert!(result.is_err());
                    replies.borrow_mut().push(token);
                }
            };
            let mut session = Session::new(tx, &notify, Value::Null);
            for (token, method) in [
                (7, "textDocument/formatting"),
                (8, "textDocument/documentSymbol"),
                (9, "textDocument/hover"),
                (10, "textDocument/signatureHelp"),
                (11, "textDocument/codeAction"),
            ] {
                session
                    .work(Op::Request(token, method.into(), json!({})))
                    .unwrap();
            }
            session
                .receive(json!({"id":INIT, "result":{"capabilities":{
                    "documentFormattingProvider":provider, "documentSymbolProvider":provider,
                    "hoverProvider":provider,"signatureHelpProvider":provider,"codeActionProvider":provider
                }}}))
                .unwrap();
            assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
            if provider == true || provider.is_object() {
                assert_eq!(rx.try_recv().unwrap()["method"], "textDocument/formatting");
                assert_eq!(
                    rx.try_recv().unwrap()["method"],
                    "textDocument/documentSymbol"
                );
                for method in [
                    "textDocument/hover",
                    "textDocument/signatureHelp",
                    "textDocument/codeAction",
                ] {
                    assert_eq!(rx.try_recv().unwrap()["method"], method);
                }
                assert!(replies.borrow().is_empty());
            } else {
                assert!(rx.try_recv().is_err());
                assert_eq!(*replies.borrow(), [7, 8, 9, 10, 11]);
            }
        }
    }

    #[test]
    fn resolve_preserves_provider_data_and_requires_an_advertised_capability() {
        let original = json!({"title":"Refactor","data":{"opaque":["x",2]}});
        for supported in [true, false] {
            let (tx, rx) = mpsc::sync_channel(4);
            let replies = RefCell::new(Vec::new());
            let notify = |event| replies.borrow_mut().push(event);
            let mut session = Session::new(tx, &notify, Value::Null);
            session.receive(json!({"id":INIT,"result":{"capabilities":{"codeActionProvider":{"resolveProvider":supported}}}})).unwrap();
            assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
            session
                .work(Op::Request(
                    4,
                    "codeAction/resolve".into(),
                    original.clone(),
                ))
                .unwrap();
            if supported {
                let packet = rx.try_recv().unwrap();
                assert_eq!(packet["method"], "codeAction/resolve");
                assert_eq!(packet["params"], original);
            } else {
                assert!(rx.try_recv().is_err());
                assert!(matches!(
                    replies.borrow().last(),
                    Some(Event::Reply {
                        token: 4,
                        result: Err(_)
                    })
                ));
            }
        }
    }

    #[test]
    fn prepare_rename_only_goes_to_a_provider_that_supports_it() {
        for supported in [false, true] {
            let (tx, rx) = mpsc::sync_channel(4);
            let events = RefCell::new(Vec::new());
            let notify = |event| events.borrow_mut().push(event);
            let mut session = Session::new(tx, &notify, Value::Null);
            session
                .work(Op::Request(
                    7,
                    "textDocument/prepareRename".into(),
                    json!({}),
                ))
                .unwrap();
            session
                .receive(json!({"id":INIT,"result":{"capabilities":{
                    "renameProvider":{"prepareProvider":supported}
                }}}))
                .unwrap();
            assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
            if supported {
                assert_eq!(
                    rx.try_recv().unwrap()["method"],
                    "textDocument/prepareRename"
                );
            } else {
                assert!(rx.try_recv().is_err());
                assert!(events.borrow().iter().any(|event|
                    matches!(event, Event::Reply { token:7, result:Ok(v) } if v["defaultBehavior"] == true)
                ));
            }
        }
    }

    #[test]
    fn incremental_edit_uses_previous_utf16_end_and_respects_save_options() {
        let (tx, rx) = mpsc::sync_channel(10);
        let mut session = Session::new(tx, &|_| {}, Value::Null);
        session
            .work(Op::Open(path(), "rust".into(), 1, "a\n😀中".into()))
            .unwrap();
        session.work(Op::Change(path(), 2, "b".into())).unwrap();
        session.work(Op::Change(path(), 3, "c\n".into())).unwrap();
        assert!(rx.try_recv().is_err());
        session
            .receive(
                json!({"id": INIT, "result":{"capabilities":{"textDocumentSync":{
                    "openClose":true,"change":2,"save":{"includeText":true}
                }}}}),
            )
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        let open = rx.try_recv().unwrap();
        assert_eq!(open["method"], "textDocument/didOpen");
        assert_eq!(open["params"]["textDocument"]["languageId"], "rust");
        let change = rx.try_recv().unwrap();
        assert_eq!(change["params"]["textDocument"]["version"], 3);
        assert_eq!(
            change["params"]["contentChanges"][0]["range"]["end"],
            json!({"line":1,"character":3})
        );
        session.work(Op::Change(path(), 4, "new".into())).unwrap();
        assert_eq!(
            rx.try_recv().unwrap()["params"]["contentChanges"][0]["range"]["end"],
            json!({"line":1,"character":0})
        );
        session.work(Op::Save(path(), "new".into())).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["text"], "new");
        session.work(Op::Close(path())).unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "textDocument/didClose");
        assert!(session.ends.is_empty());
    }

    #[test]
    fn signature_capabilities_arrive_once_before_ready_and_keep_retriggers_separate() {
        let (tx, rx) = mpsc::sync_channel(4);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut session = Session::new(tx, &notify, Value::Null);
        let params = json!({
            "textDocument":{"uri":"file:///tmp/demo.rs"},
            "position":{"line":3,"character":11},
            "context":{"triggerKind":2,"triggerCharacter":")","isRetrigger":true,
                "activeSignatureHelp":{"activeSignature":1,"signatures":[{"label":"a()"},{"label":"b()"}]}}
        });
        session
            .work(Op::Request(
                17,
                "textDocument/signatureHelp".into(),
                params.clone(),
            ))
            .unwrap();
        assert!(rx.try_recv().is_err());
        let init = json!({"id":INIT,"result":{"capabilities":{
            "hoverProvider":true,
            "signatureHelpProvider":{
                "triggerCharacters":["(",",","<","bad",1,null,"(", "\r",""],
                "retriggerCharacters":[",",")",")","😁","，","\0","e\u{301}",{},false]
            }
        }}});
        session.receive(init.clone()).unwrap();
        session.receive(init).unwrap();
        assert!(matches!(
            events.borrow().as_slice(),
            [Event::Features { hover:true, .. }, Event::SignatureTriggers { triggers, retriggers }, Event::Ready]
                if triggers.as_slice() == ["(", ",", "<"] && retriggers.as_slice() == [",", ")", "😁", "，"]
        ));
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        let request = rx.try_recv().unwrap();
        assert_eq!(request["method"], "textDocument/signatureHelp");
        assert_eq!(request["params"], params);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn signatures_can_be_manual_only_or_retrigger_only() {
        for (provider, expected) in [
            (json!(true), Some(vec![])),
            (json!({}), Some(vec![])),
            (
                json!({"triggerCharacters":[], "retriggerCharacters":null}),
                Some(vec![]),
            ),
            (
                json!({"triggerCharacters":"(", "retriggerCharacters":[")"]}),
                Some(vec![")"]),
            ),
            (json!(false), None),
            (Value::Null, None),
            (json!([]), None),
        ] {
            let (tx, _rx) = mpsc::sync_channel(4);
            let events = RefCell::new(Vec::new());
            let notify = |event| events.borrow_mut().push(event);
            let mut session = Session::new(tx, &notify, Value::Null);
            session
                .receive(json!({"id":INIT,"result":{"capabilities":{
                    "signatureHelpProvider":provider
                }}}))
                .unwrap();
            if let Some(expected) = expected {
                assert!(matches!(
                    events.borrow().as_slice(),
                    [Event::SignatureTriggers { triggers, retriggers }, Event::Ready]
                        if triggers.is_empty() && retriggers.as_slice() == expected.as_slice()
                ));
            } else {
                assert!(matches!(events.borrow().as_slice(), [Event::Ready]));
            }
        }
    }

    #[test]
    fn signature_character_budget_counts_only_distinct_valid_scalars() {
        let mut items = vec![json!(""), json!("\t"), json!("x".repeat(8192)), json!(null)];
        items.extend((0..100).map(|_| json!("(")));
        items.extend((0..100).map(|n| json!(char::from_u32(0x4e00 + n).unwrap())));
        let characters = signature_characters(&Value::Array(items));
        assert_eq!(characters.len(), 64);
        assert_eq!(characters[0], "(");
        assert_eq!(characters[1], "一");
        assert_eq!(characters[63], "\u{4e3e}");
    }

    #[test]
    fn workspace_search_debounces_and_cancels_before_and_after_dispatch() {
        let (tx, rx) = mpsc::sync_channel(10);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut session = Session::new(tx, &notify, Value::Null);
        session
            .receive(json!({"id":INIT,"result":{"capabilities":{
                "workspaceSymbolProvider":{}
            }}}))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        assert!(matches!(events.borrow().as_slice(), [Event::Ready]));
        let before = Instant::now();
        session.work(Op::Symbols(1, "p".into())).unwrap();
        session.dispatch_symbols(before).unwrap();
        assert!(rx.try_recv().is_err());
        session.work(Op::Cancel(1)).unwrap();
        session
            .dispatch_symbols(Instant::now() + Duration::from_secs(1))
            .unwrap();
        assert!(rx.try_recv().is_err());
        session.work(Op::Symbols(2, "pr".into())).unwrap();
        session.work(Op::Symbols(3, "print".into())).unwrap();
        session
            .dispatch_symbols(Instant::now() + Duration::from_secs(1))
            .unwrap();
        let sent = rx.try_recv().unwrap();
        assert_eq!(sent["method"], "workspace/symbol");
        assert_eq!(sent["params"], json!({"query":"print"}));
        assert!(rx.try_recv().is_err());
        session.work(Op::Cancel(3)).unwrap();
        let cancel = rx.try_recv().unwrap();
        assert_eq!(cancel["method"], "$/cancelRequest");
        assert_eq!(cancel["params"]["id"], sent["id"]);
        session
            .receive(json!({"id":sent["id"],"result":[]}))
            .unwrap();
        assert_eq!(events.borrow().len(), 1);
        assert!(
            SyncOptions::from_server(&json!({}))
                .unwrap()
                .unsupported("workspace/symbol")
                .is_some()
        );
    }

    #[test]
    fn content_modified_retries_by_token_until_a_document_changes() {
        for method in [
            "textDocument/definition",
            "textDocument/hover",
            "textDocument/signatureHelp",
            "workspace/symbol",
            "textDocument/codeAction",
            "codeAction/resolve",
        ] {
            check_retry(method);
        }
    }

    fn check_retry(method: &str) {
        let (tx, rx) = mpsc::sync_channel(10);
        let events = RefCell::new(Vec::new());
        let notify = |e| events.borrow_mut().push(e);
        let mut session = Session::new(tx, &notify, Value::Null);
        session
            .receive(json!({"id": INIT, "result":{"capabilities":{
                "textDocumentSync":1,
                "hoverProvider":true,
                "signatureHelpProvider":{},
                "workspaceSymbolProvider": true,
                "codeActionProvider":{"resolveProvider":true}
            }}}))
            .unwrap();
        rx.try_recv().unwrap();
        session
            .work(Op::Request(
                7,
                method.into(),
                json!({"position":{"line":3}}),
            ))
            .unwrap();
        let first = rx.try_recv().unwrap();
        let modified =
            |q: &Value| json!({"id":q["id"],"error":{"code":-32801,"message":"content modified"}});
        session.receive(modified(&first)).unwrap();
        session
            .retry_due(Instant::now() + Duration::from_secs(2))
            .unwrap();
        let retry = rx.try_recv().unwrap();
        assert_ne!(first["id"], retry["id"]);
        assert_eq!(first["params"], retry["params"]);
        assert!(
            !events
                .borrow()
                .iter()
                .any(|e| matches!(e, Event::Reply { .. }))
        );
        session.receive(modified(&retry)).unwrap();
        session.work(Op::Change(path(), 2, "new".into())).unwrap();
        rx.try_recv().unwrap();
        session
            .retry_due(Instant::now() + Duration::from_secs(2))
            .unwrap();
        assert!(rx.try_recv().is_err());
        assert!(matches!(
            events.borrow().last(),
            Some(Event::Reply {
                token: 7,
                result: Err(_)
            })
        ));
    }

    #[test]
    fn full_sync_cancellation_token_mapping_and_diagnostics() {
        let (tx, rx) = mpsc::sync_channel(10);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut session = Session::new(tx, &notify, Value::Null);
        let request = |token| Op::Request(token, "textDocument/definition".into(), json!({}));
        session.work(request(9)).unwrap();
        session.work(Op::Cancel(9)).unwrap();
        session
            .receive(json!({"id": INIT, "result": {"capabilities":{"textDocumentSync":1}}}))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        session.work(Op::Change(path(), 2, "abc".into())).unwrap();
        assert_eq!(
            rx.try_recv().unwrap()["params"]["contentChanges"],
            json!([{"text":"abc"}])
        );
        session.work(request(10)).unwrap();
        let id = rx.try_recv().unwrap()["id"].clone();
        session.work(Op::Cancel(10)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], id);
        session.receive(json!({"id": id, "result": []})).unwrap();
        session.work(request(11)).unwrap();
        let id = rx.try_recv().unwrap()["id"].clone();
        session
            .receive(json!({"id": id, "error":{"message":"no data"}}))
            .unwrap();
        session
            .receive(json!({"method":"textDocument/publishDiagnostics","params":{
                "uri": file_uri(&path()).unwrap(), "version":2, "diagnostics":[]
            }}))
            .unwrap();
        let events = events.borrow();
        assert_eq!(events.len(), 3);
        assert!(matches!(&events[0], Event::Ready));
        assert!(matches!(&events[1], Event::Reply{token:11,result:Err(e)} if e=="no data"));
        assert!(
            matches!(&events[2], Event::Diagnostics{path:p, version:Some(2), items} if p==&path() && items==&json!([]))
        );
    }

    #[test]
    fn update_settings_replaces_removed_keys_back_to_safe_defaults() {
        let (tx, rx) = mpsc::sync_channel(8);
        let mut s = Session::new(tx, &|_| {}, Value::Null);
        s.apply_settings_overlay(&json!({
            "rust-analyzer": {
                "procMacro": { "enable": true },
                "cargo": { "buildScripts": { "enable": true } },
                "checkOnSave": true
            },
            "python": { "analysis": { "typeCheckingMode": "strict" } }
        }));
        assert_eq!(s.settings["rust-analyzer"]["procMacro"]["enable"], true);

        // Removing user settings (`{}`) resets all omitted keys—including `procMacro.enable`—back to safe defaults.
        s.work(Op::UpdateSettings(json!({}))).unwrap();
        assert_eq!(s.settings["rust-analyzer"]["procMacro"]["enable"], false);
        assert_eq!(
            s.settings["rust-analyzer"]["cargo"]["buildScripts"]["enable"],
            false
        );
        assert_eq!(s.settings["rust-analyzer"]["checkOnSave"], false);
        assert!(s.settings.get("python").is_none());

        // Flush `initialize` and verify the post-init `didChangeConfiguration` carries the reset snapshot.
        s.receive(json!({"id": INIT, "result": {"capabilities": {"textDocumentSync": 1}}}))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        let pushed = rx.try_recv().unwrap();
        assert_eq!(pushed["method"], "workspace/didChangeConfiguration");
        assert_eq!(
            pushed["params"]["settings"]["rust-analyzer"]["procMacro"]["enable"],
            false
        );
    }
}
