//! Definition links.
use super::*;

#[derive(Default)]
pub(super) struct Gesture {
    // A focus change, wheel or drag invalidates the last hit. A keyboard
    // modifier alone must never reuse a point from another window.
    hover: Option<(f64, f64)>,
    press: Option<Press>,
    button_down: bool,
    blurred: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    doc: u64,
    revision: u64,
    right: bool,
    swapped: bool,
    line: usize,
    scroll: (usize, usize),
    selection: (usize, usize),
    layout: (usize, u64),
}

struct Press {
    source: Option<Source>,
    point: (f64, f64),
}

fn modifiers(mods: ModifiersState, swapped: bool) -> (bool, bool) {
    let primary = mods.control_key() || mods.meta_key();
    let (trigger, other) = if swapped {
        (mods.alt_key(), primary)
    } else {
        (primary, mods.alt_key())
    };
    (trigger && !mods.shift_key(), other)
}

impl WindowHost {
    // The secondary modifier alone toggles a cursor. Combined with the
    // trigger it requests a definition in the other editor group.
    pub(super) fn editor_modifiers(&self, peer: bool) -> (bool, bool) {
        modifiers(self.mods, self.app.multi_cursor_ctrl(peer))
    }

    pub(super) fn definition_idle(&self) -> bool {
        !self.definition.blurred
            && !self.definition.button_down
            && !self.drag
            && !self.map_drag
            && !self.term_drag
            && !self.slider_press
            && self.term_capture.is_none()
            && self.peek_drag.is_none()
            && self.text_drag.is_none()
            && self.explorer_drag.is_none()
    }

    fn definition_area(&self) -> bool {
        self.over_code()
            && !self.over_popup()
            && !self.app.process_open()
            && !self.app.ui.notices.contains(self.pointer)
            && self.app.ui.tools.menu.with_untracked(Option::is_none)
            && self.app.ui.scm.history_menu.with_untracked(Option::is_none)
            && self.app.ui.gutter.with_untracked(Option::is_none)
    }

    // Called only at the normal editor hover site, after overlays, captures
    // and test controls have had their chance to handle the event.
    pub(super) fn definition_hover(&mut self) -> bool {
        if !self.definition_idle() {
            return true;
        }
        if self.app.over_hover(self.pointer) {
            return true;
        }
        let same = self.definition.hover.replace(self.pointer) == Some(self.pointer);
        let peer = self.over_peer();
        if self.app.keyboard_definition() && same {
            return true;
        }
        if self.editor_modifiers(peer).0 && self.app.definition_move(peer, self.pointer) {
            return true;
        }
        self.app.cancel_definition();
        false
    }

    pub(super) fn definition_modifiers(&mut self, previous: ModifiersState) {
        let swapped = self.app.multi_cursor_ctrl(self.over_peer());
        let held = modifiers(self.mods, swapped).0;
        if !held {
            if let Some(press) = &mut self.definition.press {
                press.source = None;
            }
            if !self.app.keyboard_definition() {
                self.app.cancel_definition();
            }
        } else if !modifiers(previous, swapped).0
            && self.definition.hover == Some(self.pointer)
            && self.definition_area()
        {
            self.definition_hover();
        }
    }

    pub(super) fn definition_key(&mut self, event: &KeyEvent) -> bool {
        if event.state != ElementState::Pressed
            || matches!(
                &event.logical_key,
                Key::Named(K::Alt | K::Control | K::Meta | K::Shift)
            )
        {
            return false;
        }
        let pending = self.definition.press.take().is_some();
        let active = self.app.cancel_definition();
        if (pending || active)
            && event.logical_key == K::Escape
            && self.app.focus == Focus::Code
            && self.app.ui.palette.with_untracked(String::is_empty)
        {
            self.cancel_text_drag();
            return true;
        }
        false
    }

    fn source_under_pointer(&mut self) -> Option<Source> {
        if self.app.focus != Focus::Code
            || !self.definition_area()
            || self.over_peer()
            || self.app.over_hover(self.pointer)
        {
            return None;
        }
        let r = self.app.bounds;
        let (x, y) = (self.pointer.0 - r.x, self.pointer.1 - r.y);
        let vp = self.app.ui.viewport;
        if vp.map_at(r.width, x)
            || vp.pinned(y).is_some()
            || vp.test_at(x, y)
            || vp.inline_at((x, y)).is_some()
            || vp.inline_point_at(x, y).is_some()
        {
            return None;
        }
        let right = self.app.panes.right;
        let swapped = self.app.multi_cursor_ctrl(false);
        let (doc, ed) = self.app.active()?;
        let (_, line, _, false) = viewport::glyph_at(doc, ed, x, y)? else {
            return None;
        };
        Some(Source {
            doc: doc.id,
            revision: doc.revision,
            right,
            swapped,
            line,
            scroll: (ed.top, ed.left),
            selection: (ed.head, ed.anchor),
            layout: ed.layout_key(),
        })
    }

    pub(super) fn begin_definition_press(&mut self) -> bool {
        let Some(source) = self.source_under_pointer() else {
            return false;
        };
        self.clicks.last = None;
        self.drag = false;
        self.definition.press = Some(Press {
            source: Some(source),
            point: self.pointer,
        });
        true
    }

    pub(super) fn clear_definition_press(&mut self) {
        self.definition.press = None;
    }

    pub(super) fn leave_definition(&mut self) {
        self.definition.hover = None;
        self.app.cancel_definition();
    }

    // true consumes an executed or invalidated press. false permits a normal
    // click (or a selection collapse) when no definition provider is available.
    pub(super) fn finish_definition_press(&mut self) -> bool {
        let Some(press) = self.definition.press.take() else {
            return false;
        };
        let (trigger, side) = self.editor_modifiers(false);
        if !trigger || press.source.is_none() || press.source != self.source_under_pointer() {
            return true;
        }
        self.app.definition_click(self.pointer, side)
    }

    pub(super) fn intercept_definition(&mut self, event: &WindowEvent, scale: f64) -> bool {
        match event {
            WindowEvent::PointerMoved { position, .. } => {
                self.pointer = (position.x / scale, position.y / scale);
                if let Some(press) = &mut self.definition.press {
                    if self.pointer != press.point {
                        press.source = None;
                    }
                    // An existing selection still owns the copy-drag path.
                    return self.text_drag.is_none();
                }
                if self.app.over_hover(self.pointer) {
                    return false;
                }
                if !self.definition_idle() || !self.definition_area() {
                    self.leave_definition();
                }
                return false;
            }
            WindowEvent::PointerButton {
                state,
                button,
                position,
                ..
            } => {
                self.definition.button_down = *state == ElementState::Pressed;
                if !self.definition.button_down {
                    if self.definition.press.is_some()
                        && self.text_drag.is_none()
                        && button.clone().mouse_button() == Some(MouseButton::Left)
                    {
                        self.pointer = (position.x / scale, position.y / scale);
                        if !self.finish_definition_press() {
                            self.place(false);
                        }
                        return true;
                    }
                    return false;
                }
                if self
                    .app
                    .over_hover((position.x / scale, position.y / scale))
                {
                    // Let Glory route clicks within a definition preview
                    // instead of dismissing it and clicking the text below.
                    self.clear_definition_press();
                    self.definition.hover = None;
                    return false;
                }
            }
            WindowEvent::Focused(focused) => {
                self.definition.blurred = !*focused;
                if *focused {
                    return false;
                }
                self.definition.button_down = false;
            }
            WindowEvent::PointerLeft { .. } => self.definition.button_down = false,
            // A wheel inside the preview scrolls the card, not its document.
            WindowEvent::MouseWheel { .. } if self.app.over_hover(self.pointer) => return false,
            WindowEvent::SurfaceResized(_)
            | WindowEvent::CloseRequested
            | WindowEvent::MouseWheel { .. } => {}
            WindowEvent::Ime(Ime::Commit(s) | Ime::Preedit(s, _)) if !s.is_empty() => {}
            _ => return false,
        }
        self.clear_definition_press();
        self.leave_definition();
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ModifiersState as M;
    use wingy::event::{ButtonSource, PointerSource};

    fn editor(test: impl FnOnce(&mut WindowHost)) {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut host = WindowHost::new(App::setup_definition_test(&win, tmp.path()));
        test(&mut host);
    }

    fn cell(col: usize, row: usize) -> (f64, f64) {
        (
            (40. + viewport::x(col) + 1.) * 1.5,
            (70. + viewport::TOP + row as f64 * viewport::LINE + 5.) * 1.5,
        )
    }

    fn motion(host: &mut WindowHost, col: usize, row: usize) {
        host.intercept(
            &WindowEvent::PointerMoved {
                device_id: None,
                position: cell(col, row).into(),
                primary: true,
                source: PointerSource::Mouse,
            },
            1.5,
        );
    }

    fn button(host: &mut WindowHost, state: ElementState, col: usize, row: usize) -> bool {
        host.intercept(
            &WindowEvent::PointerButton {
                device_id: None,
                primary: true,
                state,
                position: cell(col, row).into(),
                button: ButtonSource::Mouse(MouseButton::Left),
                is_macos_activation_click: false,
            },
            1.5,
        )
    }

    fn change(host: &mut WindowHost, mods: M) {
        let before = std::mem::replace(&mut host.mods, mods);
        host.definition_modifiers(before);
    }

    fn escape(host: &mut WindowHost) {
        let key = Key::Named(K::Escape);
        assert!(host.key(&KeyEvent {
            physical_key: PhysicalKey::Code(KeyCode::Escape),
            key_without_modifiers: key.clone(),
            logical_key: key,
            text: None,
            text_with_all_modifiers: None,
            location: wingy::keyboard::KeyLocation::Standard,
            state: ElementState::Pressed,
            repeat: false,
        }));
    }

    #[test]
    fn motion_and_stationary_modifier_use_the_same_trigger_and_cancel_on_loss() {
        editor(|host| {
            let from = host.app.location();
            motion(host, 1, 0);
            assert_eq!(host.app.definition_requested(), None);
            change(host, M::CONTROL);
            let token = host.app.definition_requested().unwrap();
            motion(host, 3, 0);
            assert_eq!(host.app.definition_requested(), Some(token));
            change(host, M::empty());
            assert_eq!(host.app.definition_requested(), None);
            change(host, M::META);
            assert!(host.app.definition_requested().is_some());
            escape(host);
            assert_eq!(host.app.definition_requested(), None);
            motion(host, 6, 0);
            assert!(host.app.definition_requested().is_some());
            host.intercept(&WindowEvent::Focused(false), 1.5);
            assert_eq!(host.app.definition_requested(), None);
            host.intercept(&WindowEvent::Focused(true), 1.5);
            change(host, M::CONTROL);
            assert_eq!(host.app.definition_requested(), None);
            assert_eq!(host.app.location(), from);
        });
    }

    #[test]
    fn keyboard_request_survives_modifier_release_but_not_escape() {
        editor(|host| {
            change(host, M::CONTROL);
            host.app.show_definition_preview().unwrap();
            change(host, M::empty());
            assert!(host.app.keyboard_definition());
            escape(host);
            assert!(!host.app.keyboard_definition());
        });
    }

    #[test]
    fn same_line_release_uses_the_released_glyph_and_side_modifier_without_placing() {
        for side in [false, true] {
            editor(|host| {
                let from = host.app.location();
                change(host, M::CONTROL);
                assert!(button(host, ElementState::Pressed, 2, 0));
                assert_eq!(host.app.pending_definition(), None);
                if side {
                    change(host, M::CONTROL | M::ALT);
                }
                assert!(button(host, ElementState::Released, 7, 0));
                assert_eq!(host.app.pending_definition(), Some(((1, 8), side)));
                assert_eq!(host.app.location(), from);
            });
        }
    }

    #[test]
    fn definition_press_expires_after_drag_scroll_edit_focus_or_trigger_loss() {
        for reason in 0..7 {
            editor(|host| {
                change(host, M::CONTROL);
                assert!(button(host, ElementState::Pressed, 2, 0));
                match reason {
                    0 => motion(host, 6, 0),
                    1 => {
                        change(host, M::empty());
                        change(host, M::CONTROL);
                    }
                    2 => {
                        host.intercept(&WindowEvent::Focused(false), 1.5);
                    }
                    3 => host.app.active().unwrap().1.left = 1,
                    4 => {
                        let (doc, ed) = host.app.active().unwrap();
                        ed.insert(doc, "new ");
                    }
                    5 => escape(host),
                    _ => {}
                }
                button(host, ElementState::Released, 2, usize::from(reason == 6));
                assert!(host.definition.press.is_none());
                assert_eq!(host.app.pending_definition(), None);
            });
        }
    }

    #[test]
    fn cursor_setting_swaps_only_editor_links_and_cursor_toggles() {
        editor(|host| {
            let config = host.app.root.join(".vscode");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(
                config.join("settings.json"),
                r#"{"editor.multiCursorModifier":"ctrlCmd"}"#,
            )
            .unwrap();
            host.app.reload_editor_settings();
            motion(host, 6, 0);
            change(host, M::CONTROL);
            assert_eq!(host.app.definition_requested(), None);
            assert!(link_modifier(host.mods)); // Terminal links keep Ctrl.
            assert!(button(host, ElementState::Pressed, 6, 0));
            button(host, ElementState::Released, 6, 0);
            assert_eq!(host.app.active().unwrap().1.selection_count(), 2);
            change(host, M::ALT);
            motion(host, 1, 0);
            assert!(host.app.definition_requested().is_some());
            assert!(button(host, ElementState::Pressed, 1, 0));
            assert!(button(host, ElementState::Released, 1, 0));
            assert_eq!(host.app.pending_definition(), Some(((1, 2), false)));
        });
    }
}
