//! The bottom tool can replace the panel grids without displacing either
//! terminal editor. Exercise the real grid, not just the selected tab IDs.
use super::*;
use coexist_tests::{HEIGHT, WIDTH, check_output, send_probe};
use editor_tests::{check_draft, draft, settle};
use history_tests::wait_prompt;
use std::{fs, io::Write};

#[test]
#[ignore = "checks focus and toggle against a real panel and side editor"]
fn explicit_focus_and_toggle_distinguish_a_covered_panel_from_a_visible_editor() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, root.path());
    let file = draft(&mut app);
    app.cmd("showProblems").unwrap();
    app.cmd("termNewEditorSide").unwrap();
    let side = app.side_terminal_editor_id().unwrap();
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "problems");
    assert_eq!(app.focus, Focus::Terminal);
    app.cmd("workbench.action.terminal.toggleTerminal").unwrap();
    let panel = app.bottom.session_id(0).unwrap();
    assert!(app.terminal_panel_visible());
    assert_eq!(app.bottom.side(), 0);
    app.cmd("debugConsoleShow").unwrap();
    assert_eq!(app.focus, Focus::Console);
    assert_eq!(app.bottom.side(), SIDE_EDITOR);
    assert!(!app.terminal_panel_visible());
    app.cmd("workbench.action.terminal.focus").unwrap();
    assert!(app.terminal_panel_visible());
    assert_eq!(app.bottom.side(), 0);
    assert_eq!(app.bottom.session_id(0), Some(panel));
    app.cmd("workbench.action.terminal.toggleTerminal").unwrap();
    assert!(!app.terminal_panel_visible());
    assert_eq!(app.bottom.side(), SIDE_EDITOR);
    app.cmd("debugConsoleShow").unwrap();
    app.cmd("termSideAction:restartTerm").unwrap();
    assert_ne!(app.side_terminal_editor_id(), Some(side));
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "console");
    let restarted = app.side_terminal_editor_id().unwrap();
    wait_prompt(&mut app, SIDE_EDITOR);
    app.cmd("termSideAction:termToPanel").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(restarted));
    assert!(app.terminal_panel_visible());
    assert_eq!(app.bottom.tabs.len(), 2);
    check_draft(&app, file);
    app.kill_term();
}

fn check_tool(app: &App, kind: &str, ids: [u64; TERM_SIDES]) {
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), kind);
    assert!(!app.terminal_panel_visible());
    assert!(app.any_terminal_visible());
    assert_eq!(app.terminal_editor_id(), Some(ids[EDITOR_SIDE]));
    assert_eq!(app.side_terminal_editor_id(), Some(ids[SIDE_EDITOR]));
    assert_eq!(app.bottom.tabs.len(), ids.len());
    for (side, id) in ids.into_iter().enumerate() {
        let index = app.bottom.tabs.iter().position(|t| t.id == id).unwrap();
        let visible = side >= EDITOR_SIDE;
        assert_eq!(app.terminal_index_visible(index), visible);
        assert_eq!(app.visible_terminal_index(side), visible.then_some(index));
    }
}

fn check_hidden_panel(app: &mut App, ids: [u64; TERM_SIDES]) {
    // Coordinates and toolbar events from the previous layout may still
    // arrive after the debug console has covered the two panel grids.
    let left = app.bottom.bounds[0];
    let right = app.bottom.bounds[1];
    let stale = Rect {
        width: 315.,
        height: 103.,
        ..left
    };
    app.bus.post(Message::TermBounds(0, ids[0], false, stale));
    app.poll();
    assert_eq!(app.bottom.bounds[0], left);
    let mods = Modifiers::default();
    app.terminal_wheel(
        0,
        (left.x + 50., left.y + 30.),
        Wheel::Lines(4.),
        mods,
        false,
    );
    app.start_term_selection(1, (right.x + 50., right.y + 30.), 2, mods);
    assert!(!app.bottom.selecting());
    for cmd in ["termPanelAction:termFind", "termPanelAction:killTerm"] {
        app.cmd(cmd).unwrap();
        assert_eq!(app.focus, Focus::Console);
        assert!(!app.ui.tools.find.open.get_untracked());
        check_tool(app, "console", ids);
    }
    for id in &ids[..EDITOR_SIDE] {
        let tab = app.bottom.tabs.iter().find(|t| t.id == *id).unwrap();
        assert_eq!(tab.term.mouse_state().offset, 0);
    }
}

fn find(win: &WindowApp, app: &mut App, side: usize, text: &str) {
    let cmd = if side == EDITOR_SIDE {
        "termEditorAction:termFind"
    } else {
        "termSideAction:termFind"
    };
    app.cmd(cmd).unwrap();
    let ui = app.ui.tools.find;
    assert_eq!(app.focus, Focus::TermFind);
    assert_eq!(app.bottom.side(), side);
    assert!(ui.open.get_untracked());
    set(ui.query, text.into());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    settle(win, app);
    let deadline = Instant::now() + Duration::from_secs(12);
    while ui.count.get_untracked() != "1 of 1" {
        app.poll();
        assert!(
            Instant::now() < deadline,
            "{text}: {}",
            ui.count.get_untracked()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let (tx, rx) = mpsc::channel();
    app.scope
        .request(
            Query::Bounds(ui.node.get_untracked().unwrap()),
            move |reply| {
                if let Ok(QueryValue::Bounds(rect)) = reply {
                    tx.send(rect).unwrap();
                }
            },
        )
        .unwrap();
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let field = rx.try_recv().unwrap();
    let grid = app.bottom.bounds[side];
    assert!(field.width > 20. && field.height > 10., "{field:?}");
    assert!(field.x >= grid.x - 1. && field.x + field.width <= grid.x + grid.width + 1.);
    assert!(
        field.y + field.height <= grid.y + 1.,
        "{field:?} / {grid:?}"
    );
    app.cmd("termFindClose").unwrap();
    settle(win, app);
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "console");
}

fn console_raster(win: &WindowApp, app: &App, rows: [usize; 2]) {
    let (tx, rx) = mpsc::channel();
    let input = app.ui.debug.console.input.get_untracked().unwrap();
    app.scope
        .request(Query::Bounds(input), move |reply| {
            if let Ok(QueryValue::Bounds(rect)) = reply {
                tx.send(rect).unwrap();
            }
        })
        .unwrap();
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let console = rx.try_recv().unwrap();
    assert!(console.width > 100. && console.height > 10.);
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    let pixels = raster.pixels();
    assert_eq!(pixels.len(), WIDTH * HEIGHT * 4);
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("tools-console.rgba"))
            .unwrap()
            .write_all(pixels)
            .unwrap();
    }
    let m = app.bottom.metrics;
    for (side, row) in [EDITOR_SIDE, SIDE_EDITOR].into_iter().zip(rows) {
        let b = app.bottom.bounds[side];
        assert!(b.width > 100. && b.height > 100. && b.y + b.height <= console.y);
        let x = (b.x + 14.) as usize;
        let y = (b.y + 6. + row as f64 * m.rh) as usize;
        let ink = (y..y + m.rh as usize).any(|py| {
            (x..x + (8. * m.cw) as usize).any(|px| {
                let i = (py * WIDTH + px) * 4;
                pixels[i..i + 3].iter().all(|&c| c > 140)
            })
        });
        assert!(ink, "editor {side} marker hidden by the bottom tool");
    }
}

#[test]
#[ignore = "runs two real terminal editors above tools while two panel PTYs stay alive"]
fn tools_replace_only_the_bottom_grids_and_preserve_their_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer()
        .set_viewport(WIDTH as u32, HEIGHT as u32, 1.)
        .unwrap();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("splitTerm").unwrap();
    let [left, right] = app.bottom.panel_pair().unwrap();
    app.cmd("termNewEditor").unwrap();
    app.cmd("splitTerm").unwrap();
    let main = app.terminal_editor_id().unwrap();
    let other = app.side_terminal_editor_id().unwrap();
    let ids = [left, right, main, other];
    settle(&win, &mut app);
    for side in 0..TERM_SIDES {
        wait_prompt(&mut app, side);
    }
    settle(&win, &mut app);
    for (side, id) in [left, right].into_iter().enumerate() {
        app.cmd(&format!("termSelect:{id}")).unwrap();
        send_probe(&mut app, side);
        check_output(&mut app, side);
    }
    app.cmd(&format!("termEditorSelect:{other}")).unwrap();
    for (cmd, kind) in [("showProblems", "problems"), ("taskOutput", "tasks")] {
        app.cmd(cmd).unwrap();
        settle(&win, &mut app);
        check_tool(&app, kind, ids);
        app.cmd("workbench.action.terminal.focus").unwrap();
        assert_eq!(app.focus, Focus::Terminal);
        assert_eq!(app.bottom.side(), SIDE_EDITOR);
        check_tool(&app, kind, ids);
    }

    app.cmd("debugConsoleShow").unwrap();
    let expression = app.ui.debug.console.expression;
    set(expression, "left.count() + right.count()".into());
    app.act(Action::FieldChanged(Focus::Console)).unwrap();
    settle(&win, &mut app);
    assert_eq!(app.focus, Focus::Console);
    check_hidden_panel(&mut app, ids);

    // No panel terminal may be selected implicitly by focus or typing.
    app.cmd("focusTerminal").unwrap();
    assert_eq!(app.bottom.side(), SIDE_EDITOR);
    assert!(app.active_terminal_visible());
    send_probe(&mut app, SIDE_EDITOR);
    app.cmd(&format!("termEditorSelect:{main}")).unwrap();
    assert_eq!(app.bottom.side(), EDITOR_SIDE);
    check_tool(&app, "console", ids);
    send_probe(&mut app, EDITOR_SIDE);
    let rows = [EDITOR_SIDE, SIDE_EDITOR].map(|s| check_output(&mut app, s));
    settle(&win, &mut app);
    console_raster(&win, &app, rows);
    find(&win, &mut app, SIDE_EDITOR, "SIDE_READY");
    find(&win, &mut app, EDITOR_SIDE, "EDITOR_READY");
    assert_eq!(expression.get_untracked(), "left.count() + right.count()");

    app.cmd("showTerminal").unwrap();
    settle(&win, &mut app);
    assert!(app.terminal_panel_visible());
    assert_eq!(app.bottom.side(), 1);
    assert_eq!(app.bottom.panel_pair(), Some([left, right]));
    for (side, id) in ids.into_iter().enumerate() {
        let index = app.visible_terminal_index(side).unwrap();
        assert_eq!(app.bottom.tabs[index].id, id);
    }
    for side in [0, 1] {
        check_output(&mut app, side);
    }

    // Returning to the file hides only the left shell. Closing both
    // editors must leave the other tool visible and the draft intact.
    app.cmd("showProblems").unwrap();
    app.act(Action::Select(text)).unwrap();
    settle(&win, &mut app);
    assert_eq!(app.focus, Focus::Code);
    let (tx, rx) = mpsc::channel();
    app.scope
        .request(
            Query::Focus(app.ui.input.get_untracked().unwrap()),
            move |reply| {
                tx.send(matches!(reply, Ok(QueryValue::Focus(true))))
                    .unwrap();
            },
        )
        .unwrap();
    settle(&win, &mut app);
    assert!(
        rx.try_recv().unwrap(),
        "the code input must have native focus"
    );
    assert_eq!(app.terminal_editor_id(), None);
    assert_eq!(app.side_terminal_editor_id(), Some(other));
    assert!(app.visible_terminal_index(SIDE_EDITOR).is_some());
    assert_eq!(app.visible_terminal_index(EDITOR_SIDE), None);
    check_draft(&app, text);
    app.cmd(&format!("termEditorClose:{main}")).unwrap();
    app.cmd("termSideAction:killTerm").unwrap();
    settle(&win, &mut app);
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "problems");
    assert_eq!(app.focus, Focus::Code);
    assert!(!app.any_terminal_visible());
    assert!(!app.active_terminal_visible());
    assert_eq!(app.bottom.tabs.len(), 2);
    check_draft(&app, text);
    app.cmd("showTerminal").unwrap();
    assert_eq!(app.bottom.panel_pair(), Some([left, right]));
    app.kill_term();
}
