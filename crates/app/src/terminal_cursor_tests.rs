use super::*;
use crate::terminal::{Buffer, CursorShape, Frame, Interaction, mouse::Button};
use history_tests::{run, wait, wait_prompt};
use std::fs;

fn settings(root: &Path, active: &str, inactive: &str, separators: Option<&str>) {
    let dir = root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let mut options = serde_json::json!({
        "terminal.integrated.cursorStyle": active,
        "terminal.integrated.cursorStyleInactive": inactive,
        "terminal.integrated.cursorWidth": 3,
        "terminal.integrated.rightClickBehavior": "selectWord",
    });
    if let Some(separators) = separators {
        options["terminal.integrated.wordSeparators"] = separators.into();
    }
    fs::write(dir.join("settings.json"), options.to_string()).unwrap();
}

fn cell(app: &App, row: usize, col: usize) -> (f64, f64) {
    let rect = app.bottom.bounds[0];
    let metrics = app.bottom.metrics;
    (
        rect.x + 14. + (col as f64 + 0.25) * metrics.cw,
        rect.y + 6. + (row as f64 + 0.25) * metrics.rh,
    )
}

fn painted(app: &App, side: usize, shape: CursorShape) {
    let frame = app.bottom.at(side).unwrap().frame();
    let (row, col) = frame.cursor.expect("the live PTY cursor must be visible");
    let expected = (shape != CursorShape::Hidden).then_some((row, col, shape));
    assert_eq!(
        app.ui.tools.panes[side].painted_cursor(),
        expected,
        "pane {side}"
    );
}

fn active(app: &App, side: usize) {
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.bottom.side(), side);
    // The shell may have sent DECSCUSR. Compare to the resolved PTY shape,
    // not necessarily the workspace preference underneath it.
    let frame = app.bottom.at(side).unwrap().frame();
    assert_ne!(frame.cursor_style.shape, CursorShape::Hidden);
    painted(app, side, frame.cursor_style.shape);
}

#[test]
#[ignore = "real split shells and a terminal editor in separate temporary workspaces"]
fn focus_and_cursor_settings_follow_the_owning_session_across_workspaces() {
    let one = tempfile::tempdir().unwrap();
    let two = tempfile::tempdir().unwrap();
    let a = dunce::canonicalize(one.path()).unwrap();
    let b = dunce::canonicalize(two.path()).unwrap();
    let win = WindowApp::new();
    let mut app = history_tests::split(&win, &a);
    app.terminal_window_focus(true);
    let [left, right] = app.bottom.pair().unwrap();
    for side in 0..2 {
        assert_eq!(
            app.bottom.at(side).unwrap().interaction(),
            Interaction::default()
        );
    }
    // The newly created left pane has not yet received focus. It should not
    // paint an outline until the user has actually entered that session.
    assert!(app.bottom.at(0).unwrap().frame().cursor.is_some());
    assert_eq!(app.ui.tools.panes[0].painted_cursor(), None);
    active(&app, 1);
    app.cmd("leftTerm").unwrap();
    app.cmd("rightTerm").unwrap();
    active(&app, 1);
    painted(&app, 0, CursorShape::Outline);
    settings(&a, "line", "underline", Some("/"));
    app.reload_terminal_settings();
    for side in 0..2 {
        let interaction = app.bottom.at(side).unwrap().interaction();
        assert_eq!(interaction.cursor.shape, CursorShape::Line);
        assert_eq!(interaction.cursor.width, 3);
        assert_eq!(interaction.cursor.inactive, CursorShape::Underline);
        assert_eq!(&*interaction.word_separators, "/");
    }
    active(&app, 1);
    painted(&app, 0, CursorShape::Underline);
    app.terminal_window_focus(false);
    painted(&app, 1, CursorShape::Underline);
    app.terminal_window_focus(true);
    active(&app, 1);
    app.cmd("leftTerm").unwrap();
    active(&app, 0);
    painted(&app, 1, CursorShape::Underline);
    app.focus(Focus::Code);
    app.term_frame();
    painted(&app, 0, CursorShape::Underline);

    settings(&b, "underline", "none", Some(""));
    app.folder(b);
    app.cmd("termNewEditor").unwrap();
    let editor = app.terminal_editor_id().unwrap();
    wait_prompt(&mut app, EDITOR_SIDE);
    active(&app, EDITOR_SIDE);
    app.cmd("termFind").unwrap();
    assert_eq!(app.focus, Focus::TermFind);
    painted(&app, EDITOR_SIDE, CursorShape::Hidden);
    app.cmd("termFindClose").unwrap();
    active(&app, EDITOR_SIDE);
    app.folder(a);
    settings(&app.root, "block", "line", Some("|"));
    app.reload_terminal_settings();
    let options = |id| {
        app.bottom
            .tabs
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .term
            .interaction()
    };
    for id in [left, right] {
        let prefs = options(id);
        assert_eq!(prefs.cursor.shape, CursorShape::Block);
        assert_eq!(prefs.cursor.inactive, CursorShape::Line);
        assert_eq!(&*prefs.word_separators, "|");
    }
    let editor_prefs = options(editor);
    assert_eq!(editor_prefs.cursor.shape, CursorShape::Underline);
    assert_eq!(editor_prefs.cursor.inactive, CursorShape::Hidden);
    assert!(editor_prefs.word_separators.is_empty());
    app.cmd(&format!("termSelect:{right}")).unwrap();
    active(&app, 1);
    painted(&app, 0, CursorShape::Line);
    app.kill_term();
}

fn row(frame: &Frame, expected: &str) -> Option<usize> {
    frame.lines.iter().position(|line| {
        line.iter()
            .map(|s| s.text.as_str())
            .collect::<String>()
            .trim_end()
            == expected
    })
}

fn double_click(app: &mut App, point: (f64, f64), expected: &str) {
    app.start_term_selection(0, point, 2, Modifiers::default());
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some(expected));
    assert_eq!(app.ui.tools.panes[0].painted_cursor(), None);
}

#[test]
fn a_double_click_in_the_wrapped_tail_selects_the_whole_unicode_path() {
    // ConPTY may reflow a long write differently from native Unix terminals.
    // Keep exact wrap and wide-cell boundaries deterministic in this fixture.
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    let rect = Rect {
        x: 40.,
        y: 80.,
        width: 180.,
        height: 92.,
    };
    app.bottom.bounds[0] = rect;
    let buffer = Buffer::from_ansi(4, 10, 32, "src/abcde/路径.rs\r\nnext".as_bytes(), 17, 1);
    let point = cell(&app, 1, 1);
    app.bottom.selection = Some(ui::TerminalSelection::with_kind(
        buffer,
        rect,
        point,
        Kind::Semantic,
    ));
    app.finish_term_selection();
    assert_eq!(
        app.term_selected_text().as_deref(),
        Some("src/abcde/路径.rs")
    );
}

#[test]
#[ignore = "real shell output, live word settings, alternate-screen fixture and process exit"]
fn semantic_selection_and_find_stay_independent_while_the_cursor_tracks_the_live_grid() {
    let tmp = tempfile::tempdir().unwrap();
    const PATH_LINE: &str = "pre src/文档/needle_part.rs:20 post";
    const BRACKETS: &str = "before(outer(inner)tail)after";
    let data = format!(
        "{}{PATH_LINE}\n{BRACKETS}\nleft/needle-right\n",
        "filler\n".repeat(48)
    );
    fs::write(tmp.path().join("words.txt"), data).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.bottom.bounds[0] = Rect {
        x: 40.,
        y: 100.,
        width: 1400.,
        height: 412.,
    };
    app.cmd("showTerminal").unwrap();
    app.terminal_window_focus(true);
    wait_prompt(&mut app, 0);
    let read = if cfg!(windows) {
        "Get-Content -Encoding UTF8 words.txt"
    } else {
        "cat words.txt"
    };
    run(&mut app, 0, read);
    let frame = wait(&mut app, 0, "unicode data", |f| row(f, PATH_LINE).is_some());
    let path = cell(&app, row(&frame, PATH_LINE).unwrap(), 8);
    let bracket = cell(&app, row(&frame, BRACKETS).unwrap(), 6);
    active(&app, 0);
    double_click(&mut app, path, "src/文档/needle_part.rs:20");
    settings(&app.root, "line", "outline", Some("/"));
    app.reload_terminal_settings();
    // A frozen selection keeps its original boundaries through a hot reload.
    assert_eq!(
        app.term_selected_text().as_deref(),
        Some("src/文档/needle_part.rs:20")
    );
    app.cmd("termClearSelection").unwrap();
    active(&app, 0);
    double_click(&mut app, path, "文档");
    app.cmd("termClearSelection").unwrap();
    let mods = Modifiers::default();
    let capture = app.term_mouse_down(0, path, Button::Right, mods).unwrap();
    app.term_mouse_up(capture, path, mods);
    assert!(app.ui.tools.menu.get_untracked().unwrap().selected);
    assert_eq!(app.term_selected_text().as_deref(), Some("文档"));
    app.cmd("termClearSelection").unwrap();
    settings(&app.root, "line", "outline", Some(""));
    app.reload_terminal_settings();
    double_click(&mut app, path, PATH_LINE);
    double_click(&mut app, bracket, "(outer(inner)tail)");
    app.cmd("termClearSelection").unwrap();

    // Find still treats '/' and '-' as boundaries, and '_' as part of a word.
    app.cmd("termFind").unwrap();
    let find = app.ui.tools.find;
    set(find.query, "needle".to_owned());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    app.cmd("termWord").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while find.count.get_untracked() != "1 of 1" {
        app.poll();
        assert!(Instant::now() < deadline, "{}", find.count.get_untracked());
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(find.options.get_untracked().whole_word);
    painted(&app, 0, CursorShape::Outline);
    app.cmd("termFindClose").unwrap();
    active(&app, 0);
    app.cmd("termHistory").unwrap();
    assert!(app.bottom.history.as_ref().unwrap().preview.is_some());
    assert_eq!(app.ui.tools.panes[0].painted_cursor(), None);
    app.cmd("dismiss").unwrap();
    active(&app, 0);
    app.cmd("termScrollToTop").unwrap();
    wait(&mut app, 0, "cursor scrolled out", |f| {
        f.scrollback > 0 && f.cursor.is_none()
    });
    assert_eq!(app.ui.tools.panes[0].painted_cursor(), None);
    app.cmd("termScrollToBottom").unwrap();
    wait(&mut app, 0, "cursor at bottom", |f| {
        f.scrollback == 0 && f.cursor.is_some()
    });
    active(&app, 0);

    // On Unix the PTY carries the application's exact DECSCUSR sequence.
    // ConPTY can replace it with a console host style on Windows.
    #[cfg(unix)]
    {
        app.term_write(
            b"printf '\\033[4 qOVERRIDE_%s\\n' OK; read reply; printf '\\033[0 qRETURN_%s\\n' OK\r",
        );
        wait(&mut app, 0, "steady underline override", |f| {
            row(f, "OVERRIDE_OK").is_some()
        });
        painted(&app, 0, CursorShape::Underline);
        assert_eq!(
            app.bottom.term().unwrap().interaction().cursor.shape,
            CursorShape::Line
        );
        app.term_write(b"\r");
        wait(&mut app, 0, "end cursor override", |f| {
            row(f, "RETURN_OK").is_some()
        });
    }

    let (command, quit) = slider_tests::alternate_screen();
    app.term_write(command.as_bytes());
    wait(&mut app, 0, "alternate grid", |f| {
        f.alternate
            && f.lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("Tracking pointer"))
    });
    active(&app, 0);
    app.terminal_window_focus(false);
    painted(&app, 0, CursorShape::Outline);
    app.terminal_window_focus(true);
    app.term_write(quit);
    wait(&mut app, 0, "primary grid", |f| {
        !f.alternate && row(f, "RESTORED_OK").is_some()
    });
    active(&app, 0);
    app.term_write(b"exit 0\r");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !app.term_exited() {
        app.poll();
        assert!(Instant::now() < deadline, "shell did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    app.term_frame();
    assert_eq!(app.ui.tools.panes[0].painted_cursor(), None);
    app.kill_term();
}
