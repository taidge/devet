//! A primary cursor drives navigation and IME. The remaining selections are
//! sorted, disjoint UTF-8 ranges. All edits are planned on the same snapshot.
use super::*;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Cursor {
    pub head: usize,
    pub anchor: usize,
    pub(super) desired_column: Option<usize>,
    pub(super) upstream: bool,
}

impl Cursor {
    pub(super) fn new(anchor: usize, head: usize) -> Self {
        Self {
            head,
            anchor,
            desired_column: None,
            upstream: false,
        }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn intersects(self, other: Self) -> bool {
        let a = self.range();
        let b = other.range();
        if a.is_empty() || b.is_empty() {
            a.start <= b.end && b.start <= a.end
        } else {
            a.start < b.end && b.start < a.end
        }
    }
}

impl Patch {
    pub(super) fn replacement(range: Range<usize>, insert: String) -> Self {
        let head = range.start + insert.len();
        Self {
            range,
            insert,
            head,
            anchor: head,
        }
    }
}

impl Editor {
    pub fn selection_count(&self) -> usize {
        self.secondary.len() + 1
    }

    pub fn secondary(&self) -> &[Cursor] {
        &self.secondary
    }

    pub fn clear_secondary(&mut self) {
        self.secondary.clear();
        self.whole_word = false;
    }

    pub(super) fn primary(&self) -> Cursor {
        Cursor {
            head: self.head,
            anchor: self.anchor,
            desired_column: self.desired_column,
            upstream: self.upstream,
        }
    }

    pub(super) fn use_primary(&mut self, cursor: Cursor) {
        self.head = cursor.head;
        self.anchor = cursor.anchor;
        self.desired_column = cursor.desired_column;
        self.upstream = cursor.upstream;
    }

    pub(super) fn restore_positions(&mut self, doc: &Document, head: usize, anchor: usize) {
        self.head = snap(&doc.text, head);
        self.anchor = if head == anchor {
            self.head
        } else {
            snap(&doc.text, anchor)
        };
        self.desired_column = None;
        self.upstream = false;
        for cursor in &mut self.secondary {
            cursor.head = snap(&doc.text, cursor.head);
            cursor.anchor = snap(&doc.text, cursor.anchor);
        }
        self.compact();
        if self.wrapping() || self.lenses.is_some() || self.has_view_zones() {
            self.resync(doc);
        }
    }

    // Adjacent non-empty ranges are distinct (two occurrences in "abab").
    // Overlaps form one selection and retain the primary cursor's direction.
    pub(super) fn compact(&mut self) {
        if self.secondary.is_empty() {
            return;
        }
        let primary = self.primary();
        let mut ranges = std::mem::take(&mut self.secondary);
        ranges.push(primary);
        ranges.sort_unstable_by_key(|c| (c.range().start, c.range().end));
        let mut primary_index = 0;
        let mut count = 0;
        for i in 0..ranges.len() {
            let cursor = ranges[i];
            if count > 0 && ranges[count - 1].intersects(cursor) {
                let old = ranges[count - 1];
                let first = old.range().start;
                let last = old.range().end.max(cursor.range().end);
                let direction = if cursor == primary { primary } else { old };
                ranges[count - 1] = if direction.head < direction.anchor {
                    Cursor::new(last, first)
                } else {
                    Cursor::new(first, last)
                };
            } else {
                ranges[count] = cursor;
                count += 1;
            }
            if cursor == primary {
                primary_index = count - 1;
            }
        }
        ranges.truncate(count);
        self.use_primary(ranges.remove(primary_index));
        self.secondary = ranges;
    }

    pub(super) fn ordered(&self) -> impl Iterator<Item = Cursor> + '_ {
        let primary = self.primary();
        let i = self.secondary.partition_point(|c| c.head < primary.head);
        self.secondary[..i]
            .iter()
            .copied()
            .chain([primary])
            .chain(self.secondary[i..].iter().copied())
    }

    fn add(&mut self, cursor: Cursor) {
        self.secondary.push(self.primary());
        self.use_primary(cursor);
        self.compact();
    }

    pub fn toggle_cursor(&mut self, doc: &Document, byte: usize) {
        self.resync(doc);
        self.whole_word = false;
        let at = snap(&doc.text, doc.text.floor_char_boundary(byte));
        let cursor = Cursor::new(at, at);
        if let Some(i) = self.secondary.iter().position(|c| c.intersects(cursor)) {
            self.secondary.remove(i);
        } else if self.primary().intersects(cursor) {
            if let Some(c) = self.secondary.pop() {
                self.use_primary(c);
            }
        } else {
            self.add(cursor);
        }
        self.resync(doc);
    }

    pub fn add_vertical(&mut self, doc: &Document, above: bool) {
        self.resync(doc);
        self.whole_word = false;
        let direction = if above { Motion::Up } else { Motion::Down };
        let at = |p| Cursor {
            head: p,
            anchor: p,
            desired_column: self.desired_column,
            upstream: self.upstream,
        };
        let mut new = self.moved(doc, at(self.head), direction, false, 1);
        if new.head == self.head {
            return;
        }
        if self.anchor != self.head {
            new.anchor = self
                .moved(
                    doc,
                    Cursor::new(self.anchor, self.anchor),
                    direction,
                    false,
                    1,
                )
                .head;
        }
        self.add(new);
    }

    /// Select a rectangle in visible rows and screen cells, retaining the
    /// direction of each selection. The moving corner drives viewport reveal.
    pub fn column_select(&mut self, doc: &Document, from: (usize, usize), to: (usize, usize)) {
        self.clear_secondary();
        self.resync(doc);
        let last = self.row_count(doc) - 1;
        let first = self.source_row(doc, from.0.min(to.0).min(last));
        let last = self.source_row(doc, from.0.max(to.0).min(last));
        let span = from.1.min(to.1)..=from.1.max(to.1);
        let mut cursors = Vec::with_capacity(last - first + 1);
        for row in first..=last {
            let row = self.display_row(doc, row);
            let segment = self.screen_row(doc, row).unwrap();
            let end = segment.end;
            let nearest = |target: usize| self.byte_in_row(doc, segment, target, true);
            let (anchor, a) = nearest(from.1);
            let (head, b) = nearest(to.1);
            // A zero-width box adds insertion points even on shorter rows.
            if from.1 == to.1 || a.min(b) <= *span.end() && a.max(b) >= *span.start() {
                let mut cursor = Cursor::new(anchor, head);
                cursor.upstream = !segment.last && head == end;
                cursors.push(cursor);
            }
        }
        if cursors.is_empty() {
            // The entire rectangle is past EOL. Place a caret on each end.
            for row in first..=last {
                let row = self.display_row(doc, row);
                let segment = self.screen_row(doc, row).unwrap();
                let mut cursor = Cursor::new(segment.end, segment.end);
                cursor.upstream = !segment.last;
                cursors.push(cursor);
            }
        }
        let primary = if from.0 > to.0 {
            cursors.remove(0)
        } else {
            cursors.pop().unwrap()
        };
        self.use_primary(primary);
        self.secondary = cursors;
        if self.wrapping() {
            // A short segment's end may be the next segment's start.
            self.compact();
        }
    }

    pub fn select_occurrences(&mut self, doc: &Document, all: bool) -> Result<(), String> {
        self.resync(doc);
        let text = &doc.text;
        if self.head == self.anchor {
            let word = |s: &str| s.starts_with(|c: char| c.is_alphanumeric() || c == '_');
            let mut start = self.head;
            let mut end = self.head;
            for g in text[..self.head]
                .graphemes(true)
                .rev()
                .take_while(|g| word(g))
            {
                start -= g.len();
            }
            for g in text[self.head..].graphemes(true).take_while(|g| word(g)) {
                end += g.len();
            }
            if start == end {
                return Err("Select text or place the cursor on a word".into());
            }
            self.use_primary(Cursor::new(start, end));
            self.whole_word = true;
            self.compact();
            if !all {
                return Ok(());
            }
        }
        let selected = self.range();
        let needle = &text[selected.clone()];
        let whole = self.whole_word;
        let word = |c: char| c.is_alphanumeric() || c == '_';
        // Search after the primary first and wrap once. Splitting at its
        // edges keeps overlapping matches from displacing the original.
        let matches = text[selected.end..]
            .match_indices(needle)
            .map(|(i, _)| i + selected.end)
            .chain(text[..selected.start].match_indices(needle).map(|(i, _)| i))
            .filter_map(|start| {
                let end = start + needle.len();
                if whole && (text[..start].ends_with(word) || text[end..].starts_with(word))
                    || snap(text, start) != start
                    || snap(text, end) != end
                {
                    return None;
                }
                Some(Cursor::new(start, end))
            });
        if all {
            self.secondary = matches.collect();
            self.compact();
        } else {
            let found = matches.into_iter().find(|&c| {
                let i = self
                    .secondary
                    .partition_point(|other| other.range().end < c.anchor);
                !self.secondary[i..]
                    .iter()
                    .take_while(|other| other.range().start <= c.head)
                    .any(|other| other.intersects(c))
            });
            let Some(cursor) = found else {
                return Err("No more occurrences".into());
            };
            self.add(cursor);
        }
        self.resync(doc);
        Ok(())
    }

    pub fn clipboard_parts(&self, doc: &Document) -> Option<Vec<String>> {
        if !self.ordered().any(|c| c.head != c.anchor) {
            return None;
        }
        Some(
            self.ordered()
                .map(|c| doc.text[c.range()].to_owned())
                .collect(),
        )
    }

    #[cfg(test)]
    fn clipboard_text(&self, doc: &Document) -> Option<String> {
        self.clipboard_parts(doc).map(|parts| parts.join("\n"))
    }

    pub fn paste(
        &mut self,
        doc: &mut Document,
        text: &str,
        copied: &[String],
        max_bytes: usize,
    ) -> Result<(), String> {
        let text = normalized(text);
        let count = self.selection_count();
        if count == 1 {
            self.insert(doc, &text);
            return Ok(());
        }
        // Keep embedded newlines and empty slots on in-app round trips.
        // External clipboard changes must never paste old editor fragments.
        let own = copied.len() == count && copied.join("\n") == text;
        let lines = text.strip_suffix('\n').unwrap_or(&text);
        let distribute = !own && lines.split('\n').count() == count;
        let added = if own {
            text.len() - (count - 1)
        } else if distribute {
            lines.len() - (count - 1)
        } else {
            text.len().saturating_mul(count)
        };
        let removed = self.ordered().map(|c| c.range().len()).sum::<usize>();
        if (doc.text.len() - removed).saturating_add(added) > max_bytes {
            return Err("Pasting at every cursor would exceed the file size limit".into());
        }
        let mut chunks = lines.split('\n');
        let mut parts = copied.iter();
        self.edit_each(doc, |_, cursor| {
            let text = if own {
                parts.next().unwrap().as_str()
            } else if distribute {
                chunks.next().unwrap()
            } else {
                &text
            };
            Patch::replacement(cursor.range(), text.to_owned())
        });
        Ok(())
    }

    // Each patch contains positions in the result of that edit alone. Merge
    // the replacements and translate both endpoints by the preceding edits.
    pub(super) fn edit_each(
        &mut self,
        doc: &mut Document,
        mut plan: impl FnMut(&Document, Cursor) -> Patch,
    ) {
        if self.secondary.is_empty() {
            let patch = plan(doc, self.primary());
            return self.commit(doc, patch);
        }
        let mut combined: Option<Patch> = None;
        let mut extra = Vec::with_capacity(self.secondary.len());
        let mut edits = Vec::<(usize, usize, usize)>::with_capacity(self.selection_count());
        let mut primary = self.primary();
        for c in self.ordered() {
            let step = plan(doc, c);
            let out = combined.get_or_insert_with(|| {
                Patch::replacement(step.range.start..step.range.start, String::new())
            });
            let mapped = if step.range.start < out.range.end {
                // Deletions can reach into the same empty pair. Consume the
                // union only once and coalesce the coincident cursors.
                out.range.end = out.range.end.max(step.range.end);
                if let Some((_, end, _)) = edits.last_mut() {
                    *end = out.range.end;
                }
                let end = out.range.start + out.insert.len();
                Cursor::new(end, end)
            } else {
                out.insert
                    .push_str(&doc.text[out.range.end..step.range.start]);
                let base = out.range.start + out.insert.len();
                let map = |p: usize| base + (p - step.range.start);
                edits.push((step.range.start, step.range.end, base + step.insert.len()));
                out.insert.push_str(&step.insert);
                out.range.end = step.range.end;
                Cursor::new(map(step.anchor), map(step.head))
            };
            if c == self.primary() {
                primary = mapped;
            } else {
                extra.push(mapped);
            }
        }
        let mut patch = combined.unwrap();
        patch.head = primary.head;
        patch.anchor = primary.anchor;
        self.commit_parts(doc, patch, extra, edits);
    }

    pub(super) fn delete_many(&mut self, doc: &mut Document, backwards: bool) {
        self.resync(doc);
        let span = |doc: &Document, c: Cursor| {
            let text = &doc.text;
            let mut range = c.range();
            if range.is_empty() {
                if commands::empty_pair(doc, c.head) {
                    range = c.head - 1..c.head + 1;
                } else if backwards {
                    range.start = prev(text, c.head);
                } else {
                    range.end = next(text, c.head);
                }
            }
            range
        };
        if self.folds.has_closed() {
            let mut targets = Vec::new();
            for c in self.ordered() {
                let r = span(doc, c);
                let byte = if backwards { r.start } else { r.end };
                if self.folds.hidden(self.folds.line_of(byte)) {
                    targets.push(Cursor::new(byte, byte));
                }
            }
            if !targets.is_empty() {
                let anchor = self.view_anchor();
                self.folds.reveal_cursors(&targets);
                self.restore_wrap(doc, anchor);
                return;
            }
        }
        self.edit_each(doc, |doc, c| {
            Patch::replacement(span(doc, c), String::new())
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;

    fn fixture(raw: &str) -> (Editor, Document) {
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), raw.into());
        (Editor::default(), tabs.docs.pop().unwrap())
    }

    #[test]
    fn box_uses_cells_and_preserves_reverse_drag_on_undo() {
        let (mut e, mut d) = fixture("A界Z\nAe\u{301}bZ\nA👩‍💻Z");
        e.column_select(&d, (2, 3), (0, 1));
        assert_eq!(e.selection_count(), 3);
        assert_eq!(e.clipboard_text(&d).unwrap(), "界\ne\u{301}b\n👩‍💻");
        assert!(e.ordered().all(|c| c.head < c.anchor));
        assert_eq!(e.cursor(&d), (1, 2));
        e.type_text(&mut d, "X");
        assert_eq!(d.text, "AXZ\nAXZ\nAXZ");
        e.undo(&mut d);
        assert!(!d.dirty());
        assert!(e.ordered().all(|c| c.head < c.anchor));
        e.redo(&mut d);
        assert_eq!(e.selection_count(), 3);
        assert_eq!(e.cursor(&d), (1, 3));
    }

    #[test]
    fn box_skips_short_rows_and_preserves_empty_box_and_eol_fallback() {
        let (mut e, mut d) = fixture("\ta\nx\n1234b");
        e.column_select(&d, (0, 4), (2, 5));
        assert_eq!(e.clipboard_text(&d).unwrap(), "a\nb");
        e.column_select(&d, (0, 4), (2, 4));
        assert_eq!(e.selection_count(), 3);
        e.insert(&mut d, "*");
        assert_eq!(d.text, "\t*a\nx*\n1234*b");
        e.undo(&mut d);
        e.column_select(&d, (2, 20), (0, 30));
        assert_eq!(e.selection_count(), 3);
        assert!(
            e.ordered()
                .all(|c| c.head == c.anchor && c.head == line_end(&d.text, c.head))
        );
    }

    #[test]
    fn box_drag_respects_folded_rows_and_clamps_below_the_file() {
        let (mut e, mut d) = fixture("a {\n    inside\n}\nb");
        assert!(e.fold_command(&d, "foldAll"));
        e.column_select(&d, (0, 0), (99, 1));
        assert_eq!(e.clipboard_text(&d).unwrap(), "a\n}\nb");
        assert!(e.folds().hidden(1));
        e.paste(&mut d, "x\ny\nz", &[], 1024).unwrap();
        assert_eq!(d.text, "x {\n    inside\ny\nz");
        e.undo(&mut d);
        assert_eq!(e.clipboard_text(&d).unwrap(), "a\n}\nb");
    }

    #[test]
    fn next_selects_word_then_wraps_and_skips_substrings() {
        let (mut e, mut d) = fixture("foo food Foo foo_ foo");
        e.set_head(d.text.len(), false);
        e.select_occurrences(&d, false).unwrap();
        assert_eq!(e.selected(&d), "foo");
        assert_eq!(e.selection_count(), 1);
        e.select_occurrences(&d, false).unwrap();
        assert_eq!(e.range(), 0..3);
        assert_eq!(e.selection_count(), 2);
        assert!(e.select_occurrences(&d, false).is_err());
        e.type_text(&mut d, "猫");
        assert_eq!(d.text, "猫 food Foo foo_ 猫");
        assert_eq!(d.revision, 1);
        assert_eq!(e.head, "猫".len());
        e.undo(&mut d);
        assert_eq!(e.clipboard_text(&d).as_deref(), Some("foo\nfoo"));
        assert_eq!(e.range(), 0..3);
        assert!(!d.dirty());
        e.redo(&mut d);
        assert_eq!(d.text, "猫 food Foo foo_ 猫");
        assert_eq!(e.selection_count(), 2);
        e.clear_secondary();
        assert_eq!(e.selection_count(), 1);
    }

    #[test]
    fn all_preserves_adjacent_matches_and_skips_invalid_grapheme_boundaries() {
        let (mut e, mut d) = fixture("aa e\u{301}e e");
        e.set_head(1, true);
        e.select_occurrences(&d, true).unwrap();
        assert_eq!(e.selection_count(), 2);
        e.insert(&mut d, "xy");
        assert_eq!(d.text, "xyxy e\u{301}e e");
        e.set_head(d.text.len() - 1, false);
        e.set_head(d.text.len(), true);
        e.select_occurrences(&d, true).unwrap();
        assert_eq!(e.selection_count(), 2);
        e.delete(&mut d);
        assert_eq!(d.text, "xyxy e\u{301} ");
        e.undo(&mut d);
        assert_eq!(e.clipboard_text(&d).unwrap(), "e\ne");
    }

    #[test]
    fn toggle_and_move_merge_overlapping_selections_once() {
        let (mut e, mut d) = fixture("a👩‍💻x");
        e.toggle_cursor(&d, 1);
        assert_eq!(e.selection_count(), 2);
        e.toggle_cursor(&d, 1);
        assert_eq!(e.selection_count(), 1);
        e.toggle_cursor(&d, 1);
        e.move_cursor(&d, Motion::Right, true, 8);
        assert_eq!(e.clipboard_text(&d).unwrap(), "a\n👩‍💻");
        e.move_cursor(&d, Motion::Right, true, 8);
        assert_eq!(e.selection_count(), 1);
        assert_eq!(e.selected(&d), d.text);
        e.insert(&mut d, "!");
        assert_eq!(d.text, "!");
    }

    #[test]
    fn paste_distributes_in_document_order_and_repeats_other_text() {
        let (mut e, mut d) = fixture("a\r\nb\r\nc");
        e.set_head(4, false);
        e.toggle_cursor(&d, 0);
        e.toggle_cursor(&d, 2);
        e.paste(&mut d, "X\r\nY\r\nZ\r\n", &[], 1024).unwrap();
        assert_eq!(d.disk_text(), "Xa\r\nYb\r\nZc");
        assert_eq!(e.cursor(&d), (2, 2));
        e.undo(&mut d);
        assert!(e.paste(&mut d, "long long", &[], 12).is_err());
        assert!(!d.dirty());
        e.paste(&mut d, "猫", &[], 1024).unwrap();
        assert_eq!(d.text, "猫a\n猫b\n猫c");
        e.backspace(&mut d);
        assert_eq!(d.text, "a\nb\nc");
        e.delete(&mut d);
        assert_eq!(d.text, "\n\n");
        e.undo(&mut d);
        assert_eq!(d.text, "a\nb\nc");
        assert_eq!(e.selection_count(), 3);
    }

    #[test]
    fn copied_multiline_parts_are_used_only_while_the_clipboard_matches() {
        let (mut e, mut d) = fixture("a\nb-a\nb");
        e.set_head(3, true);
        e.select_occurrences(&d, true).unwrap();
        let copied = e.clipboard_parts(&d).unwrap();
        e.insert(&mut d, "");
        assert_eq!(d.text, "-");
        e.paste(&mut d, "a\r\nb\r\na\r\nb", &copied, 1024).unwrap();
        assert_eq!(d.text, "a\nb-a\nb");
        e.undo(&mut d);
        e.paste(&mut d, "x\ny", &copied, 1024).unwrap();
        assert_eq!(d.text, "x-y");
    }

    #[test]
    fn multiple_pairs_skip_delete_and_newline_are_single_transactions() {
        let (mut e, mut d) = fixture("\n");
        e.add_vertical(&d, false);
        e.type_text(&mut d, "{");
        assert_eq!(d.text, "{}\n{}");
        e.newline(&mut d);
        assert_eq!(d.text, "{\n    \n}\n{\n    \n}");
        assert_eq!(e.cursor(&d), (5, 5));
        e.undo(&mut d);
        e.backspace(&mut d);
        assert_eq!(d.text, "\n");
        e.undo(&mut d);
        let rev = d.revision;
        e.type_text(&mut d, "}");
        assert_eq!(d.revision, rev);
        assert_eq!(e.head, 5);
        assert_eq!(e.secondary()[0].head, 2);
        e.undo(&mut d);
        assert_eq!(d.text, "\n");
    }

    #[test]
    fn deleting_overlapping_pairs_does_not_duplicate_bytes() {
        let (mut e, mut d) = fixture("()x");
        e.toggle_cursor(&d, 1);
        e.delete(&mut d);
        assert_eq!(d.text, "x");
        assert_eq!(e.selection_count(), 1);
        e.undo(&mut d);
        assert_eq!(d.text, "()x");
        assert_eq!(e.selection_count(), 2);
    }

    #[test]
    fn vertical_cursors_skip_folds_and_occurrences_reveal_them() {
        let (mut e, d) = fixture("key {\n  key\n  key\n}\nkey");
        e.set_head(2, false);
        assert!(e.fold_command(&d, "foldAll"));
        e.add_vertical(&d, false);
        assert_eq!(e.cursor(&d), (4, 2));
        e.add_vertical(&d, false);
        assert_eq!(e.cursor(&d), (5, 3));
        assert_eq!(e.selection_count(), 3);
        e.clear_secondary();
        e.select_occurrences(&d, true).unwrap();
        assert_eq!(e.selection_count(), 4);
        assert!(!e.folds.hidden(1));
        assert!(e.fold_command(&d, "foldAll"));
        assert_eq!(e.selection_count(), 3);
        assert!(e.folds.hidden(1));
        assert!(
            e.secondary()
                .iter()
                .all(|c| !e.folds.hidden(e.folds.line_of(c.head)))
        );
    }

    #[test]
    fn wrapping_and_indenting_preserve_independent_pane_selections() {
        let (mut e, mut d) = fixture("x x\nx");
        e.select_occurrences(&d, true).unwrap();
        e.type_text(&mut d, "(");
        assert_eq!(d.text, "(x) (x)\n(x)");
        assert_eq!(e.clipboard_text(&d).unwrap(), "x\nx\nx");
        e.indent(&mut d, false);
        assert_eq!(d.text, "    (x) (x)\n    (x)");
        e.indent(&mut d, true);
        assert_eq!(d.text, "(x) (x)\n(x)");
        assert_eq!(e.clipboard_text(&d).unwrap(), "x\nx\nx");
        let mut other = Editor::default();
        e.swap_view(&mut other);
        assert_eq!(e.selection_count(), 1);
        e.select_all(&d);
        e.insert(&mut d, "🐈");
        e.swap_view(&mut other);
        e.resync(&d);
        assert_eq!(e.selection_count(), 2);
        assert_eq!(e.secondary()[0].head, "🐈".len());
        assert!(d.text.is_char_boundary(e.head));
        e.undo(&mut d);
        assert_eq!(d.text, "(x) (x)\n(x)");
    }
}
