//! Window-local cache of closed editor histories.
use super::{Document, Editor, Path, PathBuf, workspace};
use crate::kernel::{ClosedHistory, ResourceId, UndoGroup};
use std::collections::VecDeque;
use workspace::FileIdentity;

const MAX_FILE: usize = 10 * 1024 * 1024;
const MAX_BYTES: usize = 20 * 1024 * 1024;

struct Stored {
    root: Box<Path>,
    path: Box<Path>,
    identity: FileIdentity,
    raw: Box<str>,
    history: ClosedHistory,
}

impl Stored {
    fn bytes(&self) -> usize {
        self.history
            .bytes()
            .saturating_add(self.raw.len())
            .saturating_add(self.root.as_os_str().len())
            .saturating_add(self.path.as_os_str().len())
            .saturating_add(size_of::<Self>() + size_of::<Box<Self>>())
    }

    fn read(&self, root: &Path) -> Option<String> {
        if root != self.root.as_ref() || identity(root, &self.path)? != self.identity {
            return None;
        }
        let raw = workspace::read(&self.path).ok()?;
        if raw != self.raw.as_ref() || identity(root, &self.path)? != self.identity {
            return None;
        }
        Some(raw)
    }
}

fn identity(root: &Path, path: &Path) -> Option<FileIdentity> {
    workspace::ops::check_resource(root, path).ok()?;
    FileIdentity::read(root, path).filter(|entry| !entry.directory)
}

#[derive(Default)]
pub(super) struct Cache {
    // The oldest history is at the front. Looking up a group member during
    // a speculative preflight must neither promote it nor consume it.
    entries: VecDeque<Box<Stored>>,
    bytes: usize,
}

impl Cache {
    pub(super) fn invalidate_path(&mut self, path: &Path) {
        let _ = self.forget_path(path);
    }

    pub(super) fn path_ready(&self, root: &Path, path: &Path, redo: bool, id: &ResourceId) -> bool {
        self.entries
            .iter()
            .find(|entry| entry.path.as_ref() == path)
            .is_none_or(|entry| {
                entry.history.is_path_history(redo, id) && entry.read(root).is_some()
            })
    }

    /// Transfer the archive only after the journal moved the same file.
    /// Rebuild the detached history without opening a tab or emitting LSP events.
    pub(super) fn move_path(
        &mut self,
        root: &Path,
        from: &Path,
        to: &Path,
        id: &ResourceId,
        replay: Option<bool>,
    ) {
        let Some(mut entry) = self.forget_path(from) else {
            return;
        };
        if entry.path.as_ref() != from {
            return;
        }
        entry.path = to.into();
        let Some(raw) = entry.read(root) else { return };
        let mut tabs = crate::model::Tabs::default();
        tabs.open(from.to_owned(), raw);
        let doc = &mut tabs.docs[0];
        let mut editor = entry.history.restore(doc);
        if let Some(redo) = replay {
            if !editor.replay_path_history(redo, id) {
                return;
            }
        } else {
            editor.begin_path_history(id);
        }
        doc.set_path(to.to_owned());
        self.remember(root, doc, editor);
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn extract(&mut self, index: usize) -> Option<Box<Stored>> {
        let stored = self.entries.remove(index)?;
        self.bytes -= stored.bytes();
        Some(stored)
    }

    fn forget_path(&mut self, path: &Path) -> Option<Box<Stored>> {
        let index = self.entries.iter().position(|entry| {
            entry.path.as_ref() == path
                || cfg!(windows)
                    && entry
                        .path
                        .as_os_str()
                        .eq_ignore_ascii_case(path.as_os_str())
        })?;
        self.extract(index)
    }

    pub(super) fn remember(&mut self, root: &Path, doc: &Document, editor: Editor) {
        let Some(path) = doc.path.as_deref() else {
            return;
        };
        // Even a close without a reusable stack invalidates any older stack
        // for this name (e.g. a file reopened through another workbench path).
        let _ = self.forget_path(path);
        let limit = MAX_FILE.min(workspace::MAX_BYTES as usize);
        if doc.dirty()
            || doc.search_config().is_some()
            || devet_search_document::is_search(path)
            || doc.text.len() > limit
        {
            return;
        }
        let Some(history) = editor.into_history(doc) else {
            return;
        };
        let _ = self.remove(history.id());
        let raw = doc.original();
        if raw.len() > limit || history.bytes().saturating_add(raw.len()) > MAX_BYTES {
            return;
        }
        let Some(id) = identity(root, path) else {
            return;
        };
        if workspace::read(path).ok().as_deref() != Some(raw.as_str())
            || identity(root, path) != Some(id)
        {
            return;
        }
        self.insert(
            Box::new(Stored {
                root: root.into(),
                path: path.into(),
                identity: id,
                raw: raw.into_boxed_str(),
                history,
            }),
            MAX_BYTES,
        );
    }

    fn insert(&mut self, stored: Box<Stored>, budget: usize) {
        let size = stored.bytes();
        let Some(room) = budget.checked_sub(size) else {
            return;
        };
        while self.bytes > room {
            let _ = self.extract(0);
        }
        self.bytes += size;
        self.entries.push_back(stored);
    }

    pub(super) fn take(&mut self, root: &Path, path: &Path, raw: &str) -> Option<ClosedHistory> {
        // A failed reopen consumes the entry too: reverting the file later
        // must not cause an abandoned stack to surface again.
        let stored = self.forget_path(path)?;
        if stored.path.as_ref() != path || stored.raw.as_ref() != raw {
            return None;
        }
        stored.read(root)?;
        Some(stored.history)
    }

    pub(super) fn candidate(
        &self,
        root: &Path,
        key: u64,
        group: &UndoGroup,
        redo: bool,
    ) -> Option<(PathBuf, String)> {
        let stored = self
            .entries
            .iter()
            .find(|entry| entry.history.id() == key)?;
        if stored.history.history_group(redo).as_ref() != Some(group)
            || !group.members().contains(&key)
        {
            return None;
        }
        let raw = stored.read(root)?;
        Some((stored.path.to_path_buf(), raw))
    }

    pub(super) fn resource_redo(
        &self,
        root: &Path,
        path: &Path,
        raw: &str,
        target: &str,
        id: &ResourceId,
    ) -> Option<u64> {
        let stored = self.entries.iter().find(|e| e.path.as_ref() == path)?;
        if stored.raw.as_ref() != raw || !stored.history.matches_resource_text(target, false, id) {
            return None;
        }
        stored.read(root)?;
        Some(stored.history.id())
    }

    pub(super) fn remove(&mut self, key: u64) -> Option<ClosedHistory> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.history.id() == key)?;
        Some(self.extract(index)?.history)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use std::fs;

    const RAW: &str = "\u{feff}一\r\ntwo\nthree\r";

    fn root() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = dunce::canonicalize(temp.path()).unwrap();
        (temp, path)
    }

    fn pending(tabs: &mut Tabs, path: &Path) -> (Document, Editor, UndoGroup) {
        let mut doc = tabs.preview(path.to_owned(), RAW.to_owned());
        let group = UndoGroup::new(vec![doc.id, doc.id + 1]);
        let mut editor = Editor::default();
        editor.insert(&mut doc, "new ");
        editor.tag_last_change(&group);
        editor.undo(&mut doc);
        assert!(!doc.dirty());
        (doc, editor, group)
    }

    fn remember(cache: &mut Cache, tabs: &mut Tabs, root: &Path, path: &Path) -> (u64, UndoGroup) {
        fs::write(path, RAW).unwrap();
        let (doc, editor, group) = pending(tabs, path);
        cache.remember(root, &doc, editor);
        (doc.id, group)
    }

    #[test]
    fn preflight_never_consumes_history_and_checks_group_identity_and_direction() {
        let (_tmp, root) = root();
        let path = root.join("redo.rs");
        let mut cache = Cache::default();
        let mut tabs = Tabs::default();
        let (key, group) = remember(&mut cache, &mut tabs, &root, &path);
        let other = UndoGroup::new(group.members().to_vec());
        assert!(cache.candidate(&root, key, &other, true).is_none());
        assert!(cache.candidate(&root, key, &group, false).is_none());
        for _ in 0..2 {
            assert_eq!(
                cache.candidate(&root, key, &group, true),
                Some((path.clone(), RAW.into()))
            );
        }
        let history = cache.remove(key).unwrap();
        assert_eq!(history.id(), key);
        assert_eq!(history.history_group(true), Some(group));
        assert!(cache.remove(key).is_none());
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn saved_change_can_undo_but_splitting_cancels_the_group_not_its_local_history() {
        let (_tmp, root) = root();
        let path = root.join("saved.rs");
        let mut tabs = Tabs::default();
        let id = tabs.open(path.clone(), "old".into());
        let mut editor = Editor::default();
        let group = UndoGroup::new(vec![id, id + 1]);
        editor.insert(&mut tabs.docs[0], "+");
        editor.tag_last_change(&group);
        let raw = tabs.docs[0].disk_text();
        fs::write(&path, &raw).unwrap();
        tabs.saved(id, path.clone());
        let mut cache = Cache::default();
        cache.remember(&root, &tabs.docs[0], editor);
        assert!(cache.candidate(&root, id, &group, false).is_some());
        group.split();
        assert!(cache.candidate(&root, id, &group, false).is_none());
        let history = cache.take(&root, &path, &raw).unwrap();
        assert_eq!(history.id(), id);
        assert_eq!(history.history_group(false), None);
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn successive_reopens_keep_the_original_group_key_and_raw_terminators() {
        let (_tmp, root) = root();
        let path = root.join("cycle.rs");
        let mut tabs = Tabs::default();
        let mut cache = Cache::default();
        let (key, group) = remember(&mut cache, &mut tabs, &root, &path);
        for _ in 0..2 {
            let (file, raw) = cache.candidate(&root, key, &group, true).unwrap();
            let mut doc = tabs.preview(file, raw);
            assert_ne!(doc.id, key);
            let mut editor = cache.remove(key).unwrap().restore(&doc);
            assert_eq!(editor.history_id(doc.id), key);
            editor.redo(&mut doc);
            assert!(doc.dirty());
            editor.undo(&mut doc);
            assert_eq!(doc.disk_text(), RAW);
            cache.remember(&root, &doc, editor);
            assert!(cache.remove(doc.id).is_none());
        }
        assert_eq!(cache.take(&root, &path, RAW).unwrap().id(), key);
    }

    #[test]
    fn different_file_same_bytes_and_changed_bytes_same_file_are_both_rejected() {
        let (_tmp, root) = root();
        let mut tabs = Tabs::default();
        let mut cache = Cache::default();
        let path = root.join("main.txt");
        let (key, group) = remember(&mut cache, &mut tabs, &root, &path);
        fs::rename(&path, root.join("old.txt")).unwrap();
        fs::write(&path, RAW).unwrap();
        assert!(cache.candidate(&root, key, &group, true).is_none());
        assert!(cache.take(&root, &path, RAW).is_none());
        assert_eq!(cache.bytes, 0);

        let (key, group) = remember(&mut cache, &mut tabs, &root, &path);
        fs::write(&path, RAW.replace("\r\n", "\n")).unwrap();
        assert!(cache.candidate(&root, key, &group, true).is_none());
        assert!(cache.take(&root, &path, RAW).is_none());
        fs::write(&path, RAW).unwrap();
        assert!(cache.take(&root, &path, RAW).is_none());
        remember(&mut cache, &mut tabs, &root, &path);
        assert!(
            cache
                .take(&root, &path, RAW.trim_start_matches('\u{feff}'))
                .is_none()
        );
        assert!(cache.take(&root, &path, RAW).is_none());
    }

    #[test]
    fn history_is_scoped_to_its_original_workspace_and_regular_files() {
        let (_tmp, outer) = root();
        let root = outer.join("workspace");
        fs::create_dir(&root).unwrap();
        let mut tabs = Tabs::default();
        let mut cache = Cache::default();
        let path = root.join("file.rs");
        let (key, group) = remember(&mut cache, &mut tabs, &root, &path);
        assert!(cache.candidate(&outer, key, &group, true).is_none());
        assert!(cache.take(&outer, &path, RAW).is_none());
        fs::create_dir(root.join("nested")).unwrap();
        fs::create_dir(root.join("nested/.git")).unwrap();
        for rejected in [
            outer.join("outside.rs"),
            root.join("nested/file.rs"),
            root.join("saved.CODE-SEARCH"),
        ] {
            remember(&mut cache, &mut tabs, &root, &rejected);
            assert_eq!(cache.bytes, 0);
        }
        let (doc, editor, _) = pending(&mut tabs, &path);
        fs::write(&path, "external").unwrap();
        cache.remember(&root, &doc, editor);
        assert_eq!(cache.bytes, 0);
        fs::write(&path, RAW).unwrap();
        let (mut doc, mut editor, _) = pending(&mut tabs, &path);
        editor.insert(&mut doc, "unsaved");
        cache.remember(&root, &doc, editor);
        assert_eq!(cache.bytes, 0);
        if fs::hard_link(&path, root.join("alias.rs")).is_ok() {
            let (doc, editor, _) = pending(&mut tabs, &path);
            cache.remember(&root, &doc, editor);
            assert_eq!(cache.bytes, 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn parent_link_is_rejected_even_if_the_same_file_can_be_reached() {
        let (_tmp, root) = root();
        let folder = root.join("folder");
        let moved = root.join("other");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("module.rs");
        let mut tabs = Tabs::default();
        let mut cache = Cache::default();
        let (key, group) = remember(&mut cache, &mut tabs, &root, &path);
        fs::rename(&folder, &moved).unwrap();
        std::os::unix::fs::symlink(moved, folder).unwrap();
        assert!(cache.candidate(&root, key, &group, true).is_none());
        assert!(cache.take(&root, &path, RAW).is_none());
    }

    #[test]
    fn replacing_and_evicting_entries_releases_the_full_charge() {
        let (_tmp, root) = root();
        let mut tabs = Tabs::default();
        let mut cache = Cache::default();
        let a = root.join("a");
        let (old, _) = remember(&mut cache, &mut tabs, &root, &a);
        let (first, first_group) = remember(&mut cache, &mut tabs, &root, &a);
        assert!(cache.remove(old).is_none());
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.bytes >= RAW.len() + cache.entries[0].history.bytes());
        let (second, _) = remember(&mut cache, &mut tabs, &root, &root.join("b"));
        let (third, _) = remember(&mut cache, &mut tabs, &root, &root.join("c"));
        let latest = cache.extract(2).unwrap();
        let budget = cache.entries[1].bytes() + latest.bytes();
        assert!(cache.candidate(&root, first, &first_group, true).is_some());
        cache.insert(latest, budget);
        assert_eq!(cache.bytes, budget);
        assert!(cache.remove(first).is_none());
        assert!(cache.remove(second).is_some());
        assert!(cache.remove(third).is_some());
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn disabling_restoration_on_reload_immediately_drops_closed_stacks() {
        use super::super::{WindowApp, create};
        let (_tmp, root) = root();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        let settings = root.join(".vscode/settings.json");
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        assert!(!app.editor_options.no_restore_undo);
        let path = root.join("a.rs");
        remember(&mut app.closed_history, &mut Tabs::default(), &root, &path);
        assert!(app.closed_history.bytes > 0);
        fs::write(&settings, r#"{"files.restoreUndoStack":false}"#).unwrap();
        app.reload_editor_settings();
        assert!(app.editor_options.no_restore_undo);
        assert_eq!(app.closed_history.bytes, 0);
        fs::write(&settings, r#"{"files.restoreUndoStack":"false"}"#).unwrap();
        app.reload_editor_settings();
        assert!(!app.editor_options.no_restore_undo);
        assert!(app.closed_history.take(&root, &path, RAW).is_none());
    }
}
