//! Shell-integration decorations use the same frozen frames as the terminal.
//! Only a user action in the active workspace may change settings on disk.
use super::*;
use crate::terminal::decorations::Settings;
use crate::terminal::settings::DecorationSettings;
use serde_json::{Map, Value};
use std::cell::Cell;
#[cfg(test)]
use std::fs;

const MODE: &str = "termToggleVisibility";

#[derive(Default)]
pub(super) struct State {
    pointer: Cell<Option<Hover>>,
    picker: Option<Picker>,
    serial: u64,
}

#[derive(Clone, Copy)]
struct Hover {
    side: usize,
    session: u64,
    point: (f64, f64),
}

struct Picker {
    focus: Focus,
    root: PathBuf,
    options: Settings,
    filter: String,
}

impl App {
    pub(super) fn configure_terminal_decorations(&mut self, settings: &Map<String, Value>) {
        let next = Settings::load(settings);
        let mut repaint = false;
        for tab in &mut self.bottom.tabs {
            if tab.root == self.root && tab.decorations != next {
                tab.decorations = next;
                repaint = true;
            }
        }
        if repaint {
            self.term_frame();
        }
        if self.terminal_decorations_open()
            && let Some(picker) = self.bottom.decorations.picker.as_mut()
            && picker.options != next
        {
            picker.options = next;
            self.bottom.decorations.serial += 1;
            self.terminal_decoration_choices();
        }
    }

    pub(in crate::app) fn hover_terminal_guide(&self, target: Option<(usize, (f64, f64))>) {
        let hover = target.and_then(|(side, point)| {
            self.bottom.bounds.get(side)?;
            Some(Hover {
                side,
                point,
                session: self.bottom.session_id(side)?,
            })
        });
        self.bottom.decorations.pointer.set(hover);
        self.refresh_terminal_guide();
    }

    pub(super) fn refresh_terminal_guide(&self) {
        let cursor = &self.bottom.decorations.pointer;
        let hit = cursor.get().filter(|hover| {
            self.bottom.session_id(hover.side) == Some(hover.session)
                && self.slider_available()
                && !self.terminal_slider_dragging()
                && !(self.bottom.side() == hover.side && self.bottom.selection.is_some())
                && !self.over_terminal_sticky(hover.side, hover.point)
        });
        if hit.is_none() {
            cursor.set(None);
        }
        for (side, pane) in self.ui.tools.panes.into_iter().enumerate() {
            let row = hit.filter(|h| h.side == side).and_then(|h| {
                let rect = self.bottom.bounds[side];
                let (x, y) = h.point;
                let view = pane.link_view();
                let height = self.bottom.metrics.rh;
                let relative = y - rect.y - 6.;
                if !((rect.x..rect.x + rect.width).contains(&x)
                    && (0.0..(rect.height - 6.).min(height * view.rows as f64)).contains(&relative))
                    || view.alternate
                    || self
                        .terminal_bar(side)
                        .is_some_and(|bar| bar.contains(h.point))
                {
                    return None;
                }
                let grid = self.bottom.grid_bounds(side);
                if x >= grid.x + grid.width {
                    return None;
                }
                Some((relative / height) as usize)
            });
            pane.hover_command_guide(row);
            let finished = hit
                .filter(|h| h.side == side)
                .and_then(|h| self.finished_command_at(side, h.point))
                .filter(|target| !target.bulb)
                .and_then(|target| target.row.checked_sub(target.view.top));
            pane.hover_finished_command(finished);
        }
    }

    pub(in crate::app) fn terminal_decorations_open(&self) -> bool {
        self.bottom.decorations.picker.is_some() && self.ui.palette.with_untracked(|s| s == MODE)
    }

    pub(in crate::app) fn show_terminal_decorations(&mut self) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Err("Close the current dialog first".into());
        }
        let options = Settings::load(&devet_config::settings::load(&self.root)?);
        self.close_terminal_menu();
        self.hide_suggestions();
        self.hover_terminal_guide(None);
        self.hover_terminal_link(None);
        let focus = if self.active_terminal_visible() {
            if self.ui.tools.find.open.get_untracked() {
                Focus::TermFind
            } else {
                Focus::Terminal
            }
        } else if self.focus == Focus::Palette {
            Focus::Code
        } else {
            self.focus
        };
        self.bottom.decorations.serial += 1;
        self.bottom.decorations.picker = Some(Picker {
            focus,
            root: self.root.clone(),
            options,
            filter: String::new(),
        });
        self.choice = 0;
        set(self.ui.palette, MODE.to_owned());
        set(self.ui.filter, String::new());
        self.focus(Focus::Palette);
        self.choices();
        Ok(())
    }

    pub(in crate::app) fn terminal_decoration_choices(&mut self) -> bool {
        if !self.terminal_decorations_open() {
            return false;
        }
        let state = &mut self.bottom.decorations;
        let picker = state.picker.as_mut().unwrap();
        let filter = self.ui.filter.get_untracked();
        if filter != picker.filter {
            picker.filter = filter;
            state.serial += 1;
            self.choice = 0;
        }
        let needle = picker.filter.trim().to_lowercase();
        let mut choices = Vec::new();
        for (gutter, label, enabled) in [
            (true, "Gutter command decorations", picker.options.gutter),
            (
                false,
                "Overview ruler command decorations",
                picker.options.ruler,
            ),
        ] {
            if !label.to_lowercase().contains(&needle) {
                continue;
            }
            choices.push(Item {
                label: label.into(),
                detail: if enabled { "On" } else { "Off" }.into(),
                icon: if enabled { "ref-on" } else { "ref-off" }.into(),
                depth: 0,
                active: false,
                action: Action::TerminalDecoration(state.serial, gutter),
            });
        }
        self.choice = self.choice.min(choices.len().saturating_sub(1));
        if let Some(row) = choices.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, choices);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn dismiss_terminal_decorations(&mut self) {
        if self.terminal_decorations_open() {
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.choices, Vec::new());
            self.choice = 0;
        }
        self.bottom.decorations.picker = None;
    }

    pub(in crate::app) fn cancel_terminal_decorations(&mut self) -> bool {
        if !self.terminal_decorations_open() {
            return false;
        }
        let focus = self.bottom.decorations.picker.as_ref().unwrap().focus;
        self.dismiss_terminal_decorations();
        self.focus(focus);
        true
    }

    pub(in crate::app) fn apply_terminal_decoration(
        &mut self,
        token: u64,
        gutter: bool,
    ) -> Result<(), String> {
        let state = &self.bottom.decorations;
        let Some(picker) = state.picker.as_ref() else {
            return Ok(());
        };
        if !self.terminal_decorations_open()
            || state.serial != token
            || picker.root != self.root
            || self.ui.filter.with_untracked(|v| v != &picker.filter)
        {
            return Ok(());
        }
        let Some(index) = self.ui.choices.with_untracked(|rows| {
            rows.iter()
                .position(|row| row.action == Action::TerminalDecoration(token, gutter))
        }) else {
            return Ok(());
        };
        let mut next = picker.options;
        if gutter {
            next.gutter = !next.gutter;
        } else {
            next.ruler = !next.ruler;
        }
        self.choice = index;
        self.write_terminal_setting(
            picker.options,
            Settings::VISIBILITY,
            Value::from(next.visibility()),
        )
    }

    pub(in crate::app) fn toggle_terminal_guide(&mut self) -> Result<(), String> {
        let options = Settings::load(&devet_config::settings::load(&self.root)?);
        self.write_terminal_setting(options, Settings::GUIDE, Value::Bool(!options.guide))?;
        self.status(if options.guide {
            "Terminal command guide disabled"
        } else {
            "Terminal command guide enabled"
        });
        Ok(())
    }

    fn write_terminal_setting(
        &mut self,
        previous: Settings,
        key: &str,
        value: Value,
    ) -> Result<(), String> {
        self.persist_workspace_setting(key, value, |settings| Settings::load(settings) == previous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(root: &Path) -> Settings {
        Settings::load(&devet_config::settings::load(root).unwrap())
    }

    #[test]
    fn visibility_picker_writes_both_switches_and_ignores_old_actions() {
        let temp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, temp.path());
        let path = app.root.join(".vscode/settings.json");
        app.cmd("terminal.toggleVisibility").unwrap();
        assert!(!path.exists());
        assert_eq!(app.focus, Focus::Palette);
        let stale = app.ui.choices.get_untracked()[0].action.clone();
        for (index, expected) in [
            (0, "overviewRuler"),
            (1, "never"),
            (0, "gutter"),
            (1, "both"),
        ] {
            app.choice = index;
            app.choices();
            app.act(Action::Cmd("choose".into())).unwrap();
            assert_eq!(settings(&app.root).visibility(), expected);
            assert_eq!(app.choice, index);
            assert!(app.terminal_decorations_open());
            app.act(stale.clone()).unwrap();
            assert_eq!(settings(&app.root).visibility(), expected);
            let choices = app.ui.choices.get_untracked();
            assert_eq!(choices.len(), 2);
            for (row, checked) in choices
                .iter()
                .zip([settings(&app.root).gutter, settings(&app.root).ruler])
            {
                assert_eq!(row.detail, if checked { "On" } else { "Off" });
            }
        }
        let old = app.ui.choices.get_untracked()[0].action.clone();
        app.act(Action::Filter("ruler".into())).unwrap();
        assert_eq!(app.ui.choices.get_untracked().len(), 1);
        app.act(old).unwrap();
        assert_eq!(settings(&app.root).visibility(), "both");
        app.act(Action::Cmd("dismiss".into())).unwrap();
        assert!(!app.terminal_decorations_open());
        assert!(app.bottom.tabs.is_empty());
        app.cmd("termToggleCommandGuide").unwrap();
        assert_eq!(
            settings(&app.root),
            Settings {
                guide: false,
                ..Default::default()
            }
        );
        app.cmd("termToggleCommandGuide").unwrap();
        assert_eq!(settings(&app.root), Settings::default());
    }

    #[test]
    fn decoration_changes_reject_dirty_documents_and_stale_workspace_selections() {
        let first = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, first.path());
        let dir = app.root.join(".vscode");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let source = "{\r\n  // project settings\r\n  \"other\": 34,\r\n}\r\n";
        fs::write(&path, source).unwrap();
        app.open(path.clone(), None).unwrap();
        app.cmd(MODE).unwrap();
        app.cmd("choose").unwrap();
        let edited = fs::read_to_string(&path).unwrap();
        assert!(edited.contains("  // project settings\r\n  \"other\": 34,\r\n}"));
        app.cmd("dismiss").unwrap();
        let (doc, ed) = app.active().unwrap();
        assert_eq!(doc.original(), edited);
        ed.insert(doc, "// draft\n");
        assert!(doc.dirty());
        app.cmd(MODE).unwrap();
        assert!(app.cmd("choose").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        let delayed = app.ui.choices.get_untracked()[1].action.clone();
        app.folder(other.path().into());
        app.act(delayed).unwrap();
        assert!(!other.path().join(".vscode/settings.json").exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    }

    #[test]
    fn external_visibility_changes_require_a_fresh_choice_and_broken_json_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, tmp.path());
        app.cmd(MODE).unwrap();
        let dir = app.root.join(".vscode");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("settings.json");
        let external = serde_json::json!({(Settings::VISIBILITY):"never"}).to_string();
        fs::write(&path, &external).unwrap();
        assert!(app.cmd("choose").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
        assert_eq!(app.ui.choices.get_untracked()[0].detail, "Off");
        app.cmd("choose").unwrap();
        assert_eq!(settings(&app.root).visibility(), "gutter");
        fs::write(&path, "{").unwrap();
        assert!(app.cmd("choose").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    }
}
