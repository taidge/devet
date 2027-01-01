//! Fixed terminal columns belong to the PTY. Each split has its own movable
//! grid inside a stationary pane, with the same translation used for input.
use super::*;
use crate::terminal_metrics::{HorizontalThumb, HorizontalView};

pub(super) const RESERVED: f64 = 5.;
const HEIGHT: f64 = 10.;
const MARGIN: f64 = 40.;
const MIN_THUMB: f64 = 20.;

#[derive(Clone, Copy, Debug)]
struct Layout {
    pane: Rect,
    width: f64,
    offset: f64,
}

impl Layout {
    fn new(pane: Rect, width: f64, offset: f64) -> Option<Self> {
        if !(pane.width > 0. && pane.height > 0. && width > 0.)
            || ![pane.x, pane.y, pane.width, pane.height, width, offset]
                .into_iter()
                .all(f64::is_finite)
        {
            return None;
        }
        let limit = (width - pane.width).max(0.);
        Some(Self {
            pane,
            width,
            offset: offset.clamp(0., limit),
        })
    }

    fn limit(self) -> f64 {
        (self.width - self.pane.width).max(0.)
    }

    fn thumb(self) -> Option<(f64, f64)> {
        if self.limit() == 0. || self.pane.height < HEIGHT {
            return None;
        }
        let size = (self.pane.width * self.pane.width / self.width).max(MIN_THUMB);
        let travel = self.pane.width - size;
        (travel > 0.).then_some((travel * (self.offset / self.limit()), size))
    }

    fn contains(self, (x, y): (f64, f64)) -> bool {
        let p = self.pane;
        self.thumb().is_some()
            && (p.x..p.x + p.width).contains(&x)
            && (p.y + p.height - HEIGHT..p.y + p.height).contains(&y)
    }

    fn visual(self, show: bool, hover: Option<(f64, f64)>, dragging: bool) -> HorizontalView {
        let thumb = self.thumb().filter(|_| show).map(|(x, width)| {
            let left = self.pane.x + x;
            let hovered =
                hover.is_some_and(|p| self.contains(p) && (left..left + width).contains(&p.0));
            HorizontalThumb {
                x,
                width,
                hovered,
                dragging,
            }
        });
        HorizontalView {
            width: self.width,
            offset: self.offset,
            thumb,
        }
    }

    fn press(self, point: (f64, f64)) -> Option<f64> {
        let (x, w) = self.thumb()?;
        let local = point.0 - self.pane.x;
        if !self.contains(point) {
            return None;
        }
        Some(if (x..x + w).contains(&local) {
            self.offset
        } else {
            self.limit() * ((local - w / 2.) / (self.pane.width - w)).clamp(0., 1.)
        })
    }

    fn dragged(self, delta: f64) -> Option<f64> {
        let (_, w) = self.thumb()?;
        delta.is_finite().then(|| {
            (self.offset + self.limit() * delta / (self.pane.width - w)).clamp(0., self.limit())
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    side: usize,
    session: u64,
    editor: bool,
    origin: Layout,
    pointer_x: f64,
}

// Keep the active hit in view without following unrelated PTY output.
// For a multi-row or oversized match, reveal its beginning.
fn reveal(offset: f64, pane_width: f64, cw: f64, cols: u16, hit: crate::terminal::Hit) -> f64 {
    let available = (pane_width - 28.).max(cw);
    let left = hit.start.1 as f64 * cw;
    let end = if hit.start.0 == hit.end.0 {
        hit.end.1 as f64 * cw
    } else {
        left + cw
    };
    let target = if left < offset || end - left > available {
        left
    } else {
        offset.max(end - available)
    };
    target.clamp(0., (f64::from(cols) * cw + MARGIN - pane_width).max(0.))
}

impl Session {
    pub(super) fn reveal_hit_columns(
        &self,
        hit: crate::terminal::Hit,
        pane_width: f64,
        metrics: Metrics,
    ) {
        if let Some(cols) = self.fixed_cols
            && pane_width > 0.
        {
            self.scroll_x.set(reveal(
                self.scroll_x.get(),
                pane_width,
                metrics.cw,
                cols,
                hit,
            ));
        }
    }
}

impl Panel {
    fn layout(&self, side: usize) -> Option<Layout> {
        let pane = *self.bounds.get(side)?;
        let tab = &self.tabs[self.visible(side)?];
        let width = f64::from(tab.fixed_cols?) * self.metrics.cw + MARGIN;
        let layout = Layout::new(pane, width, tab.scroll_x.get())?;
        // A move paints once before Glory measures the destination. Its old
        // occupant may have had a wider pane, so only commit a clamp after
        // the current session has received its own bounds.
        if self.measured[side] == Some((tab.id, tab.in_editor)) {
            tab.scroll_x.set(layout.offset);
        }
        Some(layout)
    }

    pub(super) fn grid_bounds(&self, side: usize) -> Rect {
        let mut r = self.bounds[side];
        if let Some(layout) = self.layout(side) {
            r.x -= layout.offset;
            r.width = layout.width;
            r.height = (r.height - RESERVED).max(0.);
        }
        r
    }
}

impl App {
    pub(in crate::app) fn toggle_terminal_width(&mut self) -> Result<(), String> {
        if self.bottom.current().is_none() {
            return Err("No active terminal".into());
        }
        self.close_terminal_menu();
        self.hide_term_suggest();
        self.dismiss_terminal_history();
        if !self.active_terminal_visible() {
            self.panel_command("revealTerm")?;
        }
        let side = self.bottom.side();
        let tab = &self.bottom.tabs[self.bottom.active];
        let next = if tab.fixed_cols.is_some() {
            None
        } else if let Some(cols) = tab.term.content_columns(self.bottom.metrics.cw) {
            Some(cols)
        } else {
            self.focus(Focus::Terminal);
            return Ok(());
        };
        self.end_terminal_slider_drag();
        self.clear_term_selection();
        self.clear_terminal_hint();
        self.reset_term_mark(side);
        let tab = &mut self.bottom.tabs[self.bottom.active];
        tab.fixed_cols = next;
        tab.scroll_x.set(0.);
        tab.mouse.reset_wheel();
        tab.navigation.clear();
        tab.flash = None;
        self.bottom.resize(side);
        self.focus(Focus::Terminal);
        Ok(())
    }

    fn move_terminal_x(&mut self, side: usize, offset: f64) -> bool {
        if self.visible_terminal_index(side).is_none() {
            return false;
        }
        let Some(layout) = self.bottom.layout(side) else {
            return false;
        };
        if !offset.is_finite() {
            return false;
        }
        let new = offset.clamp(0., layout.limit());
        if new == layout.offset {
            return false;
        }
        let index = self.bottom.visible(side).unwrap();
        self.bottom.tabs[index].scroll_x.set(new);
        if self.bottom.side() == side {
            let bounds = self.bottom.grid_bounds(side);
            if let Some(selection) = &mut self.bottom.selection {
                selection.set_grid_bounds(bounds);
            }
            self.hide_term_suggest();
        }
        if self
            .bottom
            .hot_link
            .as_ref()
            .is_some_and(|hit| hit.side == side)
        {
            self.hover_terminal_link(None);
        }
        // Synchronize the prompt hint with the fixed-width content.
        self.term_frame();
        true
    }

    pub(in crate::app) fn terminal_horizontal_wheel(&mut self, side: usize, delta: Wheel) -> bool {
        if !self.slider_available() || self.terminal_slider_dragging() {
            return false;
        }
        if self.visible_terminal_index(side).is_none() {
            return false;
        }
        let Some(layout) = self.bottom.layout(side) else {
            return false;
        };
        let pixels = match delta {
            Wheel::Lines(n) => n * self.bottom.metrics.rh,
            Wheel::Pixels(px) => px,
        };
        pixels.is_finite() && self.move_terminal_x(side, layout.offset - pixels)
    }

    fn horizontal_drag(&self) -> Option<Drag> {
        let state = &self.bottom.slider;
        let drag = state.horizontal.get()?;
        if self.slider_available()
            && self.visible_terminal_index(drag.side).is_some()
            && self.bottom.session_id(drag.side) == Some(drag.session)
            && (drag.side >= EDITOR_SIDE) == drag.editor
            && self.bottom.layout(drag.side).is_some_and(|layout| {
                layout.width == drag.origin.width && layout.pane == drag.origin.pane
            })
        {
            return Some(drag);
        }
        state.cancel();
        None
    }

    pub(super) fn horizontal_dragging(&self) -> bool {
        self.horizontal_drag().is_some()
    }

    pub(super) fn press_horizontal_slider(&mut self, side: usize, point: (f64, f64)) -> bool {
        if !self.slider_available() || self.visible_terminal_index(side).is_none() {
            return false;
        }
        let Some(mut origin) = self.bottom.layout(side) else {
            return false;
        };
        let Some(offset) = origin.press(point) else {
            return false;
        };
        self.bottom.slider.cancel();
        self.hover_terminal_guide(None);
        self.hover_terminal_link(None);
        self.hover_terminal_sticky(None);
        self.hide_term_suggest();
        origin.offset = offset;
        self.bottom.slider.horizontal.set(Some(Drag {
            side,
            session: self.bottom.session_id(side).unwrap(),
            editor: side >= EDITOR_SIDE,
            origin,
            pointer_x: point.0,
        }));
        if !self.move_terminal_x(side, offset) {
            self.refresh_terminal_scrollbar();
        }
        true
    }

    pub(super) fn drag_horizontal_slider(&mut self, point: (f64, f64)) -> bool {
        let Some(drag) = self.horizontal_drag() else {
            return false;
        };
        let Some(offset) = drag.origin.dragged(point.0 - drag.pointer_x) else {
            self.end_terminal_slider_drag();
            return false;
        };
        self.move_terminal_x(drag.side, offset);
        true
    }

    pub(super) fn refresh_horizontal(&self, hover: Option<(usize, (f64, f64))>) -> bool {
        let drag = self.horizontal_drag();
        let owner = drag.map(|d| d.side).or_else(|| hover.map(|p| p.0));
        let mut hit = false;
        for (side, pane) in self.ui.tools.panes.into_iter().enumerate() {
            let visual = self
                .visible_terminal_index(side)
                .and_then(|_| self.bottom.layout(side))
                .map(|layout| {
                    let pointer = hover.filter(|h| h.0 == side).map(|h| h.1);
                    let show = owner == Some(side) && self.slider_available();
                    hit |= show && pointer.is_some_and(|point| layout.contains(point));
                    layout.visual(show, pointer, drag.is_some())
                })
                .unwrap_or_default();
            pane.set_horizontal(visual);
        }
        hit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Hit;

    const PANE: Rect = Rect {
        x: 180.,
        y: 26.,
        width: 300.,
        height: 110.,
    };

    #[test]
    fn horizontal_track_preserves_grab_offset_and_reaches_both_ends() {
        let layout = Layout::new(PANE, 900., 150.).unwrap();
        assert_eq!(layout.thumb(), Some((50., 100.)));
        assert_eq!(layout.press((250., 126.)), Some(150.));
        assert_eq!(layout.press((250., 125.)), None);
        assert_eq!(layout.press((180., 131.)), Some(0.));
        assert_eq!(layout.press((479., 135.)), Some(600.));
        assert_eq!(layout.press((480., 130.)), None);
        assert_eq!(layout.dragged(-50.), Some(0.));
        assert_eq!(layout.dragged(25.), Some(225.));
        assert_eq!(layout.dragged(1000.), Some(600.));
        assert_eq!(layout.dragged(f64::NAN), None);
        assert!(layout.visual(false, None, false).thumb.is_none());
        let visual = layout.visual(true, Some((301., 128.)), false);
        assert!(visual.thumb.unwrap().hovered);
        assert_eq!(visual.offset, 150.);
    }

    #[test]
    fn horizontal_thumb_obeys_minimum_and_disappears_when_content_fits() {
        let fit = Layout::new(PANE, 250., 15.).unwrap();
        assert_eq!(fit.offset, 0.);
        assert!(fit.thumb().is_none());
        let tiny = Layout::new(Rect { width: 18., ..PANE }, 900., 0.).unwrap();
        assert!(tiny.thumb().is_none());
        let huge = Layout::new(PANE, 12000., 1e8).unwrap();
        assert_eq!(huge.thumb(), Some((280., 20.)));
        assert_eq!(huge.dragged(-280.), Some(0.));
        assert!(Layout::new(PANE, 400., f64::NAN).is_none());
    }

    #[test]
    fn horizontal_find_reveals_matches_on_both_edges_and_keeps_visible_text_still() {
        let show = |offset, start, end| reveal(offset, 228., 10., 120, Hit { start, end });
        assert_eq!(show(0., (0, 35), (0, 38)), 180.);
        assert_eq!(show(180., (0, 23), (0, 24)), 180.);
        assert_eq!(show(180., (0, 3), (0, 6)), 30.);
        assert_eq!(show(30., (2, 8), (2, 65)), 80.);
        assert_eq!(show(0., (1, 70), (2, 3)), 510.);
        assert_eq!(show(0., (1, 118), (1, 120)), 1000.);
    }
}
