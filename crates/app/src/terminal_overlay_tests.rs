//! Search the same two lines in independent real PTYs. Compare the actual
//! Glory pixels with the cell, gutter and overview ruler that own them.
use super::*;
use crate::terminal::{decorations::Status, theme::Overlays};
use history_tests::{wait, wait_prompt};
use std::{fs, io::Write};

const WIDTH: usize = 1600;
const HEIGHT: usize = 1000;

fn configure(app: &mut App, alternate: bool) -> Overlays {
    let (current, other, pass, fail, guide) = if alternate {
        (
            0x8D4B12u32,
            0x245B68u32,
            0x52E7A6u32,
            0xFF637Du32,
            0xAE8DFFu32,
        )
    } else {
        (0x6446A1, 0x304C8B, 0x8BD646, 0xFF9461, 0x67CAFF)
    };
    let hex = |color: u32| format!("#{color:06X}");
    let values = serde_json::json!({
        "workbench.colorCustomizations": {
            "terminal.findMatchBackground": hex(current),
            "terminal.findMatchHighlightBackground": hex(other),
            "terminal.findMatchBorder": "#FAD695",
            "terminal.findMatchHighlightBorder": "#79ADDB",
            "terminalCommandDecoration.successBackground": hex(pass),
            "terminalCommandDecoration.errorBackground": hex(fail),
            "terminalCommandGuide.foreground": hex(guide),
        }
    });
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), values.to_string()).unwrap();
    app.reload_terminal_settings();
    let o = app.bottom.themes.panel.overlays;
    let rgba = |color: u32| (color << 8 | 0xff).to_be_bytes();
    assert_eq!(o.match_bg, rgba(current));
    assert_eq!(o.other_bg, rgba(other));
    assert_eq!(o.match_border, [0xfa, 0xd6, 0x95, 0xff]);
    assert_eq!(o.other_border, [0x79, 0xad, 0xdb, 0xff]);
    assert_eq!(o.passed, rgba(pass));
    assert_eq!(o.failed, rgba(fail));
    assert_eq!(o.guide, rgba(guide));
    o
}

fn output(app: &mut App, side: usize, exit: i32) {
    // The search terms occur only in the file. Windows uses the integrated
    // PowerShell markers. The Unix shell may need explicit OSC boundaries.
    let command = if cfg!(windows) {
        if exit == 0 {
            "Get-Content build.log\r".to_owned()
        } else {
            "Get-Content build.log; & ($env:SystemRoot + '\\System32\\cmd.exe') /d /c 'exit 7'\r"
                .to_owned()
        }
    } else {
        format!(
            "printf '\\033]633;A\\007$ \\033]633;B\\007cat build.log\\n\\033]633;C\\007'; \
             sh -c 'cat build.log; exit {exit}'; printf '\\033]633;D;%s\\007' \"$?\"\r"
        )
    };
    app.bottom
        .at(side)
        .unwrap()
        .write(command.as_bytes())
        .unwrap();
    wait(app, side, "build log and completed command", |f| {
        f.marks.iter().any(|m| m.exit == Some(exit))
            && f.lines
                .iter()
                .flatten()
                .any(|span| span.text.contains("renderer"))
            && (!cfg!(windows)
                || f.marks
                    .last()
                    .is_some_and(|m| m.command.is_some() && m.end.is_none()))
    });
}

fn query(app: &mut App, word: &str) {
    set(app.ui.tools.find.query, word.to_owned());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        app.poll();
        let tab = app.bottom.current().unwrap();
        let (hits, current) = tab.find.highlights(tab.term.revision());
        if hits.len() == 2 && current == Some(1) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "query {word:?}: {hits:?}, current {current:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn painted(image: &[u8], bounds: Rect, rgba: [u8; 4]) -> bool {
    let x = bounds.x.floor() as usize;
    let y = bounds.y.floor() as usize;
    let right = ((bounds.x + bounds.width).ceil() as usize).min(WIDTH);
    let bottom = ((bounds.y + bounds.height).ceil() as usize).min(HEIGHT);
    (y..bottom).any(|row| {
        (x..right).any(|col| {
            let index = 4 * (row * WIDTH + col);
            image[index..index + 4] == rgba
        })
    })
}

fn check_matches(app: &App, image: &[u8], side: usize, expected: Option<usize>, colors: Overlays) {
    let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
    let frame = tab.term.frame();
    let (hits, current) = tab.find.highlights(frame.revision);
    let bounds = app.bottom.bounds[side];
    let m = app.bottom.metrics;
    assert_eq!(current, expected);
    assert_eq!(app.ui.tools.panes[side].painted_theme().0.overlays, colors);
    if expected.is_none() {
        assert!(hits.is_empty());
        assert!(!painted(image, bounds, colors.match_bg));
        assert!(!painted(image, bounds, colors.other_bg));
        return;
    }
    assert_eq!(hits.len(), 2);
    for (index, hit) in hits.iter().enumerate() {
        let (row, col) = hit.start;
        assert_eq!(row, hit.end.0);
        assert!((frame.top..frame.top + frame.lines.len()).contains(&row));
        // module and artifact start at different columns in the same rows.
        assert_eq!(col, if side == 0 { 13 } else { 0 });
        let area = Rect {
            x: bounds.x + 14. + col as f64 * m.cw + 2.,
            y: bounds.y + 6. + (row - frame.top) as f64 * m.rh + 2.,
            width: (hit.end.1 - col) as f64 * m.cw - 4.,
            height: m.rh - 4.,
        };
        let selected = current == Some(index);
        assert_eq!(
            painted(image, area, colors.match_bg),
            selected,
            "current: {side} {hit:?}"
        );
        assert_eq!(
            painted(image, area, colors.other_bg),
            !selected,
            "secondary: {side} {hit:?}"
        );
        let peer_word = Rect {
            x: bounds.x + 14. + (if side == 0 { 0. } else { 13. }) * m.cw + 2.,
            width: 6. * m.cw - 4.,
            ..area
        };
        assert!(!painted(image, peer_word, colors.match_bg));
        assert!(!painted(image, peer_word, colors.other_bg));
    }
}

fn check_marks(app: &App, image: &[u8], colors: Overlays) {
    for (side, status, rgba) in [
        (0, Status::Success, colors.passed),
        (1, Status::Failure, colors.failed),
    ] {
        let pane = app.ui.tools.panes[side];
        let projection = pane.decoration_projection();
        let bounds = app.bottom.bounds[side];
        let rh = app.bottom.metrics.rh;
        let row = projection
            .gutter
            .iter()
            .find(|(_, s)| *s == status)
            .unwrap()
            .0;
        let tick = projection
            .ticks
            .iter()
            .find(|(_, s)| *s == status)
            .unwrap()
            .0;
        let lane = Rect {
            x: bounds.x + bounds.width - 14.,
            y: bounds.y + 6. + tick as f64,
            width: 14.,
            height: projection.tick_height as f64,
        };
        assert!(
            painted(image, lane, rgba),
            "missing {status:?} tick in {lane:?}"
        );
        // The success marker is a filled dot. Failure is an antialiased
        // cross, so the solid ruler tick above verifies its exact color.
        if status == Status::Success {
            let marker = Rect {
                x: bounds.x + 5.,
                y: bounds.y + 6. + row as f64 * rh,
                width: 9.,
                height: rh,
            };
            assert!(painted(image, marker, rgba));
        }
        let guide = Rect {
            x: bounds.x + 1.,
            y: bounds.y + 6. + (row + 1) as f64 * rh,
            width: 3.,
            height: rh,
        };
        assert_eq!(pane.command_guide().is_some(), side == 0);
        assert_eq!(
            painted(image, guide, colors.guide),
            side == 0,
            "guide on pane {side}"
        );
    }
}

#[test]
#[ignore = "renders two real PTYs with independent searches and shell exit statuses"]
fn split_queries_and_command_markers_repaint_in_place_on_a_workspace_theme_change() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("build.log"),
        concat!(
            "artifact 01  module  parser\n",
            "artifact 02  module  renderer\n",
        ),
    )
    .unwrap();
    let win = WindowApp::new();
    win.renderer()
        .set_viewport(WIDTH as u32, HEIGHT as u32, 1.)
        .unwrap();
    let mut app = create(&win, tmp.path());
    let first = configure(&mut app, false);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let host = win.app();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let paint = || {
        settle();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        raster.pixels().to_vec()
    };
    settle();
    app.cmd("splitTerm").unwrap();
    // Open the find strip in both sessions before measuring the live grids.
    // Switching panes can now transfer focus without resizing either PTY.
    for cmd in ["termFind", "leftTerm", "termFind", "rightTerm"] {
        app.cmd(cmd).unwrap();
    }
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    for side in 0..2 {
        wait_prompt(&mut app, side);
        output(&mut app, side, if side == 0 { 0 } else { 7 });
    }
    query(&mut app, "artifact");
    let initial = paint();
    check_matches(&app, &initial, 0, None, first);
    check_matches(&app, &initial, 1, Some(1), first);
    app.cmd("termNext").unwrap();
    check_matches(&app, &paint(), 1, Some(0), first);
    app.cmd("leftTerm").unwrap();
    assert!(app.ui.tools.find.query.get_untracked().is_empty());
    query(&mut app, "module");
    let row = app.ui.tools.panes[0]
        .decoration_projection()
        .gutter
        .iter()
        .find(|(_, status)| *status == Status::Success)
        .unwrap()
        .0;
    let bounds = app.bottom.bounds[0];
    app.hover_terminal_guide(Some((
        0,
        (
            bounds.x + 55.,
            bounds.y + 6. + (row as f64 + 0.5) * app.bottom.metrics.rh,
        ),
    )));
    let before = paint();
    check_matches(&app, &before, 0, Some(1), first);
    check_matches(&app, &before, 1, Some(0), first);
    check_marks(&app, &before, first);

    let changed = configure(&mut app, true);
    let after = paint();
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("overlay-find.rgba"))
            .unwrap()
            .write_all(&after)
            .unwrap();
    }
    assert_eq!(app.ui.tools.find.query.get_untracked(), "module");
    check_matches(&app, &after, 0, Some(1), changed);
    check_matches(&app, &after, 1, Some(0), changed);
    check_marks(&app, &after, changed);
    app.cmd("rightTerm").unwrap();
    assert_eq!(app.ui.tools.find.query.get_untracked(), "artifact");
    app.cmd("termPrev").unwrap();
    check_matches(&app, &paint(), 1, Some(1), changed);
    app.kill_term();
}
