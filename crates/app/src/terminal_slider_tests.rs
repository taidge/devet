//! Pointer interaction over real terminal grids.
use super::*;
use crate::terminal_scrollbar::Bar;
use history_tests::{wait, wait_prompt};
use std::fs;

fn center(r: Rect) -> (f64, f64) {
    (r.x + r.width / 2., r.y + r.height / 2.)
}

fn press(app: &mut App, side: usize) -> Bar {
    let bar = app.terminal_bar(side).expect("visible scrollback");
    assert!(app.press_terminal_scrollbar(side, center(bar.slider)));
    assert!(app.terminal_slider_dragging());
    bar
}

fn stale(app: &mut App) {
    assert!(!app.drag_terminal_slider((-300., -500.)));
    assert!(!app.terminal_slider_dragging());
}

fn position(app: &mut App, side: usize, expected: usize) {
    let bar = app.terminal_bar(side).unwrap();
    assert_eq!(bar.top, expected);
    let offset = bar.history - expected;
    assert_eq!(app.bottom.at(side).unwrap().mouse_state().offset, offset);
    // A scroll updates the live grid synchronously but a repaint is batched.
    wait(app, side, "painted scrollbar position", |frame| {
        frame.top == frame.base + expected && frame.scrollback == offset
    });
}

#[test]
fn an_empty_workbench_never_captures_a_scrollbar_pointer() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    for side in 0..2 {
        assert!(app.terminal_bar(side).is_none());
        assert!(!app.hover_terminal_scrollbar(Some((side, (1., 1.)))));
        assert!(!app.press_terminal_scrollbar(side, (1., 1.)));
    }
    stale(&mut app);
    app.end_terminal_slider_drag();
    assert!(app.bottom.tabs.is_empty());
}

#[test]
#[ignore = "interacts with two live PTY scrollbacks and a frozen selection"]
fn dragging_across_panes_keeps_the_original_owner_and_the_peer_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, [_, line]) = selection_tests::split(&win, tmp.path());
    let [left, right, ..] = app.bottom.bounds;
    let bar = app.terminal_bar(0).unwrap();
    let thumb = center(bar.slider);
    assert_eq!(bar.top, bar.history);
    assert!(bar.history > 10);
    let outside = (bar.track.x - 1., thumb.1);
    assert!(!app.hover_terminal_scrollbar(Some((0, outside))));
    assert!(!app.press_terminal_scrollbar(0, outside));
    assert!(!app.hover_terminal_scrollbar(Some((1, thumb))));
    assert!(app.hover_terminal_scrollbar(Some((0, thumb))));
    app.term_frame();
    let panes = app.ui.tools.panes;
    assert!(panes[0].scrollbar().unwrap().hovered);
    assert!(panes[1].scrollbar().is_none_or(|v| !v.hovered));
    app.hover_terminal_scrollbar(None);
    app.term_frame();
    assert!(panes[0].scrollbar().is_none_or(|v| !v.hovered));

    let metrics = app.bottom.metrics;
    let point = (
        right.x + 14. + 2.25 * metrics.cw,
        right.y + 6. + (line as f64 + 0.25) * metrics.rh,
    );
    app.start_term_selection(1, point, 2, Modifiers::default());
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("uvwxyz"));
    app.bottom.smooth_scrolling = true;
    app.terminal_wheel(
        0,
        center(left),
        Wheel::Lines(2.),
        Modifiers::default(),
        false,
    );
    // The wheel may have already advanced by one frame. Press on the live
    // track, then assert the gesture is independent of any pending motion.
    press(&mut app, 0);
    assert!(!app.bottom.at(0).unwrap().smooth_scrolling());
    app.term_frame();
    assert!(panes[0].scrollbar().unwrap().dragging);
    assert!(panes[1].scrollbar().is_none_or(|v| !v.dragging));
    assert!(app.drag_terminal_slider((right.x + right.width + 200., -500.)));
    position(&mut app, 0, 0);
    assert_eq!(app.bottom.side(), 1);
    assert_eq!(app.bottom.at(1).unwrap().mouse_state().offset, 0);
    assert!(app.drag_terminal_slider((-500., 5000.)));
    position(&mut app, 0, bar.history);
    app.end_terminal_slider_drag();
    stale(&mut app);
    app.term_frame();
    assert!(panes[0].scrollbar().is_none_or(|v| !v.dragging));
    assert_eq!(app.term_selected_text().as_deref(), Some("uvwxyz"));

    let middle = center(bar.track);
    assert!(!bar.on_slider(middle));
    assert!(app.hover_terminal_scrollbar(Some((0, middle))));
    assert!(!panes[0].scrollbar().unwrap().hovered);
    assert!(app.press_terminal_scrollbar(0, middle));
    position(&mut app, 0, bar.position_at(middle.1));
    assert!(app.terminal_slider_dragging());
    assert!(app.drag_terminal_slider((middle.0, middle.1 - bar.track.height)));
    position(&mut app, 0, 0);
    assert!(app.drag_terminal_slider(middle));
    position(&mut app, 0, bar.position_at(middle.1));
    app.end_terminal_slider_drag();
    app.bottom.smooth_scrolling = false;
    let before = app.terminal_bar(0).unwrap();
    app.terminal_wheel(
        0,
        center(left),
        Wheel::Lines(2.),
        Modifiers::default(),
        false,
    );
    assert!(app.terminal_bar(0).unwrap().top < before.top);
    assert_eq!(app.bottom.side(), 1);
    assert_eq!(app.term_selected_text().as_deref(), Some("uvwxyz"));
    press(&mut app, 1);
    assert!(!app.bottom.selecting());
    app.end_terminal_slider_drag();
    app.kill_term();
}

#[test]
#[ignore = "invalidates captures across terminal layout, location and generation changes"]
fn moving_resizing_hiding_and_restarting_never_redirect_an_old_drag() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, _) = selection_tests::split(&win, tmp.path());
    let [left, right] = app.bottom.pair().unwrap();
    press(&mut app, 1);
    app.cmd("leftTerm").unwrap();
    stale(&mut app);
    assert_eq!(app.bottom.session_id(1), Some(right));
    assert_eq!(app.bottom.at(1).unwrap().mouse_state().offset, 0);

    press(&mut app, 0);
    let mut moved = app.bottom.bounds[0];
    moved.x += 80.;
    app.term_resize(0, moved);
    stale(&mut app);
    press(&mut app, 0);
    app.cmd("termToEditor").unwrap();
    assert_eq!(app.terminal_editor_id(), Some(left));
    stale(&mut app);
    assert!(app.terminal_bar(1).is_none());
    let bar = press(&mut app, EDITOR_SIDE);
    assert!(app.drag_terminal_slider((0., -500.)));
    position(&mut app, EDITOR_SIDE, 0);
    app.cmd("termToPanel").unwrap();
    stale(&mut app);
    assert_eq!(app.bottom.session_id(0), Some(left));
    assert_eq!(app.terminal_bar(0).unwrap().history, bar.history);
    press(&mut app, 0);
    app.cmd("hidePanel").unwrap();
    assert!(app.terminal_bar(0).is_none());
    stale(&mut app);
    app.cmd("showTerminal").unwrap();
    press(&mut app, 0);
    app.cmd("restartTerm").unwrap();
    stale(&mut app);
    assert_ne!(app.bottom.session_id(0), Some(left));
    wait_prompt(&mut app, 0);
    assert_eq!(app.bottom.at(0).unwrap().mouse_state().offset, 0);
    app.cmd(&format!("termSelect:{right}")).unwrap();
    press(&mut app, 0);
    app.cmd("killTerm").unwrap();
    stale(&mut app);
    assert_eq!(app.bottom.at(0).unwrap().mouse_state().offset, 0);
    app.kill_term();
}

#[cfg(windows)]
pub(super) fn alternate_screen() -> (String, &'static [u8]) {
    // Reuse the ConPTY fixture that enables VT processing only in its own
    // console. The child reads raw input until a single '!' byte arrives.
    let exe = dunce::canonicalize(std::env::current_exe().unwrap()).unwrap();
    let command = format!(
        "$env:DEVET_CONPTY_MOUSE_CHILD='1'; & '{}' --ignored --exact app::panel::mouse::tests::conpty_mouse_roundtrip --nocapture; Write-Output ('RESTORED_'+'OK')\r",
        exe.display().to_string().replace('\'', "''")
    );
    (command, b"!")
}

#[cfg(unix)]
pub(super) fn alternate_screen() -> (String, &'static [u8]) {
    let command = "printf '\\033[?1049hTracking pointer'; read reply; printf '\\033[?1049l\\nRESTORED_%s\\n' OK\r";
    (command.into(), b"!\r")
}

#[test]
#[ignore = "enters an actual alternate-screen program and scrolls the exited shell"]
fn live_history_grows_during_drag_hides_in_the_alternate_grid_and_survives_exit() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("rows.txt"), "marker\n".repeat(60)).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.bottom.bounds[0] = Rect {
        x: 45.,
        y: 100.,
        width: 1450.,
        height: 412.,
    };
    app.cmd("showTerminal").unwrap();
    wait_prompt(&mut app, 0);
    assert!(app.terminal_bar(0).is_none());
    let read = if cfg!(windows) {
        "Get-Content rows.txt"
    } else {
        "cat rows.txt"
    };
    history_tests::run(&mut app, 0, read);
    let start = press(&mut app, 0);
    let (x, y) = center(start.slider);
    let dy = -(start.track.height - start.slider.height) / 2.;
    // Write directly to the PTY to simulate new output from a running task,
    // independently of the workbench's keyboard focus handling.
    history_tests::run(&mut app, 0, read);
    let bigger = app.terminal_bar(0).unwrap();
    assert!(bigger.history > start.history);
    assert!(app.drag_terminal_slider((x, y + dy)));
    let scaled = start.position_dragged(dy) as f64 * bigger.history as f64 / start.history as f64;
    position(&mut app, 0, scaled.round() as usize);
    assert!(app.drag_terminal_slider((x, 5000.)));
    position(&mut app, 0, bigger.history);

    let (command, quit) = alternate_screen();
    app.bottom
        .term()
        .unwrap()
        .write(command.as_bytes())
        .unwrap();
    wait(&mut app, 0, "alternate screen", |frame| {
        frame.alternate
            && frame
                .lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("Tracking pointer"))
    });
    assert!(app.terminal_bar(0).is_none());
    assert!(!app.hover_terminal_scrollbar(Some((0, (x, y)))));
    assert!(!app.press_terminal_scrollbar(0, (x, y)));
    assert!(app.ui.tools.panes[0].scrollbar().is_none());
    stale(&mut app);
    app.term_write(quit);
    wait(&mut app, 0, "main screen restored", |frame| {
        !frame.alternate
            && frame.lines.iter().any(|line| {
                line.iter()
                    .map(|s| s.text.as_str())
                    .collect::<String>()
                    .trim()
                    == "RESTORED_OK"
            })
    });
    assert!(app.terminal_bar(0).is_some());
    stale(&mut app);
    app.term_write(b"exit 0\r");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !app.term_exited() {
        app.poll();
        assert!(Instant::now() < deadline, "shell did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    let final_bar = press(&mut app, 0);
    assert!(app.drag_terminal_slider((x, -500.)));
    position(&mut app, 0, 0);
    assert!(app.drag_terminal_slider((x, 5000.)));
    position(&mut app, 0, final_bar.history);
    app.end_terminal_slider_drag();
    app.cmd("clearTerm").unwrap();
    assert!(app.terminal_bar(0).is_none());
    app.kill_term();
}
