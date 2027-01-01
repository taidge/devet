//! Commit input navigation, independent of Git log history.
use super::*;
use commit_messages::Messages;
use glory::render::TextSelection;
use std::collections::BTreeMap;

impl App {
    fn commit_input_active(&self) -> bool {
        let ui = self.ui.scm;
        self.focus == Focus::Commit
            && self.panel == "scm"
            && self.ui.palette.with_untracked(String::is_empty)
            && !ui.history.get_untracked()
            && !ui.artifacts.open.get_untracked()
            && !ui.overview.open.get_untracked()
            && self.scm.catalog.selected().is_some()
    }

    pub(in crate::app) fn commit_message_key(&mut self, previous: bool, force: bool) -> bool {
        if !self.commit_input_active() {
            return false;
        }
        if force {
            self.browse_messages(previous);
            return true;
        }
        let ui = self.ui.scm;
        let Some(node) = ui.commit_node.get_untracked() else {
            return false;
        };
        let (bus, epoch, input) = (self.bus.clone(), self.scm.epoch, ui.message.get_untracked());
        self.scope
            .request(Query::Selection(node), move |reply| {
                if let Ok(QueryValue::Selection { start, end }) = reply
                    && ui.commit_node.get_untracked() == Some(node)
                {
                    bus.send(Action::CommitCaret(epoch, previous, input, start, end));
                }
            })
            .is_ok()
    }

    pub(in crate::app) fn commit_caret(
        &mut self,
        epoch: u64,
        previous: bool,
        input: String,
        start: usize,
        end: usize,
    ) {
        if self.scm.epoch != epoch
            || !self.commit_input_active()
            || !self.ui.scm.message.with_untracked(|s| s == &input)
        {
            return;
        }
        let edge = if previous {
            0
        } else {
            input.encode_utf16().count()
        };
        if start == edge && end == edge {
            self.browse_messages(previous);
        } else {
            // From the middle of this single-line control, first move to
            // the requested edge. Only another key press recalls a message.
            self.position_commit_caret(input, edge);
        }
    }

    fn position_commit_caret(&self, input: String, pos: usize) {
        let ui = self.ui.scm;
        let Some(node) = ui.commit_node.get_untracked() else {
            return;
        };
        let scope = self.scope.clone();
        // Wait for Sapid to reconcile the new controlled value before
        // setting a UTF-16 selection on the new input revision.
        let _ = self.scope.request(Query::Selection(node), move |reply| {
            if reply.is_ok()
                && ui.commit_node.get_untracked() == Some(node)
                && ui.message.with_untracked(|s| s == &input)
            {
                let _ = scope.set_input_selection(
                    node,
                    TextSelection {
                        start: pos,
                        end: pos,
                        ..Default::default()
                    },
                );
            }
        });
    }

    fn browse_messages(&mut self, previous: bool) {
        let Some(root) = self.scm.catalog.selected() else {
            return;
        };
        let input = self.ui.scm.message;
        let result =
            self.scm.messages.get_mut(root).and_then(|history| {
                input.with_untracked(|value| history.navigate(value, previous))
            });
        if let Some(value) = result {
            let pos = if previous {
                0
            } else {
                value.encode_utf16().count()
            };
            set(input, value.clone());
            self.commit_state();
            self.position_commit_caret(value, pos);
        } else {
            self.status(if previous {
                "No earlier commit message"
            } else {
                "At current draft"
            });
        }
    }

    pub(super) fn commit_message_command(&mut self, cmd: &str) -> Result<(), String> {
        if cmd == "gitSaveCommitMessages" {
            self.scm.save_messages = !self.scm.save_messages;
            self.remember_checked().map_err(|e| format!("Cannot update workspace session · Previous saved messages may remain on disk · {e}"))?;
            self.status(if self.store.is_none() {
                "Session storage disabled · Commit messages stay in memory"
            } else if self.scm.save_messages {
                "Commit messages and drafts will be saved locally for this workspace"
            } else {
                "Commit messages and drafts stay in memory only"
            });
            return Ok(());
        }
        let root = self.scm.catalog.selected().ok_or("No Git repository")?;
        if cmd == "gitClearCommitMessages" {
            self.scm.messages.remove(root);
            if self.scm.save_messages {
                self.remember_checked().map_err(|e| {
                    format!("History cleared in memory · Could not update workspace session · {e}")
                })?;
            }
            self.status("Commit message history cleared · Current input kept");
        } else {
            self.changes_view();
            self.panel = "scm";
            self.layout();
            self.focus(Focus::Commit);
            self.browse_messages(cmd == "gitPreviousCommitMessage");
        }
        Ok(())
    }

    pub(in crate::app) fn save_commit_messages(&self) -> Option<BTreeMap<PathBuf, Vec<String>>> {
        if !self.scm.save_messages {
            return None;
        }
        let selected = self.scm.catalog.selected();
        let mut saved = BTreeMap::new();
        for (root, history) in &self.scm.messages {
            if selected == Some(root.as_path()) {
                continue;
            }
            let values = history.snapshot(&self.scm.catalog.state(root).1);
            if !values.is_empty() {
                saved.insert(root.clone(), values);
            }
        }
        if let Some(root) = selected {
            let empty = Messages::default();
            let history = self.scm.messages.get(root).unwrap_or(&empty);
            let values = self.ui.scm.message.with_untracked(|s| history.snapshot(s));
            if !values.is_empty() {
                saved.insert(root.to_owned(), values);
            }
        }
        Some(saved)
    }

    pub(in crate::app) fn restore_commit_messages(
        &mut self,
        saved: Option<BTreeMap<PathBuf, Vec<String>>>,
    ) {
        self.scm.save_messages = saved.is_some();
        // Stored paths are keys only. Discovery decides which worktrees
        // may be opened. Never run a Git command on a session-supplied path.
        for (root, values) in saved.unwrap_or_default() {
            let history = Messages::restore(values);
            let (filter, _) = self.scm.catalog.state(&root);
            self.scm
                .catalog
                .save(&root, filter, history.draft().to_owned());
            if self.scm.catalog.selected() == Some(root.as_path()) {
                set(self.ui.scm.message, history.draft().to_owned());
            }
            self.scm.messages.insert(root, history);
        }
    }
}
