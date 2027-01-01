use super::*;
use crate::terminal_font::Font;
use crate::terminal_font_measure::{installed, measure};
use crate::terminal_metrics::Spacing;
use history_tests::{wait, wait_prompt};
use serde_json::{Value, json};
use std::{fs, io::Write};

fn configure(app: &mut App, settings: &Value, size: f64) -> Metrics {
    let folder = app.root.join(".vscode");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
    let settings = settings.as_object().unwrap();
    let font = Font::load(settings);
    let expected = measure(&font, size, Spacing::load(settings), 1.);
    assert_eq!(app.bottom.metrics, expected);
    for pane in app.ui.tools.panes {
        assert_eq!(pane.font(), font);
        assert_eq!(pane.metrics(), expected);
    }
    expected
}

#[test]
fn invalid_edits_preserve_the_last_font_but_changing_workspace_resets_both_panes() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, first.path());
    let mut values = json!({
        "editor.fontFamily": "monospace",
        "terminal.integrated.fontSize": 17,
        "terminal.integrated.fontWeight": "bold",
        "terminal.integrated.fontWeightBold": 400,
    });
    let generic = configure(&mut app, &values, 17.);
    let pane = app.ui.tools.panes[0];
    assert_eq!(pane.font().families[0], "monospace");
    assert_eq!((pane.font().normal, pane.font().bold), (700, 400));
    values["terminal.integrated.fontFamily"] = "Devet Missing Typeface 366C".into();
    assert_eq!(configure(&mut app, &values, 17.), generic);
    let missing = pane.font();
    assert_eq!(missing.families[0], "Devet Missing Typeface 366C");
    for root in [first.path(), second.path()] {
        fs::create_dir_all(root.join(".vscode")).unwrap();
        fs::write(root.join(".vscode/settings.json"), "{").unwrap();
    }
    app.reload_terminal_settings();
    assert_eq!(pane.font(), missing);
    assert_eq!(app.bottom.metrics, generic);
    app.root = second.path().to_owned();
    app.open_terminal_settings();
    assert_eq!(app.bottom.metrics, Metrics::default());
    for pane in app.ui.tools.panes {
        assert_eq!(pane.font(), Font::default());
        assert_eq!(pane.metrics(), Metrics::default());
    }
}

#[test]
fn display_scale_and_restored_zoom_remeasure_the_current_family() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, root.path());
    let settings = json!({
        "terminal.integrated.fontFamily": "Consolas, Menlo, DejaVu Sans Mono",
        "terminal.integrated.letterSpacing": 2,
        "terminal.integrated.fontSize": 15
    });
    configure(&mut app, &settings, 15.);
    app.zoom_terminal_font(4.);
    let saved = app.saved_terminal_font().unwrap();
    let font = app.ui.tools.panes[0].font();
    let spacing = Spacing::load(settings.as_object().unwrap());
    for scale in [1.25, 1.5, 2., 1.] {
        app.terminal_display_scale(scale);
        let expected = measure(&font, 19., spacing, scale);
        assert_eq!(app.bottom.metrics, expected);
        if font.families.iter().any(|name| installed(name)) {
            assert_eq!((expected.cw * scale).fract(), 0.);
            assert_eq!((expected.rh * scale).fract(), 0.);
        }
        app.open_terminal_settings();
        assert_eq!(app.bottom.metrics, measure(&font, 15., spacing, scale));
        app.restore_terminal_font(Some(saved.clone()));
        for pane in app.ui.tools.panes {
            assert_eq!(pane.metrics(), expected);
        }
    }
}

fn resized(app: &mut App, m: Metrics) -> [(usize, usize); 2] {
    [0, 1].map(|side| {
        let (rows, cols) = m.grid(app.bottom.bounds[side]);
        let expected = (usize::from(rows), usize::from(cols));
        wait(app, side, "font-adjusted grid", |f| {
            (f.lines.len(), f.cols) == expected
        });
        let state = app.bottom.at(side).unwrap().mouse_state();
        assert_eq!((state.rows, state.cols), expected);
        expected
    })
}

fn child_grid(app: &mut App, side: usize, size: (usize, usize), marker: &str) -> usize {
    let file = format!("sample-{side}.ansi");
    fs::write(
        app.root.join(&file),
        format!(
            "\x1b[36m\u{e0b0}\x1b[0m  Terminal typography\r\n\
         0123456789  \x1b[1;32m{marker}\x1b[0m  Regular\r\n"
        ),
    )
    .unwrap();
    let input = if cfg!(windows) {
        format!(
            "[Console]::Write([IO.File]::ReadAllText((Resolve-Path {file}).Path)); Write-Output ('GRID ' + [Console]::WindowHeight + ' ' + [Console]::WindowWidth); Read-Host IDLE\r"
        )
    } else {
        format!("cat {file}; printf 'GRID '; stty size; printf 'IDLE: '; read answer\r")
    };
    app.bottom
        .at(side)
        .unwrap()
        .write(input.as_bytes())
        .unwrap();
    let frame = wait(app, side, "child dimensions and SGR sample", |f| {
        f.lines.iter().flatten().any(|s| s.text.contains(marker))
            && f.lines.iter().flatten().any(|s| s.text.contains("IDLE:"))
    });
    let row = frame
        .lines
        .iter()
        .position(|line| {
            line.iter()
                .any(|s| s.text.contains(marker) && s.bold && s.col == 12)
        })
        .unwrap();
    let report = frame.lines[row + 1]
        .iter()
        .map(|s| s.text.as_str())
        .collect::<String>();
    assert_eq!(report.trim(), format!("GRID {} {}", size.0, size.1));
    row
}

fn select(app: &mut App, side: usize, row: usize, marker: &str) {
    let bounds = app.bottom.bounds[side];
    let m = app.bottom.metrics;
    let pointer = |col: usize| {
        (
            bounds.x + 14. + (col as f64 + 0.2) * m.cw,
            bounds.y + 6. + (row as f64 + 0.5) * m.rh,
        )
    };
    app.start_term_selection(side, pointer(12), 1, Modifiers::default());
    app.extend_term_selection(pointer(12 + marker.len()));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some(marker));
}

#[test]
#[ignore = "queries the real window size inside two PTYs after font changes"]
fn split_grid_measures_the_inherited_and_configured_family_and_redraws_weight_only_changes() {
    let mut families = [
        "Consolas",
        "Courier New",
        "DejaVu Sans Mono",
        "Liberation Mono",
        "Menlo",
        "Courier",
    ]
    .into_iter()
    .filter(|name| installed(name));
    let editor = families.next().unwrap_or("monospace");
    let terminal = families.next().unwrap_or("monospace");
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1600, 1000, 1.).unwrap();
    let mut app = create(&win, tmp.path());
    let mut values = json!({
        "editor.fontFamily": editor,
        "terminal.integrated.fontSize": 16,
        "terminal.integrated.letterSpacing": -1,
        "terminal.integrated.resizeDimensionsOverlay.enabled": false,
        "terminal.integrated.stickyScroll.enabled": false,
        "terminal.integrated.drawBoldTextInBrightColors": false,
        "workbench.colorCustomizations": {"terminal.ansiCyan": "#52EAC9"},
    });
    let inherited = configure(&mut app, &values, 16.);
    assert_eq!(app.ui.tools.panes[0].font().families[0], editor);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    app.cmd("splitTerm").unwrap();
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    for side in 0..2 {
        wait_prompt(&mut app, side);
    }
    let pair = app.bottom.pair().unwrap();
    let first = resized(&mut app, inherited);
    app.zoom_terminal_font(2.);
    let zoom = measure(
        &app.ui.tools.panes[0].font(),
        18.,
        Spacing {
            letter_spacing: -1.,
            line_height: 1.,
        },
        1.,
    );
    assert_eq!(app.bottom.metrics, zoom);
    resized(&mut app, zoom);
    values["terminal.integrated.fontFamily"] =
        format!("Devet Missing Typeface 366C, {terminal}").into();
    values["terminal.integrated.letterSpacing"] = 3.into();
    values["terminal.integrated.lineHeight"] = 1.25.into();
    let wide = configure(&mut app, &values, 18.);
    let selected = app.ui.tools.panes[0].font();
    assert_eq!(selected.families[1], terminal);
    let expected_font = Font::load(
        json!({"terminal.integrated.fontFamily": terminal})
            .as_object()
            .unwrap(),
    );
    assert_eq!(
        wide,
        measure(
            &expected_font,
            18.,
            Spacing {
                letter_spacing: 3.,
                line_height: 1.25
            },
            1.
        )
    );
    let sizes = resized(&mut app, wide);
    eprintln!("PTY fonts {editor} to {terminal}: {inherited:?} {first:?} to {wide:?} {sizes:?}");
    assert_eq!(app.bottom.pair(), Some(pair));
    let markers = ["ALPHA", "BRAVO"];
    let rows = [0, 1].map(|side| {
        assert!(sizes[side].0 < first[side].0 && sizes[side].1 < first[side].1);
        child_grid(&mut app, side, sizes[side], markers[side])
    });
    for side in 0..2 {
        select(&mut app, side, rows[side], markers[side]);
    }
    settle();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("font-grid.rgba"))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }
    let frozen = app.bottom.selection.as_ref().unwrap().html().unwrap();
    assert!(
        frozen.contains(terminal)
            && frozen.contains("font-weight: bold;")
            && frozen.contains("letter-spacing: 3px;"),
        "{frozen}"
    );
    values["terminal.integrated.fontWeightBold"] = "normal".into();
    values["workbench.colorCustomizations"]["terminal.ansiCyan"] = "#FFCA68".into();
    assert_eq!(configure(&mut app, &values, 18.), wide);
    assert_eq!(app.term_selected_text().as_deref(), Some("BRAVO"));
    assert_eq!(
        app.bottom.selection.as_ref().unwrap().html().unwrap(),
        frozen
    );
    for pane in &app.ui.tools.panes[..EDITOR_SIDE] {
        assert_eq!(pane.font().bold, 400);
        assert!(
            pane.painted_spans()
                .iter()
                .flatten()
                .any(|s| { s.text.contains('\u{e0b0}') && s.color == "#FFCA68" })
        );
    }
    app.cmd("termFontZoomReset").unwrap();
    assert!(!app.bottom.has_selection());
    let reset = measure(
        &selected,
        Metrics::default().font,
        Spacing {
            letter_spacing: 3.,
            line_height: 1.25,
        },
        1.,
    );
    assert_eq!(app.bottom.metrics, reset);
    resized(&mut app, reset);
    app.kill_term();
}
