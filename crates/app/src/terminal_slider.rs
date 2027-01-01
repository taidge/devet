//! The scrollbar is local to the hovered grid, even for an inactive split.
//! A drag owns the geometry at press time, never a mutable tab index.
use super::*;
use crate::terminal::ScrollViewport;
use crate::terminal_scrollbar::{Bar, Visual};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct State {
    pub(super) modern: bool,
    pub(super) horizontal: Cell<Option<width::Drag>>,
    hover: Cell<Option<(usize, (f64, f64))>>,
    drag: Cell<Option<Drag>>,
}

impl State {
    pub(super) fn cancel(&self) {
        self.drag.set(None);
        self.horizontal.set(None);
        self.hover.set(None);
    }
}

#[derive(Clone, Copy)]
struct Drag {
    side: usize,
    session: u64,
    editor: bool,
    bounds: Rect,
    metrics: Metrics,
    origin: Bar,
    view: ScrollViewport,
    pointer_y: f64,
}

impl App {
    pub(super) fn slider_available(&self) -> bool {
        self.any_terminal_visible()
            && self.ui.palette.with_untracked(String::is_empty)
            && !self.process_open()
            && self.ui.tools.menu.with_untracked(Option::is_none)
            && self.ui.scm.history_menu.with_untracked(Option::is_none)
            && self.ui.gutter.with_untracked(Option::is_none)
    }

    fn slider_geometry(&self, side: usize, view: ScrollViewport) -> Option<Bar> {
        Bar::new(
            self.bottom.bounds[side],
            self.bottom.metrics.rh,
            view.rows,
            view.history,
            view.offset,
            if self.bottom.slider.modern { 10. } else { 14. },
        )
    }

    fn slider_view(&self, side: usize) -> Option<(Bar, ScrollViewport)> {
        if self.visible_terminal_index(side).is_none() || !self.slider_available() {
            return None;
        }
        let view = self.bottom.at(side)?.scroll_viewport()?;
        Some((self.slider_geometry(side, view)?, view))
    }

    pub(in crate::app) fn terminal_bar(&self, side: usize) -> Option<Bar> {
        self.slider_view(side).map(|(bar, _)| bar)
    }

    fn slider_owner(&self) -> Option<Drag> {
        let state = &self.bottom.slider;
        let drag = state.drag.get()?;
        if self.bottom.session_id(drag.side) == Some(drag.session)
            && (drag.side >= EDITOR_SIDE) == drag.editor
            && self.bottom.bounds[drag.side] == drag.bounds
            && self.bottom.metrics == drag.metrics
            && self
                .slider_view(drag.side)
                .is_some_and(|(bar, v)| bar.track == drag.origin.track && v.same_grid(drag.view))
        {
            return Some(drag);
        }
        state.cancel();
        None
    }

    /// The mask is evaluated before sticky cells, links and TUI mouse reporting.
    /// A press on the track recenters the thumb and becomes a drag immediately.
    pub(in crate::app) fn press_terminal_scrollbar(
        &mut self,
        side: usize,
        point: (f64, f64),
    ) -> bool {
        if self.press_horizontal_slider(side, point) {
            return true;
        }
        let Some((bar, view)) = self
            .slider_view(side)
            .filter(|(bar, _)| bar.contains(point))
        else {
            return false;
        };
        self.bottom.slider.cancel();
        self.hover_terminal_guide(None);
        self.hover_terminal_link(None);
        self.hover_terminal_sticky(None);
        self.hide_term_suggest();
        if self.bottom.side() == side {
            self.clear_term_selection();
        }
        self.reset_term_mark(side);
        let index = self.bottom.visible(side).unwrap();
        let tab = &mut self.bottom.tabs[index];
        tab.mouse.reset_wheel();
        if bar.on_slider(point) {
            tab.term.cancel_smooth_scroll();
        } else if !tab.term.seek_scrollbar(view, bar.position_at(point.1)) {
            self.refresh_terminal_scrollbar();
            return true;
        }
        let (session, editor) = (tab.id, tab.in_editor);
        if tab.exit.is_some() {
            self.schedule_terminal_timeout();
        }
        if let Some((origin, view)) = self.slider_view(side) {
            self.bottom.slider.drag.set(Some(Drag {
                side,
                session,
                editor,
                bounds: self.bottom.bounds[side],
                metrics: self.bottom.metrics,
                origin,
                view,
                pointer_y: point.1,
            }));
        }
        self.refresh_terminal_scrollbar();
        true
    }

    pub(in crate::app) fn drag_terminal_slider(&mut self, point: (f64, f64)) -> bool {
        if self.drag_horizontal_slider(point) {
            return true;
        }
        let Some(drag) = self.slider_owner() else {
            self.refresh_terminal_scrollbar();
            return false;
        };
        let top = drag.origin.position_dragged(point.1 - drag.pointer_y);
        let valid = point.1.is_finite()
            && self
                .bottom
                .at(drag.side)
                .is_some_and(|term| term.seek_scrollbar(drag.view, top));
        if !valid {
            self.bottom.slider.cancel();
        }
        self.refresh_terminal_scrollbar();
        valid
    }

    pub(in crate::app) fn end_terminal_slider_drag(&self) {
        self.bottom.slider.cancel();
        self.refresh_terminal_scrollbar();
    }

    pub(in crate::app) fn terminal_slider_dragging(&self) -> bool {
        self.slider_owner().is_some() || self.horizontal_dragging()
    }

    pub(in crate::app) fn hover_terminal_scrollbar(
        &self,
        target: Option<(usize, (f64, f64))>,
    ) -> bool {
        self.bottom.slider.hover.set(target);
        self.refresh_terminal_scrollbar()
    }

    /// Only the overlay changes when the pointer moves. The PTY worker owns
    /// repaint coalescing for the text, including during rapid scrubbing.
    pub(super) fn refresh_terminal_scrollbar(&self) -> bool {
        let drag = self.slider_owner();
        let hover = self.bottom.slider.hover.get();
        let owner = drag.map(|d| d.side).or_else(|| hover.map(|(side, _)| side));
        let mut over = false;
        for (side, pane) in self.ui.tools.panes.into_iter().enumerate() {
            let visual = owner
                .filter(|&s| s == side)
                .and_then(|s| self.terminal_bar(s))
                .map(|bar| {
                    over = hover.is_some_and(|(_, p)| bar.contains(p));
                    Visual {
                        y: bar.slider.y - self.bottom.bounds[side].y,
                        width: bar.slider.width,
                        height: bar.slider.height,
                        hovered: hover.is_some_and(|(_, p)| bar.on_slider(p)),
                        dragging: drag.is_some(),
                    }
                });
            pane.set_scrollbar(visual);
        }
        // Always project the horizontal offset, including without a thumb.
        let horizontal = self.refresh_horizontal(hover);
        over || horizontal
    }
}
