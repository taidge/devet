//! Left text/terminal, right terminal, and the split panel have distinct
//! lifetimes. Real shells report the size of the PTY that got each input.
use super::*;
use coexist_tests::{HEIGHT, WIDTH, check_output, raster, send_probe};
use editor_tests::{check_draft, draft, settle};
use history_tests::{wait, wait_prompt};

fn select(app: &mut App, id: u64, side: usize) {
    let cmd = if side < EDITOR_SIDE {
        "termSelect"
    } else {
        "termEditorSelect"
    };
    app.cmd(&format!("{cmd}:{id}")).unwrap();
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.bottom.current().unwrap().id, id);
    assert_eq!(app.bottom.side(), side);
}

fn check_four(app: &App, ids: [u64; TERM_SIDES]) {
    assert_eq!(app.bottom.visible_ids(), ids.map(Some));
    assert_eq!(app.bottom.panel_pair(), Some([ids[0], ids[1]]));
    assert_eq!(app.terminal_editor_id(), Some(ids[EDITOR_SIDE]));
    assert_eq!(app.side_terminal_editor_id(), Some(ids[SIDE_EDITOR]));
    assert_eq!(app.bottom.tabs.len(), 4);
    assert_eq!(app.ui.tools.sessions.get_untracked().len(), 2);
    assert_eq!(
        app.ui.tools.editor_id.get_untracked(),
        Some(ids[EDITOR_SIDE])
    );
    assert_eq!(
        app.ui.tools.side_editor_id.get_untracked(),
        Some(ids[SIDE_EDITOR])
    );
    for (items, id) in [
        (app.ui.tools.editor_sessions, ids[EDITOR_SIDE]),
        (app.ui.tools.side_editor_sessions, ids[SIDE_EDITOR]),
    ] {
        let tabs = items.get_untracked();
        assert_eq!(tabs.len(), 1);
        assert!(tabs[0].active);
        assert!(tabs[0].action == Action::Cmd(format!("termEditorSelect:{id}")));
    }
}

fn grid(app: &mut App, side: usize) -> (usize, usize) {
    let (r, c) = app.bottom.metrics.grid(app.bottom.bounds[side]);
    let expected = (usize::from(r), usize::from(c));
    wait(app, side, "individual PTY resize", |f| {
        (f.lines.len(), f.cols) == expected
    });
    let actual = app.bottom.at(side).unwrap().mouse_state();
    assert_eq!((actual.rows, actual.cols), expected);
    expected
}

#[test]
#[ignore = "mounts two real terminal editors above a separate pair of panel shells"]
fn four_shells_keep_their_own_size_input_and_output_across_moves() {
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
    let main = app.terminal_editor_id().unwrap();
    settle(&win, &mut app);
    for side in [0, 1, EDITOR_SIDE] {
        wait_prompt(&mut app, side);
    }
    let full = grid(&mut app, EDITOR_SIDE);
    let panel = [0, 1].map(|s| grid(&mut app, s));

    // Split while the bottom pair already exists. Its membership and PTY
    // widths must survive the creation of a new editor group.
    app.cmd("splitTerm").unwrap();
    let other = app.side_terminal_editor_id().unwrap();
    let ids = [left, right, main, other];
    assert_eq!(app.bottom.side(), SIDE_EDITOR);
    settle(&win, &mut app);
    wait_prompt(&mut app, SIDE_EDITOR);
    settle(&win, &mut app);
    check_four(&app, ids);
    let [lower_l, lower_r, upper_l, upper_r] = app.bottom.bounds;
    assert!(upper_l.width > 150. && upper_l.x + upper_l.width <= upper_r.x + 1.);
    assert!(lower_l.width > 150. && lower_l.x + lower_l.width <= lower_r.x + 1.);
    for top in [upper_l, upper_r] {
        assert!(top.y + top.height <= lower_l.y.min(lower_r.y) + 1.);
    }
    for side in [EDITOR_SIDE, SIDE_EDITOR] {
        let (rows, cols) = grid(&mut app, side);
        assert!(rows > panel[0].0 && cols > 24 && cols < full.1);
    }
    for side in [0, 1] {
        assert_eq!(grid(&mut app, side).1, panel[side].1);
    }

    for side in [1, EDITOR_SIDE, 0, SIDE_EDITOR] {
        select(&mut app, ids[side], side);
        check_four(&app, ids);
        send_probe(&mut app, side);
    }
    let rows = [0, 1, EDITOR_SIDE, SIDE_EDITOR].map(|s| check_output(&mut app, s));
    check_four(&app, ids);
    assert_eq!(app.bottom.side(), SIDE_EDITOR);
    raster(&win, &app, &rows, "quadruple.rgba");

    // Returning to the text document only displaces the left terminal.
    app.act(Action::Select(text)).unwrap();
    settle(&win, &mut app);
    app.measure();
    settle(&win, &mut app);
    assert_eq!(app.focus, Focus::Code);
    assert_eq!(
        app.bottom.visible_ids(),
        [Some(left), Some(right), None, Some(other)]
    );
    assert_eq!(app.active().unwrap().0.id, text);
    assert!(
        app.bounds.width > 150.
            && app.bounds.x + app.bounds.width <= app.bottom.bounds[SIDE_EDITOR].x + 1.,
        "file {:?}, side {:?}",
        app.bounds,
        app.bottom.bounds[SIDE_EDITOR]
    );
    raster(&win, &app, &rows[..2], "file-side.rgba");
    check_draft(&app, text);
    select(&mut app, main, EDITOR_SIDE);
    settle(&win, &mut app);
    check_four(&app, ids);

    // The side toolbar must act on the right editor even when the left
    // editor owns the keyboard. A retired toolbar event must do nothing.
    app.cmd("termSideAction:termToPanel").unwrap();
    settle(&win, &mut app);
    assert_eq!(
        app.bottom.visible_ids(),
        [Some(other), None, Some(main), None]
    );
    assert_eq!(app.bottom.side(), 0);
    assert_eq!(grid(&mut app, EDITOR_SIDE), full);
    assert_eq!(app.bottom.splits, [[left, right]]);
    app.cmd("termSideAction:killTerm").unwrap();
    app.cmd(&format!("termEditorClose:{other}")).unwrap();
    assert_eq!(app.bottom.session_id(0), Some(other));
    assert_eq!(app.bottom.tabs.len(), 4);
    app.cmd("termToEditorSide").unwrap();
    settle(&win, &mut app);
    check_four(&app, ids);
    assert_eq!(app.bottom.side(), SIDE_EDITOR);
    app.cmd("close").unwrap();
    settle(&win, &mut app);
    assert_eq!(app.side_terminal_editor_id(), None);
    assert_eq!(app.terminal_editor_id(), Some(main));
    assert_eq!(app.bottom.side(), EDITOR_SIDE);
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.bottom.panel_pair(), Some([left, right]));
    assert_eq!(grid(&mut app, EDITOR_SIDE), full);
    check_draft(&app, text);
    app.kill_term();
}

#[test]
#[ignore = "opens two side terminals beside an unsaved file and closes them in MRU order"]
fn side_tabs_return_to_the_previous_shell_then_to_the_open_file() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    app.cmd("workbench.action.createTerminalEditorSide")
        .unwrap();
    let first = app.side_terminal_editor_id().unwrap();
    wait_prompt(&mut app, SIDE_EDITOR);
    assert_eq!(app.bottom.visible_ids(), [None, None, None, Some(first)]);
    assert!(!app.ui.tools.panel_open.get_untracked());
    app.cmd("workbench.action.createTerminalEditorSameGroup")
        .unwrap();
    let second = app.side_terminal_editor_id().unwrap();
    assert_ne!(first, second);
    wait_prompt(&mut app, SIDE_EDITOR);
    assert!(app.ui.tools.editor_sessions.get_untracked().is_empty());
    assert_eq!(app.ui.tools.side_editor_sessions.get_untracked().len(), 2);
    select(&mut app, first, SIDE_EDITOR);
    app.cmd("close").unwrap();
    assert_eq!(app.bottom.visible_ids(), [None, None, None, Some(second)]);
    assert_eq!(app.bottom.side(), SIDE_EDITOR);
    assert_eq!(app.focus, Focus::Terminal);
    app.cmd(&format!("termEditorSelect:{first}")).unwrap();
    app.cmd(&format!("termEditorClose:{first}")).unwrap();
    assert_eq!(app.side_terminal_editor_id(), Some(second));
    app.cmd(&format!("termEditorClose:{second}")).unwrap();
    assert_eq!(app.focus, Focus::Code);
    assert_eq!(app.bottom.visible_ids(), [None; TERM_SIDES]);
    assert!(app.bottom.tabs.is_empty());
    assert_eq!(app.tabs.active, Some(text));
    check_draft(&app, text);
}
