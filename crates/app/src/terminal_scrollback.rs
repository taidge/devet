//! Resolve grid settings for each terminal’s owning workspace.
use super::*;
use crate::terminal::settings::{DecorationSettings, InteractionSettings, ScrollbackSettings};
use crate::terminal::{Interaction, Scrollback, decorations::Settings as Decorations};
use serde_json::{Map, Value};

fn limit(settings: &Map<String, Value>) -> Scrollback {
    Scrollback::from_setting(settings.get(Scrollback::SETTING))
}

/// A missing key intentionally restores the default. Only fall back to the
/// source terminal when a settings file cannot be read, e.g. mid-save.
type GridSettings = (Scrollback, Interaction, Decorations);

pub(super) fn for_launch(root: &Path, fallback: impl FnOnce() -> GridSettings) -> GridSettings {
    match devet_config::settings::load(root) {
        Ok(settings) => (
            limit(&settings),
            Interaction::from_settings(&settings),
            Decorations::load(&settings),
        ),
        Err(_) => fallback(),
    }
}

impl App {
    pub(super) fn configure_scrollback(&mut self, settings: &Map<String, Value>) {
        let limit = limit(settings);
        let mut visible = [false; TERM_SIDES];
        let slots: [_; TERM_SIDES] = std::array::from_fn(|side| self.bottom.visible(side));
        // A hidden or exited terminal still owns a browsable grid. Update all
        // affected grids before invalidating any of the workbench snapshots.
        for (index, tab) in self.bottom.tabs.iter_mut().enumerate() {
            if tab.root != self.root || !tab.term.set_scrollback(limit) {
                continue;
            }
            tab.mouse.reset_wheel();
            tab.navigation.clear();
            tab.flash = None;
            tab.find.retention_changed();
            for (side, slot) in slots.iter().enumerate() {
                if *slot == Some(index) {
                    visible[side] = true;
                }
            }
        }
        if !visible.contains(&true) {
            return;
        }

        // A selection is a frozen grid. Drop it only for the affected PTY.
        // Command/output pickers own read-only snapshots independently and
        // validate the revision again before any live navigation.
        if visible[self.bottom.side()] {
            self.close_terminal_menu();
            self.hide_term_suggest();
            self.clear_term_selection();
            self.sync_term_find();
        }
        if self
            .bottom
            .hot_link
            .as_ref()
            .is_some_and(|hot| visible[hot.side])
        {
            self.hover_terminal_link(None);
        }
        for (side, slot) in slots.into_iter().enumerate() {
            if visible[side] {
                self.ui.tools.panes[side].hover_sticky(false);
                if let Some(index) = slot.filter(|i| *i != self.bottom.active) {
                    self.refresh_term_find(index);
                }
            }
        }
        self.term_frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn launch_resolves_by_root_and_only_inherits_on_unreadable_settings() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let nested = root.join("nested");
        let path = root.join(".vscode/settings.json");
        fs::create_dir_all(root.join(".vscode")).unwrap();
        fs::create_dir_all(nested.join(".vscode")).unwrap();
        fs::write(
            nested.join(".vscode/settings.json"),
            r#"{"terminal.integrated.scrollback":0}"#,
        )
        .unwrap();
        fs::write(
            &path,
            r#"{
                // Command history has a separate limit.
                "terminal.integrated.shellIntegration.history": 12,
                "terminal.integrated.scrollback": 4321,
                "terminal.integrated.cursorStyle": "line",
            }"#,
        )
        .unwrap();
        let previous = for_launch(root, || panic!("valid JSONC"));
        assert_eq!(previous.0.lines(), 4321);
        assert_eq!(previous.1.cursor.shape, crate::terminal::CursorShape::Line);
        let fallback = || previous.clone();
        assert_eq!(
            for_launch(&nested, fallback),
            (
                Scrollback::new(0),
                Interaction::default(),
                Decorations::default()
            )
        );

        fs::write(&path, "{").unwrap();
        assert_eq!(for_launch(root, fallback), previous);
        assert_eq!(for_launch(root, Default::default).0.lines(), 1000);
        fs::write(&path, r#"{"terminal.integrated.scrollback":"bad"}"#).unwrap();
        assert_eq!(for_launch(root, fallback), GridSettings::default());
        fs::remove_file(path).unwrap();
        assert_eq!(for_launch(root, fallback), GridSettings::default());
    }
}
