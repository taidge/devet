//! Boundary between the adapter worker and the native workbench.
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};
#[path = "dap_client.rs"]
mod client;
#[path = "dap_transport.rs"]
pub mod transport;
pub use client::{Client, SessionPreferences};
pub use devet_watch::WatchEntry;
pub use transport::{
    DapConnectOptions, DapConnection, DapPathMapper, DapTransportControl,
    normalize_remote_posix_root,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConsoleKind {
    #[default]
    Console,
    Stdout,
    Stderr,
    Important,
    Input,
    Result,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ConsoleSource {
    /// For positive references the path is only a label for display and search.
    pub script: Option<Script>,
    pub path: PathBuf,
    /// One-based DAP position.
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConsoleColor {
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ConsoleStyle {
    pub foreground: Option<ConsoleColor>,
    pub background: Option<ConsoleColor>,
    pub underline_color: Option<ConsoleColor>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub inverse: bool,
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ConsoleSpan {
    /// Ordered non-overlapping UTF-8 byte ranges into ConsoleEntry::text.
    pub range: std::ops::Range<usize>,
    pub style: ConsoleStyle,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ConsoleEntry {
    /// Monotonic per-session identity, starting at one.
    pub id: u64,
    pub kind: ConsoleKind,
    pub text: String,
    pub spans: Vec<ConsoleSpan>,
    pub source: Option<ConsoleSource>,
    pub count: u32,
}
pub type Points = BTreeMap<PathBuf, Vec<usize>>;
/// Sparse metadata keyed by the requested source line, never the line the
/// adapter resolved it to.
pub type LineSettings = BTreeMap<PathBuf, BTreeMap<usize, PointOptions>>;
/// One-based (line, UTF-16 column) positions. Unlike sparse line metadata,
/// each entry is a breakpoint in its own right, even with default options.
pub type InlinePoints = BTreeMap<PathBuf, BTreeMap<(usize, usize), PointOptions>>;
pub type Columns = BTreeMap<PathBuf, Vec<(usize, usize)>>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PointSettings {
    pub lines: LineSettings,
    pub inline: InlinePoints,
}

impl PointSettings {
    pub fn positions<'a>(
        &'a self,
        points: &'a Points,
    ) -> impl Iterator<Item = (&'a PathBuf, usize, Option<usize>, Option<&'a PointOptions>)> + 'a
    {
        points
            .iter()
            .flat_map(move |(path, lines)| {
                let metadata = self.lines.get(path);
                lines
                    .iter()
                    .map(move |&n| (path, n, None, metadata.and_then(|rows| rows.get(&n))))
            })
            .chain(self.inline.iter().flat_map(|(path, rows)| {
                rows.iter()
                    .map(move |(&(n, column), options)| (path, n, Some(column), Some(options)))
            }))
    }
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.inline.is_empty()
    }
    pub fn all(&self) -> impl Iterator<Item = &PointOptions> {
        self.lines
            .values()
            .flat_map(|v| v.values())
            .chain(self.inline.values().flat_map(|v| v.values()))
    }
    pub fn all_mut(&mut self) -> impl Iterator<Item = &mut PointOptions> {
        self.lines
            .values_mut()
            .flat_map(|v| v.values_mut())
            .chain(self.inline.values_mut().flat_map(|v| v.values_mut()))
    }
}

impl<const N: usize> From<[(PathBuf, BTreeMap<usize, PointOptions>); N]> for PointSettings {
    fn from(rows: [(PathBuf, BTreeMap<usize, PointOptions>); N]) -> Self {
        Self {
            lines: rows.into(),
            inline: InlinePoints::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PointOptions {
    /// Stable workspace key for source breakpoints in a trigger chain.
    /// Zero denotes an ordinary breakpoint with no allocated key.
    pub point_id: u64,
    /// Wait until this source breakpoint is hit in the current session.
    pub triggered_by: Option<u64>,
    /// Retain the user's breakpoint, but omit it from the adapter's list.
    pub disabled: bool,
    pub condition: String,
    pub hit_condition: String,
    pub log_message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FunctionPoint {
    pub name: String,
    pub condition: String,
    pub hit_condition: String,
}

pub const MEMORY_PAGE: usize = 64;
pub const INSTRUCTION_PAGE: usize = 16;
pub const INSPECTION_PAGES: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct DataInfo {
    pub token: u64,
    pub target: u64,
    pub name: String,
    pub description: String,
    pub access_types: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct DataBreakpoint {
    pub disabled: bool,
    pub token: u64,
    pub name: String,
    pub access_type: String,
    pub verified: bool,
    pub message: String,
}

/// Adapter addresses and filter IDs are scoped to one live debug session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct InstructionBreakpoint {
    pub disabled: bool,
    pub token: u64,
    pub address: String,
    pub condition: String,
    pub hit_condition: String,
    pub verified: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ExceptionFilter {
    pub token: u64,
    pub id: String,
    pub label: String,
    pub description: String,
    pub enabled: bool,
    pub supports_condition: bool,
    pub condition: String,
    pub verified: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ExceptionDetail {
    pub id: String,
    pub description: String,
    pub break_mode: String,
    pub details: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct MemoryPage {
    pub target: u64,
    pub name: String,
    pub address: String,
    pub offset: usize,
    pub bytes: Vec<u8>,
    pub unreadable: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Instruction {
    pub address: String,
    pub bytes: String,
    pub text: String,
    pub symbol: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct DisassemblyPage {
    pub offset: usize,
    pub instructions: Vec<Instruction>,
}

#[derive(Clone)]
pub struct Launch {
    pub adapter: PathBuf,
    pub args: Vec<String>,
    pub root: PathBuf,
    pub adapter_id: String,
    pub arguments: Value,
    pub points: Points,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PausedAt {
    pub stop_id: u64,
    pub thread: i64,
    pub frame: Option<i64>,
}

/// A stack can be rebuilt without a new stop (e.g. adapter invalidation).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct StackKey {
    pub at: PausedAt,
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StackAction {
    More(usize),
    Frame(i64),
    Thread(i64),
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct StackPage {
    pub epoch: u64,
    pub total: Option<usize>,
    pub more: bool,
    pub pending: bool,
    pub error: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ValueTarget {
    Variable(u64),
    Watch {
        version: u64,
        id: String,
        expression: String,
    },
    WatchChild {
        version: u64,
        key: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ValueWrite {
    pub at: PausedAt,
    pub token: u64,
    pub target: ValueTarget,
    /// None until the adapter responds.
    pub result: Option<Result<(), String>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Motion {
    StepBack,
    ReverseContinue,
    RestartFrame,
    StepIntoTarget { token: u64, id: i64 },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StepTarget {
    pub id: i64,
    pub label: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub end_line: Option<usize>,
    pub end_column: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepTargets {
    pub token: u64,
    pub at: PausedAt,
    pub items: Vec<StepTarget>,
    pub error: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Forward {
    Continue,
    Next,
    StepIn,
    StepOut,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RunTarget {
    pub path: PathBuf,
    pub line: usize,
    pub column: Option<usize>,
}
/// Single-line adapter edits. Offsets and lengths are zero-based UTF-16 units.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplItem {
    pub label: String,
    pub text: Option<String>,
    pub detail: String,
    pub sort_text: String,
    pub start: Option<usize>,
    pub length: Option<usize>,
    pub selection_start: Option<usize>,
    pub selection_length: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplReply {
    pub token: u64,
    pub at: PausedAt,
    pub items: Vec<ReplItem>,
    pub error: Option<String>,
}

/// Positive references must be resolved by the adapter, even when a path exists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Script {
    pub name: String,
    pub path: Option<PathBuf>,
    pub reference: i64,
    pub origin: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scripts {
    pub supported: bool,
    pub pending: bool,
    pub revision: u64,
    pub items: std::sync::Arc<Vec<Script>>,
    pub error: String,
    pub loading: Option<i64>,
    pub reply: Option<std::sync::Arc<ScriptReply>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptReply {
    pub token: u64,
    pub reference: i64,
    pub content: Result<String, String>,
    pub mime: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Control {
    /// Change the policy for lazy children. This is a client preference,
    /// never a launch argument sent to the debug adapter.
    AutoExpandLazy(bool),
    CopyWatch {
        at: PausedAt,
        version: u64,
        key: u64,
        token: u64,
    },
    CopyVariable {
        at: PausedAt,
        key: u64,
        token: u64,
    },
    LoadedSources,
    Source {
        token: u64,
        script: Script,
    },
    Stack {
        key: StackKey,
        action: StackAction,
    },
    SetValue {
        at: PausedAt,
        token: u64,
        target: ValueTarget,
        value: String,
    },
    StepTargets {
        at: PausedAt,
        token: u64,
    },
    ReplComplete {
        at: PausedAt,
        token: u64,
        text: String,
        column_utf16: usize,
    },
    Restart,
    ClearConsole {
        through: u64,
    },
    Hover {
        at: PausedAt,
        token: u64,
        expression: String,
        local: Option<u64>,
    },
    HoverTree {
        at: PausedAt,
        token: u64,
        key: u64,
        action: VariableAction,
    },
    HoverClear(u64),
    Forward {
        at: PausedAt,
        kind: Forward,
    },
    Motion {
        at: PausedAt,
        kind: Motion,
    },
    RunTo {
        at: PausedAt,
        target: RunTarget,
    },
    CancelRunTo,
    Continue,
    Pause,
    Next,
    StepIn,
    StepOut,
    Stop,
    Thread(i64),
    Frame(i64),
    Variable {
        at: PausedAt,
        key: u64,
        action: VariableAction,
    },
    Points(Points),
    ConfigurePoints(Points, PointSettings),
    /// Replace the set of source lines whose executable columns are requested.
    BreakpointLocations(Points),
    BreakpointPolicy {
        muted: bool,
        enable_all: Option<bool>,
        points: Points,
        settings: PointSettings,
        functions: Vec<FunctionPoint>,
    },
    Functions(Vec<FunctionPoint>),
    DataInfo(u64),
    AddData {
        token: u64,
        access_type: String,
    },
    RemoveData(u64),
    ClearData,
    ToggleInstruction {
        stop_id: u64,
        frame: i64,
        address: String,
    },
    RemoveInstruction(u64),
    EditInstruction {
        token: u64,
        condition: String,
        hit_condition: String,
    },
    ClearInstructions,
    SetException {
        token: u64,
        enabled: bool,
        condition: String,
    },
    ReadMemory {
        target: u64,
        offset: usize,
    },
    Disassemble {
        stop_id: u64,
        frame: i64,
        offset: usize,
    },
    Console {
        stop_id: u64,
        frame: i64,
        expression: String,
    },
    Watches {
        version: u64,
        expressions: Vec<String>,
    },
    WatchEntries {
        version: u64,
        entries: Vec<WatchEntry>,
    },
    RemoveWatch(String),
    WatchTree {
        at: PausedAt,
        version: u64,
        target: u64,
        key: u64,
        action: VariableAction,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Frame {
    pub source_reference: i64,
    pub is_label: bool,
    pub deemphasized: bool,
    pub has_source: bool,
    pub origin: String,
    pub source_name: String,
    pub can_restart: Option<bool>,
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    pub line: usize,
    pub column: usize,
    pub has_instructions: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VariableAction {
    Toggle,
    Evaluate,
    More,
    Retry,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct VariableTree {
    /// Adapter-provided evaluateName, never inferred from a display name.
    pub expression: Option<String>,
    /// Original text when the display value had to be shortened.
    pub full_value: Option<String>,
    /// The original value exceeded the copy limit and is unavailable.
    pub value_truncated: bool,
    /// Opaque action key, renewed on state transitions. Includes scopes.
    pub key: u64,
    pub lazy: bool,
    pub loading: bool,
    pub named: Option<usize>,
    pub indexed: Option<usize>,
    /// Direct children only, excluding expanded descendants.
    pub loaded: usize,
    pub more: bool,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Variable {
    pub tree: VariableTree,
    pub read_only: bool,
    pub has_parent: bool,
    pub has_evaluate_name: bool,
    /// Opaque, unique to a visible variable in the current paused frame.
    /// Scope headings have no inspection target and use zero.
    pub target: u64,
    pub has_memory: bool,
    pub name: String,
    pub value: String,
    pub kind: String,
    pub depth: usize,
    pub expandable: bool,
    pub expanded: bool,
}

impl Variable {
    /// A lazy variable can already carry a readable DAP memory reference.
    /// Resolving it replaces the target and expires outstanding reads.
    pub fn inspectable(&self, memory: bool) -> bool {
        self.target != 0
            && if memory {
                self.has_memory
            } else {
                !self.tree.lazy
            }
    }

    pub fn original_value(&self) -> Option<&str> {
        (!self.tree.value_truncated && !self.tree.lazy && self.target != 0)
            .then(|| self.tree.full_value.as_deref().unwrap_or(&self.value))
    }

    pub fn allows(&self, action: VariableAction) -> bool {
        let tree = &self.tree;
        if tree.key == 0 {
            return false;
        }
        match action {
            VariableAction::Toggle => {
                !tree.lazy && self.expandable && (self.expanded || !tree.loading)
            }
            VariableAction::Evaluate => tree.lazy && !tree.loading && tree.error.is_empty(),
            VariableAction::More => {
                self.expanded && tree.more && !tree.loading && tree.error.is_empty()
            }
            VariableAction::Retry => !tree.loading && !tree.error.is_empty(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Hover {
    pub token: u64,
    pub expression: String,
    pub rows: Vec<Variable>,
    pub pending: bool,
    pub error: String,
}

/// A non-zero target denotes a visible, expandable variable. The adapter's
/// reference is private to the session that produced this tree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WatchNode {
    /// Session-issued inspection key for this visible result (including
    /// leaves). Renewed on each state or list change, from the same token
    /// source as Variable::target. Never an adapter reference.
    pub key: u64,
    pub has_memory: bool,
    pub has_data: bool,
    pub lazy: bool,
    pub loaded: usize,
    pub total: Option<usize>,
    pub more: bool,
    pub target: u64,
    pub expanded: bool,
    pub loading: bool,
    pub error: String,
}

impl WatchNode {
    pub fn inspectable(&self, memory: bool) -> bool {
        self.key != 0
            && !self.lazy
            && !self.loading
            && if memory {
                self.has_memory
            } else {
                self.has_data
            }
    }

    pub fn allows(&self, action: VariableAction) -> bool {
        if self.target == 0 || self.key == 0 {
            return false;
        }
        match action {
            VariableAction::Toggle => {
                !self.lazy && (self.expanded || !self.loading && self.error.is_empty())
            }
            VariableAction::Evaluate => self.lazy && !self.loading && self.error.is_empty(),
            VariableAction::More => {
                self.expanded && self.more && !self.loading && self.error.is_empty()
            }
            VariableAction::Retry => !self.loading && !self.error.is_empty(),
        }
    }
}

/// Keep long original values out of rendered rows. A missing original
/// with 'truncated' set means only the preview is available.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WatchText {
    pub full: Option<std::sync::Arc<str>>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WatchChild {
    pub text: WatchText,
    pub expression: Option<std::sync::Arc<str>>,
    pub read_only: bool,
    pub name: String,
    pub value: String,
    pub kind: String,
    pub depth: usize,
    pub node: WatchNode,
}

impl WatchChild {
    pub fn original_value(&self) -> Option<&str> {
        (!self.node.lazy && !self.text.truncated)
            .then(|| self.text.full.as_deref().unwrap_or(&self.value))
    }
    pub fn evaluate_name(&self) -> Option<&str> {
        self.expression
            .as_deref()
            .filter(|s| !s.trim().is_empty() && !s.contains('\0') && s.len() <= 65536)
    }
}

/// Results are valid only for the selected frame of the current stop. An
/// absent value is either waiting for evaluation or outside a paused frame.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Watch {
    /// Persistent identity, independent of edits, position and paused-frame handles.
    pub id: String,
    pub text: WatchText,
    pub node: WatchNode,
    /// Flattened visible descendants, with direct children at depth one.
    pub children: Vec<WatchChild>,
    pub read_only: bool,
    pub expression: String,
    pub value: Option<String>,
    pub kind: String,
    pub error: bool,
}

impl Watch {
    pub fn original_value(&self) -> Option<&str> {
        if self.error || self.node.lazy || self.text.truncated {
            return None;
        }
        self.text.full.as_deref().or(self.value.as_deref())
    }
    pub fn new(expression: String) -> Self {
        Self::from_entry(WatchEntry::new(expression))
    }
    pub fn from_entry(entry: WatchEntry) -> Self {
        Self {
            id: entry.id,
            expression: entry.name,
            ..Self::default()
        }
    }
    pub fn entry(&self) -> WatchEntry {
        WatchEntry {
            id: self.id.clone(),
            name: self.expression.clone(),
        }
    }
    pub fn cleared(&self) -> Self {
        Self::from_entry(self.entry())
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Starting,
    Running,
    Paused,
    Ended,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Only populated for clients requesting raw process output. Each posted
    /// snapshot owns just the new lines since the previous snapshot.
    pub process_output: Vec<ProcessLine>,
    pub exit_code: Option<i32>,
    pub auto_expand_lazy: bool,
    pub supports_clipboard: bool,
    pub copied_value: Option<std::sync::Arc<CopiedValue>>,
    pub scripts: Scripts,
    pub supports_set_variable: bool,
    pub supports_set_expression: bool,
    pub value_write: Option<ValueWrite>,
    pub supports_breakpoint_locations: bool,
    pub breakpoint_locations: Columns,
    pub verified_inline: Columns,
    /// Activated dependent key -> prerequisite key, scoped to this launch.
    pub triggered: BTreeMap<u64, u64>,
    pub breakpoints_muted: bool,
    pub supports_step_targets: bool,
    pub step_targets: Option<std::sync::Arc<StepTargets>>,
    pub supports_completions: bool,
    pub completion_triggers: Vec<String>,
    pub completions: Option<std::sync::Arc<ReplReply>>,
    pub hover: Option<Hover>,
    pub supports_hover: bool,
    pub session_id: u64,
    pub supports_step_back: bool,
    pub supports_restart_frame: bool,
    pub supports_restart: bool,
    pub restart_pending: bool,
    /// Successful adapter restart requests in this session, not frame restarts.
    pub restart_count: u64,
    pub motion_pending: bool,
    pub run_target: Option<RunTarget>,
    pub phase: Phase,
    pub attached: bool,
    /// The adapter acknowledged a non-terminating disconnect and exited normally.
    pub detached: bool,
    /// The launched process exited or its terminating disconnect succeeded.
    pub termination_confirmed: bool,
    pub info: String,
    pub stop_id: u64,
    pub threads: Vec<(i64, String)>,
    pub thread: Option<i64>,
    pub frames: Vec<Frame>,
    pub stack: StackPage,
    pub frame: Option<i64>,
    pub variables: Vec<Variable>,
    pub watches: Vec<Watch>,
    pub watch_version: u64,
    pub verified: Points,
    pub supports_functions: bool,
    pub verified_functions: Vec<String>,
    pub supports_data: bool,
    pub supports_memory: bool,
    pub supports_disassembly: bool,
    pub supports_instructions: bool,
    pub supports_instruction_conditions: bool,
    pub supports_instruction_hits: bool,
    pub instruction_breakpoints: Vec<InstructionBreakpoint>,
    pub exception_filters: Vec<ExceptionFilter>,
    pub exception: Option<ExceptionDetail>,
    pub data_info: Option<DataInfo>,
    /// Inspection errors must survive unrelated status updates, but never
    /// follow a different variable, watch key or memory page.
    pub data_error: Option<(u64, String)>,
    pub data_breakpoints: Vec<DataBreakpoint>,
    pub memory: Option<MemoryPage>,
    pub memory_error: Option<(u64, usize, String)>,
    pub disassembly: Option<DisassemblyPage>,
    pub output: Vec<String>,
    pub console: std::sync::Arc<Vec<ConsoleEntry>>,
    /// Highest output revision removed by a ClearConsole request.
    pub console_cleared: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopiedValue {
    pub watch_version: Option<u64>,
    pub token: u64,
    pub at: PausedAt,
    pub key: u64,
    pub text: Option<String>,
}

/// An adapter expression and a complete fallback for a currently visible row.
/// Neither the rendered label nor the preview is an executable expression.
pub struct CopyInput<'a> {
    pub expression: Option<&'a str>,
    pub original: Option<&'a str>,
}

impl Snapshot {
    /// Resolve opaque inspection tokens without exposing DAP references.
    /// WatchNode::target is only for tree expansion, including lazy results.
    pub fn inspection_label(&self, target: u64, memory: bool) -> Option<&str> {
        if target == 0 {
            return None;
        }
        if let Some(v) = self.variables.iter().find(|v| v.target == target) {
            return v.inspectable(memory).then_some(v.name.as_str());
        }
        let (w, child) = self.watch_row(self.paused_at()?, self.watch_version, target)?;
        if w.error || w.value.is_none() {
            return None;
        }
        match child {
            Some(c) => c
                .node
                .inspectable(memory)
                .then(|| c.evaluate_name().unwrap_or(&c.name)),
            None => w.node.inspectable(memory).then_some(w.expression.as_str()),
        }
    }

    pub fn copy_input(
        &self,
        at: PausedAt,
        watch_version: Option<u64>,
        key: u64,
    ) -> Option<CopyInput<'_>> {
        if let Some(version) = watch_version {
            let (w, child) = self.watch_row(at, version, key)?;
            if let Some(c) = child {
                if c.node.lazy || c.node.loading {
                    return None;
                }
                return Some(CopyInput {
                    expression: c.evaluate_name(),
                    original: c.original_value(),
                });
            }
            if w.node.lazy
                || w.node.loading
                || w.error
                || w.value.is_none()
                || w.expression.trim().is_empty()
                || w.expression.contains('\0')
            {
                return None;
            }
            Some(CopyInput {
                expression: Some(&w.expression),
                original: w.original_value(),
            })
        } else {
            let v = self.variable_row(at, key)?;
            (v.target != 0 && !v.tree.lazy).then_some(CopyInput {
                expression: v.tree.expression.as_deref(),
                original: v.original_value(),
            })
        }
    }
    pub fn watch_child(&self, version: u64, key: u64) -> Option<&WatchChild> {
        if version != self.watch_version || key == 0 {
            return None;
        }
        self.watches
            .iter()
            .flat_map(|w| &w.children)
            .find(|v| v.node.key == key)
    }

    pub fn watch_child_writable(&self, v: &WatchChild) -> bool {
        self.supports_set_expression
            && v.node.key != 0
            && !v.read_only
            && !v.node.lazy
            && !v.node.loading
            && v.evaluate_name().is_some()
    }

    pub fn watch_row(
        &self,
        at: PausedAt,
        version: u64,
        key: u64,
    ) -> Option<(&Watch, Option<&WatchChild>)> {
        if version != self.watch_version
            || key == 0
            || at.frame.is_none()
            || self.paused_at() != Some(at)
            || self.motion_pending
            || self.run_target.is_some()
            || self.value_pending()
        {
            return None;
        }
        self.watches.iter().find_map(|w| {
            if w.node.key == key {
                Some((w, None))
            } else {
                w.children
                    .iter()
                    .find(|c| c.node.key == key)
                    .map(|c| (w, Some(c)))
            }
        })
    }
    pub fn variable_row(&self, at: PausedAt, key: u64) -> Option<&Variable> {
        if key == 0
            || at.frame.is_none()
            || self.paused_at() != Some(at)
            || self.motion_pending
            || self.value_pending()
            || self.run_target.is_some()
        {
            return None;
        }
        self.variables.iter().find(|v| v.tree.key == key)
    }

    pub fn variable_index(&self, at: PausedAt, key: u64, action: VariableAction) -> Option<usize> {
        if at.frame.is_none()
            || self.paused_at() != Some(at)
            || self.motion_pending
            || self.value_pending()
            || self.run_target.is_some()
        {
            return None;
        }
        self.variables
            .iter()
            .position(|v| v.tree.key == key && v.allows(action))
    }
    pub fn stack_key(&self) -> Option<StackKey> {
        Some(StackKey {
            at: self.paused_at()?,
            epoch: self.stack.epoch,
        })
    }

    pub fn can_stack(&self, key: StackKey, action: StackAction) -> bool {
        if self.stack_key() != Some(key)
            || self.motion_pending
            || self.value_pending()
            || self.run_target.is_some()
        {
            return false;
        }
        match action {
            StackAction::More(start) => {
                self.stack.more && !self.stack.pending && self.frames.len() == start
            }
            StackAction::Frame(id) => self.frames.iter().any(|f| f.id == id && !f.is_label),
            StackAction::Thread(id) => self.threads.iter().any(|t| t.0 == id),
        }
    }
    pub fn variable_writable(&self, v: &Variable) -> bool {
        v.target != 0
            && !v.tree.lazy
            && !v.read_only
            && ((v.has_parent && self.supports_set_variable && !v.name.is_empty())
                || (v.has_evaluate_name && self.supports_set_expression))
    }
    pub fn value_pending(&self) -> bool {
        self.value_write
            .as_ref()
            .is_some_and(|w| w.result.is_none())
    }
    pub fn can_set_value(&self, target: &ValueTarget) -> bool {
        if self.paused_at().and_then(|at| at.frame).is_none()
            || self.motion_pending
            || self.run_target.is_some()
            || self.value_pending()
        {
            return false;
        }
        match target {
            ValueTarget::WatchChild { version, key } => self
                .watch_child(*version, *key)
                .is_some_and(|v| self.watch_child_writable(v)),
            ValueTarget::Variable(id) => self
                .variables
                .iter()
                .any(|v| v.target == *id && self.variable_writable(v)),
            ValueTarget::Watch {
                version,
                id,
                expression,
            } => {
                self.supports_set_expression
                    && *version == self.watch_version
                    && !expression.trim().is_empty()
                    && self.watches.iter().any(|v| {
                        v.id == *id
                            && v.expression == *expression
                            && v.value.is_some()
                            && !v.error
                            && !v.read_only
                            && !v.node.lazy
                    })
            }
        }
    }
    pub fn paused_at(&self) -> Option<PausedAt> {
        if self.phase != Phase::Paused || self.restart_pending {
            return None;
        }
        Some(PausedAt {
            stop_id: self.stop_id,
            thread: self.thread?,
            frame: self.frame,
        })
    }
    pub fn can_restart_frame(&self) -> bool {
        self.supports_restart_frame
            && self.frame.is_some_and(|id| {
                self.frames
                    .iter()
                    .any(|f| f.id == id && f.can_restart != Some(false))
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessLine {
    pub stderr: bool,
    pub text: String,
}
