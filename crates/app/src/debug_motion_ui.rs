//! Buttons belong to a rendered stop. Replacing the keyed strip on a change
//! of session, thread, or frame prevents an old click from reading a new stop.
use super::{Action, Phase, Snapshot, live, set};
use crate::dap::{PausedAt, RunTarget};
use glory::prelude::*;

const RESTART_SESSION: &str = "Restart Session (Ctrl+Shift+F5)";
const STEP_TARGET: &str = "Step Into Target (Ctrl+F11)";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Primary {
    Start,
    Starting,
    Pause,
    Continue,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct State {
    session: u64,
    at: Option<PausedAt>,
    primary: Primary,
    attached: bool,
    pending: bool,
    target: Option<RunTarget>,
    reverse: bool,
    restart_frame: bool,
    step_targets: bool,
}

impl From<&Snapshot> for State {
    fn from(state: &Snapshot) -> Self {
        Self {
            session: state.session_id,
            at: state.paused_at(),
            primary: match state.phase {
                Phase::Idle | Phase::Ended => Primary::Start,
                Phase::Starting => Primary::Starting,
                Phase::Running => Primary::Pause,
                Phase::Paused => Primary::Continue,
            },
            attached: state.attached && live(&state.phase),
            pending: state.motion_pending || state.restart_pending,
            target: state.run_target.clone(),
            reverse: state.supports_step_back,
            restart_frame: state.can_restart_frame(),
            // Thread stepping can be available while the stack is loading.
            // Target discovery additionally requires the actual selected frame.
            step_targets: state.supports_step_targets
                && state
                    .frame
                    .is_some_and(|id| state.frames.iter().any(|frame| frame.id == id)),
        }
    }
}

impl State {
    fn ready(&self) -> bool {
        self.at.is_some() && !self.pending && self.target.is_none()
    }

    fn can_restart_session(&self) -> bool {
        matches!(self.primary, Primary::Pause | Primary::Continue)
            && !self.attached
            && !self.pending
            && self.target.is_none()
    }

    fn motion(&self, cmd: &'static str) -> Action {
        Action::DebugMotion(self.session, self.at, cmd)
    }

    fn status(&self) -> &'static str {
        if self.pending {
            return "Waiting for debugger…";
        }
        if self.primary != Primary::Continue {
            return "";
        }
        if self.at.is_none() {
            return "Waiting for stopped thread…";
        }
        match (self.reverse, self.restart_frame) {
            (false, false) => "Reverse and frame restart unavailable",
            (false, true) => "Reverse execution unavailable",
            (true, false) => "Cannot restart this frame",
            (true, true) => "",
        }
    }

    fn toolbar(
        self,
        icons: super::DebugIcons,
        send: impl Fn(Action) + Clone + 'static,
    ) -> impl Widget {
        let button = |action: Action, enabled: bool, name: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .name(name)
                .enabled(enabled)
                .on_press(move || send(action.clone()))
        };
        let step = |cmd: &'static str,
                    icon: &'static str,
                    label: &'static str,
                    name: &'static str,
                    enabled: bool| {
            let id = match cmd {
                "debugIn" => "debug-step-into",
                "debugOut" => "debug-step-out",
                "debugReverseContinue" => "debug-reverse-continue",
                "debugStepBack" => "debug-step-back",
                _ => "debug-step-over",
            };
            button(self.motion(cmd), enabled, name)
                .class(match cmd {
                    "debugIn" => "dbg-step dbg-into",
                    "debugOut" => "dbg-step dbg-out",
                    "debugReverseContinue" => "dbg-step dbg-reverse-continue",
                    _ => "dbg-step",
                })
                .fill((
                    super::debug_picture(icons, id, 14., enabled, move || {
                        text().class("dbg-symbol").content(icon)
                    }),
                    text().content(label),
                ))
        };
        let ready = self.ready();
        let start = self.primary == Primary::Start && !self.pending && self.target.is_none();
        let caption = |id: &'static str, enabled, label: &'static str, shortcut: &'static str| {
            (
                super::debug_picture(icons, id, 14., enabled, move || {
                    text().class("dbg-motion-label").content(label)
                }),
                text().class("dbg-motion-key").content(shortcut),
            )
        };
        let primary = match self.primary {
            Primary::Start => button(Action::Cmd("debugStart".into()), start, "Start (F5)")
                .fill(caption("debug-start", start, "▶ Start", "F5")),
            Primary::Starting => {
                button(Action::Cmd("debugStart".into()), false, "Starting").fill((
                    crate::spinning_icon::spin(icons, "loading~spin", 13., [130, 142, 164, 255]),
                    text().class("dbg-motion-label").content("Starting…"),
                ))
            }
            Primary::Pause => button(
                Action::Cmd("debugPause".into()),
                !self.pending,
                "Pause (F6)",
            )
            .fill(caption("debug-pause", !self.pending, "Ⅱ Pause", "F6")),
            Primary::Continue => button(self.motion("debugStart"), ready, "Continue (F5)")
                .fill(caption("debug-continue", ready, "▶ Continue", "F5")),
        };
        let run = if self.target.is_some() {
            button(
                self.motion("debugCancelRunTo"),
                true,
                "Cancel Run to Cursor",
            )
            .class("dbg-run-to cancelling")
            .fill(super::debug_symbol(icons, "close", "Cancel target"))
        } else {
            button(
                self.motion("debugRunToCursor"),
                start || ready,
                "Run to Cursor (Ctrl+F10)",
            )
            .class("dbg-run-to")
            .fill(super::debug_picture(
                icons,
                "debug-run",
                15.,
                start || ready,
                || text().content("Run to Cursor"),
            ))
        };
        let mut controls = view().class("dbg-motion").fill((
            view().class("dbg-controls-row dbg-session").fill((
                primary.class("dbg-start"),
                button(
                    self.motion("debugRestart"),
                    self.can_restart_session(),
                    RESTART_SESSION,
                )
                .class("dbg-session-restart")
                .fill(caption(
                    "debug-restart",
                    self.can_restart_session(),
                    "Restart Session",
                    "Ctrl+Shift+F5",
                )),
                button(
                    Action::Cmd("debugStop".into()),
                    self.primary != Primary::Start,
                    "Stop or Detach (Shift+F5)",
                )
                .class("dbg-stop")
                .fill(caption(
                    if self.attached {
                        "debug-disconnect"
                    } else {
                        "debug-stop"
                    },
                    self.primary != Primary::Start,
                    if self.attached { "Detach" } else { "■ Stop" },
                    "Shift+F5",
                )),
            )),
            view().class("dbg-controls-row dbg-steps").fill((
                step("debugNext", "↷", "Over", "Step Over (F10)", ready),
                step("debugIn", "↓", "Into", "Step Into (F11)", ready),
                button(
                    self.motion("debugStepIntoTarget"),
                    ready && self.step_targets,
                    STEP_TARGET,
                )
                .class("dbg-step dbg-step-targets")
                .fill((
                    text().class("dbg-motion-label").content("Into Target"),
                    text().class("dbg-motion-key").content("Ctrl+F11"),
                )),
                step("debugOut", "↑", "Out", "Step Out (Shift+F11)", ready),
            )),
            view().class("dbg-controls-row dbg-reverse").fill((
                run,
                step(
                    "debugStepBack",
                    "↶",
                    "Back",
                    "Step Back",
                    ready && self.reverse,
                ),
                step(
                    "debugReverseContinue",
                    "◀",
                    "Reverse",
                    "Reverse Continue",
                    ready && self.reverse,
                ),
            )),
        ));
        if let Some(target) = &self.target {
            let file = target
                .path
                .file_name()
                .unwrap_or(target.path.as_os_str())
                .to_string_lossy();
            let position = match target.column {
                Some(col) => format!(":{}:{col}", target.line),
                None => format!(":{}", target.line),
            };
            controls = controls.fill(
                view()
                    .class("dbg-motion-target")
                    .role(glory::render::Role::Group)
                    .name(format!("Run to {}{position}", target.path.display()))
                    .fill((
                        text().class("dbg-motion-prefix").content(if self.pending {
                            "Pending"
                        } else {
                            "Target"
                        }),
                        text().class("dbg-motion-file").content(file.into_owned()),
                        text().class("dbg-motion-position").content(position),
                    )),
            );
        } else if !self.status().is_empty() {
            controls = controls.fill(text().class("dbg-motion-note").content(self.status()));
        }
        controls
    }
}

#[derive(Clone, Copy)]
pub(super) struct Controls(Cage<State>, super::DebugIcons);

impl Controls {
    #[cfg(test)]
    fn new(scope: &Scope) -> Self {
        Self::with_icons(scope, scope.cage(Default::default()))
    }

    pub(super) fn with_icons(scope: &Scope, icons: super::DebugIcons) -> Self {
        Self(scope.cage(State::from(&Snapshot::default())), icons)
    }

    pub(super) fn update(self, snapshot: &Snapshot) {
        set(self.0, State::from(snapshot));
    }

    pub(super) fn toolbar(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        each(self.0.map(|s| vec![s.clone()]))
            .key(Clone::clone)
            .seed(move |s| s.toolbar(self.1, send.clone()))
    }

    pub(super) fn stack(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let restart = send.clone();
        view().class("dbg-tools dbg-stack-tools").fill((
            each(self.0.map(|s| vec![s.clone()]))
                .key(Clone::clone)
                .seed(move |s| {
                    let restart = restart.clone();
                    let action = s.motion("debugRestartFrame");
                    sapid::button()
                        .unstyled()
                        .class("dbg-clear dbg-restart")
                        .name("Restart Frame")
                        .fill(super::debug_picture(
                            self.1,
                            "debug-restart-frame",
                            15.,
                            s.ready() && s.restart_frame,
                            || text().content("Restart Frame"),
                        ))
                        .enabled(s.ready() && s.restart_frame)
                        .on_press(move || restart(action.clone()))
                }),
            sapid::button()
                .unstyled()
                .class("dbg-clear")
                .name("Show Current Frame Instructions")
                .fill(super::symbol(
                    self.1,
                    "disassembly-editor-label-icon",
                    "Disasm",
                ))
                .on_press(move || send(Action::Cmd("debugDisassemble".into()))),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::Frame;
    use glory::render::{Event, NodeId, Props};

    fn paused() -> Snapshot {
        Snapshot {
            session_id: 17,
            phase: Phase::Paused,
            stop_id: 8,
            thread: Some(23),
            frame: Some(41),
            frames: vec![Frame {
                id: 41,
                name: "compute".into(),
                ..Default::default()
            }],
            supports_step_back: true,
            supports_step_targets: true,
            supports_restart_frame: true,
            ..Default::default()
        }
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

    fn enabled(app: &glory::App, name: &str) -> bool {
        let id = named(app, name);
        let tree = app.tree();
        matches!(tree.node(id).unwrap().descriptor.view().props, Props::Button(b) if b.enabled)
    }

    fn products(font: Option<Vec<u8>>) -> crate::product_icon_ui::Style {
        use devet_config::theme::extensions::product::{Glyph, ProductTheme};
        let mut theme = ProductTheme::default();
        if let Some(bytes) = font {
            theme.fonts.push(vec![bytes.into()]);
        }
        for id in [
            "debug-continue",
            "debug-step-over",
            "debug-restart-frame",
            "debug-stop",
        ] {
            theme.definitions.insert(
                id.into(),
                Glyph {
                    font: 0,
                    character: '\u{eb59}',
                },
            );
        }
        crate::product_icon_ui::Style {
            theme: Some(std::sync::Arc::new(theme)),
            foreground: [255; 4],
            ..Default::default()
        }
    }

    #[test]
    fn changing_products_keeps_the_rendered_stop_and_restores_missing_labels() {
        let app = glory::App::memory();
        let ui = Controls::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        let state = paused();
        ui.update(&state);
        app.mount(view().fill(ui.toolbar(move |a| calls.revise(|v| v.push(a)))))
            .unwrap();
        let button = named(&app, "Continue (F5)");
        let check = |style, expect_image: bool| {
            set(ui.1, style);
            app.flush().unwrap();
            assert_eq!(named(&app, "Continue (F5)"), button);
            let tree = app.tree();
            let mut pending = vec![button];
            let mut found = (false, false, false);
            while let Some(id) = pending.pop() {
                let node = tree.node(id).unwrap();
                let d = node.descriptor.view();
                found.0 |= d.classes.iter().any(|c| c == "pi-debug-continue");
                if let Props::Text(t) = d.props {
                    found.1 |= t.content.as_str() == "▶ Continue";
                    found.2 |= t.content.as_str() == "F5";
                }
                pending.extend_from_slice(&node.children);
            }
            assert_eq!(found, (expect_image, !expect_image, true));
        };
        check(products(None), false);
        if let Some(path) = std::env::var_os("DEVET_TEST_ICON_WOFF2") {
            check(products(Some(std::fs::read(path).unwrap())), true);
        }
        app.dispatch(button, Event::Activate).unwrap();
        check(Default::default(), false);
        assert!(
            calls.get_untracked() == vec![Action::DebugMotion(17, state.paused_at(), "debugStart")]
        );
    }

    #[test]
    fn queued_actions_belong_to_the_rendered_session_and_selected_frame() {
        let app = glory::App::memory();
        let ui = Controls::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        let send = move |a| calls.revise(|v| v.push(a));
        let mut state = paused();
        ui.update(&state);
        app.mount(view().fill((ui.toolbar(send), ui.stack(send))))
            .unwrap();
        let old = state.paused_at();
        let actions = [
            ("Continue (F5)", "debugStart"),
            (RESTART_SESSION, "debugRestart"),
            ("Step Over (F10)", "debugNext"),
            ("Step Into (F11)", "debugIn"),
            (STEP_TARGET, "debugStepIntoTarget"),
            ("Step Out (Shift+F11)", "debugOut"),
            ("Run to Cursor (Ctrl+F10)", "debugRunToCursor"),
            ("Step Back", "debugStepBack"),
            ("Reverse Continue", "debugReverseContinue"),
            ("Restart Frame", "debugRestartFrame"),
        ];
        for (name, _) in actions {
            app.dispatch(named(&app, name), Event::Activate).unwrap();
        }
        state.session_id = 18;
        state.stop_id += 1;
        state.frame = Some(46);
        state.frames[0].id = 46;
        ui.update(&state);
        app.flush().unwrap();
        app.dispatch(named(&app, "Restart Frame"), Event::Activate)
            .unwrap();
        let events = calls.get_untracked();
        assert_eq!(events.len(), actions.len() + 1);
        for (event, (_, cmd)) in events.iter().zip(actions) {
            assert!(event == &Action::DebugMotion(17, old, cmd));
        }
        assert!(
            events.last()
                == Some(&Action::DebugMotion(
                    18,
                    state.paused_at(),
                    "debugRestartFrame"
                ))
        );
    }

    #[test]
    fn step_into_target_requires_a_current_frame_and_tracks_capability_changes() {
        let app = glory::App::memory();
        let ui = Controls::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        app.mount(view().fill(ui.toolbar(move |a| calls.revise(|v| v.push(a)))))
            .unwrap();
        let press = |state: &Snapshot, allowed: bool| {
            ui.update(state);
            app.flush().unwrap();
            assert_eq!(enabled(&app, STEP_TARGET), allowed);
            app.dispatch(named(&app, STEP_TARGET), Event::Activate)
                .unwrap();
        };
        for phase in [Phase::Idle, Phase::Running, Phase::Starting, Phase::Ended] {
            press(&Snapshot { phase, ..paused() }, false);
        }
        let mut state = paused();
        state.supports_step_targets = false;
        press(&state, false);
        assert!(enabled(&app, "Step Into (F11)"));
        state.supports_step_targets = true;
        let first = state.paused_at();
        press(&state, true);
        state.thread = None;
        press(&state, false);
        state.thread = Some(24);
        state.frame = None;
        press(&state, false);
        assert!(enabled(&app, "Step Into (F11)"));
        state.frame = Some(0);
        press(&state, false);
        // Zero is a valid frame ID. The new stack, not the old selection,
        // controls the button when the thread changes.
        state.frames[0].id = 0;
        state.motion_pending = true;
        press(&state, false);
        state.motion_pending = false;
        state.restart_pending = true;
        press(&state, false);
        state.restart_pending = false;
        state.attached = true;
        state.stop_id += 1;
        press(&state, true);
        state.supports_step_targets = false;
        press(&state, false);
        assert!(
            calls.get_untracked()
                == [
                    Action::DebugMotion(17, first, "debugStepIntoTarget"),
                    Action::DebugMotion(17, state.paused_at(), "debugStepIntoTarget"),
                ]
        );
    }

    #[test]
    fn session_restart_uses_the_rendered_session_and_never_requires_frame_restart() {
        let app = glory::App::memory();
        let ui = Controls::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        let send = move |a| calls.revise(|v| v.push(a));
        app.mount(view().fill((ui.toolbar(send), ui.stack(send))))
            .unwrap();
        let check = |state: &Snapshot, allowed: bool| {
            ui.update(state);
            app.flush().unwrap();
            assert_eq!(enabled(&app, RESTART_SESSION), allowed);
            app.dispatch(named(&app, RESTART_SESSION), Event::Activate)
                .unwrap();
        };
        for phase in [Phase::Idle, Phase::Starting, Phase::Ended] {
            check(
                &Snapshot {
                    phase,
                    ..Default::default()
                },
                false,
            );
        }
        let mut state = paused();
        state.supports_restart_frame = false;
        let at = state.paused_at();
        check(&state, true);
        assert!(!enabled(&app, "Restart Frame"));
        for phase in [Phase::Paused, Phase::Running] {
            state.phase = phase;
            state.attached = true;
            check(&state, false);
            state.attached = false;
            state.motion_pending = true;
            check(&state, false);
            state.motion_pending = false;
            state.restart_pending = true;
            check(&state, false);
            state.restart_pending = false;
            state.run_target = Some(RunTarget {
                path: "main.rs".into(),
                line: 5,
                column: None,
            });
            check(&state, false);
            state.run_target = None;
        }
        state.session_id = 18;
        check(&state, true);
        let events = calls.get_untracked();
        assert!(
            events.as_slice()
                == [
                    Action::DebugMotion(17, at, "debugRestart"),
                    Action::DebugMotion(18, None, "debugRestart"),
                ]
        );
    }

    #[test]
    fn unsupported_and_in_flight_controls_are_guarded_but_a_target_can_be_cancelled() {
        let app = glory::App::memory();
        let ui = Controls::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        let send = move |a| calls.revise(|v| v.push(a));
        app.mount(view().fill((ui.toolbar(send), ui.stack(send))))
            .unwrap();
        let update = |s: &Snapshot| {
            ui.update(s);
            app.flush().unwrap();
        };
        let run = "Run to Cursor (Ctrl+F10)";
        for (phase, can_run) in [
            (Phase::Idle, true),
            (Phase::Ended, true),
            (Phase::Running, false),
            (Phase::Starting, false),
            (Phase::Paused, false),
        ] {
            update(&Snapshot {
                phase,
                ..Default::default()
            });
            assert_eq!(enabled(&app, run), can_run);
            assert!(!enabled(&app, "Step Over (F10)"));
        }
        let mut state = paused();
        state.supports_step_back = false;
        state.frames[0].can_restart = Some(false);
        update(&state);
        assert!(enabled(&app, run));
        for name in ["Restart Frame", "Step Back", "Reverse Continue"] {
            assert!(!enabled(&app, name));
            app.dispatch(named(&app, name), Event::Activate).unwrap();
        }
        state = paused();
        state.motion_pending = true;
        update(&state);
        assert!(!enabled(&app, run));
        state.run_target = Some(RunTarget {
            path: "source.rs".into(),
            line: 9,
            column: Some(4),
        });
        for pending in [false, true] {
            state.motion_pending = pending;
            update(&state);
            for name in [
                "Step Back",
                "Reverse Continue",
                "Restart Frame",
                "Continue (F5)",
                "Step Into (F11)",
                STEP_TARGET,
            ] {
                assert!(!enabled(&app, name));
            }
            assert!(enabled(&app, "Cancel Run to Cursor"));
        }
        state.phase = Phase::Running;
        update(&state);
        app.dispatch(named(&app, "Cancel Run to Cursor"), Event::Activate)
            .unwrap();
        assert!(matches!(
            calls.get_untracked().as_slice(),
            [Action::DebugMotion(17, None, "debugCancelRunTo")]
        ));
    }

    #[test]
    fn session_reverse_and_frame_actions_fit_the_native_sidebar() {
        use super::super::{DebugUi, list};
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/debug.css")
        ));
        let app = win.app();
        let ui = DebugUi::new(app.scope());
        ui.motion.update(&paused());
        if let Some(path) = std::env::var_os("DEVET_TEST_ICON_WOFF2") {
            set(ui.icons, products(Some(std::fs::read(path).unwrap())));
        }
        let stack = list(
            ui.sections[2],
            "Call Stack",
            ui.frames,
            "No stack frames",
            view(),
            ui.motion.stack(|_| {}),
        );
        win.mount(
            view().class("workbench debugging").fill(
                view().class("sidebar").fill((
                    view()
                        .class("dbg-controls dbg-Paused")
                        .fill(ui.motion.toolbar(|_| {})),
                    stack,
                )),
            ),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let bounds = |name| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |result| {
                    if let Ok(QueryValue::Bounds(r)) = result {
                        let _ = tx.send(r);
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        for labels in [
            [
                "Continue (F5)",
                RESTART_SESSION,
                "Stop or Detach (Shift+F5)",
            ],
            ["Step Over (F10)", "Step Into (F11)", "Step Out (Shift+F11)"],
            ["Run to Cursor (Ctrl+F10)", "Step Back", "Reverse Continue"],
            [
                "Call Stack",
                "Restart Frame",
                "Show Current Frame Instructions",
            ],
        ] {
            let mut edge = 0.;
            for name in labels {
                let r = bounds(name);
                assert!(
                    r.width > 34. && r.height >= 21. && r.x >= edge - 1. && r.x + r.width <= 250.,
                    "{name}: {r:?}"
                );
                edge = r.x + r.width;
            }
        }
        let restart = bounds(RESTART_SESSION);
        let step = bounds("Step Into (F11)");
        let targets = bounds(STEP_TARGET);
        let out = bounds("Step Out (Shift+F11)");
        assert!(
            targets.width >= 68.
                && targets.height >= 25.
                && (step.y - targets.y).abs() < 1.
                && step.x + step.width <= targets.x + 1.
                && targets.x + targets.width <= out.x + 1.,
            "{step:?} {targets:?} {out:?}"
        );
        let id = named(app, STEP_TARGET);
        app.scope()
            .action(glory::render::Action::Focus(id))
            .unwrap();
        settle();
        let (tx, rx) = mpsc::channel();
        app.scope()
            .request(Query::Focus(id), move |result| {
                let _ = tx.send(matches!(result, Ok(QueryValue::Focus(true))));
            })
            .unwrap();
        settle();
        assert!(rx.try_recv().unwrap());
        assert!(
            restart.width >= 90. && restart.height >= 34. && restart.y + restart.height <= step.y,
            "session restart {restart:?}, step into {step:?}"
        );
        for (phase, primary) in [
            (Phase::Running, "Pause (F6)"),
            (Phase::Starting, "Starting"),
            (Phase::Idle, "Start (F5)"),
        ] {
            ui.motion.update(&Snapshot {
                phase,
                attached: true,
                ..Default::default()
            });
            settle();
            let left = bounds(primary);
            let center = bounds(RESTART_SESSION);
            let right = bounds("Stop or Detach (Shift+F5)");
            assert!(
                left.width >= 64.
                    && left.x + left.width <= center.x
                    && center.x + center.width <= right.x
                    && right.width >= 50.
                    && right.x + right.width <= 250.,
                "{primary} {left:?}, restart {center:?}, stop {right:?}"
            );
        }
    }
}
