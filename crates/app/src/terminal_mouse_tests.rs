use super::*;

#[test]
fn logical_pixels_and_notches_share_scaled_terminal_row_units() {
    let wheel = WheelSettings::default();
    let metrics = Metrics::new(14.);
    assert_eq!(wheel.lines(Wheel::Lines(1.), metrics, false), 2.5);
    assert_eq!(wheel.lines(Wheel::Pixels(-40.), metrics, true), -12.5);
    assert_eq!(wheel.lines(Wheel::Pixels(1.), metrics, false), 0.0625);
    let wheel = WheelSettings {
        normal: 0.4,
        fast: 2.,
    };
    assert_eq!(wheel.lines(Wheel::Pixels(20.), metrics, false), 0.5);
    assert_eq!(wheel.lines(Wheel::Lines(0.5), metrics, true), 2.5);
    assert_eq!(
        wheel.lines(Wheel::Lines(-1.), Metrics::new(28.), true),
        -2.5
    );
}

#[test]
fn bad_wheel_input_never_poisons_the_fraction() {
    let settings = WheelSettings::default();
    let m = Metrics::new(14.);
    for bad in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        assert_eq!(settings.lines(Wheel::Pixels(bad), m, false), 0.);
        assert_eq!(settings.lines(Wheel::Lines(bad), m, true), 0.);
        assert_eq!(
            settings.lines(Wheel::Lines(1.), Metrics { rh: bad, ..m }, true),
            0.
        );
        let settings = WheelSettings {
            normal: bad,
            fast: bad,
        };
        assert_eq!(settings.lines(Wheel::Pixels(5.), m, false), 0.);
        assert_eq!(settings.lines(Wheel::Lines(5.), m, true), 0.);
    }
    assert_eq!(
        settings.lines(Wheel::Lines(1.), Metrics { rh: 0., ..m }, true),
        0.
    );
    assert_eq!(settings.lines(Wheel::Lines(f64::MAX), m, false), 0.);
}

#[test]
fn partial_scroll_is_reset_by_zoom_mode_or_grid_change() {
    let mut p = Pointer::default();
    let initial = WheelTarget::Local {
        mode: 0,
        rows: 24,
        cols: 80,
    };
    for _ in 0..9 {
        assert_eq!(p.lines(initial, 0.1), 0);
    }
    assert_eq!(p.lines(initial, 0.1), 1);
    assert_eq!(p.lines(initial, -0.75), 0);
    let changed = WheelTarget::Local {
        mode: 8,
        rows: 24,
        cols: 80,
    };
    assert_eq!(p.lines(changed, -0.5), 0);
    let resized = WheelTarget::Local {
        mode: 8,
        rows: 12,
        cols: 40,
    };
    assert_eq!(p.lines(resized, -0.75), 0);
    p.reset_wheel();
    assert_eq!(p.lines(resized, -0.5), 0);
    assert_eq!(p.lines(resized, -0.5), -1);
}

#[test]
fn wheel_fraction_is_local_and_reverses_without_rounding() {
    let local = WheelTarget::Local {
        mode: 0,
        rows: 24,
        cols: 80,
    };
    let mut a = Pointer::default();
    let mut b = Pointer::default();
    assert_eq!(a.lines(local, 0.75), 0);
    assert_eq!(b.lines(local, 0.5), 0);
    assert_eq!(a.lines(local, f64::NAN), 0);
    assert_eq!(a.lines(local, 0.5), 1);
    assert_eq!(a.lines(local, -1.), 0);
    assert_eq!(a.lines(local, -0.25), -1);
    assert_eq!(b.lines(local, 0.5), 1);
    assert_eq!(b.lines(local, -1e6), -100);
}

#[test]
#[ignore = "uses two local shell processes and restarts the original pane"]
fn pointer_ownership_survives_crossing_but_not_session_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    app.bottom.bounds = [0., 650., 0., 0.].map(|x| Rect {
        x,
        y: 80.,
        width: 640.,
        height: 212.,
    });
    app.cmd("splitTerm").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    for side in 0..2 {
        let (rows, cols) = app.bottom.metrics.grid(app.bottom.bounds[side]);
        loop {
            app.poll();
            let state = app.bottom.at(side).unwrap().mouse_state();
            if (state.rows, state.cols) == (rows.into(), cols.into()) {
                break;
            }
            assert!(Instant::now() < deadline, "split not ready: {state:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }
    let mods = Modifiers::default();
    let anchor = (20., 95.);
    let other = (780., 200.);
    assert!(app.term_mouse_down(0, anchor, Button::Left, mods).is_none());
    app.start_term_selection(0, (15., 90.), 1, mods);
    let transcript = crate::terminal::Buffer::from_ansi(10, 79, 10, b"abcdef\r\n123456", 0, 0);
    app.bottom.selection = Some(ui::TerminalSelection::with_metrics(
        transcript,
        app.bottom.bounds[0],
        (15., 90.),
        Kind::Simple,
        app.bottom.metrics,
    ));
    app.extend_term_selection((14. + 2.25 * app.bottom.metrics.cw, 90.));
    app.extend_term_selection(other);
    app.scroll_term_selection(1, other);
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("ab"));
    let owner = app
        .term_mouse_down(0, anchor, Button::Middle, mods)
        .unwrap();
    assert_eq!(app.bottom.side(), 0);
    assert!(app.terminal_capture_current(owner));
    let original = app.bottom.metrics;
    app.bottom.metrics = Metrics::new(28.);
    assert!(!app.terminal_capture_current(owner));
    let zoomed = MouseCapture {
        metrics: app.bottom.metrics,
        ..owner
    };
    let point = (
        14. + 1.2 * zoomed.metrics.cw,
        86. + 1.25 * zoomed.metrics.rh,
    );
    let event = zoomed.event(app.bottom.bounds[0], point, Action::Move, mods);
    assert_eq!((event.row, event.column), (1, 1));
    app.bottom.metrics = original;
    let edge = owner.event(app.bottom.bounds[0], other, Action::Move, mods);
    assert_eq!(edge.column, owner.state.cols - 1);
    // The caller already applied the Alt multiplier.
    app.apply_term_wheel(1, other, 0.75, Modifiers { alt: true, ..mods }, false);
    app.apply_term_wheel(0, anchor, 0.5, mods, false);
    assert_eq!(app.bottom.side(), 0);
    let right = app.bottom.visible(1).unwrap();
    assert_eq!(app.bottom.tabs[right].mouse.remainder, 0.75);
    app.cmd("restartTerm").unwrap();
    assert!(!app.terminal_capture_current(owner));
    app.term_mouse_move(0, other, mods, Some(owner));
    app.term_mouse_up(owner, other, mods);
    assert_eq!(app.bottom.current().unwrap().mouse.remainder, 0.);
    assert_eq!(app.bottom.tabs[right].mouse.remainder, 0.75);
    app.kill_term();
}

// Run this test executable inside the integrated shell as a tiny TUI. Use
// raw VT input only in that child, and return bytes through the fixture.
#[cfg(windows)]
fn read_conpty_reports() {
    use std::io::{Read, Write};
    use windows_sys::Win32::System::Console::*;
    let mut saved_in = 0;
    let mut saved_out = 0;
    // SAFETY: These are the child process's inherited console handles.
    // GetConsoleMode writes to valid stack slots. Restore both on teardown.
    let (input, output) = unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let output = GetStdHandle(STD_OUTPUT_HANDLE);
        assert_ne!(GetConsoleMode(input, &mut saved_in), 0);
        assert_ne!(GetConsoleMode(output, &mut saved_out), 0);
        assert_ne!(
            SetConsoleMode(output, saved_out | ENABLE_VIRTUAL_TERMINAL_PROCESSING),
            0
        );
        assert_ne!(
            SetConsoleMode(
                input,
                ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS
            ),
            0
        );
        (input, output)
    };
    print!("\x1b[?1049h\x1b[?1002h\x1b[?1006hTracking pointer");
    std::io::stdout().flush().unwrap();
    let mut bytes = Vec::new();
    let mut stdin = std::io::stdin().lock();
    let mut chunk = [0; 256];
    while bytes.len() < 1024 {
        let n = stdin.read(&mut chunk).unwrap();
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.contains(&b'!') {
            break;
        }
    }
    print!("\x1b[?1002l\x1b[?1006l\x1b[?1049l");
    std::io::stdout().flush().unwrap();
    unsafe {
        SetConsoleMode(input, saved_in);
        SetConsoleMode(output, saved_out);
    }
    std::fs::write("capturing.bin", bytes).unwrap();
    std::fs::rename("capturing.bin", "reports.bin").unwrap();
}

#[cfg(windows)]
#[test]
#[ignore = "runs a local VT input fixture in a real PowerShell ConPTY"]
fn conpty_mouse_roundtrip() {
    if std::env::var_os("DEVET_CONPTY_MOUSE_CHILD").is_some() {
        read_conpty_reports();
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    // Keep a notch equal to one report. The smooth-scrolling preference
    // applies only to local scrollback, never to a full-screen TUI.
    std::fs::create_dir(tmp.path().join(".vscode")).unwrap();
    std::fs::write(
        tmp.path().join(".vscode/settings.json"),
        r#"{
            "terminal.integrated.smoothScrolling": true,
            "terminal.integrated.fontSize": 14,
            "terminal.integrated.mouseWheelScrollSensitivity": 0.4
        }"#,
    )
    .unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.reload_terminal_settings();
    assert!(app.bottom.smooth_scrolling);
    app.bottom.bounds[0] = Rect {
        x: 0.,
        y: 100.,
        width: 1024.,
        height: 252.,
    };
    app.cmd("showTerminal").unwrap();
    let deadline = Instant::now() + Duration::from_secs(25);
    let wait = |app: &mut App, done: &dyn Fn(&Terminal) -> bool| {
        loop {
            app.poll();
            let term = app.bottom.term().unwrap();
            if done(term) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "mode {:?}, screen {:?}",
                term.mouse_state(),
                term.frame().lines
            );
            thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&mut app, &|t| !t.frame().marks.is_empty());
    let exe = dunce::canonicalize(std::env::current_exe().unwrap()).unwrap();
    let command = format!(
        "$env:DEVET_CONPTY_MOUSE_CHILD='1'; & '{}' --ignored --exact app::panel::mouse::tests::conpty_mouse_roundtrip --nocapture\r",
        exe.display().to_string().replace('\'', "''")
    );
    app.term_write(command.as_bytes());
    wait(&mut app, &|t| {
        t.mouse_state().reporting()
            && t.frame().alternate
            && t.frame()
                .lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("Tracking pointer"))
    });
    assert!(app.cmd("termScrollUp").is_err());
    assert!(!app.bottom.term().unwrap().smooth_scrolling());
    let mods = Modifiers::default();
    let metrics = app.bottom.metrics;
    let point = (14. + 2.25 * metrics.cw, 106. + 1.7 * metrics.rh);
    let frame = app.bottom.term().unwrap().frame();
    let (row, column) = frame
        .lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            line.iter().find_map(|span| {
                let start = span.text.find("Tracking pointer")?;
                let prefix = unicode_width::UnicodeWidthStr::width(&span.text[..start]);
                Some((row, span.col + prefix))
            })
        })
        .unwrap();
    let bounds = app.bottom.bounds[0];
    let cell = |offset: usize| {
        (
            bounds.x + 14. + ((column + offset) as f64 + 0.25) * metrics.cw,
            bounds.y + 7. + row as f64 * metrics.rh,
        )
    };
    let shift = Modifiers {
        shift: true,
        ..mods
    };
    // In a mouse-aware TUI each Shift press starts a new local selection.
    // The exact report transcript below also catches any leaked mouse bytes.
    for (start, end, expected) in [(0, 8, "Tracking"), (9, 16, "pointer")] {
        assert!(
            app.term_mouse_down(0, cell(start), Button::Left, shift)
                .is_none()
        );
        app.start_term_selection(0, cell(start), 1, shift);
        app.extend_term_selection(cell(end));
        app.finish_term_selection();
        assert_eq!(app.term_selected_text().as_deref(), Some(expected));
    }
    let owner = app.term_mouse_down(0, point, Button::Left, mods).unwrap();
    assert!(owner.sent, "{:?}", owner.state);
    assert!(app.term_selected_text().is_none());
    let end = (14. + 4.4 * metrics.cw, 106. + 3.05 * metrics.rh);
    app.term_mouse_move(0, end, mods, Some(owner));
    app.term_mouse_move(0, end, mods, Some(owner));
    app.term_mouse_up(owner, end, mods);
    let mut fractions = Pointer::default();
    let mut state = owner.state;
    let program = WheelTarget::new(state, true);
    assert_eq!(fractions.lines(program, 0.75), 0);
    state.offset = 1;
    assert_eq!(fractions.lines(WheelTarget::new(state, true), 0.5), 0);
    state.offset = 2;
    assert_eq!(fractions.lines(WheelTarget::new(state, true), 0.5), 1);
    assert_eq!(fractions.lines(WheelTarget::new(state, true), 0.75), 0);
    assert_eq!(fractions.lines(program, 0.5), 0);
    assert_eq!(
        fractions.lines(WheelTarget::new(owner.state, false), 0.5),
        0
    );
    app.apply_term_wheel(0, point, 0.75, mods, true);
    app.apply_term_wheel(0, point, 0.25, mods, true);
    let ctrl = Modifiers {
        control: true,
        ..mods
    };
    let right = app.term_mouse_down(0, point, Button::Right, ctrl).unwrap();
    app.term_mouse_up(right, point, ctrl);
    let middle = app.term_mouse_down(0, point, Button::Middle, mods).unwrap();
    app.term_mouse_up(middle, point, mods);
    app.terminal_wheel(0, point, Wheel::Lines(-1.), ctrl, false);
    assert!(!app.bottom.term().unwrap().smooth_scrolling());
    app.term_write(b"!");
    let file = tmp.path().join("reports.bin");
    wait(&mut app, &|t| {
        file.is_file() && !t.mouse_state().reporting() && !t.frame().alternate
    });
    assert!(!app.terminal_capture_current(owner));
    app.kill_term();
    let bytes = std::fs::read(file).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&bytes),
        concat!(
            "\x1b[<0;3;2M\x1b[<32;5;4M\x1b[<0;5;4m\x1b[<64;3;2M",
            "\x1b[<18;3;2M\x1b[<18;3;2m\x1b[<1;3;2M\x1b[<1;3;2m\x1b[<81;3;2M!"
        )
    );
}
