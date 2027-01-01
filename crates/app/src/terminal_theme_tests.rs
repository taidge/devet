//! Exercise theme changes through the workbench while real shells retain
//! their original ANSI, true color and selection data.
use super::*;
use crate::terminal::{Span, theme::Palette};
use history_tests::{split, wait, wait_prompt};
use std::{fs, io::Write};

const PANEL: [u8; 3] = [0x10, 0x22, 0x2d];
const EDITOR: [u8; 3] = [0x20, 0x1b, 0x33];
const TERMINAL: [u8; 3] = [0x1b, 0x22, 0x39];
const ANSI: [(&str, &str); 16] = [
    ("Black", "#273A49"),
    ("Red", "#F47861"),
    ("Green", "#63D39B"),
    ("Yellow", "#EEC865"),
    ("Blue", "#6BB8FF"),
    ("Magenta", "#CD9EFA"),
    ("Cyan", "#4CD4D2"),
    ("White", "#DAE7EF"),
    ("BrightBlack", "#6C889C"),
    ("BrightRed", "#FFAF88"),
    ("BrightGreen", "#97F3BB"),
    ("BrightYellow", "#FFE598"),
    ("BrightBlue", "#9FDBFF"),
    ("BrightMagenta", "#E8BCFF"),
    ("BrightCyan", "#8EFCFC"),
    ("BrightWhite", "#FEFFFF"),
];

fn configure(app: &mut App, override_background: bool) {
    let mut colors = serde_json::json!({
        "panel.background": "#10222D",
        "editor.background": "#201B33",
        "terminal.foreground": "#D6F2FC",
        "terminalCursor.foreground": "#FFD15B",
        "terminalCursor.background": "#2A1501",
        "terminal.selectionBackground": "#436F97FF",
        "terminal.inactiveSelectionBackground": "#344862FF",
        "terminal.selectionForeground": "#F4FFFE",
        "terminal.border": "#3D5264",
        "terminalStickyScroll.background": "#273847",
        "terminalStickyScrollHover.background": "#324D59",
        "terminalStickyScroll.border": "#586D80",
    });
    for (key, value) in ANSI {
        colors[format!("terminal.ansi{key}")] = value.into();
    }
    if override_background {
        colors["terminal.background"] = "#1B2239".into();
    }
    let settings = serde_json::json!({
        "workbench.colorCustomizations": colors,
        "terminal.integrated.minimumContrastRatio": 1,
        "terminal.integrated.drawBoldTextInBrightColors": true,
        "terminal.integrated.cursorBlinking": false,
        "terminal.integrated.cursorWidth": 3,
    });
    let folder = app.root.join(".vscode");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
    assert_eq!(app.bottom.colors.minimum_contrast_ratio, 1.);
}

fn palette(p: Palette, background: [u8; 3]) {
    assert_eq!(p.background, background);
    assert_eq!(p.foreground, [0xd6, 0xf2, 0xfc]);
    assert_eq!(p.cursor, [0xff, 0xd1, 0x5b]);
    assert_eq!(p.cursor_accent, [0x2a, 0x15, 1]);
    assert_eq!(p.selection, [0x43, 0x6f, 0x97, 255]);
    assert_eq!(p.inactive_selection, [0x34, 0x48, 0x62, 255]);
    assert_eq!(p.selection_foreground, Some([0xf4, 0xff, 0xfe]));
    assert_eq!(p.border, Some([0x3d, 0x52, 0x64]));
    assert_eq!(p.sticky, [0x27, 0x38, 0x47]);
    assert_eq!(p.sticky_hover, [0x32, 0x4d, 0x59]);
    assert_eq!(p.sticky_border, Some([0x58, 0x6d, 0x80]));
    for (i, (name, color)) in ANSI.iter().enumerate() {
        let [r, g, b] = p.ansi[i];
        assert_eq!(format!("#{r:02X}{g:02X}{b:02X}"), *color, "{name}");
    }
}

// Adjacent indexed and literal cells deliberately have the same raw RGB.
// They must remain distinguishable even when the colors are changed later.
const GRID: &str = concat!(
    "\x1b[0mWorkspace theme   /   Color sources\r\n",
    "ANSI normal    \x1b[30mBlack  \x1b[31mRed  \x1b[32mGreen  \x1b[33mYellow  \x1b[34mBlue  \x1b[35mMagenta  \x1b[36mCyan  \x1b[37mWhite\x1b[0m\r\n",
    "ANSI bright    \x1b[90mBlack  \x1b[91mRed  \x1b[92mGreen  \x1b[93mYellow  \x1b[94mBlue  \x1b[95mMagenta  \x1b[96mCyan  \x1b[97mWhite\x1b[0m\r\n",
    "Foreground     \x1b[31mIndexed  \x1b[38;2;238;120;132mLiteral  \x1b[1;31mStrong  \x1b[38;2;238;120;132mExplicit\x1b[0m\r\n",
    "Background     \x1b[44;30m Standard \x1b[48;2;128;167;245m Original \x1b[0m\r\n",
    "Build status   \x1b[32mAll checks passed\x1b[0m\r\n",
);

fn output(app: &mut App, side: usize) {
    let input = if cfg!(windows) {
        "[Console]::Write((Get-Content -Encoding UTF8 -Raw theme.ansi))\r"
    } else {
        "cat theme.ansi\r"
    };
    app.bottom
        .at(side)
        .unwrap()
        .write(input.as_bytes())
        .unwrap();
    wait(app, side, "terminal theme sample", |f| {
        f.lines
            .iter()
            .flatten()
            .any(|s| s.text.contains("All checks passed"))
            && (!cfg!(windows)
                || f.marks
                    .last()
                    .is_some_and(|m| m.command.is_some() && m.end.is_none()))
    });
}

fn span<'a>(lines: &'a [Vec<Span>], text: &str) -> &'a Span {
    lines
        .iter()
        .flatten()
        .find(|s| s.text.contains(text))
        .unwrap_or_else(|| panic!("missing {text} in {lines:?}"))
}

fn themed(lines: &[Vec<Span>]) {
    assert_eq!(span(lines, "Workspace theme").color, "#D6F2FC");
    assert_eq!(span(lines, "Indexed").color, ANSI[1].1);
    assert_eq!(span(lines, "Literal").color, "#EE7884");
    assert_eq!(span(lines, "Strong").color, ANSI[9].1);
    assert_eq!(span(lines, "Explicit").color, "#EE7884");
    assert!(span(lines, "Strong").bold && span(lines, "Explicit").bold);
    assert_eq!(span(lines, "Standard").background, ANSI[4].1);
    assert_eq!(span(lines, "Original").background, "#80A7F5");
}

fn select_status(app: &mut App, side: usize) {
    let lines = app.ui.tools.panes[side].painted_spans();
    let text = "All checks passed";
    let row = lines
        .iter()
        .position(|line| line.iter().any(|s| s.text.contains(text)))
        .unwrap();
    let run = span(&lines, text);
    let start = run.col + run.text.find(text).unwrap();
    let m = app.bottom.metrics;
    let bounds = app.bottom.bounds[side];
    let point = |col: usize| {
        (
            bounds.x + 14. + (col as f64 + 0.25) * m.cw,
            bounds.y + 6. + (row as f64 + 0.5) * m.rh,
        )
    };
    app.start_term_selection(side, point(start), 1, Modifiers::default());
    app.extend_term_selection(point(start + text.len()));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some(text));
}

#[test]
#[ignore = "live ANSI and RGB cells in two real terminal sessions"]
fn palette_reload_recolors_a_frozen_pane_and_its_peer_without_rewriting_true_color() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("theme.ansi"), GRID).unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, tmp.path());
    // Compare source RGB without the accessibility adjustment for light backgrounds.
    fs::create_dir_all(tmp.path().join(".vscode")).unwrap();
    fs::write(
        tmp.path().join(".vscode/settings.json"),
        r#"{"terminal.integrated.minimumContrastRatio":1}"#,
    )
    .unwrap();
    app.reload_terminal_settings();
    app.terminal_window_focus(true);
    for side in 0..2 {
        output(&mut app, side);
        let lines = app.ui.tools.panes[side].painted_spans();
        assert_eq!(span(&lines, "Indexed").color, "#EE7884");
        assert_eq!(span(&lines, "Literal").color, "#EE7884");
    }
    select_status(&mut app, 1);
    let frozen = app.bottom.selection.as_ref().unwrap().frame.clone();
    let sessions = app.bottom.pair().unwrap();
    app.show_editor_theme().unwrap();
    app.act(Action::Filter("Devet Light".into())).unwrap();
    app.reload_terminal_settings();
    for pane in &app.ui.tools.panes[..EDITOR_SIDE] {
        assert_eq!(pane.painted_theme().0.background, [255; 3]);
        assert_eq!(span(&pane.painted_spans(), "Literal").color, "#EE7884");
        assert_ne!(span(&pane.painted_spans(), "Indexed").color, "#EE7884");
    }
    assert_eq!(app.bottom.selection.as_ref().unwrap().frame, frozen);
    assert_eq!(
        app.term_selected_text().as_deref(),
        Some("All checks passed")
    );
    assert!(app.dismiss_editor_theme());
    for pane in &app.ui.tools.panes[..EDITOR_SIDE] {
        assert_eq!(pane.painted_theme().0, Palette::default());
    }
    assert_eq!(app.bottom.pair(), Some(sessions));
    configure(&mut app, false);
    assert_eq!(app.bottom.pair(), Some(sessions));
    assert_eq!(app.bottom.side(), 1);
    for (side, pane) in app.ui.tools.panes[..EDITOR_SIDE].iter().enumerate() {
        let (shown, focused) = pane.painted_theme();
        palette(shown, PANEL);
        assert_eq!(focused, side == 1);
        themed(&pane.painted_spans());
    }
    assert_eq!(app.bottom.selection.as_ref().unwrap().frame, frozen);
    assert_eq!(
        app.term_selected_text().as_deref(),
        Some("All checks passed")
    );
    configure(&mut app, true);
    for pane in &app.ui.tools.panes[..EDITOR_SIDE] {
        palette(pane.painted_theme().0, TERMINAL);
        themed(&pane.painted_spans());
    }
    fs::remove_file(tmp.path().join(".vscode/settings.json")).unwrap();
    app.reload_terminal_settings();
    for pane in &app.ui.tools.panes[..EDITOR_SIDE] {
        let lines = pane.painted_spans();
        assert_eq!(span(&lines, "Indexed").color, "#EE7884");
        assert_eq!(span(&lines, "Strong").color, "#FF93A0");
        assert_eq!(pane.painted_theme().0, Palette::default());
    }
    assert_eq!(
        app.term_selected_text().as_deref(),
        Some("All checks passed")
    );
    app.kill_term();
}

#[test]
#[ignore = "renders the full Glory workbench with an active PTY and selection"]
fn native_grid_cursor_selection_and_editor_move_follow_the_workbench_palette() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("theme.ansi"), GRID).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1440, 880, 1.).unwrap();
    let mut app = create(&win, tmp.path());
    configure(&mut app, false);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let host = win.app();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let measure = |app: &mut App| {
        for _ in 0..3 {
            settle();
            app.term_bounds();
            settle();
            app.poll();
        }
    };
    let paint = |app: &App, name: Option<&str>, expected: [u8; 3]| {
        settle();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        if let (Some(dir), Some(file)) = (std::env::var_os("DEVET_TEST_TERMINAL_RASTER"), name) {
            fs::File::create_new(PathBuf::from(dir).join(file))
                .unwrap()
                .write_all(raster.pixels())
                .unwrap();
        }
        // Restrict the pixel check to the measured grid. A similar color
        // elsewhere in the workbench must not satisfy a terminal assertion.
        let bounds = app.bottom.bounds[app.bottom.side()];
        let visible = raster.pixels().chunks_exact(4).enumerate().any(|(i, px)| {
            px[..3] == expected
                && (bounds.x..bounds.x + bounds.width).contains(&((i % 1440) as f64))
                && (bounds.y..bounds.y + bounds.height).contains(&((i / 1440) as f64))
        });
        assert!(
            visible,
            "missing {expected:?} in terminal bounds {bounds:?}"
        );
    };
    settle();
    app.cmd("showTerminal").unwrap();
    app.terminal_window_focus(true);
    measure(&mut app);
    wait_prompt(&mut app, 0);
    output(&mut app, 0);
    let id = app.bottom.session_id(0).unwrap();
    let pane = app.ui.tools.panes[0];
    palette(pane.painted_theme().0, PANEL);
    themed(&pane.painted_spans());
    assert!(pane.painted_cursor().is_some());
    paint(&app, Some("theme-cursor.rgba"), [0xff, 0xd1, 0x5b]);
    select_status(&mut app, 0);
    assert!(pane.painted_cursor().is_none());
    assert!(pane.painted_theme().1);
    paint(&app, Some("theme-grid.rgba"), [0x43, 0x6f, 0x97]);
    app.terminal_window_focus(false);
    assert!(!pane.painted_theme().1);
    paint(&app, None, [0x34, 0x48, 0x62]);
    app.terminal_window_focus(true);
    app.cmd("termClearSelection").unwrap();

    app.cmd("termToEditor").unwrap();
    measure(&mut app);
    assert_eq!(app.terminal_editor_id(), Some(id));
    let editor = app.ui.tools.panes[EDITOR_SIDE];
    palette(editor.painted_theme().0, EDITOR);
    paint(&app, None, EDITOR);
    configure(&mut app, true);
    palette(editor.painted_theme().0, TERMINAL);
    app.cmd("termToPanel").unwrap();
    measure(&mut app);
    assert_eq!(app.bottom.session_id(0), Some(id));
    assert!(app.terminal_editor_id().is_none());
    palette(pane.painted_theme().0, TERMINAL);
    paint(&app, None, TERMINAL);
    configure(&mut app, false);
    palette(pane.painted_theme().0, PANEL);
    paint(&app, None, PANEL);
    app.kill_term();
}
