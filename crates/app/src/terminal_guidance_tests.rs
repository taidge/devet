//! Use the first real PowerShell prompt and the workbench's pointer routing.
#![cfg(windows)]

use super::*;
use crate::terminal::{guidance::Settings, mouse::Button};
use history_tests::{split, wait};
use std::{fs, io::Write};
use ui::HintHit;
use wingy::keyboard::{Key, NamedKey as K};

fn wait_input(app: &mut App, side: usize, text: &str) {
    // The shell's B marker, PSReadLine and the published frame can arrive
    // separately. Require two samples of the same complete prompt.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut previous = None;
    loop {
        app.poll();
        let term = app.bottom.at(side).unwrap();
        let prompt = term.completion_prompt();
        let revision = prompt
            .as_ref()
            .filter(|p| p.text == text && p.revision == term.frame().revision)
            .map(|p| p.revision);
        if revision.is_some() && revision == previous {
            app.term_frame();
            return;
        }
        previous = revision;
        assert!(
            Instant::now() < deadline,
            "expected {text:?} on pane {side}, got {prompt:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn first_prompt(app: &App, side: usize) {
    let term = app.bottom.at(side).unwrap();
    let hint = app.ui.tools.panes[side]
        .initial_hint()
        .expect("initial hint");
    assert_eq!(Some(hint.session), app.bottom.session_id(side));
    assert_eq!(term.frame().cursor, Some((hint.row, hint.col)));
    assert!(term.completion_prompt().is_some_and(|p| p.text.is_empty()));
    assert!(term.source().capture().recent_commands().is_empty());
}

fn hit_point(app: &App, side: usize, hit: HintHit) -> (f64, f64) {
    let pane = app.ui.tools.panes[side];
    let hint = pane.initial_hint().unwrap();
    let bounds = app.bottom.bounds[side];
    // The compact hint wraps its second action to the following grid row.
    // Locate the real hit area without assuming a particular font width.
    let local = [hint.row, hint.row + 1]
        .into_iter()
        .find_map(|row| {
            let y = 6. + (row as f64 + 0.5) * hint.metrics.rh;
            (0..bounds.width as usize)
                .map(|x| (x as f64 + 0.5, y))
                .find(|point| pane.hint_hit(*point) == Some(hit))
        })
        .unwrap_or_else(|| panic!("missing {hit:?} in {hint:?}"));
    (bounds.x + local.0, bounds.y + local.1)
}

fn click(app: &mut App, side: usize, hit: HintHit, button: Button) {
    let point = hit_point(app, side, hit);
    let mods = Modifiers::default();
    let capture = app
        .term_mouse_down(side, point, button, mods)
        .expect("hint intercepted the press");
    app.term_mouse_up(capture, point, mods);
    assert!(!app.bottom.has_selection());
}

#[test]
#[ignore = "uses two Windows PowerShell PTYs and real completion requests"]
fn first_prompt_survives_blur_but_suggest_typing_and_dismiss_are_session_local() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, dir.path());
    let [left, right, ..] = app.ui.tools.panes;
    wait_input(&mut app, 0, "");
    wait_input(&mut app, 1, "");
    app.focus(Focus::Code);
    app.terminal_window_focus(false);
    app.term_frame();
    for side in 0..2 {
        first_prompt(&app, side);
    }
    app.terminal_window_focus(true);
    let point = hit_point(&app, 1, HintHit::Disable);
    let mods = Modifiers::default();
    let press = app.term_mouse_down(1, point, Button::Left, mods).unwrap();
    app.cmd("leftTerm").unwrap();
    app.term_mouse_up(press, point, mods);
    assert_eq!(app.bottom.side(), 0);
    first_prompt(&app, 0);
    first_prompt(&app, 1);
    assert!(
        !devet_config::settings::load(dir.path())
            .unwrap()
            .contains_key(Settings::HINT)
    );
    app.cmd("rightTerm").unwrap();
    click(&mut app, 0, HintHit::Suggest, Button::Left);
    assert_eq!(app.bottom.side(), 0);
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.ui.term_suggest.get_untracked().is_none() {
        app.poll();
        assert!(
            Instant::now() < deadline,
            "no completions at the empty prompt"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(app.term_suggest_key(&Key::Named(K::Escape), false));
    app.term_frame();
    assert!(left.initial_hint().is_none());
    assert!(
        app.bottom
            .at(0)
            .unwrap()
            .completion_prompt()
            .unwrap()
            .text
            .is_empty()
    );
    first_prompt(&app, 1);

    app.cmd("rightTerm").unwrap();
    app.term_write(b"e");
    assert!(right.initial_hint().is_none());
    wait_input(&mut app, 1, "e");
    assert!(right.initial_hint().is_none());
    app.term_write(b"cho GUIDANCE\r");
    wait(&mut app, 1, "new empty prompt", |f| {
        f.marks.iter().any(|m| m.exit == Some(0))
            && f.marks
                .last()
                .is_some_and(|m| m.command.is_some() && m.end.is_none())
    });
    assert!(right.initial_hint().is_none());

    let old = app.bottom.session_id(1);
    app.cmd("restartTerm").unwrap();
    wait_input(&mut app, 1, "");
    assert_ne!(old, app.bottom.session_id(1));
    first_prompt(&app, 1);
    click(&mut app, 1, HintHit::Dismiss, Button::Left);
    app.term_frame();
    assert!(right.initial_hint().is_none());
    assert!(app.ui.term_suggest.get_untracked().is_none());
    assert!(
        !devet_config::settings::load(dir.path())
            .unwrap()
            .contains_key(Settings::HINT)
    );
    app.kill_term();
}

#[test]
#[ignore = "writes only the temporary workspace's terminal settings"]
fn context_cancel_preserves_the_hint_and_both_disable_actions_persist_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join(".vscode/settings.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, r#"{"editor.tabSize":3}"#).unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, dir.path());
    wait_input(&mut app, 0, "");
    wait_input(&mut app, 1, "");
    first_prompt(&app, 0);
    for action in ["dismiss", "termDisableInitialHint"] {
        click(&mut app, 1, HintHit::Suggest, Button::Right);
        let menu = app.ui.tools.menu.get_untracked().expect("hint menu");
        assert!(
            menu.entries()
                .into_iter()
                .any(|(key, _, _)| key == "termDisableInitialHint")
        );
        first_prompt(&app, 1);
        app.act(Action::TerminalMenu(menu.id, action)).unwrap();
        assert!(app.ui.tools.menu.get_untracked().is_none());
        if action == "dismiss" {
            first_prompt(&app, 1);
            assert!(
                !devet_config::settings::load(dir.path())
                    .unwrap()
                    .contains_key(Settings::HINT)
            );
        }
    }
    let assert_disabled = |app: &App| {
        let settings = devet_config::settings::load(dir.path()).unwrap();
        assert_eq!(settings[Settings::HINT], false);
        assert_eq!(settings["editor.tabSize"], 3);
        assert!(
            app.ui
                .tools
                .panes
                .iter()
                .all(|pane| pane.initial_hint().is_none())
        );
    };
    assert_disabled(&app);
    app.cmd("restartTerm").unwrap();
    wait_input(&mut app, 1, "");
    assert_disabled(&app);

    fs::write(
        &config,
        r#"{"editor.tabSize":3,"terminal.integrated.initialHint":true}"#,
    )
    .unwrap();
    app.reload_terminal_settings();
    app.cmd("restartTerm").unwrap();
    wait_input(&mut app, 1, "");
    first_prompt(&app, 1);
    click(&mut app, 1, HintHit::Disable, Button::Left);
    assert_disabled(&app);
    app.cmd("workbench.action.disableTerminalInitialHint")
        .unwrap();
    assert_disabled(&app);
    app.kill_term();
}

#[test]
#[ignore = "mounts the complete workbench with a live resizable PowerShell PTY"]
fn resize_overlay_follows_the_last_actual_grid_then_expires_without_more_output() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1440, 800, 1.).unwrap();
    let mut app = create(&win, dir.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let host = win.app();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let paint = |stage: &str| {
        settle();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        if let Some(directory) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
            fs::File::create_new(PathBuf::from(directory).join(format!("guidance-{stage}.rgba")))
                .unwrap()
                .write_all(raster.pixels())
                .unwrap();
        }
    };
    settle();
    app.cmd("showTerminal").unwrap();
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    wait_input(&mut app, 0, "");
    first_prompt(&app, 0);
    paint("initial");
    let pane = app.ui.tools.panes[0];
    let full = app.bottom.bounds[0];
    let smaller = Rect {
        width: full.width - 150.,
        height: full.height - 40.,
        ..full
    };
    // Let the one-second launch grace period pass without sending any input.
    std::thread::sleep(Duration::from_millis(1050));
    app.poll();
    assert!(pane.size_overlay().is_none());
    let resize = |app: &mut App, bounds| {
        let (rows, cols) = app.bottom.metrics.grid(bounds);
        app.term_resize(0, bounds);
        let frame = wait(app, 0, "PTY resize", |frame| {
            frame.cols == usize::from(cols) && frame.lines.len() == usize::from(rows)
        });
        let state = app.bottom.at(0).unwrap().mouse_state();
        assert_eq!((state.cols, state.rows), (frame.cols, frame.lines.len()));
        format!("{} x {}", frame.cols, frame.lines.len())
    };
    let first = resize(&mut app, smaller);
    assert_eq!(pane.size_overlay(), Some(first.clone()));
    // Make the old wake distinguishable from the second resize's deadline.
    std::thread::sleep(Duration::from_millis(150));
    let final_resize = Instant::now();
    let last = resize(&mut app, full);
    assert_ne!(first, last);
    assert_eq!(pane.size_overlay(), Some(last));
    paint("size");
    let deadline = Instant::now() + Duration::from_secs(4);
    while pane.size_overlay().is_some() {
        app.poll();
        settle();
        assert!(
            Instant::now() < deadline,
            "size remained visible on an idle PTY"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(final_resize.elapsed() >= Duration::from_millis(500));

    let config = dir.path().join(".vscode/settings.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        config,
        r#"{"terminal.integrated.resizeDimensionsOverlay.enabled":false}"#,
    )
    .unwrap();
    app.reload_terminal_settings();
    assert_eq!(resize(&mut app, smaller), first);
    assert!(pane.size_overlay().is_none());
    app.kill_term();
}
