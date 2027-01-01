//! Session-scoped DAP points and the exception at the current stop.
use super::*;
use crate::dap::{ExceptionDetail, ExceptionFilter, InstructionBreakpoint};

pub(super) type Rows<T> = Cage<Vec<(T, &'static str)>>;

#[derive(Clone, Copy)]
pub(super) struct Runtime {
    instructions: Rows<InstructionBreakpoint>,
    supported: Cage<bool>,
    pub(super) instructions_open: Cage<bool>,
    filters: Rows<ExceptionFilter>,
    filters_open: Cage<bool>,
    exception: Cage<Option<ExceptionDetail>>,
    stop: Cage<Option<u64>>,
    pub(super) exception_open: Cage<bool>,
}

pub(super) fn status(
    state: &Snapshot,
    disabled: bool,
    verified: bool,
    message: &str,
) -> &'static str {
    if disabled {
        "Disabled"
    } else if state.breakpoints_muted {
        "Muted"
    } else if verified {
        "Verified"
    } else if message == "Pending" {
        "Pending"
    } else {
        "Unverified"
    }
}

fn action(bus: &Bus, cmd: String, title: String) -> sapid::Button {
    let bus = bus.clone();
    sapid::button()
        .unstyled()
        .name(title)
        .on_press(move || bus.send(Action::Cmd(cmd.clone())))
}

fn caption(condition: &str, hits: &str, message: &str, status: &str) -> String {
    let mut parts = vec![];
    if !condition.is_empty() {
        parts.push(format!("if {condition}"));
    }
    if !hits.is_empty() {
        parts.push(format!("hits {hits}"));
    }
    if !message.is_empty() && message != status && !matches!(status, "Disabled" | "Muted") {
        parts.push(message.to_owned());
    }
    parts.join("  ·  ")
}

fn instructions(icons: DebugIcons, bus: &Bus, points: Rows<InstructionBreakpoint>) -> impl Widget {
    let bus = bus.clone();
    each(points).key(Clone::clone).seed(move |(point, status)| {
        let details = caption(
            &point.condition,
            &point.hit_condition,
            &point.message,
            status,
        );
        let mut block = view().class("dbg-point").fill(
            view()
                .class(format!("dbg-point-row dbg-fn-{status}"))
                .fill((
                    debug_picture(
                        icons,
                        PointKind::Source.icon(status),
                        12.,
                        true,
                        move || {
                            text().class("dbg-dot").content(match status {
                                "Disabled" => "⊖",
                                "Verified" | "Muted" => "●",
                                _ => "○",
                            })
                        },
                    ),
                    action(
                        &bus,
                        format!("debugInstructionActions:{}", point.token),
                        format!("Manage instruction breakpoint at {}", point.address),
                    )
                    .class("dbg-point-link")
                    .fill((
                        text()
                            .class("dbg-location-name dbg-address-name")
                            .content(point.address.clone()),
                        text().class("dbg-fn-status").content(status),
                    )),
                    action(
                        &bus,
                        format!("debugInstructionRemove:{}", point.token),
                        format!("Remove instruction breakpoint at {}", point.address),
                    )
                    .class("dbg-remove")
                    .fill(symbol(icons, "close", "×")),
                )),
        );
        if !details.is_empty() {
            block = block.fill(
                text()
                    .class("dbg-condition")
                    .selectable(true)
                    .content(details),
            );
        }
        block
    })
}

fn filters(bus: &Bus, rows: Rows<ExceptionFilter>) -> impl Widget {
    let bus = bus.clone();
    each(rows).key(Clone::clone).seed(move |(filter, status)| {
        let title = if filter.enabled { "Disable" } else { "Enable" };
        let details = caption(&filter.condition, "", &filter.message, status);
        let mut row = view()
            .class(format!("dbg-point-row dbg-fn-{status}"))
            .fill((
                action(
                    &bus,
                    format!("debugExceptionToggle:{}", filter.token),
                    format!("{title} {}", filter.label),
                )
                .class("dbg-fn-toggle")
                .label(if filter.enabled { "☑" } else { "☐" }),
                action(
                    &bus,
                    format!("debugExceptionActions:{}", filter.token),
                    format!("Manage {}", filter.label),
                )
                .class("dbg-point-link")
                .fill((
                    text()
                        .class("dbg-location-name")
                        .content(filter.label.clone()),
                    text().class("dbg-fn-status").content(status),
                )),
            ));
        if filter.supports_condition {
            row = row.fill(
                action(
                    &bus,
                    format!("debugExceptionCondition:{}", filter.token),
                    format!("Edit condition for {}", filter.label),
                )
                .class("dbg-clear dbg-edit-exception")
                .label("if"),
            );
        }
        let mut block = view().class("dbg-point").fill(row);
        if !filter.description.is_empty() {
            block = block.fill(
                text()
                    .class("dbg-filter-description")
                    .selectable(true)
                    .content(filter.description),
            );
        }
        if !details.is_empty() {
            block = block.fill(
                text()
                    .class("dbg-condition")
                    .selectable(true)
                    .content(details),
            );
        }
        block
    })
}

fn exception_text(detail: &ExceptionDetail) -> String {
    let mut lines = vec![];
    if !detail.break_mode.is_empty() {
        lines.push(format!("Break mode · {}", detail.break_mode));
    }
    if !detail.description.is_empty() {
        lines.push(detail.description.clone());
    }
    lines.extend(detail.details.iter().filter(|s| !s.is_empty()).cloned());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muting_does_not_disable_instruction_points_or_change_exception_preferences() {
        let app = glory::App::memory();
        let runtime = Runtime::new(app.scope());
        let mut state = Snapshot {
            phase: Phase::Running,
            breakpoints_muted: true,
            instruction_breakpoints: vec![
                InstructionBreakpoint {
                    verified: true,
                    ..Default::default()
                },
                InstructionBreakpoint {
                    disabled: true,
                    ..Default::default()
                },
            ],
            exception_filters: vec![
                ExceptionFilter {
                    enabled: true,
                    verified: true,
                    ..Default::default()
                },
                ExceptionFilter::default(),
            ],
            ..Default::default()
        };
        runtime.update(&state);
        let instructions = runtime.instructions.get_untracked();
        let filters = runtime.filters.get_untracked();
        assert_eq!(instructions[0].1, "Muted");
        assert_eq!(filters[0].1, "Muted");
        assert_eq!(instructions[1].1, "Disabled");
        assert_eq!(filters[1].1, "Disabled");
        assert!(!instructions[0].0.disabled && filters[0].0.enabled);
        state.breakpoints_muted = false;
        runtime.update(&state);
        assert_eq!(runtime.instructions.get_untracked()[0].1, "Verified");
        assert_eq!(runtime.filters.get_untracked()[0].1, "Verified");
    }

    #[test]
    fn detail_expands_once_per_stop_and_runtime_rows_expire_at_session_end() {
        let app = glory::App::memory();
        let runtime = Runtime::new(app.scope());
        let detail = ExceptionDetail {
            id: "Signal".into(),
            break_mode: "always".into(),
            description: "Paused".into(),
            details: vec!["line one".into(), "line two".into()],
        };
        assert_eq!(
            exception_text(&detail),
            "Break mode · always\nPaused\nline one\nline two"
        );
        let mut state = Snapshot {
            phase: Phase::Paused,
            stop_id: 1,
            exception: Some(detail),
            instruction_breakpoints: vec![InstructionBreakpoint::default()],
            exception_filters: vec![ExceptionFilter::default()],
            ..Default::default()
        };
        runtime.update(&state);
        assert!(runtime.exception_open.get_untracked());
        set(runtime.exception_open, false);
        state.exception.as_mut().unwrap().description = "More detail".into();
        runtime.update(&state);
        assert!(!runtime.exception_open.get_untracked());
        state.stop_id += 1;
        runtime.update(&state);
        assert!(runtime.exception_open.get_untracked());
        state.phase = Phase::Running;
        runtime.update(&state);
        assert!(runtime.exception.get_untracked().is_none());
        assert_eq!(runtime.filters.get_untracked().len(), 1);
        assert_eq!(runtime.instructions.get_untracked().len(), 1);
        state.phase = Phase::Ended;
        runtime.update(&state);
        assert!(runtime.filters.get_untracked().is_empty());
        assert!(runtime.instructions.get_untracked().is_empty());
    }
}

impl Runtime {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            instructions: s.cage(vec![]),
            supported: s.cage(false),
            instructions_open: s.cage(true),
            filters: s.cage(vec![]),
            filters_open: s.cage(true),
            exception: s.cage(None),
            stop: s.cage(None),
            exception_open: s.cage(true),
        }
    }

    pub(super) fn update(self, state: &Snapshot) {
        let active = live(&state.phase);
        set(
            self.supported,
            active && (state.supports_instructions || !state.instruction_breakpoints.is_empty()),
        );
        set(
            self.instructions,
            if active {
                state
                    .instruction_breakpoints
                    .iter()
                    .map(|p| (p.clone(), status(state, p.disabled, p.verified, &p.message)))
                    .collect()
            } else {
                vec![]
            },
        );
        set(
            self.filters,
            if active {
                state
                    .exception_filters
                    .iter()
                    .map(|filter| {
                        (
                            filter.clone(),
                            status(state, !filter.enabled, filter.verified, &filter.message),
                        )
                    })
                    .collect()
            } else {
                vec![]
            },
        );
        let detail = if state.phase == Phase::Paused {
            state.exception.clone()
        } else {
            None
        };
        let stop = detail.as_ref().map(|_| state.stop_id);
        if stop != self.stop.get_untracked() {
            set(self.stop, stop);
            set(self.exception_open, true);
        }
        set(self.exception, detail);
    }

    pub(super) fn exception_widget(self) -> impl Widget {
        view()
            .class(self.exception.map(|v| {
                if v.is_some() {
                    "dbg-exception"
                } else {
                    "hidden"
                }
                .to_owned()
            }))
            .fill((
                sapid::button()
                    .unstyled()
                    .class("dbg-exception-toggle")
                    .name("Toggle exception details")
                    .on_press(move || self.exception_open.revise(|v| *v = !*v))
                    .fill((
                        text()
                            .class("dbg-disclosure")
                            .content(self.exception_open.map(|v| chevron(*v).to_owned())),
                        text()
                            .class("dbg-location-name")
                            .content(self.exception.map(|value| {
                                value.as_ref().filter(|e| !e.id.is_empty()).map_or_else(
                                    || "Paused on exception".into(),
                                    |e| format!("Exception · {}", e.id),
                                )
                            })),
                    )),
                view()
                    .class(
                        self.exception_open
                            .map(|v| if *v { "dbg-exception-body" } else { "hidden" }.to_owned()),
                    )
                    .fill(
                        text().class("dbg-exception-text").selectable(true).content(
                            self.exception
                                .map(|v| v.as_ref().map_or_else(String::new, exception_text)),
                        ),
                    ),
            ))
    }

    pub(super) fn breakpoints(self, bus: &Bus, icons: DebugIcons) -> impl Widget {
        view().class("dbg-point-list").fill((
            view()
                .class(
                    self.supported
                        .map(|v| if *v { "dbg-point-list" } else { "hidden" }.to_owned()),
                )
                .fill(list(
                    self.instructions_open,
                    "Instruction Breakpoints",
                    self.instructions,
                    "Click a circle in the instructions view",
                    instructions(icons, bus, self.instructions),
                    view().class("dbg-tools").fill((
                        command(bus, "debugDisassemble", "Show Current Frame Instructions")
                            .class("dbg-clear dbg-fn-add")
                            .fill(symbol(icons, "disassembly-editor-label-icon", "+")),
                        command(
                            bus,
                            "debugInstructionsClear",
                            "Clear Instruction Breakpoints",
                        )
                        .class("dbg-clear")
                        .fill(symbol(icons, "breakpoints-remove-all", "Clear"))
                        .enabled(self.instructions.map(|v| !v.is_empty())),
                    )),
                )),
            view()
                .class(self.filters.map(|rows| {
                    if rows.is_empty() {
                        "hidden"
                    } else {
                        "dbg-point-list"
                    }
                    .to_owned()
                }))
                .fill(list(
                    self.filters_open,
                    "Exception Filters",
                    self.filters,
                    "No exception filters",
                    filters(bus, self.filters),
                    command(bus, "debugExceptions", "Manage Exception Filters")
                        .class("dbg-clear")
                        .label("Manage…"),
                )),
        ))
    }
}
