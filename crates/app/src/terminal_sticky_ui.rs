//! The command belongs to the painted viewport. Native terminal input still
//! owns pointer capture, context menus, and wheel events over the overlay.
use super::*;

fn height(sticky: &StickyScroll, metrics: Metrics) -> f64 {
    6. + sticky.lines.len() as f64 * metrics.rh
}

impl TerminalPane {
    pub(crate) fn set_sticky(self, session: u64, sticky: Option<StickyScroll>) {
        let view = self.link_view();
        let sticky = sticky.filter(|s| {
            s.view == view && !view.alternate && !s.lines.is_empty() && s.lines.len() <= view.rows
        });
        if sticky.is_none()
            || self
                .sticky_hover
                .get_untracked()
                .is_some_and(|id| id != session)
        {
            set(self.sticky_hover, None);
        }
        set(self.sticky_data, sticky.map(|s| (session, s)));
    }

    pub(crate) fn set_sticky_colors(self, settings: crate::terminal::colors::Settings) {
        set(self.sticky_colors, settings);
    }

    #[cfg(test)]
    pub(crate) fn sticky(self) -> Option<(u64, StickyScroll)> {
        let (id, mut sticky) = self.sticky_source()?;
        self.sticky_colors.get_untracked().paint_sticky_with(
            &mut sticky,
            self.sticky_hover.get_untracked().is_some(),
            self.theme.get_untracked().0,
        );
        Some((id, sticky))
    }

    pub(crate) fn sticky_source(self) -> Option<(u64, StickyScroll)> {
        self.sticky_data.get_untracked()
    }

    pub(crate) fn sticky_at(self, bounds: Rect, (x, y): (f64, f64)) -> bool {
        self.content_x(bounds, x).is_some()
            && (0.0..bounds.height).contains(&(y - bounds.y))
            && self.sticky_data.with_untracked(|data| {
                data.as_ref()
                    .is_some_and(|(_, s)| y - bounds.y < height(s, self.metrics()))
            })
    }

    pub(crate) fn hover_sticky(self, hover: bool) {
        let hovered = self.sticky_data.with_untracked(|data| {
            data.as_ref()
                .and_then(|(session, _)| hover.then_some(*session))
        });
        set(self.sticky_hover, hovered);
    }

    pub(super) fn sticky_widget(self) -> impl Widget {
        view()
            .class(self.sticky_data.map(move |data| {
                if data.is_none() {
                    "hidden"
                } else if self.sticky_hover.get().is_some() {
                    "term-sticky hovered"
                } else {
                    "term-sticky"
                }
                .to_owned()
            }))
            .name(self.sticky_data.map(|data| {
                match data {
                    Some((_, s)) if s.truncated => "Reveal terminal command (truncated)",
                    Some(_) => "Reveal terminal command",
                    None => "",
                }
                .to_owned()
            }))
            .style(self.sticky_data.map(move |data| {
                let h = data
                    .as_ref()
                    .map_or(0., |(_, s)| height(s, self.metrics.get()));
                let p = self.theme.get().0;
                let bg = if self.sticky_hover.get().is_some() {
                    p.sticky_hover
                } else {
                    p.sticky
                };
                at(0., 0.).height(Length::Px(h)).background(rgb(bg))
            }))
            .fill((
                each(self.sticky_data.map(move |data| {
                    let Some((_, sticky)) = data else {
                        return Vec::new();
                    };
                    // Reuse the exact terminal font and cell painting, without
                    // duplicating cursor, selection, search or mark decorations.
                    let metrics = row_metrics(self.metrics.get());
                    let typeface = self.typeface.get();
                    let custom_glyphs = self.custom_glyphs.get();
                    let mut painted = sticky.clone();
                    self.sticky_colors.get().paint_sticky_with(
                        &mut painted,
                        self.sticky_hover.get().is_some(),
                        self.theme.get().0,
                    );
                    painted
                        .lines
                        .into_iter()
                        .enumerate()
                        .map(|(index, spans)| Row {
                            metrics,
                            typeface: typeface.clone(),
                            custom_glyphs,
                            index,
                            spans,
                            selection: None,
                            hits: vec![],
                            mark: None,
                            flash: false,
                        })
                        .collect()
                }))
                .key(Clone::clone)
                .seed(move |row| terminal_row(row, self.theme)),
                view()
                    .class("term-sticky-edge")
                    .style(self.theme.map(|(p, _)| {
                        p.sticky_border
                            .map_or_else(Style::new, |c| Style::new().background(rgb(c)))
                    })),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::apace::shell::WindowApp;
    use glory::render::{Query, QueryValue};

    fn frame() -> Frame {
        Frame {
            top: 24,
            revision: 8,
            cols: 24,
            lines: vec![vec![]; 10],
            ..Default::default()
        }
    }

    fn command(view: LinkView) -> StickyScroll {
        let span = |col, text: &str| Span {
            col,
            text: text.into(),
            color: "#abedcd".into(),
            background: "#233448".into(),
            ink: None,
            bold: true,
        };
        StickyScroll {
            view,
            lines: vec![vec![span(0, "$ test")], vec![span(3, "界 …")]],
            truncated: true,
            reveal: (12, 15),
        }
    }

    #[test]
    fn sticky_commands_are_bound_to_the_painted_view_and_session() {
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        let f = frame();
        let sticky = command(LinkView::from(&f));
        pane.frame(f.clone(), true, None);
        pane.set_sticky(7, Some(sticky.clone()));
        pane.hover_sticky(true);
        pane.set_sticky(7, Some(sticky.clone()));
        assert_eq!(pane.sticky_hover.get_untracked(), Some(7));
        pane.set_sticky(8, Some(sticky.clone()));
        assert_eq!(pane.sticky_hover.get_untracked(), None);
        assert_eq!(pane.sticky(), Some((8, sticky.clone())));
        for other in [
            Frame {
                top: 25,
                ..f.clone()
            },
            Frame {
                revision: 9,
                ..f.clone()
            },
            Frame {
                cols: 25,
                ..f.clone()
            },
            Frame {
                alternate: true,
                ..f.clone()
            },
        ] {
            pane.frame(f.clone(), true, None);
            pane.set_sticky(8, Some(sticky.clone()));
            pane.hover_sticky(true);
            pane.frame(other, true, None);
            assert!(pane.sticky().is_none());
            pane.set_sticky(8, Some(sticky.clone()));
            assert!(pane.sticky().is_none());
            assert_eq!(pane.sticky_hover.get_untracked(), None);
        }
    }

    fn bounds(app: &glory::App, id: NodeId) -> Rect {
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(id), move |result| {
                if let Ok(QueryValue::Bounds(r)) = result {
                    let _ = tx.send(r);
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    }

    fn nodes(app: &glory::App, root: NodeId, class: &str) -> Vec<NodeId> {
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let tree = app.tree();
        let mut stack = vec![root];
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().classes.iter().any(|c| c == class) {
                found.push(id);
            }
            stack.extend_from_slice(&node.children);
        }
        found
    }

    #[test]
    fn font_only_reload_rekeys_pinned_and_live_rows_without_changing_grid_metrics() {
        let win = WindowApp::new();
        win.renderer().set_viewport(420, 240, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let pane = TerminalPane::new(app.scope());
        win.mount(
            view()
                .class("terminal term-pane")
                .style(at(0., 0.).width(Length::Px(420.)).height(Length::Px(240.)))
                .fill(pane.grid_widget("Terminal", || {})),
        )
        .unwrap();
        let mut f = frame();
        let sticky = command(LinkView::from(&f));
        f.lines[3] = sticky.lines[0].clone();
        f.cursor = Some((3, 3));
        pane.frame(f.clone(), true, None);
        pane.set_sticky(7, Some(sticky));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let grid = pane.grid.get_untracked().unwrap();
        let pinned = nodes(app, grid, "term-sticky")[0];
        let area = bounds(app, grid);
        let anchor = pane.menu_point(area);
        let old = nodes(app, grid, "term-row");
        let weight_only = Font {
            bold: 400,
            ..Font::default()
        };
        pane.set_font(weight_only.clone());
        assert_ne!(nodes(app, grid, "term-row"), old);
        assert_eq!(nodes(app, grid, "term-run").len(), 3);
        assert!(nodes(app, grid, "term-spaced").is_empty());

        // Use the exact same grid dimensions, even for the explicit stack.
        pane.set_font(Font {
            families: vec!["monospace".to_owned()].into(),
            ..weight_only.clone()
        });
        assert_eq!(nodes(app, pinned, "term-spaced").len(), 7);
        assert_eq!(nodes(app, grid, "term-spaced").len(), 12);
        assert_eq!(pane.menu_point(area), anchor);
        assert_eq!(pane.painted_spans(), f.lines);
        pane.set_font(weight_only);
        assert_eq!(nodes(app, pinned, "term-run").len(), 2);
        assert_eq!(nodes(app, grid, "term-run").len(), 3);
        assert!(nodes(app, grid, "term-spaced").is_empty());
    }

    #[test]
    fn custom_glyph_switch_repaints_pinned_live_and_cursor_layers_without_a_new_frame() {
        let win = WindowApp::new();
        win.renderer().set_viewport(420, 240, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let pane = TerminalPane::new(app.scope());
        win.mount(
            view()
                .class("terminal term-pane")
                .style(at(0., 0.).width(Length::Px(420.)).height(Length::Px(240.)))
                .fill(pane.grid_widget("Terminal", || {})),
        )
        .unwrap();
        let mut f = frame();
        let mut sticky = command(LinkView::from(&f));
        sticky.lines[0][0].text = "left\u{e0b0}".into();
        f.lines[3] = sticky.lines[0].clone();
        f.cursor = Some((3, 4));
        f.cursor_style.blinking = true;
        let m = Metrics::with_spacing(
            21.,
            crate::terminal_metrics::Spacing {
                line_height: 1.5,
                letter_spacing: 3.,
            },
        );
        pane.set_metrics(m);
        assert!(pane.custom_glyphs_enabled());
        pane.frame(f.clone(), true, None);
        pane.set_sticky(7, Some(sticky.clone()));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let grid = pane.grid.get_untracked().unwrap();
        let rect = bounds(app, grid);
        let anchor = pane.menu_point(rect);
        for (enabled, count) in [(true, 3), (false, 0), (true, 3)] {
            pane.set_custom_glyphs(enabled);
            let runs = nodes(app, grid, "term-powerline");
            assert_eq!(runs.len(), count);
            assert_eq!(pane.menu_point(rect), anchor);
            assert_eq!(pane.painted_spans(), f.lines);
            assert_eq!(pane.sticky_source(), Some((7, sticky.clone())));
            assert!(pane.sticky_at(rect, (rect.x + 18., rect.y + 10.)));
            if enabled {
                let caret = nodes(app, grid, "term-caret")[0];
                assert_eq!(nodes(app, caret, "term-powerline").len(), 1);
                let pinned = nodes(app, grid, "term-sticky")[0];
                assert_eq!(nodes(app, pinned, "term-powerline").len(), 1);
                pane.set_custom_glyphs(true);
                assert_eq!(nodes(app, grid, "term-powerline"), runs);
            } else {
                assert_eq!(nodes(app, grid, "term-caret-glyph").len(), 1);
            }
        }

        // A right-pointing solid separator covers the cell centre, leaving
        // the top-right corner to the span background or block caret.
        let palette = Palette {
            cursor: [10, 74, 91],
            cursor_accent: [232, 183, 23],
            ..Default::default()
        };
        pane.set_terminal_theme(palette, true);
        let sample = |row: usize| {
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let mut raster = glory::apace::Raster::new();
            raster.draw(win.renderer()).unwrap();
            let pixel = |dx: f64, dy: f64| -> [u8; 3] {
                let x = (rect.x + 14. + (4. + dx) * m.cw) as usize;
                let y = (rect.y + 6. + (row as f64 + dy) * m.rh) as usize;
                let i = (420 * y + x) * 4;
                raster.pixels()[i..i + 3].try_into().unwrap()
            };
            (pixel(0.4, 0.5), pixel(0.8, 0.1))
        };
        let source = ([0xab, 0xed, 0xcd], [0x23, 0x34, 0x48]);
        assert_eq!(sample(0), source);
        assert_eq!(sample(3), (palette.cursor_accent, palette.cursor));
        pane.set_cursor_phase(false);
        assert_eq!(sample(3), source);
        pane.set_cursor_phase(true);
        assert_eq!(sample(3), (palette.cursor_accent, palette.cursor));

        // A combining mark makes the private-use character part of a font
        // glyph. Never replace just its base, even inside a block cursor.
        sticky.lines[0][0].text.push('\u{301}');
        f.lines[3] = sticky.lines[0].clone();
        pane.frame(f, true, None);
        pane.set_sticky(7, Some(sticky));
        assert!(nodes(app, grid, "term-powerline").is_empty());
        assert_eq!(nodes(app, grid, "term-caret-glyph").len(), 1);
    }

    #[test]
    fn mounted_sticky_commands_scale_with_their_own_grid_and_clip_hit_testing() {
        let win = WindowApp::new();
        win.renderer().set_viewport(590, 240, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let a = TerminalPane::new(app.scope());
        let b = TerminalPane::new(app.scope());
        win.mount(
            view().class("terminal").fill(
                view()
                    .class("term-body")
                    .style(at(0., 0.).width(Length::Px(590.)).height(Length::Px(240.)))
                    .fill((
                        view()
                            .class("term-pane paired")
                            .fill(a.grid_widget("Left", || {})),
                        view()
                            .class("term-pane paired")
                            .fill(b.grid_widget("Right", || {})),
                    )),
            ),
        )
        .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let left = a.grid.get_untracked().unwrap();
        let right = b.grid.get_untracked().unwrap();
        let rect = bounds(app, left);
        for (pane, id) in [(a, 7), (b, 9)] {
            pane.frame(frame(), true, None);
            pane.set_sticky(id, Some(command(pane.link_view())));
        }
        let paint = |name: &str| {
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let mut raster = glory::apace::Raster::new();
            raster.draw(win.renderer()).unwrap();
            if let Some(dir) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
                use std::io::Write;
                std::fs::File::create_new(
                    std::path::PathBuf::from(dir).join(format!("{name}.rgba")),
                )
                .unwrap()
                .write_all(raster.pixels())
                .unwrap();
            }
            raster.pixels().to_vec()
        };
        let plain = paint("sticky");
        a.hover_sticky(true);
        let hover = paint("sticky-hover");
        let pixel =
            |r: Rect, y: usize| ((r.y as usize + y) * 590 + (r.x + r.width * 0.7) as usize) * 4;
        let changed = |i| plain[i..i + 4] != hover[i..i + 4];
        assert!(changed(pixel(rect, 12)));
        assert!(!changed(pixel(rect, 90)));
        assert!(!changed(pixel(bounds(app, right), 12)));
        let palette = Palette {
            sticky: [54, 84, 70],
            sticky_hover: [81, 105, 98],
            sticky_border: Some([125, 183, 146]),
            ..Default::default()
        };
        a.set_terminal_theme(palette, true);
        let themed = paint("sticky-themed-hover");
        let surface = pixel(rect, 12);
        let edge = pixel(rect, (6. + 2. * RH) as usize - 1);
        let other = pixel(bounds(app, right), 12);
        assert_eq!(&themed[surface..surface + 3], &palette.sticky_hover);
        assert_eq!(&themed[edge..edge + 3], &[125, 183, 146]);
        assert_eq!(themed[other..other + 4], plain[other..other + 4]);
        a.hover_sticky(false);
        let idle = paint("sticky-themed");
        assert_eq!(&idle[surface..surface + 3], &palette.sticky);
        assert_eq!(idle[edge..edge + 4], themed[edge..edge + 4]);
        a.hover_sticky(true);
        assert_eq!(nodes(app, left, "hovered").len(), 1);
        a.frame(
            Frame {
                revision: 9,
                ..frame()
            },
            false,
            None,
        );
        a.set_sticky(7, Some(command(a.link_view())));
        assert_eq!(nodes(app, left, "hovered").len(), 1);
        assert!(nodes(app, right, "hovered").is_empty());
        for font in [14., 28., 8.] {
            let m = Metrics::new(font);
            a.set_metrics(m);
            let overlay = bounds(app, nodes(app, left, "term-sticky")[0]);
            let h = 6. + 2. * m.rh;
            assert!((overlay.x - rect.x).abs() <= 1. && (overlay.y - rect.y).abs() <= 1.);
            assert!((overlay.width - rect.width).abs() <= 1. && (overlay.height - h).abs() <= 1.);
            let runs = nodes(app, left, "strong");
            assert_eq!(runs.len(), 2);
            let last = runs
                .iter()
                .map(|id| bounds(app, *id))
                .find(|r| r.y > rect.y + 7.)
                .unwrap();
            assert!((last.y - rect.y - 6. - m.rh).abs() <= 1.);
            assert!((last.x - rect.x - 14. - 3. * m.cw).abs() <= 1.);
            assert!((last.width - 4. * m.cw).abs() <= 1.);
            assert!(a.sticky_at(rect, (rect.x, rect.y + h - 0.1)));
            assert!(!a.sticky_at(rect, (rect.x, rect.y + h)));
            assert!(!a.sticky_at(rect, (rect.x + rect.width, rect.y)));
            assert!(!a.sticky_at(rect, (rect.x - 0.1, rect.y)));
            assert!(!a.sticky_at(rect, (rect.x, f64::NAN)));
            let other = bounds(app, nodes(app, right, "term-sticky")[0]);
            assert!((other.height - 6. - 2. * RH).abs() <= 1.);
        }
        // Repaint the same pinned command after a workspace spacing change.
        // The second line starts in column 3, then a wide glyph and a space.
        let m = Metrics::with_spacing(
            14.,
            crate::terminal_metrics::Spacing {
                line_height: 1.5,
                letter_spacing: 3.,
            },
        );
        a.set_metrics(m);
        let h = 6. + 2. * m.rh;
        let overlay = bounds(app, nodes(app, left, "term-sticky")[0]);
        assert!((overlay.height - h).abs() <= 1.);
        assert!(a.sticky_at(rect, (rect.x + 14., rect.y + h - 0.1)));
        assert!(!a.sticky_at(rect, (rect.x + 14., rect.y + h)));
        let mut glyphs = nodes(app, left, "term-spaced")
            .into_iter()
            .map(|id| bounds(app, id))
            .filter(|r| (r.y - rect.y - 6. - m.rh).abs() <= 1.)
            .collect::<Vec<_>>();
        glyphs.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(glyphs.len(), 2);
        for (glyph, col, width) in [(glyphs[0], 3., 2.), (glyphs[1], 6., 1.)] {
            assert!((glyph.x - rect.x - 14. - col * m.cw).abs() <= 1.);
            assert!((glyph.width - width * m.cw).abs() <= 1.);
        }
        assert!(nodes(app, right, "term-spaced").is_empty());
        a.set_sticky(7, None);
        assert!(nodes(app, left, "term-sticky").is_empty());
        assert!(nodes(app, left, "strong").is_empty());
        assert!(!a.sticky_at(rect, (rect.x + 20., rect.y + 7.)));
        assert_eq!(b.sticky().unwrap().0, 9);
    }
}
