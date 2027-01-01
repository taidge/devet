//! Terminal separators are projected from graphemes only at paint time.
use super::*;

#[path = "terminal_powerline_paths.rs"]
mod paths;

pub(super) fn separator(glyph: &str) -> Option<char> {
    let mut chars = glyph.chars();
    let c = chars.next()?;
    (chars.next().is_none()
        && matches!(c, '\u{e0b0}'..='\u{e0bf}' | '\u{e0c4}'..='\u{e0c7}' | '\u{e0d2}' | '\u{e0d4}'))
    .then_some(c)
}

pub(super) fn contains(value: &str) -> bool {
    // All supported code points begin with EE 82/83 in UTF-8. Keep
    // unrelated spans on the existing batched text path.
    value.as_bytes().contains(&0xee)
        && cell_graphemes(value).any(|(_, glyph)| separator(glyph).is_some())
}

pub(super) fn glyph(ch: char, x: f64, width: f64, height: f64, color: Color) -> impl Widget {
    glory::ui::graphic()
        .class("term-powerline")
        .drawing(paths::drawing(ch, width, height, color))
        .style(
            at(x, 0.)
                .display(Display::Block)
                .width(Length::Px(width))
                .height(Length::Px(height)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powerline_edges_follow_fractional_columns_and_reuse_paths_during_output() {
        use crate::terminal_metrics::Spacing;
        use glory::apace::shell::WindowApp;
        let win = WindowApp::new();
        win.renderer().set_viewport(480, 440, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let pane = TerminalPane::new(win.app().scope());
        win.mount(
            view()
                .class("terminal term-pane")
                .style(at(0., 0.).width(Length::Px(480.)).height(Length::Px(440.)))
                .fill(pane.grid_widget("Terminal", || {})),
        )
        .unwrap();
        let mut source = String::from("\x1b]4;1;#ff9922\x07");
        for i in 1..=9 {
            source.push_str(&format!(
                "\x1b[41m{}\x1b[31;44m\u{e0b0}  \u{e0b2}\x1b[41m  \x1b[0m\r\n",
                " ".repeat(i)
            ));
        }
        source.push_str("output");
        let mut f = Buffer::from_ansi(10, 32, 0, source.as_bytes(), 0, 1).frame(0);
        crate::terminal::colors::Settings::default().paint(&mut f);
        f.cursor = None;
        let ids = || {
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let tree = win.app().tree();
            let mut pending = tree.roots().to_vec();
            let mut graphics = Vec::new();
            while let Some(id) = pending.pop() {
                let node = tree.node(id).unwrap();
                if node
                    .descriptor
                    .view()
                    .classes
                    .iter()
                    .any(|s| s == "term-powerline")
                {
                    graphics.push(id);
                }
                pending.extend_from_slice(&node.children);
            }
            graphics
        };
        for (font, letter_spacing) in [(14., 0.), (18., -2.), (22., 3.)] {
            let m = Metrics::with_spacing(
                font,
                Spacing {
                    letter_spacing,
                    line_height: 1.25,
                },
            );
            pane.set_metrics(m);
            pane.frame(f.clone(), true, None);
            let initial = ids();
            assert_eq!(initial.len(), 18);
            let mut raster = glory::apace::Raster::new();
            raster.draw(win.renderer()).unwrap();
            for i in 1..=9 {
                let y = 6 + ((i as f64 - 0.5) * m.rh) as usize;
                for edge in [i, i + 4] {
                    let x = (14. + m.cw * edge as f64).round() as usize;
                    for col in x - 1..=x {
                        let j = (y * 480 + col) * 4;
                        assert_eq!(
                            &raster.pixels()[j..j + 3],
                            &[255, 153, 34],
                            "font {font}, seam at {col},{y}"
                        );
                    }
                }
            }
            for revision in 2..=10 {
                f.revision = revision;
                f.lines[9][0].text = format!("output {revision}");
                pane.frame(f.clone(), true, None);
                assert_eq!(ids(), initial);
            }
        }
    }

    #[test]
    fn only_standalone_powerline_separators_are_replaced() {
        let allowed = "\u{e0b0}\u{e0b1}\u{e0b2}\u{e0b3}\u{e0b4}\u{e0b5}\u{e0b6}\u{e0b7}\u{e0b8}\u{e0b9}\u{e0ba}\u{e0bb}\u{e0bc}\u{e0bd}\u{e0be}\u{e0bf}\u{e0c4}\u{e0c5}\u{e0c6}\u{e0c7}\u{e0d2}\u{e0d4}";
        for ch in '\u{e000}'..='\u{e0ff}' {
            let text = ch.to_string();
            assert_eq!(separator(&text), allowed.contains(ch).then_some(ch));
            assert_eq!(contains(&format!("a界{text} z")), allowed.contains(ch));
            for mark in ['\u{301}', '\u{fe0f}', '\u{200d}', '\u{200b}'] {
                let composed = format!("{ch}{mark}");
                assert_eq!(separator(&composed), None);
                assert!(!contains(&composed));
            }
        }
        for text in ["", "Rust", "─█", "界", "e\u{301}"] {
            assert!(!contains(text));
        }
        let mixed = "\u{e0b0}\u{200b}\u{e0b2}";
        assert!(contains(mixed));
        assert_eq!(selection_runs(mixed, 0, (0, 1))[1], (0, "\u{e0b0}\u{200b}"));
        assert_eq!(
            spaced_glyphs(mixed, 0).collect::<Vec<_>>(),
            [(0, 1, "\u{e0b0}\u{200b}"), (1, 2, "\u{e0b2}"),]
        );
    }
}
