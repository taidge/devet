//! DAP transport and session worker.
use super::*;
use crate::lsp::{read_frame, write_frame};
use serde_json::json;
use std::{
    collections::HashMap,
    io::{BufReader, Read},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

#[path = "dap_session.rs"]
mod session;
use session::Session;

enum Input {
    Command(Control),
    RestartWithLazy(bool),
    Protocol(Value),
    Stderr(String),
    Failed {
        message: String,
        reader_closed: bool,
    },
}

/// Client-only policy installed before the first DAP request.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SessionPreferences {
    pub breakpoints_muted: bool,
    pub auto_expand_lazy: bool,
    /// Forward raw debuggee lines independently of the interactive console.
    pub capture_output: bool,
}

pub struct Client {
    ended: Receiver<()>,
    tx: SyncSender<Input>,
    stopping: Arc<AtomicBool>,
}

impl Client {
    pub fn start(launch: Launch, post: impl Fn(Snapshot) + Send + 'static) -> Result<Self, String> {
        Self::start_configured(launch, PointSettings::new(), post)
    }

    /// Include conditions in the first setBreakpoints request, before launch
    /// can finish and the debuggee can hit any of the new breakpoints.
    pub fn start_configured(
        launch: Launch,
        settings: PointSettings,
        post: impl Fn(Snapshot) + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_session(launch, settings, false, Vec::new(), post)
    }

    pub fn start_session(
        launch: Launch,
        settings: PointSettings,
        attach: bool,
        functions: Vec<FunctionPoint>,
        post: impl Fn(Snapshot) + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_checked(launch, settings, attach, functions, post, |_, _| Ok(()))
    }

    /// Run a platform check on the dispatcher before sending an attach
    /// request. Cancellation during the check must not reach the real PID.
    pub fn start_checked(
        launch: Launch,
        settings: PointSettings,
        attach: bool,
        functions: Vec<FunctionPoint>,
        post: impl Fn(Snapshot) + Send + 'static,
        check: impl FnOnce(&Launch, &AtomicBool) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_targeted(launch, settings, attach, functions, None, post, check)
    }

    /// Install a one-shot source target before initial breakpoint configuration.
    /// Attach sessions keep the normal preflight and never take a launch target.
    pub fn start_targeted(
        launch: Launch,
        settings: PointSettings,
        attach: bool,
        functions: Vec<FunctionPoint>,
        target: Option<RunTarget>,
        post: impl Fn(Snapshot) + Send + 'static,
        check: impl FnOnce(&Launch, &AtomicBool) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_guarded(
            launch,
            settings,
            attach,
            functions,
            target,
            post,
            check,
            || Ok(()),
        )
    }

    /// An adapter may take seconds to initialize after the platform preflight.
    /// Check the process identity again at the last point before queuing attach.
    #[allow(clippy::too_many_arguments)]
    pub fn start_guarded(
        launch: Launch,
        settings: PointSettings,
        attach: bool,
        functions: Vec<FunctionPoint>,
        target: Option<RunTarget>,
        post: impl Fn(Snapshot) + Send + 'static,
        check: impl FnOnce(&Launch, &AtomicBool) -> Result<(), String> + Send + 'static,
        guard: impl Fn() -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_guarded_with_history(
            launch, settings, attach, functions, target, None, post, check, guard,
        )
    }

    /// Fresh adapter for a restarted launch. Only console rows survive, never
    /// the old adapter's variable handles, pending operations or process ID.
    #[allow(clippy::too_many_arguments)]
    pub fn start_guarded_with_history(
        launch: Launch,
        settings: PointSettings,
        attach: bool,
        functions: Vec<FunctionPoint>,
        target: Option<RunTarget>,
        history: Option<Arc<Vec<ConsoleEntry>>>,
        post: impl Fn(Snapshot) + Send + 'static,
        check: impl FnOnce(&Launch, &AtomicBool) -> Result<(), String> + Send + 'static,
        guard: impl Fn() -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_with_breakpoint_state(
            launch, settings, attach, functions, target, history, false, post, check, guard,
        )
    }

    /// The first configuration must respect workspace activation even when
    /// the adapter initializes before any command can arrive on the channel.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_breakpoint_state(
        launch: Launch,
        settings: PointSettings,
        attach: bool,
        functions: Vec<FunctionPoint>,
        target: Option<RunTarget>,
        history: Option<Arc<Vec<ConsoleEntry>>>,
        muted: bool,
        post: impl Fn(Snapshot) + Send + 'static,
        check: impl FnOnce(&Launch, &AtomicBool) -> Result<(), String> + Send + 'static,
        guard: impl Fn() -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_with_preferences(
            launch,
            settings,
            attach,
            functions,
            target,
            history,
            SessionPreferences {
                breakpoints_muted: muted,
                ..Default::default()
            },
            post,
            check,
            guard,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_with_preferences(
        launch: Launch,
        settings: PointSettings,
        attach: bool,
        functions: Vec<FunctionPoint>,
        target: Option<RunTarget>,
        history: Option<Arc<Vec<ConsoleEntry>>>,
        preferences: SessionPreferences,
        post: impl Fn(Snapshot) + Send + 'static,
        check: impl FnOnce(&Launch, &AtomicBool) -> Result<(), String> + Send + 'static,
        guard: impl Fn() -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        let options = DapConnectOptions {
            launch,
            settings,
            attach,
            functions,
            target,
            history,
            preferences,
            path_mapper: DapPathMapper::Identity,
        };
        Self::start_internal(options, None, post, check, guard)
    }

    /// Connect a DAP session over an already-established `DapConnection`
    /// (such as a remote SSH channel, forwarded socket, or in-memory pipe).
    pub fn connect(
        options: DapConnectOptions,
        connection: DapConnection,
        post: impl Fn(Snapshot) + Send + 'static,
    ) -> Result<Self, String> {
        Self::connect_guarded(options, connection, post, |_, _| Ok(()), || Ok(()))
    }

    /// Connect over an external `DapConnection` with custom preflight and attach guards.
    pub fn connect_guarded(
        options: DapConnectOptions,
        connection: DapConnection,
        post: impl Fn(Snapshot) + Send + 'static,
        check: impl FnOnce(&Launch, &AtomicBool) -> Result<(), String> + Send + 'static,
        guard: impl Fn() -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_internal(options, Some(connection), post, check, guard)
    }

    fn start_internal(
        options: DapConnectOptions,
        connection: Option<DapConnection>,
        post: impl Fn(Snapshot) + Send + 'static,
        check: impl FnOnce(&Launch, &AtomicBool) -> Result<(), String> + Send + 'static,
        guard: impl Fn() -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        let DapConnectOptions {
            launch,
            settings,
            attach,
            functions,
            target,
            history,
            preferences,
            path_mapper,
        } = options;
        if attach && target.is_some() {
            return Err("Run to cursor requires a launch or paused session".into());
        }
        if !launch.arguments.is_object() {
            return Err("Debug arguments must be an object".into());
        }
        let (tx, rx) = mpsc::sync_channel(256);
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let incoming = tx.clone();
        let (done, ended) = mpsc::channel();
        thread::Builder::new()
            .name("devet-dap".into())
            .spawn(move || {
                let mut session = Session::new(launch, settings, attach, functions);
                session.state.breakpoints_muted = preferences.breakpoints_muted;
                session.state.auto_expand_lazy = preferences.auto_expand_lazy;
                if preferences.capture_output {
                    session.capture_output();
                }
                if let Some(history) = history {
                    session.restore_console(&history);
                }
                if let Some(target) = target {
                    session.initial_target(target);
                }
                post(session.snapshot());
                let outcome = if attach {
                    check(&session.launch, &stop)
                } else {
                    Ok(())
                }
                .and_then(|()| {
                    run(
                        &mut session,
                        connection,
                        path_mapper,
                        &post,
                        &stop,
                        incoming,
                        rx,
                        guard,
                    )
                });
                session.finish(outcome);
                let _ = done.send(());
                post(session.state);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx,
            stopping,
            ended,
        })
    }

    // Used only for application exit. A normal Stop stays asynchronous.
    pub fn shutdown(&self) {
        let _ = self.send(Control::Stop);
        let _ = self.ended.recv_timeout(Duration::from_secs(2));
    }

    pub fn send(&self, c: Control) -> Result<(), String> {
        if c == Control::Stop {
            // A noisy adapter must not be able to fill the queue and block Stop.
            self.stopping.store(true, Ordering::Release);
            let _ = self.tx.try_send(Input::Command(c));
            return Ok(());
        }
        self.enqueue(Input::Command(c))
    }

    /// Apply a reloaded setting only to the new run. A separate live control
    /// before Restart could invoke pending getters on the outgoing frame.
    pub fn restart_with_lazy(&self, enabled: bool) -> Result<(), String> {
        self.enqueue(Input::RestartWithLazy(enabled))
    }

    fn enqueue(&self, input: Input) -> Result<(), String> {
        if self.stopping.load(Ordering::Acquire) {
            return Err("Debug session is closing".into());
        }
        self.tx
            .try_send(input)
            .map_err(|e| format!("Debug session: {e}"))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.send(Control::Stop);
    }
}

struct ChildControl {
    child: Child,
}

impl DapTransportControl for ChildControl {
    fn poll_exit(&mut self) -> Option<Result<bool, String>> {
        match self.child.try_wait() {
            Ok(Some(status)) if status.success() => Some(Ok(true)),
            Ok(Some(status)) => Some(Err(status.to_string())),
            Ok(None) => None,
            Err(e) => Some(Err(e.to_string())),
        }
    }

    fn is_local_process(&self) -> bool {
        true
    }

    fn finish(&mut self, attached: bool) {
        // Killing a debugger can also kill a still-attached process on some
        // platforms. Only owned launch sessions permit forced adapter exit.
        if !attached {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

// The worker owns the process or stream transport, including its final wait.
// No adapter IO, waits or thread joins run on the Glory event loop.
struct Adapter {
    control: Box<dyn DapTransportControl>,
    reader_eof: Arc<AtomicBool>,
    is_stream: bool,
    attached: bool,
}

impl Adapter {
    fn is_local_process(&self) -> bool {
        self.control.is_local_process()
    }

    fn poll_runtime_exit(&mut self) -> Option<String> {
        match self.control.poll_exit() {
            Some(Ok(true)) => Some("exit status: 0".into()),
            Some(Ok(false)) => Some("non-zero exit status".into()),
            Some(Err(status)) => Some(status),
            None => None,
        }
    }

    fn poll_shutdown_exit(&mut self) -> Option<Result<(), String>> {
        match self.control.poll_exit() {
            Some(Ok(true)) => Some(Ok(())),
            Some(Ok(false)) => Some(Err("non-zero exit status".into())),
            Some(Err(status)) => Some(Err(status)),
            None if self.is_stream && self.reader_eof.load(Ordering::Acquire) => Some(Ok(())),
            None => None,
        }
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        self.control.finish(self.attached);
    }
}

struct Wire {
    messages: SyncSender<Value>,
    disconnect: SyncSender<Value>,
}

/// A pipe read may end inside a UTF-8 scalar. Retain only its unfinished
/// suffix so adapter diagnostics can be displayed before a newline arrives.
fn read_stderr(mut pipe: impl Read, errors: SyncSender<Input>) {
    let mut buffer = [0u8; 4096];
    let mut kept = 0;
    loop {
        let n = match pipe.read(&mut buffer[kept..]) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) | Ok(0) => {
                if kept > 0 {
                    let _ = errors.send(Input::Stderr("�".into()));
                }
                return;
            }
            Ok(n) => n + kept,
        };
        let mut start = 0;
        let mut end = n;
        while let Err(error) = std::str::from_utf8(&buffer[start..n]) {
            start += error.valid_up_to();
            if let Some(bad) = error.error_len() {
                start += bad;
            } else {
                end = start;
                break;
            }
        }
        if end > 0
            && errors
                .send(Input::Stderr(
                    String::from_utf8_lossy(&buffer[..end]).into_owned(),
                ))
                .is_err()
        {
            return;
        }
        buffer.copy_within(end..n, 0);
        kept = n - end;
    }
}

impl Wire {
    fn close(&self, packet: Value) {
        // A full request queue must not drop the one detach request. Wake a
        // blocked writer if necessary. It will discard all remaining requests.
        let _ = self.disconnect.try_send(packet);
        let _ = self.messages.try_send(Value::Null);
    }
}

fn write_packets(
    mut writer: impl std::io::Write,
    writes: Receiver<Value>,
    closing: Receiver<Value>,
) -> std::io::Result<()> {
    let mut closed = false;
    for msg in writes {
        if closed {
            continue;
        }
        let packet = if let Ok(disconnect) = closing.try_recv() {
            closed = true;
            disconnect
        } else {
            msg
        };
        write_frame(&mut writer, &packet)?;
    }
    Ok(())
}

fn spawn_local_connection(launch: &Launch) -> Result<DapConnection, String> {
    let mut cmd = Command::new(&launch.adapter);
    cmd.current_dir(&launch.root)
        .args(&launch.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{}: {e}", launch.adapter.display()))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdin = child.stdin.take().unwrap();
    Ok(DapConnection {
        reader: Box::new(BufReader::new(stdout)),
        writer: Box::new(stdin),
        stderr: Some(Box::new(stderr)),
        control: Box::new(ChildControl { child }),
    })
}

fn attach_wire(
    conn: DapConnection,
    is_stream: bool,
    attached: bool,
    inbound_mapper: DapPathMapper,
    tx: SyncSender<Input>,
) -> (Adapter, Wire) {
    let DapConnection {
        mut reader,
        writer,
        stderr,
        control,
    } = conn;
    let reader_eof = Arc::new(AtomicBool::new(false));
    let eof_flag = reader_eof.clone();
    let inbound = tx.clone();
    thread::spawn(move || {
        loop {
            match read_frame(&mut reader) {
                Ok(mut msg) => {
                    inbound_mapper.rewrite_inbound(&mut msg);
                    if inbound.send(Input::Protocol(msg)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    eof_flag.store(true, Ordering::Release);
                    let _ = inbound.send(Input::Failed {
                        message: format!("Debug adapter disconnected ({e})"),
                        reader_closed: true,
                    });
                    break;
                }
            }
        }
    });
    if let Some(stderr) = stderr {
        let errors = tx.clone();
        thread::spawn(move || read_stderr(stderr, errors));
    }
    let (messages, writes) = mpsc::sync_channel(512);
    let (disconnect, closing) = mpsc::sync_channel(1);
    thread::spawn(move || {
        if let Err(e) = write_packets(writer, writes, closing) {
            let _ = tx.send(Input::Failed {
                message: format!("Adapter write failed: {e}"),
                reader_closed: false,
            });
        }
    });
    (
        Adapter {
            control,
            reader_eof,
            is_stream,
            attached,
        },
        Wire {
            messages,
            disconnect,
        },
    )
}

// Windows LLDB can close its pipe while stopping a running launch. Hold a
// synchronization-only handle to that particular local process, so an exit
// can still be proven without relying on an adapter reply or on PID reuse.
#[cfg(windows)]
fn launched_process(body: &Value) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
    if body["isLocalProcess"] == false {
        return None;
    }
    let pid = u32::try_from(body["systemProcessId"].as_u64()?).ok()?;
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    // SAFETY: no pointer inputs. The handle is non-inheritable and has no
    // terminate, debug, write or VM access. Only transfer a successful open.
    unsafe {
        let raw = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        (!raw.is_null()).then(|| std::os::windows::io::OwnedHandle::from_raw_handle(raw))
    }
}

#[cfg(windows)]
fn observed_exit(process: &std::os::windows::io::OwnedHandle, timeout: u32) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::WaitForSingleObject};
    // SAFETY: the owner keeps this synchronizable handle open throughout the wait.
    unsafe { WaitForSingleObject(process.as_raw_handle(), timeout) == WAIT_OBJECT_0 }
}

#[allow(clippy::too_many_arguments)]
fn run(
    session: &mut Session,
    external_connection: Option<DapConnection>,
    path_mapper: DapPathMapper,
    post: &dyn Fn(Snapshot),
    stop: &AtomicBool,
    tx: SyncSender<Input>,
    rx: Receiver<Input>,
    guard: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let is_stream = external_connection.is_some();
    let conn = match external_connection {
        Some(conn) => conn,
        None => spawn_local_connection(&session.launch)?,
    };
    let (mut adapter, wire) = attach_wire(
        conn,
        is_stream,
        session.state.attached,
        path_mapper.clone(),
        tx,
    );
    #[cfg(windows)]
    let local_process = adapter.is_local_process();
    #[cfg(windows)]
    let mut process = None;
    session.initialize();
    let mut started = Instant::now();
    let mut last = started;
    let mut changed = false;
    let mut eof = false;
    let result = loop {
        if stop.load(Ordering::Acquire) {
            break Ok(());
        }
        if (session.state.phase == Phase::Starting || session.state.restart_pending)
            && started.elapsed() > Duration::from_secs(90)
        {
            break Err(if session.state.restart_pending {
                "Debug adapter restart timed out".into()
            } else {
                "Debug adapter startup timed out".into()
            });
        }
        changed |= session.tick();
        if let Err(error) = flush_requests_mapped(
            session.outbox.drain(..),
            &path_mapper,
            &wire.messages,
            &guard,
        ) {
            break Err(error);
        }
        let phase = session.state.phase.clone();
        let restarting = session.state.restart_pending;
        let mut restart_requested = false;
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(Input::Command(Control::Stop)) | Err(RecvTimeoutError::Disconnected) => break Ok(()),
            Ok(input @ (Input::Command(Control::Restart) | Input::RestartWithLazy(_))) => {
                restart_requested = true;
                session.control(Control::Restart);
                if !restarting && session.state.restart_pending {
                    if let Input::RestartWithLazy(enabled) = input {
                        session.state.auto_expand_lazy = enabled;
                    }
                    #[cfg(windows)]
                    {
                        process = None;
                    }
                }
            }
            Ok(Input::Command(c)) => session.control(c),
            Ok(Input::Protocol(msg)) => {
                #[cfg(windows)]
                if local_process
                    && !session.state.attached
                    && msg["type"] == "event"
                    && msg["event"] == "process"
                {
                    process = launched_process(&msg["body"]);
                }
                if let Err(e) = session.receive(msg) {
                    break Err(e);
                }
                if session.ended {
                    break Ok(());
                }
            }
            Ok(Input::Stderr(s)) => session.adapter_stderr(&s),
            Ok(Input::Failed {
                message: error,
                reader_closed,
            }) => {
                eof = reader_closed;
                if !session.state.data_breakpoints.is_empty() {
                    session.console_error(&error);
                    break Err(
                        "Adapter disconnected with active data breakpoints. Retry without them."
                            .into(),
                    );
                }
                break Err(error);
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(status) = adapter.poll_runtime_exit() {
                    break Err(format!("Debug adapter exited: {status}"));
                }
                if !changed {
                    continue;
                }
            }
        }
        // A restart may happen hours after initialize. A stopped/continued
        // event is not an acknowledgement and must not disarm its timeout.
        let restart_changed = session.state.restart_pending != restarting;
        if restart_changed && session.state.restart_pending {
            started = Instant::now();
        }
        // Never coalesce the two ends of a restart into a single update.
        changed = true;
        if restart_requested
            || restart_changed
            || session.state.phase != phase
            || last.elapsed() >= Duration::from_millis(30)
        {
            post(session.snapshot());
            last = Instant::now();
            changed = false;
        }
    };
    // Stop, worker errors, startup timeouts and application shutdown share
    // exactly the same disconnect policy.
    let (seq, disconnect) = session.disconnect();
    wire.close(disconnect);
    let deadline = Instant::now() + Duration::from_millis(1200);
    let (confirmed, exited) = if eof {
        drop(wire);
        (false, session.ended)
    } else {
        drain_disconnect(session, &rx, seq, deadline, wire)
    };
    // Allow a normal adapter exit after its disconnect reply.
    while Instant::now() < deadline && adapter.poll_shutdown_exit().is_none() {
        thread::sleep(Duration::from_millis(10));
    }
    let exit = adapter.poll_shutdown_exit();
    session.state.detached = session.state.attached && confirmed && matches!(exit, Some(Ok(())));
    session.state.termination_confirmed = !session.state.attached && (exited || confirmed);
    if session.state.attached && exit.is_none() {
        // Reap a slow adapter off the dispatcher so both the final snapshot
        // and the shutdown acknowledgement remain bounded.
        thread::spawn(move || drop(adapter));
    } else {
        drop(adapter);
        #[cfg(windows)]
        if let Some(process) = process {
            session.state.termination_confirmed = observed_exit(&process, 400);
        }
    }
    if session.state.attached
        && let Some(Err(status)) = &exit
        && result.is_ok()
    {
        return Err(format!(
            "Debug adapter exited abnormally during detach ({status})"
        ));
    }
    if session.state.attached && !session.ended && result.is_ok() && !confirmed {
        return Err("Adapter did not confirm detach".into());
    }
    if session.state.attached && !session.ended && result.is_ok() && exit.is_none() {
        return Err("Adapter exit after detach could not be verified".into());
    }
    result
}

// The response to disconnect is not an end-of-stream marker. Close stdin
// promptly on acknowledgement but keep draining stdout until reader EOF or
// the original shutdown deadline. Some adapters send exited after terminated.
fn drain_disconnect(
    session: &mut Session,
    rx: &Receiver<Input>,
    seq: u64,
    deadline: Instant,
    wire: Wire,
) -> (bool, bool) {
    let mut wire = Some(wire);
    let mut confirmed = false;
    let mut exited = session.ended;
    while Instant::now() < deadline {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Input::Protocol(m)) if wire.is_some() && m["request_seq"] == seq => {
                confirmed = m["success"] == true;
                drop(wire.take());
            }
            Ok(Input::Protocol(m)) if m["type"] == "event" => {
                exited |= session.trailing_event(&m);
            }
            Ok(Input::Stderr(s)) => session.adapter_stderr(&s),
            Ok(Input::Command(c @ Control::ClearConsole { .. })) => session.control(c),
            Ok(Input::Failed {
                reader_closed: true,
                ..
            })
            | Err(_) => break,
            _ => {}
        }
    }
    (confirmed, exited)
}

#[cfg(test)]
fn flush_requests(
    packets: impl Iterator<Item = Value>,
    messages: &SyncSender<Value>,
    guard: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    flush_requests_mapped(packets, &DapPathMapper::Identity, messages, guard)
}

fn flush_requests_mapped(
    packets: impl Iterator<Item = Value>,
    mapper: &DapPathMapper,
    messages: &SyncSender<Value>,
    guard: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    for mut packet in packets {
        if packet["command"] == "attach" && packet["type"] == "request" {
            guard()?;
        }
        mapper.rewrite_outbound(&mut packet);
        messages
            .try_send(packet)
            .map_err(|_| "Debug adapter is not reading requests".to_owned())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn local_process_exit_uses_an_owned_handle_and_ignores_remote_pids() {
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/q"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let process =
            launched_process(&json!({"systemProcessId":pid,"isLocalProcess":true})).unwrap();
        assert!(!observed_exit(&process, 0));
        assert!(launched_process(&json!({"systemProcessId":pid,"isLocalProcess":false})).is_none());
        assert!(launched_process(&json!({"systemProcessId":0})).is_none());
        assert!(launched_process(&json!({"systemProcessId":std::process::id()})).is_none());
        child.stdin.take();
        child.wait().unwrap();
        assert!(observed_exit(&process, 0));
    }
    #[test]
    fn stderr_keeps_utf8_characters_split_across_reads() {
        let (tx, rx) = mpsc::sync_channel(8);
        let first = std::io::Cursor::new(b"fmt \xff\xf0\x9f");
        let next = std::io::Cursor::new(b"\xa6\x80!\xe2");
        read_stderr(first.chain(next), tx);
        let text = rx
            .try_iter()
            .map(|input| match input {
                Input::Stderr(text) => text,
                _ => unreachable!(),
            })
            .collect::<String>();
        assert_eq!(text, "fmt �🦀!�");
    }

    #[test]
    fn changed_identity_blocks_only_outbound_attach_and_stops_the_batch() {
        let (tx, rx) = mpsc::sync_channel(5);
        let packets = [
            json!({"type":"request","command":"initialize"}),
            json!({"type":"response","command":"attach"}),
            json!({"type":"request","command":"attach","arguments":{"pid":55}}),
            json!({"type":"request","command":"configurationDone"}),
        ];
        assert_eq!(
            flush_requests(packets.iter().cloned(), &tx, || Err("expired".into())),
            Err("expired".into())
        );
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), packets[..2]);
        flush_requests(packets.iter().cloned(), &tx, || Ok(())).unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), packets);
    }

    #[test]
    fn failed_preflight_never_starts_the_target_adapter() {
        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            adapter: "missing-debug-adapter".into(),
            args: vec![],
            root: PathBuf::new(),
            adapter_id: "test".into(),
            arguments: json!({"pid":42}),
            points: Default::default(),
        };
        let _client = Client::start_checked(
            launch,
            Default::default(),
            true,
            vec![],
            move |s| tx.send(s).unwrap(),
            |_, _| Err("unsafe detach".into()),
        )
        .unwrap();
        let first = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(first.phase, Phase::Starting);
        let end = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(end.phase, Phase::Ended);
        assert_eq!(end.info, "unsafe detach");
        assert!(!end.detached);
    }

    #[test]
    fn disconnect_has_priority_even_when_the_queue_is_full() {
        for full in [false, true] {
            let (messages, writes) = mpsc::sync_channel(1);
            let (disconnect, closing) = mpsc::sync_channel(1);
            let wire = Wire {
                messages,
                disconnect,
            };
            if full {
                wire.messages.try_send(json!({"command":"next"})).unwrap();
            }
            let packet = json!({"command":"disconnect","arguments":{"terminateDebuggee":false}});
            wire.close(packet.clone());
            drop(wire);
            let mut buffer = vec![];
            write_packets(&mut buffer, writes, closing).unwrap();
            let mut reader = buffer.as_slice();
            assert_eq!(read_frame(&mut reader).unwrap(), packet);
            assert!(reader.is_empty());
        }
    }
}
