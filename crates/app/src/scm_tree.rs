//! Change rows carry a view generation. Only a folder still shown in the
//! current group may issue an action, including actions on compressed paths.
use super::*;
use devet_storage::ChangeView;
use git::tree::{Entry, GROUPS, Mode, Page, Sort};

fn scroll_row(pages: &[Page; 3], group: Group, index: usize) -> usize {
    let preceding: usize = pages[..group as usize]
        .iter()
        .filter(|p| p.total > 0)
        .map(|p| {
            if p.collapsed {
                1
            } else {
                1 + p.rows.len() + usize::from(p.more)
            }
        })
        .sum();
    preceding + 1 + index
}

impl App {
    pub(in crate::app) fn saved_change_view(&self) -> ChangeView {
        let mode = self.scm.mode;
        let mut budget = 128 * 1024usize;
        let folded = self
            .scm
            .tree
            .folded()
            .into_iter()
            .filter_map(|(root, group, path)| {
                budget =
                    budget.checked_sub(root.as_os_str().len() + path.as_os_str().len() + 16)?;
                Some((root, group as u8, path))
            })
            .take(1024)
            .collect();
        ChangeView {
            tree: mode.tree,
            full_folders: !mode.compact,
            sort: match mode.sort {
                Sort::Path => 0,
                Sort::Name => 1,
                Sort::Status => 2,
            },
            folded,
        }
    }

    pub(in crate::app) fn restore_change_view(&mut self, view: ChangeView) {
        self.scm.mode = Mode {
            tree: view.tree,
            compact: !view.full_folders,
            sort: match view.sort {
                1 => Sort::Name,
                2 => Sort::Status,
                _ => Sort::Path,
            },
        };
        self.scm.tree.restore(
            view.folded
                .into_iter()
                .filter_map(|(root, id, path)| Some((root, *GROUPS.get(id as usize)?, path)))
                .collect(),
        );
        self.scm_rows();
    }

    pub(super) fn scm_rows(&mut self) {
        if let Some(repo) = &self.scm.status {
            self.scm.tree.sync(repo, self.scm.mode);
        }
        self.paint_changes(None);
    }

    fn paint_changes(&mut self, reveal: Option<(Group, usize)>) {
        let pages = GROUPS.map(|g| {
            if self.scm.status.is_some() {
                self.scm.tree.page(g)
            } else {
                Page::default()
            }
        });
        let ui = self.ui.scm;
        for (count, page) in ui.counts.into_iter().zip(&pages) {
            set(count, page.total);
        }
        self.scm.tree_epoch = self.scm.tree_epoch.wrapping_add(1);
        let row = reveal.map(|(group, i)| scroll_row(&pages, group, i));
        ui.tree.update(self.scm.tree_epoch, self.scm.mode, pages);
        self.commit_state();
        if let Some(i) = row
            && let Some(node) = ui.tree.node.get_untracked()
        {
            let _ = self.scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: i.saturating_sub(1) as f64 * 28.,
            });
        }
    }

    pub(super) fn tree_command(&mut self, cmd: &str) -> Result<(), String> {
        let mut mode = self.scm.mode;
        match cmd {
            "gitToggleTree" => mode.tree = !mode.tree,
            "gitList" => mode.tree = false,
            "gitTree" | "gitExpandFolders" | "gitCollapseFolders" => mode.tree = true,
            "gitCompactFolders" => {
                mode.tree = true;
                mode.compact = !mode.compact;
            }
            "gitRevealChange" => return self.request_reveal_change(),
            _ => {
                mode.tree = false;
                mode.sort = match cmd {
                    "gitSortPath" => Sort::Path,
                    "gitSortName" => Sort::Name,
                    "gitSortStatus" => Sort::Status,
                    "gitSortChanges" => match mode.sort {
                        Sort::Path => Sort::Name,
                        Sort::Name => Sort::Status,
                        Sort::Status => Sort::Path,
                    },
                    _ => return Err("Unknown change view command".into()),
                };
            }
        }
        self.panel = "scm";
        self.changes_view();
        self.layout();
        self.scm.mode = mode;
        if let Some(repo) = &self.scm.status {
            self.scm.tree.sync(repo, mode);
            if matches!(cmd, "gitExpandFolders" | "gitCollapseFolders") {
                self.scm.tree.collapse_all(cmd == "gitCollapseFolders");
            }
        } else if !self.scm.busy {
            self.start_git(Job::Refresh)?;
        }
        self.paint_changes(None);
        Ok(())
    }

    fn request_reveal_change(&mut self) -> Result<(), String> {
        let path = self
            .tabs
            .current()
            .and_then(|d| d.path.clone())
            .ok_or("Open a saved file first")?;
        let root = self
            .repository_owner(&path)
            .ok_or("File is outside the discovered repositories")?
            .to_owned();
        if self.scm.catalog.selected() != Some(root.as_path()) {
            self.select_repository(self.scm.epoch, &root)?;
        }
        self.panel = "scm";
        self.changes_view();
        self.layout();
        // Refresh the on-disk state even when invoked from a hidden sidebar.
        self.scm.reveal_change = Some(path);
        if !self.scm.busy {
            self.start_git(Job::Refresh)?;
        } else if self.scm.status.is_some() {
            self.scm.refresh = true;
        }
        Ok(())
    }

    pub(super) fn finish_reveal_change(&mut self) {
        let Some(path) = self.scm.reveal_change.take() else {
            return;
        };
        let Some(repo) = &self.scm.status else {
            return;
        };
        let Ok(rel) = path.strip_prefix(&repo.root) else {
            return;
        };
        // Prefer the working copy if a file is also partially staged.
        for group in [Group::Changes, Group::Untracked, Group::Staged] {
            if let Some(i) = self.scm.tree.reveal(group, rel) {
                self.paint_changes(Some((group, i)));
                self.status(format!("{} · {}", group.title(), rel.display()));
                return;
            }
        }
        self.status("Active file has no Git changes on disk");
    }

    pub(in crate::app) fn scm_tree_action(
        &mut self,
        epoch: u64,
        group: Group,
        path: PathBuf,
        op: &str,
    ) -> Result<(), String> {
        if epoch != self.scm.tree_epoch || self.scm.history.is_some() {
            return Err("Change view changed. Select the folder again.".into());
        }
        let status = self.repository()?;
        let header = path.as_os_str().is_empty();
        let page = self.scm.tree.page(group);
        if page.total == 0
            || (!header
                && (page.collapsed
                    || !page
                        .rows
                        .iter()
                        .any(|r| matches!(&r.entry,Entry::Folder{path:p,..} if p==&path))))
        {
            return Err("Change folder is no longer visible".into());
        }
        match op {
            "toggle" => {
                if !self.scm.tree.toggle(group, &path) {
                    return Err("Folder is no longer available".into());
                }
                self.paint_changes(None);
            }
            "more" if header && page.more && !page.collapsed => {
                self.scm.tree.more(group);
                self.paint_changes(None);
            }
            "diff" => {
                if self.scm.busy {
                    return Err("Git is busy".into());
                }
                self.comparison += 1;
                self.start_multi(MultiDiff::scoped(group, path));
                self.start_git(Job::Refresh)?;
            }
            "stage" if !header => {
                if self.scm.busy || self.files.busy {
                    return Err("Wait for the workspace operation to finish".into());
                }
                let plan = git::FolderPlan::new(status, group, path)?;
                let (title, body) = (plan.title(), plan.describe());
                self.review(Review::GitFolder { epoch, plan }, title, body);
            }
            _ => return Err("Change action unavailable".into()),
        }
        Ok(())
    }

    pub(in crate::app) fn apply_git_folder(
        &mut self,
        epoch: u64,
        plan: git::FolderPlan,
    ) -> Result<(), String> {
        if epoch != self.scm.tree_epoch || self.repository()?.root != plan.root() {
            return Err("Repository or change view changed. Review the folder again.".into());
        }
        if self.files.busy {
            return Err("Wait for the workspace operation to finish".into());
        }
        self.start_git(Job::Folder(plan))
    }
}
