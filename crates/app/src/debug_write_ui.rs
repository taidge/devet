//! Actions carry the rendered session and stop. A queued press cannot pick up
//! a different variable when its row index is reused by a later stack frame.
use super::*;
use crate::dap::{PausedAt, StackKey, ValueTarget};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Edit {
    label: &'static str,
    action: Option<(u64, PausedAt, ValueTarget)>,
}

impl Edit {
    fn disabled(label: &'static str) -> Self {
        Self {
            label,
            action: None,
        }
    }

    pub(super) fn variable(s: &Snapshot, v: &Variable) -> Self {
        Self::new(
            s,
            ValueTarget::Variable(v.target),
            v.read_only,
            s.variable_writable(v),
        )
    }

    pub(super) fn watch(s: &Snapshot, v: &Watch) -> Self {
        let target = ValueTarget::Watch {
            version: s.watch_version,
            id: v.id.clone(),
            expression: v.expression.clone(),
        };
        let writable = s.can_set_value(&target);
        if v.value.is_none()
            && !v.read_only
            && !v.error
            && s.paused_at().is_some()
            && s.supports_set_expression
        {
            return Self::disabled("Wait");
        }
        Self::new(s, target, v.read_only, writable)
    }

    pub(super) fn watch_child(s: &Snapshot, v: &crate::dap::WatchChild) -> Option<Self> {
        // We already have this snapshot's child. Looking it up again by key
        // for every row would make an expanded array quadratic.
        if !s.watch_child_writable(v) {
            return None;
        }
        Some(Self::new(
            s,
            ValueTarget::WatchChild {
                version: s.watch_version,
                key: v.node.key,
            },
            v.read_only,
            true,
        ))
    }

    fn new(s: &Snapshot, target: ValueTarget, read_only: bool, writable: bool) -> Self {
        if read_only {
            return Self::disabled("Read only");
        }
        let Some(at) = s
            .paused_at()
            .filter(|a| s.frames.iter().any(|f| Some(f.id) == a.frame))
        else {
            return Self::disabled("—");
        };
        let write = s
            .value_write
            .as_ref()
            .filter(|w| w.at == at && w.target == target);
        if s.value_pending() || s.motion_pending || s.run_target.is_some() {
            return Self::disabled(if write.is_some_and(|w| w.result.is_none()) {
                "Saving…"
            } else {
                "Busy"
            });
        }
        if !writable {
            return Self::disabled("Locked");
        }
        let retry = write.is_some_and(|w| matches!(w.result, Some(Err(_))));
        Self {
            label: if retry { "Retry" } else { "Edit" },
            action: Some((s.session_id, at, target)),
        }
    }

    pub(super) fn width(&self) -> f64 {
        match self.label {
            "Read only" => 62.,
            "Saving…" | "Locked" => 54.,
            _ => 40.,
        }
    }

    pub(super) fn button(self, name: String, send: impl Fn(Action) + 'static) -> sapid::Button {
        sapid::button()
            .unstyled()
            .class(match self.label {
                "Saving…" => "dbg-write saving",
                "Retry" => "dbg-write failed",
                _ => "dbg-write",
            })
            .name(name)
            .label(self.label)
            .style(Style::new().width(Length::Px(self.width() - 4.)))
            .enabled(self.action.is_some())
            .on_press(move || {
                if let Some((session, at, target)) = &self.action {
                    send(Action::EditDebugValue(*session, *at, target.clone()));
                }
            })
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Notice {
    message: String,
    error: bool,
}

impl Notice {
    fn for_section(s: &Snapshot, watches: bool) -> Self {
        let at = s.paused_at();
        if let Some(w) = &s.value_write
            && Some(w.at) == at
        {
            let name = match &w.target {
                ValueTarget::Variable(id) if !watches => s
                    .variables
                    .iter()
                    .find(|v| v.target == *id)
                    .map(|v| v.name.as_str()),
                ValueTarget::WatchChild { version, key } if watches => s
                    .watch_child(*version, *key)
                    .map(|v| v.evaluate_name().unwrap_or(&v.name)),
                ValueTarget::Watch {
                    version,
                    id,
                    expression,
                } if watches
                    && *version == s.watch_version
                    && s.watches
                        .iter()
                        .any(|v| v.id == *id && v.expression == *expression) =>
                {
                    Some(expression.as_str())
                }
                _ => None,
            };
            if let Some(name) = name {
                let name: String = name
                    .chars()
                    .take(48)
                    .collect::<String>()
                    .replace(char::is_control, " ");
                match &w.result {
                    None => {
                        return Self {
                            message: format!("Setting {name}…"),
                            error: false,
                        };
                    }
                    Some(Err(error)) => {
                        let error: String = error.chars().take(512).collect();
                        return Self {
                            message: format!("Could not set {name}. {error}"),
                            error: true,
                        };
                    }
                    Some(Ok(())) => {}
                }
            }
        }
        let message = if watches && !s.watches.is_empty() {
            if at.and_then(|a| a.frame).is_none() {
                "Pause on a frame to edit watch values."
            } else if !s.supports_set_expression {
                "Adapter cannot set watch expressions."
            } else {
                ""
            }
        } else if !watches
            && !s.supports_set_variable
            && !s.supports_set_expression
            && s.variables.iter().any(|v| v.target != 0)
        {
            "Adapter cannot set variable values."
        } else {
            ""
        };
        Self {
            message: message.into(),
            error: false,
        }
    }

    fn widget(note: Cage<Self>) -> impl Widget {
        text()
            .class(note.map(|n| {
                if n.message.is_empty() {
                    "hidden"
                } else if n.error {
                    "dbg-write-note failed"
                } else {
                    "dbg-write-note"
                }
                .to_owned()
            }))
            .selectable(true)
            .content(note.map(|n| n.message.clone()))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Controls {
    stack: Cage<Option<(u64, StackKey)>>,
    variables: Cage<Notice>,
    watches: Cage<Notice>,
}

impl Controls {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            stack: s.cage(None),
            variables: s.cage(Notice::default()),
            watches: s.cage(Notice::default()),
        }
    }

    pub(super) fn update(self, state: &Snapshot) {
        set(
            self.stack,
            state
                .stack_key()
                .filter(|_| {
                    !state.motion_pending && state.run_target.is_none() && !state.frames.is_empty()
                })
                .map(|key| (state.session_id, key)),
        );
        set(self.variables, Notice::for_section(state, false));
        set(self.watches, Notice::for_section(state, true));
    }

    pub(super) fn watch_note(self) -> impl Widget {
        Notice::widget(self.watches)
    }

    pub(super) fn variable_note(self) -> impl Widget {
        Notice::widget(self.variables)
    }

    pub(super) fn copy(
        self,
        icons: super::DebugIcons,
        send: impl Fn(Action) + Clone + 'static,
    ) -> impl Widget {
        each(self.stack.map(|at| vec![*at]))
            .key(Clone::clone)
            .seed(move |source| {
                let send = send.clone();
                sapid::button()
                    .unstyled()
                    .class("dbg-clear dbg-copy-stack")
                    .name("Copy Call Stack")
                    .fill(super::debug_picture(
                        icons,
                        "copy",
                        15.,
                        source.is_some(),
                        || text().content("Copy Stack"),
                    ))
                    .enabled(source.is_some())
                    .on_press(move || {
                        if let Some((session, key)) = source {
                            send(Action::CopyStack(session, key));
                        }
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::{Frame, ValueWrite, VariableAction, VariableTree};
    use glory::render::{Event, NodeId, Props};

    const VAR: &str = "Set variable value for total";
    const WATCH: &str = "Set watch value for book.total";
    const COPY: &str = "Copy Call Stack";

    fn paused() -> Snapshot {
        Snapshot {
            session_id: 7,
            phase: Phase::Paused,
            thread: Some(12),
            frame: Some(0),
            stop_id: 55,
            frames: vec![Frame::default()],
            supports_set_variable: true,
            supports_set_expression: true,
            variables: vec![
                Variable {
                    name: "Locals".into(),
                    ..Default::default()
                },
                Variable {
                    target: 81,
                    tree: VariableTree {
                        key: 129,
                        ..Default::default()
                    },
                    depth: 1,
                    expandable: true,
                    has_memory: true,
                    has_parent: true,
                    name: "total".into(),
                    value: "9".into(),
                    ..Default::default()
                },
            ],
            watch_version: 4,
            watches: vec![Watch {
                id: "total-id".into(),
                expression: "book.total".into(),
                value: Some("9".into()),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn update(ui: DebugUi, s: &Snapshot) {
        ui.update(
            s,
            &Points::new(),
            &PointSettings::new(),
            &[],
            Path::new("."),
            "",
        );
    }

    fn named(app: &glory::App, name: &str) -> NodeId {
        let tree = app.tree();
        let mut pending = tree.roots().to_vec();
        while let Some(id) = pending.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return id;
            }
            pending.extend_from_slice(&node.children);
        }
        panic!("missing {name}");
    }

    fn sections(ui: DebugUi, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        view().class("sidebar").fill((
            ui.stack_section(send.clone()),
            ui.watch_section(send.clone()),
            ui.variable_section(send, |_, memory| {
                sapid::button()
                    .unstyled()
                    .class("dbg-var-tool")
                    .name(if memory { "Memory" } else { "Data" })
                    .label("0")
            }),
        ))
    }

    #[test]
    fn row_actions_capture_opaque_target_watch_version_and_rendered_stop() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let mut s = paused();
        let at = s.paused_at().unwrap();
        update(ui, &s);
        app.mount(sections(ui, move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        for name in [VAR, WATCH, COPY, "total", "Remove watch book.total"] {
            press(name);
        }
        let stale = [VAR, WATCH, COPY].map(|n| named(&app, n));
        s.session_id = 8;
        s.stop_id += 1;
        s.variables[1].target = 99;
        s.watch_version += 1;
        update(ui, &s);
        app.flush().unwrap();
        for old in stale {
            assert!(!app.dispatch(old, Event::Activate).unwrap());
        }
        for name in [VAR, WATCH, COPY] {
            press(name);
        }
        let next = s.paused_at().unwrap();
        let watch = |version| ValueTarget::Watch {
            version,
            id: "total-id".into(),
            expression: "book.total".into(),
        };
        assert!(
            events.get_untracked()
                == [
                    Action::EditDebugValue(7, at, ValueTarget::Variable(81)),
                    Action::EditDebugValue(7, at, watch(4)),
                    Action::CopyStack(7, StackKey { at, epoch: 0 }),
                    Action::DebugVariable(7, at, 129, VariableAction::Toggle),
                    Action::WatchAction(7, 4, "total-id".into(), "remove"),
                    Action::EditDebugValue(8, next, ValueTarget::Variable(99)),
                    Action::EditDebugValue(8, next, watch(5)),
                    Action::CopyStack(8, StackKey { at: next, epoch: 0 }),
                ]
        );
    }

    #[test]
    fn capabilities_read_only_pending_and_stale_failures_drive_native_buttons() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        app.mount(sections(ui, |_| {})).unwrap();
        let check = |s: &Snapshot, expected| {
            update(ui, s);
            app.flush().unwrap();
            let actual = [VAR, WATCH, COPY].map(|name| {
                let id = named(&app, name);
                let tree = app.tree();
                matches!(tree.node(id).unwrap().descriptor.view().props, Props::Button(b) if b.enabled)
            });
            assert_eq!(actual, expected);
        };
        let mut s = paused();
        s.supports_set_variable = false;
        s.supports_set_expression = false;
        check(&s, [false, false, true]);
        assert!(
            ui.writes
                .variables
                .get_untracked()
                .message
                .contains("Adapter")
        );
        assert!(
            ui.writes
                .watches
                .get_untracked()
                .message
                .contains("Adapter")
        );
        s.supports_set_expression = true;
        check(&s, [false, true, true]);
        s.variables[1].has_evaluate_name = true;
        check(&s, [true, true, true]);
        s.variables[1].read_only = true;
        s.watches[0].read_only = true;
        check(&s, [false, false, true]);
        assert_eq!(ui.variables.edit(1).label, "Read only");
        s = paused();
        s.watches[0].error = true;
        check(&s, [true, false, true]);
        s.watches[0].error = false;
        s.value_write = Some(ValueWrite {
            at: s.paused_at().unwrap(),
            token: 47,
            target: ValueTarget::Variable(81),
            result: None,
        });
        check(&s, [false, false, true]);
        assert_eq!(ui.variables.edit(1).label, "Saving…");
        s.value_write.as_mut().unwrap().result = Some(Err("invalid integer".into()));
        check(&s, [true, true, true]);
        assert_eq!(ui.variables.edit(1).label, "Retry");
        assert!(
            ui.writes
                .variables
                .get_untracked()
                .message
                .contains("invalid integer")
        );
        s.stop_id += 1;
        check(&s, [true, true, true]);
        assert_eq!(ui.variables.edit(1).label, "Edit");
        assert!(ui.writes.variables.get_untracked().message.is_empty());
        s.value_write = Some(ValueWrite {
            at: s.paused_at().unwrap(),
            token: 48,
            target: ValueTarget::Watch {
                version: s.watch_version,
                id: "total-id".into(),
                expression: "book.total".into(),
            },
            result: Some(Err("expression error".into())),
        });
        check(&s, [true, true, true]);
        assert_eq!(ui.watches.get_untracked()[0].1.label, "Retry");
        assert!(ui.writes.watches.get_untracked().error);
        s.watch_version += 1;
        check(&s, [true, true, true]);
        assert_eq!(ui.watches.get_untracked()[0].1.label, "Edit");
        assert!(!ui.writes.watches.get_untracked().error);
        s.motion_pending = true;
        check(&s, [false; 3]);
        s.motion_pending = false;
        s.frames.clear();
        check(&s, [false; 3]);
    }

    #[test]
    fn narrow_sidebar_keeps_write_actions_and_deep_tree_toggles_visible() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 600, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/debug.css")
        ));
        let app = win.app();
        let ui = DebugUi::new(app.scope());
        let mut s = paused();
        s.variables[1].depth = 32;
        s.variables[1].value = "wide value ".repeat(60);
        s.watches[0].value = Some("长文本".repeat(256));
        s.watches[0].node = crate::dap::WatchNode {
            key: 101,
            target: 45,
            total: Some(2048),
            loaded: 64,
            expanded: true,
            more: true,
            ..Default::default()
        };
        let child = "long_child".repeat(20);
        s.watches[0].children.push(crate::dap::WatchChild {
            depth: 8,
            name: child.clone(),
            node: crate::dap::WatchNode {
                key: 102,
                target: 46,
                lazy: true,
                ..Default::default()
            },
            ..Default::default()
        });
        s.watches[0].children.push(crate::dap::WatchChild {
            depth: 8,
            name: "amount".into(),
            expression: Some("book.total.amount".into()),
            value: "value".repeat(80),
            node: crate::dap::WatchNode {
                key: 103,
                target: 47,
                total: Some(2048),
                ..Default::default()
            },
            ..Default::default()
        });
        s.watches.push(Watch::new("other".into()));
        update(ui, &s);
        win.mount(
            view()
                .class("workbench debugging")
                .fill(sections(ui, |_| {})),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let bounds = |name| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |reply| {
                    if let Ok(QueryValue::Bounds(r)) = reply {
                        tx.send(r).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        for group in [
            vec!["Call Stack", COPY],
            vec!["Restart Frame", "Show Current Frame Instructions"],
            vec![
                "Watch",
                "Add Watch Expression",
                "Toggle Watch on Selection or Word",
                "Copy All Watch Values",
                "Remove All Watch Expressions",
                "Find Watch",
            ],
            vec![
                WATCH,
                "Rename watch book.total",
                "Copy watch expression book.total",
                "Remove watch book.total",
            ],
            vec![VAR, "Data", "Memory"],
            vec!["Set watch child value for amount"],
            vec![
                WATCH,
                "Move watch up book.total",
                "Move watch down book.total",
            ],
        ] {
            let mut edge = 0.;
            for name in group {
                let r = bounds(name);
                assert!(
                    r.width >= 20. && r.height >= 20. && r.x >= edge - 1. && r.x + r.width <= 250.,
                    "{name}: {r:?}"
                );
                edge = r.x + r.width;
            }
        }
        let toggle = bounds("total");
        assert!(
            toggle.width > 70. && toggle.x + toggle.width <= 250.,
            "{toggle:?}"
        );
        for name in [
            "Load More watch book.total",
            &format!("Evaluate watch child {child}"),
        ] {
            let r = bounds(name);
            assert!(
                r.width > 100. && r.height >= 20. && r.x + r.width <= 250.,
                "{name} {r:?}"
            );
        }
    }
}
