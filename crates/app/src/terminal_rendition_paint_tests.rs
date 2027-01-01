use super::*;
use crate::terminal::{CursorShape, colors::Settings};
use crate::terminal_metrics::Spacing;
use glory::apace::shell::WindowApp;
use std::{io::Write, path::PathBuf};

const WIDTH: usize = 960;
const HEIGHT: usize = 420;
const GOLD: [u8; 4] = [254, 179, 49, 255];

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
    let at = (y * WIDTH + x) * 4;
    &image[at..at + 4]
}

#[test]
fn rendition_patterns_have_distinct_pixels_and_do_not_leak_after_reset() {
    let win = WindowApp::new();
    let m = Metrics::new(24.);
    let pane = mount(&win, m);
    let source = concat!(
        "\x1b[38;2;145;208;255mTerminal   /   ANSI text attributes\x1b[0m\r\n",
        "\x1b[58;2;254;179;49;4mSingle      \x1b[0m  regular text\r\n",
        "\x1b[58;2;254;179;49;4:2mDouble      \x1b[0m  \x1b[1mbold\x1b[0m\r\n",
        "\x1b[58;2;254;179;49;4:3mCurly       \x1b[0m  \x1b[3mitalic\x1b[0m\r\n",
        "\x1b[58;2;254;179;49;4:4mDotted      \x1b[0m  \x1b[9mstrikethrough\x1b[0m\r\n",
        "\x1b[58;2;254;179;49;4:5mDashed      \x1b[0m  \x1b[1;3;9mbold italic and strike\x1b[0m\r\n",
        "\x1b[3;4;38;2;94;222;164mRust   fn main()   {   return;   }\x1b[0m\r\n",
        "\x1b[9;38;2;94;222;164mOld API       \x1b[0m  use new API\r\n",
        "\x1b[38;2;230;127;161;4:3mWide   界   e\u{301}   \x1b[0m  after reset\r\n",
        "example 123\r\n\x1b[3mexample 123\x1b[0m"
    );
    let mut f = Buffer::from_ansi(11, 64, 0, source.as_bytes(), 0, 1).frame(0);
    f.cursor = None;
    pane.frame(f, true, None);
    let img = paint(&win);
    if let Some(dir) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        std::fs::File::create_new(PathBuf::from(dir).join("rendition-types.rgba"))
            .unwrap()
            .write_all(&img)
            .unwrap();
    }
    let x0 = 16;
    let x1 = (14. + 12. * m.cw) as usize - 1;
    let pattern = |row: usize| {
        let top = 6 + row * m.rh as usize;
        (top..top + m.rh as usize)
            .map(|y| {
                assert!((x1 + 3..WIDTH - 18).all(|x| pixel(&img, x, y) != GOLD));
                (x0..x1).filter(|&x| pixel(&img, x, y) == GOLD).count()
            })
            .filter(|&n| n > 0)
            .collect::<Vec<_>>()
    };
    let full = x1 - x0;
    assert_eq!(pattern(1), [full]);
    assert_eq!(pattern(2), [full, full]);
    let wave = pattern(3);
    assert_eq!(wave.len(), 3);
    assert_eq!(wave.iter().sum::<usize>(), full);
    let dots = pattern(4);
    let dashes = pattern(5);
    assert_eq!((dots.len(), dashes.len()), (1, 1));
    assert!(dots[0] < dashes[0] && dashes[0] < full);
    let y = 6 + 7 * m.rh as usize + ((m.rh - 1.) / 2.).round() as usize;
    assert!((124..184).all(|x| pixel(&img, x, y) == [94, 222, 164, 255]));
    let shape = |row: usize| {
        let y0 = 6 + row * m.rh as usize;
        (y0..y0 + m.rh as usize)
            .flat_map(|y| (14..156).map(move |x| (x, y)))
            .map(|(x, y)| pixel(&img, x, y)[0])
            .collect::<Vec<_>>()
    };
    let upright = shape(9);
    let italic = shape(10);
    assert!(
        upright
            .iter()
            .zip(italic)
            .filter(|(a, b)| a.abs_diff(*b) > 20)
            .count()
            > 100,
        "italic must affect glyph pixels"
    );
}

#[test]
fn rendition_selection_cursor_and_sticky_commands_follow_metrics_and_palette() {
    let win = WindowApp::new();
    let m = Metrics::with_spacing(
        24.,
        Spacing {
            letter_spacing: 3.,
            line_height: 1.5,
        },
    );
    let pane = mount(&win, m);
    let p = Palette {
        cursor: [0, 40, 100],
        cursor_accent: [255, 0, 255],
        selection: [40, 52, 67, 255],
        selection_foreground: Some([60, 230, 175]),
        ..Default::default()
    };
    pane.set_terminal_theme(p, true);
    let mut b=Buffer::from_ansi(6,48,0,"\x1b[4;58;5;1m界e\u{301}\x1b[0m\r\n\x1b[3;4;9mA      B\x1b[0m\r\n\x1b[4;58;2;254;179;49mC  D".as_bytes(),0,1);
    let mut f = b.frame(0);
    f.cursor = Some((2, 1));
    f.cursor_style.shape = CursorShape::Block;
    let mut sel = TerminalSelection::with_metrics(
        b,
        Rect::default(),
        (14. + m.cw * 2.1, 8. + m.rh),
        Kind::Simple,
        m,
    );
    sel.extend((14. + m.cw * 6.1, 8. + m.rh));
    let hits = [Hit {
        start: (1, 0),
        end: (1, 8),
    }];
    pane.decorated_frame(f.clone(), true, Some(&sel), &hits, Some(0), None);
    pane.set_sticky_colors(Settings {
        minimum_contrast_ratio: 1.,
        ..Default::default()
    });
    pane.set_sticky(
        4,
        Some(StickyScroll {
            view: LinkView::from(&f),
            lines: vec![f.lines[0].clone()],
            truncated: false,
            reveal: (0, 0),
        }),
    );
    let x = |col: f64| (14. + col * m.cw) as usize;
    let y = |row: usize| 6 + row * m.rh as usize + ((m.rh + m.font) / 2.).floor() as usize;
    for rgb in [[103, 241, 193], [247, 127, 149]] {
        let mut palette = p;
        palette.ansi[1] = rgb;
        pane.set_terminal_theme(palette, true);
        let img = paint(&win);
        assert_eq!(&pixel(&img, x(2.5), y(0))[..3], &rgb);
        assert_eq!(pixel(&img, x(3.5), y(1)), [60, 230, 175, 255]);
        assert_eq!(
            pixel(&img, x(3.5), 6 + m.rh as usize + 25),
            [60, 230, 175, 255]
        );
        assert_eq!(pixel(&img, x(1.5), y(2)), GOLD);
        assert_eq!(pixel(&img, x(1.5), y(2) - 10), [0, 40, 100, 255]);
        let bounds = Rect {
            x: 0.,
            y: 0.,
            width: WIDTH as f64,
            height: HEIGHT as f64,
        };
        assert!(pane.sticky_at(bounds, (30., 5. + m.rh)));
        assert!(!pane.sticky_at(bounds, (30., 7. + m.rh)));
        assert_eq!(pane.menu_point(bounds), (14. + m.cw, 6. + 3. * m.rh));
    }
}
