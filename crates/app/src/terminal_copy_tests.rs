//! Exercise the copy commands without acquiring a system clipboard handle.
use super::*;
use std::fs;

type Delivery = (String, Option<String>);

fn capture(app: &mut App, fail: bool) -> mpsc::Receiver<Delivery> {
    let (tx, rx) = mpsc::channel();
    app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
        tx.send((text, html)).unwrap();
        if fail {
            Err("clipboard busy".into())
        } else {
            Ok(())
        }
    }));
    rx
}

fn cell(bounds: Rect, column: usize, row: usize) -> (f64, f64) {
    const WIDTH: f64 = 14. * 1126. / 2048.;
    (
        bounds.x + 14. + (column as f64 + 0.25) * WIDTH,
        bounds.y + 7. + 20. * row as f64,
    )
}

#[test]
fn html_copy_needs_an_active_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let sink = capture(&mut app, false);
    assert!(app.cmd("termCopySelectionAsHtml").is_err());
    assert!(sink.try_recv().is_err());
    assert!(app.bottom.clipboard.is_none());
}

#[test]
#[ignore = "opens a real terminal with a deterministic frozen ANSI selection"]
fn html_and_plain_text_come_from_the_same_snapshot_and_survive_failed_writes() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let failed = capture(&mut app, true);
    let bounds = Rect {
        x: 0.,
        y: 100.,
        width: 600.,
        height: 212.,
    };
    app.bottom.bounds[0] = bounds;
    app.cmd("showTerminal").unwrap();
    assert!(app.cmd("termCopySelectionAsHtml").is_err());
    assert!(failed.try_recv().is_err());
    let buffer = crate::terminal::Buffer::from_ansi(
        3,
        32,
        64,
        b"left:\x1b[1;38;2;18;52;86mA<&\x1b[0m:right\r\nunselected",
        10,
        99,
    );
    app.zoom_terminal_font(19. - app.bottom.metrics.font);
    let m = app.bottom.metrics;
    let position = |column: f64| (bounds.x + 14. + m.cw * (column + 0.25), bounds.y + 7.);
    app.bottom.selection = Some(ui::TerminalSelection::with_metrics(
        buffer,
        bounds,
        position(5.),
        Kind::Simple,
        m,
    ));
    app.extend_term_selection(position(8.));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("A<&"));
    assert!(app.cmd("termCopySelectionAsHtml").is_err());
    let first = failed.try_recv().unwrap();
    assert!(app.cmd("termCopyAndClear").is_err());
    assert_eq!(failed.try_recv().unwrap(), ("A<&".into(), None));
    assert!(failed.try_recv().is_err());
    assert_eq!(app.term_selected_text().as_deref(), Some("A<&"));
    let sink = capture(&mut app, false);
    app.cmd("termCopySelectionAsHtml").unwrap();
    let retry = sink.try_recv().unwrap();
    assert_eq!(first, retry);
    let (text, html) = retry;
    assert_eq!(text, "A<&");
    let html = html.unwrap();
    assert!(html.contains("font-size: 19px;"));
    assert!(html.contains("color: #123456;") && html.contains("font-weight: bold;"));
    assert!(html.contains("A&lt;&amp;") && !html.contains("A<&"));
    assert!(!html.contains("left:") && !html.contains(":right") && !html.contains("unselected"));
    assert_eq!(app.term_selected_text(), Some(text.clone()));
    app.cmd("termCopyAndClear").unwrap();
    assert_eq!(sink.try_recv().unwrap(), (text, None));
    assert!(sink.try_recv().is_err());
    assert!(!app.bottom.selecting() && app.bottom.clipboard.is_none());
    app.kill_term();
}

#[test]
#[ignore = "selects known text across two real terminal panes"]
fn only_user_release_copies_once_and_the_drag_owner_supplies_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, [a, b]) = selection_tests::split(&win, dir.path());
    let [left, right, ..] = app.bottom.bounds;
    let sink = capture(&mut app, false);
    let settings = dir.path().join(".vscode/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let plain = Modifiers::default();
    let word = |app: &mut App| app.start_term_selection(0, cell(left, 2, a), 2, plain);
    for setting in [None, Some("false"), Some(r#""true""#)] {
        if let Some(setting) = setting {
            fs::write(
                &settings,
                format!(r#"{{"terminal.integrated.copyOnSelection":{setting}}}"#),
            )
            .unwrap();
        }
        word(&mut app);
        app.release_term_selection();
        assert_eq!(app.term_selected_text().as_deref(), Some("abcdef"));
        assert!(sink.try_recv().is_err());
    }
    fs::write(&settings, r#"{"terminal.integrated.copyOnSelection":true}"#).unwrap();

    // Programmatic selection, a cancelled drag and a click without text
    // must not become clipboard writes when a late mouse-up arrives.
    word(&mut app);
    app.finish_term_selection();
    app.release_term_selection();
    word(&mut app);
    app.focus(Focus::Code);
    app.release_term_selection();
    app.focus(Focus::Terminal);
    app.release_term_selection();
    word(&mut app);
    app.cmd("termSelectAll").unwrap();
    app.release_term_selection();
    assert!(app.term_selected_text().unwrap().contains("ARCHIVE-0"));
    app.start_term_selection(0, cell(left, 0, a), 1, plain);
    app.release_term_selection();
    assert!(!app.bottom.selecting());
    assert!(sink.try_recv().is_err());

    app.start_term_selection(0, cell(left, 0, a), 1, plain);
    app.extend_term_selection(cell(left, 2, a));
    app.extend_term_selection(cell(right, 4, b));
    assert!(sink.try_recv().is_err());
    app.release_term_selection();
    app.release_term_selection();
    assert_eq!(app.bottom.side(), 0);
    assert_eq!(app.term_selected_text().as_deref(), Some("ab"));
    assert_eq!(sink.try_recv().unwrap(), ("ab".into(), None));
    assert!(sink.try_recv().is_err());

    app.start_term_selection(
        0,
        cell(left, 4, a),
        1,
        Modifiers {
            shift: true,
            ..plain
        },
    );
    app.release_term_selection();
    assert_eq!(sink.try_recv().unwrap(), ("abcd".into(), None));
    app.start_term_selection(
        1,
        cell(right, 1, b),
        1,
        Modifiers {
            alt: true,
            shift: true,
            ..plain
        },
    );
    app.extend_term_selection(cell(right, 3, b + 1));
    app.release_term_selection();
    assert_eq!(app.bottom.side(), 1);
    assert_eq!(sink.try_recv().unwrap(), ("vw\n23".into(), None));
    assert_eq!(app.term_selected_text().as_deref(), Some("vw\n23"));
    assert!(sink.try_recv().is_err());

    let failed = capture(&mut app, true);
    word(&mut app);
    app.release_term_selection();
    assert_eq!(failed.try_recv().unwrap(), ("abcdef".into(), None));
    assert!(app.ui.status.get_untracked().contains("clipboard busy"));
    app.release_term_selection();
    assert!(failed.try_recv().is_err());
    assert_eq!(app.term_selected_text().as_deref(), Some("abcdef"));
    let retry = capture(&mut app, false);
    app.cmd("termCopySelection").unwrap();
    assert_eq!(retry.try_recv().unwrap(), ("abcdef".into(), None));
    assert!(app.bottom.has_selection());

    for (hide, restore) in [
        ("rightTerm", "leftTerm"),
        ("hidePanel", "showTerminal"),
        ("showProblems", "showTerminal"),
    ] {
        word(&mut app);
        app.cmd(hide).unwrap();
        app.release_term_selection();
        app.cmd(restore).unwrap();
        app.release_term_selection();
        assert!(!app.bottom.selecting() && retry.try_recv().is_err());
    }
    word(&mut app);
    app.cmd("restartTerm").unwrap();
    app.release_term_selection();
    assert!(!app.bottom.selecting() && retry.try_recv().is_err());
    app.start_term_selection(1, cell(right, 1, b), 2, plain);
    assert_eq!(app.term_selected_text().as_deref(), Some("uvwxyz"));
    app.cmd("killTerm").unwrap();
    app.release_term_selection();
    assert!(!app.bottom.selecting() && retry.try_recv().is_err());
    assert!(app.bottom.clipboard.is_none());
    app.kill_term();
}
