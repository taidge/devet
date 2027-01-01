//! Pure file changes take their place between text edits without owning a
//! document snapshot. A dead journal link removes only the ordering barrier.
use super::{ClosedHistory, Editor, History, ResourceId, Transaction};
use std::collections::VecDeque;

impl History {
    fn expired_path(&self) -> bool {
        matches!(self.transaction, Transaction::Path) && self.resource_id().is_none()
    }

    fn matches_path(&self, id: &ResourceId) -> bool {
        matches!(self.transaction, Transaction::Path) && self.resource_id().as_ref() == Some(id)
    }

    pub(super) fn pending<'a>(
        undo: &'a VecDeque<Self>,
        redo: &'a [Self],
        forward: bool,
    ) -> Option<&'a Self> {
        if forward {
            redo.iter().rev().find(|entry| !entry.expired_path())
        } else {
            undo.iter().rev().find(|entry| !entry.expired_path())
        }
    }
}

impl ClosedHistory {
    pub fn is_path_history(&self, redo: bool, id: &ResourceId) -> bool {
        self.pending_history(redo)
            .is_some_and(|entry| entry.matches_path(id))
    }
}

impl Editor {
    /// Start a new branch, just as a new text transaction would.
    pub fn begin_path_history(&mut self, id: &ResourceId) {
        self.remember(History::path_marker(id));
    }

    /// Reconstruct an existing journal step without discarding the other stack.
    pub fn push_path_history(&mut self, id: &ResourceId, redo: bool) {
        let mut marker = History::path_marker(id);
        if redo {
            self.stamp_history(&mut marker);
            self.redo.push(marker);
        } else {
            self.push_undo(marker);
        }
    }

    /// Capture before dispatching a file job. A depth alone would be
    /// ambiguous after eviction or undo followed by a new branch.
    pub fn path_checkpoint(&self) -> usize {
        self.history_clock
    }

    /// A successful forward operation forks the old redo branch, but must
    /// keep text typed and undone while the file job was running.
    pub fn begin_async_path_history(&mut self, id: &ResourceId, checkpoint: usize) {
        self.redo.retain(|entry| entry.sequence > checkpoint);
        self.place_path_marker(false, id, checkpoint);
    }

    /// Move the preflighted marker even if input buried it or cleared redo.
    /// No text, cursor or view state is replayed by a worker completion.
    pub fn complete_path_history(&mut self, redo: bool, id: &ResourceId, checkpoint: usize) {
        if !self.replay_path_history(redo, id) {
            self.place_path_marker(!redo, id, checkpoint);
        }
    }

    fn place_path_marker(&mut self, on_redo: bool, id: &ResourceId, checkpoint: usize) {
        // Markers have zero payload bytes, so moving them does not change
        // undo_bytes. Do not duplicate a marker restored during a reopen.
        self.undo.retain(|entry| !entry.matches_path(id));
        self.redo.retain(|entry| !entry.matches_path(id));
        let mut marker = History::path_marker(id);
        marker.sequence = checkpoint.min(self.history_clock);
        if on_redo {
            let index = self.redo.partition_point(|e| e.sequence <= marker.sequence);
            self.redo.insert(index, marker);
        } else {
            let index = self.undo.partition_point(|e| e.sequence <= marker.sequence);
            self.undo.insert(index, marker);
            self.trim_undo();
        }
    }

    pub fn is_path_history(&self, redo: bool, id: &ResourceId) -> bool {
        self.pending_history(redo)
            .is_some_and(|entry| entry.matches_path(id))
    }

    /// Expired markers carry no bytes. Keep the first live marker in place
    /// until the journal has applied its file changes successfully.
    pub(super) fn path_barrier(&mut self, redo: bool) -> bool {
        let head = if redo {
            while self.redo.last().is_some_and(History::expired_path) {
                self.redo.pop();
            }
            self.redo.last()
        } else {
            while self.undo.back().is_some_and(History::expired_path) {
                self.undo.pop_back();
            }
            self.undo.back()
        };
        head.is_some_and(|entry| matches!(entry.transaction, Transaction::Path))
    }

    /// Move the marker, not the caret or any document state.
    pub fn replay_path_history(&mut self, redo: bool, id: &ResourceId) -> bool {
        if !self.path_barrier(redo) || !self.is_path_history(redo, id) {
            return false;
        }
        if redo {
            let marker = self.redo.pop().unwrap();
            self.push_undo(marker);
        } else {
            let mut marker = self.undo.pop_back().unwrap();
            self.stamp_history(&mut marker);
            self.redo.push(marker);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{kernel::UndoGroup, model::Tabs};

    #[test]
    fn async_move_orders_late_input_after_the_path_even_at_equal_stack_depth() {
        let mut doc = Tabs::default().preview("a.rs".into(), "ab".into());
        let mut ed = Editor::default();
        let id = ResourceId::default();
        ed.insert(&mut doc, "old");
        let checkpoint = ed.path_checkpoint();
        ed.undo(&mut doc);
        ed.insert(&mut doc, "new");
        ed.set_head(2, false);
        ed.set_head(1, true);
        let before = (doc.revision, ed.head, ed.anchor, ed.undo_bytes);
        ed.begin_async_path_history(&id, checkpoint);
        assert_eq!(before, (doc.revision, ed.head, ed.anchor, ed.undo_bytes));
        assert_eq!(doc.text, "newab");
        assert!(!ed.is_path_history(false, &id));
        ed.undo(&mut doc);
        assert_eq!(doc.text, "ab");
        assert!(ed.is_path_history(false, &id));
        assert_eq!(ed.undo_bytes, 0);
    }

    #[test]
    fn async_move_drops_only_the_preexisting_redo_branch() {
        let mut doc = Tabs::default().preview("a.rs".into(), "ab".into());
        let mut ed = Editor::default();
        let id = ResourceId::default();
        ed.insert(&mut doc, "first");
        ed.insert(&mut doc, "second");
        ed.undo(&mut doc);
        let checkpoint = ed.path_checkpoint();
        ed.undo(&mut doc);
        ed.begin_async_path_history(&id, checkpoint);
        assert_eq!(ed.redo.len(), 1);
        ed.redo(&mut doc);
        assert_eq!(doc.text, "firstab");
        ed.undo(&mut doc);
        assert!(ed.is_path_history(false, &id));
    }

    #[test]
    fn async_replay_survives_new_input_in_both_directions_without_duplicates() {
        let mut doc = Tabs::default().preview("a.rs".into(), "ab".into());
        let mut ed = Editor::default();
        let id = ResourceId::default();
        ed.begin_path_history(&id);
        let checkpoint = ed.path_checkpoint();
        ed.insert(&mut doc, "x");
        ed.complete_path_history(false, &id, checkpoint);
        assert!(ed.is_path_history(true, &id));
        assert_eq!(ed.undo.len(), 1);
        assert_eq!(doc.text, "xab");
        let checkpoint = ed.path_checkpoint();
        ed.insert(&mut doc, "y");
        assert!(ed.redo.is_empty());
        ed.complete_path_history(true, &id, checkpoint);
        assert_eq!(ed.undo.len(), 3);
        assert_eq!(doc.text, "xyab");
        ed.undo(&mut doc);
        assert_eq!(doc.text, "xab");
        assert!(ed.is_path_history(false, &id));
        ed.complete_path_history(false, &id, ed.path_checkpoint());
        assert!(ed.is_path_history(true, &id));
        ed.undo(&mut doc);
        assert_eq!(doc.text, "ab");
        assert!(ed.undo.is_empty());
    }

    #[test]
    fn async_move_survives_front_eviction_and_an_archive_round_trip() {
        let mut tabs = Tabs::default();
        let path = std::path::PathBuf::from("a.rs");
        let mut doc = tabs.preview(path.clone(), "ab".into());
        let mut ed = Editor::default();
        let id = ResourceId::default();
        let older = ResourceId::default();
        for _ in 0..1024 {
            ed.push_path_history(&older, false);
        }
        let checkpoint = ed.path_checkpoint();
        let archive = ed.into_history(&doc).unwrap();
        let mut ed = archive.restore(&doc);
        ed.insert(&mut doc, "x");
        ed.begin_async_path_history(&id, checkpoint);
        assert_eq!(ed.undo.len(), 1024);
        ed.undo(&mut doc);
        assert_eq!(doc.text, "ab");
        assert!(ed.is_path_history(false, &id));
    }

    #[test]
    fn path_barrier_moves_without_changing_text_or_view() {
        let mut doc = Tabs::default().preview("a.rs".into(), "ab\r\nc\rd\n".into());
        let mut ed = Editor::default();
        let id = ResourceId::default();
        ed.insert(&mut doc, "!");
        ed.set_head(3, false);
        ed.set_head(1, true);
        let before = (doc.revision, doc.disk_text(), ed.undo_bytes);
        ed.begin_path_history(&id);
        ed.undo(&mut doc);
        assert!(ed.is_path_history(false, &id));
        assert!(!ed.replay_path_history(true, &id));
        assert!(!ed.replay_path_history(false, &ResourceId::default()));
        assert!(ed.replay_path_history(false, &id));
        ed.redo(&mut doc);
        assert_eq!(ed.resource_id(true).as_ref(), Some(&id));
        assert!(ed.replay_path_history(true, &id));
        assert_eq!(before, (doc.revision, doc.disk_text(), ed.undo_bytes));
        assert_eq!((ed.head, ed.anchor), (1, 3));
        assert!(doc.dirty());
        assert!(ed.replay_path_history(false, &id));
        ed.undo(&mut doc);
        assert!(!doc.dirty());
        ed.redo(&mut doc);
        assert!(ed.is_path_history(true, &id));
    }

    #[test]
    fn path_markers_survive_close_and_eviction_reveals_the_next_group() {
        let mut tabs = Tabs::default();
        let path = std::path::PathBuf::from("a.rs");
        let mut doc = tabs.preview(path.clone(), "ab".into());
        let mut ed = Editor::default();
        let group = UndoGroup::new(vec![doc.id, 77]);
        ed.insert(&mut doc, "x");
        ed.tag_last_change(&group);
        ed.undo(&mut doc);
        let earlier = ResourceId::default();
        let later = ResourceId::default();
        ed.push_path_history(&later, true);
        ed.push_path_history(&earlier, false);
        let archive = ed.into_history(&doc).unwrap();
        assert!(archive.is_path_history(true, &later));
        assert!(archive.is_path_history(false, &earlier));
        assert_eq!(archive.history_group(true), None);
        drop(later);
        assert_eq!(archive.history_group(true).as_ref(), Some(&group));
        let mut next = tabs.preview(path, "ab".into());
        let mut restored = archive.restore(&next);
        assert!(restored.is_path_history(false, &earlier));
        restored.redo(&mut next);
        assert_eq!(next.text, "xab");
        assert_eq!(restored.history_group(false).as_ref(), Some(&group));
        restored.undo(&mut next);
        assert!(restored.replay_path_history(false, &earlier));
        assert!(restored.replay_path_history(true, &earlier));
        assert_eq!(restored.history_group(true), Some(group));
    }

    #[test]
    fn expired_marker_never_hides_a_mixed_text_transaction() {
        let mut doc = Tabs::default().preview("a.rs".into(), "ab".into());
        let mut ed = Editor::default();
        let id = ResourceId::default();
        ed.begin_resource_text(&mut doc, "cd", &id);
        ed.push_path_history(&ResourceId::default(), false);
        assert_eq!(ed.resource_id(false).as_ref(), Some(&id));
        assert!(!ed.replay_path_history(false, &id));
        assert!(ed.replace_resource_text(&mut doc, "ab", true, &id));
        ed.push_path_history(&ResourceId::default(), true);
        assert!(ed.replace_resource_text(&mut doc, "cd", false, &id));
        assert_eq!(doc.text, "cd");
    }

    #[test]
    fn beginning_a_new_path_change_drops_redo_but_respects_newer_input() {
        let mut doc = Tabs::default().preview("a.rs".into(), "ab".into());
        let mut ed = Editor::default();
        let first = ResourceId::default();
        let second = ResourceId::default();
        ed.begin_path_history(&first);
        assert!(ed.replay_path_history(false, &first));
        ed.begin_path_history(&second);
        assert_eq!(ed.resource_id(true), None);
        ed.insert(&mut doc, "x");
        assert!(!ed.replay_path_history(false, &second));
        ed.undo(&mut doc);
        assert!(ed.replay_path_history(false, &second));
        drop(second);
        ed.redo(&mut doc);
        assert_eq!(doc.text, "xab");
    }
}
