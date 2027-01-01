//! Restore a closed text history without reviving transient views.
use super::{Cursor, Document, Editor, History, HistoryLink, UndoGroup};
use std::{
    collections::VecDeque,
    mem::{size_of, size_of_val},
    path::PathBuf,
};

pub struct ClosedHistory {
    id: u64,
    history_clock: usize,
    path: Option<PathBuf>,
    stamp: u64,
    bytes: usize,
    head: usize,
    anchor: usize,
    secondary: Vec<Cursor>,
    whole_word: bool,
    undo: VecDeque<History>,
    redo: Vec<History>,
}

fn detach_cursors(cursors: &mut Vec<Cursor>) {
    for c in &mut *cursors {
        c.desired_column = None;
        c.upstream = false;
    }
    cursors.shrink_to_fit();
}

impl Editor {
    /// The first document ID remains the key for workspace edits across
    /// close/reopen cycles. Rendering and document versions still use doc.id.
    pub fn history_id(&self, doc_id: u64) -> u64 {
        self.history_id.unwrap_or(doc_id)
    }

    pub fn into_history(mut self, doc: &Document) -> Option<ClosedHistory> {
        if self.undo.is_empty() && self.redo.is_empty() {
            return None;
        }
        let stamp = doc.history_stamp()?;
        detach_cursors(&mut self.secondary);
        self.undo.shrink_to_fit();
        self.redo.shrink_to_fit();
        let mut bytes = (self.undo.capacity() + self.redo.capacity()) * size_of::<History>()
            + self.secondary.capacity() * size_of::<Cursor>()
            + doc.path.as_ref().map_or(0, |p| p.as_os_str().len());
        for entry in self.undo.iter_mut().chain(&mut self.redo) {
            entry.tracked = None;
            entry.detail.forget_preview();
            entry.upstream = false;
            detach_cursors(&mut entry.secondary);
            bytes += entry.bytes();
            if let Some(HistoryLink::Text(group)) = &entry.link {
                bytes += size_of_val(group.members());
            }
        }
        Some(ClosedHistory {
            id: self.history_id(doc.id),
            history_clock: self.history_clock,
            path: doc.path.clone(),
            stamp,
            bytes,
            head: self.head,
            anchor: self.anchor,
            secondary: self.secondary,
            whole_word: self.whole_word,
            undo: self.undo,
            redo: self.redo,
        })
    }
}

impl ClosedHistory {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Estimated retained heap bytes, excluding the caller's disk snapshot.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn history_group(&self, redo: bool) -> Option<UndoGroup> {
        self.pending_history(redo)?.linked_group()
    }

    pub(super) fn pending_history(&self, redo: bool) -> Option<&History> {
        History::pending(&self.undo, &self.redo, redo)
    }

    /// The caller must verify file identity and exact saved bytes before
    /// restoring into a freshly loaded document. The extra in-memory check
    /// prevents accidental reuse with a different buffer or coordinate space.
    pub fn restore(self, doc: &Document) -> Editor {
        if doc.path != self.path || doc.history_stamp() != Some(self.stamp) {
            return Editor::default();
        }
        let mut editor = Editor {
            history_id: Some(self.id),
            history_clock: self.history_clock,
            head: self.head,
            anchor: self.anchor,
            secondary: self.secondary,
            whole_word: self.whole_word,
            undo_bytes: self.undo.iter().map(History::bytes).sum(),
            undo: self.undo,
            redo: self.redo,
            ..Editor::default()
        };
        editor.resync(doc);
        editor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{kernel::RangeTracker, model::Tabs};

    #[test]
    fn history_ids_and_both_group_directions_survive_repeated_reopens() {
        let mut tabs = Tabs::default();
        let path = PathBuf::from("file.rs");
        let original = tabs.open(path.clone(), "ab".into());
        let mut editor = Editor::default();
        assert_eq!(editor.history_id(original), original);
        let one = UndoGroup::new(vec![original, 100]);
        let two = UndoGroup::new(vec![original, 100]);
        editor.insert(&mut tabs.docs[0], "1");
        editor.tag_last_change(&one);
        tabs.saved(original, path.clone());
        editor.insert(&mut tabs.docs[0], "2");
        editor.tag_last_change(&two);
        editor.undo(&mut tabs.docs[0]);
        let saved = tabs.docs.pop().unwrap();
        let closed = editor.into_history(&saved).unwrap();
        assert_eq!(closed.id(), original);
        assert_eq!(closed.history_group(false).as_ref(), Some(&one));
        assert_eq!(closed.history_group(true).as_ref(), Some(&two));
        let mut reopened = tabs.preview(path.clone(), saved.disk_text());
        let mut editor = closed.restore(&reopened);
        assert_ne!(original, reopened.id);
        assert_eq!(editor.history_id(reopened.id), original);
        editor.redo(&mut reopened);
        assert_eq!(reopened.text, "12ab");
        editor.undo(&mut reopened);
        let again = editor.into_history(&reopened).unwrap();
        assert_eq!(again.id(), original);
        two.split();
        assert_eq!(again.history_group(true), None);
        let mut latest = tabs.preview(path, reopened.disk_text());
        let mut editor = again.restore(&latest);
        assert_eq!(editor.history_id(latest.id), original);
        assert_eq!(editor.history_group(true), None);
        assert_eq!(editor.history_group(false).as_ref(), Some(&one));
        editor.undo(&mut latest);
        assert_eq!(latest.text, "ab");
        editor.redo(&mut latest);
        assert!(!latest.dirty());
    }

    #[test]
    fn saved_span_restores_bom_mixed_terminators_and_reverse_selection() {
        let before = "\u{feff}a\r\n猫\nb\rc\r\nd";
        let after = "\u{feff}a\r\nx\r\nd";
        let path = PathBuf::from("mixed.txt");
        let mut tabs = Tabs::default();
        let id = tabs.open(path.clone(), before.into());
        let doc = &mut tabs.docs[0];
        let mut editor = Editor::default();
        let end = doc.text.find('c').unwrap() + 1;
        editor.set_head(end, false);
        editor.set_head(2, true);
        editor.insert(doc, "x");
        assert_eq!(doc.disk_text(), after);
        editor.set_head(2, false);
        editor.set_head(3, true);
        tabs.saved(id, path.clone());
        let closed = editor.into_history(&tabs.docs[0]).unwrap();
        let mut reopened = tabs.preview(path, after.into());
        let mut editor = closed.restore(&reopened);
        assert_eq!(editor.selected(&reopened), "x");
        for _ in 0..2 {
            editor.undo(&mut reopened);
            assert_eq!(reopened.disk_text(), before);
            assert_eq!((editor.head, editor.anchor), (2, end));
            assert!(reopened.dirty());
            editor.redo(&mut reopened);
            assert_eq!(reopened.disk_text(), after);
            assert_eq!(editor.selected(&reopened), "x");
            assert!(!reopened.dirty());
        }
    }

    #[test]
    fn redo_only_cache_preserves_multicursors_but_not_preview_or_tracking_state() {
        let mut tabs = Tabs::default();
        let path = PathBuf::from("multi.rs");
        let mut doc = tabs.preview(path.clone(), "a猫b".into());
        let (mut owner, mut view) = (Editor::default(), Editor::default());
        let tracker = RangeTracker::new(&mut owner, &doc, vec![0..1, 4..5]).unwrap();
        let mut references = [0..1, 4..5];
        let text = "x".repeat(8192);
        owner.edit_in_view(&mut doc, &mut view, &mut references, |doc, editor| {
            editor.set_head(1, true);
            editor.secondary.push(Cursor::new(4, 5));
            editor.insert(doc, &text);
            editor.undo(doc);
        });
        assert!(!doc.dirty());
        assert!(tracker.get(&owner, &doc).is_some());
        owner.set_head(1, false);
        owner.set_head(4, true);
        owner.secondary.push(Cursor::new(5, 5));
        owner.top = 44;
        owner.left = 15;
        let closed = owner.into_history(&doc).unwrap();
        assert!(closed.bytes() >= 2 * text.len());
        assert!(closed.undo.is_empty() && closed.redo[0].tracked.is_none());
        let mut reopened = tabs.preview(path, doc.disk_text());
        let mut editor = closed.restore(&reopened);
        assert!(editor.tracked.is_none() && editor.preview_identity.is_none());
        assert_eq!((editor.top, editor.left), (0, 0));
        assert_eq!(editor.selected(&reopened), "猫");
        assert_eq!(editor.secondary(), &[Cursor::new(5, 5)]);
        editor.redo(&mut reopened);
        assert_eq!(reopened.text, format!("{text}猫{text}"));
        editor.undo(&mut reopened);
        assert_eq!(editor.selected(&reopened), "猫");
        assert_eq!(editor.secondary(), &[Cursor::new(5, 5)]);
        assert!(!reopened.dirty());
    }

    #[test]
    fn no_empty_or_dirty_history_and_no_replay_on_a_different_document() {
        let mut tabs = Tabs::default();
        let mut doc = tabs.preview("a.rs".into(), "xy".into());
        assert!(Editor::default().into_history(&doc).is_none());
        let mut editor = Editor::default();
        editor.insert(&mut doc, "z");
        assert!(editor.into_history(&doc).is_none());
        for (name, text) in [("b.rs", "xy"), ("a.rs", "é"), ("a.rs", "xyz")] {
            let mut old = tabs.preview("a.rs".into(), "xy".into());
            let mut editor = Editor::default();
            editor.insert(&mut old, "z");
            editor.undo(&mut old);
            let closed = editor.into_history(&old).unwrap();
            let mut different = tabs.preview(name.into(), text.into());
            let mut fresh = closed.restore(&different);
            assert_eq!(fresh.history_id(different.id), different.id);
            fresh.redo(&mut different);
            assert_eq!(different.text, text);
        }
    }

    #[test]
    fn ambiguous_new_bom_or_joined_cr_lf_cannot_supply_reversible_coordinates() {
        for (raw, range, replacement) in [("a", 0..0, "\u{feff}"), ("a\rb\nc", 2..3, "")] {
            let path = PathBuf::from("a.rs");
            let mut tabs = Tabs::default();
            let id = tabs.open(path.clone(), raw.into());
            let mut editor = Editor::default();
            editor.replace_and_select(&mut tabs.docs[0], range, replacement.into(), 0..0);
            tabs.saved(id, path);
            assert!(!tabs.docs[0].dirty());
            assert!(editor.into_history(&tabs.docs[0]).is_none());
        }
    }
}
