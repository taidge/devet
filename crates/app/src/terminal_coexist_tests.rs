//! One terminal editor and a split panel share keyboard focus, never a grid.
use super::*;
use editor_tests::{check_draft, draft, settle};
use history_tests::{wait, wait_prompt};
use std::{fs, io::Write};

pub(super) const WIDTH: usize = 1600;
pub(super) const HEIGHT: usize = 1000;
const TAGS: [&str; TERM_SIDES] = ["LEFT_READY", "RIGHT_READY", "EDITOR_READY", "SIDE_READY"];

#[test]
#[ignore = "opens real terminal sessions and dispatches toolbar actions by location"]
fn toolbars_target_their_own_grids_and_delayed_bounds_cannot_resize_a_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = history_tests::split(&win, dir.path());
    let [left, right] = app.bottom.panel_pair().unwrap();
    app.cmd("termNewEditor").unwrap();
    let editor = app.terminal_editor_id().unwrap();
    wait_prompt(&mut app, EDITOR_SIDE);
    app.cmd("termPanelAction:termFind").unwrap();
    assert_eq!(app.bottom.side(), 1);
    assert_eq!(app.focus, Focus::TermFind);
    app.cmd("termFindClose").unwrap();
    app.cmd("termEditorAction:termFind").unwrap();
    assert_eq!(app.bottom.side(), EDITOR_SIDE);
    assert_eq!(app.focus, Focus::TermFind);
    app.cmd("termFindClose").unwrap();
    app.cmd("termPanelAction:killTerm").unwrap();
    assert_eq!(
        app.bottom.visible_ids(),
        [Some(left), None, Some(editor), None]
    );
    assert!(app.bottom.tabs.iter().all(|tab| tab.id != right));
    app.cmd("termEditorAction:restartTerm").unwrap();
    let replacement = app.terminal_editor_id().unwrap();
    assert_ne!(editor, replacement);
    wait_prompt(&mut app, EDITOR_SIDE);
    let original = app.bottom.bounds;
    let stale = Rect {
        x: 11.,
        y: 17.,
        width: 400.,
        height: 204.,
    };
    app.bus
        .post(Message::TermBounds(EDITOR_SIDE, editor, true, stale));
    app.bus
        .post(Message::TermBounds(EDITOR_SIDE, replacement, false, stale));
    app.bus.post(Message::TermBounds(0, left, true, stale));
    app.poll();
    assert_eq!(app.bottom.bounds, original);
    app.cmd("hidePanel").unwrap();
    assert_eq!(
        app.bottom.visible_ids(),
        [None, None, Some(replacement), None]
    );
    app.cmd("termPanelAction:killTerm").unwrap();
    assert_eq!(app.bottom.tabs.len(), 2);
    app.cmd("showTerminal").unwrap();
    assert_eq!(
        app.bottom.visible_ids(),
        [Some(left), None, Some(replacement), None]
    );
    app.cmd("termEditorAction:termToPanel").unwrap();
    assert_eq!(
        app.bottom.visible_ids(),
        [Some(replacement), None, None, None]
    );
    app.cmd("termEditorAction:restartTerm").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(replacement));
    app.cmd("hidePanel").unwrap();
    app.cmd("termNewEditor").unwrap();
    assert!(app.terminal_editor_id().is_some());
    assert_eq!(app.bottom.panel_index(), None);
    assert!(!app.ui.tools.panel_open.get_untracked());
    app.cmd("showTerminal").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(replacement));
    app.kill_term();
}

fn check_slots(app: &App, ids: [u64; 3], active: usize) {
    let [left, right, editor] = ids;
    assert_eq!(
        app.bottom.visible_ids(),
        [Some(left), Some(right), Some(editor), None]
    );
    assert_eq!(app.terminal_editor_id(), Some(editor));
    assert_eq!(app.bottom.panel_pair(), Some([left, right]));
    assert_eq!(app.bottom.side(), active);
    assert_eq!(
        app.bottom.pair(),
        (active != EDITOR_SIDE).then_some([left, right])
    );
    assert_eq!(app.bottom.current().unwrap().id, ids[active]);
    assert_eq!(app.focus, Focus::Terminal);
    assert!(app.ui.tools.panel_open.get_untracked());
    assert_eq!(app.ui.tools.sessions.get_untracked().len(), 2);
    assert_eq!(app.ui.tools.editor_sessions.get_untracked().len(), 1);
    assert!(app.ui.tools.editor_sessions.get_untracked()[0].active);
}

pub(super) fn send_probe(app: &mut App, side: usize) {
    let file = format!("lane-{side}.txt");
    let name = ["Index", "Tests", "Build", "Deploy"][side];
    let mut text = String::new();
    for n in 1..=100 {
        text.push_str(&format!("{name}  |  module {n:03}  |  completed\n"));
    }
    text.push_str(TAGS[side]);
    fs::write(app.root.join(&file), text).unwrap();

    // Only file contents identify a lane. Echoing the command cannot satisfy
    // this check. Query the child's PTY size and hold a stable input prompt.
    let input = if cfg!(windows) {
        format!(
            "Get-Content {file}; Write-Output ('GRID ' + [Console]::WindowHeight + ' ' + [Console]::WindowWidth); Read-Host IDLE\r"
        )
    } else {
        format!("cat {file}; printf '\\nGRID '; stty size; printf 'IDLE: '; read answer\r")
    };
    app.term_write(input.as_bytes());
}

pub(super) fn check_output(app: &mut App, side: usize) -> usize {
    let (rows, cols) = app.bottom.metrics.grid(app.bottom.bounds[side]);
    let expected = format!("GRID {rows} {cols}");
    let frame = wait(app, side, "child grid report and read prompt", |frame| {
        frame
            .lines
            .iter()
            .flatten()
            .any(|s| s.text.contains("IDLE:"))
            && frame
                .lines
                .iter()
                .flatten()
                .any(|s| s.text.contains(TAGS[side]))
    });
    assert_eq!(
        (frame.lines.len(), frame.cols),
        (rows as usize, cols as usize)
    );
    let lines: Vec<String> = app.ui.tools.panes[side]
        .painted_spans()
        .iter()
        .map(|line| line.iter().map(|s| s.text.as_str()).collect())
        .collect();
    for (i, tag) in TAGS.iter().enumerate() {
        assert_eq!(
            lines.iter().any(|s| s.trim() == *tag),
            i == side,
            "{lines:?}"
        );
    }
    let row = lines.iter().position(|s| s.trim() == TAGS[side]).unwrap();
    assert_eq!(lines[row + 1].trim(), expected, "pane {side}");
    row
}

pub(super) fn raster(win: &WindowApp, app: &App, rows: &[usize], file: &str) {
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    let pixels = raster.pixels();
    assert_eq!(pixels.len(), WIDTH * HEIGHT * 4);
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join(file))
            .unwrap()
            .write_all(pixels)
            .unwrap();
    }
    // A populated but hidden or covered grid must not count as visible.
    let m = app.bottom.metrics;
    for (side, &row) in rows.iter().enumerate() {
        let b = app.bottom.bounds[side];
        let x = (b.x + 14.) as usize;
        let y = (b.y + 6. + row as f64 * m.rh) as usize;
        let end = x + (m.cw * TAGS[side].len() as f64) as usize;
        let ink = (y..y + m.rh as usize).any(|py| {
            (x..end).any(|px| {
                let i = (WIDTH * py + px) * 4;
                pixels[i..i + 3].iter().all(|&v| v > 140)
            })
        });
        assert!(ink, "missing terminal text on side {side}");
    }
}

fn offsets(app: &App) -> [usize; 3] {
    std::array::from_fn(|side| app.bottom.at(side).unwrap().mouse_state().offset)
}

#[test]
#[ignore = "mounts a terminal editor above two independent real panel PTYs"]
fn three_live_grids_route_input_selection_scroll_and_close_by_location() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer()
        .set_viewport(WIDTH as u32, HEIGHT as u32, 1.)
        .unwrap();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("splitTerm").unwrap();
    let [left, right] = app.bottom.pair().unwrap();
    app.cmd("termNewEditor").unwrap();
    let editor = app.terminal_editor_id().unwrap();
    let ids = [left, right, editor];
    settle(&win, &mut app);
    check_slots(&app, ids, EDITOR_SIDE);
    for side in 0..3 {
        wait_prompt(&mut app, side);
    }
    settle(&win, &mut app);
    let [l, r, e, ..] = app.bottom.bounds;
    assert!(l.width > 100. && l.x + l.width <= r.x + 1.);
    assert!(e.y + e.height <= l.y.min(r.y) + 1.);
    assert!(e.width > l.width.max(r.width) && e.height > l.height.max(r.height));

    // Switch keyboard targets before the children finish writing. Background
    // frames must still reach the corresponding pane and leave focus alone.
    for side in [0, 1, EDITOR_SIDE] {
        let command = if side == EDITOR_SIDE {
            "termEditorSelect"
        } else {
            "termSelect"
        };
        app.cmd(&format!("{command}:{}", ids[side])).unwrap();
        check_slots(&app, ids, side);
        send_probe(&mut app, side);
    }
    let rows = [0, 1, EDITOR_SIDE].map(|side| check_output(&mut app, side));
    check_slots(&app, ids, EDITOR_SIDE);
    raster(&win, &app, &rows, "triple.rgba");

    // Wheel input goes to the hovered split. Keyboard paging goes to the
    // editor even while the lower-left pane is scrolled back.
    assert_eq!(offsets(&app), [0; 3]);
    app.terminal_wheel(
        0,
        (l.x + 80., l.y + 50.),
        Wheel::Lines(4.),
        Modifiers::default(),
        false,
    );
    wait(&mut app, 0, "left wheel", |f| f.scrollback > 0);
    let [scrolled, _, _] = offsets(&app);
    assert!(scrolled > 0);
    assert_eq!(offsets(&app), [scrolled, 0, 0]);
    check_slots(&app, ids, EDITOR_SIDE);
    let page = app.bottom.at(EDITOR_SIDE).unwrap().mouse_state().rows;
    app.cmd("termScrollUpPage").unwrap();
    wait(&mut app, EDITOR_SIDE, "editor page", |f| {
        f.scrollback == page
    });
    assert_eq!(offsets(&app), [scrolled, 0, page]);
    app.cmd("termScrollToBottom").unwrap();
    wait(&mut app, EDITOR_SIDE, "editor bottom", |f| {
        f.scrollback == 0
    });
    assert_eq!(offsets(&app), [scrolled, 0, 0]);

    let m = app.bottom.metrics;
    for side in [1, EDITOR_SIDE] {
        let b = app.bottom.bounds[side];
        let pointer = |col: usize| {
            (
                b.x + 14. + (col as f64 + 0.25) * m.cw,
                b.y + 6. + (rows[side] as f64 + 0.5) * m.rh,
            )
        };
        app.start_term_selection(side, pointer(0), 1, Modifiers::default());
        app.extend_term_selection(pointer(TAGS[side].len()));
        app.finish_term_selection();
        check_slots(&app, ids, side);
        assert_eq!(app.term_selected_text().as_deref(), Some(TAGS[side]));
        app.cmd("termClearSelection").unwrap();
    }

    app.cmd("termToPanel").unwrap();
    settle(&win, &mut app);
    assert_eq!(app.terminal_editor_id(), None);
    assert_eq!(app.bottom.visible_ids(), [Some(editor), None, None, None]);
    assert_eq!(app.bottom.splits, [[left, right]]);
    assert_eq!(app.focus, Focus::Terminal);
    check_draft(&app, text);
    app.cmd("termToEditor").unwrap();
    settle(&win, &mut app);
    check_slots(&app, ids, EDITOR_SIDE);
    app.cmd("close").unwrap();
    settle(&win, &mut app);
    assert_eq!(
        app.bottom.visible_ids(),
        [Some(left), Some(right), None, None]
    );
    assert_eq!(app.bottom.panel_pair(), Some([left, right]));
    assert_eq!(app.bottom.tabs.len(), 2);
    assert!(app.ui.tools.editor_sessions.get_untracked().is_empty());
    assert_eq!(app.focus, Focus::Code);
    assert_eq!(app.tabs.active, Some(text));
    check_draft(&app, text);
    app.kill_term();
}
