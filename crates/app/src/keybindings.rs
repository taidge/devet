use super::*;
use devet_config::keys::{Bindings, Context, Dispatch};
use wingy::keyboard::KeyCode;

const PARAMETER_COMMANDS: &[(&str, &str)] = &[
    (
        "editor.action.triggerParameterHints",
        "Show Parameter Hints",
    ),
    ("closeParameterHints", "Close Parameter Hints"),
    ("showPrevParameterHint", "Previous Parameter Hint"),
    ("showNextParameterHint", "Next Parameter Hint"),
];

fn parameter_command(command: &str) -> bool {
    command == "signature" || PARAMETER_COMMANDS.iter().any(|(id, _)| *id == command)
}

impl App {
    pub(super) fn edit_keys(&mut self) -> Result<(), String> {
        let path = self.key_file.clone().ok_or("User directory unavailable")?;
        if !path.exists() {
            std::fs::create_dir_all(path.parent().ok_or("No settings folder")?)
                .map_err(|e| e.to_string())?;
            let mut content = String::from(
                "[\n  // Editor shortcuts, for example\n  // { \"key\": \"ctrl+k ctrl+d\", \"command\": \"format\" }\n]\n\n// Available commands\n",
            );
            for (id, label, _) in COMMANDS {
                content.push_str(&format!("// {id:<20} {label}\n"));
            }
            for (id, label) in PARAMETER_COMMANDS {
                content.push_str(&format!("// {id:<20} {label}\n"));
            }
            workspace::save(&path, &content, None)?;
        }
        self.open(path, None)
    }
    pub(super) fn reload_keys(&mut self) -> Result<(), String> {
        let path = self.key_file.as_ref().ok_or("User directory unavailable")?;
        self.bindings = if path.try_exists().map_err(|e| e.to_string())? {
            Bindings::parse_with_args(
                &workspace::read(path)?,
                |s| {
                    COMMANDS.iter().any(|(id, _, _)| *id == s)
                        || s == "editor.action.revealDefinition"
                        || parameter_command(s)
                },
                services::location_command,
            )
            .map_err(|e| format!("keybindings.json · {e}"))?
        } else {
            Bindings::default()
        };
        self.status("Keyboard shortcuts loaded");
        Ok(())
    }
    pub(super) fn user_shortcut(
        &mut self,
        code: KeyCode,
        ctrl: bool,
        alt: bool,
        shift: bool,
    ) -> bool {
        if matches!(
            code,
            KeyCode::ControlLeft
                | KeyCode::ControlRight
                | KeyCode::AltLeft
                | KeyCode::AltRight
                | KeyCode::ShiftLeft
                | KeyCode::ShiftRight
                | KeyCode::MetaLeft
                | KeyCode::MetaRight
        ) {
            return false;
        }
        let physical = format!("{code:?}");
        let key = match code {
            KeyCode::ArrowUp => "up",
            KeyCode::ArrowDown => "down",
            _ => physical
                .strip_prefix("Key")
                .or_else(|| physical.strip_prefix("Digit"))
                .unwrap_or(&physical),
        };
        // Normal text cannot start or finish a user shortcut. Do not query
        // the language service context on every character typed.
        if !ctrl && !alt && (key.len() == 1 || code == KeyCode::Space) {
            self.bindings.cancel();
            return false;
        }
        let key = format!(
            "{}{}{}{}",
            if ctrl { "ctrl+" } else { "" },
            if alt { "alt+" } else { "" },
            if shift { "shift+" } else { "" },
            key.to_ascii_lowercase()
        );
        let (visible, multiple, provider) = self.parameter_hint_context();
        let context = Context {
            editor_text_focus: self.focus == Focus::Code,
            parameter_hints_visible: visible,
            parameter_hints_multiple_signatures: multiple,
            editor_has_signature_help_provider: provider,
        };
        let embedded = self.reference_editing() || self.hierarchy_editing();
        match self
            .bindings
            .dispatch_filtered(&key, std::time::Instant::now(), context, |cmd| {
                !embedded || parameter_command(cmd)
            }) {
            Dispatch::Pass => return false,
            Dispatch::Prefix(prefix) => {
                self.status(format!("{prefix} · waiting for second shortcut"))
            }
            Dispatch::Cancelled => self.status("Shortcut cancelled"),
            Dispatch::WithArgs(command, args) => {
                self.status("Ready");
                if let Err(e) = self.run_location_command(&command, &args) {
                    self.status(e)
                }
            }
            Dispatch::Command(command) => {
                self.status("Ready");
                if let Err(e) = self.act(Action::Cmd(command)) {
                    self.status(e)
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_shortcuts_follow_the_active_signature_without_running_editor_commands() {
        let temp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = App::setup_reference_peek(&win, temp.path());
        assert!(app.focus_reference_editor(true));
        let file = app.root.join("keybindings.json");
        app.key_file = Some(file.clone());
        std::fs::write(&file, r#"[
            {"key":"ctrl+shift+space","command":"editor.action.triggerParameterHints","when":"editorTextFocus && editorHasSignatureHelpProvider"},
            {"key":"ctrl+alt+s","command":"signature"},
            {"key":"down","command":"showNextParameterHint","when":"editorTextFocus && parameterHintsVisible && parameterHintsMultipleSignatures"},
            {"key":"alt+up","command":"showPrevParameterHint","when":"parameterHintsVisible"},
            {"key":"escape","command":"closeParameterHints","when":"parameterHintsVisible"},
            {"key":"ctrl+k ctrl+n","command":"new"},
            {"key":"f7","command":"new"}
        ]"#).unwrap();
        app.reload_keys().unwrap();
        assert_eq!(app.bindings.shortcut("signature"), Some("ctrl+alt+s"));
        assert_eq!(
            app.bindings.shortcut("editor.action.triggerParameterHints"),
            Some("ctrl+shift+space")
        );
        let before = app.tabs.docs.len();
        assert!(!app.user_shortcut(KeyCode::KeyK, true, false, false));
        assert!(!app.user_shortcut(KeyCode::F7, false, false, false));
        assert_eq!(app.tabs.docs.len(), before);
        assert!(!app.user_shortcut(KeyCode::ArrowDown, false, false, false));
        app.setup_embedded_help(true);
        assert!(app.user_shortcut(KeyCode::ArrowDown, false, false, false));
        assert_eq!(
            app.embedded_signature_context().unwrap()["activeSignature"],
            1
        );
        assert!(app.user_shortcut(KeyCode::ArrowUp, false, true, false));
        assert_eq!(
            app.embedded_signature_context().unwrap()["activeSignature"],
            0
        );
        std::fs::write(&file, r#"[{"key":"f9","command":"closeParameterHints","when":"editorTextFocus && otherFlag"}]"#).unwrap();
        assert!(app.reload_keys().is_err());
        assert!(app.user_shortcut(KeyCode::Escape, false, false, false));
        assert!(!app.signature_active());
        assert!(!app.user_shortcut(KeyCode::Escape, false, false, false));
        assert!(app.reference_editing());
    }

    #[test]
    fn user_location_bindings_deliver_arrays_to_the_native_preview_only() {
        let temp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = App::setup_reference_peek(&win, temp.path());
        app.close_reference();
        let file = app.root.join("keybindings.json");
        app.key_file = Some(file.clone());
        let uri = url::Url::from_file_path(app.location().unwrap().path).unwrap();
        let data = serde_json::json!([{
            "key":"ctrl+k f12",
            "command":"editor.action.peekLocations",
            "args":[uri.as_str(),{"lineNumber":1,"column":1},[
                {"uri":uri.as_str(),"range":{"startLineNumber":2,"startColumn":1,"endLineNumber":2,"endColumn":5}}
            ]]
        }]);
        std::fs::write(&file, data.to_string()).unwrap();
        app.reload_keys().unwrap();
        assert!(app.user_shortcut(KeyCode::KeyK, true, false, false));
        assert!(app.user_shortcut(KeyCode::F12, false, false, false));
        assert!(app.reference_visible(), "{}", app.ui.status.get_untracked());
        app.cmd("openReference").unwrap();
        assert_eq!(app.location().unwrap().line, 2);
        let mut invalid = data;
        invalid[0]["command"] = serde_json::json!("gitPush");
        std::fs::write(&file, invalid.to_string()).unwrap();
        assert!(app.reload_keys().is_err());
    }

    #[test]
    fn user_keybindings_reload_keep_last_valid_and_dispatch() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        let file = temp.path().join("keybindings.json");
        app.key_file = Some(file.clone());
        app.edit_keys().unwrap();
        app.reload_keys().unwrap();
        std::fs::write(&file, r#"[{"key":"ctrl+k ctrl+d","command":"new"}]"#).unwrap();
        app.reload_keys().unwrap();
        std::fs::write(&file, "invalid").unwrap();
        assert!(app.reload_keys().is_err());
        let before = app.tabs.docs.len();
        assert!(app.user_shortcut(KeyCode::KeyK, true, false, false));
        assert!(app.user_shortcut(KeyCode::KeyD, true, false, false));
        assert_eq!(app.tabs.docs.len(), before + 1);
    }
}
