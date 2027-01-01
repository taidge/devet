//! Workspace preferences and per-window overrides for lazy DAP children.
//! Keep reads out of the snapshot render path and overrides out of settings.json.
use super::*;
use devet_config::debug::{LazyMode, LazySettings};

const PICKER: &str = "debugLazyMode";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Preferences {
    settings: LazySettings,
    temporary: Option<LazyMode>,
    reader: bool,
    error: Option<String>,
}

impl Preferences {
    fn load(root: &Path, temporary: Option<LazyMode>) -> Self {
        let (settings, error) = match LazySettings::load(root) {
            Ok(value) => (value, None),
            Err(reason) => (
                LazySettings {
                    mode: LazyMode::Off,
                    ..Default::default()
                },
                Some(reason),
            ),
        };
        Self {
            settings,
            temporary,
            reader: accessibility::screen_reader(),
            error,
        }
    }

    fn mode(&self) -> LazyMode {
        self.temporary.unwrap_or(self.settings.mode)
    }

    pub(super) fn enabled(&self) -> bool {
        LazySettings {
            mode: self.mode(),
            ..self.settings
        }
        .enabled(self.reader)
    }

    pub(super) fn label(&self) -> &'static str {
        match self.mode() {
            LazyMode::Auto if self.enabled() => "Auto · On",
            LazyMode::Auto => "Auto · Off",
            LazyMode::On => "On",
            LazyMode::Off => "Off",
        }
    }

    fn detail(&self) -> String {
        let source = if self.temporary.is_some() {
            "Temporary override"
        } else {
            "Workspace settings"
        };
        let effect = if self.enabled() {
            "Getters may run automatically"
        } else {
            "Evaluate lazy children manually"
        };
        let mut text = format!("Lazy variables · {} · {source} · {effect}", self.label());
        if let Some(reason) = &self.error {
            text.push_str(&format!(" · {reason}"));
        }
        text
    }
}

impl App {
    pub(in crate::app) fn load_workspace_lazy(&mut self) {
        self.debug.lazy = Preferences::load(&self.root, None);
        self.debug.state.auto_expand_lazy = self.debug.lazy.enabled();
        self.show_lazy_mode();
    }

    pub(super) fn refreshed_lazy(&self) -> Preferences {
        Preferences::load(&self.root, self.debug.lazy.temporary)
    }

    pub(super) fn show_lazy_mode(&self) {
        let prefs = &self.debug.lazy;
        self.ui.debug.set_lazy_mode(prefs.label(), &prefs.detail());
    }

    pub(super) fn lazy_command(&mut self, cmd: &str) -> Result<(), String> {
        if cmd == PICKER {
            if self.debug.client.is_none() {
                self.debug.lazy = self.refreshed_lazy();
                self.debug.state.auto_expand_lazy = self.debug.lazy.enabled();
                self.show_lazy_mode();
            }
            self.debug.lazy_ticket = self.debug.lazy_ticket.wrapping_add(1);
            set(self.ui.palette, PICKER.into());
            set(self.ui.filter, String::new());
            self.choice = 0;
            self.lazy_choices();
            self.focus(Focus::Palette);
            return Ok(());
        }
        let mode = match cmd {
            "debugLazyOn" => Some(LazyMode::On),
            "debugLazyOff" => Some(LazyMode::Off),
            "debugLazyAuto" => Some(LazyMode::Auto),
            "debugLazyReload" => None,
            _ => return Err("Unknown lazy evaluation setting".into()),
        };
        let prefs = Preferences::load(&self.root, mode);
        let enabled = prefs.enabled();
        if self.debug.client.is_some() {
            self.debug_control(Control::AutoExpandLazy(enabled))?;
        } else {
            self.debug.state.auto_expand_lazy = enabled;
        }
        let detail = prefs.detail();
        self.debug.lazy = prefs;
        self.show_lazy_mode();
        self.status(detail);
        Ok(())
    }

    pub(super) fn lazy_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != PICKER {
            return false;
        }
        let prefs = &self.debug.lazy;
        let query = self.ui.filter.get_untracked().to_lowercase();
        let current = prefs.mode();
        let auto = LazySettings {
            mode: LazyMode::Auto,
            ..prefs.settings
        }
        .enabled(prefs.reader);
        let reload = if let Some(error) = &prefs.error {
            format!("Invalid settings · {error}")
        } else if prefs.temporary.is_some() {
            "Remove temporary override".into()
        } else {
            "Read .vscode/settings.json".into()
        };
        let options = [
            (
                "debugLazyAuto",
                Some(LazyMode::Auto),
                "Auto",
                if auto {
                    "Screen reader support · On"
                } else {
                    "Screen reader support · Off"
                },
            ),
            (
                "debugLazyOn",
                Some(LazyMode::On),
                "On",
                "Getters may run automatically",
            ),
            (
                "debugLazyOff",
                Some(LazyMode::Off),
                "Off",
                "Evaluate lazy children manually",
            ),
            (
                "debugLazyReload",
                None,
                "Reload Workspace Settings",
                reload.as_str(),
            ),
        ];
        let mut rows = Vec::new();
        for (cmd, mode, label, detail) in options {
            let selected = mode == Some(current);
            let text = format!("{label} {detail}").to_lowercase();
            if !query.split_whitespace().all(|word| text.contains(word)) {
                continue;
            }
            rows.push(Item {
                label: label.into(),
                detail: detail.into(),
                depth: 0,
                active: false,
                action: Action::DebugLazy(self.debug.lazy_ticket, cmd),
                icon: (if selected { "ref-on" } else { "ref-off" }).into(),
            });
        }
        // An exact mode must take priority over words in explanatory text.
        let rank = |item: &Item| {
            if query.trim().is_empty() {
                usize::from(item.icon != "ref-on")
            } else {
                usize::from(!item.label.to_lowercase().starts_with(query.trim()))
            }
        };
        rows.sort_by_key(rank);
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn dismiss_lazy_picker(&mut self) {
        if self.ui.palette.get_untracked() == PICKER {
            set(self.ui.palette, String::new());
            set(self.ui.choices, vec![]);
            set(self.ui.filter, String::new());
            if self.focus == Focus::Palette {
                self.focus(Focus::Code);
            }
        }
    }

    pub(in crate::app) fn choose_lazy_mode(
        &mut self,
        ticket: u64,
        command: &'static str,
    ) -> Result<(), String> {
        if self.ui.palette.get_untracked() != PICKER
            || self.debug.lazy_ticket != ticket
            || !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|row| row.action == Action::DebugLazy(ticket, command))
            })
        {
            return Err("Reopen the lazy evaluation settings".into());
        }
        self.lazy_command(command)?;
        self.dismiss_lazy_picker();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn temporary_mode_is_searchable_and_scoped_to_one_workspace() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for root in [first.path(), second.path()] {
            fs::create_dir(root.join(".vscode")).unwrap();
            fs::write(
                root.join(".vscode/settings.json"),
                r#"{"editor.accessibilitySupport":"off"}"#,
            )
            .unwrap();
        }
        let path = first.path().join(".vscode/settings.json");
        let original = fs::read(&path).unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, first.path());
        app.act(Action::Cmd(PICKER.into())).unwrap();
        assert_eq!(app.debug.lazy.label(), "Auto · Off");
        assert_eq!(app.ui.choices.get_untracked()[0].label, "Auto");
        app.act(Action::Filter("on".into())).unwrap();
        assert_eq!(app.ui.choices.get_untracked()[0].label, "On");
        let stale = app.ui.choices.get_untracked()[0].action.clone();
        app.act(Action::Cmd("choose".into())).unwrap();
        assert!(app.ui.palette.get_untracked().is_empty());
        assert!(app.refreshed_lazy().enabled());
        assert_eq!(fs::read(&path).unwrap(), original);
        app.folder(second.path().to_path_buf());
        app.cmd(PICKER).unwrap();
        assert!(app.act(stale).is_err());
        assert!(!app.debug.lazy.enabled());
        assert_eq!(app.debug.lazy.temporary, None);
    }

    #[test]
    fn reload_clears_override_and_invalid_settings_disable_automatic_getters() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".vscode")).unwrap();
        let settings = root.path().join(".vscode/settings.json");
        fs::write(&settings, r#"{"editor.accessibilitySupport":"on"}"#).unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        app.cmd("debugLazyOff").unwrap();
        assert!(!app.refreshed_lazy().enabled());
        app.cmd("debugLazyReload").unwrap();
        assert_eq!(app.debug.lazy.label(), "Auto · On");
        fs::write(
            &settings,
            r#"{"debug.autoExpandLazyVariables":"sometimes"}"#,
        )
        .unwrap();
        app.cmd("debugLazyReload").unwrap();
        assert!(!app.debug.lazy.enabled());
        assert!(
            app.debug
                .lazy
                .detail()
                .contains("debug.autoExpandLazyVariables")
        );
    }
}
