//! Terminal guidance is painted above the PTY, never written to it.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HintHit {
    Suggest,
    Disable,
    Dismiss,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InitialHint {
    pub session: u64,
    pub row: usize,
    pub col: usize,
    pub metrics: Metrics,
    pub scroll_x: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Guidance {
    layout: Cage<Option<HintLayout>>,
    size: Cage<Option<String>>,
}

impl Guidance {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            layout: s.cage(None),
            size: s.cage(None),
        }
    }

    pub(super) fn clear_hint(self) {
        set(self.layout, None);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    rect: Rect,
    label: &'static str,
    font: f64,
    hit: HintHit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HintLayout {
    hint: InitialHint,
    bounds: Rect,
    pieces: [Option<Piece>; 5],
}

fn contains(r: Rect, x: f64, y: f64) -> bool {
    (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
}

fn position(r: Rect) -> Style {
    at(r.x, r.y)
        .width(Length::Px(r.width))
        .height(Length::Px(r.height))
}

// Disallow drawing over a right prompt or other text on the prompt row.
// Span columns and grapheme widths are in cells, not UTF-8 bytes.
fn blank_after(row: &Row, col: usize) -> bool {
    row.spans.iter().all(|s| {
        s.col + s.text.trim_end_matches(' ').width() <= col || s.text.bytes().all(|c| c == b' ')
    })
}

impl HintLayout {
    fn new(hint: InitialHint, grid: LinkView, rows: &[Row]) -> Option<Self> {
        let InitialHint {
            row,
            col,
            metrics: Metrics { cw, rh, font, .. },
            scroll_x,
            width,
            height,
            ..
        } = hint;
        if grid.alternate || col == 0 || col >= grid.cols || !blank_after(rows.get(row)?, col) {
            return None;
        }
        let cursor = 14. + cw * col as f64 - scroll_x;
        let y = 6. + row as f64 * rh;
        let right = (width - 14.).min(14. + grid.cols as f64 * cw - scroll_x);
        let remaining = right - cursor;
        if cursor < 0. || remaining <= 240. || y + rh > height {
            return None;
        }
        let compact = remaining <= 500.;
        let second = compact
            && y + 2. * rh <= height
            && rows.get(row + 1).is_some_and(|r| blank_after(r, 0));
        let x = cursor + cw;
        let bounds = Rect {
            x,
            y,
            width: right - x,
            height: if second { 2. * rh } else { rh },
        };
        let key_height = (rh - 1.).min(18.);
        let key_font = (key_height - 3.).min(11.);
        let ctrl = (key_font * 2.5 + 10.).ceil();
        let space = (key_font * 3.1 + 10.).ceil();
        let suggest = "Show suggestions";
        let prose = ". Start typing to dismiss or ";
        let disable = if compact {
            "Don't show this again"
        } else {
            "don't show this again."
        };
        // The full hint may need smaller lettering at the wide breakpoint.
        // Always preserve a cell after the caret and room for both key caps.
        let mono = if cfg!(windows) { 1126. / 2048. } else { 0.61 };
        let letters = suggest.len()
            + if compact {
                0
            } else {
                prose.len() + disable.len()
            };
        let available = bounds.width - ctrl - space - 24.;
        let font = font.min(18.).min(available / (letters as f64 * mono));
        if font < 6. {
            return None;
        }
        let unit = font * mono;
        let link = |x, y, label: &'static str, hit| {
            Some(Piece {
                rect: Rect {
                    x,
                    y,
                    width: label.len() as f64 * unit + 2.,
                    height: rh,
                },
                label,
                font,
                hit,
            })
        };
        let cap = |x, width, label| {
            Some(Piece {
                rect: Rect {
                    x,
                    y: (rh - key_height) / 2.,
                    width,
                    height: key_height,
                },
                label,
                font: key_font,
                hit: HintHit::Dismiss,
            })
        };
        let keys_x = 10. + suggest.len() as f64 * unit;
        let prose_x = keys_x + ctrl + space + 6.;
        let pieces = [
            link(4., 0., suggest, HintHit::Suggest),
            cap(keys_x, ctrl, "Ctrl"),
            cap(keys_x + ctrl + 3., space, "Space"),
            if compact {
                None
            } else {
                link(prose_x, 0., prose, HintHit::Dismiss)
            },
            if second {
                link(4., rh, disable, HintHit::Disable)
            } else if !compact {
                link(
                    prose_x + prose.len() as f64 * unit,
                    0.,
                    disable,
                    HintHit::Disable,
                )
            } else {
                None
            },
        ];
        Some(Self {
            hint,
            bounds,
            pieces,
        })
    }

    fn hit(self, (x, y): (f64, f64)) -> Option<HintHit> {
        if !contains(self.bounds, x, y) {
            return None;
        }
        let target = self
            .pieces
            .iter()
            .flatten()
            .find(|p| contains(p.rect, x - self.bounds.x, y - self.bounds.y));
        Some(target.map_or(HintHit::Dismiss, |p| p.hit))
    }
}

impl TerminalPane {
    pub(crate) fn set_guidance(self, hint: Option<InitialHint>, size: Option<String>) {
        let layout = hint.and_then(|h| {
            self.rows
                .with_untracked(|rows| HintLayout::new(h, self.link_view(), rows))
        });
        set(self.guidance.layout, layout);
        set(self.guidance.size, size.filter(|s| !s.is_empty()));
    }

    pub(crate) fn initial_hint(self) -> Option<InitialHint> {
        self.guidance.layout.get_untracked().map(|l| l.hint)
    }

    pub(crate) fn size_overlay(self) -> Option<String> {
        self.guidance.size.get_untracked()
    }

    /// Point relative to the outer pane. Layout already accounts for pan.
    pub(crate) fn hint_hit(self, point: (f64, f64)) -> Option<HintHit> {
        self.guidance.layout.get_untracked()?.hit(point)
    }

    pub(super) fn initial_hint_widget(self) -> impl Widget {
        let layout = self.guidance.layout;
        let piece = move |i: usize, class: &'static str| {
            let part = move |l: &Option<HintLayout>| l.as_ref().and_then(|l| l.pieces[i]);
            text()
                .class(
                    layout
                        .map(move |l| if part(l).is_some() { class } else { "hidden" }.to_owned()),
                )
                .selectable(false)
                .content(layout.map(move |l| part(l).map_or(String::new(), |p| p.label.to_owned())))
                .style(layout.map(move |l| {
                    let Some(p) = part(l) else {
                        return Style::new();
                    };
                    let colors = self.theme.get().0.overlays;
                    let style = position(p.rect).font_size(p.font);
                    match i {
                        1 | 2 => style
                            .line_height(p.rect.height - 2.)
                            .color(overlay_color(colors.hint_key))
                            .border_color(overlay_color(colors.initial_hint)),
                        3 => style
                            .line_height(p.rect.height)
                            .color(overlay_color(colors.initial_hint)),
                        _ => style
                            .line_height(p.rect.height)
                            .color(overlay_color(colors.hint_link)),
                    }
                }))
        };
        view()
            .class(layout.map(|l| {
                if l.is_some() {
                    "terminal-initial-hint"
                } else {
                    "hidden"
                }
                .to_owned()
            }))
            .style(layout.map(|l| l.map_or_else(Style::new, |l| position(l.bounds))))
            .fill((
                piece(0, "term-guidance-link terminal-initial-hint-suggest"),
                piece(1, "terminal-initial-hint-key"),
                piece(2, "terminal-initial-hint-key"),
                piece(3, "term-guidance-prose"),
                piece(4, "term-guidance-link terminal-initial-hint-disable"),
            ))
    }

    pub(super) fn size_overlay_widget(self) -> impl Widget {
        let size = self.guidance.size;
        view()
            .class(size.map(|s| {
                if s.is_some() {
                    "term-size-center"
                } else {
                    "hidden"
                }
                .to_owned()
            }))
            .fill(
                view()
                    .class(size.map(|s| {
                        if s.is_some() {
                            "terminal-resize-overlay"
                        } else {
                            "hidden"
                        }
                        .to_owned()
                    }))
                    .style(self.theme.map(|(p, _)| {
                        Style::new()
                            .background(overlay_color(p.overlays.widget_bg))
                            .border_color(overlay_color(p.overlays.widget_border))
                    }))
                    .fill(
                        text()
                            .class("term-size-value")
                            .selectable(false)
                            .style(self.theme.map(|(p, _)| {
                                Style::new().color(overlay_color(p.overlays.widget_fg))
                            }))
                            .content(size.map(|s| s.clone().unwrap_or_default())),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::apace::shell::WindowApp;
    use glory::render::{Query, QueryValue};

    fn span(col: usize, text: &str) -> Span {
        Span {
            col,
            text: text.to_owned(),
            color: String::new(),
            background: String::new(),
            ink: None,
            bold: false,
        }
    }

    fn frame() -> Frame {
        let mut lines = vec![vec![]; 10];
        lines[1].push(span(0, "PS> "));
        Frame {
            lines,
            cols: 120,
            cursor: Some((1, 4)),
            ..Default::default()
        }
    }

    fn hint(width: f64) -> InitialHint {
        InitialHint {
            session: 42,
            row: 1,
            col: 4,
            width,
            height: 220.,
            metrics: Metrics::new(14.),
            scroll_x: 0.,
        }
    }

    fn center(rect: Rect) -> (f64, f64) {
        (rect.x + rect.width / 2., rect.y + rect.height / 2.)
    }

    #[test]
    fn all_targets_follow_the_same_layout_at_both_width_breakpoints() {
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        pane.frame(frame(), true, None);
        let m = hint(0.).metrics;
        let left = 14. + 4. * m.cw;
        for remaining in [240., 241., 500., 501., 840.] {
            let h = hint(left + remaining + 14.);
            pane.set_guidance(Some(h), None);
            if remaining <= 240. {
                assert_eq!(pane.initial_hint(), None);
                assert_eq!(pane.hint_hit((left + 20., 36.)), None);
                continue;
            }
            assert_eq!(pane.initial_hint(), Some(h));
            let layout = pane.guidance.layout.get_untracked().unwrap();
            let b = layout.bounds;
            assert_eq!(b.height, if remaining <= 500. { 40. } else { 20. });
            assert_eq!(pane.hint_hit((b.x + 1., 36.)), Some(HintHit::Dismiss));
            assert_eq!(pane.hint_hit((b.x + 8., 36.)), Some(HintHit::Suggest));
            assert_eq!(pane.hint_hit((b.x - 1., 36.)), None);
            assert_eq!(pane.hint_hit((b.x + b.width, 36.)), None);
            assert_eq!(pane.hint_hit((b.x + 8., b.y + b.height)), None);
            for (i, p) in layout.pieces.into_iter().enumerate() {
                if i == 3 && remaining <= 500. {
                    assert!(p.is_none());
                    continue;
                }
                let r = p.unwrap().rect;
                assert!(r.x + r.width <= b.width && r.y + r.height <= b.height);
                let (x, y) = center(r);
                let expected = match i {
                    0 => HintHit::Suggest,
                    4 => HintHit::Disable,
                    _ => HintHit::Dismiss,
                };
                assert_eq!(pane.hint_hit((b.x + x, b.y + y)), Some(expected));
            }
        }
    }

    #[test]
    fn guidance_anchors_follow_grid_spacing_but_key_and_link_text_do_not_stretch() {
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        pane.frame(
            Frame {
                cols: 240,
                ..frame()
            },
            true,
            None,
        );
        let h = hint(850.);
        pane.set_guidance(Some(h), None);
        let normal = pane.guidance.layout.get_untracked().unwrap();
        for letter_spacing in [-3., 3.] {
            let metrics = Metrics::with_spacing(
                14.,
                crate::terminal_metrics::Spacing {
                    line_height: 1.5,
                    letter_spacing,
                },
            );
            pane.set_metrics(metrics);
            let spaced = InitialHint {
                metrics,
                scroll_x: 12.,
                ..h
            };
            pane.set_guidance(Some(spaced), None);
            let layout = pane.guidance.layout.get_untracked().unwrap();
            let b = layout.bounds;
            assert_eq!(b.x, 14. + 5. * metrics.cw - 12.);
            assert_eq!((b.y, b.height), (6. + metrics.rh, metrics.rh));
            for (piece, plain) in layout.pieces.into_iter().zip(normal.pieces) {
                let (piece, plain) = (piece.unwrap(), plain.unwrap());
                assert_eq!(piece.font, plain.font);
                assert_eq!(piece.rect.width, plain.rect.width);
                let (x, y) = center(piece.rect);
                assert_eq!(pane.hint_hit((b.x + x, b.y + y)), Some(piece.hit));
            }
            // A short pane cannot fit a second compact line anymore.
            pane.set_guidance(
                Some(InitialHint {
                    width: 420.,
                    height: 76.,
                    ..spaced
                }),
                None,
            );
            let compact = pane.guidance.layout.get_untracked().unwrap();
            assert!(compact.pieces[4].is_none());
            assert_eq!(compact.bounds.height, metrics.rh);
        }
    }

    #[test]
    fn occupied_rows_and_out_of_view_prompts_never_get_a_click_target() {
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        let mut f = frame();
        let h = hint(420.);
        let x = 14. + 5. * h.metrics.cw + 8.;
        f.lines[2].push(span(0, "not part of the prompt"));
        pane.frame(f.clone(), true, None);
        pane.set_guidance(Some(h), None);
        assert_eq!(pane.hint_hit((x, 36.)), Some(HintHit::Suggest));
        assert_eq!(pane.hint_hit((x, 56.)), None);
        f.lines[1].push(span(45, "右侧"));
        pane.frame(f, true, None);
        pane.set_guidance(Some(h), None);
        assert_eq!(pane.initial_hint(), None);
        pane.frame(frame(), true, None);
        for invalid in [
            InitialHint { scroll_x: 60., ..h },
            InitialHint { col: 0, ..h },
            InitialHint { col: 120, ..h },
            InitialHint { height: 40., ..h },
            InitialHint { row: 10, ..h },
        ] {
            pane.set_guidance(Some(invalid), Some("100 x 30".into()));
            assert_eq!(pane.initial_hint(), None);
            assert_eq!(pane.size_overlay().as_deref(), Some("100 x 30"));
        }
        pane.set_guidance(Some(InitialHint { height: 52., ..h }), None);
        assert_eq!(pane.hint_hit((x, 56.)), None);
        assert_eq!(pane.size_overlay(), None);
    }

    fn bounds(app: &glory::App, pane: TerminalPane, class: &str) -> Option<Rect> {
        let id = {
            let tree = app.tree();
            let mut stack = vec![pane.grid.get_untracked()?];
            loop {
                let id = stack.pop()?;
                let node = tree.node(id).ok()?;
                if node.descriptor.view().classes.iter().any(|c| c == class) {
                    break id;
                }
                stack.extend_from_slice(&node.children);
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(id), move |r| {
                if let Ok(QueryValue::Bounds(rect)) = r {
                    tx.send(rect).unwrap();
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().ok()
    }

    fn paint(win: &WindowApp) -> Vec<u8> {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        raster.pixels().to_vec()
    }

    #[test]
    fn live_theme_repaints_prose_links_keys_and_badge_without_moving_targets() {
        let win = WindowApp::new();
        win.renderer().set_viewport(900, 240, 1.).unwrap();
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
                .style(at(0., 0.).width(Length::Px(900.)).height(Length::Px(240.)))
                .fill(pane.grid_widget("Terminal", || {})),
        )
        .unwrap();
        pane.set_metrics(Metrics::new(14.));
        pane.frame(frame(), true, None);
        let h = hint(900.);
        pane.set_guidance(Some(h), Some("112 x 10".into()));
        let before = paint(&win);
        let layout = pane.guidance.layout.get_untracked().unwrap();
        let badge = bounds(app, pane, "terminal-resize-overlay").unwrap();
        let palette = Palette {
            overlays: crate::terminal::theme::Overlays {
                initial_hint: [255, 0, 0, 255],
                hint_link: [0, 255, 0, 255],
                hint_key: [0, 0, 255, 255],
                widget_fg: [255, 0, 0, 255],
                widget_bg: [12, 55, 42, 255],
                widget_border: [74, 98, 146, 255],
                ..Default::default()
            },
            ..Default::default()
        };
        pane.set_terminal_theme(palette, true);
        let image = paint(&win);
        assert_eq!(pane.initial_hint(), Some(h));
        assert_eq!(pane.guidance.layout.get_untracked(), Some(layout));
        assert_eq!(pane.size_overlay().as_deref(), Some("112 x 10"));
        assert_eq!(bounds(app, pane, "terminal-resize-overlay"), Some(badge));
        let area_has = |area: Rect, matches: &dyn Fn(&[u8]) -> bool| {
            (area.y as usize..(area.y + area.height) as usize).any(|y| {
                (area.x as usize..(area.x + area.width) as usize).any(|x| {
                    let i = (y * 900 + x) * 4;
                    matches(&image[i..i + 4])
                })
            })
        };
        for (class, channel) in [
            ("terminal-initial-hint-suggest", 1usize),
            ("terminal-initial-hint-disable", 1),
            ("terminal-initial-hint-key", 2),
            ("term-guidance-prose", 0),
            ("term-size-value", 0),
        ] {
            let r = bounds(app, pane, class).unwrap();
            assert!(
                area_has(r, &|p| p[channel] > 145 && p[(channel + 1) % 3] < 75),
                "{class}"
            );
        }
        assert!(area_has(badge, &|p| p == palette.overlays.widget_bg));
        assert!(area_has(badge, &|p| p == palette.overlays.widget_border));
        for part in layout.pieces.into_iter().flatten() {
            let (x, y) = center(part.rect);
            assert_eq!(
                pane.hint_hit((layout.bounds.x + x, layout.bounds.y + y)),
                Some(part.hit)
            );
        }
        pane.set_terminal_theme(Palette::default(), true);
        assert!(before == paint(&win));
    }

    #[test]
    fn split_panes_pan_the_hint_but_center_each_size_label_locally() {
        let win = WindowApp::new();
        win.renderer().set_viewport(900, 240, 1.).unwrap();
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
                    .style(at(0., 0.).width(Length::Px(900.)).height(Length::Px(240.)))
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
        for pane in [a, b] {
            pane.set_metrics(Metrics::new(14.));
            pane.frame(frame(), true, None);
        }
        let plain = paint(&win);
        let left = bounds(app, a, "term-grid").unwrap();
        let right = bounds(app, b, "term-grid").unwrap();
        let h = hint(left.width);
        a.set_guidance(Some(h), None);
        b.set_guidance(None, Some("52 x 10".into()));
        let painted = paint(&win);
        let suggest = bounds(app, a, "terminal-initial-hint-suggest").unwrap();
        let disable = bounds(app, a, "terminal-initial-hint-disable").unwrap();
        let key = bounds(app, a, "terminal-initial-hint-key").unwrap();
        for (r, target) in [
            (suggest, HintHit::Suggest),
            (disable, HintHit::Disable),
            (key, HintHit::Dismiss),
        ] {
            let (x, y) = center(r);
            assert_eq!(a.hint_hit((x - left.x, y - left.y)), Some(target));
        }
        assert!((disable.y - suggest.y - 20.).abs() <= 1.);
        assert!(bounds(app, b, "terminal-initial-hint").is_none());
        assert!(bounds(app, a, "terminal-resize-overlay").is_none());
        let badge = bounds(app, b, "terminal-resize-overlay").unwrap();
        let centered = |r, grid| {
            let (x, y) = center(r);
            let (cx, cy) = center(grid);
            assert!((x - cx).abs() <= 1. && (y - cy).abs() <= 1.);
        };
        centered(badge, right);
        let differs = |rect: Rect| {
            (rect.y as usize..(rect.y + rect.height) as usize).any(|y| {
                let start = (y * 900 + rect.x as usize) * 4;
                let end = start + rect.width as usize * 4;
                plain[start..end] != painted[start..end]
            })
        };
        assert!(differs(suggest) && differs(key) && differs(disable) && differs(badge));
        a.set_horizontal(HorizontalView {
            width: 980.,
            offset: 21.,
            thumb: None,
        });
        a.set_guidance(
            Some(InitialHint { scroll_x: 21., ..h }),
            Some("120 x 10".into()),
        );
        b.set_guidance(None, None);
        paint(&win);
        let panned = bounds(app, a, "terminal-initial-hint-suggest").unwrap();
        assert!((suggest.x - panned.x - 21.).abs() <= 1.);
        centered(bounds(app, a, "terminal-resize-overlay").unwrap(), left);
        assert!(bounds(app, b, "terminal-resize-overlay").is_none());
        let zoom = Metrics::new(21.);
        a.set_metrics(zoom);
        a.set_guidance(
            Some(InitialHint {
                metrics: zoom,
                scroll_x: 21.,
                ..h
            }),
            None,
        );
        paint(&win);
        let enlarged = bounds(app, a, "terminal-initial-hint-suggest").unwrap();
        assert!((enlarged.height - zoom.rh).abs() <= 1.);
        assert!(enlarged.width > panned.width);
        assert_eq!(left, bounds(app, a, "term-grid").unwrap());
    }
}
