//! Versioned drag of a single editor selection.
use super::*;

#[derive(Clone, Debug)]
pub struct TextDrag {
    id: u64,
    revision: u64,
    len: usize,
    range: Range<usize>,
    anchor: usize,
    secondary: Vec<Cursor>,
}

fn boundary(doc: &Document, byte: usize) -> bool {
    doc.text.is_char_boundary(byte) && snap(&doc.text, byte) == byte
}

fn contains(range: &Range<usize>, byte: usize) -> bool {
    range.start <= byte && byte <= range.end
}

impl TextDrag {
    pub fn begin(doc: &Document, ed: &Editor, byte: usize) -> Option<Self> {
        let range = ed.range();
        // A shared edge of adjacent selections is ambiguous.
        if range.is_empty()
            || !contains(&range, byte)
            || ed.secondary().iter().any(|c| contains(&c.range(), byte))
            || ![byte, range.start, range.end]
                .into_iter()
                .all(|at| boundary(doc, at))
        {
            return None;
        }
        Some(Self {
            id: doc.id,
            revision: doc.revision,
            len: doc.text.len(),
            range,
            anchor: ed.anchor,
            secondary: ed.secondary().to_vec(),
        })
    }

    pub fn valid(&self, doc: &Document, ed: &Editor) -> bool {
        self.id == doc.id
            && self.revision == doc.revision
            && self.len == doc.text.len()
            && self.range == ed.range()
            && self.anchor == ed.anchor
            && self.secondary.as_slice() == ed.secondary()
    }

    /// Cheap hover check. The final drop also validates the live document.
    pub fn accepts(&self, byte: usize, copy: bool) -> bool {
        byte <= self.len
            && (!contains(&self.range, byte)
                || (copy && (byte == self.range.start || byte == self.range.end)))
    }

    pub fn release(self, doc: &Document, ed: &mut Editor, byte: usize, shift: bool) {
        if !self.valid(doc, ed) || !boundary(doc, byte) {
            return;
        }
        if shift {
            ed.set_head(byte, true);
        } else {
            if contains(&self.range, byte) {
                ed.use_primary(Cursor::new(byte, byte));
            }
            for cursor in &mut ed.secondary {
                if contains(&cursor.range(), byte) {
                    *cursor = Cursor::new(byte, byte);
                }
            }
            ed.whole_word = false;
            ed.compact();
            ed.check_snippet_selection();
            ed.check_linked_selection();
        }
        ed.resync(doc);
    }

    pub fn drop_at(
        self,
        doc: &mut Document,
        ed: &mut Editor,
        byte: usize,
        copy: bool,
    ) -> Result<bool, String> {
        if !self.valid(doc, ed) {
            return Err("Document or selection changed during drag".into());
        }
        if !boundary(doc, byte) {
            return Err("Invalid drop position".into());
        }
        if !self.accepts(byte, copy) {
            return Ok(false);
        }
        let len = self.range.len();
        let anchor = if !copy && byte > self.range.end {
            byte - len
        } else {
            byte
        };
        let changes = doc.drag_edit(self.range, byte, copy);
        ed.cancel_linked();
        ed.snippet_cancel();
        ed.reset_smart();
        let inverse = ed.apply(
            doc,
            History {
                sequence: 0,
                link: None,
                detail: Default::default(),
                transaction: Transaction::Drag {
                    changes,
                    head: anchor + len,
                    anchor,
                },
                secondary: Vec::new(),
                tracked: None,
                whole_word: false,
                upstream: false,
            },
        );
        // restore_positions rounds both bounds right. If insertion joined
        // the preceding cluster, include its start in the new selection.
        if ed.anchor > anchor {
            ed.anchor = prev(&doc.text, ed.anchor);
        }
        ed.resync(doc);
        ed.remember(inverse);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;

    fn fixture(raw: &str, anchor: usize, head: usize) -> (Document, Editor) {
        let mut tabs = Tabs::default();
        tabs.open("drag.txt".into(), raw.to_owned());
        let doc = tabs.docs.pop().unwrap();
        let mut ed = Editor::default();
        ed.set_head(anchor, false);
        ed.set_head(head, true);
        ed.resync(&doc);
        (doc, ed)
    }

    #[test]
    fn unique_primary_press_and_release_respect_adjacent_selections_and_shift() {
        let (doc, mut ed) = fixture("abcdef", 3, 0);
        ed.secondary.push(Cursor::new(3, 5));
        assert!(TextDrag::begin(&doc, &ed, 3).is_none());
        assert!(TextDrag::begin(&doc, &ed, 4).is_none());
        let drag = TextDrag::begin(&doc, &ed, 0).unwrap();
        drag.release(&doc, &mut ed, 2, false);
        assert_eq!((ed.anchor, ed.head), (2, 2));
        assert_eq!(ed.secondary(), &[Cursor::new(3, 5)]);
        assert!(TextDrag::begin(&doc, &ed, 2).is_none());
        ed.use_primary(Cursor::new(3, 0));
        let drag = TextDrag::begin(&doc, &ed, 1).unwrap();
        drag.release(&doc, &mut ed, 6, true);
        assert_eq!((ed.anchor, ed.head), (3, 6));
        assert_eq!(ed.selection_count(), 1);
        assert_eq!(doc.revision, 0);
    }

    #[test]
    fn no_edits_on_invalid_boundaries_or_stale_snapshot() {
        let (mut doc, mut ed) = fixture("ab猫e\u{301}x", 0, 2);
        let drag = TextDrag::begin(&doc, &ed, 2).unwrap();
        for byte in [3, 6, usize::MAX] {
            assert!(drag.clone().drop_at(&mut doc, &mut ed, byte, true).is_err());
            drag.clone().release(&doc, &mut ed, byte, true);
            assert!(drag.valid(&doc, &ed));
        }
        assert!(!drag.accepts(usize::MAX, false));
        ed.set_head(5, false);
        ed.set_head(6, true);
        assert!(TextDrag::begin(&doc, &ed, 5).is_none());
        ed.set_head(2, false);
        ed.set_head(0, true);
        assert!(!drag.valid(&doc, &ed));
        ed.use_primary(Cursor::new(0, 2));
        ed.secondary.push(Cursor::new(5, 5));
        assert!(!drag.valid(&doc, &ed));
        ed.clear_secondary();
        assert!(drag.valid(&doc, &ed));
        assert_eq!(doc.revision, 0);
        ed.insert(&mut doc, "xy");
        ed.undo(&mut doc);
        assert_eq!((ed.anchor, ed.head), (0, 2));
        assert!(!drag.valid(&doc, &ed));
        assert!(drag.drop_at(&mut doc, &mut ed, 5, false).is_err());
        ed.redo(&mut doc);
        assert_eq!(doc.text, "xy猫e\u{301}x");
    }

    #[test]
    fn moves_both_ways_with_one_undo_restoring_all_carets() {
        for (target, text, start) in [(0, "notesPort  for", 0), (14, "Port  fornotes", 9)] {
            let (mut doc, mut ed) = fixture("Port notes for", 10, 5);
            ed.secondary.push(Cursor::new(1, 2));
            ed.set_wrap(&doc, Some(6));
            let drag = TextDrag::begin(&doc, &ed, 5).unwrap();
            for invalid in [5, 6, 10] {
                assert!(
                    !drag
                        .clone()
                        .drop_at(&mut doc, &mut ed, invalid, false)
                        .unwrap()
                );
            }
            assert!(!drag.clone().drop_at(&mut doc, &mut ed, 7, true).unwrap());
            assert_eq!(doc.revision, 0);
            assert!(drag.drop_at(&mut doc, &mut ed, target, false).unwrap());
            assert_eq!(doc.text, text);
            assert_eq!(doc.revision, 1);
            assert_eq!((ed.anchor, ed.head), (start, start + 5));
            assert_eq!(ed.selection_count(), 1);
            ed.undo(&mut doc);
            assert!(!doc.dirty());
            assert_eq!(doc.text, "Port notes for");
            assert_eq!((ed.anchor, ed.head), (10, 5));
            assert_eq!(ed.secondary()[0].range(), 1..2);
            ed.redo(&mut doc);
            assert_eq!(doc.text, text);
            assert_eq!(ed.range(), start..start + 5);
        }
    }

    #[test]
    fn copy_at_either_edge_preserves_mixed_endings_and_bom() {
        let raw = "\u{feff}a\r\n猫\rb\nc";
        let copied = "\u{feff}a\r\n猫\rb\n猫\rb\nc";
        for at in [2, 8] {
            let (mut doc, mut ed) = fixture(raw, 2, 8);
            let drag = TextDrag::begin(&doc, &ed, at).unwrap();
            assert!(drag.accepts(at, true));
            assert!(drag.drop_at(&mut doc, &mut ed, at, true).unwrap());
            assert_eq!(doc.original(), raw);
            assert_eq!(doc.disk_text(), copied);
            assert_eq!(ed.range(), at..at + 6);
            ed.undo(&mut doc);
            assert_eq!(doc.disk_text(), raw);
            assert!(!doc.dirty());
            ed.redo(&mut doc);
            assert_eq!(doc.disk_text(), copied);
            assert_eq!(&doc.text[ed.range()], "猫\nb\n");
        }
    }

    #[test]
    fn equal_text_with_reordered_line_endings_is_still_a_change() {
        let (mut doc, mut ed) = fixture("x\r\nx\n", 0, 2);
        let drag = TextDrag::begin(&doc, &ed, 0).unwrap();
        drag.drop_at(&mut doc, &mut ed, 4, false).unwrap();
        assert!(doc.dirty());
        assert_eq!(doc.disk_text(), "x\nx\r\n");
        ed.undo(&mut doc);
        assert!(!doc.dirty());
        assert_eq!(doc.disk_text(), "x\r\nx\n");
        ed.redo(&mut doc);
        assert_eq!(doc.disk_text(), "x\nx\r\n");
    }

    #[test]
    fn a_new_grapheme_join_expands_selection_but_not_the_inverse_edit() {
        let (mut doc, mut ed) = fixture("a\r\n\u{301}x", 2, 4);
        let drag = TextDrag::begin(&doc, &ed, 2).unwrap();
        drag.drop_at(&mut doc, &mut ed, 1, false).unwrap();
        assert_eq!(doc.disk_text(), "a\u{301}\r\nx");
        assert_eq!(ed.range(), 0..3);
        ed.undo(&mut doc);
        assert_eq!(doc.disk_text(), "a\r\n\u{301}x");
        assert_eq!(ed.range(), 2..4);
        ed.redo(&mut doc);
        assert_eq!(&doc.text[ed.range()], "a\u{301}");
    }

    #[test]
    fn offsets_between_cut_and_paste_follow_independent_utf16_edits() {
        let (mut doc, mut ed) = fixture("🙂a\r\nb\nc\rd", 4, 7);
        doc.track_columns(true);
        let tracker = RangeTracker::new(&mut ed, &doc, vec![8..9]).unwrap();
        let drag = TextDrag::begin(&doc, &ed, 4).unwrap();
        let end = doc.text.len();
        drag.drop_at(&mut doc, &mut ed, end, false).unwrap();
        assert_eq!(doc.disk_text(), "🙂\nc\rda\r\nb");
        assert_eq!(&doc.text[ed.range()], "a\nb");
        assert_eq!(&*tracker.get(&ed, &doc).unwrap(), &[5..6]);
        assert_eq!(doc.take_line_edits(), [(5, 0, 1), (2, 1, 0)]);
        let anchors = doc.take_anchor_edits();
        assert_eq!(anchors.len(), 2);
        let map = |at| anchors.iter().fold(at, |pos, edit| edit.map(pos));
        assert_eq!(map((3, 1)), (2, 1));
        assert_eq!(map((1, 3)), (1, 3));
        assert_eq!(map((4, 2)), (4, 2));
        ed.undo(&mut doc);
        assert_eq!(doc.disk_text(), "🙂a\r\nb\nc\rd");
        assert_eq!(&*tracker.get(&ed, &doc).unwrap(), &[8..9]);
        assert_eq!(doc.take_line_edits(), [(4, 1, 0), (2, 0, 1)]);
        ed.redo(&mut doc);
        assert_eq!(&*tracker.get(&ed, &doc).unwrap(), &[5..6]);
        let new_tracker = RangeTracker::new(&mut ed, &doc, vec![5..6]).unwrap();
        ed.undo(&mut doc);
        assert_eq!(&*new_tracker.get(&ed, &doc).unwrap(), &[8..9]);
    }
}
