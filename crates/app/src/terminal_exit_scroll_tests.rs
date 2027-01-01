use super::*;
use history_tests::{run, wait_prompt};
use std::{fs, io::Write};

fn configure(app: &mut App, smooth: bool) {
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let settings = serde_json::json!({
        "terminal.integrated.fontSize": 14,
        "terminal.integrated.smoothScrolling": smooth,
        "terminal.integrated.stickyScroll.enabled": false,
        "terminal.integrated.resizeDimensionsOverlay.enabled": false,
    });
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
    assert_eq!(app.bottom.smooth_scrolling, smooth);
    assert_eq!(app.bottom.metrics.rh, 20.);
}

fn wheel(app: &mut App, delta: Wheel) {
    let b = app.bottom.bounds[0];
    app.terminal_wheel(
        0,
        (b.x + 100., b.y + 50.),
        delta,
        Modifiers::default(),
        false,
    );
}

fn poll_until(app: &mut App, reason: &str, done: impl Fn(&App) -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    loop {
        app.poll();
        if done(app) {
            return;
        }
        let term = app.bottom.term().unwrap();
        assert!(
            Instant::now() < limit,
            "{reason}: offset {}, deadline {:?}, exited {}",
            term.mouse_state().offset,
            term.history_scroll_deadline(),
            app.term_exited()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn position(app: &App, bottom: &crate::terminal::Frame, offset: usize) {
    let term = app.bottom.term().unwrap();
    let frame = term.frame();
    let bar = app.terminal_bar(0).unwrap();
    assert!(app.term_exited());
    assert_eq!(term.mouse_state().offset, offset);
    assert_eq!(frame.scrollback, offset);
    assert_eq!(frame.top, bottom.top - offset);
    assert_eq!(frame.revision, bottom.revision);
    assert_eq!(bar.top, bar.history - offset);
    assert_eq!(
        term.smooth_scrolling(),
        term.history_scroll_deadline().is_some()
    );
}

fn stopped(app: &App, bottom: &crate::terminal::Frame, offset: usize) {
    position(app, bottom, offset);
    let term = app.bottom.term().unwrap();
    assert_eq!(term.history_scroll_deadline(), None);
    // A delayed frame from an interrupted gesture cannot undo navigation.
    term.tick_history_scroll(Instant::now() + Duration::from_secs(2));
    position(app, bottom, offset);
}

// No app.poll() here: advance the local grid using the scheduled deadline
// itself, even when the test thread has been descheduled for an entire frame.
fn advance(app: &mut App, delta: f64, from: usize, target: usize) -> (Instant, usize) {
    wheel(app, Wheel::Lines(delta));
    let term = app.bottom.term().unwrap();
    let first = term
        .history_scroll_deadline()
        .expect("animation after shell exit");
    let now = first + Duration::from_millis(10);
    term.tick_history_scroll(now);
    let offset = term.mouse_state().offset;
    assert!(
        from.min(target) < offset && offset < from.max(target),
        "expected an intermediate row between {from} and {target}, got {offset}"
    );
    assert!(term.history_scroll_deadline().is_some_and(|t| t > now));
    app.term_frame();
    (first, offset)
}

#[test]
#[ignore = "exits a real shell and scrolls its retained history through the mounted workbench"]
fn exited_shell_uses_the_workbench_timer_and_yields_to_local_interactions() {
    let tmp = tempfile::tempdir().unwrap();
    let log = (1..=240)
        .map(|n| {
            format!("Module {n:03}   |   renderer   |   Verifying layout and input   |   passed\n")
        })
        .collect::<String>();
    fs::write(tmp.path().join("checks.log"), log).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1600, 1000, 1.).unwrap();
    let mut app = create(&win, tmp.path());
    configure(&mut app, true);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    app.cmd("showTerminal").unwrap();
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    wait_prompt(&mut app, 0);
    let session = app.bottom.session_id(0).unwrap();
    let read = if cfg!(windows) {
        "Get-Content checks.log"
    } else {
        "cat checks.log"
    };
    run(&mut app, 0, read);
    app.term_write(b"exit 0\r");
    poll_until(&mut app, "shell did not exit", App::term_exited);
    let bottom = app.bottom.term().unwrap().frame();
    let history = bottom.top - bottom.base;
    let page = bottom.lines.len();
    assert!(history >= 200 && page > 5);
    position(&app, &bottom, 0);

    // This part must complete through the real shared workbench timer.
    // Do not tick the model or force a pane refresh in the wait loop.
    wheel(&mut app, Wheel::Lines(8.));
    wheel(&mut app, Wheel::Lines(6.));
    assert!(app.bottom.term().unwrap().smooth_scrolling());
    poll_until(&mut app, "two accumulated wheel gestures", |app| {
        !app.bottom.term().unwrap().smooth_scrolling()
            && app.ui.tools.panes[0].link_view().top == bottom.top - 35
    });
    stopped(&app, &bottom, 35);

    // Exercise both directions with explicit ticks. The end position and
    // the exposed text must move together, without changing the revision.
    let (start, mid) = advance(&mut app, -4., 35, 25);
    position(&app, &bottom, mid);
    assert_eq!(app.ui.tools.panes[0].link_view().top, bottom.top - mid);
    app.bottom
        .term()
        .unwrap()
        .tick_history_scroll(start + Duration::from_millis(200));
    stopped(&app, &bottom, 25);
    let (_, selected_offset) = advance(&mut app, 8., 25, 45);
    let frame = app.bottom.term().unwrap().frame();
    let row = 2;
    let line = frame.lines[row]
        .iter()
        .map(|s| s.text.as_str())
        .collect::<String>();
    assert!(
        line.starts_with("Module "),
        "unexpected retained line: {line}"
    );
    let bounds = app.bottom.bounds[0];
    let m = app.bottom.metrics;
    let point = |col: f64| {
        (
            bounds.x + 14. + (col + 0.2) * m.cw,
            bounds.y + 6. + (row as f64 + 0.5) * m.rh,
        )
    };
    app.start_term_selection(0, point(0.), 1, Modifiers::default());
    app.extend_term_selection(point(10.));
    app.finish_term_selection();
    stopped(&app, &bottom, selected_offset);
    assert_eq!(app.term_selected_text().as_deref(), Some(&line[..10]));
    let thumb = app.terminal_bar(0).unwrap().slider;
    let center = |r: Rect| (r.x + r.width / 2., r.y + r.height / 2.);
    assert!(app.hover_terminal_scrollbar(Some((0, center(thumb)))));
    app.term_frame();
    settle();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("exit-scroll.rgba"))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }
    app.cmd("termClearSelection").unwrap();

    advance(&mut app, 4., selected_offset, selected_offset + 10);
    let thumb = center(app.terminal_bar(0).unwrap().slider);
    assert!(app.press_terminal_scrollbar(0, thumb));
    assert!(!app.bottom.term().unwrap().smooth_scrolling());
    assert!(app.drag_terminal_slider((thumb.0, -500.)));
    stopped(&app, &bottom, history);
    app.end_terminal_slider_drag();

    // Keyboard paging starts from the displayed row, not the wheel goal.
    let (_, before_page) = advance(&mut app, -4., history, history - 10);
    app.cmd("termScrollDownPage").unwrap();
    stopped(&app, &bottom, before_page - page);
    app.cmd("termScrollToBottom").unwrap();
    stopped(&app, &bottom, 0);
    // Touchpad deltas take over the pending destination (10 minus 2).
    wheel(&mut app, Wheel::Lines(4.));
    wheel(&mut app, Wheel::Pixels(-32.));
    stopped(&app, &bottom, 8);
    configure(&mut app, false);
    wheel(&mut app, Wheel::Lines(2.));
    stopped(&app, &bottom, 13);
    configure(&mut app, true);
    wheel(&mut app, Wheel::Lines(-2.));
    assert!(app.bottom.term().unwrap().smooth_scrolling());
    app.cmd("termScrollToTop").unwrap();
    stopped(&app, &bottom, history);
    app.poll();
    stopped(&app, &bottom, history);
    assert_eq!(app.bottom.session_id(0), Some(session));
    assert_eq!(app.bottom.tabs.len(), 1);
    app.kill_term();
}
