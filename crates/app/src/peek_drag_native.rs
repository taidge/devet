//! A preview's bottom edge reserves whole editor rows. The press
//! owns motion and release even when dragging past the pane or the widget
//! has been clipped by a resize.
use super::*;

pub(super) struct Gesture {
    token: u64,
    scale: f64,
    handle: Handle,
    retired: bool,
}

enum Handle {
    Test(Height),
    Reference(Height),
    Divider {
        start: f64,
        applied: f64,
        left: f64,
        width: f64,
    },
}

struct Height {
    start_y: f64,
    original: usize,
    applied: usize,
}

impl Height {
    fn new(start_y: f64, rows: usize) -> Self {
        Self {
            start_y,
            original: rows,
            applied: rows,
        }
    }

    fn rows(&self, y: f64) -> Option<usize> {
        // Always round the displacement from pointer-down toward zero.
        // Accumulating rounded motion loses slow drags and causes drift.
        let delta = ((y - self.start_y) / viewport::LINE).trunc();
        let requested = (self.original as f64 + delta) as usize;
        // The initial automatic layout may be shorter than six rows.
        // A click or a sub-row drag must leave it in automatic mode.
        ((6..=34).contains(&requested) && requested != self.applied).then_some(requested)
    }
}

impl Handle {
    fn resize(&mut self, app: &mut App, token: u64, (x, y): (f64, f64)) -> bool {
        match self {
            Handle::Divider {
                start,
                applied,
                left,
                width,
            } => {
                if *applied == x {
                    return true;
                }
                *applied = x;
                // Keep the pointer's original offset within the divider.
                // The controller limits the two minimum pane widths.
                let ratio = (*left + (x - *start)) / *width;
                ratio.is_finite() && app.resize_reference(token, None, Some(ratio))
            }
            Handle::Test(height) | Handle::Reference(height) => {
                let Some(rows) = height.rows(y) else {
                    return true;
                };
                height.applied = rows;
                if matches!(self, Handle::Test(_)) {
                    app.resize_test_peek(token, rows)
                } else {
                    app.resize_reference(token, Some(rows), None)
                }
            }
        }
    }
}

impl WindowHost {
    pub(super) fn begin_peek_drag(&mut self, scale: f64) -> bool {
        if self.drag
            || self.map_drag
            || self.text_drag.is_some()
            || self.explorer_drag.is_some()
            || self.slider_press
            || self.term_capture.is_some()
            || self.term_drag
            || !self.over_code()
            || !self.app.over_preview(self.pointer)
            || self.over_completions()
            || !scale.is_finite()
            || scale <= 0.
        {
            return false;
        }
        let (x, y) = self.pointer;
        let (token, handle) = if let Some(sashes) = self.app.reference_sashes() {
            if sashes.bottom.is_some_and(|rect| self.in_rect(rect)) {
                (sashes.token, Handle::Reference(Height::new(y, sashes.rows)))
            } else if sashes.divider.is_some_and(|rect| self.in_rect(rect))
                && sashes.width.is_finite()
                && sashes.width > 0.
                && sashes.left.is_finite()
            {
                (
                    sashes.token,
                    Handle::Divider {
                        start: x,
                        applied: x,
                        left: sashes.left,
                        width: sashes.width,
                    },
                )
            } else {
                return false;
            }
        } else if let Some((token, bounds, rows)) = self.app.test_peek_sash()
            && self.in_rect(bounds)
        {
            (token, Handle::Test(Height::new(y, rows)))
        } else {
            return false;
        };
        self.clicks.last = None;
        self.app.hot_link(None);
        self.peek_drag = Some(Gesture {
            token,
            scale,
            handle,
            retired: false,
        });
        true
    }

    pub(super) fn intercept_peek_drag(&mut self, event: &WindowEvent, scale: f64) -> bool {
        let Some(drag) = &mut self.peek_drag else {
            return false;
        };
        let (position, release) = match event {
            WindowEvent::PointerMoved { position, .. } => (position, false),
            WindowEvent::PointerButton {
                state,
                position,
                button,
                ..
            } => {
                if button.clone().mouse_button() != Some(MouseButton::Left) {
                    return true;
                }
                if *state == ElementState::Pressed {
                    // A release may have happened outside the native window.
                    self.peek_drag = None;
                    return false;
                }
                (position, true)
            }
            WindowEvent::MouseWheel { .. } => return true,
            WindowEvent::Focused(false)
            | WindowEvent::SurfaceResized(_)
            | WindowEvent::CloseRequested => {
                self.peek_drag = None;
                return false;
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && !matches!(
                        &event.logical_key,
                        Key::Named(K::Alt | K::Control | K::Shift | K::Meta)
                    ) =>
            {
                // Escape still reaches the usual close-preview command.
                self.peek_drag = None;
                return false;
            }
            _ => return false,
        };
        if !scale.is_finite() || scale <= 0. || !position.x.is_finite() || !position.y.is_finite() {
            self.peek_drag = None;
            return true;
        }
        self.pointer = (position.x / scale, position.y / scale);
        if scale != drag.scale
            || self.app.process_open()
            || !self.app.ui.palette.with_untracked(String::is_empty)
            || self.app.ui.gutter.with_untracked(Option::is_some)
            || self.app.ui.tools.menu.with_untracked(Option::is_some)
            || self.app.ui.scm.history_menu.with_untracked(Option::is_some)
        {
            drag.retired = true;
        }
        if !drag.retired {
            // A valid drag can temporarily hide its own bottom edge. The
            // original token, not a new hit test, authorizes every resize.
            drag.retired = !drag.handle.resize(&mut self.app, drag.token, self.pointer);
        }
        if release {
            self.peek_drag = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingy::event::{ButtonSource, PointerSource};

    const SCALE: f64 = 1.5;

    fn button(state: ElementState, x: f64, y: f64) -> WindowEvent {
        WindowEvent::PointerButton {
            device_id: None,
            primary: true,
            state,
            position: (x * SCALE, y * SCALE).into(),
            button: ButtonSource::Mouse(MouseButton::Left),
            is_macos_activation_click: false,
        }
    }

    fn moved(x: f64, y: f64) -> WindowEvent {
        WindowEvent::PointerMoved {
            device_id: None,
            primary: true,
            source: PointerSource::Mouse,
            position: (x * SCALE, y * SCALE).into(),
        }
    }

    #[test]
    fn original_displacement_truncates_in_both_directions_and_limits_the_request() {
        let mut drag = Height::new(300., 9);
        for (distance, expected) in [
            (-4096., None),
            (-72., Some(6)),
            (-48., Some(7)),
            (-24., Some(8)),
            (-23.9, None),
            (0., None),
            (23.9, None),
            (24., Some(10)),
            (47.9, Some(10)),
            (600., Some(34)),
            (624., None),
        ] {
            assert_eq!(drag.rows(300. + distance), expected);
        }
        drag.original = 4;
        drag.applied = 4;
        assert_eq!(drag.rows(300.), None);
        assert_eq!(drag.rows(323.99), None);
        assert_eq!(drag.rows(324.), None);
        assert_eq!(drag.rows(348.), Some(6));
    }

    #[test]
    fn scaled_drag_keeps_capture_and_source_click_below_preview_uses_actual_layout() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut host = WindowHost::new(App::setup_test_peek(&win, dir.path()));
        let (token, edge, rows) = host.app.test_peek_sash().unwrap();
        let x = host.app.bounds.x + viewport::x(1) + 0.5;
        let y = edge.y + 2.;
        assert_eq!(rows, 8);
        assert_eq!(edge.height, 4.);
        assert!(!host.intercept(&button(ElementState::Pressed, x, edge.y - 0.5), SCALE));
        assert!(!host.intercept(&button(ElementState::Released, x, edge.y - 0.5), SCALE));
        assert!(host.peek_drag.is_none());
        assert!(host.intercept(&button(ElementState::Pressed, x, y), SCALE));
        assert!(host.intercept(&moved(-20., y + 23.), SCALE));
        assert_eq!(host.app.test_peek_sash().unwrap().2, 8);
        assert!(host.intercept(&moved(-20., y + 24.), SCALE));
        assert_eq!(host.app.test_peek_sash().unwrap().2, 9);
        assert!(host.intercept(&moved(1200., y - 25.), SCALE));
        assert_eq!(host.app.test_peek_sash().unwrap().2, 7);
        assert!(host.intercept(&button(ElementState::Released, 1200., y + 50.), SCALE));
        assert!(!host.drag && !host.map_drag && host.peek_drag.is_none());
        let (same, edge, rows) = host.app.test_peek_sash().unwrap();
        assert_eq!((same, rows), (token, 10));
        let below = edge.y + edge.height + 3.;
        assert!(host.intercept(&button(ElementState::Pressed, x, below), SCALE));
        assert!(host.intercept(&button(ElementState::Released, x, below), SCALE));
        assert_eq!(host.app.location().unwrap().line, 3);
        assert_eq!(host.app.test_peek_sash().unwrap().0, token);
    }

    #[test]
    fn reference_edges_track_their_own_axis_and_keep_the_original_token() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut host = WindowHost::new(App::setup_reference_peek(&win, dir.path()));
        let start = host.app.reference_sashes().unwrap();
        let edge = start.bottom.unwrap();
        let x = edge.x + 10.;
        let y = edge.y + 2.;
        assert_eq!(start.rows, 8);
        assert!(host.intercept(&button(ElementState::Pressed, x, y), SCALE));
        assert!(host.intercept(&moved(-30., y + 23.), SCALE));
        assert_eq!(host.app.reference_sashes().unwrap().rows, 8);
        assert!(host.intercept(&button(ElementState::Released, -30., y + 25.), SCALE));
        let resized = host.app.reference_sashes().unwrap();
        assert_eq!(resized.rows, 9);
        assert_eq!(resized.token, start.token);
        assert_eq!(resized.left, start.left);
        let divider = resized.divider.unwrap();
        let x = divider.x + divider.width * 0.5;
        let y = divider.y + divider.height * 0.5;
        let dx = if resized.left > resized.width / 2. {
            -32.
        } else {
            32.
        };
        assert!(host.intercept(&button(ElementState::Pressed, x, y), SCALE));
        assert!(host.intercept(&moved(x + dx, -80.), SCALE));
        let moved_split = host.app.reference_sashes().unwrap();
        assert_eq!(moved_split.rows, 9);
        assert!((moved_split.left - resized.left - dx).abs() <= 1.);
        assert!(host.intercept(&button(ElementState::Released, x, y), SCALE));
        let restored = host.app.reference_sashes().unwrap();
        assert!((restored.left - resized.left).abs() <= 1.);
        assert!(host.peek_drag.is_none());
        assert!(host.intercept(&button(ElementState::Pressed, x, y), SCALE));
        assert!(host.app.close_reference());
        assert!(host.intercept(&moved(x + dx, y), SCALE));
        assert!(host.peek_drag.as_ref().unwrap().retired);
        assert!(host.intercept(&button(ElementState::Released, x + dx, y), SCALE));
        assert!(!host.app.reference_visible() && host.peek_drag.is_none());
    }

    #[test]
    fn focus_loss_and_replacing_the_message_cannot_resize_another_preview() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut host = WindowHost::new(App::setup_test_peek(&win, dir.path()));
        let (token, edge, rows) = host.app.test_peek_sash().unwrap();
        let x = edge.x + 2.;
        let y = edge.y + 2.;
        assert!(host.intercept(&button(ElementState::Pressed, x, y), SCALE));
        host.intercept(&WindowEvent::Focused(false), SCALE);
        assert!(host.peek_drag.is_none());
        host.intercept(&WindowEvent::Focused(true), SCALE);
        host.intercept(&button(ElementState::Released, x, y + 48.), SCALE);
        assert_eq!(host.app.test_peek_sash().unwrap().2, rows);
        assert!(host.intercept(&button(ElementState::Pressed, x, y), SCALE));
        host.app.cmd(&format!("testing.peek.next:{token}")).unwrap();
        let next = host.app.test_peek_sash().unwrap();
        assert_ne!(next.0, token);
        assert!(host.intercept(&moved(x, y + 48.), SCALE));
        assert!(host.peek_drag.as_ref().unwrap().retired);
        assert!(host.intercept(&button(ElementState::Released, x, y + 72.), SCALE));
        assert_eq!(host.app.test_peek_sash(), Some(next));
        assert!(host.peek_drag.is_none());
    }
}
