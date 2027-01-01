//! Link activation from the workbench, with real session identities. Freeze
//! deterministic VT output for wrap boundaries that differ across shells.
use super::*;
use crate::terminal::{Buffer, Frame, Hit};
use std::fs;

const WIDTH: usize = 46;
const HEIGHT: usize = 20;
const CELL: f64 = 14. * 1126. / 2048.;
const BASE: usize = 37;

fn split(win: &WindowApp, root: &Path) -> App {
    let mut app = create(win, root);
    app.bottom.bounds = [30., 470., 0., 0.].map(|x| Rect {
        x,
        y: 112.,
        width: 28. + (WIDTH as f64 + 0.5) * CELL,
        height: 12. + HEIGHT as f64 * 20.,
    });
    app.cmd("splitTerm").unwrap();
    assert_eq!(app.bottom.side(), 1);
    app
}

fn cell(app: &App, side: usize, row: usize, column: usize) -> (f64, f64) {
    let bounds = app.bottom.bounds[side];
    (
        bounds.x + 14. + (column as f64 + 0.5) * CELL,
        bounds.y + 6. + (row as f64 + 0.5) * 20.,
    )
}

fn freeze(app: &mut App, text: &str, revision: u64) {
    let buffer = Buffer::from_ansi(
        HEIGHT as u16,
        WIDTH as u16,
        80,
        text.as_bytes(),
        BASE,
        revision,
    );
    let side = app.bottom.side();
    let bounds = app.bottom.bounds[side];
    let anchor = cell(app, side, HEIGHT - 1, 0);
    app.bottom.selection = Some(ui::TerminalSelection::new(buffer, bounds, anchor));
    app.term_frame();
}

fn unmarked(app: &App, side: usize) {
    let pane = app.ui.tools.panes[side];
    assert!(pane.link_hit().is_none());
    assert!(pane.link_hint().is_none());
}

#[test]
#[ignore = "starts a PTY pair and freezes compiler output in a temporary workspace"]
fn wrapped_diagnostics_respect_cell_width_workspace_and_snapshot_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = dunce::canonicalize(tmp.path()).unwrap();
    let root = parent.join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    let file = "src/diagnostic-that-wraps-across-terminal-rows.rs";
    fs::write(root.join(file), "first\nsecond\nthird\n").unwrap();
    fs::write(root.join("notes.md"), "# title\nabcdef\n").unwrap();
    fs::write(parent.join("secret.md"), "outside\n").unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, &root);
    app.cmd("leftTerm").unwrap();
    let diagnostic = format!("{file}:3:4");
    let text = format!("告警 --> {diagnostic}\r\n../secret.md:1:1\r\n./missing.rs:4:5");
    freeze(&mut app, &text, 123);
    let pointer = cell(&app, 0, 1, 2);
    let pane = app.ui.tools.panes[0];
    assert!(app.hover_terminal_link(Some((0, pointer))));
    assert_eq!(
        pane.link_hit(),
        Some(Hit {
            start: (BASE, 9),
            end: (BASE + 1, 9 + diagnostic.len() - WIDTH),
        })
    );
    assert!(pane.link_hint().unwrap().contains("terminal-rows.rs:3:4"));
    unmarked(&app, 1);
    app.hover_terminal_link(None);
    unmarked(&app, 0);

    for row in [2, 3] {
        let point = cell(&app, 0, row, 5);
        assert!(!app.hover_terminal_link(Some((0, point))));
        assert!(app.follow_terminal_link(0, point).is_err());
        assert!(app.review.is_none());
        unmarked(&app, 0);
    }
    assert!(app.tabs.find_path(&parent.join("secret.md")).is_none());

    assert!(app.hover_terminal_link(Some((0, pointer))));
    app.follow_terminal_link(0, pointer).unwrap();
    let loc = app.location().unwrap();
    assert_eq!(loc.path, root.join(file));
    assert_eq!((loc.line, loc.column), (3, 4));
    assert_eq!(app.focus, Focus::Code);
    app.cmd("leftTerm").unwrap();
    freeze(&mut app, "./notes.md:1:1", 124);
    let point = cell(&app, 0, 0, 5);
    assert!(app.hover_terminal_link(Some((0, point))));
    assert!(pane.link_hint().unwrap().contains("notes.md:1:1"));
    // Same grid cell and same filename, but the row now links elsewhere.
    freeze(&mut app, "./notes.md(2,3)", 125);
    unmarked(&app, 0);
    assert!(app.follow_terminal_link(0, point).is_err());
    assert_eq!(app.location().unwrap(), loc);
    assert!(app.hover_terminal_link(Some((0, point))));
    assert!(pane.link_hint().unwrap().contains("notes.md:2:3"));
    app.follow_terminal_link(0, point).unwrap();
    let next = app.location().unwrap();
    assert_eq!(next.path, root.join("notes.md"));
    assert_eq!((next.line, next.column), (2, 3));
    app.kill_term();
}

#[test]
#[ignore = "checks URL review and terminal replacement with temporary PTYs"]
fn wrapped_url_has_a_cancel_default_and_a_session_bound_review() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, tmp.path());
    let url = "https://example.invalid/long/path/that/wraps/across/rows?q=42";
    let text = format!("see ({url}).");
    let pointer = cell(&app, 1, 1, 3);
    let open_review = |app: &mut App| {
        freeze(app, &text, 555);
        assert!(app.hover_terminal_link(Some((1, pointer))));
        assert!(app.ui.tools.panes[1].link_hint().unwrap().contains(url));
        assert_eq!(
            app.ui.tools.panes[1].link_hit(),
            Some(Hit {
                start: (BASE, 5),
                end: (BASE + 1, 5 + url.len() - WIDTH),
            })
        );
        app.follow_terminal_link(1, pointer).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "review");
        assert!(app.ui.review.get_untracked().contains(url));
        let rows = app.ui.choices.get_untracked();
        assert_eq!(app.choice, 0);
        assert!(rows[0].active && rows[0].action == Action::Review(app.review_id, false));
        assert_eq!(rows[1].label, "Open link");
        let Some(Review::TerminalLink(plan)) = app.review.as_ref() else {
            panic!("Expected a terminal link review");
        };
        assert!(app.terminal_review_current(plan));
        plan.clone()
    };
    open_review(&mut app);
    let cancelled = app.review_id;
    app.cmd("choose").unwrap();
    assert!(app.review.is_none());
    assert_ne!(app.ui.palette.get_untracked(), "review");
    app.act(Action::Review(cancelled, true)).unwrap();
    assert!(app.review.is_none());
    let pending = open_review(&mut app);
    assert_ne!(app.review_id, cancelled);
    // Check the validation guard directly. Never approve a live URL.
    app.panel_command("newTerm").unwrap();
    assert!(!app.bottom.split());
    assert!(!app.terminal_review_current(&pending));
    unmarked(&app, 1);
    app.kill_term();
}

fn wait_for_output(app: &mut App, side: usize, ready: impl Fn(&Frame) -> bool) -> Frame {
    let deadline = Instant::now() + Duration::from_secs(25);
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

fn find_row(frame: &Frame, prefix: &str) -> Option<usize> {
    frame.lines.iter().position(|line| {
        line.iter()
            .map(|span| span.text.as_str())
            .collect::<String>()
            .starts_with(prefix)
    })
}

#[test]
#[ignore = "reads real output and scrolls a split PTY in a temporary workspace"]
fn both_live_panes_reject_a_stale_click_after_scroll_or_panel_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    for name in ["left.md", "right.md"] {
        fs::write(root.join(name), "heading\ncontent\n").unwrap();
    }
    let rows = format!(
        "{}./left.md:2:4\n./right.md:1:3\nEND-OF-LINKS\n",
        "row\n".repeat(50)
    );
    fs::write(root.join("rows.txt"), rows).unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, &root);
    for side in 0..2 {
        wait_for_output(&mut app, side, |f| f.lines.iter().any(|l| !l.is_empty()));
        // Hold the input on a known line. A shell prompt can scroll the last
        // diagnostic after the marker is printed, invalidating the pointer.
        let command = if cfg!(windows) {
            "Get-Content rows.txt; Read-Host LINK-IDLE\r"
        } else {
            "cat rows.txt; printf 'LINK-IDLE: '; read reply\r"
        };
        app.bottom
            .at(side)
            .unwrap()
            .write(command.as_bytes())
            .unwrap();
    }
    let [left, right] = [0, 1].map(|side| {
        let frame = wait_for_output(&mut app, side, |f| {
            find_row(f, "END-OF-LINKS").is_some() && find_row(f, "LINK-IDLE").is_some()
        });
        let row = find_row(&frame, "./right.md").unwrap();
        assert_eq!(find_row(&frame, "./left.md"), Some(row - 1));
        cell(&app, side, row, 4)
    });
    assert!(app.hover_terminal_link(Some((1, right))));
    assert!(app.ui.tools.panes[1].link_hit().is_some());
    assert!(app.hover_terminal_link(Some((0, left))));
    unmarked(&app, 1);
    assert_eq!(app.bottom.side(), 1);
    let hit = app.ui.tools.panes[0].link_hit().unwrap();
    app.bottom.at(0).unwrap().scroll(1);
    wait_for_output(&mut app, 0, |f| f.scrollback == 1);
    unmarked(&app, 0);
    assert!(app.follow_terminal_link(0, left).is_err());
    assert!(app.tabs.find_path(&root.join("right.md")).is_none());
    assert!(app.hover_terminal_link(Some((0, left))));
    let fresh = app.ui.tools.panes[0].link_hit().unwrap();
    assert_eq!(fresh.start.0 + 1, hit.start.0);
    app.follow_terminal_link(0, left).unwrap();
    let loc = app.location().unwrap();
    assert_eq!(loc.path, root.join("left.md"));
    assert_eq!((loc.line, loc.column), (2, 4));
    app.cmd("termFind").unwrap();
    assert!(app.cmd("termOpenMatch").is_err());
    set(app.ui.tools.find.query, "ight.md".into());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.ui.tools.find.count.get_untracked() != "1 of 1" {
        app.poll();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    app.cmd("termOpenMatch").unwrap();
    let loc = app.location().unwrap();
    assert_eq!(loc.path, root.join("right.md"));
    assert_eq!((loc.line, loc.column), (1, 3));
    assert!(app.hover_terminal_link(Some((1, right))));
    app.panel_command("showProblems").unwrap();
    unmarked(&app, 1);
    assert!(app.follow_terminal_link(1, right).is_err());
    assert_eq!(app.location().unwrap(), loc);
    app.kill_term();
}
