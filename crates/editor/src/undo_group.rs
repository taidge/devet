//! Identity shared by history records of one multi-document edit.
use super::{Editor, History, HistoryLink};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug)]
struct Shared {
    members: Box<[u64]>,
    split: AtomicBool,
}

/// One identity per workspace edit, including when two successive edits
/// happen to affect exactly the same documents.
#[derive(Clone, Debug)]
pub struct UndoGroup(Arc<Shared>);

impl PartialEq for UndoGroup {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for UndoGroup {}

impl UndoGroup {
    pub fn new(ids: Vec<u64>) -> Self {
        Self(Arc::new(Shared {
            members: ids.into_boxed_slice(),
            split: AtomicBool::new(false),
        }))
    }

    pub fn members(&self) -> &[u64] {
        &self.0.members
    }

    /// Detach all occurrences, including those buried below local changes or
    /// on the redo stack. Dropping a single entry never implies consent to split.
    pub fn split(&self) {
        self.0.split.store(true, Ordering::Relaxed);
    }

    fn linked(&self) -> bool {
        !self.0.split.load(Ordering::Relaxed)
    }
}

impl Editor {
    /// Call immediately after a workspace edit that changed this document's
    /// revision. A no-op does not push a record and must not be tagged.
    pub fn tag_last_change(&mut self, group: &UndoGroup) {
        if let Some(entry) = self.undo.back_mut()
            && entry.link.is_none()
            && group.linked()
        {
            entry.link = Some(HistoryLink::Text(group.clone()));
        }
    }

    /// Inspect just the next operation. A different entry above a group is
    /// a conflict for the coordinator, not permission to skip local changes.
    pub fn history_group(&self, redo: bool) -> Option<UndoGroup> {
        self.pending_history(redo)?.linked_group()
    }

    pub(super) fn pending_history(&self, redo: bool) -> Option<&History> {
        History::pending(&self.undo, &self.redo, redo)
    }
}

impl History {
    pub(super) fn linked_group(&self) -> Option<UndoGroup> {
        match &self.link {
            Some(HistoryLink::Text(group)) if group.linked() => Some(group.clone()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Document, Tabs};

    fn pair() -> (Document, Document) {
        let mut tabs = Tabs::default();
        let a = tabs.preview("a.rs".into(), "a".into());
        let b = tabs.preview("b.rs".into(), "b".into());
        (a, b)
    }

    fn grouped(editor: &mut Editor, doc: &mut Document, text: &str, group: &UndoGroup) {
        let revision = doc.revision;
        editor.insert(doc, text);
        if doc.revision != revision {
            editor.tag_last_change(group);
        }
    }

    #[test]
    fn equal_member_lists_do_not_link_separate_transactions() {
        let (mut a, mut b) = pair();
        let (mut left, mut right) = (Editor::default(), Editor::default());
        let first = UndoGroup::new(vec![b.id, a.id]);
        let second = UndoGroup::new(first.members().to_vec());
        assert_eq!(first.members(), &[b.id, a.id]);
        assert_eq!(first, first.clone());
        assert_ne!(first, second);
        left.tag_last_change(&first);
        assert_eq!(left.history_group(false), None);
        for (group, text) in [(&first, "1"), (&second, "2")] {
            grouped(&mut left, &mut a, text, group);
            grouped(&mut right, &mut b, text, group);
        }
        left.undo(&mut a);
        assert_eq!(left.history_group(false).as_ref(), Some(&first));
        assert_eq!(left.history_group(true).as_ref(), Some(&second));
        assert_ne!(left.history_group(false), right.history_group(false));
        right.undo(&mut b);
        assert_eq!(left.history_group(true), right.history_group(true));
        left.redo(&mut a);
        assert_eq!(left.history_group(false).as_ref(), Some(&second));
        assert_eq!(left.history_group(true), None);
        assert_eq!(a.text, "12a");
        assert_eq!(b.text, "1b");
        second.split();
        assert_eq!(left.history_group(false), None);
        assert_eq!(right.history_group(true), None);
        assert_eq!(right.history_group(false).as_ref(), Some(&first));
    }

    #[test]
    fn splitting_a_redo_entry_also_detaches_buried_siblings_and_preserves_local_undo() {
        let (mut a, mut b) = pair();
        let (mut left, mut right) = (Editor::default(), Editor::default());
        let group = UndoGroup::new(vec![a.id, b.id]);
        grouped(&mut left, &mut a, "猫", &group);
        grouped(&mut right, &mut b, "犬", &group);
        left.undo(&mut a);
        right.insert(&mut b, "!");
        assert_eq!(right.history_group(false), None);
        left.history_group(true).unwrap().split();
        assert_eq!(left.history_group(true), None);
        left.redo(&mut a);
        assert_eq!(left.history_group(false), None);
        right.undo(&mut b);
        assert_eq!(right.history_group(false), None);
        assert_eq!(b.text, "犬b");
        right.undo(&mut b);
        assert_eq!(b.text, "b");
        assert_eq!(right.history_group(true), None);
        assert_eq!(a.text, "猫a");
    }

    #[test]
    fn branching_and_eviction_leave_partner_identity_for_preflight() {
        let (mut a, mut b) = pair();
        let (mut left, mut right) = (Editor::default(), Editor::default());
        let group = UndoGroup::new(vec![a.id, b.id]);
        grouped(&mut left, &mut a, "1", &group);
        grouped(&mut right, &mut b, "1", &group);
        left.undo(&mut a);
        right.undo(&mut b);
        left.insert(&mut a, "local");
        assert_eq!(left.history_group(true), None);
        assert_eq!(right.history_group(true).as_ref(), Some(&group));
        right.redo(&mut b);

        let next = UndoGroup::new(vec![a.id, b.id]);
        grouped(&mut left, &mut a, "2", &next);
        grouped(&mut right, &mut b, "2", &next);
        for _ in 0..1024 {
            left.insert(&mut a, ".");
        }
        while !left.undo.is_empty() {
            assert_eq!(left.history_group(false), None);
            left.undo(&mut a);
        }
        assert_eq!(a.text, "local2a");
        assert_eq!(right.history_group(false).as_ref(), Some(&next));
    }

    #[test]
    fn embedded_views_use_the_owner_history_and_skip_unchanged_documents() {
        let (mut doc, other) = pair();
        let (mut owner, mut preview) = (Editor::default(), Editor::default());
        let group = UndoGroup::new(vec![doc.id, other.id]);
        owner.insert(&mut doc, "old");
        grouped(&mut owner, &mut doc, "", &group);
        assert_eq!(owner.history_group(false), None);
        owner.edit_in_view(&mut doc, &mut preview, &mut [], |doc, ed| {
            grouped(ed, doc, "new", &group);
        });
        assert_eq!(preview.history_group(false), None);
        assert_eq!(owner.history_group(false).as_ref(), Some(&group));
        owner.edit_in_view(&mut doc, &mut preview, &mut [], |doc, ed| {
            ed.undo(doc);
            assert_eq!(ed.history_group(true).as_ref(), Some(&group));
        });
        assert_eq!(doc.text, "olda");
        assert_eq!(owner.history_group(false), None);
        assert_eq!(preview.history_group(true), None);
        owner.redo(&mut doc);
        assert_eq!(owner.history_group(false).as_ref(), Some(&group));
        assert_eq!(doc.text, "newolda");
    }
}
