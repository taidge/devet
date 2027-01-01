//! Exercise the displayed spans separately from the underlying PTY, find
//! buffer and clipboard. The fixture files are read by the real shell.
use super::*;
use crate::terminal::Span;
use history_tests::{split, wait, wait_prompt};
use std::{fs, io::Write};

const BLUE: &str = "#2472C8";
const ADJUSTED: &str = "#4E8ED3";
const DARK: &str = "#1E1E1E";
const RED: &str = "#EE7884";
const BRIGHT_RED: &str = "#FF93A0";

const GRID: &str = concat!(
    "\x1b[0mTerminal palette   /   Contrast and intensity\r\n",
    "True color     \x1b[38;2;36;114;200;48;2;30;30;30mPending ─ █  Active\x1b[0m\r\n",
    "Reverse video  \x1b[7;38;2;30;30;30;48;2;36;114;200mInverse\x1b[0m\r\n",
    "ANSI normal    \x1b[31mRed\x1b[32m    Green\x1b[33m    Yellow\x1b[34m    Blue\x1b[35m    Magenta\x1b[36m    Cyan\x1b[0m\r\n",
    "ANSI bold      \x1b[1;31mBoldRed\x1b[32m   Green\x1b[33m    Yellow\x1b[34m    Blue\x1b[35m    Magenta\x1b[36m    Cyan\x1b[0m\r\n",
    "Checks         \x1b[32mPassed\x1b[0m\r\n",
);

fn output(app: &mut App, side: usize, contents: &str, last: &str) {
    fs::write(app.root.join("colors.ansi"), contents).unwrap();
    let input = if cfg!(windows) {
        "[Console]::Write((Get-Content -Encoding UTF8 -Raw colors.ansi))\r"
    } else {
        "cat colors.ansi\r"
    };
    app.bottom
        .at(side)
        .unwrap()
        .write(input.as_bytes())
        .unwrap();
    wait(app, side, last, |frame| {
        frame.lines.iter().flatten().any(|s| s.text.contains(last))
            && (!cfg!(windows)
                || frame
                    .marks
                    .last()
                    .is_some_and(|m| m.command.is_some() && m.end.is_none()))
    });
}

fn settings(app: &mut App, ratio: f64, bright: bool) {
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let values = serde_json::json!({
        "terminal.integrated.minimumContrastRatio": ratio,
        "terminal.integrated.drawBoldTextInBrightColors": bright,
    });
    fs::write(dir.join("settings.json"), values.to_string()).unwrap();
    app.reload_terminal_settings();
    assert_eq!(app.bottom.colors.minimum_contrast_ratio, ratio);
    assert_eq!(app.bottom.colors.draw_bold_text_in_bright_colors, bright);
}

fn run_at<'a>(lines: &'a [Vec<Span>], label: &str) -> (usize, &'a Span) {
    lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            line.iter()
                .find(|s| s.text.contains(label))
                .map(|s| (row, s))
        })
        .unwrap_or_else(|| panic!("missing {label:?} in {lines:?}"))
}

fn check_colors(lines: &[Vec<Span>], blue: &str, bold_red: &str) {
    for label in ["Pending", "Active", "Inverse", "─", "█"] {
        let (_, span) = run_at(lines, label);
        let expected = if matches!(label, "─" | "█") {
            BLUE
        } else {
            blue
        };
        assert_eq!(span.color, expected, "{label}: {span:?}");
        assert_eq!(span.background, DARK, "{label}: {span:?}");
    }
    let (_, red) = run_at(lines, "Red");
    let (_, bold) = run_at(lines, "BoldRed");
    assert!(!red.bold && bold.bold);
    assert_eq!(red.color, RED);
    assert_eq!(bold.color, bold_red);
}

fn check_split(app: &App, blue: &str, bold_red: &str) {
    for side in 0..2 {
        check_colors(&app.bottom.at(side).unwrap().frame().lines, BLUE, RED);
        check_colors(&app.ui.tools.panes[side].painted_spans(), blue, bold_red);
    }
}

#[test]
#[ignore = "renders the same true color and ANSI grid in two live PTYs"]
fn hot_reload_recolors_both_panes_including_frozen_text_without_changing_copy_or_search() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, dir.path());
    assert_eq!(app.bottom.colors.minimum_contrast_ratio, 4.5);
    assert!(app.bottom.colors.draw_bold_text_in_bright_colors);
    for side in 0..2 {
        output(&mut app, side, GRID, "Passed");
    }
    check_split(&app, ADJUSTED, BRIGHT_RED);
    let frame = app.bottom.at(1).unwrap().frame();
    let (row, pending) = run_at(&frame.lines, "Pending");
    let col = pending.col + pending.text.find("Pending").unwrap();
    let metrics = app.bottom.metrics;
    let bounds = app.bottom.bounds[1];
    let point = |column: usize| {
        (
            bounds.x + 14. + (column as f64 + 0.25) * metrics.cw,
            bounds.y + 6. + (row as f64 + 0.5) * metrics.rh,
        )
    };
    app.start_term_selection(1, point(col), 1, Modifiers::default());
    app.extend_term_selection(point(col + "Pending".len()));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some("Pending"));
    settings(&mut app, 1., true);
    check_split(&app, BLUE, BRIGHT_RED);
    settings(&mut app, 1., false);
    check_split(&app, BLUE, RED);
    settings(&mut app, 4.5, false);
    check_split(&app, ADJUSTED, RED);
    check_colors(
        &app.bottom.selection.as_ref().unwrap().frame.lines,
        BLUE,
        RED,
    );

    let (tx, rx) = mpsc::channel();
    app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
        tx.send((text, html)).unwrap();
        Ok(())
    }));
    app.cmd("termCopySelectionAsHtml").unwrap();
    let (text, html) = rx.try_recv().unwrap();
    assert_eq!(text, "Pending");
    let html = html.unwrap().to_ascii_uppercase();
    assert!(
        html.contains(BLUE) && html.contains(DARK) && !html.contains(ADJUSTED),
        "{html}"
    );
    assert!(app.bottom.clipboard.is_none());
    app.cmd("termClearSelection").unwrap();

    app.cmd("termFind").unwrap();
    set(app.ui.tools.find.query, "Pending".into());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        app.poll();
        let tab = app.bottom.current().unwrap();
        let (hits, _) = tab.find.highlights(tab.term.revision());
        if !hits.is_empty() {
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].start, (frame.top + row, col));
            assert_eq!(hits[0].end, (frame.top + row, col + "Pending".len()));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "lost the original text in terminal find"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    settings(&mut app, 1., true);
    check_split(&app, BLUE, BRIGHT_RED);
    let tab = app.bottom.current().unwrap();
    assert_eq!(tab.find.highlights(tab.term.revision()).0.len(), 1);
    app.kill_term();
}

#[test]
#[ignore = "renders a real terminal and a retained shell-integration command in Glory"]
fn mounted_grid_and_sticky_command_use_the_same_palette_and_remain_clickable() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1440, 880, 1.).unwrap();
    let mut app = create(&win, dir.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let host = win.app();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    app.cmd("showTerminal").unwrap();
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    wait_prompt(&mut app, 0);
    output(&mut app, 0, GRID, "Passed");
    let pane = app.ui.tools.panes[0];
    check_colors(&pane.painted_spans(), ADJUSTED, BRIGHT_RED);
    settle();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("color-grid.rgba"))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }

    // Supply known SGR cells between B and C, independent of PSReadLine's
    // syntax theme or the interactive shell's choice of prompt.
    let stream = format!(
        "\x1b]633;A\x07$ \x1b]633;B\x07\x1b[38;2;36;114;200;48;2;30;30;30mArchive\x1b[49m files\x1b[0m\x1b]633;C\x07\r\n{}Finished\r\n\x1b]633;D;0\x07",
        "Processing\r\n".repeat(80)
    );
    output(&mut app, 0, &stream, "Finished");
    app.bottom.at(0).unwrap().scroll(16);
    let frame = wait(&mut app, 0, "retained command", |f| f.scrollback == 16);
    for (ratio, expected) in [(4.5, ADJUSTED), (1., BLUE), (4.5, ADJUSTED)] {
        settings(&mut app, ratio, true);
        let (session, shown) = pane.sticky().expect("visible sticky command");
        assert_eq!(Some(session), app.bottom.session_id(0));
        assert_eq!(frame.top, shown.view.top);
        assert_eq!(run_at(&shown.lines, "Archive").1.color, expected);
        let original = app
            .bottom
            .at(0)
            .unwrap()
            .source()
            .sticky_scroll(shown.view, app.bottom.sticky.max_lines, &[])
            .unwrap();
        assert_eq!(run_at(&original.lines, "Archive").1.color, BLUE);
        assert_eq!(app.sticky_target(0), Some(original));
    }
    let (_, idle) = pane.sticky().unwrap();
    app.hover_terminal_sticky(Some(0));
    let (_, shown) = pane.sticky().unwrap();
    // Hover changes the implicit surface only, never the explicit background
    // or the snapshot identity against which the click is validated.
    assert_ne!(
        run_at(&idle.lines, "files").1.color,
        run_at(&shown.lines, "files").1.color
    );
    assert_eq!(run_at(&shown.lines, "Archive").1.color, ADJUSTED);
    assert_eq!(app.press_terminal_sticky(0, true), Some(shown.view));
    wait(&mut app, 0, "reveal styled command", |f| {
        f.top == shown.reveal.0
    });
    assert!(pane.sticky().is_none());
    assert_eq!(run_at(&pane.painted_spans(), "Archive").1.color, ADJUSTED);
    app.kill_term();
}
