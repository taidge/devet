//! Edit an independent view using the owning editor's document history.
use super::*;
use std::{
    mem::{size_of, size_of_val},
    sync::{Arc, Weak},
};

// Ordered, disjoint edits in the same snapshot. The third coordinate is
// absolute in the result, so a point can jump directly to its last change.
type Part = (usize, usize, usize);
type Restored = (usize, Range<usize>, Range<usize>);

#[derive(Clone, Default)]
pub(super) struct Detail {
    pub(super) parts: Box<[Part]>,
    recovery: Option<Box<Recovery>>,
}

// Remember only lossy mappings (for example a deleted reference). A new
// preview, or a caret moved since the edit, must not inherit old positions.
#[derive(Clone)]
struct Recovery {
    identity: Weak<()>,
    count: usize,
    entries: Vec<Restored>,
}

impl Detail {
    pub(super) fn forget_preview(&mut self) {
        self.recovery = None;
    }

    pub(super) fn new(parts: Vec<Part>) -> Self {
        Self {
            parts: parts.into_boxed_slice(),
            recovery: None,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        size_of_val(&*self.parts)
            + self.recovery.as_ref().map_or(0, |saved| {
                size_of::<Recovery>() + saved.entries.capacity() * size_of::<Restored>()
            })
    }

    pub(super) fn operations(&self) -> impl Iterator<Item = (Range<usize>, usize)> + '_ {
        let (mut old, mut new) = (0, 0);
        self.parts.iter().map(move |&(start, end, target)| {
            let len = target - (new + (start - old));
            (old, new) = (end, target);
            (start..end, len)
        })
    }

    // History already carries both sides for ordinary single edits and drags.
    // Only a fused multi-edit needs an additional table in the undo stack.
    pub(super) fn reverse(&mut self, relay: Option<&mut Relay>, transaction: &Transaction) {
        let previous = self.recovery.take();
        if let Some(relay) = relay {
            let mut local = [(0, 0, 0); 2];
            let parts = if !self.parts.is_empty() {
                &self.parts[..]
            } else {
                match transaction {
                    Transaction::Span(p, _) => {
                        local[0] = (p.range.start, p.range.end, p.range.start + p.insert.len());
                        &local[..1]
                    }
                    Transaction::Drag { changes, .. } => {
                        let (mut old, mut new, mut n) = (0, 0, 0);
                        for (r, len) in changes.ranges() {
                            new += (r.start - old) + len;
                            old = r.end;
                            local[n] = (r.start, old, new);
                            n += 1;
                        }
                        &local[..n]
                    }
                    Transaction::Lines { .. } | Transaction::Path => &[],
                }
            };
            self.recovery = relay.apply(parts, previous.as_deref());
        }
        let (mut old, mut new) = (0, 0);
        for part in &mut self.parts {
            let (start, end, target) = *part;
            *part = (new + (start - old), target, end);
            (old, new) = (end, target);
        }
    }
}

// Opposite affinities exclude text inserted at either edge. A collapsed
// marker follows insertions like a caret. Replacing the exact span selects
// the replacement, whereas cutting through one edge clips to surviving text.
fn map(parts: &[Part], span: &Range<usize>, inverse: bool) -> Range<usize> {
    // Internal cursor entries keep anchor/head order, including selections
    // that become empty and are subsequently restored by undo.
    if span.start > span.end {
        let forward = map(parts, &(span.end..span.start), inverse);
        return forward.end..forward.start;
    }
    let endpoint = |at: usize, right: bool| {
        let ends = |&(_, end, target): &Part| {
            if inverse {
                (target, end)
            } else {
                (end, target)
            }
        };
        let n = parts.partition_point(|p| {
            let end = ends(p).0;
            end < at || right && end == at
        });
        let (old, new) = if n == 0 { (0, 0) } else { ends(&parts[n - 1]) };
        let shifted = new + (at - old);
        if let Some(p) = parts.get(n) {
            let (end, target) = ends(p);
            let position = if inverse { shifted } else { at };
            if position > p.0 {
                if end == at || right {
                    return target;
                }
                return if inverse { p.0 } else { new + (p.0 - old) };
            }
        }
        shifted
    };
    let start = endpoint(span.start, true);
    start..endpoint(span.end, false).max(start)
}

pub(super) struct Relay {
    identity: Weak<()>,
    count: usize,
    // Reference indices followed by primary and secondary cursor indices.
    positions: Vec<(usize, Range<usize>)>,
    top: Option<usize>,
    closed: Vec<(usize, usize)>,
}

impl Relay {
    fn apply(&mut self, parts: &[Part], saved: Option<&Recovery>) -> Option<Box<Recovery>> {
        let mut restore = saved
            .filter(|s| s.identity.ptr_eq(&self.identity) && s.count == self.count)
            .into_iter()
            .flat_map(|s| s.entries.iter())
            .peekable();
        let mut entries = Vec::new();
        for (index, span) in &mut self.positions {
            while restore.peek().is_some_and(|entry| entry.0 < *index) {
                restore.next();
            }
            let mapped = match restore.peek() {
                Some((i, expected, original)) if *i == *index && *expected == *span => {
                    original.clone()
                }
                _ => map(parts, span, false),
            };
            if map(parts, &mapped, true) != *span {
                entries.push((*index, mapped.clone(), span.clone()));
            }
            *span = mapped;
        }
        let point = |p: usize| map(parts, &(p..p), false).start;
        self.top = self.top.map(point);
        for (start, end) in &mut self.closed {
            *start = point(*start);
            *end = point(*end);
        }
        (!entries.is_empty()).then(|| {
            Box::new(Recovery {
                identity: self.identity.clone(),
                count: self.count,
                entries,
            })
        })
    }
}

impl Editor {
    /// Run ordinary editor commands in the preview. Only the visual state
    /// moves between the panes. Undo, breakpoints and range leases stay with
    /// the document owner. No document text is copied to observe the edits.
    /// Keep reference slots in the same order for the lifetime of this view
    /// so undo can restore references whose text was deleted in full.
    pub fn edit_in_view<R>(
        &mut self,
        doc: &mut Document,
        view: &mut Editor,
        ranges: &mut [Range<usize>],
        action: impl FnOnce(&mut Document, &mut Editor) -> R,
    ) -> R {
        if !self.folds.current(doc) {
            self.resync(doc);
        }
        if !view.folds.current(doc) {
            view.resync(doc);
        }
        let count = ranges.len();
        let mut positions = Vec::with_capacity(count + self.selection_count());
        for (i, span) in ranges.iter().enumerate() {
            if doc.text.get(span.clone()).is_some() {
                positions.push((i, span.clone()));
            }
        }
        positions.extend(
            std::iter::once(self.primary())
                .chain(self.secondary.iter().copied())
                .enumerate()
                .map(|(i, c)| (count + i, c.anchor..c.head)),
        );
        let relay = Relay {
            identity: Arc::downgrade(view.preview_identity.get_or_insert_with(|| Arc::new(()))),
            count,
            positions,
            top: if self.top == 0 {
                None
            } else {
                self.screen_row(doc, self.top).map(|r| r.start)
            },
            closed: self.folds.closed_offsets(),
        };
        let revision = doc.revision;
        self.swap_view(view);
        let previous = self.relay.replace(Box::new(relay));
        let result = action(doc, self);
        let relay = std::mem::replace(&mut self.relay, previous).unwrap();
        self.swap_view(view);
        if doc.revision != revision {
            let clamp = |p: usize| snap(&doc.text, doc.text.floor_char_boundary(p));
            for (i, span) in relay.positions {
                if i < count {
                    ranges[i] = span;
                    continue;
                }
                let (anchor, head) = if i == count {
                    (&mut self.anchor, &mut self.head)
                } else {
                    let cursor = &mut self.secondary[i - count - 1];
                    (&mut cursor.anchor, &mut cursor.head)
                };
                (*anchor, *head) = (clamp(span.start), clamp(span.end));
            }
            self.folds.sync(doc);
            self.folds.restore_closed_offsets(&relay.closed);
            self.desired_column = None;
            self.upstream = false;
            for cursor in &mut self.secondary {
                cursor.desired_column = None;
                cursor.upstream = false;
            }
            self.compact();
            self.resync(doc);
            self.top = relay.top.map_or(0, |p| self.row_at(doc, clamp(p)));
            view.resync(doc);
        }
        result
    }
}

#[cfg(test)]
#[path = "edit_view_tests.rs"]
mod tests;
