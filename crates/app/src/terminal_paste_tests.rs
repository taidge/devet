//! Drive the paste review without reading or modifying the desktop clipboard.
use super::*;
use std::fs;
use wingy::keyboard::{Key, NamedKey as K};

const ALWAYS: &str = r#"{"terminal.integrated.enableMultiLinePasteWarning":"always"}"#;

/// Selection belongs between the background and text. This fixture never
/// reads a desktop surface or a user's clipboard.
#[test]
fn native_terminal_paints_selection_and_paste_review_without_losing_the_range() {
    use crate::terminal::{Buffer, paste, selection::Kind};
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1000, 680, 1.).unwrap();
    let mut app = create(&win, dir.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    set(app.ui.tools.panel_kind, "terminal".into());
    set(app.ui.tools.title, "PowerShell".into());
    let pane = app.ui.tools.panes[0];
    settle();
    let (tx, rx) = mpsc::channel();
    app.scope
        .request(
            Query::Bounds(pane.grid.get_untracked().unwrap()),
            move |result| {
                if let Ok(QueryValue::Bounds(r)) = result {
                    tx.send(r).unwrap();
                }
            },
        )
        .unwrap();
    settle();
    let rect = rx.try_recv().unwrap();
    assert!(rect.width > 160. && rect.height > 60., "{rect:?}");
    let buffer = Buffer::from_ansi(6, 60, 20, b"abcdef word\r\nsecond line", 0, 1);
    let mut selection = ui::TerminalSelection::with_kind(
        buffer,
        rect,
        (rect.x + 24., rect.y + 12.),
        Kind::Semantic,
    );
    assert_eq!(selection.text(), "abcdef");
    let paint = |label: &str| {
        settle();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        if let Some(output) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
            use std::io::Write;
            fs::File::create_new(PathBuf::from(output).join(format!("{label}.rgba")))
                .unwrap()
                .write_all(raster.pixels())
                .unwrap();
        }
        raster.pixels().to_vec()
    };
    pane.frame(selection.frame.clone(), false, None);
    let normal = paint("plain");
    pane.frame(selection.frame.clone(), false, Some(&selection));
    let highlighted = paint("selection");
    let changes = |before: &[u8], after: &[u8], start: usize, end: usize| {
        let x = rect.x.round() as usize + 14;
        let y = rect.y.round() as usize + 6;
        (y + 1..y + 19)
            .map(|row| {
                (x + start..x + end)
                    .filter(|&col| {
                        let i = 4 * (row * 1000 + col);
                        after[i + 2] > before[i + 2].saturating_add(20)
                    })
                    .count()
            })
            .sum::<usize>()
    };
    assert!(
        changes(&normal, &highlighted, 1, 45) > 500,
        "missing blue selection at {rect:?}"
    );
    assert_eq!(changes(&normal, &highlighted, 49, 84), 0);
    let (palette, active) = pane.painted_theme();
    pane.set_terminal_theme(
        crate::terminal::theme::Palette {
            selection_foreground: Some([255, 80, 40]),
            ..palette
        },
        active,
    );
    let themed = paint("selection-themed");
    assert_ne!(themed, highlighted);
    for row in rect.y.round() as usize + 6..rect.y.round() as usize + 26 {
        let i = 4 * (row * 1000 + rect.x.round() as usize + 14 + 49);
        assert_eq!(
            &themed[i..i + 140],
            &normal[i..i + 140],
            "neighboring text shifted at y={row}"
        );
    }
    pane.set_terminal_theme(palette, active);
    let input = "first line\nsecond line\nthird line\nfourth line";
    let paste::PasteCheck::Ask { count, preview } =
        paste::check_paste(input, false, paste::Warning::Always)
    else {
        panic!()
    };
    app.review(
        Review::TerminalPaste(PastePlan::for_test(input)),
        "Paste",
        paste::paste_prompt(count, &preview),
    );
    let dialog = paint("review");
    assert!(
        highlighted
            .chunks_exact(4)
            .zip(dialog.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count()
            > 20_000
    );
    app.review_key(&Key::Named(K::Escape), false);
    let dismissed = paint("cancelled");
    assert!(changes(&normal, &dismissed, 1, 45) > 500);
}

fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".vscode")).unwrap();
    fs::write(dir.path().join(".vscode/settings.json"), ALWAYS).unwrap();
    dir
}

fn wait(app: &mut App, side: usize, ready: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.poll();
        let pane = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
        let screen = pane
            .term
            .frame()
            .lines
            .iter()
            .map(|line| line.iter().map(|s| s.text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        if ready(&screen) {
            return screen;
        }
        assert!(
            pane.exit.is_none() && Instant::now() < deadline,
            "pane {side}: {screen}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn review(app: &mut App, text: &str) -> u64 {
    app.paste_terminal_text(text.into()).unwrap();
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalPaste(_))
    ));
    assert_eq!(app.ui.palette.get_untracked(), "review");
    assert_eq!(app.choice, 0);
    let id = app.review_id;
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 4);
    assert!(rows[0].active && rows[0].action == Action::Review(id, false));
    assert!(rows[1].action == Action::Review(id, true));
    assert!(rows[2].action == Action::PasteOneLine(id));
    assert!(rows[3].action == Action::PasteRemember(id));
    assert_eq!(rows[3].icon, "ref-off");
    id
}

#[test]
fn pasting_without_a_session_does_not_open_a_terminal_or_review() {
    let dir = workspace();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    for text in ["#single", "#one\n#two"] {
        assert!(app.paste_terminal_text(text.into()).is_err());
        assert!(app.review.is_none() && app.bottom.tabs.is_empty());
    }
}

#[test]
#[ignore = "reads pasted text through a pair of real PTYs, including PowerShell ConPTY"]
fn keyboard_cancel_and_both_paste_choices_are_bound_to_the_original_pane() {
    let dir = workspace();
    let settings = dir.path().join(".vscode/settings.json");
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    app.bottom.bounds = [0., 850., 0., 0.].map(|x| Rect {
        x,
        y: 100.,
        width: 820.,
        height: 360.,
    });
    app.cmd("splitTerm").unwrap();
    let [left, right] = app.bottom.pair().unwrap();
    // Each shell reads data, then prints a receipt. A receipt cannot be
    // confused with input echo. Keep the two readers out of bracketed mode.
    let reader = if cfg!(windows) {
        "Write-Output \"$([char]27)[?2004l\"; 1..8 | ForEach-Object { $s = Read-Host PASTE-INPUT; Write-Output ('RECEIVED[' + $s + ']') }\r"
    } else {
        "printf '\\033[?2004l\\n'; for i in 1 2 3 4 5 6 7 8; do printf 'PASTE-INPUT: '; IFS= read -r s || break; printf 'RECEIVED[%s]\\n' \"$s\"; done\r"
    };
    for side in 0..2 {
        wait(&mut app, side, |s| !s.trim().is_empty());
        app.bottom
            .at(side)
            .unwrap()
            .write(reader.as_bytes())
            .unwrap();
    }
    for side in 0..2 {
        wait(&mut app, side, |s| {
            s.lines().any(|l| l.starts_with("PASTE-INPUT:"))
        });
        assert!(!app.bottom.at(side).unwrap().bracketed_paste());
    }
    app.cmd("termSelectAll").unwrap();
    let selection = app.term_selected_text().unwrap();
    let stale = review(&mut app, "#cancel\r\n#discard");
    assert!(app.paste_terminal_text("#replacement".into()).is_err());
    assert_eq!(app.review_id, stale);
    let preview = app.ui.review.get_untracked();
    assert!(preview.contains("2 lines") && preview.contains("Preview:\n#cancel\n#discard"));
    app.review_key(&Key::Named(K::ArrowUp), false);
    assert_eq!(app.choice, 3);
    app.review_key(&Key::Character(" ".into()), false);
    assert_eq!(app.ui.choices.get_untracked()[3].icon, "ref-on");
    assert_eq!(app.ui.review.get_untracked(), preview);
    app.review_key(&Key::Named(K::Escape), false);
    assert!(app.review.is_none());
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.term_selected_text().unwrap(), selection);
    assert_eq!(fs::read_to_string(&settings).unwrap(), ALWAYS);

    let one = review(&mut app, "#red\r\n#green\n#blue");
    assert_ne!(stale, one);
    for late in [
        Action::PasteRemember(stale),
        Action::PasteOneLine(stale),
        Action::Review(stale, true),
    ] {
        app.act(late).unwrap();
    }
    assert_eq!(app.review_id, one);
    assert_eq!(app.ui.choices.get_untracked()[3].icon, "ref-off");
    for key in [K::Tab, K::ArrowDown] {
        app.review_key(&Key::Named(key), false);
    }
    assert_eq!(app.choice, 2);
    app.review_key(&Key::Named(K::Enter), true);
    assert!(app.review.is_some() && app.bottom.has_selection());
    app.review_key(&Key::Named(K::Enter), false);
    assert!(app.review.is_none() && !app.bottom.selecting());
    assert_eq!(app.focus, Focus::Terminal);
    app.bottom.at(1).unwrap().write(b"-end\r").unwrap();
    let screen = wait(&mut app, 1, |s| s.contains("RECEIVED[#red#green#blue-end]"));
    assert!(!screen.contains("RECEIVED[#cancel"));

    // Changing active pane behind the dialog must not redirect approval.
    let id = review(&mut app, "#first\r\n#second");
    app.panel_command("leftTerm").unwrap();
    assert_eq!(app.bottom.current().unwrap().id, left);
    app.act(Action::Review(id, true)).unwrap();
    assert_eq!(app.bottom.current().unwrap().id, right);
    assert_eq!(app.focus, Focus::Terminal);
    app.act(Action::PasteOneLine(id)).unwrap();
    app.bottom.at(1).unwrap().write(b"-end\r").unwrap();
    let screen = wait(&mut app, 1, |s| s.contains("RECEIVED[#second-end]"));
    assert!(screen.contains("RECEIVED[#first]"));

    // Auto strips a single trailing newline outside bracketed paste. The
    // suffix and the original text must arrive as one line on the left.
    app.cmd("leftTerm").unwrap();
    fs::write(
        &settings,
        r#"{"terminal.integrated.enableMultiLinePasteWarning":"auto"}"#,
    )
    .unwrap();
    app.paste_terminal_text("#left\r\n".into()).unwrap();
    assert!(app.review.is_none());
    app.bottom.at(0).unwrap().write(b"-end\r").unwrap();
    let screen = wait(&mut app, 0, |s| s.contains("RECEIVED[#left-end]"));
    assert!(!screen.contains("RECEIVED[#first]"));
    let store = devet_storage::Store::at(dir.path().join("private"));
    app.store = Some(store.clone());
    fs::write(&settings, ALWAYS).unwrap();
    let accepted = review(&mut app, "#private\n#value");
    app.act(Action::PasteRemember(accepted)).unwrap();
    app.act(Action::PasteOneLine(accepted)).unwrap();
    assert!(app.bottom.paste_never);
    app.bottom.at(0).unwrap().write(b"-end\r").unwrap();
    wait(&mut app, 0, |s| s.contains("RECEIVED[#private#value-end]"));
    assert!(store.load(dir.path()).unwrap().terminal_paste_never);
    let second = WindowApp::new();
    let mut restored = create(&second, dir.path());
    restored.store = Some(store.clone());
    restored.restore(false);
    assert!(restored.bottom.paste_never);
    restored.cmd("termResetPasteWarning").unwrap();
    assert!(!store.load(dir.path()).unwrap().terminal_paste_never);
    assert_eq!(fs::read_to_string(&settings).unwrap(), ALWAYS);
    app.kill_term();
}

#[test]
#[ignore = "checks approval after a real shell exit and terminal replacement"]
fn neither_exit_nor_restarting_the_same_slot_can_retarget_a_review() {
    let dir = workspace();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    app.cmd("showTerminal").unwrap();
    wait(&mut app, 0, |s| !s.trim().is_empty());
    let expired = review(&mut app, "#old\n#unused");
    app.bottom.term().unwrap().write(b"exit\r").unwrap();
    let deadline = Instant::now() + Duration::from_secs(25);
    while !app.term_exited() {
        app.poll();
        assert!(Instant::now() < deadline, "shell did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(app.act(Action::Review(expired, true)).is_err());
    assert!(app.review.is_none());

    app.panel_command("restartTerm").unwrap();
    let original = app.bottom.current().unwrap().id;
    let old = review(&mut app, "#one\n#two");
    app.panel_command("restartTerm").unwrap();
    assert_ne!(app.bottom.current().unwrap().id, original);
    assert!(app.act(Action::PasteOneLine(old)).is_err());
    assert!(app.review.is_none());
    let fresh = review(&mut app, "#new\n#cancel");
    app.act(Action::PasteRemember(fresh)).unwrap();
    assert_eq!(app.ui.choices.get_untracked()[3].icon, "ref-on");
    app.act(Action::Review(fresh, false)).unwrap();
    assert!(app.review.is_none());
    assert_eq!(
        fs::read_to_string(dir.path().join(".vscode/settings.json")).unwrap(),
        ALWAYS
    );
    app.kill_term();
}
