//! Run and Debug. The worker owns the session, the sidebar owns only display
//! state (expanded sections and console history visibility).
use super::*;
use crate::dap::{Control, Phase, PointOptions, PointSettings, Points, Snapshot, Variable, Watch};
use crate::product_icon_ui::{Icons as DebugIcons, picture, symbol};
use std::path::{Path, PathBuf};
#[path = "debug_inspector_ui.rs"]
mod inspect;
#[path = "debug_motion_ui.rs"]
mod motion;
#[path = "debug_runtime_ui.rs"]
mod runtime;
#[path = "debug_scripts_ui.rs"]
mod scripts;
#[path = "debug_stack_ui.rs"]
mod stack;
#[path = "debug_variables_ui.rs"]
mod variables;
#[path = "debug_watch_ui.rs"]
mod watch;
#[path = "debug_write_ui.rs"]
mod write;

// Only the glyph reacts to a theme change. The controls keep their identity,
// focus and the exact session/point that was used to build their actions.
fn debug_picture<W: Widget>(
    icons: DebugIcons,
    id: &'static str,
    side: f64,
    enabled: bool,
    fallback: impl Fn() -> W + 'static,
) -> impl Widget {
    picture(
        icons,
        id,
        side,
        move |style| style.debug.get(id, enabled).unwrap_or(style.foreground),
        fallback,
    )
}

fn debug_symbol(icons: DebugIcons, id: &'static str, label: &'static str) -> impl Widget {
    debug_picture(icons, id, 15., true, move || {
        text().selectable(false).content(label)
    })
}

#[derive(Clone, Copy)]
enum PointKind {
    Source,
    Conditional,
    Log,
    Function,
    Data,
}

impl PointKind {
    fn icon(self, status: &str) -> &'static str {
        let variants = match self {
            Self::Source => [
                "debug-breakpoint",
                "debug-breakpoint-disabled",
                "debug-breakpoint-unverified",
            ],
            Self::Conditional => [
                "debug-breakpoint-conditional",
                "debug-breakpoint-conditional-disabled",
                "debug-breakpoint-conditional-unverified",
            ],
            Self::Log => [
                "debug-breakpoint-log",
                "debug-breakpoint-log-disabled",
                "debug-breakpoint-log-unverified",
            ],
            Self::Function => [
                "debug-breakpoint-function",
                "debug-breakpoint-function-disabled",
                "debug-breakpoint-function-unverified",
            ],
            Self::Data => [
                "debug-breakpoint-data",
                "debug-breakpoint-data-disabled",
                "debug-breakpoint-data-unverified",
            ],
        };
        match status {
            "Disabled" | "Muted" => variants[1],
            "Unverified" => variants[2],
            "Pending" => "debug-breakpoint-pending",
            "Unsupported" => "debug-breakpoint-unsupported",
            "Off" => "debug-hint",
            _ => variants[0],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Point {
    session: u64,
    path: PathBuf,
    label: String,
    line: usize,
    column: Option<usize>,
    options: PointOptions,
    muted: bool,
    pending: bool,
    trigger: Option<Trigger>,
    detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Trigger {
    source: Option<(PathBuf, usize, Option<usize>)>,
    activated: bool,
}

impl Trigger {
    fn status(&self, disabled: bool, muted: bool) -> &'static str {
        if disabled {
            "Disabled"
        } else if muted {
            "Muted"
        } else if self.source.is_none() {
            "Missing"
        } else if self.activated {
            "Triggered"
        } else {
            "Waiting"
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FunctionRow {
    name: String,
    enabled: bool,
    status: &'static str,
    detail: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct PointControls {
    muted: bool,
    any_enabled: bool,
    any_disabled: bool,
}

fn function_rows(
    points: &[devet_storage::FunctionBreakpoint],
    state: &Snapshot,
) -> Vec<FunctionRow> {
    points
        .iter()
        .map(|point| {
            let status = if !point.enabled {
                "Disabled"
            } else if state.breakpoints_muted {
                "Muted"
            } else if !live(&state.phase) {
                "Enabled"
            } else if state.phase == Phase::Starting {
                "Pending"
            } else if !state.supports_functions {
                "Unsupported"
            } else if state.verified_functions.contains(&point.name) {
                "Verified"
            } else {
                "Unverified"
            };
            let mut detail = vec![];
            if !point.condition.is_empty() {
                detail.push(format!("if {}", point.condition));
            }
            if !point.hit_condition.is_empty() {
                detail.push(format!("hits {}", point.hit_condition));
            }
            FunctionRow {
                name: point.name.clone(),
                enabled: point.enabled,
                status,
                detail: detail.join("  ·  "),
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
pub struct DebugUi {
    icons: DebugIcons,
    pub(crate) console: console_ui::ConsoleUi,
    phase: Cage<Phase>,
    motion: motion::Controls,
    point_controls: Cage<PointControls>,
    target: Cage<String>,
    info: Cage<String>,
    threads: Cage<Vec<stack::Thread>>,
    frames: Cage<Vec<stack::FrameRow>>,
    stack: stack::Stack,
    scripts: scripts::Panel,
    variables: variables::Panel,
    watches: Cage<Vec<(Watch, write::Edit)>>,
    watch_tree: watch::Tree,
    writes: write::Controls,
    points: Cage<Vec<Point>>,
    functions: Cage<Vec<FunctionRow>>,
    data: runtime::Rows<crate::dap::DataBreakpoint>,
    inspector: inspect::Inspector,
    runtime: runtime::Runtime,
    output: Cage<Vec<String>>,
    sections: [Cage<bool>; 8],
    history: Cage<bool>,
}

fn live(phase: &Phase) -> bool {
    matches!(phase, Phase::Starting | Phase::Running | Phase::Paused)
}

fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn point_rows(
    points: &Points,
    settings: &PointSettings,
    state: &Snapshot,
    root: &Path,
) -> Vec<Point> {
    // Only current, uniquely identified source locations can be opened.
    // Resolve IDs once, independent of file ordering or line relocation.
    let mut sources = std::collections::BTreeMap::new();
    for (path, line, column, options) in settings.positions(points) {
        if let Some(o) = options
            && o.point_id != 0
        {
            sources
                .entry(o.point_id)
                .and_modify(|source| *source = None)
                .or_insert(Some((path, line, column)));
        }
    }
    let mut rows = vec![];
    for (path, line, column, options) in settings.positions(points) {
        let label = relative(path, root);
        let verified = match column {
            Some(c) => state
                .verified_inline
                .get(path)
                .is_some_and(|v| v.contains(&(line, c))),
            None => state
                .verified
                .get(path)
                .or_else(|| {
                    #[cfg(windows)]
                    if let Some((_, rows)) = state
                        .verified
                        .iter()
                        .find(|(p, _)| p.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                    {
                        return Some(rows);
                    }
                    None
                })
                .is_some_and(|v| v.contains(&line)),
        };
        let mut details = vec![];
        let options = options.cloned().unwrap_or_default();
        let trigger = options.triggered_by.map(|by| {
            let source = sources
                .get(&by)
                .copied()
                .flatten()
                .filter(|_| by != options.point_id)
                .map(|(path, line, c)| (path.clone(), line, c));
            // The same dependent may have been reassigned while the old
            // activation snapshot was still in flight.
            let activated = live(&state.phase)
                && source.is_some()
                && sources.get(&options.point_id).is_some_and(Option::is_some)
                && state.triggered.get(&options.point_id) == Some(&by);
            Trigger { source, activated }
        });
        if trigger.is_none() {
            if options.disabled {
                details.push("Disabled".into());
            } else if state.breakpoints_muted {
                details.push("Muted".into());
            }
        }
        for (key, value) in [
            ("if", &options.condition),
            ("hits", &options.hit_condition),
            ("log", &options.log_message),
        ] {
            if !value.is_empty() {
                details.push(format!("{key} {value}"));
            }
        }
        rows.push(Point {
            session: state.session_id,
            path: path.clone(),
            label,
            line,
            column,
            muted: state.breakpoints_muted,
            pending: !options.disabled
                && !state.breakpoints_muted
                && live(&state.phase)
                && trigger.as_ref().is_none_or(|t| t.activated)
                && !verified,
            trigger,
            detail: details.join("  ·  "),
            options,
        });
    }
    rows.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
    rows
}

fn position_suffix(line: usize, column: Option<usize>) -> String {
    column.map_or_else(|| line.to_string(), |c| format!("{line}:{c}"))
}

fn command(bus: &Bus, cmd: &'static str, name: &'static str) -> sapid::Button {
    let bus = bus.clone();
    sapid::button()
        .unstyled()
        .name(name)
        .on_press(move || bus.send(Action::Cmd(cmd.to_owned())))
}

fn chevron(expanded: bool) -> &'static str {
    glyph(if expanded { "down" } else { "collapsed" })
}

fn list<T: Clone + 'static>(
    expanded: Cage<bool>,
    title: &'static str,
    rows: Cage<Vec<T>>,
    empty: &'static str,
    body: impl Widget,
    actions: impl Widget,
) -> impl Widget {
    list_with_scroll(expanded, title, rows, empty, body, actions, None)
}

fn list_with_scroll<T: Clone + 'static>(
    expanded: Cage<bool>,
    title: &'static str,
    rows: Cage<Vec<T>>,
    empty: &'static str,
    body: impl Widget,
    actions: impl Widget,
    node: Option<Node>,
) -> impl Widget {
    let mut scroller =
        view().class(expanded.map(|v| if *v { "dbg-body" } else { "hidden" }.to_owned()));
    if let Some(node) = node {
        scroller = scroller.node_ref(node);
    }
    view().class("dbg-section").fill((
        view().class("dbg-heading").fill((
            sapid::button()
                .unstyled()
                .class("dbg-collapse")
                .name(title)
                .on_press(move || expanded.revise(|v| *v = !*v))
                .fill((
                    text()
                        .class("dbg-disclosure")
                        .content(expanded.map(|v| chevron(*v).to_owned())),
                    text().class("dbg-section-title").content(title),
                    text()
                        .class("dbg-count")
                        .content(rows.map(|v| v.len().to_string())),
                )),
            actions,
        )),
        scroller.fill((
            text()
                .class(rows.map(move |v| {
                    if v.is_empty() && !empty.is_empty() {
                        "dbg-empty"
                    } else {
                        "hidden"
                    }
                    .to_owned()
                }))
                .content(empty),
            body,
        )),
    ))
}

fn trigger_link(
    trigger: Trigger,
    disabled: bool,
    muted: bool,
    send: impl Fn(Action) + 'static,
) -> sapid::Button {
    let status = trigger.status(disabled, muted);
    let button = sapid::button()
        .unstyled()
        .class(format!("dbg-trigger dbg-trigger-{status}"));
    let Some((path, line, column)) = trigger.source else {
        return button
            .enabled(false)
            .name(format!("{status} · Trigger breakpoint unavailable"))
            .fill((
                text()
                    .selectable(false)
                    .class("dbg-trigger-state")
                    .content(status),
                text()
                    .selectable(false)
                    .class("dbg-trigger-file")
                    .content("Unknown trigger"),
            ));
    };
    let file = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .replace(char::is_control, "�");
    let location = position_suffix(line, column);
    let full = path.to_string_lossy().replace(char::is_control, "�");
    button
        .name(format!("{status} · Open trigger at {full}:{location}"))
        .on_press(move || {
            send(Action::Open(
                path.clone(),
                Some((line, column.unwrap_or(1))),
            ))
        })
        .fill((
            text()
                .selectable(false)
                .class("dbg-trigger-state")
                .content(status),
            text()
                .selectable(false)
                .class("dbg-trigger-file")
                .content(file),
            text()
                .selectable(false)
                .class("dbg-trigger-line")
                .content(format!(":{location}")),
        ))
}

fn breakpoints(
    icons: DebugIcons,
    rows: Cage<Vec<Point>>,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    each(rows).key(Clone::clone).seed(move |point| {
        let open = send.clone();
        let path = point.path.clone();
        let location = position_suffix(point.line, point.column);
        let position = format!("{}:{}", point.label, location);
        let disabled = point.options.disabled;
        let log = !point.options.log_message.is_empty();
        let waiting = point.trigger.as_ref().is_some_and(|t| !t.activated);
        let status = if disabled {
            "Disabled breakpoint"
        } else if point.muted {
            "Muted breakpoint"
        } else if point.trigger.as_ref().is_some_and(|t| t.source.is_none()) {
            "Missing trigger for breakpoint"
        } else if waiting {
            "Waiting breakpoint"
        } else if point.pending {
            "Unverified breakpoint"
        } else {
            "Breakpoint"
        };
        let kind = if log {
            PointKind::Log
        } else if point.trigger.is_some()
            || !point.options.condition.is_empty()
            || !point.options.hit_condition.is_empty()
        {
            PointKind::Conditional
        } else {
            PointKind::Source
        };
        let glyph = kind.icon(if disabled || point.muted {
            "Disabled"
        } else if waiting {
            "Pending"
        } else if point.pending {
            "Unverified"
        } else {
            "Enabled"
        });
        let marker = if disabled {
            "⊖"
        } else if point.pending || waiting {
            "○"
        } else if log {
            "◆"
        } else if matches!(kind, PointKind::Conditional) {
            "◉"
        } else {
            "●"
        };
        // Both mutations carry the options and session shown by this row.
        // A stale remove must never recreate a breakpoint at the same line.
        let mutation = |verb: &str, enabled| {
            let action = if let Some(c) = point.column {
                Action::InlinePoint(
                    point.session,
                    point.path.clone(),
                    point.line,
                    c,
                    point.options.clone(),
                    enabled,
                )
            } else {
                Action::SourcePoint(
                    point.session,
                    point.path.clone(),
                    point.line,
                    point.options.clone(),
                    enabled,
                )
            };
            let send = send.clone();
            sapid::button()
                .unstyled()
                .name(format!("{verb} breakpoint at {position}"))
                .on_press(move || send(action.clone()))
        };
        let toggle = mutation(if disabled { "Enable" } else { "Disable" }, Some(disabled))
            .class(if disabled {
                "dbg-point-toggle dbg-disabled"
            } else if point.muted {
                "dbg-point-toggle dbg-muted"
            } else if waiting {
                "dbg-point-toggle dbg-waiting"
            } else if log {
                "dbg-point-toggle dbg-logpoint"
            } else {
                "dbg-point-toggle"
            })
            .pressed(!disabled)
            .fill(debug_symbol(icons, glyph, marker));
        let remove = mutation("Remove", None)
            .class("dbg-remove")
            .fill(symbol(icons, "close", "×"));
        let row = view().class("dbg-point-row dbg-source").fill((
            toggle,
            sapid::button()
                .unstyled()
                .class("dbg-point-link")
                .name(if point.detail.is_empty() || disabled || point.muted {
                    format!("{status} at {position}")
                } else {
                    format!("{status} at {position} {}", point.detail)
                })
                .on_press(move || {
                    open(Action::Open(
                        path.clone(),
                        Some((point.line, point.column.unwrap_or(1))),
                    ))
                })
                .fill((
                    text()
                        .selectable(false)
                        .class("dbg-location-name")
                        .content(point.label),
                    text()
                        .selectable(false)
                        .class("dbg-detail")
                        .content(location),
                )),
            remove,
        ));
        let mut block = view().class("dbg-point").fill(row);
        if let Some(trigger) = point.trigger {
            block = block.fill(view().class("dbg-trigger-row").fill(trigger_link(
                trigger,
                disabled,
                point.muted,
                send.clone(),
            )));
        }
        if !point.detail.is_empty() {
            block = block.fill(
                text()
                    .class(if disabled {
                        "dbg-condition dbg-disabled"
                    } else if point.muted {
                        "dbg-condition dbg-muted"
                    } else {
                        "dbg-condition"
                    })
                    .selectable(true)
                    .content(point.detail),
            );
        }
        block
    })
}

fn function_breakpoints(icons: DebugIcons, bus: &Bus, rows: Cage<Vec<FunctionRow>>) -> impl Widget {
    let bus = bus.clone();
    each(rows).key(Clone::clone).seed(move |p| {
        let action = |cmd: &str, title: &str| {
            let bus = bus.clone();
            let cmd = format!("{cmd}:{}", p.name);
            sapid::button()
                .unstyled()
                .name(format!("{title} {}", p.name))
                .on_press(move || bus.send(Action::Cmd(cmd.clone())))
        };
        let toggle = if p.enabled { "Disable" } else { "Enable" };
        let row = view()
            .class(format!("dbg-point-row dbg-fn-{}", p.status))
            .fill((
                action("debugFunctionToggle", toggle)
                    .class("dbg-fn-toggle")
                    .fill(debug_symbol(
                        icons,
                        PointKind::Function.icon(p.status),
                        if p.enabled { "☑" } else { "☐" },
                    )),
                action("debugFunctionActions", "Edit breakpoint for")
                    .class("dbg-point-link")
                    .fill((
                        text().class("dbg-location-name").content(p.name.clone()),
                        text().class("dbg-fn-status").content(p.status),
                    )),
                action("debugFunctionRemove", "Remove breakpoint for")
                    .class("dbg-remove")
                    .fill(symbol(icons, "close", "×")),
            ));
        let mut block = view().class("dbg-point").fill(row);
        if !p.detail.is_empty() {
            block = block.fill(
                text()
                    .class("dbg-condition")
                    .selectable(true)
                    .content(p.detail),
            );
        }
        block
    })
}

impl DebugUi {
    #[cfg(test)]
    pub fn new(s: &Scope) -> Self {
        Self::with_icons(s, s.cage(Default::default()))
    }

    pub fn with_icons(s: &Scope, icons: DebugIcons) -> Self {
        let watches = s.cage(vec![]);
        let frames = s.cage(vec![]);
        Self {
            icons,
            console: console_ui::ConsoleUi::with_icons(s, icons),
            phase: s.cage(Phase::Idle),
            motion: motion::Controls::with_icons(s, icons),
            point_controls: s.cage(PointControls::default()),
            target: s.cage("Choose executable".into()),
            info: s.cage(String::new()),
            threads: s.cage(vec![]),
            frames,
            stack: stack::Stack::new(s, frames),
            scripts: scripts::Panel::with_icons(s, icons),
            variables: variables::Panel::new(s),
            watches,
            watch_tree: watch::Tree::new(s, watches, icons),
            writes: write::Controls::new(s),
            points: s.cage(vec![]),
            functions: s.cage(vec![]),
            data: s.cage(vec![]),
            inspector: inspect::Inspector::new(s),
            runtime: runtime::Runtime::new(s),
            output: s.cage(vec![]),
            sections: std::array::from_fn(|_| s.cage(true)),
            history: s.cage(false),
        }
    }

    fn toolbar(self, bus: &Bus) -> impl Widget {
        let motion = bus.clone();
        view()
            .class(
                self.phase
                    .map(|phase| format!("dbg-controls dbg-{phase:?}")),
            )
            .fill((
                view().class("sidehead").fill((
                    text().class("heading").content("Run and Debug"),
                    command(bus, "launchProfiles", "Select Launch Profile")
                        .class("dbg-clear")
                        .enabled(self.phase.map(|phase| !live(phase)))
                        .fill(symbol(self.icons, "debug-configure", "Profiles…")),
                    text()
                        .class("dbg-phase")
                        .content(self.phase.map(|phase| format!("{phase:?}"))),
                )),
                view().class("dbg-program").fill((
                    command(bus, "debugChoose", "Choose Executable")
                        .class("dbg-target")
                        .enabled(self.phase.map(|phase| !live(phase)))
                        .fill((
                            text().class("dbg-target-name").content(self.target),
                            text().class("dbg-target-more").content("…"),
                        )),
                    command(bus, "debugPickProcess", "Select a Process to Attach")
                        .class("dbg-attach")
                        .enabled(self.phase.map(|phase| !live(phase)))
                        .fill(symbol(self.icons, "debug-connected", "Attach…")),
                )),
                self.motion.toolbar(move |action| motion.send(action)),
            ))
    }

    fn source_section(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let state = self.point_controls;
        let button = |command: &'static str, title: &'static str, label: &'static str| {
            let send = send.clone();
            let control = sapid::button()
                .unstyled()
                .class("dbg-clear")
                .name(title)
                .on_press(move || send(Action::Cmd(command.into())));
            match command {
                "debugClear" => control.fill(symbol(self.icons, "breakpoints-remove-all", label)),
                "debugCondition" => control.fill(debug_symbol(
                    self.icons,
                    "debug-breakpoint-conditional",
                    label,
                )),
                "debugLogPoint" => {
                    control.fill(debug_symbol(self.icons, "debug-breakpoint-log", label))
                }
                _ => control.label(label),
            }
        };
        let mute = send.clone();
        let activation = sapid::button()
            .unstyled()
            .on_press(move || mute(Action::Cmd("debugMute".into())))
            .name(state.map(|s| {
                if s.muted {
                    "Activate Breakpoints"
                } else {
                    "Deactivate Breakpoints"
                }
                .to_owned()
            }))
            .fill(debug_picture(
                self.icons,
                "breakpoints-activate",
                15.,
                true,
                move || {
                    text().content(state.map(|s| {
                        if s.muted {
                            "Muted · Activate"
                        } else {
                            "Deactivate"
                        }
                        .to_owned()
                    }))
                },
            ))
            .class(state.map(|s| {
                if s.muted {
                    "dbg-clear dbg-mute muted"
                } else {
                    "dbg-clear dbg-mute"
                }
                .to_owned()
            }));
        let bulk = view().class("dbg-tools dbg-points-bulk").fill((
            button("debugEnableAll", "Enable All Breakpoints", "Enable All")
                .enabled(state.map(|s| s.any_disabled || (s.any_enabled && s.muted))),
            button("debugDisableAll", "Disable All Breakpoints", "Disable All")
                .enabled(state.map(|s| s.any_enabled)),
            button("debugClear", "Clear All Breakpoints", "Clear")
                .class("dbg-clear dbg-points-clear")
                .enabled(state.map(|s| s.any_enabled || s.any_disabled)),
        ));
        let edit = view().class("dbg-tools dbg-points-edit").fill((
            button("debugCondition", "Edit Condition at Cursor", "Condition…"),
            button("debugHitCount", "Edit Hit Count at Cursor", "Hit count…"),
            button("debugLogPoint", "Edit Log Message at Cursor", "Log…"),
        ));
        list(
            self.sections[4],
            "Breakpoints",
            self.points,
            "Press F9 or click the gutter",
            view().class("dbg-point-list").fill((
                bulk,
                edit,
                breakpoints(self.icons, self.points, send),
            )),
            activation,
        )
    }

    pub fn sidebar(self, bus: &Bus) -> impl Widget {
        let [_, _, _, _, _, output, functions, data] = self.sections;
        let stack = bus.clone();
        let scripts = bus.clone();
        let threads = bus.clone();
        let watch_action = bus.clone();
        let var_action = bus.clone();
        let inspect_action = bus.clone();
        let toggle = sapid::button()
            .unstyled()
            .class("dbg-log-toggle")
            .name("Toggle recent or all sidebar output")
            .label(
                self.history
                    .map(|all| if *all { "Last 8" } else { "All" }.to_owned()),
            )
            .enabled(self.output.map(|v| v.len() > 8))
            .on_press(move || self.history.revise(|v| *v = !*v));
        let log = text()
            .class("dbg-log")
            .selectable(true)
            .content_fn(move || {
                let all = self.history.get();
                self.output.with(|lines| {
                    let first = if all {
                        0
                    } else {
                        lines.len().saturating_sub(8)
                    };
                    lines[first..].join("\n")
                })
            });
        let source = bus.clone();
        view().class("dbg-pane").fill((
            self.toolbar(bus),
            self.runtime.exception_widget(),
            view().class("dbg-scroll").fill((
                text()
                    .class(
                        self.info
                            .map(|s| if s.is_empty() { "hidden" } else { "dbg-info" }.to_owned()),
                    )
                    .content(self.info),
                self.watch_section(move |a| watch_action.send(a)),
                self.thread_section(move |a| threads.send(a)),
                self.stack_section(move |a| stack.send(a)),
                self.scripts.widget(move |a| scripts.send(a)),
                self.variable_section(
                    move |a| var_action.send(a),
                    move |v, memory| {
                        inspect::variable_button(self.icons, &inspect_action, v, memory)
                    },
                ),
                list(
                    data,
                    "Data Breakpoints",
                    self.data,
                    "Pause and choose a variable",
                    inspect::data_rows(self.icons, bus, self.data),
                    view().class("dbg-tools").fill((
                        command(bus, "debugDataBreak", "Add Data Breakpoint")
                            .class("dbg-clear dbg-fn-add")
                            .fill(symbol(
                                self.icons,
                                "watch-expressions-add-data-breakpoint",
                                "+",
                            )),
                        command(bus, "debugDataClear", "Clear Data Breakpoints")
                            .class("dbg-clear")
                            .fill(symbol(self.icons, "breakpoints-remove-all", "Clear"))
                            .enabled(self.data.map(|rows| !rows.is_empty())),
                    )),
                ),
                self.runtime.breakpoints(bus, self.icons),
                list(
                    output,
                    "Debug Console",
                    self.output,
                    "No output yet",
                    log,
                    view().class("dbg-tools dbg-console-tools").fill((
                        command(bus, "debugConsole", "Evaluate Expression in Selected Frame")
                            .class("dbg-clear")
                            .enabled(self.phase.map(|p| *p == Phase::Paused))
                            .fill(symbol(self.icons, "debug-console-evaluation-input", "Eval")),
                        toggle,
                        command(
                            bus,
                            "debugConsoleShow",
                            "Show Debug Console Panel (Ctrl+Alt+Y)",
                        )
                        .class("dbg-clear dbg-console-open")
                        .fill(symbol(
                            self.icons,
                            "debug-console-view-icon",
                            "↗",
                        )),
                    )),
                ),
                list(
                    functions,
                    "Function Breakpoints",
                    self.functions,
                    "Add a function name to stop on entry",
                    function_breakpoints(self.icons, bus, self.functions),
                    view().class("dbg-tools").fill((
                        command(bus, "debugAddFunction", "Add Function Breakpoint")
                            .class("dbg-clear dbg-fn-add")
                            .fill(symbol(
                                self.icons,
                                "watch-expressions-add-function-breakpoint",
                                "+",
                            )),
                        command(bus, "debugFunctions", "Manage Function Breakpoints")
                            .class("dbg-clear")
                            .fill(symbol(self.icons, "toolbar-more", "…")),
                    )),
                ),
                self.source_section(move |action| source.send(action)),
            )),
        ))
    }

    pub fn show_watches(self) {
        set(self.sections[0], true);
    }

    pub fn show_stack(self) {
        set(self.sections[2], true);
    }

    pub fn show_scripts(self) {
        self.scripts.show();
    }

    pub fn show_console(self) {
        set(self.sections[5], true);
        set(self.history, false);
    }

    pub fn show_functions(self) {
        set(self.sections[6], true);
    }

    pub fn show_data(self) {
        set(self.sections[7], true);
    }

    pub fn show_instructions(self) {
        set(self.runtime.instructions_open, true);
    }

    pub fn show_exception(self) {
        set(self.runtime.exception_open, true);
    }

    pub fn update(
        self,
        state: &Snapshot,
        points: &Points,
        settings: &PointSettings,
        functions: &[devet_storage::FunctionBreakpoint],
        root: &Path,
        target: &str,
    ) {
        set(self.phase, state.phase.clone());
        self.motion.update(state);
        self.writes.update(state);
        self.scripts.update(state, root);
        self.watch_tree.update(state);
        let rows = point_rows(points, settings, state, root);
        let mut controls = PointControls {
            muted: state.breakpoints_muted,
            ..Default::default()
        };
        for enabled in rows
            .iter()
            .map(|p| !p.options.disabled)
            .chain(functions.iter().map(|p| p.enabled))
            .chain(state.data_breakpoints.iter().map(|p| !p.disabled))
            .chain(state.instruction_breakpoints.iter().map(|p| !p.disabled))
        {
            controls.any_enabled |= enabled;
            controls.any_disabled |= !enabled;
        }
        set(self.point_controls, controls);
        set(self.points, rows);
        self.runtime.update(state);
        set(
            self.data,
            state
                .data_breakpoints
                .iter()
                .map(|p| {
                    (
                        p.clone(),
                        runtime::status(state, p.disabled, p.verified, &p.message),
                    )
                })
                .collect(),
        );
        set(self.functions, function_rows(functions, state));
        let target = if target.is_empty() {
            "Choose executable"
        } else {
            target
        };
        set(self.target, target.to_owned());
        set(self.info, state.info.clone());
        self.update_stack(state, root);
        self.variables.update(state);
        set(self.output, state.output.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(app: &glory::App, name: &str) -> NodeId {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return id;
            }
            stack.extend_from_slice(&node.children);
        }
        panic!("missing {name}")
    }

    #[test]
    fn breakpoint_products_distinguish_registered_families_and_states() {
        use devet_config::theme::extensions::product::registered;
        let mut distinct = std::collections::HashSet::new();
        for kind in [
            PointKind::Source,
            PointKind::Conditional,
            PointKind::Log,
            PointKind::Function,
            PointKind::Data,
        ] {
            for status in ["Verified", "Disabled", "Unverified"] {
                let id = kind.icon(status);
                assert!(registered(id), "{id}");
                assert!(distinct.insert(id), "{id}");
            }
            assert_eq!(kind.icon("Muted"), kind.icon("Disabled"));
            assert_eq!(kind.icon("Enabled"), kind.icon("Verified"));
            assert_eq!(kind.icon("Pending"), "debug-breakpoint-pending");
            assert_eq!(kind.icon("Unsupported"), "debug-breakpoint-unsupported");
        }
    }

    #[test]
    fn source_controls_address_the_rendered_point_without_moving_the_caret() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        app.mount(ui.source_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let root = Path::new("project");
        let path = root.join("main.rs");
        let points = Points::from([(path.clone(), vec![2, 7])]);
        let options = PointOptions {
            disabled: true,
            condition: "i > 10".into(),
            hit_condition: "2".into(),
            log_message: "{i}".into(),
            ..Default::default()
        };
        let settings = PointSettings::from([(
            path.clone(),
            std::collections::BTreeMap::from([(7, options.clone())]),
        )]);
        let mut state = Snapshot {
            session_id: 31,
            ..Default::default()
        };
        ui.update(&state, &points, &settings, &[], root, "");
        app.flush().unwrap();
        if let Some(font) = std::env::var_os("DEVET_TEST_ICON_WOFF2") {
            use devet_config::theme::extensions::product::{Glyph, ProductTheme};
            let toggle = named(&app, "Enable breakpoint at main.rs:7");
            let mut theme = ProductTheme::default();
            theme.fonts.push(vec![std::fs::read(font).unwrap().into()]);
            theme.definitions.insert(
                "debug-breakpoint-log-disabled".into(),
                Glyph {
                    font: 0,
                    character: '\u{eaa4}',
                },
            );
            set(
                ui.icons,
                crate::product_icon_ui::Style {
                    theme: Some(std::sync::Arc::new(theme)),
                    ..Default::default()
                },
            );
            app.flush().unwrap();
            assert_eq!(named(&app, "Enable breakpoint at main.rs:7"), toggle);
            let tree = app.tree();
            let mut pending = vec![toggle];
            let mut count = 0;
            while let Some(id) = pending.pop() {
                let node = tree.node(id).unwrap();
                if node
                    .descriptor
                    .view()
                    .classes
                    .iter()
                    .any(|c| c == "pi-debug-breakpoint-log-disabled")
                {
                    count += 1;
                }
                pending.extend_from_slice(&node.children);
            }
            assert_eq!(count, 1);
        }
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        press("Disable breakpoint at main.rs:2");
        press("Breakpoint at main.rs:2");
        press("Enable breakpoint at main.rs:7");
        press("Remove breakpoint at main.rs:7");
        press("Enable All Breakpoints");
        press("Disable All Breakpoints");
        press("Clear All Breakpoints");
        press("Deactivate Breakpoints");
        let old = named(&app, "Enable breakpoint at main.rs:7");
        state.session_id += 1;
        state.breakpoints_muted = true;
        ui.update(&state, &points, &settings, &[], root, "");
        app.flush().unwrap();
        assert!(!app.dispatch(old, Event::Activate).unwrap());
        let rows = ui.points.get_untracked();
        assert_eq!(rows[0].detail, "Muted");
        assert!(!rows[0].options.disabled && !rows[0].pending);
        assert_eq!(rows[1].options, options);
        assert!(rows[1].detail.starts_with("Disabled"));
        press("Enable breakpoint at main.rs:7");
        press("Activate Breakpoints");
        assert!(
            events.get_untracked()
                == [
                    Action::SourcePoint(31, path.clone(), 2, PointOptions::default(), Some(false)),
                    Action::Open(path.clone(), Some((2, 1))),
                    Action::SourcePoint(31, path.clone(), 7, options.clone(), Some(true)),
                    Action::SourcePoint(31, path.clone(), 7, options.clone(), None),
                    Action::Cmd("debugEnableAll".into()),
                    Action::Cmd("debugDisableAll".into()),
                    Action::Cmd("debugClear".into()),
                    Action::Cmd("debugMute".into()),
                    Action::SourcePoint(32, path, 7, options, Some(true)),
                    Action::Cmd("debugMute".into()),
                ]
        );
    }

    #[test]
    fn batch_controls_include_data_and_instruction_points_but_not_exception_filters() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let mut state = Snapshot {
            phase: Phase::Running,
            breakpoints_muted: true,
            exception_filters: vec![crate::dap::ExceptionFilter {
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let update = |state: &Snapshot| {
            ui.update(
                state,
                &Points::new(),
                &PointSettings::new(),
                &[],
                Path::new("."),
                "",
            )
        };
        update(&state);
        let controls = ui.point_controls.get_untracked();
        assert!(!controls.any_enabled && !controls.any_disabled);
        state.data_breakpoints.push(crate::dap::DataBreakpoint {
            disabled: true,
            ..Default::default()
        });
        state
            .instruction_breakpoints
            .push(crate::dap::InstructionBreakpoint::default());
        update(&state);
        let controls = ui.point_controls.get_untracked();
        assert!(controls.any_enabled && controls.any_disabled);
        assert_eq!(ui.data.get_untracked()[0].1, "Disabled");
        state.data_breakpoints[0].disabled = false;
        update(&state);
        assert_eq!(ui.data.get_untracked()[0].1, "Muted");
        assert!(!ui.point_controls.get_untracked().any_disabled);
    }

    #[test]
    fn triggers_follow_the_source_id_and_the_live_dependency_pair() {
        let root = Path::new("project");
        let target = root.join("a").join("shared.rs");
        let parent = root.join("b").join("shared.rs");
        let mut points = Points::from([(target.clone(), vec![4]), (parent.clone(), vec![9])]);
        let mut settings = PointSettings::new();
        settings.lines.entry(target.clone()).or_default().insert(
            4,
            PointOptions {
                point_id: 12,
                triggered_by: Some(48),
                ..Default::default()
            },
        );
        settings.lines.entry(parent.clone()).or_default().insert(
            9,
            PointOptions {
                point_id: 48,
                ..Default::default()
            },
        );
        let mut state = Snapshot {
            phase: Phase::Paused,
            triggered: [(12, 40)].into(),
            ..Default::default()
        };
        let dependent = |points: &Points, settings: &PointSettings, state: &Snapshot| {
            point_rows(points, settings, state, root)
                .into_iter()
                .find(|p| p.path == target)
                .unwrap()
        };
        let waiting = dependent(&points, &settings, &state);
        assert!(!waiting.pending);
        let trigger = waiting.trigger.unwrap();
        assert_eq!(trigger.status(false, false), "Waiting");
        assert_eq!(trigger.source, Some((parent.clone(), 9, None)));
        state.triggered.insert(12, 48);
        let armed = dependent(&points, &settings, &state);
        assert!(armed.pending);
        let trigger = armed.trigger.unwrap();
        assert_eq!(trigger.status(false, false), "Triggered");
        assert_eq!(trigger.status(false, true), "Muted");
        assert_eq!(trigger.status(true, true), "Disabled");
        state.phase = Phase::Ended;
        assert!(
            !dependent(&points, &settings, &state)
                .trigger
                .unwrap()
                .activated
        );
        state.phase = Phase::Running;
        points.get_mut(&parent).unwrap().push(10);
        let rows = settings.lines.get_mut(&parent).unwrap();
        rows.insert(10, rows[&9].clone());
        let duplicate = dependent(&points, &settings, &state).trigger.unwrap();
        assert_eq!(duplicate.status(false, false), "Missing");
        assert!(!duplicate.activated);
        points.insert(parent.clone(), vec![10]);
        let moved = dependent(&points, &settings, &state).trigger.unwrap();
        assert_eq!(moved.source, Some((parent.clone(), 10, None)));
        points.remove(&parent);
        assert!(
            dependent(&points, &settings, &state)
                .trigger
                .unwrap()
                .source
                .is_none()
        );
    }

    #[test]
    fn muted_breakpoints_and_long_paths_fit_a_narrow_sidebar() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 520, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/debug.css")
        ));
        let app = win.app();
        let ui = DebugUi::new(app.scope());
        let root = Path::new("project");
        let file = "long_file_name_".repeat(10);
        let path = root.join(&file);
        let events = app.scope().cage(Vec::new());
        ui.update(
            &Snapshot {
                breakpoints_muted: true,
                ..Default::default()
            },
            &Points::from([(path.clone(), vec![12345, 15000])]),
            &PointSettings::from([(
                path.clone(),
                [
                    (
                        12345,
                        PointOptions {
                            point_id: 82,
                            ..Default::default()
                        },
                    ),
                    (
                        15000,
                        PointOptions {
                            point_id: 38,
                            triggered_by: Some(82),
                            ..Default::default()
                        },
                    ),
                ]
                .into(),
            )]),
            &[],
            root,
            "",
        );
        win.mount(
            view().class("workbench debugging").fill(
                view()
                    .class("sidebar")
                    .fill(ui.source_section(move |a| events.revise(|v| v.push(a)))),
            ),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let measure = |node| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(node), move |reply| {
                    if let Ok(QueryValue::Bounds(r)) = reply {
                        tx.send(r).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let disable = format!("Disable breakpoint at {file}:12345");
        let location = format!("Muted breakpoint at {file}:12345");
        let remove = format!("Remove breakpoint at {file}:12345");
        for group in [
            vec!["Breakpoints", "Activate Breakpoints"],
            vec![
                "Enable All Breakpoints",
                "Disable All Breakpoints",
                "Clear All Breakpoints",
            ],
            vec![disable.as_str(), location.as_str(), remove.as_str()],
        ] {
            let mut end = 0.;
            for name in group {
                let rect = measure(named(app, name));
                assert!(
                    rect.width >= 20. && rect.x >= end - 1. && rect.x + rect.width <= 250.,
                    "{name}: {rect:?}"
                );
                end = rect.x + rect.width;
            }
        }
        let link = named(
            app,
            &format!("Muted · Open trigger at {}:12345", path.display()),
        );
        let children = app.tree().node(link).unwrap().children.clone();
        let line = measure(*children.last().unwrap());
        assert!(line.width >= 35. && line.x + line.width <= 250., "{line:?}");
        app.dispatch(link, Event::Activate).unwrap();
        assert!(events.get_untracked() == [Action::Open(path, Some((12345, 1)))]);
    }

    #[test]
    fn function_rows_distinguish_disabled_unverified_and_unsupported() {
        let points = vec![
            devet_storage::FunctionBreakpoint {
                name: "first".into(),
                condition: "a>0".into(),
                hit_condition: "3".into(),
                ..Default::default()
            },
            devet_storage::FunctionBreakpoint {
                name: "second".into(),
                ..Default::default()
            },
            devet_storage::FunctionBreakpoint {
                name: "third".into(),
                enabled: false,
                ..Default::default()
            },
        ];
        let mut state = Snapshot {
            phase: Phase::Running,
            supports_functions: true,
            verified_functions: vec!["first".into()],
            ..Default::default()
        };
        let rows = function_rows(&points, &state);
        assert_eq!(rows[0].status, "Verified");
        assert_eq!(rows[0].detail, "if a>0  ·  hits 3");
        assert_eq!(rows[1].status, "Unverified");
        assert_eq!(rows[2].status, "Disabled");
        state.supports_functions = false;
        assert_eq!(function_rows(&points, &state)[0].status, "Unsupported");
        state.phase = Phase::Ended;
        assert_eq!(function_rows(&points, &state)[0].status, "Enabled");
        state.breakpoints_muted = true;
        let rows = function_rows(&points, &state);
        assert_eq!(rows[0].status, "Muted");
        assert_eq!(rows[2].status, "Disabled");
    }

    #[test]
    fn breakpoint_verification_applies_only_during_a_session() {
        let root = Path::new("project");
        let path = root.join("main.rs");
        let points = Points::from([(path.clone(), vec![2, 8])]);
        let mut state = Snapshot {
            phase: Phase::Running,
            verified: Points::from([(path, vec![8])]),
            ..Default::default()
        };
        let settings = PointSettings::from([(
            root.join("main.rs"),
            std::collections::BTreeMap::from([(
                8,
                crate::dap::PointOptions {
                    log_message: "n = {n}".into(),
                    hit_condition: "2".into(),
                    ..Default::default()
                },
            )]),
        )]);
        let rows = point_rows(&points, &settings, &state, root);
        assert_eq!(rows[0].label, "main.rs");
        assert!(rows[0].pending);
        assert!(!rows[1].pending);
        assert_eq!(rows[1].detail, "hits 2  ·  log n = {n}");
        assert_eq!(rows[1].options.log_message, "n = {n}");
        let mut disabled = settings.clone();
        let options = disabled.lines.get_mut(&root.join("main.rs")).unwrap();
        options.entry(2).or_default().disabled = true;
        options.entry(8).or_default().disabled = true;
        let rows = point_rows(&points, &disabled, &state, root);
        assert!(rows.iter().all(|row| row.options.disabled && !row.pending));
        assert_eq!(rows[0].detail, "Disabled");
        assert_eq!(rows[1].detail, "Disabled  ·  hits 2  ·  log n = {n}");
        state.phase = Phase::Ended;
        assert!(
            point_rows(&points, &settings, &state, root)
                .iter()
                .all(|p| !p.pending)
        );
    }

    #[test]
    fn sidebar_uses_adapter_ids_and_opaque_variable_keys() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let state = Snapshot {
            phase: Phase::Paused,
            threads: vec![(99, "main".into())],
            thread: Some(99),
            frames: vec![crate::dap::Frame {
                id: 401,
                name: "run".into(),
                ..Default::default()
            }],
            frame: Some(401),
            variables: [41, 93]
                .into_iter()
                .map(|key| Variable {
                    tree: crate::dap::VariableTree {
                        key,
                        ..Default::default()
                    },
                    name: "x".into(),
                    ..Default::default()
                })
                .collect(),
            watches: vec![Watch {
                expression: "x + 1".into(),
                value: Some("22".into()),
                kind: "i32".into(),
                error: false,
                read_only: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        let root = Path::new("project");
        ui.update(
            &state,
            &Points::new(),
            &PointSettings::new(),
            &[devet_storage::FunctionBreakpoint {
                name: "run".into(),
                enabled: true,
                ..Default::default()
            }],
            root,
            "sample.exe",
        );
        assert_eq!(ui.functions.get_untracked().len(), 1);
        assert!(ui.threads.get_untracked()[0].active);
        assert_eq!(ui.threads.get_untracked()[0].id, 99);
        assert_eq!(ui.frames.get_untracked()[0].id, 401);
        assert_eq!(ui.variables.index(93), Some(1));
        assert_eq!(ui.watches.get_untracked()[0].0.value.as_deref(), Some("22"));
        ui.update(
            &Snapshot::default(),
            &Points::new(),
            &PointSettings::new(),
            &[],
            root,
            "",
        );
        assert!(ui.functions.get_untracked().is_empty());
        assert!(ui.frames.get_untracked().is_empty());
        assert_eq!(ui.variables.index(93), None);
        assert!(ui.watches.get_untracked().is_empty());
        assert_eq!(ui.target.get_untracked(), "Choose executable");
    }
}
