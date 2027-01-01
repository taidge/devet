//! Compare the PTY's actual rendition with the native view and frozen copy.
//! ConPTY may normalize advanced SGR before Alacritty sees the byte stream.
use super::*;
use history_tests::{wait, wait_prompt};
use std::{fs, io::Write};

#[test]
#[ignore = "launches a real shell and checks the Glory raster"]
fn rendition_live_pty_keeps_underline_search_and_frozen_copy_across_theme_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join(".vscode")).unwrap();
    let configure = |app: &mut App, cyan: &str| {
        let settings = serde_json::json!({
            "terminal.integrated.fontSize": 18,
            "terminal.integrated.minimumContrastRatio": 1,
            "terminal.integrated.resizeDimensionsOverlay.enabled":false,
            "terminal.integrated.stickyScroll.enabled":false,
            "workbench.colorCustomizations":{"terminal.ansiCyan":cyan,"terminal.findMatchBackground":"#492857"}
        });
        fs::write(root.join(".vscode/settings.json"), settings.to_string()).unwrap();
        app.reload_terminal_settings();
    };
    fs::write(root.join("style.txt"),concat!(
        "\x1b[36;4mOpen    report\x1b[24m   Base    text\x1b[0m\r\n",
        "\x1b[3mPreview\x1b[23m   \x1b[9mDeprecated\x1b[29m   \x1b[4;58;2;251;174;22mCustom\x1b[0m\r\n",
        "Styles ready\r\n"
    )).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1600, 1000, 1.).unwrap();
    let mut app = create(&win, root);
    configure(&mut app, "#47C3BA");
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let paint = || {
        settle();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        raster.pixels().to_vec()
    };
    app.cmd("showTerminal").unwrap();
    app.cmd("termFind").unwrap();
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    wait_prompt(&mut app, 0);
    app.bottom
        .term()
        .unwrap()
        .write(if cfg!(windows) {
            b"[Console]::Write([IO.File]::ReadAllText((Resolve-Path style.txt).Path))\r"
        } else {
            b"cat style.txt\r"
        })
        .unwrap();
    let f = wait(&mut app, 0, "styled log", |f| {
        f.lines
            .iter()
            .flatten()
            .any(|s| s.text.contains("Styles ready"))
    });
    let row = f
        .lines
        .iter()
        .position(|line| line.iter().any(|s| s.text.contains("Open")))
        .unwrap();
    let attr = |word: &str| {
        f.lines
            .iter()
            .flatten()
            .find(|s| s.text.contains(word))
            .unwrap()
            .rendition()
    };
    assert!(attr("Open").underline.is_some());
    assert!(attr("Base").underline.is_none());
    let advanced = (
        attr("Preview").italic,
        attr("Deprecated").strikeout,
        attr("Custom").underline_color,
    );
    eprintln!("PTY italic, strikeout and custom underline after host processing: {advanced:?}");
    #[cfg(unix)]
    assert_eq!(advanced, (true, true, Some([251, 174, 22])));
    set(app.ui.tools.find.query, "report   Base".into());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    let end = Instant::now() + Duration::from_secs(12);
    loop {
        app.poll();
        let tab = app.bottom.current().unwrap();
        let (hits, current) = tab.find.highlights(tab.term.revision());
        if current == Some(0) && hits.len() == 1 {
            assert_eq!(hits[0].start, (row + f.top, 8));
            assert_eq!(hits[0].end, (row + f.top, 21));
            break;
        }
        assert!(Instant::now() < end, "missing cross-style search result");
        thread::sleep(Duration::from_millis(20));
    }
    let bounds = app.bottom.bounds[0];
    let m = app.bottom.metrics;
    let x = |col: f64| bounds.x + 14. + m.cw * col;
    let top = bounds.y + 6. + m.rh * row as f64;
    let check = |image: &[u8], ink: [u8; 3]| {
        for col in [5., 6., 22., 23.] {
            let col_x = x(col + 0.5) as usize;
            let found = (top as usize..(top + m.rh) as usize).any(|y| {
                let offset = 4 * (y * 1600 + col_x);
                image[offset..offset + 3] == ink
            });
            assert_eq!(found, col < 8., "underline at column {col}");
        }
    };
    check(&paint(), [0x47, 0xc3, 0xba]);
    let pointer = |col: f64| (x(col + 0.1), top + 0.5 * m.rh);
    app.start_term_selection(0, pointer(0.), 1, Modifiers::default());
    app.extend_term_selection(pointer(21.));
    app.finish_term_selection();
    assert_eq!(
        app.term_selected_text().as_deref(),
        Some("Open    report   Base")
    );
    let html = app.bottom.selection.as_ref().unwrap().html().unwrap();
    assert!(html.contains("underline"), "{html}");
    configure(&mut app, "#77E6DB");
    assert_eq!(app.bottom.selection.as_ref().unwrap().html().unwrap(), html);
    app.clear_term_selection();
    let after = paint();
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("rendition-grid.rgba"))
            .unwrap()
            .write_all(&after)
            .unwrap();
    }
    check(&after, [0x77, 0xe6, 0xdb]);
    app.kill_term();
}
