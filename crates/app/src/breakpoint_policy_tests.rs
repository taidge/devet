use super::*;

fn enter(app: &mut App, command: &str, value: &str) {
    app.cmd(command).unwrap();
    app.act(Action::Filter(value.into())).unwrap();
    app.cmd("choose").unwrap();
}

fn source(app: &App, file: &Path, line: usize, enable: Option<bool>) -> Action {
    Action::SourcePoint(
        app.debug.serial,
        file.to_owned(),
        line,
        app.debug.options(file, line),
        enable,
    )
}

fn mixed(win: &WindowApp, root: &Path) -> (App, PathBuf) {
    let file = root.join("sample.rs");
    std::fs::write(
        &file,
        "fn demo(n: u32) {\n    let a = n;\n    use_it(a);\n}\n",
    )
    .unwrap();
    let mut app = create(win, root);
    app.open(file.clone(), Some((2, 1))).unwrap();
    app.cmd("debugBreak").unwrap();
    app.show(Some((3, 1)));
    enter(&mut app, "debugCondition", "a > 0");
    enter(&mut app, "debugHitCount", "3");
    enter(&mut app, "debugLogPoint", "计数 {a}");
    enter(&mut app, "debugAddFunction", "demo");
    enter(&mut app, "debugFunctionCondition:demo", "n > 1");
    enter(&mut app, "debugAddFunction", "use_it");
    app.cmd("debugFunctionToggle:use_it").unwrap();
    app.act(source(&app, &file, 2, Some(false))).unwrap();
    assert!(!app.debug.muted);
    assert!(app.debug.options(&file, 2).disabled);
    assert!(!app.debug.options(&file, 3).disabled);
    assert_eq!(functions::enabled(&app.debug.functions).len(), 1);
    (app, file)
}

#[test]
fn muted_workspace_restores_the_same_individual_source_and_function_choices() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let store = devet_storage::Store::at(root.join("state"));
    let win = WindowApp::new();
    let (mut app, _) = mixed(&win, &root);
    let points = app.debug.points.clone();
    let settings = app.debug.settings.clone();
    let functions = app.debug.functions.clone();
    app.store = Some(store.clone());
    app.cmd("debugMute").unwrap();
    assert!(app.debug.muted);
    app.remember_checked().unwrap();
    assert!(store.load(&root).unwrap().breakpoints_muted);

    let next = WindowApp::new();
    let mut restored = create(&next, &root);
    restored.store = Some(store.clone());
    restored.restore(false);
    assert!(restored.debug.muted);
    assert_eq!(restored.debug.points, points);
    assert_eq!(restored.debug.settings, settings);
    assert_eq!(restored.debug.functions, functions);
    restored.cmd("debugMute").unwrap();
    assert!(!restored.debug.muted);
    assert_eq!(restored.debug.points, points);
    assert_eq!(restored.debug.settings, settings);
    assert_eq!(restored.debug.functions, functions);
    restored.remember_checked().unwrap();
    assert!(!store.load(&root).unwrap().breakpoints_muted);
}

#[test]
fn bulk_enable_and_disable_preserve_metadata_and_exception_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let (mut app, file) = mixed(&win, &root);
    let exceptions = vec![dap::ExceptionFilter {
        token: 8,
        id: "caught".into(),
        enabled: true,
        condition: "n > 0".into(),
        supports_condition: true,
        ..Default::default()
    }];
    app.debug.state.exception_filters = exceptions.clone();
    let mut log = app.debug.options(&file, 3);
    let mut functions = app.debug.functions.clone();
    for muted in [false, true] {
        if muted {
            app.cmd("debugMute").unwrap();
        }
        app.cmd("debugDisableAll").unwrap();
        assert_eq!(app.debug.muted, muted);
        assert_eq!(app.debug.points[&file], [2, 3]);
        assert!(app.debug.options(&file, 2).disabled);
        log.disabled = true;
        assert_eq!(app.debug.options(&file, 3), log);
        for point in &mut functions {
            point.enabled = false;
        }
        assert_eq!(app.debug.functions, functions);
        assert_eq!(app.debug.state.exception_filters, exceptions);

        app.cmd("debugEnableAll").unwrap();
        assert!(!app.debug.muted);
        assert_eq!(app.debug.points[&file], [2, 3]);
        assert_eq!(app.debug.options(&file, 2), PointOptions::default());
        log.disabled = false;
        assert_eq!(app.debug.options(&file, 3), log);
        for point in &mut functions {
            point.enabled = true;
        }
        assert_eq!(app.debug.functions, functions);
        assert_eq!(app.debug.state.exception_filters, exceptions);
    }
}

#[test]
fn source_actions_bind_the_original_options_and_only_activation_lifts_mute() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let (mut app, file) = mixed(&win, &root);
    let remove = source(&app, &file, 3, None);
    let disable = source(&app, &file, 3, Some(false));
    app.show(Some((3, 1)));
    enter(&mut app, "debugCondition", "a > 5");
    app.cmd("debugMute").unwrap();
    assert!(app.act(remove).is_err());
    assert!(app.act(disable).is_err());
    let mut log = app.debug.options(&file, 3);
    assert_eq!(log.condition, "a > 5");
    assert!(!log.disabled);
    let old = source(&app, &file, 2, Some(true));
    app.debug.serial += 1;
    app.debug.state.session_id = app.debug.serial;
    assert!(app.act(old).is_err());
    assert!(app.debug.muted && app.debug.options(&file, 2).disabled);

    let disable = source(&app, &file, 3, Some(false));
    app.act(disable.clone()).unwrap();
    assert!(app.act(disable).is_err());
    assert!(app.debug.muted);
    log.disabled = true;
    assert_eq!(app.debug.options(&file, 3), log);
    app.act(source(&app, &file, 3, Some(true))).unwrap();
    assert!(!app.debug.muted);
    log.disabled = false;
    assert_eq!(app.debug.options(&file, 3), log);
    assert!(app.debug.options(&file, 2).disabled);

    app.cmd("debugMute").unwrap();
    let remove = source(&app, &file, 3, None);
    app.act(remove.clone()).unwrap();
    assert!(app.act(remove).is_err());
    assert!(app.debug.muted);
    assert_eq!(app.debug.points[&file], [2]);
    assert_eq!(app.debug.options(&file, 3), PointOptions::default());
    app.cmd("debugBreak").unwrap();
    assert!(!app.debug.muted);
    assert_eq!(app.debug.points[&file], [2, 3]);
    app.cmd("debugMute").unwrap();
    let menu = app.open_gutter(false, 2, 16., 72.).unwrap();
    app.act(Action::Gutter(menu, GutterAction::Enable)).unwrap();
    assert!(!app.debug.muted);
    assert_eq!(app.debug.options(&file, 2), PointOptions::default());
}

#[test]
fn editing_a_muted_point_preserves_mute_but_new_or_reenabled_points_activate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let (mut app, file) = mixed(&win, &root);
    let stale = app.open_gutter(false, 3, 16., 72.).unwrap();
    app.cmd("debugMute").unwrap();
    assert!(
        app.act(Action::Gutter(stale, GutterAction::Remove))
            .is_err()
    );
    app.show(Some((3, 1)));
    enter(&mut app, "debugHitCount", "9");
    assert!(app.debug.muted);
    assert_eq!(app.debug.options(&file, 3).hit_condition, "9");
    app.cmd("debugFunctionToggle:use_it").unwrap();
    assert!(!app.debug.muted);
    assert_eq!(functions::enabled(&app.debug.functions).len(), 2);
    app.cmd("debugMute").unwrap();
    app.show(Some((1, 1)));
    enter(&mut app, "debugCondition", "n > 1");
    assert!(!app.debug.muted);
    assert_eq!(app.debug.points[&file], [1, 2, 3]);
    assert!(app.debug.options(&file, 2).disabled);
}
