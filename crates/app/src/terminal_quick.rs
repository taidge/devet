//! Terminal quick access across panel groups and editor tabs.
use super::*;
use std::cell::Cell;

const MODE: &str = "termQuick";
const PREFIX: &str = "term ";

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    picker: Option<Picker>,
    pub(super) dirty: Cell<bool>,
}

struct Picker {
    root: PathBuf,
    focus: Focus,
    prefixed: bool,
    query: Option<String>,
    // Keep an unselected snapshot so moving the keyboard cursor does not
    // invalidate actions. A changed result set always receives a fresh token.
    rows: Vec<Item>,
}

fn target(row: &Item) -> Option<QuickTarget> {
    match &row.action {
        Action::TerminalQuick(pick, _) => Some(pick.target),
        _ => None,
    }
}

impl App {
    pub(in crate::app) fn begin_quick_access(&mut self, terminal: bool) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Err("Close the current dialog first".into());
        }
        let focus = if self.ui.palette.with_untracked(|m| m == "commands") {
            self.command_origin
        } else if self.focus == Focus::Palette {
            self.bottom
                .quick
                .picker
                .as_ref()
                .map_or(Focus::Code, |p| p.focus)
        } else {
            self.focus
        };
        self.close_terminal_menu();
        self.hide_term_suggest();
        self.hide_suggestions();
        self.hover_terminal_link(None);
        self.bottom.quick.picker = Some(Picker {
            root: self.root.clone(),
            focus: if focus == Focus::Palette {
                Focus::Code
            } else {
                focus
            },
            prefixed: !terminal,
            query: None,
            rows: Vec::new(),
        });
        set(
            self.ui.palette,
            if terminal { MODE } else { "quick" }.into(),
        );
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(in crate::app) fn terminal_quick_open(&self) -> bool {
        self.bottom.quick.picker.is_some() && self.ui.palette.with_untracked(|m| m == MODE)
    }

    pub(in crate::app) fn dismiss_quick_access(&mut self) {
        if self.terminal_quick_open() {
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.choices, Vec::new());
            self.choice = 0;
        }
        self.bottom.quick.picker = None;
    }

    pub(in crate::app) fn cancel_terminal_quick(&mut self) -> bool {
        if !self.terminal_quick_open() {
            return false;
        }
        let focus = self.bottom.quick.picker.as_ref().unwrap().focus;
        self.dismiss_quick_access();
        let visible = self.active_terminal_visible();
        self.focus(match focus {
            Focus::Terminal | Focus::TermFind if !visible => Focus::Code,
            Focus::TermFind if !self.ui.tools.find.open.get_untracked() => Focus::Terminal,
            Focus::Problems if self.ui.tools.panel_kind.with_untracked(|k| k != "problems") => {
                Focus::Code
            }
            _ => focus,
        });
        true
    }

    pub(in crate::app) fn refresh_terminal_quick(&mut self) {
        if self.bottom.quick.dirty.replace(false) && self.terminal_quick_open() {
            self.terminal_quick_choices();
        }
    }

    pub(in crate::app) fn terminal_quick_choices(&mut self) -> bool {
        let mode = self.ui.palette.get_untracked();
        if !matches!(mode.as_str(), "quick" | MODE) {
            return false;
        }
        let Some(picker) = self.bottom.quick.picker.as_mut() else {
            return false;
        };
        let raw = self.ui.filter.get_untracked();
        let filter = if picker.prefixed {
            let Some(rest) = raw.strip_prefix(PREFIX) else {
                if mode == MODE {
                    picker.query = None;
                    picker.rows.clear();
                    set(self.ui.palette, "quick".into());
                    self.choice = 0;
                }
                return false;
            };
            set(self.ui.palette, MODE.into());
            rest
        } else {
            raw.as_str()
        };
        let changed = picker.query.as_deref() != Some(raw.as_str());
        let state = &self.bottom.quick;
        let mut rows = self.bottom.quick_picks(filter, state.serial);
        let state = &mut self.bottom.quick;
        let picker = state.picker.as_mut().unwrap();
        if changed || picker.rows != rows {
            if changed {
                self.choice = 0;
            } else if let Some(selected) = picker.rows.get(self.choice).and_then(target)
                && let Some(index) = rows.iter().position(|row| target(row) == Some(selected))
            {
                self.choice = index;
            }
            state.serial += 1;
            for row in &mut rows {
                if let Action::TerminalQuick(pick, _) = &mut row.action {
                    pick.serial = state.serial;
                }
            }
            picker.query = Some(raw);
            picker.rows.clone_from(&rows);
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        state.dirty.set(false);
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn terminal_quick_key(&mut self, op: QuickOp) -> Result<(), String> {
        let action = self.ui.choices.with_untracked(|rows| {
            rows.get(self.choice)
                .filter(|row| row.active)
                .map(|row| row.action.clone())
        });
        if let Some(Action::TerminalQuick(pick, _)) = action {
            self.apply_terminal_quick(pick, op)?;
        }
        Ok(())
    }

    pub(in crate::app) fn apply_terminal_quick(
        &mut self,
        pick: QuickPick,
        op: QuickOp,
    ) -> Result<(), String> {
        if !self.terminal_quick_open() || self.review.is_some() || self.process_open() {
            return Ok(());
        }
        let state = &self.bottom.quick;
        let picker = state.picker.as_ref().unwrap();
        if pick.serial != state.serial
            || self.root != picker.root
            || !self
                .ui
                .filter
                .with_untracked(|f| Some(f) == picker.query.as_ref())
        {
            return Ok(());
        }
        // A queued click can precede the end-of-tick UI refresh. Rebuild
        // before dispatch, never reuse an index across a restart or move.
        self.terminal_quick_choices();
        let target = pick.target;
        let open = Action::TerminalQuick(pick, QuickOp::Open);
        if !self
            .ui
            .choices
            .with_untracked(|rows| rows.iter().any(|row| row.action == open))
        {
            return Ok(());
        }
        let (id, editor) = match target {
            QuickTarget::Panel(id) => (id, false),
            QuickTarget::Editor(id) => (id, true),
            QuickTarget::New | QuickTarget::Profile => {
                if op != QuickOp::Open {
                    return Ok(());
                }
                self.cancel_terminal_quick();
                return self.cmd(if target == QuickTarget::New {
                    "newTerm"
                } else {
                    "termProfileNew"
                });
            }
        };
        if op == QuickOp::Kill {
            let current = self.bottom.current().is_some_and(|tab| tab.id == id);
            if current && self.active_terminal_visible() {
                self.panel_command("killTerm")?;
            } else {
                self.drain_terminal_activity();
                let visible = self.bottom.visible_ids().contains(&Some(id));
                self.bottom.close_session(id, editor);
                self.terminal_tabs();
                if visible || current {
                    self.clear_terminal_hint();
                    self.sync_term_find();
                    self.term_bounds();
                }
                self.term_frame();
            }
        } else {
            if op != QuickOp::Background {
                self.dismiss_quick_access();
            }
            let select = if editor {
                "termEditorSelect"
            } else {
                "termSelect"
            };
            self.panel_command(&format!("{select}:{id}"))?;
            if op == QuickOp::Rename {
                return self.show_terminal_appearance("termRename");
            }
        }
        if self.terminal_quick_open() {
            self.terminal_quick_choices();
            self.focus(Focus::Palette);
        }
        Ok(())
    }
}
