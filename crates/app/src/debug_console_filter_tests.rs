use super::*;
use devet_storage::Store;

fn apply(app: &mut App, value: &str) {
    field_change(app, Focus::ConsoleFilter, value);
    key(app, K::Enter);
    assert_eq!(app.focus, Focus::ConsoleFilter);
}

#[test]
fn independent_source_search_fuzzy_navigation_and_filtered_copy_agree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let file = root.join("文稿-记录.txt");
    std::fs::write(&file, "alpha\nbeta\ngamma\n").unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1020, 740, 1.).unwrap();
    let mut app = create(&win, &root);
    let ui = app.ui.debug.console;
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let mut rows: Vec<_> = (1..=240).map(|i| entry(i, &format!("event {i}"))).collect();
    rows[0].text = "🦀 文本记录".into();
    rows[202].text = "Failed to read".into();
    rows[202].source = Some(dap::ConsoleSource {
        script: None,
        path: file.clone(),
        line: 2,
        column: 3,
    });
    rows[202].count = 4;
    rows[203].text = "Failed to read ignored".into();
    rows[204].kind = ConsoleKind::Input;
    rows[204].text = "subtotal".into();
    rows[205].kind = ConsoleKind::Result;
    rows[205].text = "21".into();
    app.debug.state.console = Arc::new(rows);
    app.cmd("debugConsoleFind").unwrap();
    field_change(&mut app, Focus::ConsoleFind, "文录");
    assert_eq!(app.console.current, None);
    press(&mut app, "fuzzy");
    settle();
    assert_eq!(app.console.current, Some((1, 5)));
    assert_eq!(app.console.results.hits.len(), 2);
    key(&mut app, K::F3);
    settle();
    assert_eq!(app.console.start, 200);
    let source = &app.console.page()[2];
    assert_eq!(source.source_current, Some(0..13));
    assert_eq!(source.source_highlights, [0..3, 10..13]);
    assert_eq!(ui.offset(), 0.);
    app.cmd("debugConsoleFindFiles").unwrap();
    assert_eq!(app.console.results.hits, [(1, 5)]);
    app.cmd("debugConsoleFindFiles").unwrap();
    press(&mut app, "regex");
    assert!(app.console.options.regex && !app.console.options.fuzzy);
    press(&mut app, "fuzzy");
    assert!(!app.console.options.regex && app.console.options.fuzzy);
    app.cmd("debugConsoleFilter").unwrap();
    apply(&mut app, "failed, !ignored");
    settle();
    assert_eq!(ui.query.get_untracked(), "文录");
    assert_eq!(app.console.page().len(), 3);
    assert_eq!(app.console.page()[0].entry.id, 203);
    assert_eq!(app.console.start, 0);
    assert_eq!(app.console.results.hits.len(), 1);
    key(&mut app, K::Escape);
    assert!(!ui.filter_open.get_untracked() && app.console_visible());
    let copy = app.console_copy_text(None).unwrap();
    assert!(copy.starts_with("Failed to read ×4") && copy.ends_with(":2:3\n> subtotal\n21"));
    assert!(!copy.contains("ignored"));
    press(&mut app, "filter");
    assert_eq!(app.console.page().len(), 1);
    assert_eq!(
        app.console_copy_text(None).unwrap(),
        app.console_copy_text(Some(203)).unwrap()
    );
    assert_eq!(app.focus, Focus::ConsoleFind);
    assert!(app.console_key(&Key::Named(K::Enter), ModifiersState::CONTROL, false));
    let loc = app.location().unwrap();
    assert_eq!((loc.path, loc.line, loc.column), (file, 2, 3));
}

#[test]
fn filter_history_restores_the_draft_without_touching_evaluation_or_find() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    let ui = app.ui.debug.console;
    app.debug.history = vec!["subtotal".into()];
    app.cmd("debugConsoleShow").unwrap();
    field_change(&mut app, Focus::Console, "answer + 1");
    app.cmd("debugConsoleFind").unwrap();
    field_change(&mut app, Focus::ConsoleFind, "inspect");
    press(&mut app, "showFilter");
    apply(&mut app, "alpha");
    apply(&mut app, "beta");
    field_change(&mut app, Focus::ConsoleFilter, "temporary");
    key(&mut app, K::ArrowUp);
    assert_eq!(ui.filter_text.get_untracked(), "beta");
    press(&mut app, "prevFilter");
    assert_eq!(ui.filter_text.get_untracked(), "alpha");
    press(&mut app, "nextFilter");
    key(&mut app, K::ArrowDown);
    assert_eq!(ui.filter_text.get_untracked(), "temporary");
    assert_eq!(app.saved_console_filter().history, ["beta", "alpha"]);
    key(&mut app, K::Enter);
    assert_eq!(
        app.saved_console_filter().history,
        ["temporary", "beta", "alpha"]
    );
    key(&mut app, K::Tab);
    assert_eq!(app.focus, Focus::Console);
    assert_eq!(ui.expression.get_untracked(), "answer + 1");
    assert_eq!(ui.query.get_untracked(), "inspect");
    assert_eq!(app.debug.history, ["subtotal"]);
    assert!(app.debug.state.console.is_empty());
    press(&mut app, "clearFilter");
    assert_eq!(app.saved_console_filter().history.len(), 3);
    assert!(app.saved_console_filter().value.is_empty());
    press(&mut app, "clearHistory");
    assert_eq!(app.saved_console_filter(), Default::default());
}

#[test]
fn workspace_switch_discards_late_filter_events_and_never_persists_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let other = root.join("other");
    std::fs::create_dir(&other).unwrap();
    let store = Store::at(root.join("state"));
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.store = Some(store.clone());
    app.debug.history = vec!["transient-expression".into()];
    app.debug.state.console = Arc::new(vec![entry(1, "transient-output")]);
    app.cmd("debugConsoleShow").unwrap();
    field_change(&mut app, Focus::Console, "transient-draft");
    field_change(&mut app, Focus::ConsoleFind, "transient-query");
    app.cmd("debugConsoleFilter").unwrap();
    apply(&mut app, "server");
    field_change(&mut app, Focus::ConsoleFilter, "client,!slow");
    let late = app.console.sequence;
    let epoch = app.console.epoch;
    app.folder(other.clone());
    let saved = store.load(&root).unwrap();
    assert_eq!(saved.console_filter.history, ["client,!slow", "server"]);
    assert!(
        !serde_json::to_string(&saved)
            .unwrap()
            .contains("transient-")
    );
    assert!(!app.restore(false));
    app.cmd("debugConsoleFilter").unwrap();
    assert!(app.ui.debug.console.filter_text.get_untracked().is_empty());
    field_change(&mut app, Focus::ConsoleFilter, "other");
    app.console_filter_due(late);
    assert!(app.console.filters.saved.value.is_empty());
    key(&mut app, K::Enter);
    app.act(Action::Console(epoch, None, "clearHistory"))
        .unwrap();
    assert_eq!(app.saved_console_filter().history, ["other"]);
    app.folder(root.clone());
    app.restore(false);
    assert_eq!(
        app.ui.debug.console.filter_text.get_untracked(),
        "client,!slow"
    );
    assert!(app.ui.debug.console.filter_open.get_untracked());
    assert_eq!(
        app.saved_console_filter().history,
        ["client,!slow", "server"]
    );
    app.cmd("debugConsoleClearFilterHistory").unwrap();
    assert_eq!(
        store.load(&root).unwrap().console_filter,
        Default::default()
    );
    assert_eq!(
        store.load(&other).unwrap().console_filter.history,
        ["other"]
    );
}

#[test]
fn filter_debounce_only_commits_the_latest_query_and_survives_debug_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.cmd("debugConsoleFilter").unwrap();
    field_change(&mut app, Focus::ConsoleFilter, "pro");
    let stale = app.console.sequence;
    field_change(&mut app, Focus::ConsoleFilter, "probe");
    app.console_filter_due(stale);
    assert!(app.console.filters.saved.history.is_empty());
    let start = std::time::Instant::now();
    while app.console.filters.saved.value != "probe" {
        app.poll();
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        thread::sleep(std::time::Duration::from_millis(8));
    }
    app.reset_console(false);
    assert_eq!(app.saved_console_filter().history, ["probe"]);
    app.debug.state.console = Arc::new(vec![entry(1, "nothing"), entry(2, "probe 3")]);
    app.console_snapshot(true);
    assert_eq!(app.console.page().len(), 1);
    assert_eq!(app.console.page()[0].entry.id, 2);
    apply(&mut app, &"x".repeat(4097));
    assert_eq!(app.ui.debug.console.filter_text.get_untracked(), "probe");
    assert_eq!(app.saved_console_filter().history, ["probe"]);
}
