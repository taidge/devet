//! Commit and incoming/outgoing snapshots share a read-only file view.
//! A displayed file always addresses the original history::File slice.
use super::*;
use git::tree::Node;

impl History {
    pub(super) fn file_rows(&self) -> impl Iterator<Item = Item> {
        self.paths.page().map(|(node, flag)| match node {
            Node::Folder {
                path,
                label,
                depth,
                count,
            } => Item {
                label: label.clone(),
                detail: if *count == 1 {
                    "1 file".into()
                } else {
                    format!("{count} files")
                },
                icon: if flag { "folder" } else { "folder-open" }.into(),
                depth: *depth,
                active: false,
                action: Action::Scm(Git::HistoryFolder(self.view_id, path.clone(), false)),
            },
            Node::File { index, depth } => {
                let file = &self.files[*index];
                let path = file.path.to_string_lossy();
                let detail = if let Some(old) = &file.previous {
                    format!("{} → {path}", old.display())
                } else {
                    path.into_owned()
                };
                Item {
                    label: name(&file.path),
                    detail,
                    icon: file.kind.to_string(),
                    depth: *depth,
                    active: flag,
                    action: Action::Scm(Git::HistoryEntry(self.view_id, *index)),
                }
            }
        })
    }
}

impl App {
    pub(super) fn scroll_history(&self, row: usize) {
        // The virtual list maps logical offsets to the renderer's physical range.
        set(self.ui.scm.history_position, row as f64 * 48.);
    }

    pub(super) fn history_files_command(&mut self, cmd: &str) -> Result<(), String> {
        let reveal = cmd == "gitHistoryReveal";
        if reveal
            && self
                .scm
                .history
                .as_ref()
                .is_some_and(|h| h.current.is_none())
        {
            return self.reveal_inline_history_file(false);
        }
        let tree = match cmd {
            "gitHistoryList" => false,
            "gitHistoryTree" | "gitHistoryCollapse" | "gitHistoryExpand" => true,
            "gitHistoryReveal" => self.scm.history_tree,
            _ => return Err("Unknown history view".into()),
        };
        let Some(h) = self.scm.history.as_mut().filter(|h| h.current.is_some()) else {
            if !matches!(cmd, "gitHistoryList" | "gitHistoryTree") {
                return Err("Open a commit or incoming/outgoing changes first".into());
            }
            self.scm.history_tree = tree;
            set(self.ui.scm.history_tree, tree);
            if self.scm.history.is_none() {
                self.scm_cmd("gitHistory")?;
            } else {
                self.panel = "scm";
                self.layout();
                self.status("Select a commit to view its changes");
            }
            return Ok(());
        };
        self.scm.history_tree = tree;
        h.paths.mode(&h.files, tree);
        if matches!(cmd, "gitHistoryCollapse" | "gitHistoryExpand") {
            h.paths.collapse_all(cmd == "gitHistoryCollapse");
        }
        let y = if reveal {
            // Leave one row for context. "View All Changes" occupies row 0.
            h.paths.reveal().ok_or("Select a history file first")?
        } else {
            0
        };
        self.panel = "scm";
        self.layout();
        self.history_rows();
        self.scroll_history(y);
        Ok(())
    }

    pub(super) fn history_folder(
        &mut self,
        id: u64,
        path: &Path,
        review: bool,
    ) -> Result<(), String> {
        let h = self
            .scm
            .history
            .as_mut()
            .filter(|h| h.view_id == id && self.scm.history_tree && self.panel == "scm")
            .ok_or("History folder changed. Select it again.")?;
        let details = h.current.as_ref().ok_or("Select a comparison first")?;
        if review {
            let files = h
                .paths
                .folder(path)?
                .into_iter()
                .map(|i| h.files[i].clone())
                .collect();
            let comparison = details.review(files);
            let title = format!("{} · {}", comparison.title(), path.display());
            self.start_multi(comparison);
            set(self.ui.scm.title, title);
        } else {
            h.paths.toggle(path)?;
            self.history_rows();
        }
        Ok(())
    }
}
