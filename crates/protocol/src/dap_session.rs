//! Protocol state belongs to one dispatcher. A reply is usable only while its
//! sequence is pending in the current thread/frame/stop context.
use super::*;
#[path = "dap_clipboard.rs"]
mod clipboard;
#[path = "dap_console.rs"]
mod console;
#[path = "dap_cursor.rs"]
mod cursor;
#[path = "dap_hover.rs"]
mod hover;
#[cfg(test)]
#[path = "dap_inline_tests.rs"]
mod inline_tests;
#[path = "dap_inspect.rs"]
mod inspect;
#[path = "dap_inspect_status.rs"]
mod inspect_status;
#[path = "dap_lazy.rs"]
mod lazy;
#[path = "dap_locations.rs"]
mod locations;
#[path = "dap_modes.rs"]
mod modes;
#[path = "dap_motion.rs"]
mod motion;
#[path = "dap_page.rs"]
mod page;
#[cfg(test)]
#[path = "dap_policy_tests.rs"]
mod policy_tests;
#[path = "dap_process.rs"]
mod process;
#[path = "dap_repl.rs"]
mod repl;
#[path = "dap_restart.rs"]
mod restart;
#[path = "dap_scripts.rs"]
mod scripts;
#[path = "dap_stack.rs"]
mod stack;
#[path = "dap_trigger.rs"]
mod trigger;
#[path = "dap_values.rs"]
mod values;
#[path = "dap_variables.rs"]
mod variables;
#[path = "dap_watch.rs"]
mod watch;

enum Pending {
    CopyValue(clipboard::Read),
    Initialize,
    Connect,
    Restart,
    Cleanup,
    Points(PathBuf),
    Locations(PathBuf, usize),
    Scripts(Instant),
    Source(scripts::Read),
    Functions,
    Inspect(inspect::Lookup, Instant),
    Hover(hover::Lookup),
    Repl(repl::Lookup),
    StepTargets {
        at: PausedAt,
        token: u64,
        since: Instant,
    },
    SetData(Vec<inspect::Binding>),
    SetModes(modes::Batch),
    ExceptionInfo {
        stop: u64,
        thread: i64,
    },
    Configuration,
    Threads {
        stopped: Option<i64>,
    },
    Stack(stack::Request),
    Scopes,
    Variables(Instant),
    Write(Instant),
    Evaluate(String, Instant), // Watch ID, never the expression text.
    WatchChildren(u64, Instant),
    Console(String),
    Resume,
    Pause,
}

// None and Some(1) are distinct: a whole line and its first UTF-16 column.
type SourcePos = (usize, Option<usize>);

struct Breakpoint {
    id: Option<i64>,
    requested: SourcePos,
    resolved: SourcePos,
    verified: bool,
}

struct FunctionBinding {
    point: FunctionPoint,
    id: Option<i64>,
    verified: bool,
}

#[derive(Default)]
struct Handle {
    reference: i64,
    parent: i64,
    name: Option<String>,
    paging: variables::Paging,
    restore: values::Plan,
    memory: Option<String>,
    loading: Option<u64>,
}

pub(super) struct Session {
    pub(super) launch: Launch,
    settings: PointSettings,
    pub(super) state: Snapshot,
    pub(super) outbox: Vec<Value>,
    pub(super) ended: bool,
    counter: u64,
    pending: HashMap<u64, Pending>,
    connect_sent: bool,
    initialized: bool,
    configuring: bool,
    configuration_sent: bool,
    supports_configuration: bool,
    point_support: [bool; 3],
    breakpoints: BTreeMap<PathBuf, Vec<Breakpoint>>,
    functions: Vec<FunctionPoint>,
    bindings: Vec<FunctionBinding>,
    functions_failed: bool,
    // Same order as the visible rows in Snapshot::variables.
    handles: Vec<Handle>,
    restore_scopes: Option<values::Plan>,
    watch_tree: watch::Tree,
    lazy: lazy::Schedule,
    inspection: inspect::Inspection,
    hover: hover::State,
    repl_triggers: Option<Vec<String>>,
    modes: modes::Modes,
    cursor: cursor::Cursor,
    trigger: trigger::State,
    locations: locations::Queue,
    sources: scripts::Catalog,
    console: console::State,
    capture: Option<process::Capture>,
    restart: Option<restart::Restart>,
}

fn items<'a>(body: &'a Value, field: &str) -> &'a [Value] {
    body[field]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn label(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(1024)
        .collect()
}

impl Session {
    pub(super) fn new(
        mut launch: Launch,
        settings: PointSettings,
        attached: bool,
        functions: Vec<FunctionPoint>,
    ) -> Self {
        if !attached && launch.arguments["console"].is_null() {
            launch.arguments["console"] = json!("internalConsole");
        }
        Self {
            launch,
            settings,
            state: Snapshot {
                phase: Phase::Starting,
                attached,
                info: if attached {
                    "Attaching debugger…"
                } else {
                    "Starting debugger…"
                }
                .into(),
                ..Snapshot::default()
            },
            outbox: vec![],
            ended: false,
            counter: 0,
            pending: HashMap::new(),
            connect_sent: false,
            initialized: false,
            configuring: false,
            configuration_sent: false,
            supports_configuration: false,
            point_support: [false; 3],
            breakpoints: BTreeMap::new(),
            functions,
            bindings: Vec::new(),
            functions_failed: false,
            handles: vec![],
            restore_scopes: None,
            watch_tree: Default::default(),
            lazy: Default::default(),
            inspection: inspect::Inspection::default(),
            hover: hover::State::default(),
            repl_triggers: None,
            modes: modes::Modes::default(),
            cursor: Default::default(),
            trigger: Default::default(),
            locations: Default::default(),
            sources: Default::default(),
            console: Default::default(),
            capture: None,
            restart: None,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    pub(super) fn disconnect(&mut self) -> (u64, Value) {
        let seq = self.next_seq();
        (
            seq,
            json!({"type":"request","seq":seq,"command":"disconnect",
            "arguments":{"restart":false,"terminateDebuggee":!self.state.attached}}),
        )
    }

    fn request(&mut self, command: &str, arguments: Value, pending: Pending) -> u64 {
        let seq = self.next_seq();
        if matches!(pending, Pending::Resume) {
            self.clear_value_write();
            self.clear_hover();
            self.clear_repl();
            self.clear_step_targets();
            self.state.motion_pending = true;
        }
        self.pending.insert(seq, pending);
        self.outbox
            .push(json!({"type":"request","seq":seq,"command":command,"arguments":arguments}));
        seq
    }

    pub(super) fn initialize(&mut self) {
        self.request(
            "initialize",
            json!({
                "clientID":"devet","clientName":"Devet","adapterID":self.launch.adapter_id,
                "pathFormat":"path","linesStartAt1":true,"columnsStartAt1":true,
                "supportsVariableType":true, "supportsVariablePaging":true,
                "supportsANSIStyling":true,
                "supportsMemoryReferences":true, "supportsMemoryEvent":true,"supportsInvalidatedEvent":true,
                "supportsRunInTerminalRequest":false,"supportsStartDebuggingRequest":false
            }),
            Pending::Initialize,
        );
    }

    pub(super) fn finish(&mut self, result: Result<(), String>) {
        self.flush_process_output();
        self.reset_scripts(false);
        self.reset_triggers();
        self.clear_hover();
        self.restart = None;
        self.state.restart_pending = false;
        self.state.run_target = None;
        self.state.motion_pending = false;
        if let Err(error) = result {
            self.console_error(&error);
            self.state.info = error;
        } else if !self.ended {
            self.state.info = if self.state.attached {
                "Debugger detached"
            } else {
                "Debugging stopped"
            }
            .into();
        }
        self.state.phase = Phase::Ended;
        self.state.thread = None;
        self.state.threads.clear();
        self.state.verified.clear();
        self.state.verified_inline.clear();
        self.clear_locations();
        self.state.verified_functions.clear();
        self.pending.clear();
        self.clear_stack();
        self.inspection = inspect::Inspection::default();
        self.state.data_breakpoints.clear();
        self.finish_modes();
    }

    pub(super) fn receive(&mut self, msg: Value) -> Result<(), String> {
        let response = msg["type"] == "response";
        self.receive_message(msg)?;
        if response {
            self.pump_lazy();
        }
        Ok(())
    }

    fn receive_message(&mut self, msg: Value) -> Result<(), String> {
        match msg["type"].as_str() {
            Some("event") => self.event(msg["event"].as_str().unwrap_or_default(), &msg["body"]),
            Some("request") => {
                // This client supports internalConsole. It never runs commands
                // in response to adapter-initiated runInTerminal requests.
                let seq = self.next_seq();
                self.outbox.push(json!({"type":"response","seq":seq,"request_seq":msg["seq"],
                    "command":msg["command"],"success":false,"message":"Unsupported adapter request"}));
            }
            Some("response") => {
                let Some(seq) = msg["request_seq"].as_u64() else {
                    return Ok(());
                };
                let Some(request) = self.pending.remove(&seq) else {
                    return Ok(());
                };
                if let Pending::Inspect(query, start) = &request
                    && self.inspection_expired(query, *start)
                {
                    return Ok(());
                }
                if msg["success"] != true {
                    let detail = msg["message"]
                        .as_str()
                        .or_else(|| msg["body"]["error"]["format"].as_str())
                        .unwrap_or("Request failed");
                    let error = format!("{}: {detail}", label(&msg["command"]));
                    match request {
                        Pending::Inspect(query, _) => {
                            self.inspection_failure(&query, detail);
                            return Ok(());
                        }
                        Pending::CopyValue(read) => {
                            self.copied(read, None);
                            return Ok(());
                        }
                        Pending::Scripts(since) => {
                            self.loaded_reply(since, Err(&error));
                            return Ok(());
                        }
                        Pending::Source(read) => {
                            self.source_reply(read, Err(&error));
                            return Ok(());
                        }
                        Pending::Restart => {
                            self.restarted(Err(&error));
                            return Ok(());
                        }
                        Pending::Cleanup => {
                            self.console_error(&error);
                            return Ok(());
                        }
                        Pending::Hover(query) => {
                            self.hover_reply(query, Err(&error));
                            return Ok(());
                        }
                        Pending::Repl(query) => {
                            self.repl_reply(query, Err(&error));
                            return Ok(());
                        }
                        Pending::StepTargets { at, token, .. } => {
                            self.step_targets_reply(at, token, Err(&error));
                            return Ok(());
                        }
                        // Optional editor hints must not replace the stop description.
                        Pending::Locations(..) => {
                            self.pump_locations();
                            return Ok(());
                        }
                        Pending::Points(path) => {
                            self.points_reply(path, Err(&error));
                            return Ok(());
                        }
                        Pending::Resume => {
                            self.state.motion_pending = false;
                            self.cancel_run_to();
                            self.evaluate_watches();
                        }
                        Pending::SetModes(batch) => {
                            self.mode_reply(batch, Err(&error));
                            return Ok(());
                        }
                        Pending::ExceptionInfo { stop, thread } => {
                            self.exception_reply(stop, thread, Err(&error));
                            return Ok(());
                        }
                        Pending::SetData(sent) => {
                            if !self.data_reply(sent, None) {
                                self.configuration_done();
                                return Ok(());
                            }
                        }
                        Pending::Initialize | Pending::Connect | Pending::Configuration => {
                            return Err(error);
                        }
                        Pending::Functions => {
                            // A failed replacement may have left old adapter
                            // bindings in place. Even an empty list must retry.
                            self.functions_failed = true;
                            self.bindings.clear();
                            self.state.verified_functions.clear();
                        }
                        Pending::Write(start) => {
                            self.value_reply(start, Err(error));
                            return Ok(());
                        }
                        Pending::Variables(since) => {
                            self.variable_reply(seq, since, Err(&error));
                            return Ok(());
                        }
                        Pending::Evaluate(id, start) => {
                            self.watch_result(&id, start, Err(detail));
                            return Ok(());
                        }
                        Pending::WatchChildren(target, start) => {
                            self.watch_children(target, start, Err(detail));
                            return Ok(());
                        }
                        Pending::Console(expression) => {
                            self.evaluation(&expression, Err(detail));
                            return Ok(());
                        }
                        Pending::Threads { .. } if self.state.phase == Phase::Paused => {
                            if let Some(id) = self.state.thread {
                                self.stack(id);
                            } else {
                                self.trigger_frame(None);
                            }
                        }
                        Pending::Stack(request) => {
                            self.stack_reply(request, Err(&error));
                            return Ok(());
                        }
                        _ => {}
                    }
                    self.output(&error);
                    self.state.info = error;
                    self.configuration_done();
                } else {
                    self.response(seq, request, &msg["body"]);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn event(&mut self, event: &str, body: &Value) {
        match event {
            "initialized" => {
                self.restart_initialized();
                self.initialized = true;
                self.configure();
            }
            "output" => self.console_event(body),
            "loadedSource" => self.loaded_event(body),
            "breakpoint" => self.breakpoint_event(body),
            "memory" => self.invalidate_memory(body),
            "invalidated"
                if self.state.phase == Phase::Paused
                    && !self.pending.values().any(|p| matches!(p, Pending::Resume)) =>
            {
                let areas = items(body, "areas");
                if areas.is_empty()
                    || areas
                        .iter()
                        .any(|a| matches!(a.as_str(), Some("all" | "threads" | "stacks")))
                {
                    if self.cursor_waiting() {
                        self.cancel_run_to();
                    }
                    self.clear_motion();
                    self.threads(None);
                } else if areas.iter().any(|a| a == "variables")
                    && !self.state.value_pending()
                    && let Some(frame) = self.state.frame
                {
                    self.refresh_values(frame);
                }
            }
            "capabilities" => {
                self.script_capabilities(&body["capabilities"]);
                self.value_capabilities(&body["capabilities"]);
                self.clipboard_capabilities(&body["capabilities"]);
                self.location_capabilities(&body["capabilities"]);
                self.motion_capabilities(&body["capabilities"]);
                self.inspection_capabilities(&body["capabilities"]);
                self.hover_capabilities(&body["capabilities"]);
                self.repl_capabilities(&body["capabilities"]);
                self.mode_capabilities(&body["capabilities"]);
                if let Some(supported) =
                    body["capabilities"]["supportsFunctionBreakpoints"].as_bool()
                    && self.state.supports_functions != supported
                {
                    self.state.supports_functions = supported;
                    self.send_functions();
                }
                self.configuration_done();
            }
            "thread" if self.state.phase != Phase::Paused => {
                // LLDB rejects threads requests while running. Thread events
                // and the most recent stop supply an id for an explicit pause.
                if let Some(id) = body["threadId"].as_i64() {
                    match body["reason"].as_str() {
                        Some("started") => {
                            self.state.thread.get_or_insert(id);
                            if !self.state.threads.iter().any(|t| t.0 == id) {
                                self.state.threads.push((id, format!("Thread {id}")));
                            }
                        }
                        Some("exited") => {
                            self.state.threads.retain(|t| t.0 != id);
                            if self.state.thread == Some(id) {
                                self.state.thread = self.state.threads.first().map(|t| t.0);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "continued" => {
                self.restart_process();
                if self.state.phase == Phase::Paused && self.cursor_waiting() {
                    self.cancel_run_to();
                }
                self.running()
            }
            "stopped" => {
                self.restart_process();
                self.clear_locations();
                self.clear_motion();
                self.state.phase = Phase::Paused;
                self.state.stop_id += 1;
                self.trigger_stop(body);
                let reason = body["description"]
                    .as_str()
                    .or_else(|| body["reason"].as_str())
                    .unwrap_or("stopped");
                self.state.info = self
                    .data_hit(body)
                    .or_else(|| self.instruction_hit(body))
                    .unwrap_or_else(|| format!("Paused · {reason}"));
                self.state.thread = body["threadId"].as_i64();
                self.threads(self.state.thread);
                self.exception_stopped(body);
            }
            "process" if self.state.restart_pending => self.restart_process(),
            "exited" | "terminated" => {
                if !self.observe_exit(event, body) {
                    return;
                }
                self.ended = true;
                self.clear_repl();
                self.clear_step_targets();
                self.state.info = if let Some(code) = self.state.exit_code {
                    format!("Program exited with code {code}")
                } else {
                    "Debugging ended".into()
                };
            }
            _ => {}
        }
    }

    fn response(&mut self, seq: u64, request: Pending, body: &Value) {
        match request {
            Pending::Initialize => {
                self.script_capabilities(body);
                self.value_capabilities(body);
                self.clipboard_capabilities(body);
                self.location_capabilities(body);
                self.motion_capabilities(body);
                self.inspection_capabilities(body);
                self.hover_capabilities(body);
                self.repl_capabilities(body);
                self.supports_configuration = body["supportsConfigurationDoneRequest"] == true;
                self.state.supports_functions = body["supportsFunctionBreakpoints"] == true;
                self.point_support = [
                    "supportsConditionalBreakpoints",
                    "supportsHitConditionalBreakpoints",
                    "supportsLogPoints",
                ]
                .map(|field| body[field] == true);
                self.mode_capabilities(body);
                self.connect_sent = true;
                let args = self.launch.arguments.clone();
                let command = if self.state.attached {
                    "attach"
                } else {
                    "launch"
                };
                self.request(command, args, Pending::Connect);
                // Some adapters emit initialized before the launch or attach reply.
                // Waiting for that reply first can deadlock configuration.
                self.configure();
            }
            Pending::Connect | Pending::Cleanup => {}
            Pending::Scripts(since) => self.loaded_reply(since, Ok(body)),
            Pending::Source(read) => self.source_reply(read, Ok(body)),
            Pending::Restart => self.restarted(Ok(())),
            Pending::Inspect(query, _) => self.inspection_reply(query, body),
            Pending::Hover(query) => self.hover_reply(query, Ok(body)),
            Pending::Repl(query) => self.repl_reply(query, Ok(body)),
            Pending::StepTargets { at, token, .. } => self.step_targets_reply(at, token, Ok(body)),
            Pending::SetData(sent) => {
                self.data_reply(sent, Some(body));
                self.configuration_done();
            }
            Pending::SetModes(batch) => self.mode_reply(batch, Ok(body)),
            Pending::ExceptionInfo { stop, thread } => self.exception_reply(stop, thread, Ok(body)),
            Pending::Functions => {
                let mut errors = vec![];
                for (binding, bp) in self.bindings.iter_mut().zip(items(body, "breakpoints")) {
                    binding.id = bp["id"].as_i64();
                    binding.verified = bp["verified"] == true;
                    if !binding.verified
                        && let Some(message) = bp["message"].as_str()
                    {
                        errors.push(format!("{} · {message}", binding.point.name));
                    }
                }
                for error in errors {
                    self.output(&error);
                }
                self.verify_functions();
                self.configuration_done();
            }
            Pending::Points(path) => self.points_reply(path, Ok(body)),
            Pending::Locations(path, line) => self.location_reply(path, line, body),
            Pending::Configuration => self.configured(),
            Pending::Threads { stopped } => {
                self.state.threads = items(body, "threads")
                    .iter()
                    .filter_map(|t| Some((t["id"].as_i64()?, label(&t["name"]))))
                    .collect();
                // LLDB on Windows can stop a newly spawned libtest worker
                // before it appears in the first thread list. stackTrace
                // already accepts the event's ID. This hint only belongs to
                // the initial request, never to later invalidation refreshes.
                if let Some(id) = stopped
                    && !self.state.threads.iter().any(|t| t.0 == id)
                {
                    self.state.threads.push((id, format!("Thread {id}")));
                }
                let selected = self
                    .state
                    .thread
                    .filter(|id| {
                        self.state.threads.is_empty()
                            || self.state.threads.iter().any(|(tid, _)| tid == id)
                    })
                    .or_else(|| self.state.threads.first().map(|t| t.0));
                self.state.thread = selected;
                if self.state.phase == Phase::Paused
                    && let Some(id) = selected
                {
                    self.stack(id);
                } else {
                    self.trigger_frame(None);
                }
            }
            Pending::Stack(request) => self.stack_reply(request, Ok(body)),
            Pending::Scopes => self.populate_scopes(items(body, "scopes")),
            Pending::Variables(since) => self.variable_reply(seq, since, Ok(body)),
            Pending::Write(start) => self.value_reply(start, Ok(())),
            Pending::CopyValue(read) => self.copied(read, body["result"].as_str()),
            Pending::Evaluate(id, start) => self.watch_result(&id, start, Ok(body)),
            Pending::WatchChildren(target, start) => self.watch_children(target, start, Ok(body)),
            Pending::Console(expression) => {
                self.evaluation(
                    &expression,
                    Ok(body["result"].as_str().unwrap_or("(no result)")),
                );
            }
            Pending::Resume => self.running(),
            Pending::Pause => {}
        }
    }

    fn configure(&mut self) {
        if !self.connect_sent || !self.initialized || self.configuring {
            return;
        }
        self.configuring = true;
        self.refresh_breakpoints();
    }

    fn refresh_breakpoints(&mut self) {
        self.data_policy(None);
        self.configure_modes();
        self.send_functions();
        let points = std::mem::take(&mut self.launch.points);
        let settings = std::mem::take(&mut self.settings);
        self.points(points, settings);
    }

    fn send_functions(&mut self) {
        if !self.configuring {
            return;
        }
        let functions = if self.state.breakpoints_muted {
            &[][..]
        } else {
            self.functions.as_slice()
        };
        if !self.state.supports_functions {
            self.pending.retain(|_, p| !matches!(p, Pending::Functions));
            self.bindings.clear();
            self.state.verified_functions.clear();
            if !functions.is_empty() {
                self.output("Adapter does not support function breakpoints");
            }
            return;
        }
        let mut seen = std::collections::HashSet::new();
        let mut messages = vec![];
        let mut next = vec![];
        for point in functions {
            if point.name.trim().is_empty() || !seen.insert(&point.name) {
                continue;
            }
            if !point.condition.is_empty() && !self.point_support[0] {
                messages.push(format!(
                    "{} · Adapter does not support condition",
                    point.name
                ));
                continue;
            }
            if !point.hit_condition.is_empty() && !self.point_support[1] {
                messages.push(format!(
                    "{} · Adapter does not support hit count",
                    point.name
                ));
                continue;
            }
            next.push(FunctionBinding {
                point: point.clone(),
                id: None,
                verified: false,
            });
        }
        for message in messages {
            self.output(&message);
        }
        if !self.functions_failed
            && self
                .bindings
                .iter()
                .map(|b| &b.point)
                .eq(next.iter().map(|b| &b.point))
        {
            return;
        }
        // A full replacement invalidates the prior reply, even when just
        // one condition changed and the function names stayed the same.
        self.pending.retain(|_, p| !matches!(p, Pending::Functions));
        self.functions_failed = false;
        self.bindings = next;
        self.state.verified_functions.clear();
        let list: Vec<_> = self
            .bindings
            .iter()
            .map(|binding| {
                let point = &binding.point;
                let mut entry = json!({"name":point.name});
                if !point.condition.is_empty() {
                    entry["condition"] = json!(point.condition);
                }
                if !point.hit_condition.is_empty() {
                    entry["hitCondition"] = json!(point.hit_condition);
                }
                entry
            })
            .collect();
        self.request(
            "setFunctionBreakpoints",
            json!({"breakpoints":list}),
            Pending::Functions,
        );
    }

    fn verify_functions(&mut self) {
        self.state.verified_functions = self
            .bindings
            .iter()
            .filter(|b| b.verified)
            .map(|b| b.point.name.clone())
            .collect();
    }

    fn configuration_done(&mut self) {
        if !self.configuring
            || self.configuration_sent
            || self.pending.values().any(|p| {
                matches!(
                    p,
                    Pending::Points(_)
                        | Pending::Functions
                        | Pending::SetModes(_)
                        | Pending::SetData(_)
                )
            })
        {
            return;
        }
        self.configuration_sent = true;
        if self.supports_configuration {
            self.request("configurationDone", json!({}), Pending::Configuration);
        } else {
            self.configured();
        }
    }

    fn configured(&mut self) {
        if self.state.phase == Phase::Starting && !self.state.restart_pending {
            self.running();
        }
        self.auto_scripts();
    }

    fn clear_variables(&mut self) {
        self.lazy = Default::default();
        self.clear_clipboard_request();
        self.clear_value_write();
        self.restore_scopes = None;
        self.clear_hover();
        self.clear_repl();
        self.clear_inspection();
        self.pending.retain(|_, p| {
            !matches!(
                p,
                Pending::Scopes
                    | Pending::Variables(_)
                    | Pending::Evaluate(..)
                    | Pending::WatchChildren(..)
                    | Pending::Console(_)
            )
        });
        self.clear_watch_values();
        self.handles.clear();
        self.state.variables.clear();
    }

    fn clear_stack(&mut self) {
        self.sources.clear_frames();
        self.inspection.instructions.clear();
        self.clear_step_targets();
        self.clear_variables();
        self.pending.retain(|_, p| !matches!(p, Pending::Stack(_)));
        self.state.stack = StackPage {
            epoch: self.state.stack.epoch.saturating_add(1),
            ..StackPage::default()
        };
        self.state.frames.clear();
        self.state.frame = None;
    }

    fn clear_motion(&mut self) {
        self.cancel_trigger_motion();
        self.state.motion_pending = false;
        self.clear_stack();
        self.pending.retain(|_, p| {
            !matches!(
                p,
                Pending::Threads { .. } | Pending::Pause | Pending::Resume
            )
        });
    }

    fn running(&mut self) {
        if self.state.phase == Phase::Running {
            return;
        }
        self.clear_motion();
        self.clear_locations();
        self.clear_exception();
        self.state.phase = Phase::Running;
        self.state.info = "Running".into();
    }

    fn threads(&mut self, stopped: Option<i64>) {
        if !self
            .pending
            .values()
            .any(|p| matches!(p, Pending::Threads { .. }))
        {
            self.request("threads", json!({}), Pending::Threads { stopped });
        }
    }

    fn stack(&mut self, id: i64) {
        self.clear_stack();
        self.state.thread = Some(id);
        self.select_exception();
        self.request_stack(0);
    }

    fn scopes(&mut self, id: i64) {
        // A variables-only invalidation refreshes this same frame. Keep a
        // target picker usable until its actual frame or stop changes.
        if self.state.frame != Some(id) {
            self.clear_step_targets();
        }
        self.clear_variables();
        self.state.frame = Some(id);
        self.request("scopes", json!({"frameId":id}), Pending::Scopes);
        self.evaluate_watches();
    }

    pub(super) fn initial_target(&mut self, target: RunTarget) {
        self.run_to(None, target)
    }
    pub(super) fn tick(&mut self) -> bool {
        let changed = self.cursor_tick()
            | self.repl_tick()
            | self.step_targets_tick()
            | self.trigger_tick()
            | self.value_tick()
            | self.inspection_tick()
            | self.watch_tick()
            | self.hover_tick()
            | self.stack_tick()
            | self.scripts_tick()
            | self.variables_tick()
            | self.clipboard_tick();
        if changed {
            self.pump_lazy();
        }
        changed
    }
    pub(super) fn control(&mut self, c: Control) {
        self.control_inner(c);
        self.pump_lazy();
    }

    fn control_inner(&mut self, c: Control) {
        match c {
            Control::AutoExpandLazy(enabled) => return self.auto_expand_lazy(enabled),
            Control::LoadedSources => return self.request_scripts(),
            Control::Source { token, script } => return self.request_source(token, script),
            _ => {}
        }
        if self.state.restart_pending
            && !matches!(
                c,
                Control::Points(_)
                    | Control::ConfigurePoints(..)
                    | Control::BreakpointPolicy { .. }
                    | Control::Functions(_)
                    | Control::Watches { .. }
                    | Control::WatchEntries { .. }
                    | Control::RemoveWatch(_)
                    | Control::SetException { .. }
                    | Control::ClearConsole { .. }
            )
        {
            return;
        }
        let paused = self.state.phase == Phase::Paused;
        let c = match c {
            Control::CopyWatch {
                at,
                version,
                key,
                token,
            } => return self.copy_watch(at, version, key, token),
            Control::CopyVariable { at, key, token } => return self.copy_variable(at, key, token),
            Control::Stack { key, action } => {
                if self.ended || !self.state.can_stack(key, action) {
                    return;
                }
                match action {
                    StackAction::Frame(id) => Control::Frame(id),
                    StackAction::Thread(id) => Control::Thread(id),
                    StackAction::More(start) => return self.request_stack(start),
                }
            }
            Control::Forward { at, kind } => {
                if self.state.paused_at() != Some(at) {
                    return;
                }
                match kind {
                    Forward::Continue => Control::Continue,
                    Forward::Next => Control::Next,
                    Forward::StepIn => Control::StepIn,
                    Forward::StepOut => Control::StepOut,
                }
            }
            c => c,
        };
        if self.state.motion_pending
            && matches!(
                c,
                Control::Frame(_)
                    | Control::Thread(_)
                    | Control::Motion { .. }
                    | Control::RunTo { .. }
            )
        {
            return;
        }
        if self.cursor_waiting() {
            match &c {
                Control::Thread(id)
                    if self.state.thread != Some(*id)
                        && self.state.threads.iter().any(|t| t.0 == *id) =>
                {
                    self.cancel_run_to()
                }
                Control::Frame(id)
                    if self.state.frame != Some(*id)
                        && self.state.frames.iter().any(|f| f.id == *id && !f.is_label) =>
                {
                    self.cancel_run_to()
                }
                Control::Thread(_)
                | Control::Frame(_)
                | Control::Motion { .. }
                | Control::RunTo { .. }
                | Control::Continue
                | Control::Next
                | Control::StepIn
                | Control::StepOut => return,
                _ => {}
            }
        }
        if paused && self.defer_trigger_motion(&c) {
            return;
        }
        match c {
            Control::Restart => self.restart(),
            Control::SetValue {
                at,
                token,
                target,
                value,
            } => self.set_value(at, token, target, value),
            Control::ReplComplete {
                at,
                token,
                text,
                column_utf16,
            } => self.repl_complete(at, token, text, column_utf16),
            Control::ClearConsole { through } => self.clear_console(through),
            Control::StepTargets { at, token } => self.request_step_targets(at, token),
            Control::Motion { at, kind } => self.motion(at, kind),
            Control::Hover { .. } | Control::HoverTree { .. } | Control::HoverClear(_) => {
                self.hover_control(c)
            }
            Control::RunTo { at, target } => self.run_to(Some(at), target),
            Control::CancelRunTo => self.cancel_run_to(),
            Control::ToggleInstruction { .. }
            | Control::RemoveInstruction(_)
            | Control::EditInstruction { .. }
            | Control::ClearInstructions
            | Control::SetException { .. } => self.mode_control(c),
            Control::DataInfo(_)
            | Control::AddData { .. }
            | Control::RemoveData(_)
            | Control::ClearData
            | Control::ReadMemory { .. }
            | Control::Disassemble { .. } => self.inspect(c),
            Control::Points(points) => self.points(points, PointSettings::new()),
            Control::BreakpointLocations(points) => self.request_locations(points),
            Control::ConfigurePoints(points, settings) => self.points(points, settings),
            Control::BreakpointPolicy {
                muted,
                enable_all,
                points,
                settings,
                functions,
            } => {
                let changed = self.state.breakpoints_muted != muted;
                self.state.breakpoints_muted = muted;
                self.data_policy(enable_all);
                self.mode_policy(changed, enable_all);
                self.functions = functions;
                self.send_functions();
                // Source synchronization can complete the initial handshake.
                // All other replacements must already be pending at that point.
                self.points(points, settings);
            }
            Control::Functions(points) => {
                self.functions = points;
                self.send_functions();
                self.configuration_done();
            }
            Control::Console {
                stop_id,
                frame,
                expression,
            } => {
                if paused
                    && self.state.stop_id == stop_id
                    && self.state.frame == Some(frame)
                    && !self.pending.values().any(|p| matches!(p, Pending::Resume))
                {
                    self.request(
                        "evaluate",
                        json!({"context":"repl","expression":expression,"frameId":frame}),
                        Pending::Console(expression),
                    );
                } else {
                    self.console_error("Evaluation cancelled: selected frame changed");
                }
            }
            Control::WatchTree {
                at,
                version,
                target,
                key,
                action,
            } => self.watch_action(at, version, target, key, action),
            Control::Watches {
                version,
                expressions,
            } => self.set_watches(version, expressions),
            Control::WatchEntries { version, entries } => self.set_watch_entries(version, entries),
            Control::RemoveWatch(expression) => self.remove_watch(&expression),
            Control::Pause if self.state.phase == Phase::Running => {
                if !self.pending.values().any(|p| matches!(p, Pending::Pause)) {
                    self.request(
                        "pause",
                        json!({"threadId":self.state.thread.unwrap_or(0)}),
                        Pending::Pause,
                    );
                }
            }
            Control::Thread(id) if paused && self.state.threads.iter().any(|t| t.0 == id) => {
                self.pending
                    .retain(|_, p| !matches!(p, Pending::Threads { .. }));
                self.stack(id);
            }
            Control::Frame(id)
                if paused && self.state.frames.iter().any(|f| f.id == id && !f.is_label) =>
            {
                self.scopes(id)
            }
            Control::Variable { at, key, action } => self.variable_control(at, key, action),
            Control::Continue | Control::Next | Control::StepIn | Control::StepOut if paused => {
                let Some(thread) = self.state.thread else {
                    return;
                };
                if self.pending.values().any(|p| matches!(p, Pending::Resume)) {
                    return;
                }
                let command = match c {
                    Control::Next => "next",
                    Control::StepIn => "stepIn",
                    Control::StepOut => "stepOut",
                    _ => "continue",
                };
                self.clear_inspection();
                self.request(
                    command,
                    json!({"threadId":thread,"singleThread":false}),
                    Pending::Resume,
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn fixture() -> Session {
        Session::new(
            Launch {
                root: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
                adapter: PathBuf::from("mock"),
                args: vec![],
                adapter_id: "mock".into(),
                arguments: json!({"program":"demo"}),
                points: Points::new(),
            },
            PointSettings::new(),
            false,
            vec![],
        )
    }

    impl Session {
        pub(super) fn take(&mut self, command: &str) -> Value {
            let msg = self.outbox.remove(0);
            assert_eq!(msg["command"], command);
            msg
        }
        pub(super) fn reply(&mut self, req: Value, body: Value) {
            self.receive(
                json!({"type":"response","command":req["command"],"request_seq":req["seq"],
                "success":true,"body":body}),
            )
            .unwrap();
        }
        pub(super) fn answer(&mut self, command: &str, body: Value) {
            let request = self.take(command);
            self.reply(request, body);
        }
        pub(super) fn stopped(&mut self, id: i64) {
            self.event("stopped", &json!({"threadId":id,"reason":"breakpoint"}));
            self.answer(
                "threads",
                json!({"threads":[{"id":3,"name":"main"},{"id":10,"name":"worker"}]}),
            );
        }
    }

    #[test]
    fn a_new_worker_can_hit_a_breakpoint_before_it_appears_in_threads() {
        let mut s = fixture();
        s.event(
            "stopped",
            &json!({"threadId":17,"reason":"breakpoint","allThreadsStopped":true}),
        );
        s.answer("threads", json!({"threads":[{"id":3,"name":"main"}]}));
        assert_eq!(s.state.thread, Some(17));
        assert_eq!(s.state.threads[1], (17, "Thread 17".into()));
        let stack = s.take("stackTrace");
        assert_eq!(stack["arguments"]["threadId"], 17);
        s.reply(
            stack,
            json!({"stackFrames":[{"id":8,"name":"test_fn","line":2}]}),
        );
        s.answer("scopes", json!({"scopes":[]}));
        s.event("invalidated", &json!({"areas":["threads"]}));
        s.answer("threads", json!({"threads":[{"id":3,"name":"main"}]}));
        assert_eq!(s.state.thread, Some(3));
        assert_eq!(s.take("stackTrace")["arguments"]["threadId"], 3);
    }

    #[test]
    fn queued_forward_action_cannot_continue_a_new_stop_with_the_same_thread() {
        let mut s = fixture();
        s.stopped(3);
        s.take("stackTrace");
        let at = s.state.paused_at().unwrap();
        s.stopped(3);
        s.take("stackTrace");
        assert_ne!(s.state.paused_at(), Some(at));
        s.control(Control::Forward {
            at,
            kind: Forward::Continue,
        });
        assert!(s.outbox.is_empty() && !s.state.motion_pending);
        s.control(Control::Forward {
            at: s.state.paused_at().unwrap(),
            kind: Forward::StepOut,
        });
        s.take("stepOut");
        assert!(s.state.motion_pending);
    }

    #[test]
    fn attach_sends_only_supplied_arguments_and_never_terminates_on_disconnect() {
        for fail in [false, true] {
            let mut launch = fixture().launch;
            launch.arguments = json!({"pid":12345});
            let mut s = Session::new(launch, PointSettings::new(), true, vec![]);
            assert!(s.state.attached);
            assert_eq!(s.disconnect().1["arguments"]["terminateDebuggee"], false);
            s.initialize();
            s.answer(
                "initialize",
                json!({"supportsConfigurationDoneRequest":true}),
            );
            let request = s.take("attach");
            assert_eq!(request["arguments"], json!({"pid":12345}));
            let outcome = if fail {
                let result = s.receive(
                    json!({"type":"response","request_seq":request["seq"],"command":"attach",
                    "success":false,"message":"target unavailable"}),
                );
                assert!(result.is_err());
                result
            } else {
                // Some adapters cannot finish attach before configurationDone.
                s.event("initialized", &json!({}));
                s.answer("configurationDone", json!({}));
                s.reply(request, json!({}));
                assert_eq!(s.state.phase, Phase::Running);
                s.stopped(3);
                Ok(())
            };
            let (seq, packet) = s.disconnect();
            assert_eq!(
                packet,
                json!({"type":"request","seq":seq,"command":"disconnect",
                "arguments":{"restart":false,"terminateDebuggee":false}})
            );
            s.finish(outcome);
            assert!(s.state.attached);
            assert_eq!(s.state.phase, Phase::Ended);
            assert_eq!(s.disconnect().1["arguments"]["terminateDebuggee"], false);
        }
        assert_eq!(
            fixture().disconnect().1["arguments"]["terminateDebuggee"],
            true
        );
    }

    fn function(name: &str) -> FunctionPoint {
        FunctionPoint {
            name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn exception_defaults_and_pending_edits_gate_initial_configuration() {
        let mut s = fixture();
        s.initialize();
        s.answer(
            "initialize",
            json!({
                "supportsConfigurationDoneRequest":true,
                "supportsInstructionBreakpoints":true,
                "supportsExceptionFilterOptions":true,
                "exceptionBreakpointFilters":[
                    {"filter":"first","label":"Caught","default":true,"supportsCondition":true},
                    {"filter":"second","label":"Escaped"},{"filter":"first"},{"filter":""}
                ]
            }),
        );
        let _launch = s.take("launch");
        s.event("initialized", &json!({}));
        let code = s.take("setInstructionBreakpoints");
        assert_eq!(code["arguments"], json!({"breakpoints":[]}));
        let old = s.take("setExceptionBreakpoints");
        assert_eq!(
            old["arguments"],
            json!({"filters":[],"filterOptions":[{"filterId":"first"}]})
        );
        assert_eq!(s.state.exception_filters.len(), 2);
        let token = s.state.exception_filters[0].token;
        for edit in ["a", "b"] {
            s.control(Control::SetException {
                token,
                enabled: true,
                condition: edit.into(),
            });
        }
        assert!(s.outbox.is_empty());
        s.reply(old, json!({"breakpoints":[{"id":91,"verified":true}]}));
        let newest = s.take("setExceptionBreakpoints");
        assert_eq!(
            newest["arguments"]["filterOptions"],
            json!([{"filterId":"first","condition":"b"}])
        );
        assert_eq!(s.state.exception_filters[0].message, "Pending");
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":91,"verified":true}}),
        );
        assert!(!s.state.exception_filters[0].verified);
        s.reply(
            newest,
            json!({"breakpoints":[{"id":92,"verified":false,"message":"deferred"}]}),
        );
        assert_eq!(s.state.exception_filters[0].message, "deferred");
        assert!(s.outbox.is_empty());
        s.reply(code, json!({"breakpoints":[]}));
        s.answer("configurationDone", json!({}));
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":92,"verified":true}}),
        );
        assert!(s.state.exception_filters[0].verified);
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsExceptionFilterOptions":false}}),
        );
        let revoke = s.take("setExceptionBreakpoints");
        assert_eq!(revoke["arguments"], json!({"filters":[]}));
        assert!(!s.state.exception_filters[0].supports_condition);
        s.reply(revoke, json!({}));
        assert!(!s.state.exception_filters[0].verified);
        s.control(Control::SetException {
            token,
            enabled: true,
            condition: "ignored".into(),
        });
        assert!(s.outbox.is_empty());
        s.control(Control::SetException {
            token,
            enabled: true,
            condition: String::new(),
        });
        let plain = s.take("setExceptionBreakpoints");
        assert_eq!(plain["arguments"], json!({"filters":["first"]}));
        s.reply(plain, Value::Null);
        assert!(s.state.exception_filters[0].verified);
        s.event(
            "capabilities",
            &json!({"capabilities":{"exceptionBreakpointFilters":[
                {"filter":"first","label":"Renamed","default":false},
                {"filter":"third","default":true}
            ]}}),
        );
        assert_eq!(s.state.exception_filters[0].token, token);
        assert!(s.state.exception_filters[0].enabled);
        let refreshed = s.take("setExceptionBreakpoints");
        assert_eq!(refreshed["arguments"]["filters"], json!(["first", "third"]));
        s.reply(refreshed, json!({"breakpoints":[{"verified":true}]}));
        assert_eq!(s.state.info, "Exception filters · 1/2 verified");
        assert_eq!(s.state.exception_filters[1].message, "Unverified");
        s.finish(Ok(()));
        assert!(s.state.exception_filters.is_empty() && !s.state.supports_instructions);
    }

    #[test]
    fn instruction_changes_use_only_current_disassembly_and_acknowledged_ids() {
        let (mut s, _) = inspect_fixture();
        let toggle = |address: &str, stop_id, frame| Control::ToggleInstruction {
            address: address.into(),
            stop_id,
            frame,
        };
        s.control(toggle("0x10", 1, 7));
        assert!(s.outbox.is_empty());
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsInstructionBreakpoints":true}}),
        );
        s.answer("setInstructionBreakpoints", json!({"breakpoints":[]}));
        s.control(Control::Disassemble {
            stop_id: 1,
            frame: 7,
            offset: 0,
        });
        s.answer(
            "disassemble",
            json!({"instructions":[
                {"address":"0x10","instruction":"nop"},
                {"address":"0x11","presentationHint":"invalid"},
                {"address":"?", "instruction":"unknown"}
            ]}),
        );
        for c in [
            toggle("0x11", 1, 7),
            toggle("0x20", 1, 7),
            toggle("?", 1, 7),
            toggle("0x10", 0, 7),
            toggle("0x10", 1, 8),
        ] {
            s.control(c);
            assert!(s.outbox.is_empty());
        }
        s.control(toggle("0x10", 1, 7));
        let first = s.take("setInstructionBreakpoints");
        assert_eq!(
            first["arguments"],
            json!({"breakpoints":[{"instructionReference":"0x10"}]})
        );
        let token = s.state.instruction_breakpoints[0].token;
        let edit = Control::EditInstruction {
            token,
            condition: "ready".into(),
            hit_condition: "5".into(),
        };
        s.control(edit.clone());
        assert!(s.state.instruction_breakpoints[0].condition.is_empty());
        s.event("capabilities",&json!({"capabilities":{"supportsConditionalBreakpoints":true,"supportsHitConditionalBreakpoints":true}}));
        s.control(edit);
        assert!(s.outbox.is_empty());
        s.reply(first, json!({"breakpoints":[{"id":10,"verified":true}]}));
        let updated = s.take("setInstructionBreakpoints");
        assert_eq!(
            updated["arguments"]["breakpoints"],
            json!([{
                "instructionReference":"0x10","condition":"ready","hitCondition":"5"
            }])
        );
        s.reply(updated, json!({"breakpoints":[{"id":11,"verified":true}]}));
        assert_eq!(s.state.info, "Instruction breakpoints · 1/1 verified");
        s.event(
            "breakpoint",
            &json!({"reason":"removed","breakpoint":{"id":10}}),
        );
        assert!(s.state.instruction_breakpoints[0].verified);
        s.event("continued", &json!({}));
        s.control(toggle("0x10", 1, 7));
        assert!(s.outbox.is_empty());
        s.event(
            "stopped",
            &json!({"threadId":3,"reason":"instruction breakpoint","hitBreakpointIds":[11]}),
        );
        assert_eq!(s.state.info, "Paused · Instruction breakpoint · 0x10");
        s.take("threads");
        s.event(
            "breakpoint",
            &json!({"reason":"removed","breakpoint":{"id":11}}),
        );
        assert_eq!(
            s.state.instruction_breakpoints[0].message,
            "Removed by adapter"
        );
        s.control(Control::RemoveInstruction(token));
        let clear = s.take("setInstructionBreakpoints");
        assert_eq!(clear["arguments"]["breakpoints"], json!([]));
        s.reply(clear, json!({}));
        assert!(s.state.instruction_breakpoints.is_empty());
        assert_eq!(s.state.info, "Instruction breakpoints · 0/0 verified");
    }

    #[test]
    fn clearing_an_inflight_instruction_cannot_resurrect_it_and_rejection_can_retry() {
        let (mut s, _) = inspect_fixture();
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsInstructionBreakpoints":true}}),
        );
        s.answer("setInstructionBreakpoints", json!({}));
        s.control(Control::Disassemble {
            stop_id: 1,
            frame: 7,
            offset: 0,
        });
        s.answer(
            "disassemble",
            json!({"instructions":[{"address":"0x22","instruction":"nop"}]}),
        );
        s.control(Control::ToggleInstruction {
            stop_id: 1,
            frame: 7,
            address: "0x22".into(),
        });
        let add = s.take("setInstructionBreakpoints");
        let token = s.state.instruction_breakpoints[0].token;
        s.control(Control::ClearInstructions);
        assert!(s.outbox.is_empty() && s.state.instruction_breakpoints.is_empty());
        s.reply(add, json!({"breakpoints":[{"id":9,"verified":true}]}));
        let clear = s.take("setInstructionBreakpoints");
        assert_eq!(clear["arguments"]["breakpoints"], json!([]));
        assert!(s.state.instruction_breakpoints.is_empty());
        s.receive(
            json!({"type":"response","request_seq":clear["seq"],"command":clear["command"],
            "success":false,"message":"busy"}),
        )
        .unwrap();
        assert_eq!(s.state.instruction_breakpoints[0].token, token);
        assert!(!s.state.instruction_breakpoints[0].verified);
        assert_eq!(s.state.info, "setInstructionBreakpoints: busy");
        s.control(Control::ClearInstructions);
        let retry = s.take("setInstructionBreakpoints");
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsInstructionBreakpoints":false}}),
        );
        s.reply(retry, json!({"breakpoints":[{"id":9,"verified":true}]}));
        assert!(s.state.instruction_breakpoints.is_empty() && !s.state.supports_instructions);
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn exception_details_follow_the_stopped_thread_and_expire_on_continue() {
        let mut s = fixture();
        s.event(
            "stopped",
            &json!({"reason":"exception","description":"signal","text":"abort","threadId":3}),
        );
        s.take("threads");
        assert_eq!(s.state.exception.as_ref().unwrap().description, "signal");
        assert!(s.outbox.is_empty());
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsExceptionInfoRequest":true}}),
        );
        let old = s.take("exceptionInfo");
        assert_eq!(old["arguments"]["threadId"], 3);
        s.event(
            "stopped",
            &json!({"reason":"exception","text":"new failure"}),
        );
        s.reply(old, json!({"exceptionId":"stale"}));
        assert_eq!(
            s.state.exception.as_ref().unwrap().description,
            "new failure"
        );
        s.answer("threads", json!({"threads":[{"id":10},{"id":3}]}));
        let detail = s.take("exceptionInfo");
        assert_eq!(detail["arguments"]["threadId"], 10);
        s.take("stackTrace");
        s.reply(
            detail,
            json!({"exceptionId":"panic","description":"Failure","breakMode":"always","details":{
                "message":"invalid index","typeName":"Error","stackTrace":"frame A\nframe B",
                "innerException":[{"message":"inner failure"}]
            }}),
        );
        let detail = s.state.exception.as_ref().unwrap();
        assert_eq!(detail.id, "panic");
        assert_eq!(detail.break_mode, "always");
        assert!(detail.details.iter().any(|line| line == "inner failure"));
        s.control(Control::Thread(3));
        s.take("stackTrace");
        assert!(s.state.exception.is_none());
        s.control(Control::Thread(10));
        s.take("stackTrace");
        assert_eq!(s.state.exception.as_ref().unwrap().id, "panic");
        s.event("continued", &Value::Null);
        assert!(s.state.exception.is_none());
        s.event("stopped", &json!({"reason":"breakpoint","threadId":3}));
        s.take("threads");
        assert!(s.state.exception.is_none() && s.outbox.is_empty());
    }

    #[test]
    fn failed_sets_do_not_block_launch_or_leave_fake_verification() {
        let mut s = fixture();
        s.initialize();
        s.answer(
            "initialize",
            json!({"exceptionBreakpointFilters":[{"filter":"all","default":true}],
            "supportsConfigurationDoneRequest":true,"supportsExceptionInfoRequest":true}),
        );
        s.take("launch");
        s.event("initialized", &json!({}));
        let set = s.take("setExceptionBreakpoints");
        s.receive(json!({"type":"response","request_seq":set["seq"],"command":set["command"],"success":false,"message":"not available"})).unwrap();
        assert_eq!(s.state.info, "setExceptionBreakpoints: not available");
        assert!(!s.state.exception_filters[0].verified);
        assert!(
            s.state.exception_filters[0]
                .message
                .contains("not available")
        );
        s.answer("configurationDone", json!({}));
        s.event(
            "stopped",
            &json!({"reason":"exception","description":"source event","threadId":10}),
        );
        s.take("threads");
        let info = s.take("exceptionInfo");
        s.receive(json!({"type":"response","request_seq":info["seq"],"command":"exceptionInfo","success":false,"message":"missing"})).unwrap();
        assert_eq!(
            s.state.exception.as_ref().unwrap().description,
            "source event"
        );
        assert_eq!(s.state.info, "Paused · source event");
    }

    #[test]
    fn configuration_waits_for_source_and_latest_function_breakpoints() {
        let mut launch = fixture().launch;
        let file = launch.root.join("main.rs");
        launch.points.insert(file.clone(), vec![3]);
        let mut point = FunctionPoint {
            name: "demo::sum".into(),
            condition: "n > 0".into(),
            hit_condition: "2".into(),
        };
        let mut s = Session::new(
            launch,
            PointSettings::new(),
            false,
            vec![point.clone(), function("unused")],
        );
        s.initialize();
        s.event("initialized", &json!({}));
        s.answer(
            "initialize",
            json!({"supportsFunctionBreakpoints":true,
            "supportsConditionalBreakpoints":true,"supportsHitConditionalBreakpoints":true,
            "supportsConfigurationDoneRequest":true}),
        );
        assert!(s.state.supports_functions);
        let started = s.take("launch");
        let old = s.take("setFunctionBreakpoints");
        assert_eq!(
            old["arguments"],
            json!({"breakpoints":[
                {"name":"demo::sum","condition":"n > 0","hitCondition":"2"},{"name":"unused"}
            ]})
        );
        let source = s.take("setBreakpoints");
        assert!(s.outbox.is_empty());
        point.condition.clear();
        let updated = Control::Functions(vec![point, function("unused")]);
        s.control(updated.clone());
        let current = s.take("setFunctionBreakpoints");
        assert_eq!(
            current["arguments"]["breakpoints"][0],
            json!({"name":"demo::sum","hitCondition":"2"})
        );
        s.reply(old, json!({"breakpoints":[{"id":12,"verified":true}]}));
        assert!(s.state.verified_functions.is_empty() && s.outbox.is_empty());
        s.reply(source, json!({"breakpoints":[{"id":21,"verified":true}]}));
        assert!(s.outbox.is_empty());
        s.reply(current,json!({"breakpoints":[{"id":31,"verified":true},{"id":32,"verified":false,"message":"pending symbols"}]}));
        assert_eq!(s.state.verified_functions, ["demo::sum"]);
        assert!(s.state.output.last().unwrap().contains("pending symbols"));
        s.answer("configurationDone", json!({}));
        s.reply(started, json!({}));
        s.control(updated);
        assert!(s.outbox.is_empty());
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":32,"verified":true}}),
        );
        s.event(
            "breakpoint",
            &json!({"reason":"removed","breakpoint":{"id":31,"verified":true}}),
        );
        assert_eq!(s.state.verified_functions, ["unused"]);
        assert_eq!(s.state.verified[&file], [3]);
        s.control(Control::Functions(vec![]));
        let clear = s.take("setFunctionBreakpoints");
        assert_eq!(clear["arguments"]["breakpoints"], json!([]));
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":32,"verified":true}}),
        );
        s.reply(clear, json!({"breakpoints":[]}));
        assert!(s.state.verified_functions.is_empty() && s.outbox.is_empty());
    }

    #[test]
    fn functions_respect_capabilities_and_errors_allow_retry() {
        let mut s = fixture();
        let mut guarded = function("conditional");
        guarded.condition = "flag".into();
        let mut counted = function("counted");
        counted.hit_condition = "3".into();
        let list = Control::Functions(vec![guarded, counted, function("main"), function("main")]);
        s.control(list.clone());
        s.initialize();
        s.answer("initialize", json!({"supportsFunctionBreakpoints":false}));
        s.take("launch");
        s.event("initialized", &json!({}));
        assert_eq!(s.state.phase, Phase::Running);
        assert!(!s.state.supports_functions && s.outbox.is_empty());
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsFunctionBreakpoints":true}}),
        );
        let req = s.take("setFunctionBreakpoints");
        assert_eq!(req["arguments"]["breakpoints"], json!([{"name":"main"}]));
        s.receive(json!({"type":"response","request_seq":req["seq"],"command":"setFunctionBreakpoints","success":false,"message":"retry"})).unwrap();
        assert!(s.state.verified_functions.is_empty());
        s.control(list);
        s.answer(
            "setFunctionBreakpoints",
            json!({"breakpoints":[{"verified":true}]}),
        );
        assert_eq!(s.state.verified_functions, ["main"]);
        s.finish(Ok(()));
        assert!(s.state.verified_functions.is_empty());
    }

    #[test]
    fn inspection_uses_only_visible_variables_and_the_selected_instruction_pointer() {
        let (mut s, target) = inspect_fixture();
        assert!(s.state.variables[1].has_memory && s.state.frames[0].has_instructions);
        assert!(!s.state.variables[2].has_memory && !s.state.frames[1].has_instructions);
        s.control(Control::ReadMemory { target, offset: 0 });
        let old = s.take("readMemory");
        assert_eq!(
            old["arguments"],
            json!({"memoryReference":"variable:array","count":64,"offset":0})
        );
        s.control(Control::ReadMemory {
            target,
            offset: MEMORY_PAGE,
        });
        let next = s.take("readMemory");
        assert_eq!(next["arguments"]["offset"], MEMORY_PAGE);
        s.reply(
            next,
            json!({"address":"0x140","data":"AQID","unreadableBytes":99}),
        );
        s.reply(old, json!({"address":"0x100","data":"BAUG"}));
        let memory = s.state.memory.as_ref().unwrap();
        assert_eq!(memory.bytes, [1, 2, 3]);
        assert_eq!(memory.unreadable, MEMORY_PAGE - 3);
        assert_eq!(memory.target, target);
        assert_eq!(memory.offset, MEMORY_PAGE);
        let read_code = Control::Disassemble {
            stop_id: s.state.stop_id,
            frame: 7,
            offset: INSTRUCTION_PAGE,
        };
        s.control(read_code.clone());
        let code = s.take("disassemble");
        assert_eq!(
            code["arguments"],
            json!({"memoryReference":"frame:pc","offset":0,
            "instructionOffset":16,"instructionCount":16,"resolveSymbols":true})
        );
        let instructions = vec![
            json!({"address":"0x20","instruction":"nop","instructionBytes":"90","symbol":"main"});
            40
        ];
        s.reply(code, json!({"instructions":instructions}));
        let page = s.state.disassembly.as_ref().unwrap();
        assert_eq!(page.instructions.len(), INSTRUCTION_PAGE);
        assert_eq!(page.instructions[0].text, "nop");
        assert_eq!(page.instructions[0].symbol, "main");
        s.event("memory", &json!({"memoryReference":"variable:array"}));
        assert!(s.state.memory.is_none());
        s.control(read_code.clone());
        let old = s.take("disassemble");
        s.control(Control::ReadMemory { target, offset: 0 });
        let bytes = s.take("readMemory");
        s.control(Control::Frame(8));
        s.answer("scopes", json!({"scopes":[]}));
        s.reply(old, json!({"instructions":instructions}));
        s.reply(bytes, json!({"address":"0x100","data":"AQID"}));
        assert!(s.state.disassembly.is_none() && s.state.memory.is_none());
        s.control(Control::ReadMemory { target, offset: 0 });
        s.control(read_code);
        assert!(s.outbox.is_empty());
    }

    pub(super) fn inspect_fixture() -> (Session, u64) {
        let mut s = fixture();
        s.initialize();
        let init = s.take("initialize");
        assert_eq!(init["arguments"]["supportsMemoryReferences"], true);
        assert_eq!(init["arguments"]["supportsANSIStyling"], true);
        s.reply(init,json!({"supportsReadMemoryRequest":true,"supportsDisassembleRequest":true,"supportsDataBreakpoints":true}));
        s.answer("launch", json!({}));
        s.event("initialized", &json!({}));
        s.stopped(3);
        s.answer(
            "stackTrace",
            json!({"stackFrames":[{"id":7,"instructionPointerReference":"frame:pc"},{"id":8}]}),
        );
        s.answer(
            "scopes",
            json!({"scopes":[{"name":"Locals","variablesReference":9}]}),
        );
        s.answer(
            "variables",
            json!({"variables":[
                {"name":"array","memoryReference":"variable:array","variablesReference":55},
                {"name":"value","variablesReference":0}
            ]}),
        );
        let target = s.state.variables[1].target;
        assert_ne!(target, 0);
        (s, target)
    }

    #[test]
    fn data_points_use_parent_handles_and_only_advertised_access_types() {
        let (mut s, target) = inspect_fixture();
        s.control(Control::DataInfo(target));
        let info = s.take("dataBreakpointInfo");
        assert_eq!(
            info["arguments"],
            json!({"name":"array","variablesReference":9,"frameId":7})
        );
        s.reply(info,json!({"dataId":"opaque:7","description":"array","accessTypes":["read","unknown","readWrite","read"]}));
        let data = s.state.data_info.as_ref().unwrap();
        assert_eq!(data.target, target);
        assert_eq!(data.access_types, ["read", "readWrite"]);
        let token = data.token;
        s.control(Control::AddData {
            token,
            access_type: "write".into(),
        });
        assert!(s.outbox.is_empty());
        s.control(Control::AddData {
            token,
            access_type: "readWrite".into(),
        });
        let set = s.take("setDataBreakpoints");
        assert_eq!(
            set["arguments"],
            json!({"breakpoints":[{"dataId":"opaque:7","accessType":"readWrite"}]})
        );
        assert!(s.state.data_info.is_none());
        s.reply(
            set,
            json!({"breakpoints":[{"id":10,"verified":false,"message":"awaiting target"}]}),
        );
        assert_eq!(s.state.data_breakpoints[0].message, "awaiting target");
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":10,"verified":true}}),
        );
        assert!(s.state.data_breakpoints[0].verified);
        s.control(Control::AddData {
            token,
            access_type: "read".into(),
        });
        assert!(s.outbox.is_empty());
        s.event("continued", &json!({}));
        assert_eq!(s.state.data_breakpoints.len(), 1);
        s.event(
            "stopped",
            &json!({"reason":"data breakpoint","threadId":3,"hitBreakpointIds":[10]}),
        );
        assert_eq!(
            s.state.info,
            "Paused · Data breakpoint · array (read or write)"
        );
        let threads = s.take("threads");
        s.event("continued", &json!({}));
        s.reply(threads, json!({"threads":[{"id":3,"name":"main"}]}));
        assert_eq!(s.state.phase, Phase::Running);
        assert!(s.outbox.is_empty());
        s.control(Control::RemoveData(token));
        let remove = s.take("setDataBreakpoints");
        assert_eq!(remove["arguments"], json!({"breakpoints":[]}));
        s.receive(json!({"type":"response","command":"setDataBreakpoints","request_seq":remove["seq"],"success":false,"message":"busy"})).unwrap();
        assert!(s.state.data_breakpoints[0].verified);
        s.control(Control::ClearData);
        s.answer("setDataBreakpoints", json!({"breakpoints":[]}));
        assert!(s.state.data_breakpoints.is_empty());
    }

    #[test]
    fn disappearing_and_invalidated_variables_invalidate_pending_lookups() {
        let (mut s, target) = inspect_fixture();
        s.toggle_variable(1);
        s.answer(
            "variables",
            json!({"variables":[{"name":"[0]","memoryReference":"childref"}]}),
        );
        let child = s.state.variables[2].target;
        s.control(Control::DataInfo(child));
        let lookup = s.take("dataBreakpointInfo");
        assert_eq!(lookup["arguments"]["variablesReference"], 55);
        s.control(Control::ReadMemory {
            target: child,
            offset: 0,
        });
        let memory = s.take("readMemory");
        s.toggle_variable(1);
        s.reply(lookup, json!({"dataId":"old"}));
        s.reply(memory, json!({"address":"0x0","data":"AQID"}));
        assert!(s.state.data_info.is_none() && s.state.memory.is_none());
        s.control(Control::DataInfo(target));
        s.answer("dataBreakpointInfo", json!({"dataId":"current"}));
        let token = s.state.data_info.as_ref().unwrap().token;
        s.event("invalidated", &json!({"areas":["variables"]}));
        s.answer("scopes", json!({"scopes":[]}));
        s.control(Control::AddData {
            token,
            access_type: "write".into(),
        });
        assert!(s.outbox.is_empty() && s.state.data_info.is_none());
    }

    #[test]
    fn clearing_a_pending_data_breakpoint_does_not_restore_a_stale_row() {
        let (mut s, target) = inspect_fixture();
        s.control(Control::DataInfo(target));
        s.answer("dataBreakpointInfo", json!({"dataId":"abc"}));
        let token = s.state.data_info.as_ref().unwrap().token;
        s.control(Control::AddData {
            token,
            access_type: "write".into(),
        });
        let add = s.take("setDataBreakpoints");
        s.control(Control::ClearData);
        assert!(s.state.data_breakpoints.is_empty());
        s.reply(add, json!({"breakpoints":[{"verified":true}]}));
        assert!(s.state.data_breakpoints.is_empty());
        let clear = s.take("setDataBreakpoints");
        assert_eq!(clear["arguments"]["breakpoints"], json!([]));
        s.reply(clear, json!({"breakpoints":[]}));
        assert!(s.outbox.is_empty() && s.state.data_breakpoints.is_empty());
    }

    #[test]
    fn unsupported_or_malformed_inspection_requests_fail_closed() {
        let (mut s, target) = inspect_fixture();
        for offset in [1, MEMORY_PAGE * INSPECTION_PAGES, usize::MAX] {
            s.control(Control::ReadMemory { target, offset });
        }
        s.control(Control::Disassemble {
            frame: 7,
            stop_id: s.state.stop_id,
            offset: usize::MAX,
        });
        s.control(Control::ReadMemory {
            target: s.state.variables[2].target,
            offset: 0,
        });
        s.control(Control::DataInfo(0));
        assert!(s.outbox.is_empty());
        s.control(Control::DataInfo(target));
        s.answer(
            "dataBreakpointInfo",
            json!({"dataId":null,"description":"out of scope"}),
        );
        assert!(s.state.data_info.is_none());
        assert_eq!(s.state.info, "dataBreakpointInfo: out of scope");
        for body in [
            json!({"address":"0x0","data":"%%%"}),
            json!({"address":"0x0","data":"A".repeat(100)}),
            json!({"address":"0x0","unreadableBytes":-1}),
        ] {
            s.control(Control::ReadMemory { target, offset: 0 });
            s.answer("readMemory", body);
            assert!(s.state.memory.is_none() && s.state.info.starts_with("readMemory:"));
        }
        s.control(Control::ReadMemory { target, offset: 0 });
        s.answer("readMemory", json!({"address":"0x0","unreadableBytes":64}));
        let page = s.state.memory.as_ref().unwrap();
        assert!(page.bytes.is_empty() && page.unreadable == 64);
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsReadMemoryRequest":false,
            "supportsDisassembleRequest":false,"supportsDataBreakpoints":false}}),
        );
        s.control(Control::ReadMemory { target, offset: 0 });
        s.control(Control::Disassemble {
            frame: 7,
            stop_id: s.state.stop_id,
            offset: 0,
        });
        s.control(Control::DataInfo(target));
        assert!(s.outbox.is_empty() && s.state.memory.is_none());
    }

    #[test]
    fn configuration_unblocks_launch_and_records_original_breakpoint_lines() {
        let mut s = fixture();
        let file = s.launch.root.join("main.rs");
        s.launch.points.insert(file.clone(), vec![7, 4, 7]);
        s.initialize();
        s.answer(
            "initialize",
            json!({"supportsConfigurationDoneRequest":true}),
        );
        let launch = s.take("launch");
        assert_eq!(launch["arguments"]["console"], "internalConsole");
        s.event("initialized", &json!({}));
        let first = s.take("setBreakpoints");
        assert_eq!(first["arguments"]["lines"], json!([4, 7]));
        assert!(s.outbox.is_empty());
        s.reply(
            first,
            json!({"breakpoints":[{"id":40,"line":5,"verified":true},{"id":70,"verified":false}]}),
        );
        assert_eq!(s.state.verified[&file], vec![4]);
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":70,"line":8,"verified":true}}),
        );
        assert_eq!(s.state.verified[&file], vec![4, 7]);
        s.answer("configurationDone", json!({}));
        s.reply(launch, json!({}));
        assert_eq!(s.state.phase, Phase::Running);
        assert!(s.outbox.is_empty());
        s.control(Control::Points(Points::from([(file.clone(), vec![11])])));
        let stale = s.take("setBreakpoints");
        s.control(Control::Points(Points::new()));
        let clear = s.take("setBreakpoints");
        assert_eq!(clear["arguments"]["breakpoints"], json!([]));
        s.reply(clear, json!({"breakpoints":[]}));
        s.reply(stale, json!({"breakpoints":[{"verified":true}]}));
        assert!(s.state.verified.is_empty() && s.outbox.is_empty());
    }

    #[test]
    fn conditions_are_sent_before_configuration_and_can_change_without_moving() {
        let mut s = fixture();
        let file = s.launch.root.join("main.rs");
        let lines = Points::from([(file.clone(), vec![2, 4])]);
        let mut settings = PointSettings::new();
        settings.lines.entry(file.clone()).or_default().insert(
            4,
            PointOptions {
                condition: "i > 1".into(),
                hit_condition: "2".into(),
                log_message: "i = {i}".into(),
                ..Default::default()
            },
        );
        s.control(Control::ConfigurePoints(lines.clone(), settings.clone()));
        s.initialize();
        s.answer("initialize",json!({"supportsConfigurationDoneRequest":true, "supportsLogPoints":true,"supportsConditionalBreakpoints":true,"supportsHitConditionalBreakpoints":true}));
        s.take("launch");
        s.event("initialized", &json!({}));
        let first = s.take("setBreakpoints");
        assert_eq!(
            first["arguments"]["breakpoints"],
            json!([
                {"line":2},{"line":4,"condition":"i > 1","hitCondition":"2","logMessage":"i = {i}"}
            ])
        );
        s.control(Control::ConfigurePoints(lines.clone(), settings.clone()));
        assert!(s.outbox.is_empty());
        settings
            .lines
            .get_mut(&file)
            .unwrap()
            .get_mut(&4)
            .unwrap()
            .condition
            .clear();
        s.control(Control::ConfigurePoints(lines.clone(), settings));
        let second = s.take("setBreakpoints");
        assert_eq!(
            second["arguments"]["breakpoints"][1],
            json!({"line":4,"hitCondition":"2","logMessage":"i = {i}"})
        );
        s.reply(first, json!({"breakpoints":[{"verified":true}]}));
        assert!(s.state.verified.is_empty() && s.outbox.is_empty());
        s.reply(
            second,
            json!({"breakpoints":[{"verified":true},{"verified":true}]}),
        );
        s.answer("configurationDone", json!({}));
        s.control(Control::Points(lines));
        assert_eq!(
            s.take("setBreakpoints")["arguments"]["breakpoints"],
            json!([{"line":2},{"line":4}])
        );
    }

    #[test]
    fn unsupported_logpoints_do_not_stop_the_debuggee() {
        let mut s = fixture();
        let file = s.launch.root.join("demo.rs");
        s.launch.points.insert(file.clone(), vec![3, 4]);
        s.settings.lines.entry(file).or_default().insert(
            3,
            PointOptions {
                log_message: "trace".into(),
                ..Default::default()
            },
        );
        s.initialize();
        s.answer("initialize", json!({"supportsLogPoints":false}));
        s.take("launch");
        s.event("initialized", &json!({}));
        let req = s.take("setBreakpoints");
        assert_eq!(req["arguments"]["breakpoints"], json!([{"line":4}]));
        assert_eq!(req["arguments"]["lines"], json!([4]));
        assert!(s.state.output[0].contains("does not support logpoint"));
    }

    #[test]
    fn console_logs_results_and_errors_only_for_the_requested_stop_and_frame() {
        let mut s = fixture();
        s.stopped(3);
        s.answer("stackTrace", json!({"stackFrames":[{"id":4},{"id":8}]}));
        s.answer("scopes", json!({"scopes":[]}));
        let evaluate = Control::Console {
            stop_id: s.state.stop_id,
            frame: 4,
            expression: "x + 1".into(),
        };
        s.control(evaluate.clone());
        let req = s.take("evaluate");
        assert_eq!(
            req["arguments"],
            json!({"frameId":4,"expression":"x + 1","context":"repl"})
        );
        s.reply(req, json!({"result":"42\n"}));
        assert_eq!(s.state.output, ["> x + 1", "42"]);
        s.control(evaluate.clone());
        let error = s.take("evaluate");
        s.receive(json!({"type":"response","command":"evaluate","request_seq":error["seq"],"success":false,"message":"out of scope"})).unwrap();
        assert_eq!(s.state.output[3], "Error: out of scope");
        assert_eq!(s.state.console[0].kind, ConsoleKind::Input);
        assert_eq!(s.state.console[0].text, "x + 1");
        assert_eq!(s.state.console[1].kind, ConsoleKind::Result);
        assert_eq!(s.state.console[1].text, "42");
        assert_eq!(s.state.console[3].kind, ConsoleKind::Error);
        assert_eq!(s.state.console[3].text, "out of scope");
        assert_eq!(s.state.phase, Phase::Paused);
        s.control(evaluate.clone());
        let stale = s.take("evaluate");
        s.control(Control::Frame(8));
        s.answer("scopes", json!({"scopes":[]}));
        s.reply(stale, json!({"result":"stale"}));
        assert_eq!(s.state.output.len(), 4);
        s.control(evaluate);
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn early_initialized_event_and_late_config_reply_preserve_stopped_state() {
        let mut s = fixture();
        s.initialize();
        s.event("initialized", &json!({}));
        s.answer(
            "initialize",
            json!({"supportsConfigurationDoneRequest":true}),
        );
        let launch = s.take("launch");
        let done = s.take("configurationDone");
        s.stopped(3);
        s.reply(done, json!({}));
        s.reply(launch, json!({}));
        assert_eq!(s.state.phase, Phase::Paused);
        assert_eq!(s.state.stop_id, 1);
        assert_eq!(s.take("stackTrace")["arguments"]["threadId"], 3);
    }

    #[test]
    fn variables_follow_the_selected_frame_and_discard_collapsed_children() {
        let mut s = fixture();
        s.stopped(10);
        let stale = s.take("stackTrace");
        s.control(Control::Thread(3));
        s.reply(stale, json!({"stackFrames":[{"id":123}]}));
        assert!(s.state.frames.is_empty());
        s.answer(
            "stackTrace",
            json!({"stackFrames":[
            {"id":7,"name":"run","source":{"path":"test.rs"},"line":8},
            {"id":9,"name":"main"}]}),
        );
        assert_eq!(s.state.frames[0].path, Some(s.launch.root.join("test.rs")));
        assert_eq!(s.state.frame, Some(7));
        let old = s.take("scopes");
        s.control(Control::Frame(9));
        s.reply(
            old,
            json!({"scopes":[{"name":"Old","variablesReference":40}]}),
        );
        assert!(s.state.variables.is_empty());
        s.answer(
            "scopes",
            json!({"scopes":[
            {"name":"Globals","variablesReference":10},{"name":"Locals","variablesReference":20}]}),
        );
        let locals = s.take("variables");
        assert_eq!(locals["arguments"]["variablesReference"], 20);
        s.reply(locals,json!({"variables":[{"name":"point","value":"(2,3)","type":"Point","variablesReference":22}]}));
        assert_eq!(s.state.variables[2].depth, 1);
        assert_eq!(s.state.variables[2].kind, "Point");
        s.toggle_variable(2);
        let hidden = s.take("variables");
        s.toggle_variable(2);
        s.toggle_variable(2);
        s.reply(hidden, json!({"variables":[{"name":"stale"}]}));
        assert_eq!(s.state.variables.len(), 3);
        s.answer("variables", json!({"variables":[{"name":"x","value":"2"}]}));
        assert_eq!(s.state.variables[3].depth, 2);
        assert_eq!(s.state.variables[3].value, "2");
        s.toggle_variable(1);
        assert_eq!(s.state.variables.len(), 2);
    }

    #[test]
    fn pause_and_step_ignore_prior_stop_replies() {
        let mut s = fixture();
        s.running();
        s.event("thread", &json!({"reason":"started","threadId":3}));
        assert!(s.outbox.is_empty());
        s.control(Control::Pause);
        assert_eq!(s.take("pause")["arguments"]["threadId"], 3);
        s.stopped(3);
        for (c, name) in [
            (Control::Next, "next"),
            (Control::StepIn, "stepIn"),
            (Control::StepOut, "stepOut"),
            (Control::Continue, "continue"),
        ] {
            let stack = s.take("stackTrace");
            s.control(c);
            let motion = s.take(name);
            s.stopped(10);
            s.reply(stack, json!({"stackFrames":[{"id":1}]}));
            s.reply(motion, json!({}));
            assert!(s.state.frames.is_empty());
            assert_eq!(s.state.phase, Phase::Paused);
            assert_eq!(s.state.thread, Some(10));
        }
        assert_eq!(s.state.stop_id, 5);
    }

    #[test]
    fn pause_without_thread_events_does_not_enumerate_running_threads() {
        let mut s = fixture();
        s.running();
        s.control(Control::Pause);
        assert_eq!(s.take("pause")["arguments"]["threadId"], 0);
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn watch_replies_are_scoped_to_the_selected_frame_and_stop() {
        let mut s = fixture();
        s.control(Control::Watches {
            version: 1,
            expressions: vec!["subtotal".into()],
        });
        s.running();
        assert!(s.outbox.is_empty());
        s.stopped(3);
        s.answer(
            "stackTrace",
            json!({"stackFrames":[{"id":7,"name":"run"},{"id":9,"name":"main"}]}),
        );
        s.answer("scopes", json!({"scopes":[]}));
        let old = s.take("evaluate");
        assert_eq!(
            old["arguments"],
            json!({"expression":"subtotal","context":"watch","frameId":7})
        );
        s.control(Control::Frame(9));
        s.answer("scopes", json!({"scopes":[]}));
        let caller = s.take("evaluate");
        assert_eq!(caller["arguments"]["frameId"], 9);
        s.reply(old, json!({"result":"stale"}));
        assert!(s.state.watches[0].value.is_none());
        let prior = s.state.info.clone();
        s.receive(json!({"type":"response","request_seq":caller["seq"],"command":"evaluate","success":false,"message":"out of scope"})).unwrap();
        assert!(s.state.watches[0].error);
        assert_eq!(s.state.watches[0].value.as_deref(), Some("out of scope"));
        assert_eq!(s.state.info, prior);
        s.control(Control::Frame(7));
        s.answer("scopes", json!({"scopes":[]}));
        assert!(!s.state.watches[0].error);
        s.answer("evaluate", json!({"result":"21","type":"i32"}));
        assert_eq!(s.state.watches[0].value.as_deref(), Some("21"));
        assert_eq!(s.state.watches[0].kind, "i32");

        s.control(Control::Watches {
            version: 2,
            expressions: vec!["subtotal".into(), "input + 1".into()],
        });
        let late = s.take("evaluate");
        assert_eq!(late["arguments"]["expression"], "input + 1");
        assert!(s.outbox.is_empty());
        s.event("continued", &json!({}));
        s.reply(late, json!({"result":"18"}));
        assert!(s.state.watches.iter().all(|w| w.value.is_none()));
        assert!(s.outbox.is_empty());
        s.stopped(3);
        s.answer("stackTrace", json!({"stackFrames":[{"id":7}]}));
        s.answer("scopes", json!({"scopes":[]}));
        s.answer("evaluate", json!({"result":"44"}));
        let removed = s.take("evaluate");
        s.control(Control::RemoveWatch("input + 1".into()));
        s.reply(removed, json!({"result":"invalid"}));
        assert_eq!(s.state.watches.len(), 1);
        assert_eq!(s.state.watches[0].value.as_deref(), Some("44"));
    }

    #[test]
    fn output_is_bounded_and_unsolicited_terminal_launch_is_denied() {
        let mut s = fixture();
        s.receive(json!({"type":"request","seq":4,"command":"runInTerminal"}))
            .unwrap();
        let reply = s.take("runInTerminal");
        assert_eq!(reply["request_seq"], 4);
        assert_eq!(reply["success"], false);
        s.output(&"hello\r\n".repeat(120));
        s.event("output", &json!({"output":"done\n","category":"stdout"}));
        s.event("exited", &json!({"exitCode":42}));
        s.finish(Ok(()));
        assert_eq!(s.state.phase, Phase::Ended);
        assert!(s.state.info.contains("42"));
        assert_eq!(s.state.output.len(), 100);
        assert_eq!(s.state.output[99], "done");
    }
}
