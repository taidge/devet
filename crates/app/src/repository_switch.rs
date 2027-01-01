//! Worktree selection is independent of the folder in Explorer. Discovery
//! uses the same queue as status reads so a scan cannot overtake a write.
use super::*;
use crate::app::explorer::{EXTERNAL, INTEGRATED, TerminalKind};
use std::collections::BTreeMap;

const PICKER: &str = "gitRepositories";
const TERMINAL_PICKER: &str = "gitRepositoryTerminal";

pub(super) struct TerminalPicker {
    epoch: u64,
    root: PathBuf,
    kind: TerminalKind,
}

impl App {
    pub(in crate::app) fn terminal_repository(&self) -> Option<(u64, PathBuf)> {
        Some((self.scm.epoch, self.scm.catalog.selected()?.to_owned()))
    }

    pub(in crate::app) fn terminal_repository_valid(&self, epoch: u64, root: &Path) -> bool {
        epoch == self.scm.epoch && self.scm.catalog.owner(root) == Some(root)
    }

    // The terminal action belongs to the row that opened the picker. In
    // particular, it must not switch SCM state or change the commit draft.
    pub(in crate::app) fn repository_terminal_action(
        &mut self,
        epoch: u64,
        root: PathBuf,
        integrated: Option<bool>,
    ) -> Result<(), String> {
        if !self.terminal_repository_valid(epoch, &root) {
            return Err("Repository list changed. Select the repository again.".into());
        }
        let Some(integrated) = integrated else {
            self.hide_suggestions();
            self.scm.terminal_picker = Some(TerminalPicker {
                epoch,
                root,
                kind: TerminalKind::repositories(&self.root),
            });
            set(self.ui.palette, TERMINAL_PICKER.into());
            set(self.ui.filter, String::new());
            self.choice = 0;
            self.repository_terminal_choices();
            self.focus(Focus::Palette);
            return Ok(());
        };
        let requested = Action::RepositoryTerminal(epoch, root.clone(), Some(integrated));
        if self.ui.palette.get_untracked() != TERMINAL_PICKER
            || !self.scm.terminal_picker.as_ref().is_some_and(|picker| {
                picker.epoch == epoch && picker.root == root && picker.kind.allows(integrated)
            })
            || !self
                .ui
                .choices
                .with_untracked(|rows| rows.iter().any(|r| r.action == requested))
        {
            return Err("Repository terminal menu changed. Open the menu again.".into());
        }
        self.close_repository_terminal_picker();
        if !TerminalKind::repositories(&self.root).allows(integrated) {
            return Err("Terminal options changed. Open the repository menu again.".into());
        }
        self.open_repository_terminal(epoch, root, integrated)
    }

    fn close_repository_terminal_picker(&mut self) {
        self.scm.terminal_picker = None;
        set(self.ui.palette, String::new());
        set(self.ui.choices, Vec::new());
        if self.focus == Focus::Palette {
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
        }
    }

    pub(in crate::app) fn repository_terminal_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != TERMINAL_PICKER {
            return false;
        }
        let Some(picker) = self
            .scm
            .terminal_picker
            .as_ref()
            .filter(|p| self.terminal_repository_valid(p.epoch, &p.root))
        else {
            self.close_repository_terminal_picker();
            self.status("Repository list changed. Open the repository menu again.");
            return true;
        };
        let query = self.ui.filter.get_untracked().to_lowercase();
        let detail = picker.root.to_string_lossy().replace(char::is_control, "�");
        let mut rows = Vec::new();
        for (integrated, (_, label, icon)) in [(true, INTEGRATED), (false, EXTERNAL)] {
            if picker.kind.allows(integrated) && label.to_lowercase().contains(query.trim()) {
                rows.push(Item {
                    label: label.into(),
                    detail: detail.clone(),
                    icon: icon.into(),
                    depth: 0,
                    active: false,
                    action: Action::RepositoryTerminal(
                        picker.epoch,
                        picker.root.clone(),
                        Some(integrated),
                    ),
                });
            }
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        true
    }

    fn repository_items(&self, query: &str) -> Vec<Item> {
        self.scm
            .catalog
            .rows(&self.root, query, self.scm.by_name)
            .into_iter()
            .map(|row| Item {
                label: row.label,
                detail: row.detail,
                active: row.selected,
                depth: 0,
                icon: if row.selected { "ref-on" } else { "git" }.into(),
                action: Action::Repository(self.scm.epoch, row.root),
            })
            .collect()
    }

    pub(super) fn repository_rows(&mut self) {
        let rows = self.repository_items("");
        self.ui.scm.repositories.update(
            rows,
            self.scm.scanning,
            self.scm.catalog.truncated(),
            self.scm.by_name,
        );
        if self.ui.palette.get_untracked() == PICKER {
            self.repository_choices();
        } else if self.ui.palette.get_untracked() == TERMINAL_PICKER {
            self.repository_terminal_choices();
        }
    }

    pub(super) fn repository_choices(&mut self) {
        let mut rows = self.repository_items(&self.ui.filter.get_untracked());
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        for (i, row) in rows.iter_mut().enumerate() {
            row.active = self.choice == i;
        }
        set(self.ui.choices, rows);
    }

    pub(super) fn repository_command(&mut self, cmd: &str) -> Result<(), String> {
        match cmd {
            "gitRepositories" => {
                set(self.ui.palette, PICKER.into());
                set(self.ui.filter, String::new());
                self.choice = self
                    .repository_items("")
                    .iter()
                    .position(|r| r.active)
                    .unwrap_or(0);
                self.repository_choices();
                self.focus(Focus::Palette);
                if self.scm.catalog.selected().is_none() && !self.scm.scanning {
                    self.scan_repositories()?;
                }
            }
            "gitSortRepositories" => {
                self.scm.by_name = !self.scm.by_name;
                self.sync_overview();
                self.repository_rows();
                self.status(if self.scm.by_name {
                    "Repositories sorted by name"
                } else {
                    "Repositories sorted by path"
                });
            }
            "gitRescan" => self.scan_repositories()?,
            "gitFileRepository" => {
                let path = self
                    .tabs
                    .current()
                    .and_then(|d| d.path.as_deref())
                    .ok_or("Open a saved file first")?;
                let root = self
                    .scm
                    .catalog
                    .owner(path)
                    .ok_or("File is outside the discovered repositories")?
                    .to_owned();
                self.select_repository(self.scm.epoch, &root)?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn scan_repositories(&mut self) -> Result<(), String> {
        if self.scm.busy {
            if !self.scm.scanning {
                self.scm.rescan = true;
            }
            return Ok(());
        }
        self.scm.busy = true;
        set(self.ui.scm.sync_busy, true);
        self.scm.scanning = true;
        self.scm.id += 1;
        let (id, root, bus) = (self.scm.id, self.root.clone(), self.bus.clone());
        self.repository_rows();
        self.commit_state();
        set(self.ui.scm.summary, "Finding Git repositories…".into());
        thread::spawn(move || bus.post(Message::Repositories(id, git::discovery::discover(&root))));
        Ok(())
    }

    pub(in crate::app) fn repositories_ready(
        &mut self,
        id: u64,
        result: Result<git::Discovery, String>,
    ) {
        if self.scm.id != id || !self.scm.scanning {
            return;
        }
        self.scm.busy = false;
        set(self.ui.scm.sync_busy, false);
        self.scm.scanning = false;
        self.scm.refresh = false;
        let old = self.scm.catalog.selected().map(Path::to_owned);
        let scan = match result {
            Err(error) => {
                self.repository_rows();
                self.scm_event(git::Event {
                    id,
                    job: Job::Refresh,
                    result: Err(error),
                });
                return;
            }
            Ok(scan) => scan,
        };
        let first = !self.scm.scanned;
        self.scm.scanned = true;
        let preferred = self.scm.preferred.take();
        self.scm
            .catalog
            .replace(&self.root, scan, preferred.as_deref());
        if let Some(path) = self.scm.overview.reveal.as_deref() {
            if let Some(root) = self.scm.catalog.owner(path).map(Path::to_owned) {
                self.scm.catalog.select(&root);
            } else {
                self.scm.overview.reveal = None;
                self.status("Active file is outside the discovered repositories");
            }
        }
        let next = self.scm.catalog.selected().map(Path::to_owned);
        self.scm
            .previous_branches
            .retain(|root, _| self.scm.catalog.owner(root) == Some(root));
        self.scm
            .refs
            .trees
            .retain(|root, _| self.scm.catalog.owner(root) == Some(root));
        if old != next {
            if let Some(old) = old.as_deref() {
                self.save_repository_state(old);
                self.invalidate_repository();
            }
            if let Some(root) = next.as_deref() {
                // The field is editable while first discovery runs. A
                // restored draft must not displace a newer local edit.
                let typed = old
                    .is_none()
                    .then(|| self.ui.scm.message.get_untracked())
                    .filter(|text| !text.is_empty());
                // Old session files stored only a single, workspace-wide filter.
                if !first || preferred.is_some() {
                    self.load_repository_state(root);
                } else if let Some(history) = self.scm.messages.get(root) {
                    set(self.ui.scm.message, history.draft().to_owned());
                }
                if let Some(value) = typed {
                    set(self.ui.scm.message, value);
                }
            }
        }
        self.scm.epoch = self.scm.epoch.wrapping_add(1);
        self.publish_scm_badge();
        self.sync_overview();
        self.repository_rows();
        if next.is_some() {
            if let Err(error) = self.start_git(Job::Refresh) {
                self.status(error);
            }
        } else {
            let error = if self.scm.catalog.truncated() {
                "No repository found in partial scan"
            } else {
                "No Git repository"
            };
            self.scm_event(git::Event {
                id: self.scm.id,
                job: Job::Refresh,
                result: Err(error.into()),
            });
        }
    }

    fn save_repository_state(&mut self, root: &Path) {
        if !self.ui.scm.message.with_untracked(String::is_empty) {
            self.scm.messages.entry(root.to_owned()).or_default();
        }
        self.scm.catalog.save(
            root,
            self.scm.filter.clone(),
            self.ui.scm.message.get_untracked(),
        );
    }

    fn load_repository_state(&mut self, root: &Path) {
        let (filter, message) = self.scm.catalog.state(root);
        self.scm.filter = filter;
        if let Some(ids) = self.scm.saved_refs.remove(root) {
            self.restore_history_filter(Some(ids));
        }
        set(
            self.ui.scm.history_filter,
            history_filter::label(&self.scm.filter),
        );
        set(self.ui.scm.message, message);
    }

    // Drop every result and UI handle derived from the old worktree. Keep
    // the workspace, editors, and whether the history view was selected.
    fn invalidate_repository(&mut self) {
        self.dismiss_sync();
        set(self.ui.scm.sync_busy, false);
        self.dismiss_integration();
        set(self.ui.scm.operation, None);
        set(self.ui.scm.rebase, None);
        set(self.ui.scm.conflicts, 0);
        self.dismiss_return_branch();
        set(self.ui.scm.detached, false);
        self.reset_fetch();
        self.dismiss_remote_picker();
        self.dismiss_remote_edit();
        self.dismiss_ref_edit();
        self.dismiss_stash();
        self.scm.comparison.clear();
        set(self.ui.scm.comparison, Default::default());
        self.invalidate_artifacts();
        self.scm.reveal_change = None;
        self.comparison += 1;
        self.scm.id += 1;
        self.scm.busy = false;
        self.scm.refresh = false;
        self.scm.rescan = false;
        self.scm.scanning = false;
        self.scm.status = None;
        self.scm.section_read = None;
        self.scm.ref_menu = None;
        self.scm.branches.clear();
        self.scm.filter = Filter::default();
        let ui = self.ui.scm;
        set(self.ui.branch, String::new());
        set(ui.message, String::new());
        set(ui.error, String::new());
        set(ui.tracking, String::new());
        if self.scm.history.is_some() {
            self.scm.history = Some(History::default());
            set(ui.history_page, None);
            set(ui.history_position, 0.);
            set(ui.history_title, "Loading commits…".into());
            set(ui.history_notice, String::new());
            set(ui.history_rows, vec![]);
            set(ui.history_graph, vec![]);
            set(ui.history_branch_menus, vec![]);
            set(ui.history_back, false);
        }
        self.scm_rows();
        self.reset_quick_diff();
        if self.diff_open() {
            let _ = self.scm_cmd("closeDiff");
        }
    }

    pub(super) fn activate_repository(&mut self, epoch: u64, root: &Path) -> Result<(), String> {
        if !self.terminal_repository_valid(epoch, root) {
            return Err("Repository list changed. Select the repository again.".into());
        }
        if self.git_writing() || self.files.busy {
            return Err("Wait for the workspace operation to finish".into());
        }
        let old = self.scm.catalog.selected().map(Path::to_owned);
        let switching = old.as_deref() != Some(root);
        if switching && self.merge_open() {
            return Err("Finish or close the merge before switching repositories".into());
        }
        if switching {
            if let Some(old) = old.as_deref() {
                self.save_repository_state(old);
            }
            if !self.scm.catalog.select(root) {
                return Err("Repository is no longer available".into());
            }
            self.invalidate_repository();
            self.load_repository_state(root);
            self.publish_scm_badge();
            self.scm.epoch = self.scm.epoch.wrapping_add(1);
        }
        Ok(())
    }

    pub(in crate::app) fn select_repository(
        &mut self,
        epoch: u64,
        root: &Path,
    ) -> Result<(), String> {
        self.activate_repository(epoch, root)?;
        self.scm.overview.selected = None;
        self.scm.overview.reveal = None;
        self.sync_overview();
        set(self.ui.palette, String::new());
        self.panel = "scm";
        self.layout();
        self.focus(if self.ui.scm.overview.open.get_untracked() {
            Focus::Overview
        } else if self.ui.scm.artifacts.open.get_untracked() {
            Focus::Refs
        } else if self.diff_open() {
            Focus::Diff
        } else {
            Focus::Code
        });
        self.repository_rows();
        self.scm_cmd("gitRefresh")
    }

    pub(in crate::app) fn repository_owner(&self, path: &Path) -> Option<&Path> {
        self.scm.catalog.owner(path)
    }

    pub(in crate::app) fn save_repositories(&self, session: &mut devet_storage::Session) {
        self.save_overview(session);
        session.git_sort_name = self.scm.by_name;
        session.git_repository = self
            .scm
            .catalog
            .selected()
            .map(Path::to_owned)
            .or_else(|| self.scm.preferred.clone());
        session.git_history = self.scm.saved_refs.clone();
        for row in self.scm.catalog.rows(&self.root, "", false) {
            let filter = if row.selected {
                self.scm.filter.clone()
            } else if session.git_history.contains_key(&row.root) {
                continue;
            } else {
                self.scm.catalog.state(&row.root).0
            };
            match filter {
                Filter::All => {
                    session.git_history.remove(&row.root);
                }
                Filter::Current => {
                    session.git_history.insert(row.root, vec![]);
                }
                Filter::Selected(ids) => {
                    session.git_history.insert(row.root, ids);
                }
            }
        }
    }

    pub(in crate::app) fn restore_repositories(
        &mut self,
        preferred: Option<PathBuf>,
        by_name: bool,
        history: BTreeMap<PathBuf, Vec<String>>,
    ) {
        self.scm.by_name = by_name;
        self.scm.saved_refs = history;
        // Never run Git on a path taken from the session file. Wait for the
        // workspace scan to confirm membership, including an enclosing root.
        if !self.scm.scanned {
            self.scm.preferred = preferred;
        }
        self.repository_rows();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn terminal_menu_checks_catalog_snapshot_without_switching() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let first = root.join("one");
        let other = root.join("two");
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        let scan = git::Discovery {
            repositories: [&first, &other]
                .into_iter()
                .map(|path| git::Repository {
                    root: path.to_owned(),
                    branch: "main".into(),
                })
                .collect(),
            truncated: false,
        };
        app.scm.catalog.replace(&root, scan, Some(&first));
        let (epoch, selected) = app.terminal_repository().unwrap();
        assert_eq!(selected, first);
        assert!(app.terminal_repository_valid(epoch, &other));
        assert!(!app.terminal_repository_valid(epoch, &other.join("src")));
        assert!(!app.terminal_repository_valid(epoch.wrapping_add(1), &first));
        let open = || Action::RepositoryTerminal(epoch, other.clone(), None);
        app.act(open()).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), TERMINAL_PICKER);
        let rows = app.ui.choices.get_untracked();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].active);
        assert!(rows[0].action == Action::RepositoryTerminal(epoch, other.clone(), Some(true)));
        assert!(
            app.act(Action::RepositoryTerminal(epoch, first.clone(), Some(true)))
                .is_err()
        );
        let dir = root.join(".vscode");
        fs::create_dir_all(&dir).unwrap();
        let config = dir.join("settings.json");
        fs::write(
            &config,
            r#"{"terminal.sourceControlRepositoriesKind":"external", "terminal.explorerKind":"both"}"#,
        ).unwrap();
        assert!(app.act(rows[0].action.clone()).is_err());
        app.act(open()).unwrap();
        let external = app.ui.choices.get_untracked();
        assert_eq!(external.len(), 1);
        assert_eq!(external[0].label, EXTERNAL.1);
        app.act(Action::Cmd("dismiss".into())).unwrap();
        assert!(app.act(external[0].action.clone()).is_err());
        fs::write(
            &config,
            r#"{"terminal.sourceControlRepositoriesKind":"both"}"#,
        )
        .unwrap();
        app.act(open()).unwrap();
        assert_eq!(app.ui.choices.get_untracked().len(), 2);
        app.act(Action::Filter("exterNAL".into())).unwrap();
        assert!(app.ui.choices.get_untracked() == external);
        app.scm.epoch = epoch.wrapping_add(1);
        app.repository_rows();
        assert!(app.ui.palette.get_untracked().is_empty());
        assert!(app.act(external[0].action.clone()).is_err());
        assert_eq!(app.scm.catalog.selected(), Some(first.as_path()));
    }
}
