//! Bind a paste decision to its originating PTY generation.
use super::*;
use crate::terminal::paste::{self, PasteCheck, Warning};
use serde_json::{Map, Value};

#[derive(Default)]
pub(super) struct Settings {
    warning: Warning,
    ignore_bracketed: bool,
    pub(super) right_click: Option<&'static str>,
}

impl Settings {
    fn from_map(values: &Map<String, Value>) -> Self {
        let warning = match values.get("terminal.integrated.enableMultiLinePasteWarning") {
            Some(Value::Bool(false)) => Warning::Never,
            Some(Value::String(s)) if s == "never" => Warning::Never,
            Some(Value::String(s)) if s == "always" => Warning::Always,
            _ => Warning::Auto,
        };
        let ignore_bracketed = values
            .get("terminal.integrated.ignoreBracketedPasteMode")
            .and_then(Value::as_bool)
            == Some(true);
        let right_click = match values
            .get("terminal.integrated.rightClickBehavior")
            .and_then(Value::as_str)
        {
            Some("paste") => Some("termPaste"),
            Some("copyPaste") => Some("copyPaste"),
            Some("nothing") => Some("nothing"),
            Some("selectWord") => Some("selectWord"),
            None if cfg!(target_os = "macos") => Some("selectWord"),
            _ => None,
        };
        Self {
            warning,
            ignore_bracketed,
            right_click,
        }
    }

    pub(super) fn load(root: &Path) -> Self {
        devet_config::settings::load(root)
            .map(|values| Self::from_map(&values))
            .unwrap_or_default()
    }
}

pub(in crate::app) struct PastePlan {
    session: u64,
    workspace: PathBuf,
    text: String,
    ignore_bracketed: bool,
    expected_mode: Option<bool>,
    pub(in crate::app) remember: bool,
    pub(in crate::app) one_line: bool,
}

#[cfg(test)]
impl PastePlan {
    pub(in crate::app) fn for_test(text: &str) -> Self {
        Self {
            session: 0,
            workspace: PathBuf::new(),
            text: text.into(),
            ignore_bracketed: false,
            expected_mode: None,
            remember: false,
            one_line: false,
        }
    }
}

fn clipboard_text(
    text: Result<String, arboard::Error>,
    files: impl FnOnce() -> Result<Vec<PathBuf>, arboard::Error>,
) -> Result<String, String> {
    match text {
        Ok(text) if !text.is_empty() => return Ok(text),
        Ok(_) | Err(arboard::Error::ContentNotAvailable) => (),
        Err(e) => return Err(e.to_string()),
    }
    match files() {
        Ok(paths) => Ok(paths
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()),
        Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
        Err(e) => Err(e.to_string()),
    }
}

impl App {
    pub(in crate::app) fn paste_terminal_clipboard(&mut self) -> Result<(), String> {
        if self.bottom.term().is_none() {
            return Err("No active terminal".into());
        }
        let clipboard = self.bottom.clipboard()?;
        let text = clipboard_text(clipboard.get_text(), || clipboard.get().file_list())?;
        self.paste_terminal_text(text)
    }

    #[cfg(target_os = "linux")]
    pub(in crate::app) fn paste_terminal_selection(&mut self) -> Result<(), String> {
        use arboard::{GetExtLinux, LinuxClipboardKind};
        if self.bottom.term().is_none() {
            return Err("No active terminal".into());
        }
        let text = self
            .bottom
            .clipboard()?
            .get()
            .clipboard(LinuxClipboardKind::Primary)
            .text();
        self.paste_terminal_text(clipboard_text(text, || Ok(vec![]))?)
    }

    pub(in crate::app) fn paste_terminal_text(&mut self, text: String) -> Result<(), String> {
        if self.review.is_some() {
            return Err("Finish the current review first".into());
        }
        let tab = self.bottom.current().ok_or("No active terminal")?;
        if tab.exit.is_some() {
            return Err("Shell has exited".into());
        }
        let settings = Settings::load(&self.root);
        let warning = if self.bottom.paste_never {
            Warning::Never
        } else {
            settings.warning
        };
        // As in RSCode, the shell's mode controls the Auto decision.
        // ignoreBracketedPasteMode only affects encoding at delivery.
        let bracketed = tab.term.bracketed_paste();
        let mut plan = PastePlan {
            session: tab.id,
            workspace: self.root.clone(),
            text,
            ignore_bracketed: settings.ignore_bracketed,
            expected_mode: None,
            remember: false,
            one_line: false,
        };
        match paste::check_paste(&plan.text, bracketed, warning) {
            PasteCheck::Paste(data) => {
                if warning == Warning::Auto && bracketed && plan.text.contains('\n') {
                    plan.expected_mode = Some(true);
                }
                plan.text = data;
                self.deliver_terminal_paste(plan)
            }
            PasteCheck::Ask { count, preview } => {
                self.review(
                    Review::TerminalPaste(plan),
                    "Paste",
                    paste::paste_prompt(count, &preview),
                );
                Ok(())
            }
        }
    }

    pub(in crate::app) fn terminal_paste_focus(&self, _plan: &PastePlan) -> Focus {
        if self.active_terminal_visible() && self.bottom.term().is_some() {
            Focus::Terminal
        } else if self.diff_open() {
            Focus::Diff
        } else {
            Focus::Code
        }
    }

    pub(in crate::app) fn deliver_terminal_paste(&mut self, plan: PastePlan) -> Result<(), String> {
        let index = self
            .bottom
            .tabs
            .iter()
            .position(|t| t.id == plan.session && t.exit.is_none())
            .filter(|_| plan.workspace == self.root)
            .ok_or("Original terminal is no longer available")?;
        let text = if plan.one_line {
            paste::one_line(&plan.text)
        } else {
            plan.text
        };
        self.bottom.tabs[index].term.paste_checked(
            &text,
            plan.ignore_bracketed,
            plan.expected_mode,
        )?;
        if !text.is_empty() {
            self.bottom.tabs[index].manual_input();
        }
        if self.bottom.active != index || !self.active_terminal_visible() {
            let select = if self.bottom.tabs[index].in_editor {
                "termEditorSelect"
            } else {
                "termSelect"
            };
            self.panel_command(&format!("{select}:{}", plan.session))?;
        }
        self.clear_term_selection();
        self.reset_term_mark(self.bottom.side());
        self.focus(Focus::Terminal);
        if plan.remember {
            self.bottom.paste_never = true;
            if let Err(error) = self.remember_checked() {
                self.status(format!(
                    "Pasted. Could not save the warning preference: {error}"
                ));
            }
        }
        Ok(())
    }

    pub(in crate::app) fn reset_terminal_paste_warning(&mut self) -> Result<(), String> {
        self.bottom.paste_never = false;
        self.remember_checked().map_err(|e| e.to_string())?;
        self.status("Terminal paste warnings now follow workspace settings");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_prefers_text_and_falls_back_only_to_the_first_path() {
        use arboard::Error::ContentNotAvailable;
        assert_eq!(
            clipboard_text(Ok("text\n".into()), || panic!()).unwrap(),
            "text\n"
        );
        for text in [Ok(String::new()), Err(ContentNotAvailable)] {
            assert_eq!(
                clipboard_text(text, || Ok(vec!["a b.png".into(), "later".into()])).unwrap(),
                "a b.png"
            );
        }
        assert!(
            clipboard_text(Err(ContentNotAvailable), || Err(ContentNotAvailable))
                .unwrap()
                .is_empty()
        );
        assert!(clipboard_text(Err(arboard::Error::ClipboardOccupied), || panic!()).is_err());
    }

    #[test]
    fn settings_follow_workspace_jsonc_and_legacy_booleans() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join(".vscode/settings.json");
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        for (value, expected) in [
            ("true", Warning::Auto),
            ("false", Warning::Never),
            ("null", Warning::Auto),
            ("\"always\"", Warning::Always),
            ("\"never\"", Warning::Never),
            ("\"auto\"", Warning::Auto),
            ("\"unknown\"", Warning::Auto),
        ] {
            let body = format!(
                r#"{{
                // unrelated entries are ignored
                "other": 9, "terminal.integrated.enableMultiLinePasteWarning": {value},
                "terminal.integrated.ignoreBracketedPasteMode": true,
                "terminal.integrated.rightClickBehavior": "copyPaste",
            }}"#
            );
            std::fs::write(&path, body).unwrap();
            let settings = Settings::load(root);
            assert_eq!(settings.warning, expected);
            assert_eq!(settings.right_click, Some("copyPaste"));
            assert!(settings.ignore_bracketed);
        }
        std::fs::write(&path, "{bad").unwrap();
        let bad = Settings::load(root);
        assert_eq!(bad.warning, Warning::Auto);
        assert!(!bad.ignore_bracketed && bad.right_click.is_none());
    }
}
