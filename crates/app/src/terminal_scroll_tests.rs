//! Real PTY scrollback. Wait for settled positions, not a particular frame
//! of the animation, so a slow renderer or shell does not affect assertions.
use super::*;
use std::fs;

fn configure(app: &mut App, enabled: Option<bool>) {
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let mut settings = serde_json::json!({"terminal.integrated.fontSize": 14});
    if let Some(enabled) = enabled {
        settings["terminal.integrated.smoothScrolling"] = enabled.into();
    }
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
    assert_eq!(app.bottom.smooth_scrolling, enabled.unwrap_or(false));
}

fn wheel(app: &mut App, side: usize, delta: Wheel) {
    let r = app.bottom.bounds[side];
    app.terminal_wheel(
        side,
        (r.x + 30., r.y + 25.),
        delta,
        Modifiers::default(),
        false,
    );
}

fn moving(app: &App, side: usize) -> bool {
    app.bottom.at(side).unwrap().smooth_scrolling()
}

#[test]
fn smooth_scrolling_requires_a_boolean_and_navigation_never_starts_a_shell() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    assert!(!app.bottom.smooth_scrolling);
    configure(&mut app, Some(true));
    fs::write(
        dir.path().join(".vscode/settings.json"),
        r#"{"terminal.integrated.smoothScrolling":"true"}"#,
    )
    .unwrap();
    app.reload_terminal_settings();
    assert!(!app.bottom.smooth_scrolling);
    assert!(app.cmd("termScrollToTop").is_err());
    assert!(app.bottom.tabs.is_empty());
}

fn settled(app: &mut App, side: usize, offset: usize) -> crate::terminal::Frame {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll();
        let term = app.bottom.at(side).unwrap();
        let frame = term.frame();
        let state = term.mouse_state();
        let grid = app.bottom.metrics.grid(app.bottom.bounds[side]);
        if !term.smooth_scrolling()
            && state.offset == offset
            && frame.scrollback == offset
            && (frame.lines.len(), frame.cols) == (grid.0 as usize, grid.1 as usize)
        {
            return frame;
        }
        assert!(
            Instant::now() < deadline,
            "pane {side}, expected {offset}, frame {}, state {state:?}, animating {}",
            frame.scrollback,
            term.smooth_scrolling()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "accumulates wheel and trackpad input over two real PTY histories"]
fn wheel_goals_are_per_session_and_touchpad_input_lands_relative_to_the_goal() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, _) = selection_tests::split(&win, dir.path());
    configure(&mut app, None);
    for side in 0..2 {
        settled(&mut app, side, 0);
    }
    // At 14 px two wheel notches move exactly five rows.
    wheel(&mut app, 0, Wheel::Lines(2.));
    assert!(!moving(&app, 0));
    settled(&mut app, 0, 5);
    assert_eq!(app.bottom.side(), 1);
    configure(&mut app, Some(true));
    wheel(&mut app, 0, Wheel::Lines(2.));
    assert!(moving(&app, 0));
    wheel(&mut app, 0, Wheel::Lines(2.));
    wheel(&mut app, 1, Wheel::Lines(4.));
    assert!(moving(&app, 1));
    // A 32 px gesture removes two rows from the right destination (10),
    // not from the transient position of its first animation frame.
    wheel(&mut app, 1, Wheel::Pixels(-32.));
    assert!(!moving(&app, 1));
    app.cmd("leftTerm").unwrap();
    settled(&mut app, 0, 15);
    settled(&mut app, 1, 8);
    wheel(&mut app, 0, Wheel::Lines(-2.));
    configure(&mut app, Some(false));
    // Changing the preference only affects subsequent wheel events.
    settled(&mut app, 0, 10);
    wheel(&mut app, 0, Wheel::Lines(-2.));
    assert!(!moving(&app, 0));
    settled(&mut app, 0, 5);
    settled(&mut app, 1, 8);

    configure(&mut app, Some(true));
    wheel(&mut app, 0, Wheel::Lines(2.));
    app.cmd("termScrollToBottom").unwrap();
    assert!(!moving(&app, 0));
    let bottom = settled(&mut app, 0, 0);
    let page = bottom.lines.len();
    let history = bottom.top - bottom.base;
    assert!(history > page);
    for (command, offset) in [
        ("termScrollUp", 1),
        ("termScrollUpPage", page + 1),
        ("termScrollDown", page),
        ("termScrollDownPage", 0),
        ("termScrollToTop", history),
        ("termScrollToBottom", 0),
    ] {
        app.cmd(command).unwrap();
        let frame = settled(&mut app, 0, offset);
        assert_eq!(frame.top, bottom.top - offset);
        assert_eq!(app.focus, Focus::Terminal);
    }
    settled(&mut app, 1, 8);
    app.kill_term();
}

#[test]
#[ignore = "cancels queued motion on selection, hiding, resizing and replacing a live PTY"]
fn selection_and_lifecycle_changes_retire_the_old_animation() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, _) = selection_tests::split(&win, dir.path());
    configure(&mut app, Some(true));
    let pair = app.bottom.pair().unwrap();
    let right = app.bottom.bounds[1];
    settled(&mut app, 0, 0);
    settled(&mut app, 1, 0);
    wheel(&mut app, 1, Wheel::Lines(4.));
    assert!(moving(&app, 1));
    app.start_term_selection(1, (right.x + 20., right.y + 70.), 3, Modifiers::default());
    assert!(!moving(&app, 1));
    app.finish_term_selection();
    let frozen = app.bottom.selection.as_ref().unwrap().frame.clone();
    let text = app.term_selected_text().unwrap();
    // Let the peer run a complete animation while the selected pane stays
    // frozen. No sleep tied to frame rate or interpolation is necessary.
    wheel(&mut app, 0, Wheel::Lines(2.));
    settled(&mut app, 0, 5);
    let after = settled(&mut app, 1, frozen.scrollback);
    assert_eq!(after.top, frozen.top);
    assert_eq!(app.term_selected_text().unwrap(), text);
    app.cmd("termClearSelection").unwrap();
    app.cmd("termScrollToBottom").unwrap();
    settled(&mut app, 1, 0);

    wheel(&mut app, 1, Wheel::Lines(4.));
    app.cmd("leftTerm").unwrap();
    // Focus moved, but the right pane is still visible.
    settled(&mut app, 1, 10);
    wheel(&mut app, 0, Wheel::Lines(2.));
    app.cmd("termFind").unwrap();
    assert!(!moving(&app, 0));
    app.cmd("termFindClose").unwrap();
    app.cmd("termScrollToBottom").unwrap();
    settled(&mut app, 0, 0);
    wheel(&mut app, 0, Wheel::Lines(2.));
    wheel(&mut app, 1, Wheel::Lines(-2.));
    app.cmd("hidePanel").unwrap();
    assert!(!moving(&app, 0) && !moving(&app, 1));
    app.cmd("termScrollToBottom").unwrap();
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "terminal");
    settled(&mut app, 0, 0);
    wheel(&mut app, 0, Wheel::Lines(4.));
    app.zoom_terminal_font(2.);
    assert!(!moving(&app, 0));
    // A busy machine might already have applied a frame before zoom.
    // Use an explicit bottom position as the next gesture's baseline.
    app.cmd("termScrollToBottom").unwrap();
    settled(&mut app, 0, 0);
    app.zoom_terminal_font(-2.);
    settled(&mut app, 0, 0);
    app.cmd("rightTerm").unwrap();
    app.cmd("termScrollToBottom").unwrap();
    settled(&mut app, 1, 0);
    wheel(&mut app, 1, Wheel::Lines(4.));
    app.cmd("restartTerm").unwrap();
    let replacement = app.bottom.pair().unwrap();
    assert_eq!(replacement[0], pair[0]);
    assert_ne!(replacement[1], pair[1]);
    assert!(!moving(&app, 1));
    wheel(&mut app, 0, Wheel::Lines(2.));
    settled(&mut app, 0, 5);
    settled(&mut app, 1, 0);
    app.kill_term();
}
