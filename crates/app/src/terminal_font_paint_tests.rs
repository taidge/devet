use super::*;
use crate::terminal_font::Font;
use crate::terminal_font_measure::{installed, measure};
use crate::terminal_metrics::Spacing;
use glory::apace::shell::WindowApp;
use std::{io::Write, path::PathBuf};

const WIDTH: usize = 960;
const HEIGHT: usize = 420;

fn face(name: &str, normal: u16, bold: u16) -> Font {
    let values = serde_json::json!({
        "terminal.integrated.fontFamily": name,
        "terminal.integrated.fontWeight": normal,
        "terminal.integrated.fontWeightBold": bold,
    });
    Font::load(values.as_object().unwrap())
}

fn paint(win: &WindowApp) -> Vec<u8> {
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    raster.pixels().to_vec()
}

fn difference(a: &[u8], b: &[u8], m: Metrics, row: usize) -> usize {
    let y = 6 + row * m.rh as usize;
    let range = 4 * WIDTH * y..4 * WIDTH * (y + m.rh as usize);
    a[range.clone()]
        .chunks_exact(4)
        .zip(b[range].chunks_exact(4))
        .filter(|(p, q)| p[0].abs_diff(q[0]) > 20)
        .count()
}

fn arrow(image: &[u8], m: Metrics) {
    // A two-column ideograph and a base character with a combining mark.
    let top = 6. + m.rh * 2.;
    let pixel = |x: f64, y: f64| {
        let col = (14. + m.cw * (3. + x)) as usize;
        let line = (top + m.rh * y) as usize;
        let offset = 4 * (line * WIDTH + col);
        &image[offset..offset + 3]
    };
    assert_eq!(pixel(0.25, 0.5), [255, 204, 85]);
    assert_eq!(pixel(0.75, 0.15), [48, 57, 104]);
}

#[test]
fn family_and_weight_repaint_only_the_affected_terminal_runs_without_new_output() {
    // These families normally ship with a distinct bold face. Don't rely
    // on an optional user font or compare a platform-specific golden image.
    let mut available = [
        "Consolas",
        "Courier New",
        "DejaVu Sans Mono",
        "Liberation Mono",
        "Menlo",
        "Courier",
    ]
    .into_iter()
    .filter(|name| installed(name));
    let Some(name) = available.next() else {
        eprintln!("No reference monospace family installed for the native weight comparison");
        return;
    };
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
    let original = face(name, 400, 700);
    let spacing = Spacing {
        line_height: 1.25,
        letter_spacing: 2.,
    };
    let m = measure(&original, 24., spacing, 1.);
    pane.set_metrics(m);
    pane.set_font(original.clone());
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
    let text = concat!(
        "\x1b[0mModule 0123456789  lIi  WwmM  {} []\r\n",
        "\x1b[1mModule 0123456789  lIi  WwmM  {} []\x1b[0m\r\n",
        "界e\u{301}\x1b[38;2;255;204;85;48;2;48;57;104m\u{e0b0}\x1b[0m   Grid and Unicode\r\n",
        "\x1b[3mfn render_grid()\x1b[0m  \x1b[4mrow: usize\x1b[0m\r\n",
        "\x1b[1;4mBuild complete\x1b[0m\r\n",
    );
    let mut f = Buffer::from_ansi(7, 52, 0, text.as_bytes(), 0, 1).frame(0);
    f.cursor = None;
    pane.frame(f, true, None);
    let regular = paint(&win);
    arrow(&regular, m);
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        std::fs::File::create_new(PathBuf::from(folder).join("font-weights.rgba"))
            .unwrap()
            .write_all(&regular)
            .unwrap();
    }

    // Use the same cell dimensions for all redraws. A layout change alone
    // would otherwise be enough to satisfy a pixel-difference assertion.
    pane.set_font(face(name, 400, 400));
    let light = paint(&win);
    let changes = |a: &[u8], b: &[u8]| [0, 1, 4].map(|row| difference(a, b, m, row));
    let [plain, strong, decorated] = changes(&regular, &light);
    eprintln!(
        "{name} SGR weight pixel changes: ordinary={plain}, bold={strong}, decorated={decorated}"
    );
    assert_eq!(plain, 0, "changing only SGR weight changed ordinary text");
    assert!(
        strong > 60 && decorated > 30,
        "{name}: {strong}, {decorated}"
    );
    pane.set_font(face(name, 700, 400));
    let heavy = paint(&win);
    let [plain, strong, decorated] = changes(&light, &heavy);
    assert!(plain > 60, "{name}: {plain} changed pixels");
    assert_eq!((strong, decorated), (0, 0));
    if let Some(other) = available.next() {
        pane.set_font(face(other, 400, 700));
        let second = paint(&win);
        assert!(
            difference(&regular, &second, m, 0) > 60,
            "{name} vs {other}"
        );
        arrow(&second, m);
    }
    let fallback = face(&format!("Devet Missing 366C, '{name}'"), 400, 700);
    assert_eq!(measure(&fallback, 24., spacing, 1.), m);
    pane.set_font(fallback);
    let restored = paint(&win);
    assert_eq!(changes(&regular, &restored), [0; 3]);
    arrow(&restored, m);

    let compact = measure(
        &original,
        20.,
        Spacing {
            letter_spacing: -1.,
            line_height: 1.,
        },
        1.,
    );
    pane.set_metrics(compact);
    arrow(&paint(&win), compact);
}
