//! Review and reuse completed commands and directories in a specific PTY.
use super::*;
use devet_storage::recent::{Entry, History, Kind};

const COMMANDS: &str = "termRecentCommand";
const DIRECTORIES: &str = "termRecentDirectory";
const EDIT: &str = "termRecentEdit";

use crate::terminal::activity::Activity;
use devet_storage::recent::DEFAULT_LIMIT;
#[path = "terminal_recent_detail.rs"]
mod detail;
use detail::{Page, Snapshot};

#[derive(Default)]
pub(super) struct State {
    #[cfg(test)]
    pub(super) history_path: Option<PathBuf>,
    by_root: HashMap<PathBuf, History>,
    pub(super) limit: Option<usize>,
    serial: u64,
    picker: Option<Picker>,
}

struct Picker {
    // A rerun from a gutter marker has no backing history list.
    occurrence: bool,
    snapshot: Option<Snapshot>,
    page: Option<Page>,
    shell: String,
    file_path: Option<PathBuf>,
    info: Vec<RecentInfo>,
    file: Option<crate::terminal::shell_history::FileHistory>,
    loading: Option<u64>,
    session: u64,
    kind: Kind,
    token: u64,
    entries: Vec<Entry>,
    query: String,
    fuzzy: bool,
    focus: Focus,
    editing: Option<Edit>,
}

struct Edit {
    index: usize,
    prompt: u64,
    previous: usize,
    text: String,
}

impl Picker {
    fn mode(&self) -> &'static str {
        if let Some(page) = self.page {
            page.mode
        } else if self.editing.is_some() {
            EDIT
        } else if self.kind == Kind::Directory {
            DIRECTORIES
        } else {
            COMMANDS
        }
    }

    fn input(&self) -> &str {
        if self.page.is_some() {
            return "";
        }
        self.editing.as_ref().map_or(&self.query, |edit| &edit.text)
    }
}

impl Session {
    pub(super) fn history_shell(&self) -> &str {
        match labels::shell_type(&self.title) {
            "" => &self.title,
            name => name,
        }
    }
}

fn directory_command(shell: &str, value: &str) -> Result<String, String> {
    // OSC directory notifications are untrusted, even when the path exists.
    if !Path::new(value).is_absolute() || value.chars().any(char::is_control) {
        return Err("Invalid terminal directory".into());
    }
    Ok(match shell {
        "pwsh" => {
            // PowerShell treats typographic quotes as delimiters too.
            let literal = value.replace('\'', "''");
            let mut parts = vec![];
            let mut start = 0;
            for (offset, c) in literal
                .char_indices()
                .filter(|(_, c)| matches!(c, '\u{2018}'..='\u{201b}'))
            {
                parts.push(format!("'{}'", &literal[start..offset]));
                parts.push(format!("[char]{}", c as u32));
                start = offset + c.len_utf8();
            }
            if parts.is_empty() {
                format!("Set-Location -LiteralPath '{literal}'")
            } else {
                parts.push(format!("'{}'", &literal[start..]));
                format!("Set-Location -LiteralPath ({})", parts.join(" + "))
            }
        }
        "sh" | "bash" | "zsh" | "ksh" => format!("cd -- '{}'", value.replace('\'', "'\\''")),
        "fish" => format!(
            "cd -- '{}'",
            value.replace('\\', "\\\\").replace('\'', "\\'")
        ),
        _ => return Err("No directory quoting rule for this shell".into()),
    })
}

fn storage_error(err: std::io::Error) -> String {
    format!("Terminal history: {err}")
}

#[test]
fn directory_commands_keep_quotes_and_shell_syntax_literal() {
    let prefix = if cfg!(windows) { "C:/" } else { "/" };
    let path = format!("{prefix}owner's $(echo test); [0]");
    assert_eq!(
        directory_command("pwsh", &path).unwrap(),
        format!("Set-Location -LiteralPath '{prefix}owner''s $(echo test); [0]'")
    );
    assert_eq!(
        directory_command("sh", &path).unwrap(),
        format!("cd -- '{prefix}owner'\\''s $(echo test); [0]'")
    );
    assert_eq!(
        directory_command("fish", &path).unwrap(),
        format!("cd -- '{prefix}owner\\'s $(echo test); [0]'")
    );
    let smart = directory_command("pwsh", &format!("{prefix}it’s")).unwrap();
    assert_eq!(
        smart,
        format!("Set-Location -LiteralPath ('{prefix}it' + [char]8217 + 's')")
    );
    assert!(directory_command("unknown", &path).is_err());
    assert!(directory_command("pwsh", "relative").is_err());
    assert!(directory_command("sh", &format!("{path}\r")).is_err());
}

impl App {
    pub(super) fn history_for_root(&mut self, root: &Path) -> Result<&mut History, String> {
        use std::collections::hash_map::Entry as Slot;
        let recent = &mut self.bottom.recent;
        match recent.by_root.entry(root.to_owned()) {
            Slot::Occupied(slot) => Ok(slot.into_mut()),
            Slot::Vacant(slot) => {
                // A checked-out workspace must not be able to opt the user
                // into saving commands to disk. DEVET_SESSION=off also wins.
                let store = self.store.as_ref().filter(|_| {
                    std::env::var_os("DEVET_TERMINAL_HISTORY").is_some_and(|s| s == "1")
                });
                let limit = if root == self.root {
                    recent.limit.unwrap_or(DEFAULT_LIMIT)
                } else {
                    devet_config::settings::load(root)
                        .ok()
                        .and_then(|s| {
                            s.get("terminal.integrated.shellIntegration.history")?
                                .as_u64()
                        })
                        .map_or(DEFAULT_LIMIT, |n| n.min(1000) as usize)
                };
                Ok(slot.insert(History::open(store, root, limit).map_err(storage_error)?))
            }
        }
    }

    pub(super) fn terminal_recent_limit(&mut self, limit: usize) {
        let root = &self.root;
        self.bottom.recent.limit = Some(limit);
        if let Some(history) = self.bottom.recent.by_root.get_mut(root) {
            let result = history.set_limit(limit);
            if limit == 0
                && self.bottom.current().is_some_and(|t| t.root == *root)
                && self.terminal_recent_open()
            {
                self.dismiss_terminal_recent();
                self.focus(Focus::Terminal);
            }
            if let Err(e) = result {
                self.status(storage_error(e));
            }
        }
    }

    pub(super) fn record_terminal_activity(&mut self, index: usize, launched: bool) {
        let Some(tab) = self.bottom.tabs.get(index) else {
            return;
        };
        let events = tab.term.take_activity();
        if events.is_empty() && !launched {
            return;
        }
        let root = tab.root.clone();
        let shell = tab.history_shell().to_owned();
        let session = tab.id;
        let mut items = Vec::new();
        let launch_dir = tab.launch_dir.clone();
        if launched && let Some(path) = launch_dir.to_str() {
            items.push((Kind::Directory, path));
        }
        for event in &events {
            match event {
                Activity::Command(text) => items.push((Kind::Command, text.as_str())),
                Activity::Directory(path) => {
                    if let Some(path) = path.to_str() {
                        items.push((Kind::Directory, path));
                    }
                }
            }
        }
        let result = self.history_for_root(&root).and_then(|history| {
            history
                .record_batch(&shell, session, &items)
                .map_err(storage_error)
        });
        if let Err(message) = result {
            self.status(message);
        }
    }

    pub(super) fn drain_terminal_activity(&mut self) {
        for index in 0..self.bottom.tabs.len() {
            self.record_terminal_activity(index, false);
        }
    }

    pub(in crate::app) fn clear_terminal_previous(&mut self) -> Result<(), String> {
        self.drain_terminal_activity();
        let (session, root) = self
            .bottom
            .current()
            .map_or_else(|| (0, self.root.clone()), |tab| (tab.id, tab.root.clone()));
        self.history_for_root(&root)?
            .clear_previous(session)
            .map_err(storage_error)?;
        if self.terminal_recent_open() {
            self.dismiss_terminal_recent();
            self.focus(Focus::Terminal);
        }
        self.status("Cleared previous terminal commands and directories for this workspace");
        Ok(())
    }

    pub(in crate::app) fn show_terminal_recent(&mut self, mode: &str) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Err("Close the current dialog first".into());
        }
        if self.bottom.current().is_none() || !self.active_terminal_visible() {
            self.panel_command("showTerminal")?;
            if self.bottom.current().is_none() {
                return Ok(());
            }
        }
        self.close_terminal_menu();
        self.dismiss_terminal_appearance();
        self.dismiss_terminal_history();
        self.hover_terminal_link(None);
        self.clear_term_selection();
        self.hide_suggestions();
        self.drain_terminal_activity();
        let tab = self.bottom.current().ok_or("Open a terminal first")?;
        let (session, root, shell) = (tab.id, tab.root.clone(), tab.history_shell().to_owned());
        let kind = if mode == DIRECTORIES {
            Kind::Directory
        } else {
            Kind::Command
        };
        let history = self.history_for_root(&root)?;
        let entries = history.entries(kind, &shell, session);
        let enabled = kind == Kind::Command && history.enabled();
        let snapshot = if enabled {
            let tab = self.bottom.current().unwrap();
            self.stop_term_scroll(tab);
            Some(Snapshot::new(&tab.term))
        } else {
            None
        };
        let file_path = enabled
            .then(|| self.bottom.recent.shell_file_path(&shell))
            .flatten();
        let focus = if self.ui.tools.find.open.get_untracked() {
            Focus::TermFind
        } else {
            Focus::Terminal
        };
        let mut picker = Picker {
            occurrence: false,
            snapshot,
            shell,
            page: None,
            info: Vec::new(),
            file_path,
            file: None,
            loading: None,
            session,
            kind,
            entries: Vec::new(),
            focus,
            query: String::new(),
            fuzzy: false,
            token: 0,
            editing: None,
        };
        picker.rebuild(entries);
        self.bottom.recent.picker = Some(picker);
        self.present_terminal_recent(0);
        Ok(())
    }

    fn present_terminal_recent(&mut self, choice: usize) {
        let recent = &mut self.bottom.recent;
        let Some(picker) = recent.picker.as_mut() else {
            return;
        };
        recent.serial += 1;
        picker.token = recent.serial;
        self.choice = choice;
        set(self.ui.palette, picker.mode().into());
        set(self.ui.filter, picker.input().to_owned());
        if let Some(page) = picker.page {
            set(
                self.ui.choices,
                ui::recent_page_rows(page.mode, picker.token, page.index, page.has_output),
            );
        }
        self.focus(Focus::Palette);
        self.choices();
    }

    pub(in crate::app) fn terminal_recent_open(&self) -> bool {
        self.bottom
            .recent
            .picker
            .as_ref()
            .is_some_and(|p| self.ui.palette.with_untracked(|mode| mode == p.mode()))
    }

    pub(in crate::app) fn terminal_recent_choices(&mut self) -> bool {
        if !self.terminal_recent_open() {
            return false;
        }
        let recent = &mut self.bottom.recent;
        let picker = recent.picker.as_mut().unwrap();
        if picker.page.is_some() {
            self.ui.choices.revise(|rows| {
                for (i, row) in rows.iter_mut().enumerate() {
                    row.active = i == self.choice;
                }
            });
            self.reveal_choice();
            return true;
        }
        let input = self.ui.filter.get_untracked();
        if input != picker.input() {
            recent.serial += 1;
            picker.token = recent.serial;
            if let Some(edit) = &mut picker.editing {
                edit.text = input;
            } else {
                picker.query = input;
            }
        }
        set(self.ui.recent_token, picker.token);
        set(self.ui.recent_fuzzy, picker.fuzzy);
        set(self.ui.recent_file, picker.file_label().to_owned());
        set(self.ui.recent_path, picker.source_path());
        // Keep a wrapped, scrollable copy visible when the input scrolls
        // horizontally to the caret at the end of a long command.
        set(
            self.ui.review,
            picker
                .editing
                .as_ref()
                .map_or_else(String::new, |edit| edit.text.clone()),
        );
        let mut rows = if let Some(edit) = &picker.editing {
            let mut actions = ui::recent_edit_rows(
                &picker.entries[edit.index],
                picker.info[edit.index],
                edit.index,
                picker.token,
            );
            if picker.occurrence {
                // Selecting the marker must never implicitly confirm a run.
                actions.retain(|row| {
                    !matches!(
                        row.action,
                        Action::TermRecent(_, _, RecentOp::Pin | RecentOp::Remove)
                    )
                });
                if let Some(cancel) = actions
                    .iter()
                    .position(|row| matches!(row.action, Action::TermRecent(_, _, RecentOp::Back)))
                {
                    let mut item = actions.remove(cancel);
                    item.label = "Cancel".into();
                    actions.insert(0, item);
                }
            }
            actions
        } else {
            ui::recent_rows(
                &picker.entries,
                &picker.info,
                picker.session,
                &picker.query,
                picker.fuzzy,
                picker.token,
            )
        };
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        picker.select_preview(rows.get(self.choice));
        set(self.ui.choices, rows);
        self.reveal_choice();
        self.term_frame();
        true
    }

    pub(in crate::app) fn dismiss_terminal_recent(&mut self) {
        let Some(picker) = self.bottom.recent.picker.take() else {
            return;
        };
        set(self.ui.recent_file, String::new());
        set(self.ui.recent_path, String::new());
        if self.ui.palette.get_untracked() == picker.mode() {
            set(self.ui.palette, String::new());
            set(self.ui.review, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.choices, vec![]);
            self.choice = 0;
        }
        self.term_frame();
    }

    pub(in crate::app) fn cancel_terminal_recent(&mut self) -> bool {
        if !self.terminal_recent_open() {
            return false;
        }
        let picker = self.bottom.recent.picker.as_mut().unwrap();
        if picker.occurrence && (picker.page.is_none() || picker.editing.is_none()) {
            let focus = picker.focus;
            self.dismiss_terminal_recent();
            self.focus(focus);
        } else if let Some(page) = picker.page.take() {
            self.present_terminal_recent(page.previous);
        } else if let Some(edit) = picker.editing.take() {
            self.present_terminal_recent(edit.previous);
        } else {
            let focus = picker.focus;
            self.dismiss_terminal_recent();
            self.focus(focus);
        }
        true
    }

    pub(in crate::app) fn terminal_recent_shortcut(&mut self, op: RecentOp) -> Result<(), String> {
        let Some(picker) = &self.bottom.recent.picker else {
            return Ok(());
        };
        if matches!(
            op,
            RecentOp::Fuzzy | RecentOp::ShellFile | RecentOp::ChooseFile
        ) {
            return self.apply_terminal_recent(picker.token, usize::MAX, op);
        }
        let action = self
            .ui
            .choices
            .with_untracked(|rows| rows.get(self.choice).map(|r| r.action.clone()));
        if let Some(Action::TermRecent(token, index, RecentOp::Edit)) = action {
            self.apply_terminal_recent(token, index, op)?;
        }
        Ok(())
    }

    pub(in crate::app) fn apply_terminal_recent(
        &mut self,
        token: u64,
        index: usize,
        op: RecentOp,
    ) -> Result<(), String> {
        let Some(picker) = &self.bottom.recent.picker else {
            return Ok(());
        };
        if picker.token != token
            || !self.terminal_recent_open()
            || !self.ui.filter.with_untracked(|s| s == picker.input())
            || !self.active_terminal_visible()
        {
            return Ok(());
        }
        let Some(tab) = self.bottom.current().filter(|t| t.id == picker.session) else {
            return Ok(());
        };
        if picker.occurrence
            && !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|row| row.action == Action::TermRecent(token, index, op))
            })
        {
            return Ok(());
        }
        if picker.page.is_some() {
            return self.apply_recent_page(token, index, op);
        }
        if op == RecentOp::ChooseFile && picker.mode() == COMMANDS && index == usize::MAX {
            return self.choose_recent_file();
        }
        if op == RecentOp::ShellFile && picker.mode() == COMMANDS && index == usize::MAX {
            return self.show_recent_file();
        }
        if op == RecentOp::Fuzzy && picker.editing.is_none() {
            let picker = self.bottom.recent.picker.as_mut().unwrap();
            picker.fuzzy = !picker.fuzzy;
            self.present_terminal_recent(0);
            return Ok(());
        }
        let Some(entry) = picker.entries.get(index) else {
            return Ok(());
        };
        let previous = if let Some(edit) = &picker.editing {
            if edit.index != index {
                return Ok(());
            }
            edit.previous
        } else {
            let Some(row) = self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .position(|r| r.action == Action::TermRecent(token, index, RecentOp::Edit))
            }) else {
                return Ok(());
            };
            row
        };
        match op {
            RecentOp::Output if picker.info[index].output => {
                let prev = if picker.editing.is_some() {
                    self.choice
                } else {
                    previous
                };
                self.preview_recent_output(index, prev);
            }
            RecentOp::Edit if picker.editing.is_none() && entry.value.contains('\n') => {
                self.preview_recent_multiline(index, previous);
            }
            RecentOp::Edit if picker.editing.is_none() => {
                let text = if picker.kind == Kind::Directory {
                    directory_command(tab.history_shell(), &entry.value)?
                } else {
                    entry.value.clone()
                };
                let prompt = tab.term.prompt_generation();
                let picker = self.bottom.recent.picker.as_mut().unwrap();
                picker.loading = None;
                picker.editing = Some(Edit {
                    index,
                    prompt,
                    previous,
                    text,
                });
                self.present_terminal_recent(0);
                if let Some(node) = self.ui.review_node.get_untracked() {
                    let _ =
                        self.scope
                            .action(glory::render::Action::ScrollTo { node, x: 0., y: 0. });
                }
                self.recent_edit_caret();
            }
            RecentOp::Run | RecentOp::Insert => {
                let Some(edit) = &picker.editing else {
                    return Ok(());
                };
                if tab.exit.is_some() {
                    return Err("Shell has exited".into());
                }
                tab.term
                    .send_recent(edit.prompt, &edit.text, op == RecentOp::Run)?;
                self.bottom.tabs[self.bottom.active].manual_input();
                self.dismiss_terminal_recent();
                self.reset_term_mark(self.bottom.side());
                self.focus(Focus::Terminal);
            }
            RecentOp::Pin | RecentOp::Remove if !picker.info[index].file => {
                let (root, session, shell) =
                    (tab.root.clone(), tab.id, tab.history_shell().to_owned());
                let entry = entry.clone();
                let history = self.history_for_root(&root)?;
                if op == RecentOp::Pin {
                    history.pin(&entry, !entry.pinned)
                } else {
                    history.remove(&entry)
                }
                .map_err(storage_error)?;
                let entries = history.entries(entry.kind, &shell, session);
                let picker = self.bottom.recent.picker.as_mut().unwrap();
                picker.rebuild(entries);
                picker.editing = None;
                self.present_terminal_recent(previous);
                if op == RecentOp::Pin {
                    let position = self.ui.choices.with_untracked(|rows| {
                        rows.iter().position(|row| {
                            if let Action::TermRecent(_, i, RecentOp::Edit) = row.action {
                                self.bottom.recent.picker.as_ref().unwrap().entries[i].value
                                    == entry.value
                            } else {
                                false
                            }
                        })
                    });
                    if let Some(i) = position {
                        self.choice = i;
                        self.choices();
                    }
                }
            }
            RecentOp::Back if picker.editing.is_some() => {
                self.cancel_terminal_recent();
            }
            _ => {}
        }
        Ok(())
    }

    fn recent_edit_caret(&self) {
        let ui = self.ui;
        let Some(node) = ui.picker_node.get_untracked() else {
            return;
        };
        let scope = self.scope.clone();
        let token = ui.recent_token.get_untracked();
        let _ = self.scope.request(Query::Selection(node), move |reply| {
            if reply.is_ok()
                && ui.picker_node.get_untracked() == Some(node)
                && ui.palette.get_untracked() == EDIT
                && ui.recent_token.get_untracked() == token
            {
                let end = ui.filter.with_untracked(|s| s.encode_utf16().count());
                let _ = scope.set_input_selection(
                    node,
                    glory::render::TextSelection {
                        start: end,
                        end,
                        ..Default::default()
                    },
                );
            }
        });
    }
}
