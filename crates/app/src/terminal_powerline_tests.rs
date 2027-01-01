use super::*;
use history_tests::{wait, wait_prompt};
use std::{fs, io::Write};

const PROMPT: &str = " dev \u{e0b0} main \u{e0b2} pass ";
const QUERY: &str = "dev \u{e0b0} main";
const WIDTH: usize = 1600;

fn settings(app: &mut App, custom: Option<bool>, cyan: &str) {
    let mut settings = serde_json::json!({
        "terminal.integrated.fontSize": 18,
        "terminal.integrated.lineHeight": 1.25,
        "terminal.integrated.letterSpacing": 2,
        "terminal.integrated.minimumContrastRatio": 1,
        "terminal.integrated.resizeDimensionsOverlay.enabled": false,
        "terminal.integrated.stickyScroll.enabled": false,
        "workbench.colorCustomizations": {
            "terminal.ansiBlue": "#354267",
            "terminal.ansiCyan": cyan,
            "terminal.findMatchBackground": "#894F36",
            "terminal.selectionBackground": "#62458B",
            "terminal.selectionForeground": "#FFE689",
        }
    });
    if let Some(value) = custom {
        settings["terminal.integrated.customGlyphs"] = value.into();
    }
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
}

#[test]
#[ignore = "renders a shell's real ANSI Powerline prompt through the native workbench"]
fn live_prompt_retains_text_hits_and_frozen_html_across_glyph_and_palette_changes() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("prompt.ansi"), concat!(
        "\x1b[0;30;46m dev \x1b[36;44m\u{e0b0}\x1b[97m main \x1b[36m\u{e0b2}\x1b[30;46m pass \x1b[0m   Build checks\r\n",
        "\x1b[30;46m src \x1b[36;44m\u{e0b4}\x1b[97m lib  \x1b[36m\u{e0b6}\x1b[30;46m rust \x1b[0m   Finished\r\n",
        "Prompt ready\r\n"
    )).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(WIDTH as u32, 1000, 1.).unwrap();
    let mut app = create(&win, tmp.path());
    settings(&mut app, None, "#65DABC");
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
    // Reading the raw UTF-8 file avoids echoing the separators in the command.
    app.bottom
        .term()
        .unwrap()
        .write(if cfg!(windows) {
            b"[Console]::Write([IO.File]::ReadAllText((Resolve-Path prompt.ansi).Path))\r"
        } else {
            b"cat prompt.ansi\r"
        })
        .unwrap();
    let f = wait(&mut app, 0, "Powerline output", |f| {
        f.lines
            .iter()
            .flatten()
            .any(|s| s.text.contains("Prompt ready"))
            && (!cfg!(windows) || history_tests::input_prompt(f))
    });
    let row = f
        .lines
        .iter()
        .position(|line| {
            line.iter().any(|s| s.text.contains('\u{e0b0}'))
                && line.iter().any(|s| s.text.contains("Build checks"))
        })
        .unwrap();
    let bounds = app.bottom.bounds[0];
    let m = app.bottom.metrics;
    let at = |col: f64, y: f64| {
        (
            bounds.x + 14. + m.cw * col,
            bounds.y + 6. + m.rh * (row as f64 + y),
        )
    };
    let sample = |img: &[u8], col: f64, y: f64| -> [u8; 3] {
        let (x, y) = at(col, y);
        let index = (y as usize * WIDTH + x as usize) * 4;
        img[index..index + 3].try_into().unwrap()
    };
    let check = |img: &[u8], cyan: [u8; 3]| {
        for col in [5.25, 12.75] {
            assert_eq!(sample(img, col, 0.5), cyan);
        }
        for col in [5.75, 12.25] {
            assert_eq!(sample(img, col, 0.15), [0x35, 0x42, 0x67]);
        }
    };
    let initial = paint();
    check(&initial, [0x65, 0xda, 0xbc]);
    settings(&mut app, Some(false), "#65DABC");
    let fallback = paint();
    // The installed font may have its own PUA characters. Compare the
    // whole first separator cell rather than expecting a particular tofu.
    let changed = (1..m.rh as usize - 1).any(|y| {
        (1..m.cw as usize - 1).any(|x| {
            let col = 5. + x as f64 / m.cw;
            let y = y as f64 / m.rh;
            sample(&initial, col, y) != sample(&fallback, col, y)
        })
    });
    assert!(
        changed,
        "disabling custom glyphs did not repaint the terminal"
    );
    settings(&mut app, Some(true), "#65DABC");
    check(&paint(), [0x65, 0xda, 0xbc]);

    set(app.ui.tools.find.query, QUERY.into());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        app.poll();
        let tab = app.bottom.current().unwrap();
        let (hits, current) = tab.find.highlights(tab.term.revision());
        if current == Some(0) && hits.len() == 1 {
            assert_eq!(hits[0].start, (row + f.top, 1));
            assert_eq!(hits[0].end, (row + f.top, 1 + QUERY.chars().count()));
            break;
        }
        assert!(Instant::now() < deadline, "missing cross-separator match");
        thread::sleep(Duration::from_millis(15));
    }
    let highlighted = paint();
    assert_eq!(sample(&highlighted, 5.75, 0.22), [0x89, 0x4f, 0x36]);
    assert_eq!(sample(&highlighted, 5.25, 0.5), [0x65, 0xda, 0xbc]);
    app.start_term_selection(0, at(0.2, 0.5), 1, Modifiers::default());
    app.extend_term_selection(at(PROMPT.chars().count() as f64 + 0.2, 0.5));
    app.finish_term_selection();
    assert_eq!(app.term_selected_text().as_deref(), Some(PROMPT));
    let selection = paint();
    assert_eq!(sample(&selection, 5.25, 0.5), [0xff, 0xe6, 0x89]);
    let html = app.bottom.selection.as_ref().unwrap().html().unwrap();
    assert!(html.contains('\u{e0b0}') && html.contains('\u{e0b2}') && html.contains("#65dabc"));
    settings(&mut app, Some(false), "#89C8FF");
    assert_eq!(app.term_selected_text().as_deref(), Some(PROMPT));
    let (send, recv) = mpsc::channel();
    app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
        send.send((text, html)).unwrap();
        Ok(())
    }));
    app.cmd("termCopySelectionAsHtml").unwrap();
    assert_eq!(recv.try_recv().unwrap(), (PROMPT.to_owned(), Some(html)));
    assert!(app.bottom.clipboard.is_none());
    app.clear_term_selection();
    settings(&mut app, None, "#89C8FF");
    assert_eq!(app.ui.tools.find.query.get_untracked(), QUERY);
    let after = paint();
    assert_eq!(sample(&after, 5.25, 0.5), [0x89, 0xc8, 0xff]);
    assert_eq!(sample(&after, 5.75, 0.22), [0x89, 0x4f, 0x36]);
    assert_eq!(sample(&after, 12.75, 0.5), [0x89, 0xc8, 0xff]);
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("powerline-grid.rgba"))
            .unwrap()
            .write_all(&after)
            .unwrap();
    }
    app.kill_term();
}
