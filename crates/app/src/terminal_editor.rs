//! Terminal editor commands. Text documents and terminal sessions have independent IDs.
use super::*;

impl App {
    pub(in crate::app) fn terminal_editor_id(&self) -> Option<u64> {
        self.bottom.session_id(EDITOR_SIDE)
    }

    pub(in crate::app) fn side_terminal_editor_id(&self) -> Option<u64> {
        self.bottom.session_id(SIDE_EDITOR)
    }

    /// The file can still be visible while the side terminal owns the keyboard.
    pub(in crate::app) fn focused_editor_terminal(&self) -> Option<u64> {
        if self.bottom.side() == SIDE_EDITOR
            && matches!(self.focus, Focus::Terminal | Focus::TermFind)
        {
            self.side_terminal_editor_id()
        } else {
            self.terminal_editor_id()
        }
    }

    pub(in crate::app) fn sync_editor_tab_visibility(&self) {
        // Both editor groups outlive a switch of bottom panel provider.
        if self.ui.tools.editor_id.get_untracked() != self.terminal_editor_id()
            || self.ui.tools.side_editor_id.get_untracked() != self.side_terminal_editor_id()
        {
            self.terminal_tabs();
        }
    }

    // A file remains selected in the document model while a terminal occupies
    // the editor surface. Never create a synthetic text buffer or an LSP URI.
    pub(in crate::app) fn leave_terminal_editor(&mut self) {
        if self.terminal_editor_id().is_none() {
            return;
        }
        let focused = self.bottom.side() == EDITOR_SIDE;
        if focused {
            self.hide_term_suggest();
            self.close_terminal_menu();
            self.clear_terminal_hint();
            self.clear_term_selection();
        }
        let before = self.bottom.visible_ids();
        self.bottom.editor_open = false;
        self.bottom.reconcile_slots(before);
        if let Some(index) = self.bottom.side_editor_index().or_else(|| {
            self.bottom
                .panel_index()
                .filter(|_| self.terminal_panel_visible())
        }) {
            if focused {
                self.bottom.select_fallback(index);
            }
        } else if self
            .ui
            .tools
            .panel_kind
            .with_untracked(|kind| kind == "terminal")
        {
            set(self.ui.tools.panel_kind, String::new());
        }
        if focused {
            self.sync_term_find();
        }
        self.terminal_tabs();
        self.term_frame();
    }

    pub(in crate::app) fn cycle_editors(&mut self, previous: bool) -> Result<(), String> {
        if self.bottom.side() == SIDE_EDITOR
            && matches!(self.focus, Focus::Terminal | Focus::TermFind)
            && self.side_terminal_editor_id().is_some()
        {
            return self.panel_command(if previous { "prevTerm" } else { "nextTerm" });
        }
        let documents = &self.tabs.docs;
        let sessions: Vec<_> = self
            .bottom
            .tabs
            .iter()
            .filter(|t| t.in_editor && !t.side_editor)
            .map(|t| t.id)
            .collect();
        let count = documents.len() + sessions.len();
        if count == 0 {
            return Ok(());
        }
        let current = self
            .terminal_editor_id()
            .and_then(|id| sessions.iter().position(|&s| s == id))
            .map(|i| i + documents.len())
            .or_else(|| {
                documents
                    .iter()
                    .position(|d| Some(d.id) == self.tabs.active)
            });
        let next = match current {
            Some(i) if previous => (i + count - 1) % count,
            Some(i) => (i + 1) % count,
            None if previous => count - 1,
            None => 0,
        };
        if let Some(doc) = documents.get(next) {
            self.act(Action::Select(doc.id))
        } else {
            self.panel_command(&format!(
                "termEditorSelect:{}",
                sessions[next - documents.len()]
            ))
        }
    }

    pub(super) fn close_editor_tab(&mut self, id: u64) -> Result<(), String> {
        if !self.bottom.tabs.iter().any(|s| s.id == id && s.in_editor) {
            return Ok(());
        }
        let visible =
            self.terminal_editor_id() == Some(id) || self.side_terminal_editor_id() == Some(id);
        if visible && self.bottom.current().is_some_and(|tab| tab.id == id) {
            return self.panel_command("killTerm");
        }
        // Closing an editor tab by its close icon must never send killTerm
        // to a focused panel terminal, even when both locations are visible.
        self.drain_terminal_activity();
        self.bottom.close_editor(id);
        self.terminal_tabs();
        self.check_terminal_menu();
        if visible {
            self.term_bounds();
            self.term_frame();
            self.render(false);
        }
        Ok(())
    }

    pub(super) fn create_terminal_at(&mut self, cmd: &str) -> Result<(), String> {
        let location = match cmd {
            "termNewEditor" => profiles::Location::Editor,
            "termNewEditorSide" => profiles::Location::SideEditor,
            "newPanelTerm" => profiles::Location::Panel,
            _ => profiles::Location::configured(
                &devet_config::settings::load(&self.root).unwrap_or_default(),
            ),
        };
        if let Some(profile) = self.default_terminal_profile()? {
            return self.request_profile_at(profile, false, location);
        }
        self.spawn_term_at(false, false, None, location)?;
        self.panel_command("revealTerm")
    }
}
