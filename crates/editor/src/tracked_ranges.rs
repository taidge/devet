//! One temporary set of decorations per document. History only keeps a weak
//! lease, so undo cannot resurrect a scope that the caller has dismissed.
use super::*;
use std::sync::{Arc, Weak};

#[derive(Clone)]
pub struct RangeTracker(Arc<()>);

#[derive(Clone)]
pub(super) struct State {
    lease: Weak<()>,
    id: u64,
    pub(super) revision: u64,
    ranges: Arc<[Range<usize>]>,
}

impl RangeTracker {
    pub fn new(editor: &mut Editor, doc: &Document, ranges: Vec<Range<usize>>) -> Option<Self> {
        let handle = Self(Arc::new(()));
        handle.update(editor, doc, ranges).then_some(handle)
    }

    pub fn get(&self, editor: &Editor, doc: &Document) -> Option<Arc<[Range<usize>]>> {
        let state = editor.tracked.as_ref()?;
        (state.current(doc) && state.lease.ptr_eq(&Arc::downgrade(&self.0)))
            .then(|| state.ranges.clone())
    }

    /// Supply precise output offsets for a batch represented in undo history
    /// by one combined patch. Its inverse already owns the original offsets.
    pub fn update(&self, editor: &mut Editor, doc: &Document, ranges: Vec<Range<usize>>) -> bool {
        if ranges.is_empty()
            || ranges.iter().any(|r| doc.text.get(r.clone()).is_none())
            || ranges.windows(2).any(|p| p[0].end > p[1].start)
        {
            return false;
        }
        editor.tracked = Some(Box::new(State {
            lease: Arc::downgrade(&self.0),
            id: doc.id,
            revision: doc.revision,
            ranges: ranges.into(),
        }));
        true
    }
}

impl State {
    pub(super) fn current(&self, doc: &Document) -> bool {
        self.id == doc.id && self.revision == doc.revision && self.lease.strong_count() != 0
    }

    pub(super) fn same_set(&self, other: &Self) -> bool {
        self.lease.ptr_eq(&other.lease)
    }

    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() + std::mem::size_of_val(self.ranges.as_ref())
    }

    /// Both lists are ordered in the pre-edit snapshot. Insertions exactly
    /// at an edge grow the decoration. Replacing text outside it does not.
    pub(super) fn map(&self, edits: impl IntoIterator<Item = (Range<usize>, usize)>) -> Box<Self> {
        let mut edits = edits.into_iter().peekable();
        let (mut old, mut new) = (0, 0);
        let mut endpoint = |at: usize, right: bool| {
            while let Some((span, len)) = edits.peek() {
                let start = new + (span.start - old);
                if at < span.start || (at == span.start && (!right || !span.is_empty())) {
                    break;
                }
                if at < span.end {
                    // A cut through an endpoint pins it to the inner edge.
                    return if right { start } else { start + len };
                }
                old = span.end;
                new = start + len;
                edits.next();
            }
            new + (at - old)
        };
        let mut ranges: Vec<Range<usize>> = Vec::with_capacity(self.ranges.len());
        for range in self.ranges.iter() {
            let start = endpoint(range.start, false);
            let end = endpoint(range.end, true).max(start);
            if let Some(last) = ranges.last_mut()
                && start < last.end
            {
                last.end = last.end.max(end);
            } else {
                ranges.push(start..end);
            }
        }
        Box::new(Self {
            lease: self.lease.clone(),
            id: self.id,
            revision: self.revision,
            ranges: ranges.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;

    #[test]
    fn insertions_shift_or_grow_scopes_and_undo_uses_the_active_lease() {
        let mut tabs = Tabs::default();
        tabs.open("file.txt".into(), "a猫 b".into());
        let mut doc = tabs.docs.pop().unwrap();
        let mut ed = Editor::default();
        let tracker = RangeTracker::new(&mut ed, &doc, vec![1..4, 5..6]).unwrap();
        ed.insert(&mut doc, "🙂");
        assert_eq!(&*tracker.get(&ed, &doc).unwrap(), &[5..8, 9..10]);
        ed.set_head(5, false);
        ed.insert(&mut doc, "X");
        ed.set_head(9, false);
        ed.insert(&mut doc, "Y");
        assert_eq!(&*tracker.get(&ed, &doc).unwrap(), &[5..10, 11..12]);
        ed.undo(&mut doc);
        assert_eq!(&*tracker.get(&ed, &doc).unwrap(), &[5..9, 10..11]);
        drop(tracker);
        let next = RangeTracker::new(&mut ed, &doc, vec![10..11]).unwrap();
        ed.undo(&mut doc);
        assert_eq!(&*next.get(&ed, &doc).unwrap(), &[9..10]);
        ed.redo(&mut doc);
        assert_eq!(&*next.get(&ed, &doc).unwrap(), &[10..11]);
        drop(next);
        ed.undo(&mut doc);
        assert!(ed.tracked.is_none());
    }
}
