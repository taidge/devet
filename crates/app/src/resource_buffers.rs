//! In-memory participants of a reversible workspace file operation.
use super::*;
use crate::kernel::ResourceId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BufferEdit {
    pub before: Option<PathBuf>,
    pub after: PathBuf,
    pub disk: String,
    pub old: String,
    pub new: String,
}
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(super) struct BufferGroup(pub Vec<BufferEdit>);

fn require_absent(app: &App, path: &Path) -> Result<(), String> {
    if app.tabs.find_path(path).is_none()
        && matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        Ok(())
    } else {
        Err(format!(
            "Workspace edit destination occupied: {}",
            path.display()
        ))
    }
}

impl BufferGroup {
    /// Check the actual transaction, not just equivalent current text.
    /// A recreated file has no editor on redo. A closed existing file must
    /// have retained its redo stack and its exact original disk identity.
    pub(super) fn check_history(
        &self,
        app: &App,
        undo: bool,
        id: &ResourceId,
    ) -> Result<Vec<(usize, u64)>, String> {
        let mut closed = Vec::new();
        for (index, edit) in self.0.iter().enumerate() {
            if edit.old == edit.new {
                continue;
            }
            let (path, target) = if undo {
                (&edit.after, &edit.old)
            } else if let Some(path) = &edit.before {
                (path, &edit.new)
            } else {
                continue;
            };
            let conflict = || {
                format!(
                    "Workspace edit history changed in {} · undo newer edits first",
                    path.display()
                )
            };
            if let Some(doc) = app.tabs.find_path(path) {
                if !app
                    .editors
                    .get(&doc)
                    .is_some_and(|e| e.matches_resource_text(target, undo, id))
                {
                    return Err(conflict());
                }
            } else if !undo && !app.editor_options.no_restore_undo {
                let key = app
                    .closed_history
                    .resource_redo(&app.root, path, &edit.disk, target, id)
                    .ok_or_else(conflict)?;
                closed.push((index, key));
            } else {
                return Err(conflict());
            }
        }
        Ok(closed)
    }

    /// Called only after a successful journal reversal. Install the previously
    /// verified archives under their old names before the tabs are relocated.
    pub(super) fn reopen(&self, app: &mut App, closed: Vec<(usize, u64)>) {
        if closed.is_empty() {
            return;
        }
        let active = app.tabs.active;
        for (index, key) in closed {
            let edit = &self.0[index];
            let history = app
                .closed_history
                .remove(key)
                .expect("validated resource archive");
            let doc = app
                .tabs
                .open(edit.before.clone().unwrap(), edit.disk.clone());
            app.editors
                .insert(doc, history.restore(app.tabs.current().unwrap()));
        }
        if let Some(id) = active {
            app.tabs.select(id);
        }
    }

    /// Validate the whole set before the journal touches any path. In particular,
    /// a clean disk snapshot alone says nothing about a dirty editor.
    pub(super) fn validate(&self, app: &App, undo: bool) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        for edit in &self.0 {
            let before = edit.before.as_deref();
            let after = edit.after.as_path();
            for path in std::iter::once(after).chain(before.filter(|p| *p != after)) {
                workspace::ops::check_resource(&app.root, path)?;
                #[cfg(windows)]
                let key = path.to_string_lossy().to_lowercase();
                #[cfg(not(windows))]
                let key = path;
                if !seen.insert(key) || devet_search_document::is_search(path) {
                    return Err(format!("Invalid workspace edit target: {}", path.display()));
                }
            }
            if edit.old.contains(['\r', '\0'])
                || edit.new.contains(['\r', '\0'])
                || edit.old.len().max(edit.new.len()) as u64 > workspace::MAX_BYTES
                || before.is_none() && (!edit.disk.is_empty() || !edit.old.is_empty())
            {
                return Err("Invalid workspace buffer snapshot".into());
            }
            let (path, expected) = if undo {
                if let Some(original) = before.filter(|p| *p != after) {
                    require_absent(app, original)?;
                }
                (after, &edit.new)
            } else {
                if before != Some(after) {
                    require_absent(app, after)?;
                }
                let Some(original) = before else {
                    continue;
                };
                (original, &edit.old)
            };
            let stale = || format!("Workspace edit target changed: {}", path.display());
            let raw = workspace::read(path)?;
            if raw != edit.disk {
                return Err(stale());
            }
            let mut local = Tabs::default();
            let doc = if let Some(id) = app.tabs.find_path(path) {
                app.tabs
                    .docs
                    .iter()
                    .find(|doc| doc.id == id)
                    .ok_or_else(stale)?
            } else {
                // A missing editor cannot stand in for unsaved edits. Undo in
                // particular must never recreate an abandoned dirty buffer.
                if undo {
                    return Err(stale());
                }
                local.open(path.to_owned(), raw);
                local.current().ok_or_else(stale)?
            };
            if doc.path.as_deref() != Some(path)
                || doc.search_config().is_some()
                || doc.original() != edit.disk
                || &doc.text != expected
            {
                return Err(stale());
            }
            let target = if undo { &edit.old } else { &edit.new };
            // Most files fit even if every LF were expanded to CRLF. Simulate
            // the actual line map only when that upper bound exceeds the limit.
            if (target.len() * 2 + 3) as u64 > workspace::MAX_BYTES
                && doc.workspace_replacement_size(target) as u64 > workspace::MAX_BYTES
            {
                return Err("Workspace edit exceeds the editor file size limit".into());
            }
        }
        Ok(())
    }

    /// A selection containing only text changes bypasses the file journal.
    pub(super) fn apply(&self, app: &mut App, undo: bool) {
        self.for_each_buffer(app, |editor, doc, edit| {
            editor.replace_workspace_text(doc, if undo { &edit.old } else { &edit.new }, undo);
        });
    }

    pub(super) fn begin(&self, app: &mut App, resource: &ResourceId) {
        self.for_each_buffer(app, |editor, doc, edit| {
            editor.begin_resource_text(doc, &edit.new, resource)
        });
    }

    pub(super) fn replay(&self, app: &mut App, undo: bool, resource: &ResourceId) {
        self.for_each_buffer(app, |editor, doc, edit| {
            if edit.old == edit.new {
                return;
            }
            if !undo && edit.before.is_none() {
                editor.begin_resource_text(doc, &edit.new, resource);
            } else {
                let target = if undo { &edit.old } else { &edit.new };
                assert!(
                    editor.replace_resource_text(doc, target, undo, resource),
                    "preflighted resource edit"
                );
            }
        });
    }

    /// For both directions the model is at the *post*-operation paths here.
    /// The journal may already have moved/deleted those files on disk.
    fn for_each_buffer(
        &self,
        app: &mut App,
        mut apply: impl FnMut(&mut Editor, &mut Document, &BufferEdit),
    ) {
        let active = app.tabs.active;
        for edit in &self.0 {
            let id = app
                .tabs
                .find_path(&edit.after)
                .unwrap_or_else(|| app.open_buffer(edit.after.clone(), edit.disk.clone()));
            let doc = app
                .tabs
                .docs
                .iter_mut()
                .find(|d| d.id == id)
                .expect("opened buffer");
            let editor = app.editors.entry(id).or_default();
            apply(editor, doc, edit);
        }
        if let Some(id) = active {
            app.tabs.select(id);
        }
    }

    pub(super) fn allows_removal(&self, path: &Path) -> bool {
        self.0.iter().any(|edit| {
            edit.before.is_none()
                && edit.disk.is_empty()
                && edit.old.is_empty()
                && edit.after == path
        })
    }

    pub(super) fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.0.capacity() * size_of::<BufferEdit>()
            + self
                .0
                .iter()
                .map(|edit| {
                    edit.before.as_ref().map_or(0, PathBuf::capacity)
                        + edit.after.capacity()
                        + edit.disk.capacity()
                        + edit.old.capacity()
                        + edit.new.capacity()
                })
                .sum::<usize>()
    }
}

#[cfg(test)]
#[path = "resource_buffers_tests.rs"]
mod tests;
