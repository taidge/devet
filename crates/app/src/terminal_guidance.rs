//! Prompt and dimension overlays belong to the displayed session, never to
//! bytes written to the PTY. A timer can only request a fresh projection.
use super::*;
use crate::terminal::{Frame, guidance::Settings, links::View};
use serde_json::{Map, Value};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct State {
    pub(super) settings: Settings,
    wake: Cell<Option<Instant>>,
}

impl State {
    // At most one wake is outstanding across all displayed panes. While
    // dragging, the deadline can move later, so the callback must re-check
    // both panels instead of blindly clearing a label.
    fn schedule(&self, bus: &Bus, deadline: Instant) -> bool {
        if self.wake.get().is_some_and(|wake| wake <= deadline) {
            return true;
        }
        let bus = bus.clone();
        if thread::Builder::new()
            .name("devet-terminal-size".into())
            .spawn(move || {
                thread::sleep(deadline.saturating_duration_since(Instant::now()));
                bus.post(Message::TermDimensions(deadline));
            })
            .is_err()
        {
            return false;
        }
        self.wake.set(Some(deadline));
        true
    }
}

impl App {
    pub(super) fn configure_terminal_guidance(&mut self, map: &Map<String, Value>) {
        let settings = Settings::load(map);
        if self.bottom.guidance.settings != settings {
            self.bottom.guidance.settings = settings;
            if !settings.resize {
                for tab in &mut self.bottom.tabs {
                    let state = tab.term.mouse_state();
                    tab.guidance.get_mut().dimensions(
                        Instant::now(),
                        state.cols,
                        state.rows,
                        settings,
                    );
                }
            }
            self.term_frame();
            self.check_terminal_menu();
        }
    }

    pub(super) fn terminal_guidance(
        &self,
        side: usize,
        tab: &Session,
        frame: &Frame,
    ) -> (Option<ui::InitialHint>, Option<String>) {
        let state = &self.bottom.guidance;
        let mut session = tab.guidance.borrow_mut();
        let size = session
            .dimensions(
                Instant::now(),
                frame.cols,
                frame.lines.len(),
                state.settings,
            )
            .and_then(|(label, deadline)| state.schedule(&self.bus, deadline).then_some(label));
        let hint = session
            .initial(frame, state.settings)
            .and_then(|(row, col)| {
                let bounds = self.bottom.bounds[side];
                if bounds.width <= 0. || bounds.height <= 0. || tab.pending_run.is_some() {
                    return None;
                }
                let prompt = tab.term.completion_prompt()?;
                if prompt.revision != frame.revision
                    || !prompt.text.is_empty()
                    || (prompt.row, prompt.col) != (row, col)
                {
                    return None;
                }
                Some(ui::InitialHint {
                    session: tab.id,
                    row,
                    col,
                    metrics: self.bottom.metrics,
                    scroll_x: tab.scroll_x.get(),
                    width: bounds.width,
                    height: bounds.height,
                })
            });
        (hint, size)
    }

    pub(in crate::app) fn refresh_terminal_dimensions(&self, deadline: Instant) {
        if self.bottom.guidance.wake.get() == Some(deadline) {
            self.bottom.guidance.wake.set(None);
            self.term_frame();
        }
    }

    pub(super) fn hide_initial_hint_view(&self, side: usize) {
        let pane = self.ui.tools.panes[side];
        if pane.initial_hint().is_some() {
            pane.set_guidance(None, pane.size_overlay());
        }
    }

    pub(super) fn dismiss_terminal_initial_hint(&self) {
        if let Some(tab) = self.bottom.current() {
            tab.guidance.borrow_mut().dismiss();
            self.hide_initial_hint_view(self.bottom.side());
        }
    }

    pub(in crate::app) fn disable_terminal_initial_hint(&mut self) -> Result<(), String> {
        let previous = self.bottom.guidance.settings;
        if devet_config::settings::load(&self.root)?.get(Settings::HINT)
            == Some(&Value::Bool(false))
        {
            self.reload_terminal_settings();
            self.status("Terminal initial hint already disabled in this workspace");
            return Ok(());
        }
        self.persist_workspace_setting(Settings::HINT, Value::Bool(false), |map| {
            Settings::load(map) == previous
        })?;
        self.status("Terminal initial hint disabled in this workspace");
        Ok(())
    }

    pub(in crate::app) fn terminal_hint_hit(
        &self,
        side: usize,
        (x, y): (f64, f64),
    ) -> Option<ui::HintHit> {
        let r = self.bottom.bounds.get(side)?;
        self.ui.tools.panes[side].hint_hit((x - r.x, y - r.y))
    }

    pub(super) fn initial_hint_current(&self, side: usize, point: (f64, f64), view: View) -> bool {
        let pane = self.ui.tools.panes[side];
        let Some(hint) = pane.initial_hint() else {
            return false;
        };
        let Some(index) = self.visible_terminal_index(side) else {
            return false;
        };
        let tab = &self.bottom.tabs[index];
        let bounds = self.bottom.bounds[side];
        tab.id == hint.session
            && tab.exit.is_none()
            && self.bottom.guidance.settings.hint
            && !tab.guidance.borrow().dismissed()
            && self.bottom.metrics == hint.metrics
            && tab.scroll_x.get() == hint.scroll_x
            && (bounds.width, bounds.height) == (hint.width, hint.height)
            && self.terminal_hint_hit(side, point).is_some()
            && pane.link_view() == view
            && tab.term.matches_command_view(view)
            && tab.term.completion_prompt().is_some_and(|p| {
                p.revision == view.revision
                    && p.text.is_empty()
                    && (p.row, p.col) == (hint.row, hint.col)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn disabling_keeps_jsonc_and_refuses_unsaved_settings() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        let config = app.root.join(".vscode");
        fs::create_dir_all(&config).unwrap();
        let path = config.join("settings.json");
        let source = "{\r\n  // keep this comment\r\n  \"editor.tabSize\": 7,\r\n}\r\n";
        fs::write(&path, source).unwrap();
        app.open(path.clone(), None).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "// unsaved\n");
        assert!(app.cmd("termDisableInitialHint").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        app.cmd("undo").unwrap();
        assert!(!app.active().unwrap().0.dirty());
        app.cmd("workench.action.disableTerminalInitialHint")
            .unwrap();
        let edited = fs::read_to_string(&path).unwrap();
        assert!(edited.contains("// keep this comment\r\n"));
        assert_eq!(app.active().unwrap().0.original(), edited);
        let settings = devet_config::settings::load(&app.root).unwrap();
        assert_eq!(settings["editor.tabSize"], 7);
        assert_eq!(settings[Settings::HINT], false);
        assert!(!app.bottom.guidance.settings.hint);
        assert!(app.bottom.tabs.is_empty());
    }
}
