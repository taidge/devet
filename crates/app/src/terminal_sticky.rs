use super::*;
use crate::terminal::{links::View, sticky_scroll::StickyScroll};
use devet_storage::TerminalStickyScroll;
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    configured: Option<bool>,
    pub enabled: bool,
    pub max_lines: usize,
    pub ignored: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            configured: None,
            enabled: true,
            max_lines: 5,
            ignored: [
                "clear",
                "cls",
                "clear-host",
                "agent",
                "agy",
                "copilot",
                "claude",
                "codex",
                "gemini",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        }
    }
}

impl Settings {
    pub(super) fn reload(&mut self, settings: &Map<String, Value>) -> bool {
        let mut next = Self::default();
        next.configured = settings
            .get("terminal.integrated.stickyScroll.enabled")
            .and_then(Value::as_bool);
        // Saving unrelated settings must not undo the local toggle. An
        // explicit change to the workspace switch takes precedence.
        next.enabled = if next.configured == self.configured {
            self.enabled
        } else {
            next.configured.unwrap_or(true)
        };
        if let Some(lines) = settings
            .get("terminal.integrated.stickyScroll.maxLineCount")
            .and_then(Value::as_f64)
        {
            next.max_lines = lines.clamp(1., 10.) as usize;
        }
        if let Some(commands) = settings
            .get("terminal.integrated.stickyScroll.ignoredCommands")
            .and_then(Value::as_array)
        {
            next.ignored = commands
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if *self == next {
            return false;
        }
        *self = next;
        true
    }

    pub(super) fn project(&self, tab: &Session, view: View) -> Option<StickyScroll> {
        if !self.enabled || view.alternate || view.top == view.base || view.rows < 3 {
            return None;
        }
        tab.term
            .source()
            .sticky_scroll(view, self.max_lines, &self.ignored)
    }
}

impl App {
    pub(in crate::app) fn saved_terminal_sticky(&self) -> Option<TerminalStickyScroll> {
        let settings = &self.bottom.sticky;
        (settings.enabled != settings.configured.unwrap_or(true)).then_some(TerminalStickyScroll {
            configured: settings.configured,
            enabled: settings.enabled,
        })
    }

    pub(in crate::app) fn restore_terminal_sticky(&mut self, saved: Option<TerminalStickyScroll>) {
        if let Some(toggle) =
            saved.filter(|toggle| toggle.configured == self.bottom.sticky.configured)
        {
            self.bottom.sticky.enabled = toggle.enabled;
            self.term_frame();
        }
    }

    pub(super) fn close_sticky_menu(&self) {
        if self
            .ui
            .tools
            .menu
            .with_untracked(|menu| menu.as_ref().is_some_and(|m| m.sticky))
        {
            self.close_terminal_menu();
        }
    }

    pub(in crate::app) fn toggle_terminal_sticky(&mut self) {
        self.close_sticky_menu();
        let enabled = !self.bottom.sticky.enabled;
        self.bottom.sticky.enabled = enabled;
        self.term_frame();
        self.status(if enabled {
            "Terminal Sticky Scroll enabled"
        } else {
            "Terminal Sticky Scroll disabled"
        });
    }

    pub(in crate::app) fn over_terminal_sticky(&self, side: usize, point: (f64, f64)) -> bool {
        self.ui
            .tools
            .panes
            .get(side)
            .is_some_and(|pane| pane.sticky_at(self.bottom.bounds[side], point))
    }

    pub(in crate::app) fn hover_terminal_sticky(&self, target: Option<usize>) {
        for (side, pane) in self.ui.tools.panes.into_iter().enumerate() {
            pane.hover_sticky(target == Some(side));
        }
    }

    // The rendered cell may belong to a previous PTY or an earlier scroll
    // offset. Validate even when the grid revision has not changed.
    pub(super) fn sticky_target(&self, side: usize) -> Option<StickyScroll> {
        let tab = &self.bottom.tabs[self.visible_terminal_index(side)?];
        let pane = self.ui.tools.panes[side];
        // Compare the two source snapshots before display contrast or hover tint.
        let (session, shown) = pane.sticky_source()?;
        if session != tab.id
            || pane.link_view() != shown.view
            || !self.ui.palette.get_untracked().is_empty()
            || self.process_open()
        {
            return None;
        }
        let current = self.bottom.sticky.project(tab, shown.view)?;
        (current == shown).then_some(current)
    }

    pub(super) fn press_terminal_sticky(&mut self, side: usize, reveal: bool) -> Option<View> {
        let sticky = self.sticky_target(side)?;
        let index = self.visible_terminal_index(side)?;
        self.hover_terminal_link(None);
        self.hover_terminal_sticky(None);
        if index != self.bottom.active {
            self.clear_term_selection();
            self.bottom.select(index);
            self.terminal_tabs();
            self.sync_term_find();
        }
        if reveal {
            self.reset_term_mark(side);
            let tab = &mut self.bottom.tabs[index];
            tab.mouse.reset_wheel();
            tab.term.reveal(sticky.reveal.0, sticky.view.revision);
            tab.flash = Some(sticky.reveal.0);
            if tab.exit.is_some() {
                self.schedule_terminal_timeout();
            }
            self.flash_term_command();
        }
        self.focus(Focus::Terminal);
        Some(sticky.view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sticky_settings_reload_without_starting_a_shell_or_overwriting_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".vscode/settings.json");
        fs::create_dir(path.parent().unwrap()).unwrap();
        let config = r#"{
            // Keep an empty ignore list distinct from using the defaults.
            "terminal.integrated.stickyScroll.maxLineCount": 12,
            "terminal.integrated.stickyScroll.ignoredCommands": [],
        }"#;
        fs::write(&path, config).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        let store = devet_storage::Store::at(dir.path().join("local"));
        app.store = Some(store.clone());
        app.reload_terminal_settings();
        assert_eq!(app.bottom.sticky.max_lines, 10);
        assert!(app.bottom.sticky.ignored.is_empty());
        app.cmd("termToggleStickyScroll").unwrap();
        app.reload_terminal_settings();
        assert!(!app.bottom.sticky.enabled);
        app.remember_checked().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), config);
        let restored = || {
            let win = WindowApp::new();
            let mut other = create(&win, dir.path());
            other.store = Some(store.clone());
            other.reload_terminal_settings();
            other.restore(false);
            other.bottom.sticky.enabled
        };
        assert!(!restored());
        fs::write(&path, "{").unwrap();
        app.reload_terminal_settings();
        assert!(!app.bottom.sticky.enabled);
        assert_eq!(app.bottom.sticky.max_lines, 10);
        fs::write(
            &path,
            r#"{
            "terminal.integrated.stickyScroll.enabled": true,
            "terminal.integrated.stickyScroll.maxLineCount": 0,
            "terminal.integrated.stickyScroll.ignoredCommands": [4, "MyTest"]
        }"#,
        )
        .unwrap();
        app.reload_terminal_settings();
        assert!(app.bottom.sticky.enabled && restored());
        assert_eq!(app.bottom.sticky.max_lines, 1);
        assert_eq!(app.bottom.sticky.ignored, ["MyTest"]);
        assert!(app.saved_terminal_sticky().is_none());
        assert!(app.bottom.tabs.is_empty());
    }

    #[test]
    fn sticky_setting_types_and_workspace_switch_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".vscode/settings.json");
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"{
            "terminal.integrated.stickyScroll.enabled": false,
            "terminal.integrated.stickyScroll.maxLineCount": "7",
            "terminal.integrated.stickyScroll.ignoredCommands": "clear"
        }"#,
        )
        .unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        app.open_terminal_settings();
        assert!(!app.bottom.sticky.enabled);
        assert_eq!(app.bottom.sticky.max_lines, 5);
        assert_eq!(app.bottom.sticky.ignored, Settings::default().ignored);
        app.cmd("termToggleStickyScroll").unwrap();
        assert!(app.saved_terminal_sticky().unwrap().enabled);
        app.cmd("termToggleStickyScroll").unwrap();
        assert!(app.saved_terminal_sticky().is_none());
        fs::remove_file(path).unwrap();
        app.open_terminal_settings();
        assert_eq!(app.bottom.sticky, Settings::default());
    }
}
