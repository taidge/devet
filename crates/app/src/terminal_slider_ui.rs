//! Each pane paints its own thumb over the grid. Native input owns the track
//! and drag capture, including the part that overlaps a sticky command.
use super::*;
use crate::terminal_scrollbar::Visual;

impl TerminalPane {
    pub(crate) fn set_scrollbar(&self, visual: Option<Visual>) {
        set(self.slider, visual);
    }

    #[cfg(test)]
    pub(crate) fn scrollbar(&self) -> Option<Visual> {
        self.slider.get_untracked()
    }

    pub(super) fn slider_widget(self) -> impl Widget {
        view()
            .class(self.slider.map(|visual| {
                match visual {
                    Some(v) if v.dragging => "term-slider dragging",
                    Some(v) if v.hovered => "term-slider hovered",
                    Some(_) => "term-slider",
                    None => "hidden",
                }
                .to_owned()
            }))
            .style(self.slider.map(|visual| {
                match visual {
                    Some(v) => Style::new()
                        .top(Length::Px(v.y))
                        .width(Length::Px(v.width))
                        .height(Length::Px(v.height)),
                    None => Style::new(),
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::apace::shell::WindowApp;
    use glory::render::{Query, QueryValue};

    const WIDTH: usize = 720;

    fn mount(win: &WindowApp) -> Tools {
        win.renderer().set_viewport(WIDTH as u32, 520, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css"),
            "\n",
            include_str!("../ui/terminal_find.css"),
            "\n",
            include_str!("../ui/problems.css"),
            "\n",
            include_str!("../ui/jobs.css"),
            include_str!("../ui/test_results.css"),
            "\n",
            include_str!("../ui/console.css")
        ));
        let ui = Ui::new(win.app().scope());
        set(ui.tools.panel_kind, "terminal".into());
        let bus = Bus::for_ui_tests();
        win.mount(
            view().class("workbench").fill((
                ui.tools
                    .editor_groups(&bus, view().class("strip"), win.app().scope().cage(None)),
                ui.tools.panel(&bus, ui.debug),
                ui.tools.find_layer(&bus),
            )),
        )
        .unwrap();
        ui.tools
    }

    fn bounds(app: &glory::App, node: NodeId) -> Rect {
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

    fn thumb(app: &glory::App, grid: NodeId) -> Option<NodeId> {
        let tree = app.tree();
        tree.node(grid)
            .unwrap()
            .children
            .iter()
            .copied()
            .find(|id| {
                tree.node(*id)
                    .unwrap()
                    .descriptor
                    .view()
                    .classes
                    .iter()
                    .any(|c| c == "term-slider")
            })
    }

    fn paint(win: &WindowApp) -> Vec<u8> {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        raster.pixels().to_vec()
    }

    fn pixel(image: &[u8], grid: Rect, right: f64, down: f64) -> &[u8] {
        let x = (grid.x + grid.width - right) as usize;
        let y = (grid.y + down) as usize;
        let at = (y * WIDTH + x) * 4;
        &image[at..at + 4]
    }

    #[test]
    fn split_overlays_paint_above_sticky_and_change_independently() {
        let win = WindowApp::new();
        let tools = mount(&win);
        let app = win.app();
        let [left, right, ..] = tools.panes;
        set(tools.split_focus, Some(0));
        left.frame(
            Frame {
                top: 7,
                cols: 36,
                lines: vec![vec![]; 5],
                ..Default::default()
            },
            true,
            None,
        );
        left.set_sticky(
            1,
            Some(StickyScroll {
                view: left.link_view(),
                lines: vec![vec![]],
                truncated: false,
                reveal: (6, 6),
            }),
        );
        let plain = paint(&win);
        let ids = [left, right].map(|pane| pane.grid.get_untracked().unwrap());
        let [a, b] = ids.map(|id| bounds(app, id));
        assert!(a.width > 100. && b.x >= a.x + a.width - 1.);
        assert!(thumb(app, ids[0]).is_none());
        let bar = Visual {
            y: 2.,
            width: 10.,
            height: 28.,
            hovered: false,
            dragging: false,
        };
        left.set_scrollbar(Some(bar));
        right.set_scrollbar(Some(Visual {
            y: 36.,
            width: 14.,
            ..bar
        }));
        let normal = paint(&win);
        assert_eq!(left.scrollbar(), Some(bar));
        // The first sample lies under the sticky command. Only the right
        // ten pixels should change, regardless of the other pane's width.
        assert_ne!(pixel(&plain, a, 5., 12.), pixel(&normal, a, 5., 12.));
        assert_eq!(pixel(&plain, a, 13., 12.), pixel(&normal, a, 13., 12.));
        assert_ne!(pixel(&plain, b, 12., 46.), pixel(&normal, b, 12., 46.));
        assert_eq!(pixel(&plain, b, 6., 12.), pixel(&normal, b, 6., 12.));
        left.set_scrollbar(Some(Visual {
            hovered: true,
            ..bar
        }));
        let hover = paint(&win);
        left.set_scrollbar(Some(Visual {
            dragging: true,
            hovered: true,
            ..bar
        }));
        let dragged_image = paint(&win);
        assert_ne!(pixel(&normal, a, 5., 12.), pixel(&hover, a, 5., 12.));
        assert_ne!(pixel(&hover, a, 5., 12.), pixel(&dragged_image, a, 5., 12.));
        assert_eq!(
            pixel(&normal, b, 7., 46.),
            pixel(&dragged_image, b, 7., 46.)
        );
        assert_eq!(ids.map(|id| bounds(app, id)), [a, b]);
        left.set_scrollbar(None);
        let cleared = paint(&win);
        assert_eq!(pixel(&plain, a, 5., 12.), pixel(&cleared, a, 5., 12.));
        assert!(thumb(app, ids[0]).is_none() && thumb(app, ids[1]).is_some());
    }

    #[test]
    fn editor_slider_moves_without_resizing_the_pty_or_its_grid() {
        let win = WindowApp::new();
        let tools = mount(&win);
        let app = win.app();
        let pane = tools.panes[2];
        set(tools.panel_open, false);
        set(tools.focus_side, 2);
        set(tools.editor_id, Some(7));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let grid = pane.grid.get_untracked().unwrap();
        let rect = bounds(app, grid);
        assert!(rect.height > 400.);
        for (font, width, y) in [(14., 14., rect.height - 60.), (21., 10., 0.)] {
            let metrics = Metrics::new(font);
            pane.set_metrics(metrics);
            pane.set_scrollbar(Some(Visual {
                y,
                width,
                height: 60.,
                hovered: false,
                dragging: true,
            }));
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let pos = bounds(app, thumb(app, grid).unwrap());
            assert!(
                (pos.x + pos.width - rect.x - rect.width).abs() <= 1.,
                "{pos:?}"
            );
            assert!((pos.y - rect.y - y).abs() <= 1.);
            assert!((pos.width - width).abs() <= 1. && (pos.height - 60.).abs() <= 1.);
            let now = bounds(app, grid);
            assert_eq!(now, rect);
            assert_eq!(metrics.grid(now), metrics.grid(rect));
        }
        set(tools.panel_open, true);
        set(tools.split_focus, Some(1));
        set(tools.side_editor_id, Some(9));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let [left, right, editor, side] = tools
            .panes
            .map(|p| bounds(app, p.grid.get_untracked().unwrap()));
        assert!(editor.height < rect.height && editor.height > left.height);
        assert!(editor.width < rect.width && side.x >= editor.x + editor.width - 1.);
        assert_eq!(editor.height, side.height);
        assert!(left.y >= editor.y + editor.height && right.y == left.y);
        let slider = bounds(app, thumb(app, grid).unwrap());
        assert!((slider.y - editor.y).abs() <= 1.);
        assert!((slider.x + slider.width - editor.x - editor.width).abs() <= 1.);
        for pane in &tools.panes[..2] {
            assert!(thumb(app, pane.grid.get_untracked().unwrap()).is_none());
        }
        tools.panes[3].set_scrollbar(Some(Visual {
            y: 40.,
            width: 14.,
            height: 30.,
            hovered: true,
            dragging: false,
        }));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let side_grid = tools.panes[3].grid.get_untracked().unwrap();
        let other = bounds(app, thumb(app, side_grid).unwrap());
        assert!((other.x + other.width - side.x - side.width).abs() <= 1.);
        assert!((other.y - side.y - 40.).abs() <= 1.);
        assert_eq!(bounds(app, thumb(app, grid).unwrap()), slider);
        let ids = [grid, side_grid].map(|g| thumb(app, g).unwrap());
        for kind in ["problems", "tasks", "console", "", "terminal"] {
            set(tools.panel_kind, kind.to_owned());
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            for (i, g) in [grid, side_grid].into_iter().enumerate() {
                let area = bounds(app, g);
                let track = bounds(app, ids[i]);
                assert_eq!(thumb(app, g), Some(ids[i]));
                assert!(area.height > 0. && track.height > 0., "{kind}: {area:?}");
                assert!((track.x + track.width - area.x - area.width).abs() <= 1.);
                assert!((track.y - area.y - [0., 40.][i]).abs() <= 1.);
                assert!(track.y + track.height <= area.y + area.height + 1.);
            }
        }
        assert_eq!([grid, side_grid].map(|g| bounds(app, g)), [editor, side]);
    }
}
