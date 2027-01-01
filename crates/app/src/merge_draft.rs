//! Each merge action records its inverse and the previous mapping. This keeps
//! choices, free edits and cross-conflict selections on the same undo stack.
use super::*;
use crate::git::merge_batch::Plan;
use crate::git::merge_ranges::{Ranges, Resolution, has_markers};
use devet_editor::merge_buffer::{Cursor, Replacement, ResultBuffer};
use std::collections::VecDeque;

pub(super) struct Draft {
    pub file: Arc<Merge>,
    // Only the immutable source block affects these flags. Reuse the diff
    // across result edits, selection changes and command palette filtering.
    smart: Vec<std::cell::OnceCell<(bool, bool)>>,
    pub buffer: ResultBuffer,
    pub spans: Ranges,
    pub active: usize,
    pub editing: bool,
    manual: bool,
    pub source_page: usize,
    pub result_page: usize,
    pub undo: VecDeque<Step>,
    pub redo: Vec<Step>,
    undo_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Position {
    active: usize,
    cursor: Cursor,
    editing: bool,
    source_page: usize,
    result_page: usize,
}

enum SavedRanges {
    All(Ranges),
    One(usize, Resolution),
}

pub(super) struct Step {
    inverse: Option<Replacement>,
    spans: SavedRanges,
    // A decision that only acknowledges an input has no view side effects.
    // For navigation, retain both endpoints even if the user moves elsewhere
    // between the action and its undo.
    positions: Option<[Position; 2]>,
    manual: bool,
}
impl Step {
    fn bytes(&self) -> usize {
        let heap = match &self.spans {
            SavedRanges::All(spans) => std::mem::size_of_val(spans.0.as_slice()),
            SavedRanges::One(..) => 0,
        };
        std::mem::size_of::<Self>() + heap + self.inverse.as_ref().map_or(0, |v| v.text.len())
    }
}

impl Draft {
    pub fn new(file: Merge) -> Self {
        let mut result = Self {
            spans: Ranges::new(&file),
            smart: vec![Default::default(); file.conflicts.len()],
            buffer: ResultBuffer::new(file.original.clone()),
            file: Arc::new(file),
            active: 0,
            editing: false,
            manual: false,
            source_page: 0,
            result_page: 0,
            undo: VecDeque::new(),
            redo: Vec::new(),
            undo_bytes: 0,
        };
        result.locate(0, false);
        result
    }
    fn combinations(&self) -> &(bool, bool) {
        self.smart[self.active].get_or_init(|| {
            let block = &self.file.conflicts[self.active];
            let Some(first) = crate::git::merge_smart::combine(block, false) else {
                return (false, false);
            };
            (
                true,
                crate::git::merge_smart::combine(block, true).is_some_and(|other| other != first),
            )
        })
    }
    pub fn can_combine(&self) -> bool {
        self.combinations().0
    }
    pub fn order_matters(&self) -> bool {
        self.combinations().1
    }
    pub fn has_manual_edits(&self) -> bool {
        self.manual && self.buffer.text() != self.file.original
    }
    fn position(&self) -> Position {
        Position {
            active: self.active,
            cursor: self.buffer.cursor(),
            editing: self.editing,
            source_page: self.source_page,
            result_page: self.result_page,
        }
    }
    fn restore(&mut self, p: Position) {
        self.active = p.active;
        self.buffer.set_cursor(p.cursor);
        self.editing = p.editing;
        self.source_page = p.source_page;
        self.result_page = p.result_page;
    }
    pub fn locate(&mut self, index: usize, select: bool) {
        self.active = index;
        let r = &self.spans.0[index].range;
        self.buffer.set_cursor(Cursor {
            anchor: if select { r.end } else { r.start },
            head: r.start,
        });
        self.source_page = 0;
    }
    pub fn follow(&mut self) {
        let head = self.buffer.cursor().head;
        let here =
            |r: &std::ops::Range<usize>| r.contains(&head) || (r.is_empty() && r.start == head);
        if !here(&self.spans.0[self.active].range)
            && let Some(i) = self.spans.0.iter().position(|s| here(&s.range))
        {
            self.active = i;
            self.source_page = 0;
        }
    }
    pub fn point(&mut self, at: usize, extend: bool) {
        self.editing = true;
        self.buffer.set_cursor(Cursor {
            head: at,
            anchor: if extend {
                self.buffer.cursor().anchor
            } else {
                at
            },
        });
        self.follow();
    }
    pub fn accept(&mut self, choice: Option<Choice>) -> Result<(), String> {
        let c = &self.file.conflicts[self.active];
        let text = match choice {
            Some(value) => c.replacement(value)?,
            None => self.file.original[c.range.clone()].to_string(),
        };
        let range = self.spans.0[self.active].range.clone();
        self.change(Replacement { range, text }, Some(choice))
    }
    pub fn edit(&mut self, key: &str, text: &str, ctrl: bool, shift: bool) -> Result<(), String> {
        if !self.editing {
            return Err("Choose Edit in the result pane first".into());
        }
        if text.len() > workspace::MAX_BYTES as usize || text.contains('\0') {
            return Err("Invalid merge input · text exceeds 2 MiB or contains NUL".into());
        }
        match key {
            "insert" | "enter" | "tab" | "backspace" | "delete" | "cut" => {
                if let Some(change) = self.buffer.edit(key, text, ctrl) {
                    self.change(change, None)?;
                }
            }
            _ => {
                self.buffer.navigate(key, shift, ctrl);
                self.follow();
            }
        }
        Ok(())
    }
    fn change(
        &mut self,
        change: Replacement,
        decision: Option<Option<Choice>>,
    ) -> Result<(), String> {
        let range = change.range.clone();
        let len = change.text.len();
        if self.buffer.text().len() - range.len() + len > workspace::MAX_BYTES as usize {
            return Err("Merge result exceeds the 2 MiB file size limit".into());
        }
        let before = self.position();
        let same = self.buffer.text().get(range.clone()) == Some(change.text.as_str());
        if same && decision.is_none() {
            self.point(range.end, false);
            return Ok(());
        }
        let inverse = if same {
            None
        } else {
            Some(self.buffer.apply(change)?)
        };
        let updated = match self
            .spans
            .edited(self.buffer.text(), range, len, self.active, decision)
        {
            Ok(spans) => spans,
            Err(e) => {
                if let Some(inverse) = inverse {
                    self.buffer.apply(inverse)?;
                    self.buffer.set_cursor(before.cursor);
                }
                return Err(e);
            }
        };
        if same && updated == self.spans {
            return Ok(());
        }
        if decision.is_some() && !same {
            self.locate(self.active, false);
        }
        self.record(
            inverse,
            before,
            updated,
            self.manual || decision.is_none(),
            decision.map(|_| self.active),
        );
        Ok(())
    }

    pub fn apply_plan(&mut self, plan: Plan) -> Result<bool, String> {
        self.apply_checked(plan, None)
    }

    pub fn apply_block_plan(&mut self, index: usize, plan: Plan) -> Result<bool, String> {
        if index >= self.spans.0.len() || plan.reset {
            return Err("Invalid single-conflict merge operation".into());
        }
        self.apply_checked(plan, Some(index))
    }

    fn apply_checked(&mut self, plan: Plan, target: Option<usize>) -> Result<bool, String> {
        if plan.text.len() > workspace::MAX_BYTES as usize || plan.text.contains('\0') {
            return Err("Invalid merge result · text exceeds 2 MiB or contains NUL".into());
        }
        let same = plan.text == self.buffer.text();
        let manual = self.check_plan(&plan, target, same)?;
        // A reset can change only the context. Conversely a toggle may only
        // change the decision, e.g. for two identical or empty alternatives.
        let before = self.position();
        if same {
            if plan.spans == self.spans && !(plan.reset && self.manual) {
                return Ok(false);
            }
            // In particular, do not splice an empty replacement at EOF:
            // that resets the caret's desired column and touches the line index.
            self.record(None, before, plan.spans, manual, target);
            return Ok(true);
        }
        let mapped = (!plan.reset && target.is_none_or(|i| i == self.active)).then(|| Cursor {
            anchor: self.map_position(&plan, before.cursor.anchor),
            head: self.map_position(&plan, before.cursor.head),
        });
        let inverse = self.buffer.replace_result(&plan.text)?;
        if let Some(cursor) = mapped {
            self.buffer.set_cursor(cursor);
        } else if plan.reset {
            let head = plan.spans.0[self.active].range.start;
            self.buffer.set_cursor(Cursor { anchor: head, head });
            self.source_page = 0;
        }
        self.record(Some(inverse), before, plan.spans, manual, target);
        Ok(true)
    }

    // Validate all boundaries before changing anything. A manual context edit
    // can survive even when every manually edited conflict was replaced.
    fn check_plan(&self, plan: &Plan, target: Option<usize>, same: bool) -> Result<bool, String> {
        const INVALID: &str = "Merge ranges changed. Review the result again.";
        let conflicts = &self.file.conflicts;
        if plan.spans.0.len() != conflicts.len()
            || self.spans.0.len() != conflicts.len()
            || self.active >= conflicts.len()
        {
            return Err(INVALID.into());
        }
        // Acknowledging an input changes neither the mapping nor ownership
        // of edits. Reuse the validated ranges and the original manual flag.
        if same
            && !plan.reset
            && self
                .spans
                .0
                .iter()
                .zip(&plan.spans.0)
                .enumerate()
                .all(|(index, (old, new))| {
                    if target.is_some_and(|i| i != index) {
                        old == new
                    } else {
                        old.range == new.range && old.manual == new.manual
                    }
                })
        {
            return Ok(self.manual);
        }
        let mut manual = false;
        let mut source = 0;
        let mut old_end = 0;
        let mut new_end = 0;
        for (index, ((old, new), block)) in self
            .spans
            .0
            .iter()
            .zip(&plan.spans.0)
            .zip(conflicts)
            .enumerate()
        {
            if new.range.start < self.buffer.line_start(1)
                || plan.text.get(new.range.clone()).is_none()
                || self.buffer.text().get(old.range.clone()).is_none()
            {
                return Err(INVALID.into());
            }
            if target.is_some_and(|i| i != index) {
                // A single-block replacement may shift later offsets, but
                // cannot change any other decision or its contents.
                let mut unchanged = old.clone();
                unchanged.range = new.range.clone();
                if unchanged != *new
                    || self.buffer.text()[old.range.clone()] != plan.text[new.range.clone()]
                {
                    return Err(INVALID.into());
                }
            }
            let gap = plan.text.get(new_end..new.range.start).ok_or(INVALID)?;
            let original = &self.file.original[source..block.range.start];
            let expected = if plan.reset {
                original
            } else {
                self.buffer
                    .text()
                    .get(old_end..old.range.start)
                    .ok_or(INVALID)?
            };
            if gap != expected {
                return Err(INVALID.into());
            }
            manual |= new.manual || gap != original;
            source = block.range.end;
            old_end = old.range.end;
            new_end = new.range.end;
        }
        let tail = &plan.text[new_end..];
        let original = &self.file.original[source..];
        let expected = if plan.reset {
            original
        } else {
            &self.buffer.text()[old_end..]
        };
        if tail != expected {
            return Err(INVALID.into());
        }
        Ok(!plan.reset && (manual || tail != original))
    }

    fn map_position(&self, plan: &Plan, at: usize) -> usize {
        // Several deleted blocks may share a single byte offset. Keep the
        // active block's anchor instead of picking the first matching offset.
        let active = &self.spans.0[self.active].range;
        let index = if (active.start..=active.end).contains(&at) {
            self.active
        } else {
            self.spans.0.partition_point(|block| block.range.end <= at)
        };
        let Some(span) = self.spans.0.get(index) else {
            return plan.text.len() - (self.buffer.text().len() - at);
        };
        let old = &span.range;
        let new = &plan.spans.0[index].range;
        if at <= old.start {
            return new.start - (old.start - at);
        }
        if at == old.end {
            return new.end;
        }
        let before = self.buffer.text();
        let after = &plan.text[new.clone()];
        let original = &before[old.clone()];
        // Taking one arm removes the delimiter lines surrounding it. Keep
        // a selection in that arm when the retained text is unambiguous.
        if !after.is_empty()
            && after.len() < original.len()
            && let Some(start) = original.find(after)
            && original.rfind(after) == Some(start)
        {
            return new.start + (at - old.start).saturating_sub(start).min(after.len());
        }
        // Keep caret positions inside an accepted side if the other side is
        // appended or removed. ResultBuffer clamps to the nearest grapheme.
        if !after.starts_with(&before[old.start..at]) && after.ends_with(&before[at..old.end]) {
            new.end - (old.end - at)
        } else {
            new.start + (at - old.start).min(new.len())
        }
    }

    fn record(
        &mut self,
        inverse: Option<Replacement>,
        before: Position,
        updated: Ranges,
        manual: bool,
        target: Option<usize>,
    ) {
        let spans = if let Some(i) = target
            && inverse.is_none()
        {
            // Acknowledging one side should not retain a copy of every
            // conflict in a large document for each click.
            SavedRanges::One(
                i,
                std::mem::replace(&mut self.spans.0[i], updated.0[i].clone()),
            )
        } else {
            SavedRanges::All(std::mem::replace(&mut self.spans, updated))
        };
        let moved = target.is_some_and(|i| i != before.active);
        if let Some(i) = target.filter(|_| moved) {
            self.locate(i, false);
        }
        let positions = if inverse.is_some() || moved {
            let line = if self.editing {
                self.follow_page();
                self.buffer.line(self.buffer.cursor().head)
            } else {
                self.result_line()
            };
            self.result_page = (line - 1) / ui::MERGE_PAGE;
            Some([before, self.position()])
        } else {
            None
        };
        let step = Step {
            inverse,
            spans,
            positions,
            manual: self.manual,
        };
        self.manual = manual;
        self.redo.clear();
        self.remember(step);
    }
    fn remember(&mut self, step: Step) {
        self.undo_bytes += step.bytes();
        self.undo.push_back(step);
        while self.undo.len() > 1 && (self.undo.len() > 1024 || self.undo_bytes > 32 * 1024 * 1024)
        {
            self.undo_bytes -= self.undo.pop_front().unwrap().bytes();
        }
    }
    pub fn history(&mut self, back: bool) -> Result<(), String> {
        let mut step = if back {
            let step = self.undo.pop_back().ok_or("No more merge edits")?;
            self.undo_bytes -= step.bytes();
            step
        } else {
            self.redo.pop().ok_or("No merge edits to redo")?
        };
        if let Some(inverse) = step.inverse.take() {
            step.inverse = Some(self.buffer.apply(inverse)?);
        }
        match &mut step.spans {
            SavedRanges::All(spans) => std::mem::swap(&mut self.spans, spans),
            SavedRanges::One(i, span) => std::mem::swap(&mut self.spans.0[*i], span),
        }
        std::mem::swap(&mut self.manual, &mut step.manual);
        if let Some(positions) = step.positions {
            self.restore(positions[usize::from(!back)]);
        }
        if back {
            self.redo.push(step)
        } else {
            self.remember(step)
        }
        Ok(())
    }
    pub fn first_unresolved(&self) -> Option<usize> {
        self.spans.0.iter().position(|s| !s.resolved)
    }
    pub fn has_markers(&self) -> bool {
        has_markers(self.buffer.text())
    }
    pub fn result_line(&self) -> usize {
        self.buffer.line(self.spans.0[self.active].range.start)
    }
    // Source paging is local to the block. An untouched diff3 result can
    // contain three consecutive copies, each starting again at input row 0.
    fn offset_in_arm(&self, line: usize) -> usize {
        let block = &self.spans.0[self.active];
        let start = self.result_line();
        let offset = line.saturating_sub(start);
        if block.manual || block.choice.is_some() || offset == 0 {
            return offset;
        }
        let mut rows = self
            .buffer
            .lines()
            .skip(start - 1)
            .take(offset + 1)
            .enumerate();
        let Some((_, (_, opening))) = rows.next() else {
            return offset;
        };
        let Some((b'<', width, _)) = merge::marker(opening) else {
            return offset;
        };
        let mut anchor = 1;
        for (i, (_, s)) in rows {
            if matches!(merge::marker(s), Some((b'|' | b'=',n,_)) if n==width) {
                anchor = i + 1;
            }
        }
        offset.saturating_sub(anchor)
    }
    pub fn turn_result_page(&mut self, forward: bool) {
        self.editing = false;
        let size = ui::MERGE_PAGE;
        let max = self.buffer.lines().len().saturating_sub(1) / size;
        let page = self
            .result_page
            .saturating_add_signed(if forward { 1 } else { -1 })
            .min(max);
        if page == self.result_page {
            return;
        }
        self.result_page = page;
        let first = page * size + 1;
        let last = first + size - 1;
        let visible = |s: &crate::git::merge_ranges::Resolution| {
            self.buffer.line(s.range.start) <= last
                && self
                    .buffer
                    .line(s.range.end.saturating_sub(1).max(s.range.start))
                    >= first
        };
        if !visible(&self.spans.0[self.active])
            && let Some(i) = self.spans.0.iter().position(visible)
        {
            self.locate(i, false);
        }
        let span = &self.spans.0[self.active].range;
        let end = self.buffer.line(span.end.saturating_sub(1).max(span.start));
        let from = self.result_line().max(first);
        let through = last.min(end);
        if from <= through {
            self.source_page = self.offset_in_arm((from + through) / 2) / size;
        }
    }
    pub fn follow_page(&mut self) {
        let head = self.buffer.cursor().head;
        let line = self.buffer.line(head);
        if (line - 1) / ui::MERGE_PAGE != self.result_page
            && self.spans.0[self.active].range.contains(&head)
        {
            self.source_page = self.offset_in_arm(line) / ui::MERGE_PAGE;
        }
    }
    pub fn turn_input_page(&mut self, forward: bool, pages: usize) {
        let size = ui::MERGE_PAGE;
        let page = self
            .source_page
            .saturating_add_signed(if forward { 1 } else { -1 })
            .min(pages.saturating_sub(1));
        if page == self.source_page {
            return;
        }
        self.source_page = page;
        self.editing = false;
        let range = &self.spans.0[self.active].range;
        let end = self
            .buffer
            .line(range.end.saturating_sub(1).max(range.start));
        self.result_page = (self.result_line() + page * size)
            .min(end)
            .saturating_sub(1)
            / size;
    }
    pub fn edits(&self) -> Result<Vec<(std::ops::Range<usize>, String)>, String> {
        if self.first_unresolved().is_some() || self.has_markers() {
            return Err("Unresolved merge markers remain".into());
        }
        let before = &self.file.original;
        let after = self.buffer.text();
        if after.len() > workspace::MAX_BYTES as usize {
            return Err("Merge result exceeds the editor file size limit".into());
        }
        let bom = if before.starts_with('\u{feff}') { 3 } else { 0 };
        // Keep unaffected lines anchored when applying edits outside conflicts.
        // Very large line counts use a single whole-file transaction.
        let full = || vec![(bom..before.len(), after[bom..].to_owned())];
        if before.lines().chain(after.lines()).take(200_001).count() > 200_000 {
            return Ok(full());
        }
        let old = before[bom..].split_inclusive('\n').collect::<Vec<_>>();
        let new = after[bom..].split_inclusive('\n').collect::<Vec<_>>();
        let diff = similar::TextDiff::configure()
            .timeout(std::time::Duration::from_millis(150))
            .diff_slices(&old, &new);
        let mut edits = vec![];
        let mut start = bom;
        for op in diff.ops() {
            let end = start + old[op.old_range()].iter().map(|s| s.len()).sum::<usize>();
            if op.tag() != similar::DiffTag::Equal {
                edits.push((start..end, new[op.new_range()].concat()));
            }
            start = end;
        }
        Ok(edits)
    }
}

#[cfg(test)]
mod batch_tests {
    use super::super::tests::repo;
    use super::*;
    use crate::git::merge_batch::{Batch, plan};
    use std::{fs, path::Path};

    fn draft() -> Draft {
        let temp = repo();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("demo.txt");
        let text = fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n")
            .replace('\n', "\r\n")
            .replace("common\r\n", "common\n");
        fs::write(path, format!("\u{feff}{text}")).unwrap();
        let file = crate::git::merge::load(&root, Path::new("demo.txt")).unwrap();
        assert_eq!(file.conflicts.len(), 2);
        Draft::new(file)
    }

    fn batch(d: &Draft, op: Batch) -> Plan {
        plan(&d.file, d.buffer.text(), &d.spans, op).unwrap()
    }

    fn state(d: &Draft) -> (String, Ranges, Cursor, usize, bool, bool) {
        (
            d.buffer.text().into(),
            d.spans.clone(),
            d.buffer.cursor(),
            d.active,
            d.editing,
            d.manual,
        )
    }

    fn round_trip(d: &mut Draft, op: Batch) {
        let before = state(d);
        let plan = batch(d, op);
        let previous = d.undo.len();
        assert!(d.apply_plan(plan).unwrap());
        assert_eq!(d.undo.len(), previous + 1);
        assert!(d.redo.is_empty());
        let after = state(d);
        d.history(true).unwrap();
        assert_eq!(state(d), before);
        d.history(false).unwrap();
        assert_eq!(state(d), after);
    }

    #[test]
    fn acknowledging_sides_has_no_text_or_view_effect_even_on_replay() {
        let mut d = draft();
        let current = d.buffer.text().find("current 1").unwrap();
        d.point(current + 9, false);
        // Move vertically onto the shorter Base line, retaining column 9.
        d.edit("down", "", false, true).unwrap();
        d.edit("down", "", false, true).unwrap();
        assert_eq!(
            d.buffer.cursor().head,
            d.buffer.text().find("base 1").unwrap() + 6
        );
        let before = d.position();
        for incoming in [false, true] {
            assert!(
                d.apply_block_plan(0, batch(&d, Batch::Ignore(0, incoming)))
                    .unwrap()
            );
            let step = d.undo.back().unwrap();
            assert!(step.inverse.is_none() && step.positions.is_none());
            assert!(matches!(&step.spans, SavedRanges::One(0, _)));
            assert_eq!(d.position(), before);
        }
        assert!(d.spans.0[0].is_handled());
        assert_eq!(d.first_unresolved(), Some(0));
        assert!(d.edits().is_err());
        d.history(true).unwrap();
        assert_eq!(d.spans.0[0].handled, [true, false]);
        assert!(
            !d.apply_block_plan(0, batch(&d, Batch::Ignore(0, false)))
                .unwrap()
        );
        assert_eq!(d.redo.len(), 1);
        d.history(false).unwrap();
        assert_eq!(d.position(), before);
        assert!(!d.manual);
        assert_eq!(d.buffer.text(), d.file.original);
        // A zero-byte apply or set_cursor during any step would have lost
        // the desired column when traversing the separator.
        d.edit("down", "", false, true).unwrap();
        d.edit("down", "", false, true).unwrap();
        assert_eq!(
            d.buffer.cursor().head,
            d.buffer.text().find("incoming 1").unwrap() + 9
        );
        d.locate(1, true);
        d.editing = false;
        let moved = d.position();
        d.history(true).unwrap();
        d.history(false).unwrap();
        assert_eq!(d.position(), moved);
    }

    #[test]
    fn other_block_records_both_views_even_when_navigation_precedes_undo_or_redo() {
        let mut d = draft();
        let gap = d.buffer.text().find("common").unwrap();
        d.point(gap, false);
        d.edit(
            "insert",
            &"context\n".repeat(2 * ui::MERGE_PAGE),
            false,
            false,
        )
        .unwrap();
        d.locate(0, true);
        d.result_page = 0;
        let before = d.position();
        let previous = state(&d);
        let op = Batch::Take(1, Choice::Incoming);
        assert!(d.apply_block_plan(1, batch(&d, op)).unwrap());
        assert!(d.has_manual_edits());
        let target = d.position();
        assert_eq!(
            (target.active, target.source_page, target.result_page),
            (1, 0, 2)
        );
        assert_eq!(target.cursor.head, d.spans.0[1].range.start);
        assert!(d.buffer.selected().is_empty());
        let accepted = state(&d);
        d.locate(0, false);
        d.editing = false;
        d.history(true).unwrap();
        assert_eq!(d.position(), before);
        assert_eq!(state(&d), previous);
        // The target must match the plan. Neither stale actions nor a
        // misrouted batch may destroy the pending redo.
        assert!(d.apply_block_plan(0, batch(&d, op)).is_err());
        assert!(d.apply_block_plan(1, batch(&d, Batch::AddCurrent)).is_err());
        assert!(d.apply_block_plan(1, batch(&d, Batch::Reset)).is_err());
        assert!(d.apply_block_plan(usize::MAX, batch(&d, op)).is_err());
        assert_eq!(state(&d), previous);
        d.point(3, false);
        d.history(false).unwrap();
        assert_eq!(d.position(), target);
        assert_eq!(state(&d), accepted);
        d.history(true).unwrap();
        assert_eq!(d.position(), before);
    }

    #[test]
    fn cross_block_acknowledgement_preserves_manual_edits_and_paged_preview() {
        let mut d = draft();
        let current = d.buffer.text().find("current 1").unwrap();
        d.point(current, false);
        d.edit("insert", &"手写\n".repeat(ui::MERGE_PAGE + 8), false, false)
            .unwrap();
        d.editing = false;
        d.source_page = 1;
        d.result_page = 1;
        let original = state(&d);
        let before = d.position();
        assert!(
            d.apply_block_plan(1, batch(&d, Batch::Ignore(1, true)))
                .unwrap()
        );
        assert_eq!(d.buffer.text(), original.0);
        assert!(d.has_manual_edits() && d.spans.0[0].manual);
        assert_eq!(d.spans.0[1].handled, [false, true]);
        assert_eq!((d.active, d.source_page, d.result_page), (1, 0, 1));
        assert!(!d.editing && d.undo.back().unwrap().inverse.is_none());
        let target = d.position();
        d.history(true).unwrap();
        assert_eq!(state(&d), original);
        assert_eq!(d.position(), before);
        d.history(false).unwrap();
        assert_eq!(d.position(), target);
        assert_eq!(d.spans.0[1].handled, [false, true]);
        d.accept(None).unwrap();
        assert_eq!(d.spans.0[1].handled, [false; 2]);
        assert_eq!(d.position(), target);
        d.history(true).unwrap();
        assert_eq!(d.spans.0[1].handled, [false, true]);
    }

    #[test]
    fn taking_the_selected_arm_keeps_a_reversed_selection_inside_it() {
        let mut d = draft();
        let start = d.buffer.text().find("incoming 1").unwrap();
        d.point(start + 8, false);
        d.point(start, true);
        let before = state(&d);
        assert!(
            d.apply_block_plan(0, batch(&d, Batch::Take(0, Choice::Incoming)))
                .unwrap()
        );
        assert_eq!(d.buffer.selected(), "incoming");
        assert!(d.buffer.cursor().head < d.buffer.cursor().anchor);
        assert_eq!(d.buffer.cursor().head, d.spans.0[0].range.start);
        let accepted = state(&d);
        d.history(true).unwrap();
        assert_eq!(state(&d), before);
        d.history(false).unwrap();
        assert_eq!(state(&d), accepted);
    }

    #[test]
    fn both_conflicts_share_one_step_while_context_and_reversed_selection_survive() {
        let mut d = draft();
        d.point(3, false);
        d.edit("insert", "手写\n", false, false).unwrap();
        d.locate(1, false);
        let at = d.buffer.text().find("common").unwrap();
        d.point(at + 6, false);
        d.point(at, true);
        round_trip(&mut d, Batch::AddIncoming);
        assert_eq!(
            d.buffer.text(),
            "\u{feff}手写\r\nstart\r\nincoming 1\r\ncommon\nmore\r\nunchanged\r\nincoming 2\r\nend\r\n"
        );
        assert_eq!(d.active, 1);
        assert_eq!(d.buffer.selected(), "common");
        assert!(d.buffer.cursor().anchor > d.buffer.cursor().head);
        assert!(d.has_manual_edits());

        // No-op and rejected plans must not invalidate a pending redo.
        d.edit("insert", "different", false, false).unwrap();
        let changed = state(&d);
        d.history(true).unwrap();
        let expected = state(&d);
        assert!(!d.apply_plan(batch(&d, Batch::AddIncoming)).unwrap());
        for i in 0..4 {
            let mut bad = batch(&d, Batch::AddCurrent);
            match i {
                0 => bad.text.push('!'),
                1 => bad.spans.0[1].range.start = 0,
                2 => bad.text.push('\0'),
                _ => bad.text = "x".repeat(workspace::MAX_BYTES as usize + 1),
            }
            assert!(d.apply_plan(bad).is_err());
            assert_eq!(state(&d), expected);
            assert_eq!(d.redo.len(), 1);
        }
        d.history(false).unwrap();
        assert_eq!(state(&d), changed);
    }

    #[test]
    fn reset_uses_planned_base_and_can_revert_only_a_context_edit() {
        let mut d = draft();
        d.locate(1, true);
        d.editing = true;
        d.edit("insert", "manual", false, false).unwrap();
        round_trip(&mut d, Batch::Reset);
        assert_eq!(d.active, 1);
        assert_eq!(d.buffer.cursor().head, d.spans.0[1].range.start);
        assert!(!d.has_manual_edits());
        assert!(
            d.spans
                .0
                .iter()
                .all(|s| !s.resolved && s.choice == Some(Choice::Base))
        );
        assert!(d.buffer.text().contains("base 2\r\n"));
        let base = d.buffer.text().to_owned();
        d.point(3, false);
        d.point(8, true);
        d.edit("insert", "START", false, false).unwrap();
        assert!(d.has_manual_edits());
        let reset = batch(&d, Batch::Reset);
        assert_eq!(reset.changed, 0);
        assert_eq!(reset.spans, d.spans);
        round_trip(&mut d, Batch::Reset);
        assert_eq!(d.buffer.text(), base);
        assert!(!d.manual);
    }

    #[test]
    fn accepting_identical_manual_bytes_is_an_undoable_state_change() {
        let mut d = draft();
        d.locate(0, true);
        d.editing = true;
        let current = d.file.conflicts[0].current.clone();
        d.edit("insert", &current, false, false).unwrap();
        assert!(d.has_manual_edits());
        assert!(d.spans.0[0].manual);
        let before = d.buffer.text().to_owned();
        round_trip(&mut d, Batch::ToggleCurrent(0));
        assert_eq!(d.buffer.text(), before);
        assert_eq!(d.spans.0[0].choice, Some(Choice::Current));
        assert!(!d.manual);
        assert!(d.undo.back().unwrap().inverse.is_none());
    }

    #[test]
    fn coincident_empty_blocks_reopen_at_the_active_block_not_the_first() {
        let mut d = draft();
        d.point(d.spans.0[0].range.start, false);
        d.point(d.spans.0[1].range.end, true);
        d.edit("cut", "", false, false).unwrap();
        assert_eq!(d.spans.0[0].range, d.spans.0[1].range);
        assert!(d.spans.0[0].range.is_empty());
        d.locate(1, false);
        round_trip(&mut d, Batch::AddCurrent);
        assert_eq!(
            d.buffer.text(),
            "\u{feff}start\r\ncurrent 1\r\ncurrent 2\r\nend\r\n"
        );
        assert_eq!(d.buffer.cursor().head, d.spans.0[1].range.start);
        assert!(d.buffer.selected().is_empty());
        assert!(d.manual); // The intervening context was manually deleted.
    }
}
