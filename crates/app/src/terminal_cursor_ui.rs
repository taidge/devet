//! A single overlay per grid. Moving or blinking it never changes a row key.
use super::*;
use crate::terminal::CursorShape;
use crate::terminal::colors::Rendition;
use rendition_ui::StyledRun;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Caret {
    point: Point,
    shape: CursorShape,
    cells: u8,
    thickness: u16,
    blink: bool,
    glyph: String,
    bold: bool,
    rendition: Rendition,
}

// Runs have absolute start columns and can have blank gaps between them.
// Only a block needs a second copy of the glyph, in the theme accent color.
fn glyph_at(spans: &[Span], col: usize) -> (&str, bool, Rendition) {
    let end = spans.partition_point(|span| span.col <= col);
    let Some(span) = spans[..end].last() else {
        return Default::default();
    };
    let mut offset = col - span.col;
    if span.text.is_ascii() {
        return span
            .text
            .get(offset..offset + 1)
            .map(|glyph| (glyph, span.bold, span.rendition()))
            .unwrap_or_default();
    }
    for (_, glyph) in cell_graphemes(&span.text) {
        let width = glyph.width();
        if offset < width {
            return (glyph, span.bold, span.rendition());
        }
        offset -= width;
    }
    Default::default()
}

impl Caret {
    fn decorated(&self, custom_glyphs: bool) -> bool {
        self.rendition.italic
            || self.rendition.strikeout
            || self.rendition.underline.is_some()
            || (custom_glyphs && powerline_ui::separator(&self.glyph).is_some())
    }

    fn styled_run(
        &self,
        metrics: Metrics,
        typeface: Font,
        palette: Palette,
        custom_glyphs: bool,
    ) -> StyledRun {
        let [r, g, b] = palette.cursor_accent;
        StyledRun {
            text: self.glyph.clone(),
            bold: self.bold,
            typeface,
            custom_glyphs,
            rendition: self.rendition,
            metrics: row_metrics(metrics),
            cells: usize::from(self.cells),
            ink: [r, g, b, 255],
        }
    }

    fn visible(&self, phase: bool) -> bool {
        !self.blink || phase
    }

    fn style(&self, metrics: Metrics) -> Style {
        let (row, col) = self.point;
        let x = 14. + metrics.cw * col as f64;
        let y = 6. + metrics.rh * row as f64;
        let width = metrics.cw * f64::from(self.cells);
        let thickness = f64::from(self.thickness.max(1));
        let (w, h) = match self.shape {
            CursorShape::Line => (thickness.min(metrics.cw), metrics.rh),
            CursorShape::Underline => (width, thickness.min(metrics.rh)),
            _ => (width, metrics.rh),
        };
        at(x, y + metrics.rh - h)
            .width(Length::Px(w))
            .height(Length::Px(h))
    }
}

impl TerminalPane {
    pub(super) fn update_cursor(self, frame: &Frame, focused: bool) {
        let point = frame.cursor.filter(|&(row, col)| {
            frame.scrollback == 0 && row < frame.lines.len() && col < frame.cols
        });
        // IME and completion anchors must not follow the blink phase.
        set(self.ime_cell, point.unwrap_or_default());
        let style = frame.cursor_style;
        let shape = if focused { style.shape } else { style.inactive };
        let cursor = point
            .filter(|_| shape != CursorShape::Hidden)
            .map(|(row, col)| {
                let (glyph, bold, rendition) = if shape == CursorShape::Block {
                    glyph_at(&frame.lines[row], col)
                } else {
                    Default::default()
                };
                Caret {
                    point: (row, col),
                    shape,
                    cells: if frame.cursor_cells == 2 && col + 1 < frame.cols {
                        2
                    } else {
                        1
                    },
                    thickness: style.width,
                    blink: focused && style.blinking,
                    glyph: glyph.to_owned(),
                    bold,
                    rendition,
                }
            });
        set(self.cursor, cursor);
    }

    pub(crate) fn set_cursor_phase(&self, visible: bool) {
        set(self.cursor_phase, visible);
    }

    #[cfg(test)]
    pub(crate) fn painted_cursor(&self) -> Option<(usize, usize, CursorShape)> {
        self.cursor.with_untracked(|cursor| {
            let caret = cursor.as_ref()?;
            caret.visible(self.cursor_phase.get_untracked()).then_some((
                caret.point.0,
                caret.point.1,
                caret.shape,
            ))
        })
    }

    pub(super) fn cursor_widget(self) -> impl Widget {
        // Blink and position affect only the parent. Recreate styled content
        // when the glyph, cell metrics or accent actually changes.
        let decorated = self.cursor.map(move |cursor| {
            let custom_glyphs = self.custom_glyphs.get();
            cursor
                .as_ref()
                .filter(|caret| caret.decorated(custom_glyphs))
                .map(|caret| {
                    caret.styled_run(
                        self.metrics.get(),
                        self.typeface.get(),
                        self.theme.get().0,
                        custom_glyphs,
                    )
                })
                .into_iter()
                .collect::<Vec<_>>()
        });
        view()
            .class(self.cursor.map(move |cursor| {
                match cursor {
                    Some(c) if c.visible(self.cursor_phase.get()) => match c.shape {
                        CursorShape::Block => "term-caret block",
                        CursorShape::Line => "term-caret beam",
                        CursorShape::Underline => "term-caret underline",
                        CursorShape::Outline => "term-caret hollow",
                        CursorShape::Hidden => "hidden",
                    },
                    _ => "hidden",
                }
                .to_owned()
            }))
            .style(self.cursor.map(move |cursor| {
                let Some(c) = cursor else { return Style::new() };
                let style = c.style(self.metrics.get());
                let ink = rgb(self.theme.get().0.cursor);
                if c.shape == CursorShape::Outline {
                    style.border_color(ink)
                } else {
                    style.background(ink)
                }
            }))
            .fill((
                text()
                    .selectable(false)
                    .class(self.cursor.map(move |cursor| {
                        if !decorated.with(Vec::is_empty) {
                            "hidden"
                        } else if cursor.as_ref().is_some_and(|c| c.bold) {
                            "term-caret-glyph strong"
                        } else {
                            "term-caret-glyph"
                        }
                        .to_owned()
                    }))
                    .style(self.metrics.map(move |m| {
                        let bold = self
                            .cursor
                            .with(|cursor| cursor.as_ref().is_some_and(|c| c.bold));
                        let style = at(0., 0.)
                            .height(Length::Px(m.rh))
                            .font_size(m.font)
                            .line_height(m.rh)
                            .color(rgb(self.theme.get().0.cursor_accent));
                        self.typeface.with(|font| font.apply(style, bold))
                    }))
                    .content(self.cursor.map(move |cursor| {
                        cursor
                            .as_ref()
                            .filter(|_| decorated.with(Vec::is_empty))
                            .map(|c| c.glyph.clone())
                            .unwrap_or_default()
                    })),
                each(decorated)
                    .key(Clone::clone)
                    .seed(rendition_ui::styled_run),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::CursorStyle;
    use glory::apace::shell::WindowApp;

    fn span(col: usize, text: &str) -> Span {
        Span {
            col,
            text: text.into(),
            color: "#e99653".into(),
            background: "#283343".into(),
            ink: None,
            bold: true,
        }
    }

    fn frame(shape: CursorShape) -> Frame {
        Frame {
            cols: 20,
            lines: vec![vec![], vec![], vec![]],
            cursor: Some((1, 2)),
            cursor_style: CursorStyle {
                shape,
                width: 2,
                blinking: true,
                ..Default::default()
            },
            cursor_cells: 1,
            ..Default::default()
        }
    }

    #[test]
    fn block_uses_a_whole_grapheme_and_skips_gaps_between_spans() {
        let spans = [span(1, "ae\u{301}界"), span(9, "AB")];
        for (col, expected) in [
            (0, ""),
            (2, "e\u{301}"),
            (3, "界"),
            (4, "界"),
            (6, ""),
            (10, "B"),
            (11, ""),
        ] {
            assert_eq!(glyph_at(&spans, col).0, expected);
        }
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        let mut data = frame(CursorShape::Block);
        data.lines[1] = spans.to_vec();
        pane.frame(data.clone(), true, None);
        let block = pane.cursor.get_untracked().unwrap();
        assert!(block.bold && block.glyph == "e\u{301}");
        data.cursor = Some((1, 3));
        data.cursor_cells = 2;
        pane.frame(data.clone(), true, None);
        let block = pane.cursor.get_untracked().unwrap();
        assert!(block.cells == 2 && block.glyph == "界");
        data.cursor = Some((1, 19));
        pane.frame(data.clone(), true, None);
        assert_eq!(pane.cursor.get_untracked().unwrap().cells, 1);
        data.cursor = None;
        pane.frame(data, false, None);
        assert!(pane.painted_cursor().is_none());
    }

    #[test]
    fn focus_and_phase_are_pane_local_and_do_not_move_the_ime_anchor() {
        let app = glory::App::memory();
        let a = TerminalPane::new(app.scope());
        let b = TerminalPane::new(app.scope());
        let mut f = frame(CursorShape::Line);
        a.frame(f.clone(), true, None);
        b.frame(f.clone(), false, None);
        let anchor = a.menu_point(Rect::default());
        assert_eq!(a.painted_cursor(), Some((1, 2, CursorShape::Line)));
        a.set_cursor_phase(false);
        assert_eq!(a.painted_cursor(), None);
        assert_eq!(a.menu_point(Rect::default()), anchor);
        assert_eq!(b.painted_cursor(), Some((1, 2, CursorShape::Outline)));
        for inactive in [
            CursorShape::Block,
            CursorShape::Line,
            CursorShape::Underline,
        ] {
            f.cursor_style.inactive = inactive;
            a.frame(f.clone(), false, None);
            assert_eq!(a.painted_cursor(), Some((1, 2, inactive)));
        }
        f.cursor_style.inactive = CursorShape::Hidden;
        a.frame(f.clone(), false, None);
        assert_eq!(a.painted_cursor(), None);
        f.cursor_style.blinking = false;
        a.frame(f.clone(), true, None);
        assert_eq!(a.painted_cursor(), Some((1, 2, CursorShape::Line)));
        f.scrollback = 1;
        a.frame(f, true, None);
        assert_eq!(a.painted_cursor(), None);
    }

    fn mount(win: &WindowApp) -> TerminalPane {
        win.renderer().set_viewport(360, 140, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let pane = TerminalPane::new(win.app().scope());
        win.mount(
            view()
                .class("terminal term-pane")
                .style(at(0., 0.).width(Length::Px(360.)).height(Length::Px(140.)))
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
        let i = (y * 360 + x) * 4;
        &image[i..i + 4]
    }

    fn row_ids(win: &WindowApp) -> Vec<NodeId> {
        let tree = win.app().tree();
        let mut pending = tree.roots().to_vec();
        let mut ids = Vec::new();
        while let Some(id) = pending.pop() {
            let node = tree.node(id).unwrap();
            if node
                .descriptor
                .view()
                .classes
                .iter()
                .any(|c| c == "term-row")
            {
                ids.push(id);
            }
            pending.extend_from_slice(&node.children);
        }
        ids
    }

    #[test]
    fn selection_uses_absolute_columns_and_keeps_graphemes_whole() {
        let line = "  界e\u{301}Z";
        assert_eq!(
            selection_runs(line, 2, (4, 7)),
            [(2, "  "), (4, "界e\u{301}"), (7, "Z")]
        );
        assert_eq!(selection_runs(line, 2, (5, 6))[1], (4, "界"));
        assert_eq!(selection_runs(line, 2, (0, 2))[2], (2, line));
        assert_eq!(selection_runs(line, 2, (8, 12))[0], (2, line));
    }

    #[test]
    fn search_paint_tests_keep_glyphs_over_opaque_matches_and_selection() {
        let win = WindowApp::new();
        let pane = mount(&win);
        let m = Metrics::new(28.);
        pane.set_metrics(m);
        let mut buffer = Buffer::from_ansi(
            3,
            20,
            0,
            "\x1b[38;2;0;255;0;48;2;44;55;66mMMMMM\x1b[0m\r\n界  Z".as_bytes(),
            0,
            0,
        );
        let mut f = buffer.frame(0);
        f.cursor = None;
        let hits = [
            Hit {
                start: (0, 1),
                end: (0, 4),
            },
            Hit {
                start: (0, 5),
                end: (1, 3),
            },
        ];
        let mut p = Palette {
            selection: [75, 13, 36, 255],
            selection_foreground: Some([255, 0, 255]),
            ..Default::default()
        };
        p.overlays.match_bg = [5, 30, 137, 255];
        p.overlays.other_bg = [157, 23, 11, 255];
        pane.set_terminal_theme(p, true);
        pane.decorated_frame(f.clone(), true, None, &hits, Some(0), None);
        let img = paint(&win);
        let ids = row_ids(&win);
        let sample = |img: &[u8], col: usize, row: usize| -> [u8; 4] {
            let x = (14. + (col as f64 + 0.5) * m.cw) as usize;
            pixel(img, x, 10 + row * m.rh as usize).try_into().unwrap()
        };
        assert_eq!(sample(&img, 0, 0), [44, 55, 66, 255]);
        assert_eq!(sample(&img, 2, 0), p.overlays.match_bg);
        assert!((12..42).any(|y| (32..73).any(|x| pixel(&img, x, y)[1] > 195)));
        for (col, row) in [(5, 0), (19, 0), (0, 1), (1, 1), (2, 1)] {
            assert_eq!(sample(&img, col, row), p.overlays.other_bg);
        }
        assert_ne!(sample(&img, 3, 1), p.overlays.other_bg);
        p.overlays.match_bg = [0; 4];
        pane.set_terminal_theme(p, true);
        let clear = paint(&win);
        assert_eq!(sample(&clear, 2, 0), [44, 55, 66, 255]);
        assert_eq!(row_ids(&win), ids);

        let mut selected = TerminalSelection::with_metrics(
            buffer,
            Rect::default(),
            (14. + 2.1 * m.cw, 8.),
            Kind::Simple,
            m,
        );
        selected.extend((14. + 4.1 * m.cw, 8.));
        assert_eq!(selected.range(0), Some((2, 4)));
        p.overlays.match_bg = [5, 30, 137, 255];
        pane.set_terminal_theme(p, true);
        pane.decorated_frame(f, true, Some(&selected), &hits, Some(0), None);
        let img = paint(&win);
        assert_eq!(sample(&img, 1, 0), p.overlays.match_bg);
        assert_eq!(sample(&img, 2, 0), p.selection);
        assert!((12..42).any(|y| (46..74).any(|x| {
            let c = pixel(&img, x, y);
            c[0] > 195 && c[2] > 195
        })));
    }

    #[test]
    fn theme_updates_selected_glyphs_and_cursor_without_remounting_rows() {
        let win = WindowApp::new();
        let pane = mount(&win);
        let m = Metrics::new(28.);
        pane.set_metrics(m);
        let palette = Palette {
            background: [12, 48, 50],
            selection: [21, 30, 64, 255],
            inactive_selection: [48, 21, 72, 255],
            selection_foreground: Some([0, 255, 0]),
            cursor: [21, 15, 47],
            cursor_accent: [0, 255, 0],
            ..Default::default()
        };
        pane.set_terminal_theme(palette, true);
        let mut selected = TerminalSelection::with_metrics(
            Buffer::from_ansi(3, 20, 0, b"  M   ", 0, 0),
            Rect::default(),
            (14. + 1.1 * m.cw, 8.),
            Kind::Simple,
            m,
        );
        selected.extend((14. + 4.1 * m.cw, 8.));
        assert_eq!(selected.range(0), Some((1, 4)));
        let mut f = frame(CursorShape::Block);
        f.lines[0] = vec![span(0, "  M "), span(4, "  ")];
        f.lines[1].push(span(2, "M"));
        pane.frame(f, true, Some(&selected));
        let active = paint(&win);
        let ids = row_ids(&win);
        assert_eq!(pixel(&active, 150, 24), &[12, 48, 50, 255]);
        assert_eq!(pixel(&active, 21, 24), &[40, 51, 67, 255]);
        assert_eq!(pixel(&active, 36, 24), &palette.selection);
        assert_eq!(pixel(&active, 68, 24), &palette.selection);
        assert_eq!(pixel(&active, 83, 24), &[40, 51, 67, 255]);
        let green_glyph = |image: &[u8], y0: usize| {
            (y0..y0 + 40).any(|y| (46..59).any(|x| pixel(image, x, y)[1] > 195))
        };
        assert!(green_glyph(&active, 6) && green_glyph(&active, 46));
        let revised = Palette {
            selection_foreground: None,
            cursor_accent: [255, 0, 0],
            ..palette
        };
        pane.set_terminal_theme(revised, false);
        let inactive = paint(&win);
        assert_eq!(pane.painted_theme(), (revised, false));
        assert_eq!(pixel(&inactive, 36, 24), &palette.inactive_selection);
        assert!(!green_glyph(&inactive, 6) && !green_glyph(&inactive, 46));
        assert_eq!(row_ids(&win), ids);
    }

    #[test]
    fn spaced_wide_cursor_keeps_the_ime_origin_through_blink_and_reflow() {
        let win = WindowApp::new();
        let pane = mount(&win);
        let mut f = frame(CursorShape::Block);
        f.cursor = Some((2, 9));
        f.cursor_cells = 2;
        pane.frame(f, true, None);
        for letter_spacing in [-2., 3.] {
            let m = Metrics::with_spacing(
                14.,
                crate::terminal_metrics::Spacing {
                    line_height: 1.5,
                    letter_spacing,
                },
            );
            pane.set_metrics(m);
            pane.set_cursor_phase(true);
            let on = paint(&win);
            let x = 14. + 9. * m.cw;
            let y = 6. + 2. * m.rh;
            let anchor = (x, y + m.rh);
            assert_eq!(pane.menu_point(Rect::default()), anchor);
            pane.set_cursor_phase(false);
            let off = paint(&win);
            assert_eq!(pane.menu_point(Rect::default()), anchor);
            let changed = |col: f64, row: f64| {
                let px = (x + col * m.cw) as usize;
                let py = (y + row * m.rh) as usize;
                pixel(&on, px, py) != pixel(&off, px, py)
            };
            assert!(changed(0.25, 0.1) && changed(1.75, 0.9));
            assert!(!changed(-0.5, 0.5) && !changed(2.5, 0.5));
            assert!(!changed(1., -0.1) && !changed(1., 1.1));
        }
    }

    #[test]
    fn raster_shapes_clamp_thickness_and_blink_without_remounting_rows() {
        let win = WindowApp::new();
        let pane = mount(&win);
        pane.set_metrics(Metrics::new(28.));
        // Top-left of the test cell is (44.79, 46), width 15.39, height 40.
        let mut f = frame(CursorShape::Block);
        pane.frame(f.clone(), true, None);
        let block = paint(&win);
        let ids = row_ids(&win);
        assert_eq!(ids.len(), 3);
        pane.set_cursor_phase(false);
        let off = paint(&win);
        assert_ne!(pixel(&off, 52, 65), pixel(&block, 52, 65));
        assert_eq!(pixel(&off, 66, 65), pixel(&block, 66, 65));
        pane.set_cursor_phase(true);
        f.cursor_style.shape = CursorShape::Line;
        pane.frame(f.clone(), true, None);
        let line = paint(&win);
        assert_ne!(pixel(&line, 46, 65), pixel(&off, 46, 65));
        assert_eq!(pixel(&line, 52, 65), pixel(&off, 52, 65));
        f.cursor_cells = 2;
        f.cursor_style.width = u16::MAX;
        pane.frame(f.clone(), true, None);
        let clamped = paint(&win);
        assert_eq!(pixel(&clamped, 52, 65), pixel(&block, 52, 65));
        assert_eq!(pixel(&clamped, 66, 65), pixel(&off, 66, 65));
        f.cursor_style.width = 2;
        f.cursor_style.shape = CursorShape::Underline;
        pane.frame(f.clone(), true, None);
        let underline = paint(&win);
        assert_eq!(pixel(&underline, 52, 65), pixel(&off, 52, 65));
        assert_ne!(pixel(&underline, 66, 85), pixel(&off, 66, 85));
        assert_eq!(pixel(&underline, 81, 85), pixel(&off, 81, 85));
        pane.frame(f, false, None);
        let outline = paint(&win);
        assert_ne!(pixel(&outline, 53, 46), pixel(&off, 53, 46));
        assert_eq!(pixel(&outline, 53, 65), pixel(&off, 53, 65));
        assert_eq!(row_ids(&win), ids);
    }

    #[test]
    fn raster_block_repaints_a_dark_glyph_and_scales_over_both_columns() {
        let win = WindowApp::new();
        let pane = mount(&win);
        let mut f = frame(CursorShape::Block);
        pane.set_metrics(Metrics::new(28.));
        pane.frame(f.clone(), true, None);
        let blank = paint(&win);
        f.lines[1].push(span(2, "M"));
        pane.frame(f.clone(), true, None);
        let letter = paint(&win);
        assert!((48..84).any(|y| (46..59).any(|x| {
            let bg = pixel(&blank, x, y);
            let fg = pixel(&letter, x, y);
            fg[0].saturating_add(50) < bg[0] && fg[2].saturating_add(50) < bg[2]
        })));
        f.lines[1].clear();
        f.cursor_cells = 2;
        pane.frame(f, true, None);
        let wide = paint(&win);
        assert_eq!(pixel(&wide, 67, 65), pixel(&blank, 52, 65));
        pane.set_metrics(Metrics::new(14.));
        let small = paint(&win);
        assert_eq!(pixel(&small, 41, 35), pixel(&blank, 52, 65));
        assert_ne!(pixel(&small, 67, 65), pixel(&wide, 67, 65));
    }
}
