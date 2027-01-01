//! File operations and buffer edits share one journal-owned identity. Editors
//! retain only weak links, so evicting a journal entry leaves ordinary text undo.
use super::{ClosedHistory, Document, Editor, History, HistoryLink, Transaction};
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct ResourceId(Arc<()>);

impl PartialEq for ResourceId {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ResourceId {}

impl History {
    pub(super) fn resource_id(&self) -> Option<ResourceId> {
        match &self.link {
            Some(HistoryLink::Resource(id)) => id.upgrade().map(ResourceId),
            _ => None,
        }
    }

    pub(super) fn restores_workspace(&self, target: &str) -> bool {
        matches!(&self.transaction, Transaction::Lines { changes, .. } if changes.restores_workspace(target))
    }

    fn matches_resource(&self, target: &str, id: &ResourceId) -> bool {
        self.resource_id().as_ref() == Some(id) && self.restores_workspace(target)
    }
}

impl ClosedHistory {
    pub fn resource_id(&self, redo: bool) -> Option<ResourceId> {
        self.pending_history(redo)?.resource_id()
    }

    pub fn matches_resource_text(&self, target: &str, undo: bool, id: &ResourceId) -> bool {
        self.pending_history(!undo)
            .is_some_and(|entry| entry.matches_resource(target, id))
    }
}

impl History {
    pub(super) fn path_marker(id: &ResourceId) -> History {
        History {
            sequence: 0,
            link: Some(HistoryLink::Resource(Arc::downgrade(&id.0))),
            transaction: Transaction::Path,
            detail: Default::default(),
            tracked: None,
            secondary: Vec::new(),
            whole_word: false,
            upstream: false,
        }
    }
}

impl Editor {
    /// Inspect only the immediately reachable transaction in this direction.
    pub fn resource_id(&self, redo: bool) -> Option<ResourceId> {
        self.pending_history(redo)?.resource_id()
    }

    /// Validate the target and journal identity before replaying any file.
    pub fn matches_resource_text(&self, target: &str, undo: bool, id: &ResourceId) -> bool {
        self.pending_history(!undo)
            .is_some_and(|entry| entry.matches_resource(target, id))
    }

    /// Start a fresh transaction, including for a newly recreated file whose
    /// editor ceased to exist on undo. Never adopt a pre-existing redo entry.
    pub fn begin_resource_text(&mut self, doc: &mut Document, target: &str, id: &ResourceId) {
        self.write_workspace_text(
            doc,
            target,
            Some(HistoryLink::Resource(Arc::downgrade(&id.0))),
        );
    }

    /// Consume only the preflighted entry. On mismatch both stacks stay intact.
    pub fn replace_resource_text(
        &mut self,
        doc: &mut Document,
        target: &str,
        undo: bool,
        id: &ResourceId,
    ) -> bool {
        if !self.matches_resource_text(target, undo, id) {
            return false;
        }
        self.replay_workspace_text(doc, undo);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{kernel::UndoGroup, model::Tabs};

    #[test]
    fn pending_identity_direction_and_target_must_all_match() {
        let mut doc = Tabs::default().preview("a.rs".into(), "old".into());
        let mut ed = Editor::default();
        let first = ResourceId::default();
        let other = ResourceId::default();
        assert_ne!(first, other);
        ed.begin_resource_text(&mut doc, "new", &first);
        ed.tag_last_change(&UndoGroup::new(vec![doc.id, 100]));
        assert_eq!(ed.history_group(false), None);
        assert_eq!(ed.resource_id(false), Some(first.clone()));
        let revision = doc.revision;
        assert!(!ed.replace_resource_text(&mut doc, "old", false, &first));
        assert!(!ed.replace_resource_text(&mut doc, "old", true, &other));
        assert!(!ed.replace_resource_text(&mut doc, "wrong", true, &first));
        assert_eq!(doc.revision, revision);
        ed.insert(&mut doc, "!");
        assert_eq!(ed.resource_id(false), None);
        assert!(!ed.matches_resource_text("old", true, &first));
        ed.undo(&mut doc);
        assert!(ed.replace_resource_text(&mut doc, "old", true, &first));
        assert_eq!(ed.resource_id(true), Some(first.clone()));
        assert!(ed.replace_resource_text(&mut doc, "new", false, &first));
        assert_eq!(doc.text, "new");
        assert_eq!(ed.resource_id(false), Some(first));
        ed.redo(&mut doc);
        assert!(doc.text.contains('!'));
    }

    #[test]
    fn a_fresh_operation_does_not_reuse_an_identical_redo() {
        let mut doc = Tabs::default().preview("a.rs".into(), "old".into());
        let mut ed = Editor::default();
        let first = ResourceId::default();
        let second = ResourceId::default();
        ed.begin_resource_text(&mut doc, "new", &first);
        assert!(ed.replace_resource_text(&mut doc, "old", true, &first));
        ed.begin_resource_text(&mut doc, "new", &second);
        assert_eq!(ed.resource_id(false).as_ref(), Some(&second));
        assert_eq!(ed.resource_id(true), None);
        assert!(!ed.matches_resource_text("old", true, &first));
        assert!(ed.replace_resource_text(&mut doc, "old", true, &second));
        ed.insert(&mut doc, "x");
        ed.undo(&mut doc);
        assert_eq!(ed.resource_id(true), None);
        assert!(!ed.replace_resource_text(&mut doc, "new", false, &second));
    }

    #[test]
    fn closing_preserves_links_until_journal_eviction() {
        let mut tabs = Tabs::default();
        let path = std::path::PathBuf::from("file.rs");
        let initial = "a\r\nb\nc\r";
        let mut doc = tabs.preview(path.clone(), initial.into());
        let mut ed = Editor::default();
        let id = ResourceId::default();
        ed.begin_resource_text(&mut doc, "new", &id);
        assert!(ed.replace_resource_text(&mut doc, "a\nb\nc\n", true, &id));
        assert_eq!(doc.disk_text(), initial);
        let archive = ed.into_history(&doc).unwrap();
        assert_eq!(archive.resource_id(true).as_ref(), Some(&id));
        assert!(archive.matches_resource_text("new", false, &id));
        assert!(!archive.matches_resource_text("new", true, &id));
        let mut next = tabs.preview(path, initial.into());
        let mut ed = archive.restore(&next);
        assert!(ed.replace_resource_text(&mut next, "new", false, &id));
        drop(id);
        assert_eq!(ed.resource_id(false), None);
        ed.undo(&mut next);
        assert_eq!(next.disk_text(), initial);
        assert!(!next.dirty());
    }

    #[test]
    fn recreating_a_new_file_records_fresh_undo_on_each_redo() {
        let id = ResourceId::default();
        let mut tabs = Tabs::default();
        for _ in 0..2 {
            let mut doc = tabs.preview("generated.rs".into(), String::new());
            let mut ed = Editor::default();
            assert!(!ed.matches_resource_text("generated", false, &id));
            ed.begin_resource_text(&mut doc, "generated", &id);
            ed.begin_resource_text(&mut doc, "generated", &ResourceId::default());
            assert_eq!(ed.resource_id(false).as_ref(), Some(&id));
            assert!(ed.replace_resource_text(&mut doc, "", true, &id));
            assert_eq!(doc.text, "");
            assert!(!doc.dirty());
        }
    }
}
