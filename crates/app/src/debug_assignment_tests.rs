use super::*;
use dap::{PausedAt, ValueTarget};

fn paused(win: &WindowApp, root: &Path) -> App {
    let mut app = create(win, root);
    app.debug.serial = 11;
    app.debug.state = dap::Snapshot {
        session_id: app.debug.serial,
        phase: Phase::Paused,
        thread: Some(6),
        stop_id: 12,
        frame: Some(21),
        frames: vec![
            dap::Frame {
                id: 21,
                name: "demo::计算".into(),
                path: Some(root.join("src/计数.rs")),
                line: 14,
                column: 8,
                ..Default::default()
            },
            dap::Frame {
                id: 22,
                name: "runtime".into(),
                ..Default::default()
            },
            dap::Frame {
                id: 23,
                name: "entry\npoint".into(),
                source_name: "<generated>".into(),
                line: 9,
                ..Default::default()
            },
        ],
        supports_set_variable: true,
        supports_set_expression: true,
        variables: vec![
            dap::Variable {
                name: "Locals".into(),
                ..Default::default()
            },
            dap::Variable {
                name: "counter".into(),
                value: "12".into(),
                depth: 1,
                target: 71,
                has_parent: true,
                ..Default::default()
            },
        ],
        watch_version: 4,
        watches: vec![Watch {
            id: "counter".into(),
            expression: "item.count".into(),
            value: Some("23".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    app.debug_sidebar();
    app
}

fn edit(app: &App, target: ValueTarget) -> Action {
    Action::EditDebugValue(
        app.debug.serial,
        app.debug.state.paused_at().unwrap(),
        target,
    )
}

fn watch(version: u64) -> ValueTarget {
    ValueTarget::Watch {
        version,
        id: "counter".into(),
        expression: "item.count".into(),
    }
}

fn choose(app: &mut App) -> Result<(), String> {
    app.act(Action::Cmd("choose".into()))
}

#[test]
fn write_picker_distinguishes_equal_expressions_and_preserves_the_raw_target() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = paused(&win, root.path());
    let mut other = Watch::new("item.count".into());
    let id = other.id.clone();
    other.value = Some("57".into());
    app.debug.state.watches.push(other);
    app.cmd("debugSetValue").unwrap();
    app.act(Action::Filter("item.count".into())).unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].label.contains("#1") && rows[1].label.contains("#2"));
    let second = rows[1].action.clone();
    assert!(
        second
            == edit(
                &app,
                ValueTarget::Watch {
                    version: 4,
                    id,
                    expression: "item.count".into()
                }
            )
    );
    app.act(second.clone()).unwrap();
    assert_eq!(app.ui.filter.get_untracked(), "57");
    app.cmd("dismiss").unwrap();
    app.debug.state.watches[1].read_only = true;
    assert!(app.act(second).is_err());
    app.act(edit(&app, watch(4))).unwrap();
    assert_eq!(app.ui.filter.get_untracked(), "23");
}

#[test]
fn watch_children_with_duplicate_labels_use_the_exact_expression_and_current_key() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = paused(&window, dir.path());
    let watch = &mut app.debug.state.watches[0];
    watch.node.expanded = true;
    watch.children = [(101, "a.left", "17"), (102, "a.right", "29")]
        .into_iter()
        .map(|(key, expr, value)| dap::WatchChild {
            name: "field".into(),
            expression: Some(expr.into()),
            value: value.into(),
            depth: 1,
            node: dap::WatchNode {
                key,
                ..Default::default()
            },
            ..Default::default()
        })
        .collect();
    let target = ValueTarget::WatchChild {
        version: 4,
        key: 102,
    };
    let old = edit(&app, target.clone());
    app.debug.state.supports_set_expression = false;
    // The adapter can set ordinary variables but has no setExpression.
    assert!(app.act(old.clone()).is_err());
    app.debug.state.supports_set_expression = true;
    app.cmd("debugSetValue").unwrap();
    app.act(Action::Filter("a.right".into())).unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].action == old);
    choose(&mut app).unwrap();
    assert_eq!(app.ui.filter.get_untracked(), "29");
    app.act(Action::Filter("47".into())).unwrap();
    // A refreshed row with identical text cannot inherit an old write.
    app.debug.state.watches[0].children[1].node.key = 103;
    assert!(choose(&mut app).is_err());
    assert!(app.act(old).is_err());
    assert!(app.debug.state.value_write.is_none());
    assert_eq!(app.debug.state.watches[0].children[1].value, "29");
}

#[test]
fn stack_text_is_in_frame_order_and_bound_to_the_original_pause() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = paused(&win, root.path());
    let session = app.debug.serial;
    let at = app.debug.state.paused_at().unwrap();
    let text = app.debug_stack_text(session, at).unwrap();
    let first = format!(
        "demo::计算 ({}:14)",
        root.path().join("src/计数.rs").display()
    );
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        [first.as_str(), "runtime", "entry point (<generated>:9)"]
    );
    assert!(app.debug_stack_text(session - 1, at).is_err());
    for stale in [
        PausedAt {
            frame: Some(22),
            ..at
        },
        PausedAt { thread: 7, ..at },
        PausedAt { stop_id: 11, ..at },
    ] {
        assert!(app.debug_stack_text(session, stale).is_err());
        assert!(
            app.act(Action::EditDebugValue(
                session,
                stale,
                ValueTarget::Variable(71)
            ))
            .is_err()
        );
    }
    app.debug.state.phase = Phase::Running;
    assert!(app.debug_stack_text(session, at).is_err());
    assert!(app.ui.palette.get_untracked().is_empty());
}

#[test]
fn picker_finds_writable_scope_and_watch_rows_and_expires_after_a_watch_change() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = paused(&win, root.path());
    app.debug.state.variables.push(dap::Variable {
        name: "constant".into(),
        target: 72,
        depth: 1,
        has_parent: true,
        read_only: true,
        ..Default::default()
    });
    app.cmd("debugSetValue").unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 2);
    app.act(Action::Filter("LOCALS".into())).unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].action == edit(&app, ValueTarget::Variable(71)));
    app.act(Action::Filter("item.count".into())).unwrap();
    choose(&mut app).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugValue");
    assert_eq!(app.ui.filter.get_untracked(), "23");
    app.act(Action::Filter("19".into())).unwrap();
    app.debug.state.watch_version += 1;
    assert!(choose(&mut app).is_err());
    assert!(app.ui.palette.get_untracked().is_empty());
    assert!(app.debug.state.value_write.is_none());
}

#[test]
fn edit_rejects_read_only_missing_and_outdated_targets_without_opening_a_draft() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = paused(&win, root.path());
    let variable = edit(&app, ValueTarget::Variable(71));
    let expression = edit(&app, watch(4));
    assert!(app.act(edit(&app, ValueTarget::Variable(0))).is_err());
    assert!(app.act(edit(&app, ValueTarget::Variable(99))).is_err());
    assert!(app.act(edit(&app, watch(3))).is_err());
    app.debug.state.variables[1].read_only = true;
    app.debug.state.watches[0].read_only = true;
    assert!(app.act(variable.clone()).is_err());
    assert!(app.act(expression.clone()).is_err());
    app.debug.state.variables[1].read_only = false;
    app.debug.state.watches[0].read_only = false;
    app.debug.state.supports_set_variable = false;
    app.debug.state.supports_set_expression = false;
    assert!(app.act(variable.clone()).is_err());
    assert!(app.act(expression.clone()).is_err());
    app.debug.state.supports_set_variable = true;
    app.debug.state.supports_set_expression = true;
    app.debug.state.watches[0].error = true;
    assert!(app.act(expression).is_err());
    app.debug.state.value_write = Some(dap::ValueWrite {
        at: app.debug.state.paused_at().unwrap(),
        token: 30,
        target: ValueTarget::Variable(71),
        result: None,
    });
    assert!(app.act(variable.clone()).is_err());
    app.debug.state.value_write = None;
    app.debug.serial += 1;
    app.debug.state.session_id = app.debug.serial;
    assert!(app.act(variable).is_err());
    assert!(app.ui.palette.get_untracked().is_empty());
}

#[test]
fn prefilled_values_cancel_or_validate_without_writing_to_a_different_frame() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = paused(&win, root.path());
    app.act(edit(&app, watch(4))).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugValue");
    assert_eq!(app.ui.filter.get_untracked(), "23");
    app.act(Action::Filter("456".into())).unwrap();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.debug.state.watches[0].value.as_deref(), Some("23"));

    let variable = edit(&app, ValueTarget::Variable(71));
    app.act(variable.clone()).unwrap();
    assert_eq!(app.ui.filter.get_untracked(), "12");
    choose(&mut app).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    app.act(variable).unwrap();
    app.act(Action::Filter(String::new())).unwrap();
    assert!(choose(&mut app).is_err());
    assert_eq!(app.ui.palette.get_untracked(), "debugValue");
    app.act(Action::Filter("117".into())).unwrap();
    app.debug.state.frame = Some(22);
    assert!(choose(&mut app).is_err());
    assert_eq!(app.debug.state.variables[1].value, "12");
    assert!(app.debug.state.value_write.is_none());
}

fn value_is(state: &dap::Snapshot, expected: &str) -> bool {
    let matches = |value: &str| value.split_whitespace().next_back() == Some(expected);
    state
        .variables
        .iter()
        .any(|v| v.name == "subtotal" && matches(&v.value))
        && state.watches.iter().any(|w| {
            w.expression == "subtotal" && !w.error && w.value.as_deref().is_some_and(matches)
        })
}

/// A fresh launch of the local child built by the enclosing ignored test.
/// Use the one-shot cursor target so the second invocation can exit freely.
pub(super) fn verify_real_assignment(app: &mut App, source: &Path) {
    app.cmd("debugClear").unwrap();
    app.cmd("debugClearWatch").unwrap();
    app.open(source.to_owned(), Some((4, 20))).unwrap();
    app.cmd("debugWatch").unwrap();
    app.cmd("debugRunToCursor").unwrap();
    wait(app, "subtotal and watch before assignment", |s| {
        s.phase == Phase::Paused
            && !s.motion_pending
            && s.run_target.is_none()
            && selected(s).is_some()
            && value_is(s, "5")
    });
    let state = &app.debug.state;
    let at = state.paused_at().unwrap();
    assert_eq!(selected(state).unwrap().line, 4);
    let stack = app.debug_stack_text(app.debug.serial, at).unwrap();
    assert_eq!(stack.lines().count(), state.frames.len());
    assert!(stack.lines().next().unwrap().contains("probe.rs:4)"));
    let variable = state
        .variables
        .iter()
        .find(|v| v.name == "subtotal")
        .unwrap();
    let target = ValueTarget::Variable(variable.target);
    if state.can_set_value(&target) {
        app.act(edit(app, target.clone())).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "debugValue");
        let invalid = "not_an_integer";
        app.act(Action::Filter(invalid.into())).unwrap();
        let original_submit = app.ui.choices.get_untracked()[0].action.clone();
        choose(app).unwrap();
        // No poll between Enter presses: the adapter cannot yet have updated
        // the UI. A second Enter must not dispatch another write.
        assert!(app.ui.choices.get_untracked()[0].action == Action::DebugStepNotice);
        choose(app).unwrap();
        wait(app, "adapter rejection", |s| {
            s.value_write.as_ref().is_some_and(|w| w.result.is_some())
        });
        let failed = app.debug.state.value_write.as_ref().unwrap();
        let previous = failed.token;
        assert_eq!(failed.target, target);
        let error = failed.result.as_ref().unwrap().as_ref().unwrap_err();
        assert!(!error.is_empty());
        assert_eq!(app.ui.palette.get_untracked(), "debugValue");
        assert_eq!(app.ui.filter.get_untracked(), invalid);
        assert!(value_is(&app.debug.state, "5"));
        eprintln!("LLDB rejected invalid subtotal and retained the draft: {error}");
        assert!(app.act(original_submit).is_err());

        app.act(Action::Filter("37".into())).unwrap();
        choose(app).unwrap();
        choose(app).unwrap();
        wait(app, "corrected subtotal assignment", |s| {
            s.value_write
                .as_ref()
                .is_some_and(|w| w.token != previous && w.result.is_some())
        });
        let applied = app.debug.state.value_write.as_ref().unwrap();
        assert_eq!(applied.target, target);
        assert_eq!(applied.at, at);
        assert_eq!(applied.result, Some(Ok(())));
        wait(app, "refreshed scope and watch", |s| value_is(s, "37"));
        assert_eq!(app.debug.state.paused_at(), Some(at));
        assert!(app.ui.palette.get_untracked().is_empty());
        eprintln!("LLDB subtotal assignment refreshed local and watch: 5 → 37");
    } else {
        eprintln!(
            "LLDB subtotal unavailable for assignment: setVariable={}, setExpression={}, readOnly={}, parent={}, evaluateName={}",
            state.supports_set_variable,
            state.supports_set_expression,
            variable.read_only,
            variable.has_parent,
            variable.has_evaluate_name
        );
    }
    app.cmd("debugStart").unwrap();
    wait(app, "exit after assignment", |s| {
        s.phase == Phase::Ended || s.stop_id > at.stop_id
    });
    assert_eq!(app.debug.state.phase, Phase::Ended);
    assert!(app.debug.client.is_none());
    app.cmd("debugClearWatch").unwrap();
}
