//! Check the PTY, hit testing and the mounted workbench against the same cells.
use super::*;
use crate::terminal_metrics::Spacing;
use history_tests::{wait, wait_prompt};
use std::{fs, io::Write};

const WIDTH: usize = 1600;
const HEIGHT: usize = 1000;
const WIDE: Spacing = Spacing {
    line_height: 1.5,
    letter_spacing: 3.,
};

fn configure(app: &mut App, font: u8, spacing: Option<Spacing>) {
    let mut config = serde_json::json!({
        "terminal.integrated.fontSize": font,
        "terminal.integrated.resizeDimensionsOverlay.enabled": false,
        "terminal.integrated.stickyScroll.enabled": false,
        "workbench.colorCustomizations": {
            "terminal.foreground": "#FFFFFF",
            "terminal.findMatchBackground": "#573587",
            "terminal.findMatchHighlightBackground": "#215476",
        },
    });
    if let Some(s) = spacing {
        config["terminal.integrated.lineHeight"] = s.line_height.into();
        config["terminal.integrated.letterSpacing"] = s.letter_spacing.into();
    }
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), config.to_string()).unwrap();
    app.reload_terminal_settings();
}

fn metrics(app: &App, font: f64, spacing: Spacing) -> Metrics {
    let m = Metrics::with_spacing(font, spacing);
    assert_eq!(app.bottom.metrics, m);
    for pane in app.ui.tools.panes {
        assert_eq!(pane.metrics(), m);
    }
    m
}

#[test]
fn spacing_edits_keep_local_zoom_and_font_reset_keeps_workspace_spacing() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    configure(&mut app, 16, Some(WIDE));
    app.zoom_terminal_font(3.);
    metrics(&app, 19., WIDE);
    let rounded = Spacing {
        line_height: 1.25,
        letter_spacing: 1.75,
    };
    configure(&mut app, 16, Some(rounded));
    let m = metrics(&app, 19., rounded);
    assert_eq!(m.rh, (Metrics::new(19.).rh * 1.25).floor());
    assert_eq!(m.cw, Metrics::new(19.).cw + 2.);
    fs::write(
        dir.path().join(".vscode/settings.json"),
        r#"{"terminal.integrated.lineHeight":"#,
    )
    .unwrap();
    app.reload_terminal_settings();
    metrics(&app, 19., rounded);
    configure(&mut app, 16, None);
    metrics(&app, 19., Spacing::default());
    configure(&mut app, 17, Some(WIDE));
    metrics(&app, 17., WIDE);
    app.cmd("termFontZoomReset").unwrap();
    metrics(&app, Metrics::default().font, WIDE);
}

fn measure(win: &WindowApp, app: &mut App) {
    for _ in 0..3 {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        app.term_bounds();
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        app.poll();
    }
}

fn resized(app: &mut App, side: usize, m: Metrics) -> (usize, usize) {
    let (rows, cols) = m.grid(app.bottom.bounds[side]);
    let size = (usize::from(rows), usize::from(cols));
    wait(app, side, "resized terminal", |f| {
        (f.lines.len(), f.cols) == size
    });
    let state = app.bottom.at(side).unwrap().mouse_state();
    assert_eq!((state.rows, state.cols), size);
    size
}

fn output(app: &mut App, side: usize, size: (usize, usize), word: &str) {
    let (rows, cols) = size;
    assert!(cols > 24 && rows >= 4, "{size:?}");
    // One uninterrupted line, with the second match near the far edge of
    // its continuation. Neither term is in the echoed command.
    let head = format!("module  {word}  ");
    let tail = format!("  {word}  OK");
    let data = format!(
        "{head}{}{tail}",
        ".".repeat(cols * 2 - 2 - head.len() - tail.len())
    );
    let file = format!("grid-{side}.txt");
    fs::write(app.root.join(&file), data).unwrap();
    // Read the dimensions in the child, not only from the emulated screen.
    // Stay at a short stable prompt independent of the workspace path.
    let command = if cfg!(windows) {
        format!(
            "[Console]::WriteLine((Get-Content {file} -Raw)); Write-Output ('GRID ' + [Console]::WindowHeight + ' ' + [Console]::WindowWidth); Read-Host IDLE\r"
        )
    } else {
        format!("cat {file}; printf '\\nGRID '; stty size; printf 'IDLE: '; read answer\r")
    };
    app.bottom
        .at(side)
        .unwrap()
        .write(command.as_bytes())
        .unwrap();
    let frame = wait(app, side, "wrapped row and child grid report", |f| {
        f.lines.iter().flatten().any(|s| s.text.contains("IDLE:"))
            && f.lines.iter().flatten().any(|s| s.text.contains(&tail))
    });
    let lines = frame
        .lines
        .iter()
        .map(|line| line.iter().map(|s| s.text.as_str()).collect::<String>())
        .collect::<Vec<_>>();
    let start = lines
        .iter()
        .position(|line| line.starts_with(&head))
        .unwrap();
    assert!(lines[start + 1].trim_end().ends_with(&tail), "{lines:?}");
    assert_eq!(lines[start + 2].trim(), format!("GRID {rows} {cols}"));
}

fn find(app: &mut App, word: &str) {
    set(app.ui.tools.find.query, word.to_owned());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        app.poll();
        let tab = app.bottom.current().unwrap();
        let (hits, selected) = tab.find.highlights(tab.term.revision());
        if hits.len() == 2 && selected == Some(1) {
            return;
        }
        assert!(Instant::now() < deadline, "{word}: {hits:?} {selected:?}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn inspect_and_drag(app: &mut App, image: &[u8], side: usize, word: &str) {
    let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
    let frame = tab.term.frame();
    let (hits, selected) = tab.find.highlights(frame.revision);
    assert_eq!(hits.len(), 2);
    assert_eq!(selected, Some(1));
    assert_eq!(hits[1].start.0, hits[0].start.0 + 1);
    let m = app.bottom.metrics;
    let bounds = app.bottom.bounds[side];
    let at = |row: usize, col: usize| {
        (
            bounds.x + 14. + col as f64 * m.cw,
            bounds.y + 6. + (row - frame.top) as f64 * m.rh,
        )
    };
    for (i, hit) in hits.iter().enumerate() {
        let (row, col) = hit.start;
        assert_eq!(
            col,
            if i == 0 {
                8
            } else {
                frame.cols - word.len() - 6
            }
        );
        assert_eq!(hit.end, (row, col + word.len()));
        let bg: [u8; 4] = if i == 0 {
            [0x21, 0x54, 0x76, 255]
        } else {
            [0x57, 0x35, 0x87, 255]
        };
        // Check each glyph, not just a painted rectangle. With a compact
        // text run the last characters would drift left of their cells.
        for c in col - 1..=hit.end.1 {
            let (x, y) = at(row, c);
            let mut fill = false;
            let mut ink = false;
            for py in (y + 2.).ceil() as usize..(y + m.rh - 2.).floor() as usize {
                for px in (x + 1.).ceil() as usize..(x + m.cw - 1.).floor() as usize {
                    let offset = (py * WIDTH + px) * 4;
                    let pixel = &image[offset..offset + 4];
                    fill |= pixel == bg;
                    ink |= pixel[..3].iter().all(|&v| v > 150);
                }
            }
            // The file has a space on each side of both matches.
            let inside = (col..hit.end.1).contains(&c);
            assert_eq!(
                (fill, ink),
                (inside, inside),
                "side={side}, row={row}, col={c}"
            );
        }
    }
    let pointer = |(row, col)| {
        let (x, y) = at(row, col);
        (x + m.cw * 0.25, y + m.rh * 0.5)
    };
    let hit = hits[1];
    app.start_term_selection(side, pointer(hit.start), 1, Modifiers::default());
    app.extend_term_selection(pointer(hit.end));
    app.finish_term_selection();
    assert_eq!(app.bottom.side(), side);
    assert_eq!(app.term_selected_text().as_deref(), Some(word));
}

#[test]
#[ignore = "real split PTYs, native grid, wrapped output and editor resize"]
fn live_spacing_aligns_wrapped_search_glyphs_and_drag_selection_across_both_panes() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer()
        .set_viewport(WIDTH as u32, HEIGHT as u32, 1.)
        .unwrap();
    let mut app = create(&win, tmp.path());
    configure(&mut app, 14, None);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    for cmd in ["splitTerm", "termFind", "leftTerm", "termFind", "rightTerm"] {
        app.cmd(cmd).unwrap();
    }
    measure(&win, &mut app);
    let pair = app.bottom.pair().unwrap();
    let initial = [0, 1].map(|side| {
        wait_prompt(&mut app, side);
        resized(&mut app, side, Metrics::new(14.))
    });
    app.zoom_terminal_font(1.);
    configure(&mut app, 14, Some(WIDE));
    let wide = metrics(&app, 15., WIDE);
    assert_eq!(wide.rh, 31.);
    assert_eq!(wide.cw, Metrics::new(15.).cw + 3.);
    let sizes = [0, 1].map(|side| resized(&mut app, side, wide));
    assert_eq!(app.bottom.pair(), Some(pair));
    let words = ["KERNEL", "RENDER"];
    for side in 0..2 {
        assert!(sizes[side].0 < initial[side].0 && sizes[side].1 < initial[side].1);
        output(&mut app, side, sizes[side], words[side]);
    }
    find(&mut app, words[1]);
    app.cmd("leftTerm").unwrap();
    find(&mut app, words[0]);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("spacing-grid.rgba"))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }
    for side in 0..2 {
        inspect_and_drag(&mut app, raster.pixels(), side, words[side]);
    }
    configure(&mut app, 14, None);
    assert!(!app.bottom.has_selection());
    let normal = metrics(&app, 15., Spacing::default());
    for side in 0..2 {
        let (rows, cols) = resized(&mut app, side, normal);
        assert!(rows > sizes[side].0 && cols > sizes[side].1);
    }
    app.cmd("termToEditor").unwrap();
    measure(&win, &mut app);
    assert_eq!(app.terminal_editor_id(), Some(pair[1]));
    configure(&mut app, 14, Some(WIDE));
    let editor = resized(&mut app, EDITOR_SIDE, wide);
    assert!(editor.0 > sizes[1].0 && editor.1 > sizes[1].1);
    app.kill_term();
}
