//! Exercise a translated grid and its stationary outer pane using real PTYs.
use super::*;
use crate::terminal::Frame;
use history_tests::{run, wait, wait_prompt};
use std::fs;

const TOGGLE: &str = "termSizeToContentWidth";
const NARROW: u16 = 84;

fn bounds(metrics: Metrics, cols: u16) -> Rect {
    Rect {
        x: 36.,
        y: 100.,
        width: 28. + (f64::from(cols) + 0.25) * metrics.cw,
        height: 12. + 24. * metrics.rh,
    }
}

fn grid(app: &mut App, side: usize, cols: u16) {
    let rows = app.bottom.metrics.grid(app.bottom.grid_bounds(side)).0;
    wait(app, side, "PTY grid resize", |frame| {
        frame.cols == usize::from(cols) && frame.lines.len() == usize::from(rows)
    });
    let state = app.bottom.at(side).unwrap().mouse_state();
    assert_eq!((state.rows, state.cols), (rows as usize, cols as usize));
}

fn read(file: &str) -> String {
    let cat = if cfg!(windows) { "Get-Content" } else { "cat" };
    format!("{cat} {file}")
}

fn fit(app: &mut App) -> u16 {
    assert_eq!(app.bottom.side(), 0);
    grid(app, 0, 260);
    app.cmd(TOGGLE).unwrap();
    assert!(app.bottom.current().unwrap().fixed_cols.is_none());
    // Start wide and let this row enter scrollback before shrinking the
    // grid. This exercises Alacritty's own wrap flags, independently of
    // whether ConPTY emits hard or soft breaks for a long console write.
    let line = format!("BEGIN_{}_END", "x".repeat(208));
    fs::write(
        app.root.join("width.txt"),
        format!("{line}\n{}", "padding\n".repeat(60)),
    )
    .unwrap();
    run(app, 0, &read("width.txt"));
    let narrow = bounds(app.bottom.metrics, NARROW);
    app.term_resize(0, narrow);
    grid(app, 0, NARROW);
    app.cmd("termScrollToTop").unwrap();
    wait(app, 0, "wrapped text in history", |frame| {
        frame.top == frame.base && frame.wrapped.iter().any(|&wrapped| wrapped)
    });
    let cols = app
        .bottom
        .term()
        .unwrap()
        .content_columns(app.bottom.metrics.cw)
        .expect("wide logical row");
    assert!(usize::from(cols) >= line.len());
    app.cmd(TOGGLE).unwrap();
    assert_eq!(app.bottom.current().unwrap().fixed_cols, Some(cols));
    grid(app, 0, cols);
    app.cmd("termScrollToBottom").unwrap();
    wait(app, 0, "back at the prompt", |f| f.scrollback == 0);
    cols
}

fn offset(app: &App, side: usize, expected: f64) {
    let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
    let view = app.ui.tools.panes[side].horizontal();
    let pane = app.bottom.bounds[side];
    let grid = app.bottom.grid_bounds(side);
    assert_eq!(tab.scroll_x.get(), expected);
    assert_eq!(view.offset, expected);
    assert_eq!(grid.x, pane.x - expected);
    assert_eq!(grid.y, pane.y);
    if let Some(cols) = tab.fixed_cols {
        assert_eq!(view.width, f64::from(cols) * app.bottom.metrics.cw + 40.);
        assert_eq!(grid.width, view.width);
    } else {
        assert_eq!(view.width, 0.);
        assert!(view.thumb.is_none());
        assert_eq!(grid, pane);
    }
}

#[test]
fn width_controls_without_a_terminal_do_not_start_one() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    assert!(app.cmd(TOGGLE).is_err());
    assert!(!app.terminal_horizontal_wheel(0, Wheel::Pixels(-50.)));
    assert!(app.bottom.tabs.is_empty());
}

fn scrollbars(app: &mut App, cols: u16) {
    let pane = app.bottom.bounds[0];
    let vertical = app.terminal_bar(0).unwrap();
    let limit = f64::from(cols) * app.bottom.metrics.cw + 40. - pane.width;
    let point = (pane.x + 30., pane.y + pane.height - 4.);
    assert!(app.hover_terminal_scrollbar(Some((0, point))));
    let ui = app.ui.tools.panes[0];
    let thumb = ui.horizontal().thumb.unwrap();
    assert!(thumb.hovered && !thumb.dragging);
    assert!(app.press_terminal_scrollbar(0, point));
    assert!(app.terminal_slider_dragging());
    assert!(ui.horizontal().thumb.unwrap().dragging);
    assert!(app.drag_terminal_slider((8000., -100.)));
    offset(app, 0, limit);
    assert_eq!(app.terminal_bar(0).unwrap().track, vertical.track);
    assert_eq!(app.terminal_bar(0).unwrap().top, vertical.top);
    assert_eq!(app.bottom.side(), 1);
    assert!(app.drag_terminal_slider((-500., 5000.)));
    offset(app, 0, 0.);
    app.end_terminal_slider_drag();
    assert!(!app.drag_terminal_slider(point));
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(-50.)));
    offset(app, 0, 50.);
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(20.)));
    offset(app, 0, 30.);
    assert!(!app.terminal_horizontal_wheel(1, Wheel::Pixels(-50.)));
    offset(app, 1, 0.);

    let r = vertical.slider;
    let p = (r.x + r.width / 2., r.y + r.height / 2.);
    assert!(app.press_terminal_scrollbar(0, p));
    assert!(app.drag_terminal_slider((5000., -500.)));
    assert_eq!(app.terminal_bar(0).unwrap().top, 0);
    offset(app, 0, 30.);
    assert!(app.drag_terminal_slider((-100., 5000.)));
    app.end_terminal_slider_drag();
    wait(app, 0, "after vertical drag", |f| f.scrollback == 0);
    assert_eq!(app.bottom.side(), 1);
}

fn locate(frame: &Frame, text: &str) -> Option<usize> {
    frame
        .lines
        .iter()
        .position(|line| line.iter().map(|s| s.text.as_str()).collect::<String>() == text)
}

fn interaction(app: &mut App) {
    let word = "RIGHT_SIDE";
    let path = "src/target.rs:2:3";
    let text = format!("{} {word} {path}", "p".repeat(165));
    fs::create_dir(app.root.join("src")).unwrap();
    fs::write(app.root.join("src/target.rs"), "first\nsecond\n").unwrap();
    fs::write(app.root.join("probe.txt"), format!("{text}\n")).unwrap();
    run(app, 0, &read("probe.txt"));
    let frame = wait(app, 0, "output beyond the viewport", |f| {
        locate(f, &text).is_some()
    });
    let row = locate(&frame, &text).unwrap();
    let pane = app.bottom.bounds[0];
    let m = app.bottom.metrics;
    let x = 142. * m.cw;
    app.terminal_horizontal_wheel(0, Wheel::Pixels(10000.));
    app.cmd("termFind").unwrap();
    let find = app.ui.tools.find;
    set(find.query, word.to_owned());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while find.count.get_untracked() != "1 of 1" {
        app.poll();
        assert!(Instant::now() < deadline, "{}", find.count.get_untracked());
        std::thread::sleep(Duration::from_millis(15));
    }
    let shown = app.ui.tools.panes[0].horizontal().offset;
    let start = text.find(word).unwrap() as f64 * m.cw;
    assert!(shown > 0. && shown <= start);
    assert!(start + word.len() as f64 * m.cw - shown <= pane.width - 28. + 0.001);
    app.cmd("termFindClose").unwrap();
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(10000.)));
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(-x)));
    offset(app, 0, x);
    // Derive the expected pointer from the stationary pane, independently
    // of the grid_bounds used by the production hit test.
    let pointer = |needle: &str| {
        let col = text.find(needle).unwrap();
        (
            pane.x + 14. + (col as f64 + 2.25) * m.cw - x,
            pane.y + 6. + (row as f64 + 0.25) * m.rh,
        )
    };
    app.start_term_selection(0, pointer(word), 2, Modifiers::default());
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some(word));
    app.cmd("termClearSelection").unwrap();
    let point = pointer(path);
    assert!(app.hover_terminal_link(Some((0, point))));
    let ui = app.ui.tools.panes[0];
    assert_eq!(ui.link_hit().unwrap().start.1, text.find(path).unwrap());
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(x)));
    assert!(ui.link_hit().is_none());
    assert!(!app.hover_terminal_link(Some((0, point))));
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(-x)));
    assert!(app.hover_terminal_link(Some((0, point))));
    app.follow_terminal_link(0, point).unwrap();
    let location = app.location().unwrap();
    assert_eq!(
        location.path,
        dunce::canonicalize(app.root.join("src/target.rs")).unwrap()
    );
    assert_eq!((location.line, location.column), (2, 3));
}

#[test]
#[ignore = "real PTY reflow, split scrolling and editor relocation"]
fn fixed_width_belongs_to_one_session_and_hit_testing_tracks_its_zoomed_offset() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    let m = app.bottom.metrics;
    app.bottom.bounds = [
        bounds(m, 260),
        Rect {
            x: 2250.,
            ..bounds(m, 96)
        },
        bounds(m, 260),
        bounds(m, 260),
    ];
    app.cmd("splitTerm").unwrap();
    let [left, right] = app.bottom.pair().unwrap();
    for side in [0, 1] {
        wait_prompt(&mut app, side);
    }
    app.cmd("leftTerm").unwrap();
    let cols = fit(&mut app);
    app.cmd("rightTerm").unwrap();
    scrollbars(&mut app, cols);
    app.zoom_terminal_font(2.);
    grid(&mut app, 0, cols);
    let automatic = app.bottom.metrics.grid(app.bottom.bounds[1]).1;
    assert!(automatic < 96);
    grid(&mut app, 1, automatic);
    assert_eq!(app.bottom.pair(), Some([left, right]));
    assert_eq!(app.bottom.current().unwrap().fixed_cols, None);
    app.cmd("leftTerm").unwrap();
    interaction(&mut app);

    app.cmd("leftTerm").unwrap();
    assert_eq!(app.bottom.current().unwrap().fixed_cols, Some(cols));
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(10000.)));
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(-75.)));
    let editor = bounds(app.bottom.metrics, 112);
    app.cmd("termToEditor").unwrap();
    assert_eq!(app.bottom.current().unwrap().scroll_x.get(), 75.);
    app.term_resize(EDITOR_SIDE, editor);
    grid(&mut app, EDITOR_SIDE, cols);
    assert_eq!(app.terminal_editor_id(), Some(left));
    offset(&app, EDITOR_SIDE, 75.);
    let wide = bounds(app.bottom.metrics, cols + 8);
    app.term_resize(EDITOR_SIDE, wide);
    grid(&mut app, EDITOR_SIDE, cols);
    offset(&app, EDITOR_SIDE, 0.);
    assert!(!app.terminal_horizontal_wheel(EDITOR_SIDE, Wheel::Pixels(-100.)));
    app.cmd("termToPanel").unwrap();
    let narrow = bounds(app.bottom.metrics, NARROW);
    app.term_resize(0, narrow);
    grid(&mut app, 0, cols);
    assert_eq!(app.terminal_editor_id(), None);
    assert_eq!(app.bottom.session_id(0), Some(left));
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(-50.)));
    offset(&app, 0, 50.);
    app.cmd("restartTerm").unwrap();
    assert_ne!(app.bottom.session_id(0), Some(left));
    wait_prompt(&mut app, 0);
    grid(&mut app, 0, NARROW);
    assert_eq!(app.bottom.current().unwrap().fixed_cols, None);
    offset(&app, 0, 0.);
    app.kill_term();
}

#[test]
#[ignore = "round-trips SGR mouse reports through a real alternate-screen program"]
fn scrolled_tui_receives_absolute_columns_and_toggling_back_resets_the_grid() {
    use crate::terminal::mouse::Button;

    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.bottom.bounds[0] = bounds(app.bottom.metrics, 260);
    app.cmd("showTerminal").unwrap();
    wait_prompt(&mut app, 0);
    let cols = fit(&mut app);
    #[cfg(windows)]
    let (command, quit) = slider_tests::alternate_screen();
    #[cfg(unix)]
    let (command, quit) = (
        concat!(
            "printf '\\033[?1049h\\033[?1002h\\033[?1006hTracking pointer'; ",
            "read reply; printf '%s' \"$reply\" > reports.bin; ",
            "printf '\\033[?1002l\\033[?1006l\\033[?1049l\\nRESTORED_%s\\n' OK\r"
        ),
        &b"!\r"[..],
    );
    app.term_write(command.as_bytes());
    wait(
        &mut app,
        0,
        "alternate screen with reporting enabled",
        |f| {
            f.alternate
                && f.lines
                    .iter()
                    .flatten()
                    .any(|s| s.text.contains("Tracking pointer"))
        },
    );
    assert!(app.bottom.term().unwrap().mouse_state().reporting());
    assert!(app.terminal_bar(0).is_none());
    let m = app.bottom.metrics;
    let pane = app.bottom.bounds[0];
    let x = 100. * m.cw;
    assert!(app.terminal_horizontal_wheel(0, Wheel::Pixels(-x)));
    offset(&app, 0, x);
    let point = |c: f64, r: f64| (pane.x + 14. + m.cw * c, pane.y + 6. + m.rh * r);
    let mods = Modifiers::default();
    let press = app
        .term_mouse_down(0, point(2.25, 1.25), Button::Left, mods)
        .unwrap();
    let end = point(5.25, 3.25);
    app.term_mouse_move(0, end, mods, Some(press));
    app.term_mouse_up(press, end, mods);
    app.term_write(quit);
    wait(&mut app, 0, "return to the main grid", |f| {
        !f.alternate && locate(f, "RESTORED_OK").is_some()
    });
    let reports = fs::read(tmp.path().join("reports.bin")).unwrap();
    assert_eq!(
        String::from_utf8(reports).unwrap(),
        "\x1b[<0;103;2M\x1b[<32;106;4M\x1b[<0;106;4m!"
    );
    assert_eq!(app.bottom.current().unwrap().fixed_cols, Some(cols));

    let y = pane.y + pane.height - 4.;
    assert!(app.press_terminal_scrollbar(0, (pane.x + 20., y)));
    app.cmd(TOGGLE).unwrap();
    assert!(!app.terminal_slider_dragging());
    assert!(!app.drag_terminal_slider((pane.x + 50., y)));
    grid(&mut app, 0, NARROW);
    offset(&app, 0, 0.);
    assert!(!app.hover_terminal_scrollbar(Some((0, (pane.x + 20., y)))));
    assert!(!app.terminal_horizontal_wheel(0, Wheel::Pixels(-50.)));
    app.kill_term();
}
