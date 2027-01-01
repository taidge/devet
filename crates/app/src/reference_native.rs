//! Reference preview shortcuts share the code editor's native focus.
//! Keep navigation local to the tree without turning it into an input field.
use super::*;

pub(super) fn starts_focus_chord(event: &KeyEvent, mods: ModifiersState) -> bool {
    (mods.control_key() || mods.meta_key())
        && !mods.alt_key()
        && !mods.shift_key()
        && (event.physical_key == PhysicalKey::Code(KeyCode::KeyK)
            || matches!(&event.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("k")))
}

fn command(
    event: &KeyEvent,
    mods: ModifiersState,
    visible: bool,
    tree: bool,
    chord: bool,
) -> Option<&'static str> {
    let ctrl = mods.control_key() || mods.meta_key();
    let shift = mods.shift_key();
    let alt = mods.alt_key();
    if chord && !shift && !alt && event.logical_key == K::F12 {
        return Some("editor.action.revealDefinitionAside");
    }
    if visible && !alt {
        if !ctrl && matches!(event.logical_key, Key::Named(K::F4 | K::F12)) {
            return Some(if shift {
                "goToPreviousReference"
            } else {
                "goToNextReference"
            });
        }
        if (tree && !ctrl && event.logical_key == K::Tab)
            || (chord && !shift && event.logical_key == K::F2)
        {
            return Some("togglePeekWidgetFocus");
        }
        if tree && !shift {
            if event.logical_key == K::Enter {
                return Some(if ctrl {
                    "openReferenceToSide"
                } else {
                    "revealReference"
                });
            }
            if !ctrl {
                return Some(match event.logical_key {
                    Key::Named(K::ArrowUp) => "referenceUp",
                    Key::Named(K::ArrowDown) => "referenceDown",
                    Key::Named(K::Home) => "referenceHome",
                    Key::Named(K::End) => "referenceEnd",
                    Key::Named(K::PageUp) => "referencePageUp",
                    Key::Named(K::PageDown) => "referencePageDown",
                    Key::Named(K::ArrowLeft) => "referenceLeft",
                    Key::Named(K::ArrowRight) => "referenceRight",
                    _ => return None,
                });
            }
        }
    }
    if event.logical_key != K::F12 {
        return None;
    }
    match (ctrl, alt, shift) {
        (false, false, false) => Some("definition"),
        (false, false, true) => Some("editor.action.goToReferences"),
        (false, true, false) => Some("editor.action.peekDefinition"),
        (true, false, false) => Some("editor.action.goToImplementation"),
        (true, false, true) => Some("editor.action.peekImplementation"),
        _ => None,
    }
}

impl WindowHost {
    fn reference_input(&self) -> bool {
        self.app.focus == Focus::Code
            && self.app.tabs.active.is_some()
            && self.app.ui.palette.with_untracked(String::is_empty)
            && !self.app.diff_open()
            && self.app.terminal_editor_id().is_none()
            && !self.app.suggesting()
    }

    pub(super) fn reference_list_input(&self) -> bool {
        self.reference_input() && self.app.reference_visible() && self.app.reference_tree_focused()
    }

    pub(super) fn reference_key(&mut self, event: &KeyEvent, chord: bool) -> bool {
        if !self.reference_input() {
            return false;
        }
        // Escape can cancel the initial request before the tree exists.
        if event.logical_key == K::Escape
            && !self.mods.alt_key()
            && !self.mods.control_key()
            && !self.mods.meta_key()
        {
            return self.app.close_reference() || self.app.cancel_symbols();
        }
        let visible = self.app.reference_visible();
        if !visible
            && !chord
            && self.mods.is_empty()
            && event.logical_key == K::F12
            && self.app.has_symbol_navigation()
        {
            if !event.repeat {
                self.command("editor.gotoNextSymbolFromResult");
            }
            return true;
        }
        if starts_focus_chord(event, self.mods) {
            self.reference_prefix = Some(Instant::now());
            self.app.status(if visible {
                "Ctrl+K · F2 to switch reference focus · F12 to open definition to the side"
            } else {
                "Ctrl+K · F12 to open definition to the side"
            });
            return true;
        }
        let Some(cmd) = command(
            event,
            self.mods,
            visible,
            self.app.reference_tree_focused(),
            chord,
        ) else {
            return false;
        };
        if !event.repeat
            || matches!(
                cmd,
                "referenceUp"
                    | "referenceDown"
                    | "referenceHome"
                    | "referenceEnd"
                    | "referencePageUp"
                    | "referencePageDown"
                    | "referenceLeft"
                    | "referenceRight"
                    | "goToNextReference"
                    | "goToPreviousReference"
            )
        {
            if event.logical_key == K::Enter {
                self.suggest_accept_key = Some(event.physical_key);
            }
            self.command(cmd);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingy::keyboard::ModifiersState as M;

    fn press(code: KeyCode, key: Key) -> KeyEvent {
        KeyEvent {
            physical_key: PhysicalKey::Code(code),
            key_without_modifiers: key.clone(),
            logical_key: key,
            text: None,
            text_with_all_modifiers: None,
            location: wingy::keyboard::KeyLocation::Standard,
            state: ElementState::Pressed,
            repeat: false,
        }
    }

    #[test]
    fn f12_shortcuts_and_reference_navigation_are_contextual() {
        let f12 = press(KeyCode::F12, Key::Named(K::F12));
        let f4 = press(KeyCode::F4, Key::Named(K::F4));
        for (mods, expected) in [
            (M::empty(), "definition"),
            (M::SHIFT, "editor.action.goToReferences"),
            (M::ALT, "editor.action.peekDefinition"),
            (M::CONTROL, "editor.action.goToImplementation"),
            (M::CONTROL | M::SHIFT, "editor.action.peekImplementation"),
        ] {
            assert_eq!(command(&f12, mods, false, false, false), Some(expected));
        }
        for event in [&f12, &f4] {
            for tree in [true, false] {
                assert_eq!(
                    command(event, M::empty(), true, tree, false),
                    Some("goToNextReference")
                );
                assert_eq!(
                    command(event, M::SHIFT, true, tree, false),
                    Some("goToPreviousReference")
                );
            }
        }
        assert_eq!(command(&f4, M::empty(), false, false, false), None);
        assert_eq!(
            command(&f12, M::empty(), false, false, true),
            Some("editor.action.revealDefinitionAside")
        );
        assert_eq!(command(&f4, M::ALT, true, true, false), None);
        for (key, name) in [
            (K::ArrowUp, "referenceUp"),
            (K::ArrowDown, "referenceDown"),
            (K::ArrowLeft, "referenceLeft"),
            (K::ArrowRight, "referenceRight"),
            (K::PageUp, "referencePageUp"),
            (K::PageDown, "referencePageDown"),
            (K::Home, "referenceHome"),
            (K::End, "referenceEnd"),
            (K::Enter, "revealReference"),
        ] {
            let event = press(KeyCode::Enter, Key::Named(key));
            assert_eq!(command(&event, M::empty(), true, true, false), Some(name));
            assert_eq!(command(&event, M::empty(), true, false, false), None);
        }
        let enter = press(KeyCode::Enter, Key::Named(K::Enter));
        assert_eq!(
            command(&enter, M::CONTROL, true, true, false),
            Some("openReferenceToSide")
        );
        assert_eq!(command(&enter, M::SHIFT, true, true, false), None);
    }

    #[test]
    fn f12_steps_the_current_result_set_and_escape_releases_it() {
        let tmp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = App::setup_reference_peek(&win, tmp.path());
        app.close_reference();
        let file = app.location().unwrap().path;
        let location = |line: usize| {
            serde_json::json!({
                "uri":url::Url::from_file_path(&file).unwrap().as_str(),
                "range":{"start":{"line":line,"character":0},"end":{"line":line,"character":4}}
            })
        };
        let args = serde_json::json!([url::Url::from_file_path(&file).unwrap().as_str(),
            {"lineNumber":1,"column":1},[location(0),location(1)],"goto"]);
        app.run_location_command("editor.action.goToLocations", args.as_array().unwrap())
            .unwrap();
        let mut host = WindowHost::new(app);
        assert!(host.app.has_symbol_navigation());
        assert!(host.key(&press(KeyCode::F12, Key::Named(K::F12))));
        assert_eq!(host.app.location().unwrap().line, 2);
        assert!(host.key(&press(KeyCode::Escape, Key::Named(K::Escape))));
        assert!(!host.app.has_symbol_navigation());
    }

    #[test]
    fn tree_focus_protects_the_document_and_does_not_capture_palette_input() {
        let tmp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut host = WindowHost::new(App::setup_reference_peek(&win, tmp.path()));
        assert!(host.reference_list_input());
        let old = host.app.tabs.current().unwrap().text.clone();
        assert!(host.key(&press(KeyCode::Backspace, Key::Named(K::Backspace))));
        assert!(host.intercept(&WindowEvent::Ime(Ime::Commit("字".into())), 1.));
        assert_eq!(host.app.tabs.current().unwrap().text, old);
        let tab = press(KeyCode::Tab, Key::Named(K::Tab));
        assert!(host.key(&tab));
        assert!(!host.app.reference_tree_focused());
        host.mods = M::CONTROL;
        assert!(host.key(&press(KeyCode::KeyK, Key::Character("k".into()))));
        host.mods = M::empty();
        assert!(host.key(&press(KeyCode::F2, Key::Named(K::F2))));
        assert!(host.app.reference_tree_focused());
        host.mods = M::CONTROL | M::SHIFT;
        assert!(host.key(&press(KeyCode::KeyP, Key::Character("P".into()))));
        assert_eq!(host.app.ui.palette.get_untracked(), "commands");
        assert!(!host.reference_list_input());
        assert!(!host.reference_key(&tab, false));
        host.mods = M::empty();
        host.command("dismiss");
        host.app.focus(Focus::Code);
        assert!(host.key(&press(KeyCode::Escape, Key::Named(K::Escape))));
        assert!(!host.app.reference_visible());
    }
}
