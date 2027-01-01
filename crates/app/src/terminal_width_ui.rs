//! A fixed-column terminal pans as a single surface inside its measured pane.
//! Both scrollbars live outside that surface, in physical pane coordinates.
use super::*;

pub(super) fn content_style(horizontal: &HorizontalView) -> Style {
    let width = if horizontal.width > 0. {
        Length::Px(horizontal.width)
    } else {
        Length::Percent(100.)
    };
    at(-horizontal.offset, 0.)
        .width(width)
        .height(Length::Percent(100.))
}

impl TerminalPane {
    pub(crate) fn set_horizontal(&self, view: HorizontalView) {
        set(self.horizontal, view);
    }

    #[cfg(test)]
    pub(crate) fn horizontal(&self) -> HorizontalView {
        self.horizontal.get_untracked()
    }

    pub(super) fn content_x(self, bounds: Rect, x: f64) -> Option<f64> {
        let local = x - bounds.x;
        if !(0.0..bounds.width).contains(&local) {
            return None;
        }
        let h = self.horizontal.get_untracked();
        let x = local + h.offset;
        (h.width == 0. || (0.0..h.width).contains(&x)).then_some(x)
    }

    pub(super) fn visible_link_grid(self, bounds: Rect, view: LinkView) -> LinkGrid {
        let h = self.horizontal.get_untracked();
        let Metrics { cw, rh, .. } = self.metrics();
        let rows = view.rows.min(((bounds.height - 12.) / rh).floor() as usize);
        if h.width == 0. {
            let cols = view.cols.min(((bounds.width - 28.) / cw).floor() as usize);
            return LinkGrid {
                rows,
                cols,
                first: 0,
                end: cols,
            };
        }
        // A fixed surface includes 40 px beyond the PTY columns. The first
        // glyph still starts at x=14; a partially clipped cell is clickable
        // but is never used to display the tooltip.
        let cols = view.cols.min(((h.width - 40.) / cw).round() as usize);
        let first = ((h.offset - 14.) / cw).ceil() as usize;
        let end = ((h.offset + bounds.width - 14.) / cw).floor() as usize;
        LinkGrid {
            rows,
            cols,
            first: first.min(cols),
            end: end.min(cols),
        }
    }

    pub(super) fn horizontal_widget(self) -> impl Widget {
        view()
            .class(self.horizontal.map(|h| {
                match h.thumb {
                    Some(bar) if bar.dragging => "term-horizontal-slider dragging",
                    Some(bar) if bar.hovered => "term-horizontal-slider hovered",
                    Some(_) => "term-horizontal-slider",
                    None => "hidden",
                }
                .to_owned()
            }))
            .style(self.horizontal.map(|h| {
                match h.thumb {
                    Some(bar) => Style::new()
                        .left(Length::Px(bar.x))
                        .width(Length::Px(bar.width)),
                    None => Style::new(),
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_metrics::HorizontalThumb;
    use glory::apace::shell::WindowApp;
    use glory::render::{Query, QueryValue};

    fn surface(cols: usize, offset: f64) -> HorizontalView {
        HorizontalView {
            width: 40. + cols as f64 * CW,
            offset,
            thumb: None,
        }
    }

    fn frame() -> Frame {
        Frame {
            cols: 120,
            lines: vec![vec![]; 5],
            top: 4,
            cursor: Some((3, 35)),
            ..Default::default()
        }
    }

    #[test]
    fn hit_testing_clips_the_pane_and_preserves_partial_cells_at_each_edge() {
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        let bounds = Rect {
            x: 61.,
            y: 18.,
            width: 15. * CW,
            height: 12. + 5. * RH,
        };
        pane.frame(frame(), true, None);
        let h = surface(120, 14. + 20.5 * CW);
        pane.set_horizontal(h);
        let hit = |x| {
            pane.link_cell(bounds, (bounds.x + x, bounds.y + 7.))
                .map(|(_, p)| p)
        };
        assert_eq!(hit(0.), Some((4, 20)));
        assert_eq!(hit(0.7 * CW), Some((4, 21)));
        assert_eq!(hit(bounds.width - 0.1), Some((4, 35)));
        assert!(hit(-0.1).is_none() && hit(bounds.width).is_none());
        let range = Hit {
            start: (4, 20),
            end: (4, 36),
        };
        pane.show_link(Some((
            range,
            (4, 35),
            "Ctrl+Click to open · src/main.rs".into(),
        )));
        let tip = pane.hint.get_untracked().unwrap();
        assert!(tip.col >= 21 && tip.col + tip.cells <= 35);
        assert!(tip.row > 0);
        let x = pane.menu_point(bounds).0;
        assert!((x - bounds.x - 14.5 * CW).abs() < 0.01);
        pane.set_horizontal(surface(120, 80. * CW));
        assert_eq!(pane.menu_point(bounds).0, bounds.x);
        pane.set_horizontal(surface(120, 0.));
        assert_eq!(pane.menu_point(bounds).0, bounds.x + bounds.width - 1.);

        // A fixed PTY may also be narrower than the window after a resize.
        let narrow = surface(6, 0.);
        pane.set_horizontal(narrow);
        pane.set_sticky(
            1,
            Some(StickyScroll {
                view: pane.link_view(),
                lines: vec![vec![]],
                truncated: false,
                reveal: (1, 2),
            }),
        );
        assert_eq!(hit(14. + 5.2 * CW), Some((4, 5)));
        assert!(hit(14. + 6.2 * CW).is_none());
        assert!(pane.sticky_at(bounds, (bounds.x + narrow.width - 1., bounds.y + 1.)));
        assert!(!pane.sticky_at(bounds, (bounds.x + narrow.width + 1., bounds.y + 1.)));
        pane.set_horizontal(HorizontalView::default());
        assert!(pane.sticky_at(bounds, (bounds.x + narrow.width + 1., bounds.y + 1.)));
    }

    #[test]
    fn frozen_selection_extends_from_its_original_cell_after_a_pan() {
        let buffer = Buffer::from_ansi(2, 40, 0, b"0123456789abcdef", 0, 1);
        let mut grid = Rect {
            x: 80.,
            y: 16.,
            width: 40. * CW + 40.,
            height: 12. + 2. * RH,
        };
        let start = (grid.x + 14. + CW * 2.1, grid.y + 7.);
        let mut selection = TerminalSelection::new(buffer, grid, start);
        selection.extend((start.0 + CW * 3., start.1));
        assert_eq!(selection.text(), "234");
        grid.x -= CW * 5.;
        selection.set_grid_bounds(grid);
        assert_eq!(selection.text(), "234");
        selection.extend((start.0 + CW * 4., start.1));
        assert_eq!(selection.text(), "23456789a");
    }

    fn rect(app: &glory::App, node: NodeId) -> Rect {
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(node), move |result| {
                if let Ok(QueryValue::Bounds(rect)) = result {
                    tx.send(rect).unwrap();
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    }

    fn node(app: &glory::App, grid: NodeId, class: &str) -> NodeId {
        let tree = app.tree();
        let mut stack = vec![grid];
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().classes.iter().any(|c| c == class) {
                return id;
            }
            stack.extend_from_slice(&node.children);
        }
        panic!("missing {class}")
    }

    fn paint(win: &WindowApp) -> Vec<u8> {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        raster.pixels().to_vec()
    }

    fn pixel(image: &[u8], x: f64, y: f64) -> &[u8] {
        let i = (y as usize * 640 + x as usize) * 4;
        &image[i..i + 4]
    }

    #[test]
    fn split_raster_pans_text_sticky_cursor_and_hits_but_not_scrollbars_or_peer() {
        let win = WindowApp::new();
        win.renderer().set_viewport(640, 180, 1.).unwrap();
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
                    .style(at(0., 0.).width(Length::Px(640.)).height(Length::Px(180.)))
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
        let span = |col| Span {
            col,
            text: "   ".into(),
            color: String::new(),
            background: "#18a693".into(),
            ink: None,
            bold: false,
        };
        let mut f = frame();
        f.lines[1] = vec![span(35), span(79)];
        let range = Hit {
            start: (6, 35),
            end: (6, 38),
        };
        let mut selection = TerminalSelection::with_kind(
            Buffer::from_ansi(5, 120, 0, b"", 4, 1),
            Rect {
                width: surface(120, 0.).width,
                height: 180.,
                ..Rect::default()
            },
            (14. + 35.1 * CW, 6. + 4.5 * RH),
            Kind::Block,
        );
        selection.extend((14. + 38.1 * CW, 6. + 4.5 * RH));
        a.decorated_frame(f, true, Some(&selection), &[range], Some(0), None);
        a.set_sticky(
            5,
            Some(StickyScroll {
                view: a.link_view(),
                lines: vec![vec![span(35)]],
                truncated: false,
                reveal: (2, 3),
            }),
        );
        a.set_scrollbar(Some(crate::terminal_scrollbar::Visual {
            y: 38.,
            width: 14.,
            height: 60.,
            hovered: true,
            dragging: false,
        }));
        a.set_horizontal(surface(120, 0.));
        let before = paint(&win);
        let grid = a.grid.get_untracked().unwrap();
        let bounds = rect(app, grid);
        let vertical = rect(app, node(app, grid, "term-slider"));
        let ime = a.ime.get_untracked().unwrap();
        let original = rect(app, ime);
        let x = bounds.x + 14. + 35.5 * CW;
        let view = HorizontalView {
            thumb: Some(HorizontalThumb {
                x: 73.,
                width: 105.,
                hovered: true,
                dragging: false,
            }),
            ..surface(120, 200.)
        };
        a.set_horizontal(view);
        let after = paint(&win);
        assert_eq!(a.horizontal(), view);
        assert_eq!(b.horizontal(), HorizontalView::default());
        assert_eq!(rect(app, grid), bounds);
        assert_eq!(rect(app, node(app, grid, "term-slider")), vertical);
        let thumb = rect(app, node(app, grid, "term-horizontal-slider"));
        assert!((thumb.x - bounds.x - 73.).abs() <= 1. && (thumb.width - 105.).abs() <= 1.);
        assert!((thumb.y + 10. - bounds.y - bounds.height).abs() <= 1.);
        assert!((rect(app, ime).x + 200. - original.x).abs() <= 1.);
        a.show_link(Some((range, range.start, "Ctrl+Click".into())));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        for class in [
            "term-caret",
            "term-hit",
            "term-selection",
            "term-link-underline",
        ] {
            let left = rect(app, node(app, grid, class)).x;
            assert!((left + 200. - original.x).abs() <= 1., "{class}");
        }
        for row in 0..5 {
            let y = bounds.y + 6. + (row as f64 + 0.5) * RH;
            assert_ne!(
                pixel(&after, x - 200., y),
                pixel(&before, x - 200., y),
                "{row}"
            );
            assert_eq!(pixel(&after, x - 200., y), pixel(&before, x, y), "{row}");
        }
        // The second span would land inside the other pane without clipping.
        let peer = bounds.x + 14. + 79.5 * CW - 200.;
        assert!(peer > bounds.x + bounds.width);
        assert_eq!(pixel(&before, peer, 8. + RH), pixel(&after, peer, 8. + RH));
        assert_ne!(pixel(&before, 95., 175.), pixel(&after, 95., 175.));
    }
}
