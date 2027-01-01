//! The same row key can survive a PTY-free zoom or a spacing edit.
use super::*;
use crate::terminal_metrics::Spacing;
use glory::apace::shell::WindowApp;

const WIDTH: usize = 800;
const HEIGHT: usize = 220;

fn paint(win: &WindowApp) -> Vec<u8> {
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    raster.pixels().to_vec()
}

fn pixel(img: &[u8], x: usize, y: usize) -> &[u8] {
    let offset = (y * WIDTH + x) * 4;
    &img[offset..offset + 4]
}

#[test]
fn spaced_glyphs_preserve_clusters_and_sparse_columns() {
    let glyphs = spaced_glyphs("  A界e\u{301}  M", 3).collect::<Vec<_>>();
    assert_eq!(
        glyphs,
        [(5, 6, "A"), (6, 8, "界"), (8, 9, "e\u{301}"), (11, 12, "M")]
    );
    assert_eq!(spaced_glyphs("    ", 0).count(), 0);
}

#[test]
fn spaced_fallback_combining_and_selected_glyphs_keep_their_cell_origins() {
    let win = WindowApp::new();
    win.renderer()
        .set_viewport(WIDTH as u32, HEIGHT as u32, 1.)
        .unwrap();
    win.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/terminal.css")
    ));
    let pane = TerminalPane::new(win.app().scope());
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

    let source = format!(
        "\x1b[38;2;0;255;0;48;2;31;45;59mM界e\u{301}  {}\x1b[0m\r\n\x1b[1;38;2;0;255;0mM  M",
        "M".repeat(24)
    );
    let capture = || Buffer::from_ansi(3, 34, 0, source.as_bytes(), 0, 0);
    let mut f = capture().frame(0);
    f.cursor = None;
    let mut p = Palette {
        selection: [79, 38, 12, 255],
        selection_foreground: Some([255, 0, 255]),
        ..Default::default()
    };
    p.overlays.match_bg = [21, 46, 110, 255];
    pane.set_terminal_theme(p, true);
    let hit = [Hit {
        start: (0, 4),
        end: (0, 16),
    }];
    // The workbench projects the ruler after a row-height change. Establish
    // that height before comparing whole images, then change only the advance
    // on the existing rows, without reading a new frame from the PTY.
    pane.set_metrics(Metrics::with_spacing(
        28.,
        Spacing {
            line_height: 1.5,
            letter_spacing: 0.,
        },
    ));
    pane.decorated_frame(f.clone(), true, None, &hit, Some(0), None);
    assert_eq!(pane.decoration_projection().height, 180);
    for gap in [6., -2.] {
        let m = Metrics::with_spacing(
            28.,
            Spacing {
                line_height: 1.5,
                letter_spacing: gap,
            },
        );
        pane.set_metrics(m);
        let img = paint(&win);
        let cell = |col: usize| 14. + m.cw * col as f64;
        let sample = |img: &[u8], col: usize| -> [u8; 4] {
            pixel(img, (cell(col) + m.cw * 0.5) as usize, 11)
                .try_into()
                .unwrap()
        };
        let ink = |img: &[u8], row: usize, col: usize, selected: bool| {
            let y0 = 6 + row * m.rh as usize;
            (y0 + 4..y0 + m.rh as usize - 4).any(|y| {
                (cell(col).ceil() as usize + 1..cell(col + 1).floor() as usize - 1).any(|x| {
                    let c = pixel(img, x, y);
                    if selected {
                        c[0] > 185 && c[2] > 185
                    } else {
                        c[1] > 185
                    }
                })
            })
        };
        assert_eq!(sample(&img, 1), [31, 45, 59, 255]);
        assert_eq!(sample(&img, 2), [31, 45, 59, 255]);
        assert_eq!(sample(&img, 4), p.overlays.match_bg);
        assert_eq!(sample(&img, 29), [31, 45, 59, 255]);
        assert_ne!(sample(&img, 30), [31, 45, 59, 255]);
        for col in [0, 3, 6, 12, 18, 25, 29] {
            assert!(ink(&img, 0, col, false), "gap {gap} missing glyph at {col}");
        }
        for col in [4, 5, 30] {
            assert!(!ink(&img, 0, col, false));
        }
        assert!(ink(&img, 1, 0, false) && ink(&img, 1, 3, false));
        assert!(!ink(&img, 1, 1, false));
        let mut selected = TerminalSelection::with_metrics(
            capture(),
            Rect::default(),
            (cell(6) + 1., 8.),
            Kind::Simple,
            m,
        );
        selected.extend((cell(12) + 1., 8.));
        assert_eq!(selected.text(), "MMMMMM");
        let html = selected.html().unwrap();
        assert!(html.contains("line-height: 60px;"), "{html}");
        assert!(
            html.contains(&format!("letter-spacing: {gap}px;")),
            "{html}"
        );
        pane.decorated_frame(f.clone(), true, Some(&selected), &hit, Some(0), None);
        let active = paint(&win);
        for col in 6..12 {
            assert_eq!(sample(&active, col), p.selection);
            assert!(ink(&active, 0, col, true));
        }
        assert!(ink(&active, 0, 12, false));
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if x + 1 < cell(6).floor() as usize || x > cell(12).ceil() as usize || y > 67 {
                    assert_eq!(
                        pixel(&img, x, y),
                        pixel(&active, x, y),
                        "gap={gap} at {x},{y}"
                    );
                }
            }
        }
        pane.decorated_frame(f.clone(), true, None, &hit, Some(0), None);
        assert!(
            paint(&win) == img,
            "clearing selection changed glyph placement at gap {gap}"
        );
    }
    pane.set_metrics(Metrics::with_spacing(
        28.,
        Spacing {
            line_height: 1.25,
            letter_spacing: 0.,
        },
    ));
    let _ = paint(&win);
    let tree = win.app().tree();
    let mut stack = tree.roots().to_vec();
    let mut long_run = false;
    while let Some(id) = stack.pop() {
        let node = tree.node(id).unwrap();
        stack.extend_from_slice(&node.children);
        if let glory::render::Props::Text(t) = node.descriptor.view().props {
            long_run |= t.content.contains(&"M".repeat(24));
        }
    }
    assert!(long_run, "zero letter spacing must restore run shaping");
}
