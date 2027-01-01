//! Styled terminal runs share the same geometry in the live grid, pinned
//! commands and block cursor. Position the parent at the first occupied cell.
use super::*;
use crate::terminal::colors::{Rendition, UnderlineStyle};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct StyledRun {
    pub typeface: Font,
    pub custom_glyphs: bool,
    pub text: String,
    pub bold: bool,
    pub rendition: Rendition,
    pub metrics: [u64; 3],
    pub cells: usize,
    pub ink: [u8; 4],
}

/// Clip the same shaped run at the edges of a selection. Restarting a
/// dashed underline or text shaping at the cut would move its neighbours.
pub(super) fn row_run(
    run: StyledRun,
    col: usize,
    selection: Option<(usize, usize)>,
    theme: Cage<(Palette, bool)>,
) -> impl Widget {
    let [_, cw, rh] = run.metrics.map(f64::from_bits);
    let width = cw * run.cells as f64;
    let mut root = view().style(
        at(14. + col as f64 * cw, 0.)
            .width(Length::Px(width))
            .height(Length::Px(rh)),
    );
    let Some(range) = selection.filter(|&(a, b)| a < col + run.cells && b > col) else {
        return root.fill(styled_run(run));
    };
    let parts = selection_runs(&run.text, col, range);
    for (n, (start, value)) in parts.into_iter().enumerate() {
        if value.is_empty() {
            continue;
        }
        let offset = (start - col) as f64 * cw;
        let clip = at(offset, 0.)
            .width(Length::Px(value.width() as f64 * cw))
            .height(Length::Px(rh));
        let mut inner = view().style(
            at(-offset, 0.)
                .width(Length::Px(width))
                .height(Length::Px(rh)),
        );
        if n == 1 {
            let run = run.clone();
            inner = inner.fill(
                each(theme.map(move |(palette, _)| {
                    let mut painted = run.clone();
                    if let Some([r, g, b]) = palette.selection_foreground {
                        painted.ink = [r, g, b, 255];
                    }
                    vec![painted]
                }))
                .key(Clone::clone)
                .seed(styled_run),
            );
        } else {
            inner = inner.fill(styled_run(run.clone()));
        }
        root = root.fill(view().class("term-selection-clip").style(clip).fill(inner));
    }
    root
}

fn rule(x: f64, y: f64, width: f64, height: f64, color: Color, strike: bool) -> impl Widget {
    view()
        .class(if strike {
            "term-ansi-strike"
        } else {
            "term-ansi-underline"
        })
        .style(
            at(x, y)
                .width(Length::Px(width))
                .height(Length::Px(height))
                .background(color),
        )
}

pub(super) fn styled_run(run: StyledRun) -> impl Widget {
    let [font, cw, rh] = run.metrics.map(f64::from_bits);
    let width = cw * run.cells as f64;
    let fg = overlay_color(run.ink);
    let spaced = position_clusters(&run.typeface, font, cw);
    let mut root = view()
        .class("term-rendition")
        .style(at(0., 0.).width(Length::Px(width)).height(Length::Px(rh)));
    let class = run_class(spaced, run.bold, run.rendition.italic);
    let base = run.typeface.apply(
        at(0., 0.)
            .height(Length::Px(rh))
            .font_size(font)
            .line_height(rh)
            .color(fg),
        run.bold,
    );
    let glyph = move |x, w, value: String| {
        text()
            .selectable(false)
            .class(class)
            .style(base.clone().left(Length::Px(x)).width(Length::Px(w)))
            .content(value)
    };
    if run.custom_glyphs && powerline_ui::contains(&run.text) {
        // Place every cluster at its actual column. A font substitution
        // before a separator must not displace its leading edge.
        let mut symbols = Vec::new();
        let mut letters = Vec::new();
        for (start, end, s) in spaced_glyphs(&run.text, 0) {
            let x = start as f64 * cw;
            let w = (end - start) as f64 * cw;
            if let Some(ch) = powerline_ui::separator(s) {
                symbols.push(powerline_ui::glyph(ch, x, w, rh, fg));
            } else {
                letters.push(glyph(x, w, s.to_owned()));
            }
        }
        root = root.fill(letters).fill(symbols);
    } else if !spaced {
        root = root.fill(glyph(0., width, run.text));
    } else {
        let glyphs = spaced_glyphs(&run.text, 0)
            .map(|(start, end, s)| {
                glyph(start as f64 * cw, (end - start) as f64 * cw, s.to_owned())
            })
            .collect::<Vec<_>>();
        root = root.fill(glyphs);
    }
    let thickness = (font / 18.).round().clamp(1., 4.);
    if run.rendition.strikeout {
        root = root.fill(rule(
            0.,
            ((rh - thickness) / 2.).round(),
            width,
            thickness,
            fg,
            true,
        ));
    }
    let Some(kind) = run.rendition.underline else {
        return root;
    };
    let ink = run.rendition.underline_color.map(rgb).unwrap_or(fg);
    // Anchor to the bottom of the text, not the row's extra leading.
    let y = ((rh + font) / 2.)
        .floor()
        .min(rh - thickness)
        .max(2. * thickness);
    use UnderlineStyle::*;
    if matches!(kind, Single | Double) {
        root = root.fill(rule(0., y, width, thickness, ink, false));
        if kind == Double {
            root = root.fill(rule(0., y - 2. * thickness, width, thickness, ink, false));
        }
        return root;
    }
    // Keep the pattern continuous through spaces and wide glyphs. Very long
    // fixed-width rows have a bounded node count per patterned run.
    let (dash, period) = match kind {
        Dotted => (1., 2.),
        Dashed => (4., 6.),
        _ => (1., 1.),
    };
    let step = thickness.max((width / (1024. * period)).ceil());
    let count = (width / (period * step)).ceil() as usize;
    let marks = (0..count)
        .map(|i| {
            let x = i as f64 * period * step;
            let dy = if kind == Curly {
                [0., 1., 2., 1.][i % 4] * thickness
            } else {
                0.
            };
            rule(
                x,
                y - dy,
                (dash * step).min(width - x),
                thickness,
                ink,
                false,
            )
        })
        .collect::<Vec<_>>();
    root.fill(marks)
}

#[cfg(test)]
#[path = "terminal_rendition_paint_tests.rs"]
mod tests;
