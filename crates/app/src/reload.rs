//! Keep open documents coherent across a Git work tree change.
use super::*;

impl App {
    pub(super) fn git_preflight(&self, root: &Path) -> Result<(), String> {
        if self.files.busy {
            return Err("Wait for the file operation to finish".into());
        }
        for doc in &self.tabs.docs {
            if doc.dirty()
                && doc.path.as_ref().is_some_and(|p| {
                    p.starts_with(root) && self.repository_owner(p).is_none_or(|r| r == root)
                })
            {
                return Err(format!(
                    "Save or close {} before changing the working tree",
                    doc.title
                ));
            }
        }
        Ok(())
    }

    pub(super) fn git_reloaded(&mut self, root: &Path) {
        let files: Vec<_> = self
            .tabs
            .docs
            .iter()
            .filter_map(|d| {
                if self
                    .repository_owner(d.path.as_ref()?)
                    .is_some_and(|r| r != root)
                {
                    return None;
                }
                Some((
                    d.id,
                    d.path
                        .as_ref()?
                        .strip_prefix(root)
                        .ok()
                        .map(|p| root.join(p))?,
                ))
            })
            .collect();
        let mut kept = 0;
        let mut changed = false;
        for (id, path) in files {
            let doc = self.tabs.docs.iter().find(|d| d.id == id).unwrap();
            // A user can edit after the worker started. Never overwrite
            // those edits. Save will compare the original snapshot again.
            if doc.dirty() {
                kept += 1;
                continue;
            }
            match workspace::read(&path) {
                Ok(raw) if raw == doc.original() => continue,
                Ok(raw) => {
                    let (row, col) = self.editors.get(&id).map_or((1, 1), |ed| ed.cursor(doc));
                    self.tabs.reload(id, &raw);
                    self.disk.saved(id);
                    let doc = self.tabs.docs.iter().find(|d| d.id == id).unwrap();
                    let mut ed = Editor::default();
                    ed.jump(doc, row, col, false);
                    self.editors.insert(id, ed);
                }
                Err(_) if matches!(path.try_exists(), Ok(false)) => {
                    if self.panes.other == Some(id) {
                        self.join_panes();
                    }
                    self.tabs.close(id);
                    self.disk.saved(id);
                    self.editors.remove(&id);
                }
                Err(_) => {
                    kept += 1;
                    continue;
                }
            }
            changed = true;
        }
        if self.diff_open() {
            let _ = self.scm_cmd("closeDiff");
        }
        self.reset_services();
        self.refresh_index();
        self.search_version += 1;
        self.search();
        if changed {
            self.show(None);
        } else {
            self.sync_documents();
            self.mark_active();
            self.render(false);
        }
        if kept > 0 {
            self.status(format!(
                "Kept {kept} modified or unreadable tabs · review before saving"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_changes_reload_clean_tabs_and_preserve_concurrent_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let win = WindowApp::new();
        let mut app = create(&win, root);
        let files = ["a.txt", "b.txt", "c.txt"].map(|n| root.join(n));
        for path in &files {
            std::fs::write(path, "abc\nold\n").unwrap();
            app.open(path.clone(), Some((2, 4))).unwrap();
        }
        app.git_preflight(root).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, " local");
        app.edited();
        assert!(app.git_preflight(root).is_err());
        std::fs::write(&files[0], "新").unwrap();
        std::fs::remove_file(&files[1]).unwrap();
        std::fs::write(&files[2], "external").unwrap();
        app.git_reloaded(root);
        assert_eq!(app.tabs.docs.len(), 2);
        assert_eq!(app.tabs.docs[0].text, "新");
        assert_eq!(app.tabs.current().unwrap().text, "abc\nold local\n");
        let id = app.tabs.active.unwrap();
        assert!(app.save(id, false).is_err());
        app.open(files[0].clone(), None).unwrap();
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "新");
    }
}
