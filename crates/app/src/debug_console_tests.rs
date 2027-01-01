use super::*;
#[path = "debug_console_filter_tests.rs"]
mod filtering;

fn entry(id: u64, text: &str) -> ConsoleEntry {
    ConsoleEntry {
        id,
        kind: ConsoleKind::Stdout,
        text: text.into(),
        spans: Vec::new(),
        count: 1,
        source: None,
    }
}
fn field_change(app: &mut App, focus: Focus, text: &str) {
    let ui = app.ui.debug.console;
    set(
        match focus {
            Focus::Console => ui.expression,
            Focus::ConsoleFind => ui.query,
            Focus::ConsoleFilter => ui.filter_text,
            _ => panic!("Expected a console field"),
        },
        text.to_owned(),
    );
    app.act(Action::FieldChanged(focus)).unwrap();
}
fn press(app: &mut App, cmd: &'static str) {
    app.act(Action::Console(app.console.epoch, None, cmd))
        .unwrap();
}
fn key(app: &mut App, key: K) {
    assert!(app.console_key(&Key::Named(key), ModifiersState::default(), false));
}
#[test]
fn styled_console_rows_preserve_plain_text_coordinates_and_copy_after_refiltering() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1050, 740, 1.).unwrap();
    let mut app = create(&win, temp.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let mut row = entry(8, "🦀 log: 颜色 ready");
    let left = row.text.find("颜色").unwrap();
    let right = row.text.find("ready").unwrap();
    row.spans = vec![
        dap::ConsoleSpan {
            range: left..right,
            style: dap::ConsoleStyle {
                foreground: Some(dap::ConsoleColor::Indexed(202)),
                underline: true,
                ..Default::default()
            },
        },
        dap::ConsoleSpan {
            range: right..row.text.len(),
            style: dap::ConsoleStyle {
                background: Some(dap::ConsoleColor::Rgb(16, 68, 33)),
                bold: true,
                ..Default::default()
            },
        },
    ];
    row.count = 2;
    app.debug.state.console = Arc::new(vec![entry(7, "ignore"), row.clone()]);
    app.cmd("debugConsoleFind").unwrap();
    field_change(&mut app, Focus::ConsoleFind, "色 rea");
    press(&mut app, "showFilter");
    field_change(&mut app, Focus::ConsoleFilter, "log");
    key(&mut app, K::Enter);
    settle();
    let [painted] = app.console.page() else {
        panic!("expected just the colored row")
    };
    assert_eq!(painted.entry, row);
    assert_eq!(painted.current, Some((left + '颜'.len_utf8())..(right + 3)));
    assert_eq!(
        app.console_copy_text(None).unwrap(),
        "🦀 log: 颜色 ready ×2"
    );
    assert_eq!(
        app.console_copy_text(Some(8)).unwrap(),
        "🦀 log: 颜色 ready ×2"
    );
    press(&mut app, "clear");
    settle();
    assert!(app.console.page().is_empty());
    assert!(app.console_copy_text(Some(8)).is_err());
}

#[test]
fn console_button_stays_in_the_sidebar_with_a_full_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1020, 830, 1.).unwrap();
    let mut app = create(&win, temp.path());
    app.cmd("debug").unwrap();
    app.debug.state.output = vec!["a".repeat(120); 100];
    app.debug_sidebar();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let named = |label: &str| {
        let tree = win.app().tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(label) {
                return id;
            }
            stack.extend_from_slice(&node.children);
        }
        panic!("missing {label}")
    };
    let launch = named("Show Debug Console Panel (Ctrl+Alt+Y)");
    for _ in 0..2 {
        let (tx, rx) = mpsc::channel();
        app.scope
            .request(Query::Bounds(launch), move |result| {
                if let Ok(QueryValue::Bounds(r)) = result {
                    tx.send(r).unwrap();
                }
            })
            .unwrap();
        settle();
        let rect = rx.try_recv().unwrap();
        assert!(rect.width >= 18. && rect.x + rect.width <= 302., "{rect:?}");
        win.app()
            .dispatch(
                named("Toggle recent or all sidebar output"),
                glory::render::Event::Activate,
            )
            .unwrap();
        settle();
    }
    win.app()
        .dispatch(launch, glory::render::Event::Activate)
        .unwrap();
    app.poll();
    assert!(app.console_visible());
}

#[test]
fn mounted_console_finds_across_pages_and_jumps_back_from_unicode_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let from = root.join("main.txt");
    let to = root.join("输出.txt");
    std::fs::write(&from, "before\n").unwrap();
    std::fs::write(&to, "first\n🚀target\n").unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1130, 720, 1.).unwrap();
    let mut app = create(&win, &root);
    app.open(from.clone(), Some((1, 3))).unwrap();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let mut lines: Vec<_> = (1..=243).map(|i| entry(i, &format!("line {i}"))).collect();
    lines[1].text = "🧪 Match".into();
    lines[213].text = "match source".into();
    lines[213].source = Some(dap::ConsoleSource {
        script: None,
        path: "输出.txt".into(),
        line: 2,
        column: 3,
    });
    lines[213].count = 3;
    lines[213].kind = ConsoleKind::Stderr;
    assert_eq!(copy_line(&lines[213]), "match source ×3  输出.txt:2:3");
    app.debug.state.console = Arc::new(lines);
    app.act(Action::Cmd("debugConsoleShow".into())).unwrap();
    assert_eq!(app.focus, Focus::Console);
    assert_eq!(app.console.page().len(), 100);
    assert_eq!(app.console.page().last().unwrap().entry.id, 243);
    settle();
    let ui = app.ui.debug.console;
    for node in [ui.input, ui.find, ui.list] {
        let (tx, rx) = mpsc::channel();
        app.scope
            .request(Query::Bounds(node.get_untracked().unwrap()), move |r| {
                if let Ok(QueryValue::Bounds(rect)) = r {
                    tx.send(rect).unwrap();
                }
            })
            .unwrap();
        settle();
        let rect = rx.try_recv().unwrap();
        assert!(rect.width > 70. && rect.height > 12., "{rect:?}");
    }
    press(&mut app, "older");
    assert_eq!(app.console.start, 43);
    press(&mut app, "newer");
    assert_eq!(app.console.start, 143);
    let epoch = app.console.epoch;
    field_change(&mut app, Focus::ConsoleFind, "match");
    settle();
    assert_eq!(app.console.current, Some((2, 5)));
    assert_eq!(app.console.start, 0);
    key(&mut app, K::F3);
    settle();
    assert_eq!(app.console.current, Some((214, 0)));
    assert_eq!(app.console.start, 200);
    press(&mut app, "filter");
    assert_eq!(app.console.page().len(), 2);
    press(&mut app, "case");
    assert_eq!(app.console.current, Some((214, 0)));
    press(&mut app, "regex");
    field_change(&mut app, Focus::ConsoleFind, "[");
    assert!(app.console.error.is_some());
    assert!(app.console.current.is_none());
    field_change(&mut app, Focus::ConsoleFind, "m[a-z]+ source");
    assert_eq!(app.console.page().len(), 1);
    press(&mut app, "category");
    assert!(app.console.page().is_empty());
    press(&mut app, "category");
    assert_eq!(app.console.options.category, Category::Stderr);
    app.act(Action::Console(epoch, Some(214), "source"))
        .unwrap();
    let loc = app.location().unwrap();
    assert_eq!((loc.path, loc.line, loc.column), (to, 2, 3));
    app.cmd("back").unwrap();
    assert_eq!(app.location().unwrap().path, from);
    app.cmd("hidePanel").unwrap();
    app.act(Action::Console(epoch, Some(214), "source"))
        .unwrap();
    assert_eq!(app.location().unwrap().path, from);
    app.cmd("debugConsoleShow").unwrap();
    app.act(Action::Console(epoch, None, "clear")).unwrap();
    assert_eq!(app.debug.state.console.len(), 243);
    app.cmd("debugConsoleFind").unwrap();
    key(&mut app, K::Escape);
    assert_eq!(app.focus, Focus::Console);
    assert!(ui.query.get_untracked().is_empty());
    key(&mut app, K::Escape);
    assert!(!app.console_visible());
}

#[test]
fn history_restores_draft_and_stale_frame_or_closed_panel_cannot_evaluate() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, temp.path());
    app.debug.history = vec!["newest".into(), "oldest".into()];
    app.cmd("debugConsoleShow").unwrap();
    let ui = app.ui.debug.console;
    field_change(&mut app, Focus::Console, "draft");
    key(&mut app, K::ArrowUp);
    assert_eq!(ui.expression.get_untracked(), "newest");
    key(&mut app, K::ArrowUp);
    key(&mut app, K::ArrowUp);
    assert_eq!(ui.expression.get_untracked(), "oldest");
    key(&mut app, K::ArrowDown);
    key(&mut app, K::ArrowDown);
    assert_eq!(ui.expression.get_untracked(), "draft");
    let epoch = app.console.epoch;
    app.console_snapshot(true);
    assert!(app.console_action(epoch, None, "eval").is_ok());
    assert!(
        app.console_action(app.console.epoch, None, "eval")
            .unwrap_err()
            .contains("frame changed")
    );
    field_change(&mut app, Focus::Console, "new draft");
    assert!(
        app.console_action(app.console.epoch, None, "eval")
            .unwrap_err()
            .contains("Pause")
    );
    assert!(app.evaluate_console(0, 0, "line\nline").is_err());
    assert!(app.evaluate_console(0, 0, &"a".repeat(4097)).is_err());
    app.reset_debugger();
    assert!(!app.console_visible());
    assert!(app.debug.history.is_empty() && ui.expression.get_untracked().is_empty());
}

#[test]
fn clear_barrier_rejects_queued_transcript_and_resets_for_next_session() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, temp.path());
    app.cmd("debugConsoleShow").unwrap();
    app.debug.history.push("subtotal".into());
    app.debug.state.console = Arc::new(vec![entry(4, "old")]);
    app.debug.state.output = vec!["old".into()];
    app.console_snapshot(false);
    let mut queued = app.debug.state.clone();
    queued.console = Arc::new(vec![entry(5, "old and late")]);
    press(&mut app, "clear");
    assert!(app.console.page().is_empty() && app.debug.state.output.is_empty());
    assert_eq!(app.debug.history, ["subtotal"]);
    app.discard_cleared_console(&mut queued);
    assert!(queued.console.is_empty() && queued.output.is_empty());
    queued.console_cleared = 4;
    queued.console = Arc::new(vec![entry(5, " and late")]);
    app.discard_cleared_console(&mut queued);
    assert_eq!(queued.console[0].text, " and late");
    app.reset_console(false);
    let mut next = dap::Snapshot {
        console: Arc::new(vec![entry(1, "new")]),
        ..Default::default()
    };
    app.discard_cleared_console(&mut next);
    assert_eq!(next.console.len(), 1);
}

#[test]
fn paused_follow_keeps_top_entry_stable_as_the_buffer_rolls() {
    let mut p = ConsolePanel::default();
    let mut rows: Vec<_> = (1..=500).map(|i| entry(i, &format!("row {i}"))).collect();
    p.find(&rows, "", false);
    p.start = 150;
    p.pinned = true;
    rows.remove(0);
    rows.push(entry(501, "last"));
    assert!(matches!(p.find(&rows, "", false), Reveal::Keep));
    assert_eq!(p.page()[0].entry.id, 151);
    assert_eq!(p.start, 149);
    assert!(matches!(p.find(&rows, "row 418", true), Reveal::Hit));
    assert_eq!(p.current_row(), Some(416));
    p.pinned = false;
    assert!(matches!(p.find(&rows, "", false), Reveal::Tail));
}
