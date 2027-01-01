use super::*;
use crate::terminal_metrics::Spacing;
use glory::apace::shell::WindowApp;
use std::{io::Write, path::PathBuf};

const WIDTH: usize = 960;
const HEIGHT: usize = 480;
const GOLD: [u8; 3] = [255, 204, 85];
const BLUE: [u8; 3] = [48, 57, 104];
const SHAPES: &[&str] = &[
    "\u{e0b0}\u{e0b1}\u{e0b2}\u{e0b3}",
    "\u{e0b4}\u{e0b5}\u{e0b6}\u{e0b7}",
    "\u{e0b8}\u{e0b9}\u{e0ba}\u{e0bb}",
    "\u{e0bc}\u{e0bd}\u{e0be}\u{e0bf}",
    "\u{e0c4}\u{e0c5}\u{e0c6}\u{e0c7}",
    "\u{e0d2}\u{e0d4}",
];

fn mount(win: &WindowApp, m: Metrics) -> TerminalPane {
    win.renderer()
        .set_viewport(WIDTH as u32, HEIGHT as u32, 1.)
        .unwrap();
    win.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/terminal.css")
    ));
    let pane = TerminalPane::new(win.app().scope());
    pane.set_metrics(m);
    win.mount(
        view()
            .class("terminal term-pane")
            .style(
                at(0., 0.)
                    .width(Length::Px(WIDTH as f64))
                    .height(Length::Px(HEIGHT as f64)),
            )
            .fill(pane.grid_widget("Terminal", || {})),
    )
    .unwrap();
    pane
}

fn paint(win: &WindowApp) -> Vec<u8> {
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    raster.pixels().to_vec()
}

fn pixel(image: &[u8], x: usize, y: usize) -> &[u8] {
    let pos = (y * WIDTH + x) * 4;
    &image[pos..pos + 3]
}

fn cell(image: &[u8], m: Metrics, row: usize, col: usize) -> Vec<u8> {
    let x = |c: usize| 14 + (c as f64 * m.cw).round() as usize;
    let y = 6 + row * m.rh as usize;
    (y..y + m.rh as usize)
        .flat_map(|j| &image[4 * (WIDTH * j + x(col))..4 * (WIDTH * j + x(col + 1))])
        .copied()
        .collect()
}

#[test]
fn gallery_fills_the_cell_even_across_abutting_prompt_backgrounds_and_sgr_inverse() {
    let win = WindowApp::new();
    // An exact 16-pixel advance makes even a one-pixel seam observable.
    let m = Metrics::with_spacing(
        14. * 2048. / 1126.,
        Spacing {
            letter_spacing: 2.,
            line_height: 1.25,
        },
    );
    assert_eq!(m.cw, 16.);
    let pane = mount(&win, m);
    let mut source = String::from(concat!(
        "\x1b[30;48;2;255;204;85m dev  ",
        "\x1b[38;2;255;204;85;48;2;48;57;104m\u{e0b0}",
        "\x1b[97m  main  \x1b[38;2;255;204;85m\u{e0b2}",
        "\x1b[30;48;2;255;204;85m  rust \x1b[0m\r\n",
        "界e\u{301}\x1b[7;38;2;48;57;104;48;2;255;204;85m\u{e0b0}\x1b[0m  inverse after wide and combining cells\r\n",
        "\x1b[38;2;255;204;85;48;2;48;57;104m\u{e0b0}\u{301}\x1b[0m     combining suffix uses font fallback\r\n",
    ));
    for group in SHAPES {
        let first = group.chars().next().unwrap();
        source.push_str(&format!(
            "\x1b[38;2;255;204;85;48;2;48;57;104m{group}\x1b[0m  U+{:04X}\r\n",
            first as u32
        ));
    }
    let mut frame = Buffer::from_ansi(10, 54, 0, source.as_bytes(), 0, 1).frame(0);
    frame.cursor = None;
    pane.frame(frame, true, None);
    let grid = paint(&win);
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        std::fs::File::create_new(PathBuf::from(folder).join("powerline-types.rgba"))
            .unwrap()
            .write_all(&grid)
            .unwrap();
    }
    for (line, group) in SHAPES.iter().enumerate() {
        for (col, ch) in group.chars().enumerate() {
            assert_eq!(powerline_ui::separator(&ch.to_string()), Some(ch));
            let shape = cell(&grid, m, line + 3, col);
            // Thin and antialiased strokes need not contain any fully
            // opaque foreground pixel, but must displace the background.
            assert!(
                shape.chunks_exact(4).filter(|px| px[0] > 100).count() >= 8,
                "empty U+{:04X}",
                ch as u32
            );
            assert!(shape.chunks_exact(4).any(|px| px[..3] == BLUE));
        }
    }
    let h = m.rh as usize;
    let left = 14 + 6 * 16;
    let right = 14 + 15 * 16;
    // Both triangles must touch their opaque neighbours along the entire
    // flat side. Stay clear of the antialiased diagonal and its endpoints.
    for y in 6 + h / 4..6 + 3 * h / 4 {
        for x in [left - 1, left, left + 1, right + 14, right + 15, right + 16] {
            assert_eq!(pixel(&grid, x, y), GOLD, "seam at {x},{y}");
        }
    }
    for y in [6 + 2, 6 + h - 3] {
        assert_eq!(pixel(&grid, left + 11, y), BLUE);
        assert_eq!(pixel(&grid, right + 4, y), BLUE);
    }
    // These two triangles are on different raster tiles. Antialiasing at
    // the tip may round to adjacent 8-bit values. Check every channel,
    // keeping the solid gold and blue seam checks above exact.
    let inverse = cell(&grid, m, 1, 3);
    let normal = cell(&grid, m, 3, 0);
    assert_eq!(inverse.len(), normal.len());
    for (byte, (a, b)) in inverse.iter().zip(normal).enumerate() {
        assert!(a.abs_diff(b) <= 1, "inverse byte {byte}: {a} vs {b}");
    }
    assert_eq!(powerline_ui::separator("\u{e0b0}\u{301}"), None);
    pane.set_custom_glyphs(false);
    let fallback = paint(&win);
    assert_eq!(cell(&fallback, m, 2, 0), cell(&grid, m, 2, 0));
    assert_ne!(cell(&fallback, m, 3, 0), cell(&grid, m, 3, 0));
    pane.set_custom_glyphs(true);
    assert!(
        paint(&win) == grid,
        "restoring custom glyphs changed the original image"
    );

    // Return to ordinary text spacing and a fractional cell advance.
    // The existing frame should redraw without any additional shell input.
    let small = Metrics::new(19.);
    pane.set_metrics(small);
    let zoomed = paint(&win);
    let x = |col: f64| (14. + small.cw * col) as usize;
    let y = |fraction: f64| (6. + small.rh * fraction) as usize;
    assert_eq!(pixel(&zoomed, x(6.3), y(0.5)), GOLD);
    assert_eq!(pixel(&zoomed, x(6.7), y(0.15)), BLUE);
    assert_eq!(pixel(&zoomed, x(3.3), y(1.5)), GOLD);
    assert_eq!(pixel(&zoomed, x(3.7), y(1.15)), BLUE);
}
