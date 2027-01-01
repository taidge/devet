use super::*;
use crate::dap;
use dap::{Control, Phase, PointOptions, Watch};
use devet_storage::FunctionBreakpoint;
use serde_json::{Value, json};
use std::env;
#[path = "debug_assignment.rs"]
mod assignment;
#[path = "debug_console.rs"]
mod debug_console;
#[path = "debug_functions.rs"]
mod functions;
#[path = "debug_gutter.rs"]
mod gutter;
#[path = "debug_scripts.rs"]
mod scripts;
#[path = "debug_stack.rs"]
mod stack;
#[path = "debug_watch_input.rs"]
mod watch_input;
#[path = "debug_watch_nav.rs"]
mod watch_nav;
#[path = "debug_watches.rs"]
mod watches;
pub(super) use gutter::Gutter;
pub use gutter::{GutterAction, GutterMenu};
#[path = "breakpoint_policy.rs"]
mod breakpoint_policy;
#[cfg(test)]
#[path = "breakpoint_policy_tests.rs"]
mod breakpoint_policy_tests;
#[cfg(test)]
#[path = "debug_gutter_tests.rs"]
mod gutter_tests;
#[path = "breakpoint_inline.rs"]
mod inline;
#[path = "breakpoint_trigger.rs"]
mod triggers;
pub(super) use debug_console::ConsolePanel;
#[path = "processes.rs"]
mod processes;
pub(super) use processes::Explorer;

struct Attachment {
    pid: u32,
    expected: Option<devet_processes::Identity>,
}
#[path = "debug_inspect.rs"]
mod inspect;
#[path = "launch.rs"]
mod launch;
#[path = "debug_lazy.rs"]
mod lazy;
#[path = "debug_motion.rs"]
mod motion;
#[cfg(windows)]
#[path = "debug_probe.rs"]
mod probe;
#[path = "debug_runtime.rs"]
mod runtime;
#[path = "debug_step_targets.rs"]
mod step_targets;
#[path = "debug_values.rs"]
mod values;
#[path = "debug_variables.rs"]
mod variables;
pub(super) use launch::{LaunchPlan, Profiles, RestartPlan};
#[cfg(test)]
#[path = "debug_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Debugger {
    watch_scroll: Option<mpsc::Sender<()>>,
    lazy: lazy::Preferences,
    lazy_ticket: u64,
    pub(super) muted: bool,
    inline: Option<values::Cache>,
    serial: u64,
    client: Option<dap::Client>,
    launched: Option<dap::Launch>,
    stopping: bool,
    state: dap::Snapshot,
    inspection: Option<Control>,
    points: dap::Points,
    pub(super) hide_inline_candidates: bool,
    locations: Option<inline::Request>,
    point_epoch: u64,
    last_point_id: u64,
    settings: dap::PointSettings,
    pub(super) functions: Vec<FunctionBreakpoint>,
    attached_pid: Option<u32>,
    prompt: Option<Prompt>,
    step_token: u64,
    value_token: u64,
    advance_stack: Option<stack::Advance>,
    scripts: scripts::Requests,
    variable_copy: Option<variables::CopyRequest>,
    history: Vec<String>,
    program: Option<PathBuf>,
}

enum Prompt {
    Variables(variables::Dialog),
    Scripts(u64, u64),
    Stack(u64, dap::StackKey),
    Watches(watches::Dialog),
    ValueTargets(assignment::Picker),
    Assign(assignment::Draft),
    Trigger(triggers::Picker),
    StepTargets(u64, dap::PausedAt, u64),
    Attach,
    Inspect(u64),
    InspectTargets(inspect::Picker),
    Runtime {
        serial: u64,
        dialog: runtime::Dialog,
    },
    Functions,
    FunctionActions(String),
    Function {
        original: Option<FunctionBreakpoint>,
        field: FunctionField,
    },
    Point {
        path: PathBuf,
        line: usize,
        id: u64,
        revision: u64,
        column: Option<usize>,
        original: Option<PointOptions>,
        field: PointField,
    },
    Console {
        serial: u64,
        stop_id: u64,
        frame: i64,
    },
}

#[derive(Clone, Copy)]
enum FunctionField {
    Name,
    Condition,
    Hits,
}

#[derive(Clone, Copy)]
enum PointField {
    Condition,
    Hits,
    Log,
}

impl PointField {
    fn value(self, options: &mut PointOptions) -> &mut String {
        match self {
            Self::Condition => &mut options.condition,
            Self::Hits => &mut options.hit_condition,
            Self::Log => &mut options.log_message,
        }
    }
}

impl Debugger {
    fn options(&self, path: &Path, line: usize) -> PointOptions {
        self.settings
            .lines
            .get(path)
            .and_then(|rows| rows.get(&line))
            .cloned()
            .unwrap_or_default()
    }
    fn set_options(&mut self, path: &Path, line: usize, options: PointOptions) {
        store_options(&mut self.settings, path, line, options);
    }
}

fn store_options(
    settings: &mut dap::PointSettings,
    path: &Path,
    line: usize,
    options: PointOptions,
) {
    if options != PointOptions::default() {
        settings
            .lines
            .entry(path.to_owned())
            .or_default()
            .insert(line, options);
    } else if let Some(rows) = settings.lines.get_mut(path) {
        rows.remove(&line);
        if rows.is_empty() {
            settings.lines.remove(path);
        }
    }
}

pub(super) fn adapter() -> Result<(PathBuf, Vec<String>), String> {
    if let Ok(setting) = env::var("DEVET_DAP_ADAPTER") {
        let mut parts = if setting.trim_start().starts_with('[') {
            serde_json::from_str::<Vec<String>>(&setting)
                .map_err(|e| format!("DEVET_DAP_ADAPTER: {e}"))?
        } else {
            vec![setting]
        }
        .into_iter();
        let file = PathBuf::from(parts.next().ok_or("Empty DEVET_DAP_ADAPTER")?);
        if !file.is_absolute() || !file.is_file() {
            return Err("DEVET_DAP_ADAPTER needs an absolute executable path".into());
        }
        return Ok((file, parts.collect()));
    }
    let exe = format!("lldb-dap{}", env::consts::EXE_SUFFIX);
    let path = env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .collect();
    if cfg!(windows) {
        dirs.push(PathBuf::from(r"C:\Program Files\LLVM\bin"));
    }
    dirs.into_iter()
        .map(|d| d.join(&exe))
        .find(|p| p.is_file())
        .map(|p| (p, vec![]))
        .ok_or("Install lldb-dap or set DEVET_DAP_ADAPTER to the adapter executable".into())
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || cfg!(windows) && a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn locate(points: &dap::Points, path: &Path) -> Vec<usize> {
    points
        .iter()
        .find(|(p, _)| same_path(p, path))
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

fn selected(state: &dap::Snapshot) -> Option<&dap::Frame> {
    if state.phase != Phase::Paused {
        return None;
    }
    state.frames.iter().find(|f| Some(f.id) == state.frame)
}

fn watch_expression<'a>(doc: &'a Document, ed: &Editor) -> Result<&'a str, String> {
    let expression = if ed.anchor != ed.head {
        ed.selected(doc).trim()
    } else {
        let word = |ch: char| ch.is_alphanumeric() || ch == '_';
        let start = doc.text[..ed.head].trim_end_matches(word).len();
        let end = doc.text.len() - doc.text[ed.head..].trim_start_matches(word).len();
        &doc.text[start..end]
    };
    if expression.is_empty() || expression.contains('\0') {
        return Err("Select an expression or place the cursor on a variable".into());
    }
    Ok(expression)
}

fn watch_list(version: u64, watches: &[Watch]) -> Control {
    Control::WatchEntries {
        version,
        entries: watches.iter().map(Watch::entry).collect(),
    }
}

impl App {
    pub(super) fn saved_points(&self) -> dap::Points {
        self.debug
            .points
            .iter()
            .filter_map(|(p, lines)| {
                Some((p.strip_prefix(&self.root).ok()?.to_owned(), lines.clone()))
            })
            .collect()
    }
    pub(super) fn saved_point_settings(&self) -> Vec<devet_storage::Breakpoint> {
        self.debug
            .settings
            .positions(&self.debug.points)
            .filter_map(|(path, line, column, point)| {
                let options = point?;
                Some(devet_storage::Breakpoint {
                    column,
                    point_id: options.point_id,
                    triggered_by: options.triggered_by,
                    path: path.strip_prefix(&self.root).ok()?.to_owned(),
                    line,
                    disabled: options.disabled,
                    condition: options.condition.clone(),
                    hit_condition: options.hit_condition.clone(),
                    log_message: options.log_message.clone(),
                })
            })
            .collect()
    }
    pub(super) fn restore_points(
        &mut self,
        points: dap::Points,
        settings: Vec<devet_storage::Breakpoint>,
        muted: bool,
    ) {
        self.debug.muted = muted;
        self.debug.state.breakpoints_muted = muted;
        self.debug.points = points
            .into_iter()
            .filter_map(|(p, lines)| {
                let path = self.root.join(p);
                (path.starts_with(&self.root)
                    && path.is_file()
                    && dunce::canonicalize(&path).ok()? == path)
                    .then_some((path, lines))
            })
            .collect();
        self.debug.settings = dap::PointSettings::new();
        for b in settings {
            let path = self.root.join(b.path);
            let options = PointOptions {
                point_id: b.point_id,
                triggered_by: b.triggered_by,
                disabled: b.disabled,
                condition: b.condition,
                hit_condition: b.hit_condition,
                log_message: b.log_message,
            };
            if let Some(column) = b.column {
                if b.line > 0
                    && column > 0
                    && path.starts_with(&self.root)
                    && path.is_file()
                    && dunce::canonicalize(&path).ok().as_ref() == Some(&path)
                {
                    self.debug
                        .settings
                        .inline
                        .entry(path)
                        .or_default()
                        .insert((b.line, column), options);
                }
            } else if self
                .debug
                .points
                .get(&path)
                .is_some_and(|lines| lines.contains(&b.line))
            {
                self.debug.set_options(&path, b.line, options);
            }
        }
        self.debug.restore_triggers();
        self.debug_sidebar();
    }
    pub(super) fn shutdown_debugger(&mut self) {
        self.cancel_launch_flow();
        self.close_processes();
        if let Some(client) = self.debug.client.take() {
            client.shutdown();
        }
    }
    pub(super) fn reset_debugger(&mut self) {
        self.ui.debug.cancel_watch_drag();
        self.dismiss_lazy_picker();
        self.close_step_picker();
        self.dismiss_stack_picker();
        self.dismiss_script_picker();
        self.dismiss_variable_picker();
        if self.script_snapshot_open() {
            self.close_standalone_snapshot();
        }
        self.dismiss_assignment();
        self.dismiss_watch_prompt();
        self.cancel_launch_flow();
        self.reset_console(true);
        self.close_processes();
        let serial = self.debug.serial + 1;
        if let Some(client) = self.debug.client.take() {
            let _ = client.send(Control::Stop);
        }
        self.debug = Debugger {
            lazy_ticket: self.debug.lazy_ticket,
            value_token: self.debug.value_token,
            serial,
            state: dap::Snapshot {
                session_id: serial,
                ..Default::default()
            },
            program: env::var_os("DEVET_DAP_PROGRAM")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file()),
            ..Default::default()
        };
        self.debug_sidebar();
    }

    fn debug_sidebar(&self) {
        self.show_lazy_mode();
        let debug = &self.debug;
        set(self.ui.activity.debugging, debug.client.is_some());
        let title = match debug.attached_pid {
            Some(pid) if debug.state.phase == Phase::Starting => format!("Checking · PID {pid}"),
            Some(pid) => format!("Attached · PID {pid}"),
            None => debug.program.as_deref().map(name).unwrap_or_default(),
        };
        let hook;
        let visible = if let Some(info) = self.launch_progress() {
            hook = dap::Snapshot {
                phase: Phase::Starting,
                breakpoints_muted: debug.muted,
                info,
                session_id: debug.serial,
                output: debug.state.output.clone(),
                watch_version: debug.state.watch_version,
                watches: debug.state.watches.clone(),
                ..Default::default()
            };
            &hook
        } else {
            &debug.state
        };
        self.ui.debug.update(
            visible,
            &debug.points,
            &debug.settings,
            &debug.functions,
            &self.root,
            &title,
        );
        set(
            self.ui.tools.can_inspect,
            debug.state.phase == Phase::Paused,
        );
        self.ui
            .debug
            .update_inspector(&debug.state, debug.inspection.as_ref(), debug.serial);
    }

    fn set_watches(&mut self, mut watches: Vec<Watch>) -> Result<(), String> {
        if self.debug.state.value_pending() {
            return Err("Wait for the value update before editing Watch".into());
        }
        watches::validate(&watches)?;
        let version = self.debug.state.watch_version + 1;
        if let Some(client) = &self.debug.client {
            client.send(watch_list(version, &watches))?;
        }
        // Keep existing values visible while waiting for the session to
        // issue new inspection keys. No callback may reuse a previous key.
        for w in &mut watches {
            for n in std::iter::once(&mut w.node).chain(w.children.iter_mut().map(|c| &mut c.node))
            {
                n.has_memory = false;
                n.has_data = false;
            }
        }
        inspect::keep_variable_inspections(&mut self.debug.state);
        self.debug.state.watch_version = version;
        self.debug.state.watches = watches;
        self.inspection_choices();
        self.assignment_choices();
        self.watch_choices();
        self.debug_sidebar();
        self.remember();
        Ok(())
    }

    fn toggle_watch(&mut self) -> Result<(), String> {
        if self.diff_open() {
            return Err("Open a source file to watch an expression".into());
        }
        let (doc, ed) = self.active().ok_or("Open a source file first")?;
        let expression = watch_expression(doc, ed)?.to_owned();
        let mut watches = self.debug.state.watches.clone();
        let message = if let Some(i) = watches.iter().position(|w| w.expression == expression) {
            watches.remove(i);
            "Watch removed"
        } else {
            watches.push(Watch::new(expression));
            "Watch added"
        };
        self.set_watches(watches)?;
        self.ui.debug.show_watches();
        self.panel = "debugging";
        self.layout();
        self.focus(Focus::Code);
        self.status(message);
        Ok(())
    }

    pub(super) fn debug_marks(&self) {
        for (vp, id) in [
            (self.ui.viewport, self.tabs.active),
            (self.ui.peer, self.panes.other),
        ] {
            let Some(id) = id else { continue };
            let Some(path) = self
                .tabs
                .docs
                .iter()
                .find(|d| d.id == id)
                .and_then(|d| d.path.as_deref())
            else {
                vp.set_inline_points(Vec::new());
                vp.debug_marks(&[], &[], &[], &[], None, None, false);
                continue;
            };
            let line = selected(&self.debug.state)
                .filter(|f| f.source_reference == 0)
                .filter(|f| f.path.as_ref().is_some_and(|p| same_path(p, path)))
                .map(|f| f.line);
            vp.set_inline_points(self.inline_marks(path, id));
            let points = locate(&self.debug.points, path);
            let mut disabled = Vec::new();
            let mut waiting = Vec::new();
            if self.debug.muted {
                disabled.clone_from(&points);
            } else {
                for (&line, options) in self
                    .debug
                    .settings
                    .lines
                    .iter()
                    .find(|(p, _)| same_path(p, path))
                    .into_iter()
                    .flat_map(|(_, rows)| rows.iter())
                {
                    if options.disabled {
                        disabled.push(line);
                    } else if let Some(parent) = options.triggered_by
                        && (self.debug.client.is_none()
                            || self.debug.state.triggered.get(&options.point_id) != Some(&parent))
                    {
                        waiting.push(line);
                    }
                }
            }
            vp.debug_marks(
                &points,
                &locate(&self.debug.state.verified, path),
                &disabled,
                &waiting,
                line,
                self.debug
                    .state
                    .run_target
                    .as_ref()
                    .filter(|t| same_path(path, &t.path))
                    .map(|t| t.line),
                self.debug.client.is_some(),
            );
        }
    }

    fn sync_points(&mut self) {
        self.debug.point_epoch += 1;
        triggers::reconcile(&mut self.debug.settings);
        if let Some(client) = &self.debug.client {
            let _ = client.send(Control::ConfigurePoints(
                self.debug.points.clone(),
                self.debug.settings.clone(),
            ));
        }
        self.debug_sidebar();
    }

    pub(super) fn move_points(&mut self, from: &Path, to: &Path) {
        self.relocate_points(from, Some(to));
    }

    pub(super) fn relocate_points(&mut self, from: &Path, to: Option<&Path>) {
        if to != Some(from)
            && self
                .debug
                .state
                .run_target
                .as_ref()
                .is_some_and(|t| t.path.starts_with(from))
            && let Some(client) = &self.debug.client
        {
            let _ = client.send(Control::CancelRunTo);
        }
        let paths: std::collections::BTreeSet<_> = self
            .debug
            .points
            .keys()
            .chain(self.debug.settings.inline.keys())
            .filter(|p| p.starts_with(from))
            .cloned()
            .collect();
        if paths.is_empty() || to == Some(from) {
            return;
        }
        for path in paths {
            let lines = self.debug.points.remove(&path);
            let inline = self.debug.settings.inline.remove(&path);
            self.debug.state.verified_inline.remove(&path);
            let settings = self.debug.settings.lines.remove(&path);
            self.debug.state.verified.remove(&path);
            if let Some(to) = to {
                let suffix = path.strip_prefix(from).unwrap();
                let target = if suffix.as_os_str().is_empty() {
                    to.to_owned()
                } else {
                    to.join(suffix)
                };
                self.debug.points.remove(&target);
                self.debug.settings.inline.remove(&target);
                if let Some(rows) = inline {
                    self.debug.settings.inline.insert(target.clone(), rows);
                }
                if let Some(lines) = lines {
                    self.debug.points.insert(target.clone(), lines);
                }
                self.debug.settings.lines.remove(&target);
                if let Some(rows) = settings {
                    self.debug.settings.lines.insert(target, rows);
                }
            }
        }
        self.sync_points();
        self.debug_marks();
    }

    pub(super) fn track_points(&mut self) {
        let mut changed = false;
        for d in &mut self.tabs.docs {
            let edits = d.take_line_edits();
            let anchors = d.take_anchor_edits();
            if !anchors.is_empty()
                && let Some(path) = d.path.as_ref()
            {
                changed |= self.debug.reanchor(path, d, &anchors);
                if let Some(t) = &self.debug.state.run_target
                    && same_path(&t.path, path)
                    && let Some(c) = t.column
                    && anchors.iter().any(|a| a.map((t.line, c)) != (t.line, c))
                    && let Some(client) = &self.debug.client
                {
                    let _ = client.send(Control::CancelRunTo);
                }
            }
            if edits.is_empty() {
                continue;
            }
            let Some(path) = d.path.as_ref() else {
                continue;
            };
            if let Some(t) = &self.debug.state.run_target
                && same_path(&t.path, path)
                && edits
                    .iter()
                    .any(|&(line, removed, added)| line <= t.line && removed != added)
                && let Some(client) = &self.debug.client
            {
                let _ = client.send(Control::CancelRunTo);
            }
            let Some(lines) = self.debug.points.get_mut(path) else {
                continue;
            };
            let before = lines.clone();
            for (start, removed, added) in edits {
                for line in lines.iter_mut().filter(|l| **l >= start) {
                    *line = if *line >= start + removed {
                        *line - removed + added
                    } else {
                        start
                    };
                }
            }
            let n = d.line_count();
            for line in lines.iter_mut() {
                *line = (*line).min(n);
            }
            if let Some(rows) = self.debug.settings.lines.get_mut(path) {
                let mut old = std::mem::take(rows);
                // Resolve collisions in document order. When deletion merges
                // anchors, prefer the options of the surviving following line.
                for (prev, &next) in before.into_iter().zip(lines.iter()) {
                    if let Some(o) = old.remove(&prev) {
                        rows.insert(next, o);
                    } else {
                        // A surviving ordinary breakpoint also supersedes a
                        // disabled or conditional anchor on a deleted line.
                        rows.remove(&next);
                    }
                }
            }
            lines.sort_unstable();
            lines.dedup();
            changed = true;
        }
        if changed {
            self.sync_points();
        }
    }

    fn choose_program(&mut self) -> bool {
        let Some(program) = FileDialog::new()
            .set_title("Choose an executable with debug symbols")
            .set_directory(&self.root)
            .pick_file()
        else {
            return false;
        };
        self.profiles.clear_selection();
        self.debug.program = Some(dunce::canonicalize(&program).unwrap_or(program));
        self.debug_sidebar();
        true
    }

    #[cfg(test)]
    fn launch_debugger(&mut self, launch: dap::Launch) -> Result<(), String> {
        self.start_debug_session(launch, None, None)
    }

    fn start_debug_session(
        &mut self,
        launch: dap::Launch,
        attachment: Option<Attachment>,
        target: Option<dap::RunTarget>,
    ) -> Result<(), String> {
        self.open_debug_session(launch, attachment, target, None, false)
    }

    #[cfg(test)]
    pub(super) fn test_debug_paused(&self, line: usize) -> bool {
        self.debug.state.phase == Phase::Paused
            && self.debug.state.frames.iter().any(|f| f.line == line)
    }
    pub(super) fn debugger_busy(&self) -> bool {
        self.debug.client.is_some() || self.launch_waiting()
    }

    pub(super) fn launch_test_binary(
        &mut self,
        program: &devet_testing::debug::Program,
        adapter: PathBuf,
        args: Vec<String>,
        adapter_id: String,
    ) -> Result<u64, String> {
        if self.debugger_busy() || self.git_writing() || self.files.busy {
            return Err("Workspace or debugger is busy".into());
        }
        program.validate()?;
        let launch = dap::Launch {
            adapter,
            args,
            adapter_id,
            root: self.root.clone(),
            points: self.debug.points.clone(),
            arguments: json!({"program":program.executable,"args":program.target.args,"cwd":program.target.cwd,"stopOnEntry":false,"console":"internalConsole"}),
        };
        self.open_debug_session(launch, None, None, None, true)?;
        self.panel = "debugging";
        self.layout();
        self.debug_sidebar();
        self.focus(Focus::Code);
        Ok(self.debug.serial)
    }

    fn open_debug_session(
        &mut self,
        launch: dap::Launch,
        attachment: Option<Attachment>,
        target: Option<dap::RunTarget>,
        restart_preferences: Option<lazy::Preferences>,
        test: bool,
    ) -> Result<(), String> {
        if self.debug.client.is_some() || (!test && self.debugging_tests()) {
            return Err("End the current debug session first".into());
        }
        let id = self.debug.serial + 1;
        let bus = self.bus.clone();
        let pid = attachment.as_ref().map(|a| a.pid);
        let expected = attachment.and_then(|a| a.expected);
        let launched = (pid.is_none() && !test).then(|| launch.clone());
        let restarting = restart_preferences.is_some();
        let lazy = restart_preferences.unwrap_or_else(|| self.refreshed_lazy());
        let client = dap::Client::start_with_preferences(
            launch,
            self.debug.settings.clone(),
            pid.is_some(),
            functions::enabled(&self.debug.functions),
            target.clone(),
            restarting.then(|| self.debug.state.console.clone()),
            dap::SessionPreferences {
                breakpoints_muted: self.debug.muted,
                auto_expand_lazy: lazy.enabled(),
                capture_output: test,
            },
            move |state| bus.post(Message::Debug(id, Box::new(state))),
            #[cfg(windows)]
            probe::check,
            #[cfg(not(windows))]
            |_, _| Ok(()),
            move || {
                if let Some(id) = expected {
                    devet_processes::verify(id).map_err(|e| format!("Attach blocked · {e}"))?;
                }
                Ok(())
            },
        )?;
        let watch_version = self.debug.state.watch_version;
        let watches: Vec<_> = self
            .debug
            .state
            .watches
            .iter()
            .map(Watch::cleared)
            .collect();
        if !watches.is_empty() {
            client.send(watch_list(watch_version, &watches))?;
        }
        self.debug.serial = id;
        self.debug.watch_scroll = None;
        self.debug.lazy = lazy;
        self.debug.scripts = scripts::Requests::default();
        self.debug.variable_copy = None;
        self.debug.launched = launched;
        self.debug.stopping = false;
        self.reset_console(false);
        self.debug.client = Some(client);
        self.debug.attached_pid = pid;
        self.debug.inspection = None;
        self.debug.state = dap::Snapshot {
            session_id: id,
            auto_expand_lazy: self.debug.lazy.enabled(),
            breakpoints_muted: self.debug.muted,
            run_target: target,
            phase: Phase::Starting,
            attached: pid.is_some(),
            info: pid.map_or_else(
                || "Starting adapter…".into(),
                |pid| format!("Attaching to PID {pid}…"),
            ),
            watch_version,
            watches,
            ..Default::default()
        };
        self.debug_sidebar();
        self.console_snapshot(true);
        self.status(self.debug.state.info.clone());
        self.render(false);
        Ok(())
    }

    fn start_debugger(&mut self, target: Option<dap::RunTarget>) -> Result<(), String> {
        if self.launch_waiting() {
            return Err("Wait for the debug task or press Shift+F5 to cancel".into());
        }
        if self.git_writing() {
            return Err("Wait for Git to finish before launching".into());
        }
        if self.profiles.selected() {
            return self.relaunch_selected(target);
        }
        let (adapter, args) = adapter()?;
        if self.debug.program.is_none() && !self.choose_program() {
            return Ok(());
        }
        let program = self.debug.program.as_ref().unwrap();
        if !program.is_file() {
            return Err("Executable not found · choose another program".into());
        }
        let mut arguments: Value =
            serde_json::from_str(&env::var("DEVET_DAP_LAUNCH").unwrap_or_else(|_| "{}".into()))
                .map_err(|e| format!("DEVET_DAP_LAUNCH: {e}"))?;
        let options = arguments
            .as_object_mut()
            .ok_or("DEVET_DAP_LAUNCH must be a JSON object")?;
        options.insert("program".into(), json!(program));
        options.entry("cwd").or_insert(json!(self.root));
        options.entry("args").or_insert(json!([]));
        options.entry("stopOnEntry").or_insert(json!(false));
        options.entry("console").or_insert(json!("internalConsole"));
        self.start_debug_session(
            dap::Launch {
                adapter,
                args,
                root: self.root.clone(),
                adapter_id: env::var("DEVET_DAP_ID").unwrap_or_else(|_| "lldb".into()),
                arguments,
                points: self.debug.points.clone(),
            },
            None,
            target,
        )
    }

    fn point_location(&mut self) -> Result<(PathBuf, usize, u64, u64), String> {
        if self.diff_open() {
            return Err("Open a source file to set a breakpoint".into());
        }
        let (doc, ed) = self.active().ok_or("Open a source file first")?;
        let path = doc
            .path
            .clone()
            .ok_or("Save this file before setting a breakpoint")?;
        Ok((path, ed.cursor(doc).0, doc.id, doc.revision))
    }

    fn debug_prompt(&mut self, mode: &str, initial: String, prompt: Prompt) {
        self.debug.prompt = Some(prompt);
        set(self.ui.palette, mode.to_owned());
        set(self.ui.filter, initial);
        self.choice = 0;
        self.debug_choices();
        self.focus(Focus::Palette);
    }

    fn open_console(&mut self, initial: String) -> Result<(), String> {
        let state = &self.debug.state;
        let frame = selected(state)
            .ok_or("Pause the program and select a stack frame first")?
            .id;
        let prompt = Prompt::Console {
            serial: self.debug.serial,
            stop_id: state.stop_id,
            frame,
        };
        self.debug_prompt("debugConsole", initial, prompt);
        Ok(())
    }

    pub(super) fn debug_choices(&mut self) -> bool {
        if self.lazy_choices() {
            return true;
        }
        if self.inspection_choices() {
            return true;
        }
        if self.variable_choices() {
            return true;
        }
        if self.script_choices() {
            return true;
        }
        if self.stack_choices() {
            return true;
        }
        if self.watch_choices() {
            return true;
        }
        if self.assignment_choices() {
            return true;
        }
        let mode = self.ui.palette.get_untracked();
        if mode == "debugStepIntoTarget" {
            self.step_target_choices();
            return true;
        }
        let hint = match mode.as_str() {
            "debugTrigger" => "Wait for Breakpoint",
            "debugInstructions" | "debugInstructionActions" => "Instruction breakpoints",
            "debugExceptions" | "debugExceptionActions" => "Exception filters",
            "debugAttach" => "Enter a process ID",
            "debugAddFunction" | "debugFunctionName" => "Enter a function name",
            "debugFunctions" | "debugFunctionActions" => "Function breakpoints",
            "debugCondition" => "Condition · e.g. i > 5",
            "debugHitCount" => "Hit count · positive integer",
            "debugLogPoint" => "Log message · e.g. i = {i}",
            "debugConsole" => "Evaluate in the selected frame",
            _ => return false,
        };
        let input = self.ui.filter.get_untracked();
        let value = input.trim();
        let mut rows = vec![];
        let mut row = |label: String, detail: String, action: String| {
            rows.push(Item {
                label,
                detail,
                icon: "command".into(),
                action: Action::Cmd(action),
                depth: 0,
                active: false,
            })
        };
        match &self.debug.prompt {
            Some(Prompt::Trigger(picker)) => rows = picker.rows(value, &self.root),
            Some(Prompt::Runtime { serial, dialog }) => {
                runtime::choices(&self.debug, *serial, dialog, value, &mut row)
            }
            Some(Prompt::Attach) => {
                row(
                    if value.is_empty() {
                        hint.into()
                    } else {
                        format!("Review attachment to PID {value}")
                    },
                    "Confirm before attaching".into(),
                    "debugApply".into(),
                );
            }
            Some(Prompt::Functions) => {
                let query = value.to_lowercase();
                for p in &self.debug.functions {
                    if p.name.to_lowercase().contains(&query) {
                        row(
                            p.name.clone(),
                            if p.enabled { "Enabled" } else { "Disabled" }.into(),
                            format!("debugFunctionActions:{}", p.name),
                        );
                    }
                }
                row(
                    "Add function breakpoint…".into(),
                    String::new(),
                    "debugAddFunction".into(),
                );
            }
            Some(Prompt::FunctionActions(name)) => {
                if let Some(p) = self.debug.functions.iter().find(|p| &p.name == name) {
                    let query = value.to_lowercase();
                    for (label, detail, action) in [
                        ("Rename…", name, "debugFunctionName"),
                        ("Edit condition…", &p.condition, "debugFunctionCondition"),
                        ("Edit hit count…", &p.hit_condition, "debugFunctionHit"),
                        (
                            if p.enabled { "Disable" } else { "Enable" },
                            name,
                            "debugFunctionToggle",
                        ),
                        ("Remove", name, "debugFunctionRemove"),
                    ] {
                        if label.to_lowercase().contains(&query) {
                            row(label.into(), detail.clone(), format!("{action}:{name}"));
                        }
                    }
                }
            }
            Some(Prompt::Function { original, field }) => {
                let clear = value.is_empty() && !matches!(field, FunctionField::Name);
                row(
                    if clear { "Clear this setting" } else { hint }.into(),
                    original
                        .as_ref()
                        .map_or_else(|| "e.g. main".into(), |p| p.name.clone()),
                    "debugApply".into(),
                );
            }
            Some(Prompt::Point {
                path,
                line,
                column,
                field,
                ..
            }) => {
                let old = !field
                    .value(
                        &mut self
                            .debug
                            .source_options(path, *line, *column)
                            .unwrap_or_default(),
                    )
                    .is_empty();
                let label = if value.is_empty() && old {
                    "Clear this setting".to_owned()
                } else {
                    hint.to_owned()
                };
                row(
                    label,
                    format!("{}:{}", name(path), inline::label(*line, *column)),
                    "debugApply".into(),
                );
            }
            Some(Prompt::Console { frame, .. }) => {
                if !value.is_empty() {
                    row(hint.into(), format!("Frame {frame}"), "debugApply".into());
                } else if self.debug.history.is_empty() {
                    row(
                        "Enter an expression".into(),
                        format!("Frame {frame}"),
                        "debugConsole".into(),
                    );
                }
                for (index, previous) in self.debug.history.iter().enumerate() {
                    if previous.contains(value) && previous != value {
                        row(
                            previous.clone(),
                            "Recall for editing".into(),
                            format!("debugRecall:{index}"),
                        );
                    }
                }
            }
            None
            | Some(
                Prompt::StepTargets(..)
                | Prompt::Inspect(_)
                | Prompt::InspectTargets(_)
                | Prompt::Stack(..)
                | Prompt::Scripts(..)
                | Prompt::Variables(_)
                | Prompt::Assign(_)
                | Prompt::ValueTargets(..)
                | Prompt::Watches(_),
            ) => {}
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(item) = rows.get_mut(self.choice) {
            item.active = true;
        }
        set(self.ui.choices, rows);
        true
    }

    fn apply_debug_prompt(&mut self) -> Result<(), String> {
        let prompt = self.debug.prompt.take().ok_or("Reopen the debug prompt")?;
        let input = self.ui.filter.get_untracked();
        let value = input.trim();
        if value.len() > 4096 || value.contains(['\r', '\n', '\0']) {
            return Err("Enter a single line of up to 4096 bytes".into());
        }
        match prompt {
            Prompt::Scripts(..) => return Err("Choose a loaded script".into()),
            Prompt::Variables(_) => return Err("Choose a variable or action".into()),
            Prompt::Stack(..) => return Err("Choose a stack frame".into()),
            Prompt::Watches(_) => return Err("Reopen the watch editor".into()),
            Prompt::Assign(_) | Prompt::ValueTargets(..) => return Err("Reopen Set Value".into()),
            Prompt::Trigger(_) => return Err("Select a source breakpoint first".into()),
            Prompt::StepTargets(..) => return Err("Choose a step target".into()),
            Prompt::Attach => return self.confirm_attach(value),
            Prompt::Runtime { serial, dialog } => return self.apply_runtime(serial, dialog, value),
            Prompt::Inspect(_) | Prompt::InspectTargets(_) => {
                return Err("Choose a variable, watch or access type".into());
            }
            Prompt::Function { original, field } => {
                return self.edit_function(original, field, value);
            }
            Prompt::Functions | Prompt::FunctionActions(_) => {
                return Err("Select a function breakpoint action".into());
            }
            Prompt::Point {
                path,
                line,
                id,
                revision,
                column,
                original,
                field,
            } => {
                if !self.tabs.docs.iter().any(|d| {
                    d.id == id
                        && d.revision == revision
                        && d.path.as_ref().is_some_and(|p| same_path(p, &path))
                }) {
                    return Err("Source file changed. Select the breakpoint line again".into());
                }
                if matches!(field, PointField::Hits)
                    && !value.is_empty()
                    && !value.parse::<u32>().is_ok_and(|n| n > 0)
                {
                    return Err("Hit count must be a positive integer".into());
                }
                if self.debug.source_options(&path, line, column) != original {
                    return Err("Breakpoint changed. Open its settings again.".into());
                }
                let mut options = original.unwrap_or_default();
                let setting = field.value(&mut options);
                if setting.as_str() == value {
                    return Ok(());
                }
                *setting = value.to_owned();
                options.triggered_by = None;
                if let Some(c) = column {
                    self.install_inline(path.clone(), line, c, options)?;
                } else {
                    self.install_point(path.clone(), line, options)?;
                }
                self.status(format!(
                    "Updated breakpoint at {}:{}",
                    name(&path),
                    inline::label(line, column)
                ));
            }
            Prompt::Console {
                serial,
                stop_id,
                frame,
            } => {
                let state = &self.debug.state;
                if serial != self.debug.serial
                    || stop_id != state.stop_id
                    || Some(frame) != state.frame
                {
                    return Err("Stack frame changed. Reopen Debug Console".into());
                }
                if value.is_empty() {
                    return Ok(());
                }
                self.evaluate_console(stop_id, frame, value)?;
                self.ui.debug.show_console();
            }
        }
        self.panel = "debugging";
        self.layout();
        Ok(())
    }

    pub(super) fn debug_cmd(&mut self, cmd: &str) -> Result<(), String> {
        if self.debugging_tests() && self.debug.client.is_none() {
            match cmd {
                "debugStop" => return self.stop_jobs(),
                "debugChoose" | "debugStart" | "debugRestart" | "debugAttach" => {
                    return Err("Wait for the test build or stop it first".into());
                }
                _ => {}
            }
        }
        match cmd {
            "debugWatchFocus" => return self.focus_watches(),
            "debugLazyMode" | "debugLazyOn" | "debugLazyOff" | "debugLazyAuto"
            | "debugLazyReload" => return self.lazy_command(cmd),
            "debugVariables"
            | "debugVariablesPick"
            | "debugVariableActions"
            | "debugEvaluateVariable"
            | "debugLoadVariables"
            | "debugRetryVariables"
            | "debugCopyVariable"
            | "debugCopyExpression"
            | "debugWatchVariable" => return self.pick_variable(cmd),
            "debugScripts" | "debugScriptPick" | "debugScriptsRefresh" => {
                return self.script_command(cmd);
            }
            "debugFindWatch"
            | "debugWatchActions"
            | "debugCopyWatchValue"
            | "debugCopyWatchPath"
            | "debugPinWatch"
            | "debugEditWatchChild"
            | "debugWatchDataBreak"
            | "debugWatchMemory"
            | "debugToggleWatchNode"
            | "debugEvaluateWatchNode"
            | "debugMoreWatch"
            | "debugRetryWatch" => return self.find_watch(cmd),
            "debugAddWatch" | "debugRenameWatch" | "debugRemoveWatch" | "debugCopyWatch"
            | "debugCopyWatches" | "debugWatchUp" | "debugWatchDown" => {
                return self.watch_command(cmd);
            }
            "debugCopyStack" => {
                let s = &self.debug.state;
                return self.copy_debug_stack(
                    s.session_id,
                    s.stack_key().ok_or("Pause the program first")?,
                );
            }
            "debugStackPick" | "debugStackNext" | "debugStackPrevious" | "debugStackTop"
            | "debugStackMore" => return self.stack_command(cmd),
            "debugSetValue" => return self.pick_debug_value(),
            "debugInline" => {
                let (doc, ed) = self.active().ok_or("Open a source file first")?;
                let path = doc
                    .path
                    .clone()
                    .ok_or("Save the file before setting a breakpoint")?;
                let (line, column) = ed.cursor(doc);
                return self.toggle_inline(path, line, column);
            }
            "debugInlineCandidates" => {
                self.debug.hide_inline_candidates = !self.debug.hide_inline_candidates;
                self.render(false);
                self.status(if self.debug.hide_inline_candidates {
                    "Inline breakpoint candidates hidden"
                } else {
                    "Inline breakpoint candidates enabled when supported"
                });
                return Ok(());
            }
            "debugTrigger" => {
                let (path, line, id, revision) = self.point_location()?;
                return self.trigger_prompt(path, line, None, id, revision);
            }
            "debugEnableAll" => return self.apply_breakpoint_policy(false, Some(true)),
            "debugDisableAll" => {
                return self.apply_breakpoint_policy(self.debug.muted, Some(false));
            }
            "debugMute" => return self.apply_breakpoint_policy(!self.debug.muted, None),
            _ => {}
        }
        if self.launch_waiting() {
            match cmd {
                "debugStop" => return self.stop_launch_tasks(),
                "debugChoose" | "debugStart" | "debugRestart" | "debugAttach"
                | "debugRunToCursor" => {
                    return Err("Wait for the debug task or press Shift+F5 to cancel".into());
                }
                _ => {}
            }
        }
        if cmd == "debugToggleInline" {
            self.debug_values_hidden = !self.debug_values_hidden;
            self.render(false);
            self.status(if self.debug_values_hidden {
                "Inline debug values hidden"
            } else {
                "Inline debug values enabled"
            });
            return Ok(());
        }
        if cmd == "debugShowValue" {
            return self.show_value_at_cursor();
        }
        if cmd == "debugApply" {
            return self.apply_debug_prompt();
        }
        if self.runtime_command(cmd)? || self.inspect_command(cmd)? || self.function_command(cmd)? {
            return Ok(());
        }
        if cmd == "debugConsole" {
            return self.open_console(String::new());
        }
        if let Some(n) = cmd.strip_prefix("debugRecall:") {
            let previous = n
                .parse::<usize>()
                .ok()
                .and_then(|i| self.debug.history.get(i))
                .ok_or("Expression history changed")?
                .clone();
            return self.open_console(previous);
        }
        let field = match cmd {
            "debugCondition" => Some(PointField::Condition),
            "debugHitCount" => Some(PointField::Hits),
            "debugLogPoint" => Some(PointField::Log),
            _ => None,
        };
        if let Some(field) = field {
            let (path, line, id, revision) = self.point_location()?;
            self.point_prompt(path, line, None, id, revision, field);
            return Ok(());
        }
        if cmd == "debugWatch" {
            return self.toggle_watch();
        }
        if cmd == "debugClearWatch" {
            self.set_watches(Vec::new())?;
            self.status("Watches cleared");
            return Ok(());
        }
        if cmd == "debugBreak" {
            let (path, line, ..) = self.point_location()?;
            return self.toggle_point(path, line);
        }
        if cmd == "debugClear" {
            if self.debug.state.run_target.is_some() {
                self.debug_control(Control::CancelRunTo)?;
            }
            if !self.debug.state.instruction_breakpoints.is_empty() {
                self.debug_control(Control::ClearInstructions)?;
            }
            if !self.debug.state.data_breakpoints.is_empty() {
                self.debug_control(Control::ClearData)?;
            }
            if !self.debug.functions.is_empty() {
                self.set_functions(Vec::new())?;
            }
            self.debug.points.clear();
            self.debug.settings = dap::PointSettings::new();
            self.sync_points();
            self.render(false);
            return Ok(());
        }
        if matches!(cmd, "debug" | "debugStart" | "debugChoose") {
            if self.debug.client.is_none() {
                self.debug.lazy = self.refreshed_lazy();
                self.debug.state.auto_expand_lazy = self.debug.lazy.enabled();
            }
            self.panel = "debugging";
            self.layout();
            self.debug_sidebar();
            self.focus(Focus::Code);
        }
        match cmd {
            "debug" => Ok(()),
            "debugChoose" if self.debug.client.is_some() => {
                Err("Stop debugging before changing the executable".into())
            }
            "debugChoose" => {
                self.choose_program();
                Ok(())
            }
            "debugRunToCursor"
            | "debugRestart"
            | "debugCancelRunTo"
            | "debugStepBack"
            | "debugReverseContinue"
            | "debugStepIntoTarget"
            | "debugRestartFrame" => {
                self.debug_motion(self.debug.serial, self.debug.state.paused_at(), cmd)
            }
            "debugStart" if self.debug.client.is_none() => self.start_debugger(None),
            "debugStart" => self.debug_control(Control::Continue),
            "debugPause" => self.debug_control(Control::Pause),
            "debugNext" => self.debug_control(Control::Next),
            "debugIn" => self.debug_control(Control::StepIn),
            "debugOut" => self.debug_control(Control::StepOut),
            "debugStop" => self.debug_control(Control::Stop),
            "debugDetach" if self.debug.attached_pid.is_some() => self.debug_control(Control::Stop),
            "debugDetach" => Err("No attached process".into()),
            _ => Err("Unknown debug command".into()),
        }
    }

    pub(super) fn debug_control(&mut self, cmd: Control) -> Result<(), String> {
        if let Control::RemoveWatch(expression) = &cmd {
            let mut watches = self.debug.state.watches.clone();
            let Some(i) = watches.iter().position(|w| &w.expression == expression) else {
                return Ok(());
            };
            watches.remove(i);
            return self.set_watches(watches);
        }
        let client = self
            .debug
            .client
            .as_ref()
            .ok_or("No active debugging session")?;
        match cmd {
            Control::Pause if self.debug.state.phase != Phase::Running => {
                return Err("Program is not running".into());
            }
            Control::Stop
            | Control::AutoExpandLazy(_)
            | Control::LoadedSources
            | Control::Source { .. }
            | Control::CancelRunTo
            | Control::Pause
            | Control::Points(_)
            | Control::Functions(_)
            | Control::RemoveInstruction(_)
            | Control::EditInstruction { .. }
            | Control::ClearInstructions
            | Control::SetException { .. }
            | Control::RemoveData(_)
            | Control::ClearData => (),
            _ if self.debug.state.phase != Phase::Paused => {
                return Err("Pause the program first".into());
            }
            Control::Continue
            | Control::Next
            | Control::StepIn
            | Control::StepOut
            | Control::Motion { .. }
            | Control::RunTo { .. }
                if self.debug.state.motion_pending || self.debug.state.run_target.is_some() =>
            {
                return Err("A debug action is already in progress".into());
            }
            _ => (),
        }
        let forward = match cmd {
            Control::Continue => Some(dap::Forward::Continue),
            Control::Next => Some(dap::Forward::Next),
            Control::StepIn => Some(dap::Forward::StepIn),
            Control::StepOut => Some(dap::Forward::StepOut),
            _ => None,
        };
        if let Some(kind) = forward {
            let at = self
                .debug
                .state
                .paused_at()
                .ok_or("Select a paused thread first")?;
            client.send(Control::Forward { at, kind })
        } else {
            let stopping = matches!(cmd, Control::Stop);
            client.send(cmd)?;
            self.debug.stopping |= stopping;
            if stopping {
                self.assignment_choices();
                self.stack_changed();
                self.script_choices();
                self.variable_choices();
                self.debug.variable_copy = None;
            }
            Ok(())
        }
    }

    pub(super) fn debug_event(&mut self, id: u64, mut state: dap::Snapshot) {
        if self.debug.serial != id || self.debug.client.is_none() {
            return;
        }
        let lines = std::mem::take(&mut state.process_output);
        let stopping = self.debug.stopping;
        state.session_id = id;
        if state.breakpoints_muted != self.debug.muted {
            // A snapshot already on the bus may predate the user's switch.
            state.breakpoints_muted = self.debug.muted;
            state.verified.clear();
            state.verified_inline.clear();
            state.verified_functions.clear();
        }
        self.discard_cleared_console(&mut state);
        for f in &mut state.frames {
            if f.source_reference == 0
                && let Some(path) = &mut f.path
            {
                if path.is_relative() {
                    *path = self.root.join(&*path);
                }
                if let Some(doc) = self.tabs.find_path(path)
                    && let Some(p) = self
                        .tabs
                        .docs
                        .iter()
                        .find(|d| d.id == doc)
                        .and_then(|d| d.path.as_ref())
                {
                    path.clone_from(p);
                }
            }
        }
        let old = &self.debug.state;
        let console_changed = old.phase != state.phase
            || old.restart_pending != state.restart_pending
            || old.restart_count != state.restart_count
            || old.stop_id != state.stop_id
            || old.frame != state.frame
            || old.thread != state.thread
            || old.motion_pending != state.motion_pending
            || selected(old) != selected(&state);
        let console_output = !Arc::ptr_eq(&old.console, &state.console);
        let suggestions_changed = old.completions.as_ref().map(|r| r.token)
            != state.completions.as_ref().map(|r| r.token);
        let moved = state.stop_id != old.stop_id
            || state.thread != old.thread
            || selected(&state) != selected(old);
        // A snapshot already in the event queue can predate a local watch
        // change. Keep the local list, but never carry values across frames.
        if state.watch_version != old.watch_version {
            inspect::keep_variable_inspections(&mut state);
            state.watch_version = old.watch_version;
            state.watches = if moved || state.phase != Phase::Paused {
                old.watches.iter().map(Watch::cleared).collect()
            } else {
                old.watches.clone()
            };
        }
        let at = selected(&state).filter(|_| moved).cloned();
        let scripts_changed = old.scripts.revision != state.scripts.revision
            || old.scripts.pending != state.scripts.pending
            || old.scripts.error != state.scripts.error
            || old.scripts.supported != state.scripts.supported
            || old.phase != state.phase
            || old.restart_pending != state.restart_pending;
        let restarted = old.restart_count != state.restart_count;
        let info_changed = old.info != state.info || old.phase != state.phase;
        let stack_ready = old.stack.epoch == state.stack.epoch
            && !state.stack.pending
            && (old.stack.pending
                || old.frames.len() < state.frames.len()
                || old.stack.error != state.stack.error);
        let changed =
            moved || old.variables != state.variables || old.motion_pending != state.motion_pending;
        let hover_changed = old.hover != state.hover;
        let repaint = changed
            || old.verified != state.verified
            || old.verified_inline != state.verified_inline
            || old.breakpoint_locations != state.breakpoint_locations
            || old.supports_breakpoint_locations != state.supports_breakpoint_locations
            || old.triggered != state.triggered
            || old.run_target != state.run_target;
        if changed {
            self.debug.inline = None;
        }
        if state.phase == Phase::Ended {
            self.debug.client.take();
            self.debug.stopping = false;
            self.debug.attached_pid = None;
        }
        if moved || state.phase != Phase::Paused {
            self.debug.inspection = None;
        }
        self.debug.state = state;
        self.sync_script_requests(scripts_changed, moved, restarted);
        self.variable_choices();
        self.stack_changed();
        self.assignment_choices();
        self.watch_choices();
        if self.ui.palette.get_untracked() == "debugStepIntoTarget" {
            self.step_target_choices();
        }
        if console_changed || console_output {
            self.console_snapshot(console_changed);
        }
        if suggestions_changed {
            self.console_suggestions_reply();
        }
        if changed || hover_changed {
            self.refresh_debug_hover();
        }
        self.debug_sidebar();
        if moved && self.debug.state.frame.is_some() {
            self.ui.debug.reveal_stack(&self.scope);
        }
        if matches!(
            self.debug.prompt,
            Some(Prompt::Inspect(_) | Prompt::InspectTargets(_) | Prompt::Runtime { .. })
        ) && self.focus == Focus::Palette
        {
            self.debug_choices();
        }
        let source = at.as_ref().map(|f| self.reveal_frame_source(f)).transpose();
        if !matches!(source, Ok(Some(true))) && (moved || info_changed || repaint) {
            self.render(false);
        }
        if let Err(e) = source {
            self.status(e);
        } else if info_changed || moved {
            self.status(self.debug.state.info.clone());
        } else if stack_ready {
            self.stack_status();
        }
        self.finish_script_request();
        self.finish_variable_copy();
        if self.debug.state.phase == Phase::Ended {
            self.launch_ended(id);
        }
        if self.debugging_tests() {
            let ended = (self.debug.state.phase == Phase::Ended).then(|| {
                (
                    self.debug.state.exit_code,
                    stopping,
                    self.debug.state.info.clone(),
                )
            });
            self.test_debug_event(id, lines, ended);
        }
    }
}
