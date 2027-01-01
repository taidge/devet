//! Resolve a context action against the history snapshot that rendered its row.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HistoryCommand {
    Switch(usize),
    Delete(usize),
    BrowseSwitch,
    BrowseDelete,
    Changes,
    Files,
    Expand,
    Collapse,
    BranchFrom,
    CheckoutDetached,
    Merge,
    Rebase,
    CherryPick,
    CreateTag,
    CopyId,
    CopySubject,
    Open,
    Diff,
    CopyPath,
}

const STALE: &str = "History changed. Open the menu again.";

pub(super) enum Intent {
    Review(u64, usize),
    Edit(&'static str, git::RefSource),
    Branch {
        view: u64,
        reference: Reference,
        delete: bool,
    },
    Picker(&'static str),
    Dispatch(Git),
    Copy(String, &'static str),
}

fn copy_path(path: &Path) -> Result<Intent, String> {
    let text = path
        .to_str()
        .ok_or("Cannot copy a non-UTF-8 path as text")?;
    Ok(Intent::Copy(
        text.to_owned(),
        "Repository-relative path copied",
    ))
}

// The action carries the index in the unfiltered reference snapshot. In
// particular a tag with the same short name can never stand in for a branch.
fn eligible(reference: &Reference, current: &str, delete: bool) -> bool {
    match reference.kind {
        RefKind::Local => reference.name != current,
        RefKind::Remote => !delete,
        RefKind::Tag => false,
    }
}

pub(super) fn branch_menus(
    commits: &[Commit],
    current: &str,
) -> Vec<Vec<(String, HistoryCommand)>> {
    commits
        .iter()
        .map(|entry| {
            let mut items = vec![];
            for (i, reference) in entry.references.iter().enumerate() {
                if reference.oid != entry.oid || !eligible(reference, current, false) {
                    continue;
                }
                let label = match reference.kind {
                    RefKind::Remote => format!("{} · remote", reference.name),
                    _ => reference.name.clone(),
                };
                items.push((label.clone(), HistoryCommand::Switch(i)));
                if eligible(reference, current, true) {
                    items.push((label, HistoryCommand::Delete(i)));
                }
            }
            items
        })
        .collect()
}

impl App {
    fn menu_history(&self) -> Option<&History> {
        let ui = self.ui.scm;
        self.scm.history.as_ref().filter(|_| {
            self.panel == "scm"
                && ui.history.get_untracked()
                && !ui.overview.open.get_untracked()
                && !ui.artifacts.open.get_untracked()
                && self.ui.palette.with_untracked(String::is_empty)
                && self
                    .scm
                    .status
                    .as_ref()
                    .is_some_and(|s| self.scm.catalog.selected() == Some(s.root.as_path()))
        })
    }

    pub(super) fn history_branch_visible(&self, view: u64) -> bool {
        self.menu_history()
            .is_some_and(|h| h.view_id == view && h.current.is_none())
    }

    // Revalidate against the current projection as well as the model. A
    // folder can hide its children without changing the snapshot's view ID.
    pub(super) fn history_intent(
        &self,
        target: Git,
        command: HistoryCommand,
    ) -> Result<Intent, String> {
        use HistoryCommand as C;
        let ui = self.ui.scm;
        let h = self.menu_history().ok_or(STALE)?;
        let icon = ui
            .history_rows
            .with_untracked(|rows| {
                rows.iter().find_map(|row| match &row.action {
                    Action::Scm(action) if *action == target => Some(row.icon.clone()),
                    _ => None,
                })
            })
            .ok_or(STALE)?;
        match target {
            Git::HistoryEntry(view, index) if view == h.view_id && h.current.is_none() => {
                let entry = h.commits.get(index).ok_or(STALE)?;
                match command {
                    C::BranchFrom
                    | C::CreateTag
                    | C::CheckoutDetached
                    | C::Merge
                    | C::Rebase
                    | C::CherryPick => {
                        if h.head != self.repository()?.head {
                            return Err(STALE.into());
                        }
                        let cmd = match command {
                            C::BranchFrom => "gitBranchFrom",
                            C::CheckoutDetached => "gitCheckoutDetached",
                            C::Merge => "gitMerge",
                            C::Rebase => "gitRebase",
                            C::CherryPick => "gitCherryPick",
                            _ => "gitCreateTag",
                        };
                        Ok(Intent::Edit(cmd, git::RefSource::Commit(entry.oid.clone())))
                    }
                    C::BrowseSwitch | C::BrowseDelete => {
                        let delete = command == C::BrowseDelete;
                        let current = &self.repository()?.branch;
                        if entry
                            .references
                            .iter()
                            .filter(|r| r.oid == entry.oid && eligible(r, current, delete))
                            .nth(sapid::menu::MAX_MENU_LEVEL_ITEMS)
                            .is_none()
                        {
                            return Err(STALE.into());
                        }
                        Ok(Intent::Picker(if delete {
                            "gitDelete"
                        } else {
                            "gitBranches"
                        }))
                    }
                    C::Switch(i) | C::Delete(i) => {
                        let delete = matches!(command, C::Delete(_));
                        let repo = self.repository()?;
                        let reference = entry
                            .references
                            .get(i)
                            .filter(|r| {
                                entry.oid == r.oid
                                    && h.head == repo.head
                                    && eligible(r, &repo.branch, delete)
                            })
                            .ok_or(STALE)?;
                        Ok(Intent::Branch {
                            view,
                            reference: reference.clone(),
                            delete,
                        })
                    }
                    C::Changes => Ok(Intent::Review(view, index)),
                    C::Files => Ok(Intent::Dispatch(Git::HistoryEntry(view, index))),
                    C::Expand | C::Collapse => Ok(Intent::Dispatch(Git::HistoryExpand(
                        view,
                        index,
                        command == C::Expand,
                    ))),
                    C::CopyId => Ok(Intent::Copy(entry.oid.clone(), "Commit ID copied")),
                    C::CopySubject => {
                        Ok(Intent::Copy(entry.subject.clone(), "Commit subject copied"))
                    }
                    _ => Err(STALE.into()),
                }
            }
            Git::HistoryEntry(view, index) if view == h.view_id && h.current.is_some() => {
                let file = h.files.get(index).ok_or(STALE)?;
                match command {
                    C::Open => Ok(Intent::Dispatch(Git::HistoryOpen(view, index))),
                    C::Diff => Ok(Intent::Dispatch(Git::HistoryEntry(view, index))),
                    C::CopyPath => copy_path(&file.path),
                    _ => Err(STALE.into()),
                }
            }
            Git::HistoryInline {
                view,
                commit,
                token,
                file,
                ..
            } if view == h.view_id && h.current.is_none() => {
                let entry = h.commits.get(commit).ok_or(STALE)?;
                let change = h.inline.file(&entry.oid, token, file).ok_or(STALE)?;
                match command {
                    C::Open | C::Diff => Ok(Intent::Dispatch(Git::HistoryInline {
                        view,
                        commit,
                        token,
                        file,
                        open: command == C::Open,
                    })),
                    C::CopyPath => copy_path(&change.path),
                    _ => Err(STALE.into()),
                }
            }
            Git::RangeInline {
                view,
                direction,
                token,
                file,
                ..
            } if view == h.view_id && h.current.is_none() => {
                let change = h.inline.file(direction.label(), token, file).ok_or(STALE)?;
                match command {
                    C::Open | C::Diff => Ok(Intent::Dispatch(Git::RangeInline {
                        view,
                        direction,
                        token,
                        file,
                        open: command == C::Open,
                    })),
                    C::CopyPath => copy_path(&change.path),
                    _ => Err(STALE.into()),
                }
            }
            Git::HistoryFolder(view, path, false)
                if view == h.view_id && h.current.is_some() && self.scm.history_tree =>
            {
                match command {
                    C::Diff => Ok(Intent::Dispatch(Git::HistoryFolder(view, path, true))),
                    C::Expand if icon == "folder" => {
                        Ok(Intent::Dispatch(Git::HistoryFolder(view, path, false)))
                    }
                    C::Collapse if icon == "folder-open" => {
                        Ok(Intent::Dispatch(Git::HistoryFolder(view, path, false)))
                    }
                    C::CopyPath => copy_path(&path),
                    _ => Err(STALE.into()),
                }
            }
            _ => Err(STALE.into()),
        }
    }

    pub(in crate::app) fn history_menu(
        &mut self,
        target: Git,
        command: HistoryCommand,
    ) -> Result<(), String> {
        match self.history_intent(target, command)? {
            Intent::Edit(cmd, source) => self.start_ref_edit(cmd, source),
            Intent::Picker(mode) => self.git_picker(mode),
            Intent::Branch {
                view,
                reference,
                delete,
            } => {
                let repo = self.repository()?;
                self.start_git(Job::PrepareRef {
                    view,
                    reference,
                    delete,
                    branch: repo.branch.clone(),
                    head: repo.head.clone(),
                })
            }
            Intent::Copy(content, status) => {
                arboard::Clipboard::new()
                    .and_then(|mut clipboard| clipboard.set_text(content))
                    .map_err(|e| format!("Clipboard: {e}"))?;
                self.status(status);
                Ok(())
            }
            Intent::Review(view, index) => {
                self.comparison += 1;
                self.open_graph_review(view, index)
            }
            Intent::Dispatch(action) => self.act(Action::Scm(action)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::repository_tests::{git, init, settle};
    use super::*;

    #[test]
    fn integration_commands_capture_the_displayed_commit_and_reject_a_changed_head() {
        let temp = tempfile::tempdir().unwrap();
        let root = init(temp.path(), "base");
        let oid = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["commit", "--allow-empty", "-qm", "next"]);
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("gitHistory").unwrap();
        settle(&mut app);
        let graph = app.scm.history.as_ref().unwrap();
        let index = graph.commits.iter().position(|c| c.oid == oid).unwrap();
        let target = Git::HistoryEntry(graph.view_id, index);
        for (command, mode) in [
            (HistoryCommand::Merge, "gitMerge"),
            (HistoryCommand::Rebase, "gitRebase"),
            (HistoryCommand::CherryPick, "gitCherryPick"),
        ] {
            assert!(matches!(app.history_intent(target.clone(), command),
                Ok(Intent::Edit(cmd, git::RefSource::Commit(id))) if cmd == mode && id == oid
            ));
        }
        app.scm.status.as_mut().unwrap().head = oid;
        assert!(
            app.history_intent(target.clone(), HistoryCommand::Merge)
                .is_err()
        );
        assert!(app.history_intent(target, HistoryCommand::Rebase).is_err());
    }
}
