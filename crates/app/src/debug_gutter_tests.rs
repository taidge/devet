use super::*;
use GutterAction::*;

fn source(win: &WindowApp, root: &Path) -> (App, PathBuf) {
    let root = dunce::canonicalize(root).unwrap();
    let path = root.join("demo.rs");
    std::fs::write(&path, "fn demo() {\n    let n = 1;\n    use_it(n);\n}\n").unwrap();
    let mut app = create(win, &root);
    app.open(path.clone(), Some((1, 1))).unwrap();
    (app, path)
}

fn menu(app: &mut App, peer: bool, line: usize) -> GutterMenu {
    let id = app.open_gutter(peer, line, 40., 160.).unwrap();
    let menu = app.ui.gutter.get_untracked().unwrap();
    assert_eq!((menu.id, menu.line), (id, line));
    menu
}

fn offers(menu: &GutterMenu, action: GutterAction) -> bool {
    menu.entries.iter().any(|(entry, _)| *entry == action)
}

fn invoke(app: &mut App, target: &GutterMenu, action: GutterAction) {
    assert!(offers(target, action), "{action:?} missing from {target:?}");
    app.act(Action::Gutter(target.id, action)).unwrap();
    assert!(app.ui.gutter.get_untracked().is_none());
}

#[test]
fn editing_a_peer_breakpoint_preserves_both_selections_and_disabled_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, path) = source(&win, tmp.path());
    app.active().unwrap().1.set_head(2, true);
    let left = app.tabs.active;
    app.cmd("split").unwrap();
    let right = app.tabs.open(tmp.path().join("right.rs"), "other\n".into());
    app.show(Some((1, 6)));
    app.active().unwrap().1.set_head(0, true);

    let check_panes = |app: &mut App| {
        assert!(app.panes.right);
        assert_eq!((app.tabs.active, app.panes.other), (Some(right), left));
        let (doc, ed) = app.active().unwrap();
        assert_eq!((ed.anchor, ed.head, ed.selected(doc)), (5, 0, "other"));
        let (doc, ed) = app.peer_editor().unwrap();
        assert_eq!((ed.anchor, ed.head, ed.selected(doc)), (0, 2, "fn"));
    };
    let initial = menu(&mut app, true, 3);
    check_panes(&mut app);
    assert!(!offers(&initial, Remove) && !offers(&initial, Disable));
    invoke(&mut app, &initial, Add);
    assert_eq!(app.debug.points[&path], [3]);
    let active = menu(&mut app, true, 3);
    assert!(!offers(&active, Add) && !offers(&active, Enable));
    invoke(&mut app, &active, Disable);
    assert!(app.debug.options(&path, 3).disabled);

    for (action, mode, initial, value) in [
        (Condition, "debugCondition", "", "n == 1"),
        (Log, "debugLogPoint", "", "计数 {n}"),
        (Hits, "debugHitCount", "", "2"),
        (Hits, "debugHitCount", "2", "0"),
        (Hits, "debugHitCount", "2", "7"),
    ] {
        let target = menu(&mut app, true, 3);
        assert!(offers(&target, Enable) && !offers(&target, Disable));
        invoke(&mut app, &target, action);
        assert_eq!(app.ui.palette.get_untracked(), mode);
        assert_eq!(app.ui.filter.get_untracked(), initial);
        app.act(Action::Filter(value.into())).unwrap();
        let result = app.cmd("choose");
        if value == "0" {
            assert!(result.is_err());
            assert_eq!(app.debug.options(&path, 3).hit_condition, "2");
        } else {
            result.unwrap();
        }
        assert!(app.debug.options(&path, 3).disabled);
        check_panes(&mut app);
    }
    let expected = PointOptions {
        disabled: true,
        condition: "n == 1".into(),
        hit_condition: "7".into(),
        log_message: "计数 {n}".into(),
        ..Default::default()
    };
    assert_eq!(app.debug.options(&path, 3), expected);
    assert_eq!(app.debug.points.len(), 1);
    assert_eq!(app.debug.points[&path], [3]);
    let disabled = menu(&mut app, true, 3);
    invoke(&mut app, &disabled, Enable);
    assert_eq!(
        app.debug.options(&path, 3),
        PointOptions {
            disabled: false,
            ..expected
        }
    );
    let enabled = menu(&mut app, true, 3);
    invoke(&mut app, &enabled, Remove);
    assert!(app.debug.settings.is_empty() && app.debug.points.is_empty());
    check_panes(&mut app);
}

#[test]
fn old_gutter_callbacks_and_prompts_cannot_retarget_a_changed_document() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, _) = source(&win, tmp.path());
    assert!(app.open_gutter(false, 0, 40., 160.).is_err());
    assert!(app.open_gutter(false, 100, 40., 160.).is_err());
    assert!(app.open_gutter(true, 2, 40., 160.).is_err());
    let old = menu(&mut app, false, 2);
    let current = menu(&mut app, false, 3);
    assert_ne!(old.id, current.id);
    assert!(app.act(Action::Gutter(old.id, Add)).is_err());
    app.act(Action::Gutter(old.id, Dismiss)).unwrap();
    assert_eq!(app.ui.gutter.get_untracked(), Some(current.clone()));
    app.act(Action::Gutter(current.id, Dismiss)).unwrap();
    assert!(app.ui.gutter.get_untracked().is_none());
    assert!(app.act(Action::Gutter(current.id, Add)).is_err());

    let stale = menu(&mut app, false, 3);
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "// before\n");
    app.edited();
    assert!(app.act(Action::Gutter(stale.id, Add)).is_err());
    let fresh = menu(&mut app, false, 4);
    invoke(&mut app, &fresh, Condition);
    app.act(Action::Filter("n == 1".into())).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "// changed while editing condition\n");
    app.edited();
    assert!(app.cmd("choose").is_err());
    assert!(app.debug.points.is_empty() && app.debug.settings.is_empty());
}

#[test]
fn gutter_run_uses_the_stop_and_frame_that_opened_the_menu() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, path) = source(&win, tmp.path());
    app.debug.state = dap::Snapshot {
        phase: Phase::Paused,
        thread: Some(8),
        frame: Some(3),
        stop_id: 12,
        frames: vec![dap::Frame {
            id: 3,
            path: Some(path.clone()),
            line: 1,
            ..Default::default()
        }],
        ..Default::default()
    };
    let old = menu(&mut app, false, 3);
    assert!(offers(&old, Run));
    app.debug.state.stop_id += 1;
    let error = app.act(Action::Gutter(old.id, Run)).unwrap_err();
    assert!(error.contains("menu"), "{error}");
    let old = menu(&mut app, false, 3);
    app.debug.state.frame = Some(9);
    assert_eq!(app.act(Action::Gutter(old.id, Run)).unwrap_err(), error);
    app.debug.state.frame = Some(3);
    let old = menu(&mut app, false, 3);
    app.debug.serial += 1;
    assert_eq!(app.act(Action::Gutter(old.id, Add)).unwrap_err(), error);
    app.debug.state.motion_pending = true;
    assert!(!offers(&menu(&mut app, false, 3), Run));
    app.debug.state.motion_pending = false;
    app.debug.state.run_target = Some(dap::RunTarget {
        path,
        line: 2,
        column: None,
    });
    assert!(!offers(&menu(&mut app, false, 3), Run));
    assert!(app.debug.points.is_empty());
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(doc), (1, 1));
}
