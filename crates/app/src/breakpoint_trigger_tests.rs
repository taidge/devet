use super::*;

fn pair(window: &WindowApp, root: &Path) -> (App, PathBuf, PathBuf) {
    let root = dunce::canonicalize(root).unwrap();
    let first = root.join("one/demo.rs");
    let second = root.join("two/demo.rs");
    for file in [&first, &second] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            file,
            "fn demo(n: i32) {\n    first(n);\n    second(n);\n    third(n);\n}\n",
        )
        .unwrap();
    }
    let mut app = create(window, &root);
    app.open(first.clone(), Some((2, 1))).unwrap();
    app.cmd("debugBreak").unwrap();
    app.open(second.clone(), Some((1, 1))).unwrap();
    (app, first, second)
}

fn identity(app: &App, path: &Path, line: usize) -> u64 {
    let id = app.debug.options(path, line).point_id;
    assert_ne!(id, 0, "{}:{line}", path.display());
    id
}

fn first_choice(app: &mut App, line: usize) -> Action {
    let menu = app.open_gutter(false, line, 15., 160.).unwrap();
    app.act(Action::Gutter(menu, GutterAction::Trigger))
        .unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugTrigger");
    app.ui.choices.get_untracked()[0].action.clone()
}

#[test]
fn picker_creates_and_clears_a_cross_file_dependency_without_moving_the_cursor() {
    let tmp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, first, second) = pair(&window, tmp.path());
    let choose = first_choice(&mut app, 3);
    app.act(choose.clone()).unwrap();
    assert_eq!(app.debug.points[&second], [3]);
    let parent = identity(&app, &first, 2);
    assert_ne!(parent, identity(&app, &second, 3));
    assert_eq!(app.debug.options(&second, 3).triggered_by, Some(parent));
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(doc), (1, 1));
    assert!(app.act(choose).is_err());
    let clear = first_choice(&mut app, 3);
    app.act(clear).unwrap();
    assert_eq!(app.debug.points[&second], [3]);
    assert_eq!(app.debug.options(&second, 3).triggered_by, None);
    assert!(!app.debug.options(&second, 3).disabled);
}

#[test]
fn trigger_chain_rejects_cycles_and_restores_links_but_not_previous_session_hits() {
    let tmp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, first, second) = pair(&window, tmp.path());
    app.set_trigger(second.clone(), 3, Some((first.clone(), 2)))
        .unwrap();
    app.set_trigger(first.clone(), 4, Some((second.clone(), 3)))
        .unwrap();
    let a = identity(&app, &first, 2);
    let b = identity(&app, &second, 3);
    let c = identity(&app, &first, 4);
    assert!(a != b && b != c && a != c);
    let before = app.debug.settings.clone();
    for source in [2, 4] {
        assert!(
            app.set_trigger(first.clone(), 2, Some((first.clone(), source)))
                .is_err()
        );
        assert_eq!(app.debug.settings, before);
    }
    app.debug.state.triggered.insert(b, a);
    app.debug.state.triggered.insert(c, b);
    let store = devet_storage::Store::at(tmp.path().join("state"));
    app.store = Some(store.clone());
    app.remember_checked().unwrap();
    let next = WindowApp::new();
    let mut restored = create(&next, &app.root);
    restored.store = Some(store);
    restored.restore(false);
    assert!(restored.debug.state.triggered.is_empty());
    assert_eq!(restored.debug.settings, before);
    assert_eq!(restored.debug.options(&second, 3).triggered_by, Some(a));
    assert_eq!(restored.debug.options(&first, 4).triggered_by, Some(b));

    // The prerequisite moves with its text. Only its direct dependent is
    // disarmed on removal; later links still refer to the same identity.
    restored.open(first.clone(), Some((1, 1))).unwrap();
    let (doc, ed) = restored.active().unwrap();
    ed.insert(doc, "// intro\n");
    restored.edited();
    assert_eq!(identity(&restored, &first, 3), a);
    assert_eq!(identity(&restored, &first, 5), c);
    let remove = Action::SourcePoint(
        restored.debug.serial,
        first.clone(),
        3,
        restored.debug.options(&first, 3),
        None,
    );
    restored.act(remove).unwrap();
    let middle = restored.debug.options(&second, 3);
    assert!(middle.disabled);
    assert_eq!(middle.triggered_by, None);
    assert_eq!(middle.point_id, b);
    assert_eq!(restored.debug.options(&first, 5).triggered_by, Some(b));
    assert_eq!(restored.debug.points[&first], [5]);
}

#[test]
fn trigger_replaces_conditional_settings_and_logpoints_cannot_be_prerequisites() {
    let tmp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, first, second) = pair(&window, tmp.path());
    app.show(Some((3, 1)));
    enter(&mut app, "debugCondition", "n > 1").unwrap();
    enter(&mut app, "debugHitCount", "4").unwrap();
    enter(&mut app, "debugLogPoint", "n={n}").unwrap();
    let parent = Some((first.clone(), 2));
    app.set_trigger(second.clone(), 3, parent.clone()).unwrap();
    let point = app.debug.options(&second, 3);
    assert_eq!(point.triggered_by, Some(identity(&app, &first, 2)));
    assert!(
        point.condition.is_empty()
            && point.hit_condition.is_empty()
            && point.log_message.is_empty()
    );
    enter(&mut app, "debugCondition", "n > 2").unwrap();
    assert_eq!(app.debug.options(&second, 3).triggered_by, None);
    app.set_trigger(second.clone(), 3, parent.clone()).unwrap();
    app.open(first.clone(), Some((2, 1))).unwrap();
    enter(&mut app, "debugLogPoint", "trace {n}").unwrap();
    let child = app.debug.options(&second, 3);
    assert!(child.disabled && child.triggered_by.is_none());
    assert!(app.set_trigger(second.clone(), 3, parent).is_err());
    assert_eq!(app.debug.options(&second, 3), child);
}

#[test]
fn picker_rejects_an_old_choice_after_reopening_editing_or_removing_the_source() {
    let tmp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, first, second) = pair(&window, tmp.path());
    let old = first_choice(&mut app, 3);
    app.act(Action::Cmd("dismiss".into())).unwrap();
    let fresh = first_choice(&mut app, 3);
    assert!(app.act(old).is_err());
    app.act(Action::Filter("no matching file".into())).unwrap();
    assert!(app.ui.choices.get_untracked().is_empty());
    assert!(app.act(fresh.clone()).is_err());
    app.act(Action::Filter("ONE demo.rs".into())).unwrap();
    assert!(app.ui.choices.get_untracked()[0].action == fresh);
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "// changed\n");
    app.edited();
    assert!(app.act(fresh).is_err());
    app.act(Action::Cmd("dismiss".into())).unwrap();
    let old_session = first_choice(&mut app, 4);
    app.debug.serial += 1;
    app.debug.state.session_id = app.debug.serial;
    assert!(app.act(old_session).is_err());
    app.act(Action::Cmd("dismiss".into())).unwrap();
    let stale = first_choice(&mut app, 4);
    app.toggle_point(first, 2).unwrap();
    assert!(app.act(stale).is_err());
    assert!(!app.debug.points.contains_key(&second));
    assert!(app.debug.points.is_empty());
}

/// Reuse the two-invocation probe from the ignored LLDB integration test.
/// A temporary stop at the end of the first invocation observes the session
/// before the condition is true, without racing the initial setBreakpoints.
pub(super) fn verify_real_trigger(app: &mut App, source: &Path) {
    app.cmd("debugClear").unwrap();
    app.open(source.to_owned(), Some((3, 1))).unwrap();
    enter(app, "debugCondition", "input == 17").unwrap();
    app.set_trigger(source.to_owned(), 4, Some((source.to_owned(), 3)))
        .unwrap();
    let parent = identity(app, source, 3);
    let child = identity(app, source, 4);
    assert_eq!(app.debug.options(source, 4).triggered_by, Some(parent));
    app.show(Some((5, 1)));
    app.cmd("debugRunToCursor").unwrap();
    wait(app, "first call before the trigger", |s| {
        s.phase == Phase::Paused && selected(s).is_some()
    });
    assert_eq!(selected(&app.debug.state).unwrap().line, 5);
    assert!(app.debug.state.triggered.is_empty());
    wait(app, "only prerequisite installed", |s| {
        locate(&s.verified, source) == [3]
    });
    let first = app.debug.state.stop_id;
    app.cmd("debugStart").unwrap();
    wait(app, "prerequisite in second call", |s| {
        s.stop_id > first && selected(s).is_some()
    });
    assert_eq!(selected(&app.debug.state).unwrap().line, 3);
    wait(app, "dependent armed on the same stop", |s| {
        s.triggered.get(&child) == Some(&parent) && locate(&s.verified, source) == [3, 4]
    });
    let second = app.debug.state.stop_id;
    app.cmd("debugStart").unwrap();
    wait(app, "dependent after conditional breakpoint", |s| {
        s.stop_id > second && selected(s).is_some()
    });
    assert_eq!(selected(&app.debug.state).unwrap().line, 4);
    assert_eq!(app.debug.state.triggered.get(&child), Some(&parent));
    app.cmd("debugStart").unwrap();
    wait(app, "end of trigger probe", |s| s.phase == Phase::Ended);
    eprintln!(
        "LLDB conditional trigger · first call skipped 4 → cursor 5 → hit 3 → armed and hit 4 → exit"
    );
}
