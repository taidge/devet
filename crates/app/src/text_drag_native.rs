//! A press inside a selection is still a click until the pointer leaves
//! the drag threshold. Never transfer a pending gesture to another editor.
use super::*;
use crate::app::editor_options::DropPoint;
use devet_editor::kernel::TextDrag;

const THRESHOLD: f64 = 5.;
const STEP: Duration = Duration::from_millis(55);

pub(super) struct Gesture {
    drag: TextDrag,
    right: bool,
    origin: (f64, f64),
    moving: bool,
    deadline: Option<Instant>,
    timer: Option<mpsc::Sender<Instant>>,
}

impl Gesture {
    fn moved(&self, at: (f64, f64)) -> bool {
        self.moving || (at.0 - self.origin.0).hypot(at.1 - self.origin.1) >= THRESHOLD
    }

    // Only the current gesture owns the sender. Dropping it interrupts even a
    // sleeping timer. A late wake carries no coordinates or mutation authority.
    fn schedule(&mut self, bus: &Bus, scrolling: bool) {
        if !scrolling {
            self.deadline = None;
            self.timer = None;
            return;
        }
        if self.deadline.is_some() {
            return;
        }
        let deadline = Instant::now() + STEP;
        self.deadline = Some(deadline);
        if self.timer.is_none() && bus.wake.get().is_some() {
            let wake = bus.wake.clone();
            let (tx, rx) = mpsc::channel::<Instant>();
            if thread::Builder::new()
                .name("editor-drag".into())
                .spawn(move || {
                    while let Ok(mut due) = rx.recv() {
                        loop {
                            match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                                // An unrelated window event may have serviced a
                                // tick before the timer finished sleeping.
                                Ok(next) => due = next,
                                Err(mpsc::RecvTimeoutError::Timeout) => break,
                                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                            }
                        }
                        if let Some(proxy) = wake.get() {
                            proxy.wake_up();
                        }
                    }
                })
                .is_ok()
            {
                self.timer = Some(tx);
            }
        }
        if let Some(timer) = &self.timer {
            let _ = timer.send(deadline);
        }
    }
}

impl WindowHost {
    pub(super) fn begin_text_drag(&mut self) -> bool {
        if !self.editor_modifiers(false).0
            && (self.mods.alt_key()
                || self.mods.meta_key()
                || (cfg!(target_os = "macos") && self.mods.control_key()))
        {
            return false;
        }
        let Some(point) = self.app.text_drop_point(self.pointer).filter(|p| p.on_text) else {
            return false;
        };
        let Some(drag) = self
            .app
            .active()
            .and_then(|(doc, ed)| TextDrag::begin(doc, ed, point.byte))
        else {
            return false;
        };
        self.drag = false;
        self.text_drag = Some(Gesture {
            drag,
            right: self.app.panes.right,
            origin: self.pointer,
            moving: false,
            deadline: None,
            timer: None,
        });
        true
    }

    fn drag_current(&mut self) -> bool {
        self.text_drag.as_ref().is_some_and(|g| {
            self.app.focus == Focus::Code
                && g.right == self.app.panes.right
                && !self.app.process_open()
                && !self.app.quit
                && self.app.text_drag_enabled()
                && self.app.ui.scm.history_menu.get_untracked().is_none()
                && self.app.ui.tools.menu.with_untracked(Option::is_none)
                && self.app.ui.gutter.with_untracked(Option::is_none)
                && self
                    .app
                    .active()
                    .is_some_and(|(doc, ed)| g.drag.valid(doc, ed))
        })
    }

    fn copy_text_drag(&self) -> bool {
        self.mods.alt_key() || (!cfg!(target_os = "macos") && self.mods.control_key())
    }

    pub(super) fn cancel_text_drag(&mut self) {
        if self.text_drag.take().is_some() {
            self.clear_definition_press();
            self.app.text_drop_marker(None, false);
            self.search_press = None;
            self.clicks.last = None;
        }
    }

    fn drop_point(&mut self) -> Option<DropPoint> {
        if self.over_popup() || self.over_peer() {
            return None;
        }
        self.app.text_drop_point(self.pointer)
    }

    // Scroll one visual row / two display cells at a time, accounting for
    // sticky rows and soft wraps. Crossing a pane boundary stops scrolling.
    fn drag_edge(&mut self, point: DropPoint) -> Option<(usize, usize)> {
        let r = self.app.bounds;
        let rows = viewport::rows(r.height);
        let columns = viewport::columns(r.width, !self.app.minimap_hidden);
        let (x, y) = (self.pointer.0 - r.x, self.pointer.1 - r.y);
        let pinned = self.app.ui.viewport.pinned(y - viewport::LINE).is_some();
        let (doc, ed) = self.app.active()?;
        let top = if y < viewport::TOP + viewport::LINE || pinned {
            ed.top.saturating_sub(1)
        } else if y >= viewport::TOP + rows.saturating_sub(1) as f64 * viewport::LINE {
            (ed.top + 1).min(ed.row_count(doc).saturating_sub(rows))
        } else {
            ed.top
        };
        let mut left = ed.left;
        if !ed.wrapping() || ed.wrap_rules().fixed {
            if x < viewport::x(1) {
                left = left.saturating_sub(2);
            } else if x >= viewport::x(columns.saturating_sub(1))
                && let Some(row) = ed.screen_row(doc, point.row)
            {
                let end = ed.display_column(doc, row, row.end);
                left = (left + 2).min(end.saturating_sub(columns)).max(left);
            }
        }
        ((top, left) != (ed.top, ed.left)).then_some((top, left))
    }

    pub(super) fn update_text_drag(&mut self) {
        if !self.drag_current() {
            self.cancel_text_drag();
            return;
        }
        let Some(mut gesture) = self.text_drag.take() else {
            return;
        };
        if gesture.moved(self.pointer) {
            self.clear_definition_press();
            gesture.moving = true;
            self.search_press = None;
            self.clicks.last = None;
            let point = self.drop_point();
            let edge = point.and_then(|p| self.drag_edge(p));
            gesture.schedule(&self.app.bus, edge.is_some());
            let copy = self.copy_text_drag();
            self.app
                .text_drop_marker(point.filter(|p| gesture.drag.accepts(p.byte, copy)), copy);
        }
        self.text_drag = Some(gesture);
    }

    pub(super) fn poll_text_drag(&mut self) -> bool {
        if self.text_drag.is_none() {
            return false;
        }
        if !self.drag_current() {
            self.cancel_text_drag();
            return true;
        }
        let Some(gesture) = &mut self.text_drag else {
            return false;
        };
        if !gesture.deadline.is_some_and(|time| time <= Instant::now()) {
            return false;
        }
        gesture.deadline = None;
        if let Some((top, left)) = self.drop_point().and_then(|p| self.drag_edge(p))
            && let Some((_, ed)) = self.app.active()
        {
            ed.top = top;
            ed.left = left;
            self.app.render(false);
        }
        self.update_text_drag();
        true
    }

    fn finish_text_drag(&mut self) {
        if !self.drag_current() {
            self.cancel_text_drag();
            return;
        }
        let Some(gesture) = self.text_drag.take() else {
            return;
        };
        self.app.text_drop_marker(None, false);
        let moving = gesture.moved(self.pointer);
        if moving {
            self.clear_definition_press();
        } else if self.finish_definition_press() {
            return;
        }
        let Some(point) = self.drop_point() else {
            self.clicks.last = None;
            self.search_press = None;
            return;
        };
        let copy = self.copy_text_drag();
        let Some((doc, ed)) = self.app.active() else {
            return;
        };
        if moving {
            self.clicks.last = None;
            self.search_press = None;
            match gesture.drag.drop_at(doc, ed, point.byte, copy) {
                Ok(true) => self.app.edited(),
                Ok(false) => {}
                Err(error) => self.app.status(error),
            }
        } else {
            gesture
                .drag
                .release(doc, ed, point.byte, self.mods.shift_key());
            if !self.finish_search_click() {
                self.app.render(true);
            }
        }
    }

    pub(super) fn intercept_text_drag(&mut self, event: &WindowEvent, scale: f64) -> bool {
        if self.text_drag.is_none() {
            return false;
        }
        match event {
            WindowEvent::PointerMoved { position, .. } => {
                self.pointer = (position.x / scale, position.y / scale);
                self.update_text_drag();
                return true;
            }
            WindowEvent::PointerButton {
                position,
                state: ElementState::Released,
                button,
                ..
            } if button.clone().mouse_button() == Some(MouseButton::Left) => {
                self.pointer = (position.x / scale, position.y / scale);
                self.finish_text_drag();
                return true;
            }
            WindowEvent::PointerButton {
                state: ElementState::Pressed,
                ..
            }
            | WindowEvent::Focused(false)
            | WindowEvent::PointerLeft { .. }
            | WindowEvent::SurfaceResized(_)
            | WindowEvent::CloseRequested => self.cancel_text_drag(),
            WindowEvent::Ime(Ime::Preedit(s, _) | Ime::Commit(s)) if !s.is_empty() => {
                self.cancel_text_drag();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if !self.drag_current() {
                    self.cancel_text_drag();
                } else if self.in_rect(self.app.bounds) && !self.over_peer() {
                    if self.text_drag.as_ref().is_some_and(|g| !g.moving) {
                        self.cancel_text_drag();
                    }
                    self.scroll_code(delta, scale);
                    self.update_text_drag();
                }
                return true;
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
#[path = "text_drag_native_tests.rs"]
mod tests;
