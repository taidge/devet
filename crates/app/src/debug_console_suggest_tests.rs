use super::*;

fn settle(win: &WindowApp, app: &mut App) {
    for _ in 0..4 {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        app.poll();
    }
}

fn mounted(win: &WindowApp, root: &std::path::Path) -> App {
    win.renderer().set_viewport(1120, 720, 1.).unwrap();
    let mut app = create(win, root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    settle(win, &mut app);
    app.cmd("debugConsoleShow").unwrap();
    settle(win, &mut app);
    app
}

fn position(win: &WindowApp, app: &mut App, value: &str, at: usize) {
    let ui = app.ui.debug.console;
    set(ui.expression, value.to_string());
    settle(win, app);
    app.scope
        .set_input_selection(
            ui.input.get_untracked().unwrap(),
            TextSelection {
                start: at,
                end: at,
                ..Default::default()
            },
        )
        .unwrap();
    settle(win, app);
}

fn press(app: &mut App, key: K) {
    assert!(app.console_key(&Key::Named(key), Default::default(), false));
}

#[test]
fn console_history_pages_reject_old_clicks_and_accept_without_execution() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = mounted(&win, root.path());
    let ui = app.ui.debug.console;
    app.debug.history = (0..9).map(|i| format!("sum{i}")).collect();
    position(&win, &mut app, "su + 3", 2);
    app.cmd("debugConsoleSuggest").unwrap();
    settle(&win, &mut app);
    let rows = ui.suggestions.get_untracked();
    assert_eq!(rows.len(), 5);
    assert!(rows[0].selected && rows[0].history);
    press(&mut app, K::PageDown);
    press(&mut app, K::ArrowDown);
    let picked = ui
        .suggestions
        .get_untracked()
        .into_iter()
        .find(|r| r.selected)
        .unwrap();
    assert_eq!(picked.index, 5);
    app.act(Action::ConsoleSuggest(rows[0].epoch, 0)).unwrap();
    settle(&win, &mut app);
    assert_eq!(ui.expression.get_untracked(), "su + 3");
    press(&mut app, K::Enter);
    settle(&win, &mut app);
    assert_eq!(
        ui.expression.get_untracked(),
        format!("{} + 3", picked.label)
    );
    assert!(ui.suggestions.get_untracked().is_empty());
    assert_eq!(app.debug.history.len(), 9);
    assert!(app.debug.state.console.is_empty());
    assert_eq!(app.focus, Focus::Console);
}

#[test]
fn console_accept_verifies_caret_and_discards_sessions_after_context_changes() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = mounted(&win, root.path());
    let ui = app.ui.debug.console;
    app.debug.history = vec!["subtotal".to_owned()];
    position(&win, &mut app, "su", 2);
    let open = |app: &mut App| {
        app.act(Action::Console(app.console.epoch, None, "suggest"))
            .unwrap();
        settle(&win, app);
        ui.suggestions.get_untracked()[0].clone()
    };
    let row = open(&mut app);
    position(&win, &mut app, "su", 1);
    app.act(Action::ConsoleSuggest(row.epoch, row.index))
        .unwrap();
    settle(&win, &mut app);
    assert_eq!(ui.expression.get_untracked(), "su");
    assert!(ui.suggestions.get_untracked().is_empty());
    let stale = open(&mut app);
    app.console_snapshot(true);
    app.act(Action::ConsoleSuggest(stale.epoch, stale.index))
        .unwrap();
    assert_eq!(ui.expression.get_untracked(), "su");
    open(&mut app);
    press(&mut app, K::Escape);
    assert!(app.console_visible() && ui.suggestions.get_untracked().is_empty());
    open(&mut app);
    app.focus(Focus::ConsoleFind);
    assert!(ui.suggestions.get_untracked().is_empty());
}

#[test]
fn unicode_adapter_selection_is_applied_to_the_new_input_revision() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = mounted(&win, root.path());
    let ui = app.ui.debug.console;
    let text = "🦀.su + 3";
    position(&win, &mut app, text, 5);
    let at = dap::PausedAt {
        stop_id: 4,
        thread: 12,
        frame: Some(8),
    };
    app.debug.state.phase = Phase::Paused;
    app.debug.state.thread = Some(at.thread);
    app.debug.state.frame = at.frame;
    app.debug.state.stop_id = at.stop_id;
    let token = app.console.next_token();
    app.console.suggest = Some(Session {
        token,
        epoch: app.console.epoch,
        session: app.debug.state.session_id,
        at: Some(at),
        input: text.into(),
        cursor: "🦀.su".len(),
        explicit: true,
        step: Step::Adapter,
        rows: 0,
        items: vec![],
        selected: 0,
        top: 0,
    });
    let reply = |token| {
        Some(Arc::new(dap::ReplReply {
            token,
            at,
            items: vec![dap::ReplItem {
                label: "sum".into(),
                text: Some("sum(值)".into()),
                start: Some(3),
                length: Some(2),
                selection_start: Some(4),
                selection_length: Some(1),
                ..Default::default()
            }],
            error: None,
        }))
    };
    app.debug.state.completions = reply(token - 1);
    app.console_suggestions_reply();
    assert!(ui.suggestions.get_untracked().is_empty());
    app.debug.state.completions = reply(token);
    app.console_suggestions_reply();
    assert_eq!(ui.suggestions.get_untracked().len(), 1);
    press(&mut app, K::Tab);
    settle(&win, &mut app);
    assert_eq!(ui.expression.get_untracked(), "🦀.sum(值) + 3");
    let (tx, rx) = mpsc::channel();
    app.scope
        .request(
            Query::Selection(ui.input.get_untracked().unwrap()),
            move |r| {
                if let Ok(QueryValue::Selection { start, end }) = r {
                    tx.send((start, end)).unwrap();
                }
            },
        )
        .unwrap();
    settle(&win, &mut app);
    assert_eq!(rx.try_recv().unwrap(), (7, 8));
    assert!(app.debug.state.console.is_empty());
}
