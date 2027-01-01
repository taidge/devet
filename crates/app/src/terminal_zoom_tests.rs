//! Terminal cell geometry must agree across the workbench and both shells.
use super::*;
use std::fs;

fn settings(root: &Path, font: u8, wheel: bool) {
    let dir = root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let json = format!(
        r#"{{"terminal.integrated.fontSize":{font},"terminal.integrated.mouseWheelZoom":{wheel}}}"#
    );
    fs::write(dir.join("settings.json"), json).unwrap();
}

fn check_metrics(app: &App, font: f64) {
    let expected = Metrics::new(font);
    assert_eq!(app.bottom.metrics, expected);
    for pane in app.ui.tools.panes {
        assert_eq!(pane.metrics(), expected);
    }
}

#[test]
fn workspace_sensitivities_use_the_live_row_height_and_survive_an_incomplete_edit() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let file = dir.path().join(".vscode/settings.json");
    fs::create_dir(file.parent().unwrap()).unwrap();
    let shared = r#"{
        "terminal.integrated.fontSize": 21,
        "terminal.integrated.mouseWheelScrollSensitivity": 1.5,
        "terminal.integrated.fastScrollSensitivity": 6
    }"#;
    fs::write(&file, shared).unwrap();
    app.reload_terminal_settings();
    check_metrics(&app, 21.);
    // Two notches and half a notch at Alt speed both cover 150 pixels.
    assert_eq!(app.terminal_scroll_lines(Wheel::Lines(2.), false), 5.);
    assert_eq!(app.terminal_scroll_lines(Wheel::Pixels(-20.), true), -5.);
    app.zoom_terminal_font(7.);
    check_metrics(&app, 28.);
    assert_eq!(fs::read_to_string(&file).unwrap(), shared);
    fs::write(&file, "{\"terminal.integrated.fontSize\":").unwrap();
    app.reload_terminal_settings();
    check_metrics(&app, 28.);
    assert_eq!(app.terminal_scroll_lines(Wheel::Lines(2.), false), 3.75);
    assert_eq!(app.terminal_scroll_lines(Wheel::Pixels(-20.), true), -3.75);
    // Removing the sensitivity overrides restores the individual defaults.
    settings(dir.path(), 28, false);
    app.reload_terminal_settings();
    assert_eq!(app.terminal_scroll_lines(Wheel::Lines(1.), false), 1.25);
    assert_eq!(app.terminal_scroll_lines(Wheel::Lines(1.), true), 6.25);
    app.zoom_terminal_font(200.);
    check_metrics(&app, 100.);
    app.zoom_terminal_font(-200.);
    check_metrics(&app, 6.);
    app.cmd("termFontZoomReset").unwrap();
    check_metrics(&app, if cfg!(target_os = "macos") { 12. } else { 14. });
}

fn wait(app: &mut App, side: usize, ready: impl Fn(&crate::terminal::Frame) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.poll();
        let pane = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
        let frame = pane.term.frame();
        if ready(&frame) {
            return;
        }
        assert!(
            pane.exit.is_none() && Instant::now() < deadline,
            "pane {side}: {:?}",
            frame.lines
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn resized(app: &mut App, font: f64) {
    check_metrics(app, font);
    for side in 0..2 {
        let (rows, cols) = app.bottom.metrics.grid(app.bottom.bounds[side]);
        let grid = (usize::from(rows), usize::from(cols));
        wait(app, side, |f| (f.lines.len(), f.cols) == grid);
        let state = app.bottom.at(side).unwrap().mouse_state();
        assert_eq!((state.rows, state.cols), grid);
    }
}

fn row(frame: &crate::terminal::Frame, prefix: &str) -> Option<usize> {
    frame.lines.iter().position(|line| {
        line.iter()
            .map(|s| s.text.as_str())
            .collect::<String>()
            .starts_with(prefix)
    })
}

fn select_marker(app: &mut App, side: usize, word: &str) -> (f64, f64) {
    let bounds = app.bottom.bounds[side];
    let m = app.bottom.metrics;
    let (rows, cols) = m.grid(bounds);
    let grid = format!("GRID {rows} {cols}");
    let marker = format!("01234567890123456789{word}");
    wait(app, side, |f| {
        row(f, "ZOOM-IDLE:").is_some() && row(f, &marker).is_some()
    });
    let frame = app.bottom.at(side).unwrap().frame();
    assert!(
        row(&frame, &grid).is_some(),
        "expected {grid}: {:?}",
        frame.lines
    );
    let r = row(&frame, &marker).unwrap();
    let cell = |c: usize| {
        (
            bounds.x + 14. + m.cw * (c as f64 + 0.25),
            bounds.y + 6. + m.rh * (r as f64 + 0.25),
        )
    };
    app.start_term_selection(side, cell(20), 1, Modifiers::default());
    app.extend_term_selection(cell(20 + word.len()));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some(word));
    app.cmd("termClearSelection").unwrap();
    cell(20)
}

#[test]
#[ignore = "queries two real PTY window sizes and selects output at the new font size"]
fn resizing_both_panes_preserves_sessions_and_routes_wheels_and_hits_to_the_right_grid() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    settings(dir.path(), 14, false);
    app.reload_terminal_settings();
    app.bottom.bounds = [
        Rect {
            x: 20.,
            y: 76.,
            width: 720.,
            height: 330.,
        },
        Rect {
            x: 780.,
            y: 76.,
            width: 804.,
            height: 390.,
        },
        Rect::default(),
        Rect::default(),
    ];
    app.cmd("splitTerm").unwrap();
    let sessions = app.bottom.pair().unwrap();
    resized(&mut app, 14.);
    for side in 0..2 {
        wait(&mut app, side, |frame| {
            frame.lines.iter().any(|line| !line.is_empty())
        });
    }
    app.cmd("termSelectAll").unwrap();
    assert!(app.bottom.has_selection());
    app.zoom_terminal_font(6.);
    assert!(!app.bottom.selecting());
    resized(&mut app, 20.);
    assert_eq!(app.bottom.pair(), Some(sessions));

    // A fresh marker after resize avoids assumptions about how the host
    // redraws its old prompt. Obtain the actual PTY size from inside it.
    let words = ["LEFT", "PEER"];
    for (side, word) in words.iter().enumerate() {
        let file = format!("pane-{side}.txt");
        let lines = format!("{}01234567890123456789{word}\n", "history\n".repeat(32));
        fs::write(dir.path().join(&file), lines).unwrap();
        let command = if cfg!(windows) {
            format!(
                "Get-Content {file}; Write-Output ('GRID ' + [Console]::WindowHeight + ' ' + [Console]::WindowWidth); Read-Host ZOOM-IDLE\r"
            )
        } else {
            format!("cat {file}; printf 'GRID '; stty size; printf 'ZOOM-IDLE: '; read answer\r")
        };
        app.bottom
            .at(side)
            .unwrap()
            .write(command.as_bytes())
            .unwrap();
    }
    let points = [0, 1].map(|side| select_marker(&mut app, side, words[side]));

    let platform = cfg!(target_os = "macos");
    let primary = Modifiers {
        control: !platform,
        ..Modifiers::default()
    };
    // Zoom is opt-in. The inactive pane scrolls without stealing focus.
    app.terminal_wheel(0, points[0], Wheel::Lines(1.), primary, platform);
    wait(&mut app, 0, |f| f.scrollback > 0);
    assert_eq!(app.bottom.side(), 1);
    assert_eq!(app.bottom.at(1).unwrap().frame().scrollback, 0);
    check_metrics(&app, 20.);
    app.terminal_wheel(
        0,
        points[0],
        Wheel::Lines(-80.),
        Modifiers::default(),
        false,
    );
    wait(&mut app, 0, |f| f.scrollback == 0);

    settings(dir.path(), 20, true);
    app.reload_terminal_settings();
    for (mods, cmd) in [
        (Modifiers::default(), false),
        (
            Modifiers {
                alt: true,
                ..primary
            },
            platform,
        ),
        (
            Modifiers {
                shift: true,
                ..primary
            },
            platform,
        ),
    ] {
        app.terminal_wheel(0, points[0], Wheel::Lines(-1.), mods, cmd);
        check_metrics(&app, 20.);
    }
    // Fractions belong to the pane under the pointer. Two different panes
    // must not jointly complete one five-pixel zoom step.
    app.terminal_wheel(0, points[0], Wheel::Pixels(3.), primary, platform);
    app.terminal_wheel(1, points[1], Wheel::Pixels(2.), primary, platform);
    check_metrics(&app, 20.);
    app.terminal_wheel(0, points[0], Wheel::Pixels(2.), primary, platform);
    resized(&mut app, 21.);
    assert_eq!(app.bottom.at(0).unwrap().frame().scrollback, 0);
    app.terminal_wheel(0, points[0], Wheel::Lines(-1.), primary, platform);
    resized(&mut app, 20.);
    app.reset_terminal_font();
    resized(&mut app, Metrics::default().font);
    assert_eq!(app.bottom.pair(), Some(sessions));
    app.kill_term();
}
