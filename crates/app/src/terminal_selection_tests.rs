//! Verify the workbench's selection owner and the exact text that Copy would
//! receive. These tests never access the desktop clipboard.
use super::*;
use crate::terminal::{
    Buffer, Frame,
    mouse::{Button, Modifiers},
    selection::Kind,
};

const CELL: f64 = 14. * 1126. / 2048.;
const SHIFT: Modifiers = Modifiers {
    shift: true,
    control: false,
    alt: false,
};
const BLOCK: Modifiers = Modifiers { alt: true, ..SHIFT };

fn cell(bounds: Rect, col: usize, row: usize) -> (f64, f64) {
    (
        bounds.x + 14. + (col as f64 + 0.25) * CELL,
        bounds.y + 7. + row as f64 * 20.,
    )
}

#[test]
fn scrolling_a_reverse_block_keeps_its_original_absolute_anchor() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let r = Rect {
        x: 25.,
        y: 100.,
        width: 28. + CELL * 10.5,
        height: 72.,
    };
    app.bottom.bounds[0] = r;
    let buffer = Buffer::from_ansi(
        3,
        10,
        30,
        b"01234\r\nabcde\r\nFGHIJ\r\n56789\r\nklmno",
        91,
        7,
    );
    app.bottom.selection = Some(ui::TerminalSelection::with_kind(
        buffer,
        r,
        cell(r, 3, 1),
        Kind::Block,
    ));
    app.extend_term_selection(cell(r, 1, 0));
    assert_eq!(app.term_selected_text().as_deref(), Some("GH\n67"));
    assert!(app.scroll_term_selection(2, cell(r, 1, 0)));
    app.finish_term_selection();
    let expected = "12\nbc\nGH\n67";
    assert_eq!(app.term_selected_text().as_deref(), Some(expected));
    assert_eq!(app.bottom.selection.as_ref().unwrap().frame.top, 91);
    // A failed copy must leave the frozen selection available for retry.
    let failed = app.copy_term_selection(true, |_, _| Err("not available".into()));
    assert!(failed.is_err());
    for clear in [false, true] {
        let mut copied = None;
        app.copy_term_selection(clear, |_, text| {
            copied = Some(text);
            Ok(())
        })
        .unwrap();
        assert_eq!(copied.as_deref(), Some(expected));
        assert_eq!(app.bottom.selection.is_none(), clear);
    }
    assert!(app.term_selected_text().is_none());
}

fn wait_rows(app: &mut App, side: usize, ready: impl Fn(&Frame) -> bool) -> Frame {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.poll();
        let frame = app.bottom.at(side).unwrap().frame();
        if ready(&frame) {
            app.term_frame();
            return frame;
        }
        assert!(Instant::now() < deadline, "pane {side}: {:?}", frame.lines);
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn row(frame: &Frame, prefix: &str) -> Option<usize> {
    frame.lines.iter().position(|line| {
        line.iter()
            .map(|span| span.text.as_str())
            .collect::<String>()
            .starts_with(prefix)
    })
}

pub(in crate::app) fn split(win: &WindowApp, root: &Path) -> (App, [usize; 2]) {
    let mut app = create(win, root);
    app.bottom.bounds = [30., 700., 0., 0.].map(|x| Rect {
        x,
        y: 100.,
        width: 640.,
        height: 252.,
    });
    app.cmd("splitTerm").unwrap();
    let words = ["abcdef", "uvwxyz"];
    for (side, word) in words.iter().enumerate() {
        let file = format!("pane-{side}.txt");
        let mut output = format!("ARCHIVE-{side}\n");
        for n in 0..30 {
            output.push_str(&format!("old-{n}\n"));
        }
        output.push_str(&format!("{word} word\n123456\n"));
        std::fs::write(root.join(&file), output).unwrap();
        wait_rows(&mut app, side, |f| {
            f.lines.iter().any(|line| !line.is_empty())
        });
        // Keep each prompt still while pointer positions are in use.
        let cmd = if cfg!(windows) {
            format!("Get-Content {file}; Read-Host SELECT-IDLE\r")
        } else {
            format!("cat {file}; printf 'SELECT-IDLE: '; read reply\r")
        };
        app.bottom.at(side).unwrap().write(cmd.as_bytes()).unwrap();
    }
    let lines = [0, 1].map(|side| {
        let frame = wait_rows(&mut app, side, |f| {
            row(f, words[side]).is_some() && row(f, "SELECT-IDLE").is_some()
        });
        let line = row(&frame, words[side]).unwrap();
        assert_eq!(row(&frame, "123456"), Some(line + 1));
        assert_eq!(row(&frame, "ARCHIVE-"), None);
        line
    });
    (app, lines)
}

fn begin(app: &mut App, side: usize, point: (f64, f64), clicks: u8, mods: Modifiers) {
    assert!(
        app.term_mouse_down(side, point, Button::Left, mods)
            .is_none()
    );
    app.start_term_selection(side, point, clicks, mods);
    assert_eq!(app.bottom.side(), side);
    assert_eq!(app.focus, Focus::Terminal);
}

#[test]
#[ignore = "reads known scrollback and selectable text from two temporary shell sessions"]
fn clicks_shift_extension_and_rectangle_select_only_the_active_pty() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, [a, b]) = split(&win, dir.path());
    let [left, right, ..] = app.bottom.bounds;
    let plain = Modifiers::default();

    begin(&mut app, 0, cell(left, 3, a), 2, plain);
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("abcdef"));
    begin(&mut app, 0, cell(left, 9, a), 2, plain);
    app.extend_term_selection(cell(left, 1, a));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("abcdef word"));
    begin(&mut app, 0, cell(left, 8, a), 3, plain);
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("abcdef word\n"));

    begin(&mut app, 0, cell(left, 2, a), 1, plain);
    app.extend_term_selection(cell(left, 4, a));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("cd"));
    // Shift can extend or reverse a completed selection around its first press.
    for (end, expected) in [(6, "cdef"), (0, "ab")] {
        begin(&mut app, 0, cell(left, end, a), 1, SHIFT);
        app.finish_term_selection();
        assert_eq!(app.term_selected_text().as_deref(), Some(expected));
    }
    begin(&mut app, 0, cell(left, 1, a), 1, BLOCK);
    app.extend_term_selection(cell(left, 3, a + 1));
    app.extend_term_selection(cell(right, 5, b + 1));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("bc\n23"));

    // A Shift press over the other pane cannot extend the old pane's anchor.
    begin(&mut app, 1, cell(right, 1, b), 1, SHIFT);
    app.extend_term_selection(cell(right, 3, b));
    app.extend_term_selection(cell(left, 0, a));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("vw"));
    app.cmd("termSelectAll").unwrap();
    let copied = app.term_selected_text().unwrap();
    assert!(copied.contains("ARCHIVE-1") && copied.contains("uvwxyz word\n123456"));
    assert!(!copied.contains("ARCHIVE-0") && !copied.contains("abcdef word"));
    app.cmd("termClearSelection").unwrap();
    assert!(app.term_selected_text().is_none());
    app.cmd("leftTerm").unwrap();
    app.cmd("termSelectAll").unwrap();
    let copied = app.term_selected_text().unwrap();
    assert!(copied.contains("ARCHIVE-0") && !copied.contains("ARCHIVE-1"));
    app.kill_term();
}

#[test]
#[ignore = "switches panes and hides the owner of a real PTY selection"]
fn hiding_the_owner_during_a_drag_invalidates_edge_ticks_and_the_late_release() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, [a, b]) = split(&win, dir.path());
    let [left, right, ..] = app.bottom.bounds;
    let plain = Modifiers::default();
    for (hide, restore) in [
        ("rightTerm", "leftTerm"),
        ("hidePanel", "showTerminal"),
        ("showProblems", "showTerminal"),
    ] {
        begin(&mut app, 0, cell(left, 0, a), 1, plain);
        app.extend_term_selection(cell(left, 2, a));
        assert_eq!(app.term_selected_text().as_deref(), Some("ab"));
        app.extend_term_selection((left.x + 30., left.y - 15.));
        let tick = Arc::downgrade(app.bottom.edge.as_ref().unwrap());
        app.cmd(hide).unwrap();
        assert!(app.bottom.selection.is_none());
        assert!(app.bottom.edge.is_none());
        app.extend_term_selection(cell(right, 2, b));
        app.finish_term_selection();
        app.cmd(restore).unwrap();
        assert_eq!(app.bottom.side(), 0);
        assert!(app.term_selected_text().is_none());
        begin(&mut app, 0, cell(left, 3, a), 1, plain);
        app.extend_term_selection(cell(left, 5, a));
        app.term_drag_tick(tick);
        app.finish_term_selection();
        assert_eq!(app.term_selected_text().as_deref(), Some("de"));
    }
    app.kill_term();
}
