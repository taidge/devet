//! Native editing state. Carets use UTF-8 byte offsets at grapheme boundaries.
//! Vertical movement preserves screen cells, while jump and status use UTF-16.
use crate::{
    folding::Folds,
    model::{Change, Document, RawEdit, SpanEndings},
};
use std::{collections::VecDeque, ops::Range};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

#[path = "commands.rs"]
mod commands;
#[path = "multi.rs"]
mod multi;
pub use multi::Cursor;
#[path = "search_editor.rs"]
mod search_editor;
#[path = "text_drag.rs"]
mod text_drag;
pub use text_drag::TextDrag;
#[path = "selection.rs"]
mod selection;
pub use selection::{MouseSelection, Rectangle};
#[path = "linked.rs"]
mod linked;
#[path = "smart_select.rs"]
mod smart_select;
#[path = "tracked_ranges.rs"]
mod tracked_ranges;
pub use tracked_ranges::RangeTracker;
#[path = "edit_view.rs"]
mod edit_view;
#[path = "snippet.rs"]
mod snippet;
#[path = "view_zones.rs"]
mod view_zones;
pub use view_zones::{ViewZone, ZoneRow};
#[path = "wrap.rs"]
mod wrap;
pub use wrap::{Inlay, InlayPiece, ScreenRow, WrapIndent, WrapRules};

#[derive(Clone, Copy)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    Home,
    End,
    Start,
    Finish,
    PageUp,
    PageDown,
}

pub(crate) const TAB: &str = "    ";
const SPACES_16: &str = "                ";

/// Per-editor indentation width and tab/space insertion policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndentOptions {
    pub tab_size: u8,
    pub insert_spaces: bool,
}

impl Default for IndentOptions {
    fn default() -> Self {
        Self {
            tab_size: 4,
            insert_spaces: true,
        }
    }
}

impl IndentOptions {
    pub const MIN_TAB_SIZE: u8 = 1;
    pub const MAX_TAB_SIZE: u8 = 16;

    pub const fn new(tab_size: u8, insert_spaces: bool) -> Self {
        let clamped = if tab_size < Self::MIN_TAB_SIZE {
            Self::MIN_TAB_SIZE
        } else if tab_size > Self::MAX_TAB_SIZE {
            Self::MAX_TAB_SIZE
        } else {
            tab_size
        };
        Self {
            tab_size: clamped,
            insert_spaces,
        }
    }

    pub const fn width(self) -> usize {
        Self::new(self.tab_size, self.insert_spaces).tab_size as usize
    }

    pub fn unit(self) -> &'static str {
        if self.insert_spaces {
            &SPACES_16[..self.width()]
        } else {
            "\t"
        }
    }
}

pub(crate) fn width(s: &str) -> usize {
    width_with_tab(s, TAB.len())
}

pub(crate) fn width_with_tab(s: &str, tab_width: usize) -> usize {
    if s == "\t" { tab_width } else { s.width() }
}

fn line_start(text: &str, byte: usize) -> usize {
    text[..byte].rfind('\n').map_or(0, |p| p + 1)
}

fn line_end(text: &str, byte: usize) -> usize {
    text[byte..].find('\n').map_or(text.len(), |p| byte + p)
}

pub(crate) fn at_column(line: &str, mut column: usize, measure: impl Fn(&str) -> usize) -> usize {
    for (byte, cluster) in line.grapheme_indices(true) {
        let size = measure(cluster);
        if column < size {
            return byte;
        }
        column -= size;
    }
    line.len()
}

pub(crate) fn prev(text: &str, byte: usize) -> usize {
    text[..byte]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(p, _)| p)
}

pub(crate) fn next(text: &str, byte: usize) -> usize {
    text[byte..]
        .graphemes(true)
        .next()
        .map_or(byte, |s| byte + s.len())
}

// Inserting before a combining mark can join two previously separate clusters.
pub(crate) fn snap(text: &str, byte: usize) -> usize {
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    if cursor.is_boundary(text, 0).unwrap() {
        byte
    } else {
        cursor.next_boundary(text, 0).unwrap().unwrap_or(text.len())
    }
}

fn normalized(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.into()
    }
}

// Store only the replaced span. Applying an inverse change produces its redo.
#[derive(Clone)]
struct Patch {
    range: Range<usize>,
    insert: String,
    head: usize,
    anchor: usize,
}

#[derive(Clone)]
enum Transaction {
    /// Ordering barrier only. The workspace journal owns the actual operation.
    Path,
    Span(Patch, SpanEndings),
    Drag {
        changes: crate::model::DragEdit,
        head: usize,
        anchor: usize,
    },
    Lines {
        changes: crate::model::LineRevision,
        head: usize,
        anchor: usize,
    },
}

#[path = "undo_group.rs"]
mod undo_group;
pub use undo_group::UndoGroup;
#[path = "resource_history.rs"]
mod resource_history;
pub use resource_history::ResourceId;
#[path = "closed_history.rs"]
mod closed_history;
#[path = "path_history.rs"]
mod path_history;
pub use closed_history::ClosedHistory;

#[derive(Clone)]
enum HistoryLink {
    Text(UndoGroup),
    Resource(std::sync::Weak<()>),
}

#[derive(Clone)]
struct History {
    // The sequence of entry into this stack, independent of front eviction.
    sequence: usize,
    link: Option<HistoryLink>,
    transaction: Transaction,
    detail: edit_view::Detail,
    tracked: Option<Box<tracked_ranges::State>>,
    secondary: Vec<Cursor>,
    whole_word: bool,
    upstream: bool,
}

impl History {
    fn bytes(&self) -> usize {
        let bytes = match &self.transaction {
            Transaction::Path => 0,
            Transaction::Span(p, endings) => p.insert.len() + endings.bytes(),
            Transaction::Drag { changes, .. } => changes.bytes(),
            Transaction::Lines { changes, .. } => changes.bytes(),
        };
        bytes
            + self.detail.bytes()
            + self.secondary.len() * std::mem::size_of::<Cursor>()
            + self.tracked.as_ref().map_or(0, |ranges| ranges.bytes())
    }
}

#[derive(Default)]
pub struct Editor {
    pub head: usize,
    pub anchor: usize,
    /// Scroll origin in screen rows after folding, wrapping, lenses and zones.
    pub top: usize,
    pub left: usize,
    desired_column: Option<usize>,
    upstream: bool,
    indent_options: IndentOptions,
    wrap: Option<Box<wrap::Projection>>,
    wrap_rules: WrapRules,
    wrap_override: Option<bool>,
    lenses: Option<Box<wrap::Lenses>>,
    view_zones: Option<Box<view_zones::Zones>>,
    injections: wrap::Injections,
    pub(crate) folds: Folds,
    secondary: Vec<Cursor>,
    whole_word: bool,
    snippet: Option<Box<snippet::Session>>,
    smart: Option<Box<smart_select::State>>,
    linked: Option<Box<linked::Session>>,
    pub(crate) ghost: Option<Box<crate::ghost::State>>,
    // Decorations follow the document's history, not an individual pane.
    tracked: Option<Box<tracked_ranges::State>>,
    preview_identity: Option<std::sync::Arc<()>>,
    relay: Option<Box<edit_view::Relay>>,
    history_id: Option<u64>,
    history_clock: usize,
    undo: VecDeque<History>,
    undo_bytes: usize,
    redo: Vec<History>,
}

impl Clone for Editor {
    fn clone(&self) -> Self {
        Self {
            head: self.head,
            anchor: self.anchor,
            top: self.top,
            left: self.left,
            desired_column: self.desired_column,
            upstream: self.upstream,
            indent_options: self.indent_options,
            wrap: None,
            wrap_rules: self.wrap_rules,
            wrap_override: self.wrap_override,
            lenses: None,
            view_zones: None,
            injections: Default::default(),
            folds: self.folds.clone(),
            secondary: self.secondary.clone(),
            whole_word: self.whole_word,
            snippet: None,
            smart: None,
            linked: None,
            ghost: None,
            tracked: self.tracked.clone(),
            preview_identity: None,
            relay: None,
            history_id: self.history_id,
            history_clock: self.history_clock,
            undo: self.undo.clone(),
            undo_bytes: self.undo_bytes,
            redo: self.redo.clone(),
        }
    }
}

impl Editor {
    pub fn indent_options(&self) -> IndentOptions {
        self.indent_options
    }

    pub fn set_indent_options(&mut self, options: IndentOptions) {
        self.indent_options = IndentOptions::new(options.tab_size, options.insert_spaces);
    }

    /// Return the primary `(anchor, head)` selection in zero-based UTF-16 code units.
    pub fn selection_utf16(&self, doc: &Document) -> (usize, usize) {
        (doc.coordinates(self.anchor).1, doc.coordinates(self.head).1)
    }

    /// Move the primary selection using zero-based UTF-16 code-unit offsets.
    pub fn set_selection_utf16(
        &mut self,
        doc: &Document,
        anchor: usize,
        head: usize,
    ) -> Result<(), String> {
        let anchor_byte = doc.byte_offset_from_utf16(anchor)?;
        let head_byte = doc.byte_offset_from_utf16(head)?;
        self.set_head(anchor_byte, false);
        if head_byte != anchor_byte {
            self.set_head(head_byte, true);
        }
        Ok(())
    }

    /// Apply one undoable replacement addressed by zero-based UTF-16 offsets and
    /// place the caret at the end of the inserted text.
    pub fn replace_utf16(
        &mut self,
        doc: &mut Document,
        range: Range<usize>,
        insert: &str,
    ) -> Result<(), String> {
        if range.start > range.end {
            return Err("Reversed UTF-16 replacement range".into());
        }
        let start = doc.byte_offset_from_utf16(range.start)?;
        let end = doc.byte_offset_from_utf16(range.end)?;
        let insert = normalized(insert);
        let caret = start + insert.len();
        self.replace_and_select(doc, start..end, insert, caret..caret);
        Ok(())
    }

    pub fn folds(&self) -> &Folds {
        &self.folds
    }
    /// Two panes can share the document and history while independently
    /// scrolling, selecting and folding.
    pub fn swap_view(&mut self, other: &mut Editor) {
        use std::mem::swap;
        swap(&mut self.head, &mut other.head);
        swap(&mut self.anchor, &mut other.anchor);
        swap(&mut self.top, &mut other.top);
        swap(&mut self.left, &mut other.left);
        swap(&mut self.desired_column, &mut other.desired_column);
        swap(&mut self.upstream, &mut other.upstream);
        swap(&mut self.indent_options, &mut other.indent_options);
        swap(&mut self.wrap, &mut other.wrap);
        swap(&mut self.wrap_rules, &mut other.wrap_rules);
        swap(&mut self.wrap_override, &mut other.wrap_override);
        swap(&mut self.lenses, &mut other.lenses);
        swap(&mut self.view_zones, &mut other.view_zones);
        swap(&mut self.injections, &mut other.injections);
        swap(&mut self.secondary, &mut other.secondary);
        swap(&mut self.whole_word, &mut other.whole_word);
        swap(&mut self.snippet, &mut other.snippet);
        swap(&mut self.smart, &mut other.smart);
        swap(&mut self.linked, &mut other.linked);
        swap(&mut self.ghost, &mut other.ghost);
        swap(&mut self.folds, &mut other.folds);
    }

    pub fn resync(&mut self, doc: &Document) {
        if self.linked.is_some() && self.linked_ranges(doc).is_empty() {
            self.cancel_linked();
        }
        if self.snippet.is_some() && !self.snippet_active(doc) {
            self.snippet_cancel();
        }
        let top = self.view_anchor();
        if !self.folds.current(doc) {
            let clamp = |p: usize| snap(&doc.text, doc.text.floor_char_boundary(p));
            self.head = clamp(self.head);
            self.anchor = clamp(self.anchor);
            for c in &mut self.secondary {
                c.head = clamp(c.head);
                c.anchor = clamp(c.anchor);
                if self.wrap.is_some() {
                    c.desired_column = None;
                }
            }
            self.compact();
            self.desired_column = None;
            self.upstream = false;
            self.left = self.left.min(doc.text.len() * 4);
            self.folds.sync(doc);
        }
        for byte in [self.head, self.anchor] {
            self.folds.reveal(self.folds.line_of(byte));
        }
        if !self.secondary.is_empty() && self.folds.has_closed() {
            self.folds.reveal_cursors(&self.secondary);
        }
        self.restore_wrap(doc, top);
    }

    pub fn fold_command(&mut self, doc: &Document, cmd: &str) -> bool {
        self.resync(doc);
        self.fold_at(doc, self.folds.line_of(self.head), cmd)
    }

    pub fn fold_at(&mut self, doc: &Document, line: usize, cmd: &str) -> bool {
        if !self.folds.current(doc) {
            self.resync(doc);
        }
        let top = self.view_anchor();
        if !self.folds.command(line, cmd) {
            return false;
        }
        self.restore_wrap(doc, top);
        for byte in [&mut self.head, &mut self.anchor].into_iter().chain(
            self.secondary
                .iter_mut()
                .flat_map(|c| [&mut c.head, &mut c.anchor]),
        ) {
            let physical = self.folds.line_of(*byte);
            if self.folds.hidden(physical) {
                let header = self.folds.physical(self.folds.visible(physical));
                *byte = line_end(&doc.text, self.folds.start(header).unwrap());
            }
        }
        self.desired_column = None;
        self.whole_word = false;
        self.compact();
        true
    }

    fn range(&self) -> Range<usize> {
        self.head.min(self.anchor)..self.head.max(self.anchor)
    }

    pub fn cursor(&self, doc: &Document) -> (usize, usize) {
        let start = line_start(&doc.text, self.head);
        let line = if self.folds.current(doc) {
            self.folds.line_of(self.head)
        } else {
            doc.coordinates(self.head).0
        };
        (
            line + 1,
            doc.text[start..self.head].encode_utf16().count() + 1,
        )
    }

    pub fn set_head(&mut self, byte: usize, extend: bool) {
        self.clear_secondary();
        self.head = byte;
        if !extend {
            self.anchor = byte;
        }
        self.desired_column = None;
        self.upstream = false;
        self.check_snippet_selection();
        self.check_linked_selection();
    }

    pub fn jump(&mut self, doc: &Document, line: usize, column: usize, extend: bool) {
        let text = &doc.text;
        if self.wrapping() || self.lenses.is_some() || self.has_view_zones() {
            self.resync(doc);
        } else {
            self.folds.sync(doc);
        }
        let start = self
            .folds
            .start(line.saturating_sub(1).min(doc.line_count() - 1))
            .unwrap();
        let body = &text[start..line_end(text, start)];
        self.set_head(
            start + at_column(body, column.saturating_sub(1), |g| g.encode_utf16().count()),
            extend,
        );
        self.resync(doc);
    }

    pub fn move_cursor(&mut self, doc: &Document, m: Motion, extend: bool, rows: usize) {
        self.resync(doc);
        let primary = self.moved(doc, self.primary(), m, extend, rows);
        for i in 0..self.secondary.len() {
            self.secondary[i] = self.moved(doc, self.secondary[i], m, extend, rows);
        }
        self.use_primary(primary);
        self.whole_word = false;
        self.compact();
        self.check_snippet_selection();
        self.check_linked_selection();
        if matches!(m, Motion::Finish) {
            self.resync(doc);
        }
    }

    fn moved(
        &self,
        doc: &Document,
        cursor: Cursor,
        m: Motion,
        extend: bool,
        rows: usize,
    ) -> Cursor {
        use Motion::*;
        let s = &doc.text;
        let h = cursor.head;
        let collapse = !extend && h != cursor.anchor;
        let mut desired = None;
        let mut upstream = false;
        let mut pos = match m {
            Left if collapse => cursor.range().start,
            Right if collapse => cursor.range().end,
            Left => prev(s, h),
            Right => next(s, h),
            WordLeft => s[..h]
                .split_word_bound_indices()
                .rev()
                .find(|(_, w)| !w.trim().is_empty())
                .map_or(0, |(p, _)| p),
            WordRight => s[h..]
                .split_word_bound_indices()
                .find(|(_, w)| !w.trim().is_empty())
                .map_or(s.len(), |(p, w)| h + p + w.len()),
            Home | End | Up | Down | PageUp | PageDown
                if self.wrapping()
                    || self.has_inlays(doc)
                    || self.lenses.is_some()
                    || self.has_view_zones() =>
            {
                let (byte, column, affinity) = self.wrapped_motion(doc, cursor, m, rows);
                desired = column;
                upstream = affinity;
                byte
            }
            Home => {
                let start = line_start(s, h);
                let line = &s[start..line_end(s, h)];
                let first = start + line.len() - line.trim_start_matches([' ', '\t']).len();
                if h == first { start } else { first }
            }
            End => line_end(s, h),
            Start => 0,
            Finish => s.len(),
            Up | Down | PageUp | PageDown => {
                let tab_width = self.indent_options.width();
                let measure = |g: &str| width_with_tab(g, tab_width);
                let start = line_start(s, h);
                let column = cursor
                    .desired_column
                    .unwrap_or_else(|| s[start..h].graphemes(true).map(&measure).sum());
                desired = Some(column);
                let count = if matches!(m, PageUp | PageDown) {
                    rows.max(1)
                } else {
                    1
                };
                let row = self.folds.visible(self.folds.line_of(h));
                let target = if matches!(m, Up | PageUp) {
                    row.saturating_sub(count)
                } else {
                    row.saturating_add(count)
                        .min(self.folds.visible(doc.line_count() - 1))
                };
                let start = self.folds.start(self.folds.physical(target)).unwrap();
                start + at_column(&s[start..line_end(s, start)], column, measure)
            }
        };
        let line = self.folds.line_of(pos);
        if self.folds.hidden(line) && matches!(m, Left | Right | WordLeft | WordRight) {
            let row = self.folds.visible(line);
            pos = if pos > h {
                self.folds.start(self.folds.physical(row + 1)).unwrap_or(h)
            } else {
                line_end(s, self.folds.start(self.folds.physical(row)).unwrap())
            };
        }
        Cursor {
            head: pos,
            anchor: if extend { cursor.anchor } else { pos },
            desired_column: desired,
            upstream,
        }
    }

    pub fn select_all(&mut self, doc: &Document) {
        self.anchor = 0;
        self.set_head(doc.text.len(), true);
    }

    pub fn selected<'a>(&self, doc: &'a Document) -> &'a str {
        &doc.text[self.range()]
    }

    fn apply_span(
        &mut self,
        doc: &mut Document,
        patch: Patch,
        endings: SpanEndings,
    ) -> Transaction {
        if self.has_inlays(doc) {
            self.clear_injections(doc);
        }
        let Patch { range, insert, .. } = patch;
        let old = &doc.text[range.clone()];
        let inverse = Patch {
            range: range.start..range.start + insert.len(),
            insert: old.to_owned(),
            head: self.head,
            anchor: self.anchor,
        };
        let (line, from) = doc.coordinates(range.start);
        let to = from + old.encode_utf16().count();
        let first = range.start;
        let fast = self.folds.before_edit(doc, range, &insert);
        let lost = doc.apply_span(Change { from, to, insert }, line, &inverse.insert, endings);
        if fast {
            self.folds.advance(doc);
            let anchor = self.view_anchor();
            if let Some(wrap) = self.wrap.as_mut() {
                wrap.update_line(doc, &self.folds, self.folds.line_of(first), &[]);
                self.restore_wrap(doc, anchor);
            }
        }
        Transaction::Span(inverse, lost)
    }

    fn apply(&mut self, doc: &mut Document, mut edit: History) -> History {
        let tracked = self.tracked.take().filter(|state| state.current(doc));
        let next = tracked.as_ref().and_then(|state| {
            if let Some(saved) = edit.tracked.filter(|s| s.same_set(state)) {
                return Some(saved);
            }
            if !edit.detail.parts.is_empty() {
                return Some(state.map(edit.detail.operations()));
            }
            match &edit.transaction {
                Transaction::Span(p, _) => Some(state.map([(p.range.clone(), p.insert.len())])),
                Transaction::Drag { changes, .. } => Some(state.map(changes.ranges())),
                Transaction::Lines { .. } | Transaction::Path => None,
            }
        });
        edit.detail
            .reverse(self.relay.as_deref_mut(), &edit.transaction);
        let (transaction, head, anchor) = match edit.transaction {
            Transaction::Path => unreachable!("path changes never mutate text"),
            Transaction::Span(patch, endings) => {
                let (head, anchor) = (patch.head, patch.anchor);
                (self.apply_span(doc, patch, endings), head, anchor)
            }
            Transaction::Drag {
                changes,
                head,
                anchor,
            } => {
                if self.has_inlays(doc) {
                    self.clear_injections(doc);
                }
                let inverse = Transaction::Drag {
                    changes: doc.apply_drag(changes),
                    head: self.head,
                    anchor: self.anchor,
                };
                (inverse, head, anchor)
            }
            Transaction::Lines {
                changes,
                head,
                anchor,
            } => {
                let changes = doc.swap_lines(changes);
                (
                    Transaction::Lines {
                        changes,
                        head: self.head,
                        anchor: self.anchor,
                    },
                    head,
                    anchor,
                )
            }
        };
        self.tracked = next.map(|mut state| {
            state.revision = doc.revision;
            state
        });
        let history = History {
            sequence: 0,
            link: edit.link,
            tracked,
            transaction,
            detail: edit.detail,
            secondary: std::mem::replace(&mut self.secondary, edit.secondary),
            whole_word: std::mem::replace(&mut self.whole_word, edit.whole_word),
            upstream: self.upstream,
        };
        self.restore_positions(doc, head, anchor);
        self.upstream = self.wrapping() && edit.upstream;
        history
    }

    fn commit(&mut self, doc: &mut Document, patch: Patch) {
        self.commit_with(doc, patch, vec![]);
    }

    fn commit_with(&mut self, doc: &mut Document, patch: Patch, secondary: Vec<Cursor>) {
        self.commit_parts(doc, patch, secondary, Vec::new());
    }

    fn commit_parts(
        &mut self,
        doc: &mut Document,
        patch: Patch,
        secondary: Vec<Cursor>,
        parts: Vec<(usize, usize, usize)>,
    ) {
        if self.linked.is_some() {
            if self.snippet.is_none() && secondary.is_empty() && self.edit_linked(doc, &patch) {
                return;
            }
            self.cancel_linked();
        }
        if self.snippet.is_some() {
            if secondary.is_empty() && self.edit_snippet(doc, &patch) {
                return;
            }
            self.snippet_cancel();
        }
        if &doc.text[patch.range.clone()] == patch.insert.as_str() {
            self.secondary = secondary;
            self.whole_word = false;
            self.restore_positions(doc, patch.head, patch.anchor);
            return;
        }
        let inverse = self.apply(
            doc,
            History {
                sequence: 0,
                link: None,
                transaction: Transaction::Span(patch, SpanEndings::default()),
                detail: edit_view::Detail::new(parts),
                tracked: None,
                secondary,
                whole_word: false,
                upstream: false,
            },
        );
        self.remember(inverse);
    }

    /// Apply a merge as one undo unit including the accepted line endings.
    pub fn replace_disk_lines(
        &mut self,
        doc: &mut Document,
        revision: u64,
        changes: Vec<RawEdit>,
    ) -> Result<(), String> {
        if doc.revision != revision {
            return Err("Document changed during merge".into());
        }
        if changes.is_empty() {
            return Ok(());
        }
        let was_current = self.tracked.as_ref().is_some_and(|s| s.current(doc));
        let (changes, parts) = doc.replace_raw_lines(changes)?;
        self.snippet_cancel();
        let mut detail = edit_view::Detail::new(parts);
        let transaction = Transaction::Lines {
            changes,
            head: self.head,
            anchor: self.anchor,
        };
        let tracked = self.tracked.take().filter(|_| was_current);
        self.tracked = tracked.as_ref().map(|s| {
            let mut state = s.map(detail.operations());
            state.revision = doc.revision;
            state
        });
        detail.reverse(self.relay.as_deref_mut(), &transaction);
        let inverse = History {
            sequence: 0,
            link: None,
            tracked,
            transaction,
            detail,
            secondary: std::mem::take(&mut self.secondary),
            whole_word: std::mem::take(&mut self.whole_word),
            upstream: self.upstream,
        };
        self.restore_positions(doc, 0, 0);
        self.remember(inverse);
        Ok(())
    }

    fn remember(&mut self, inverse: History) {
        self.redo.clear();
        self.push_undo(inverse);
    }

    fn stamp_history(&mut self, entry: &mut History) {
        self.history_clock += 1;
        entry.sequence = self.history_clock;
    }

    fn push_undo(&mut self, mut inverse: History) {
        self.stamp_history(&mut inverse);
        self.undo_bytes += inverse.bytes();
        self.undo.push_back(inverse);
        self.trim_undo();
    }

    fn trim_undo(&mut self) {
        // Limit both tiny keystrokes and repeated large paste operations.
        while self.undo.len() > 1 && (self.undo.len() > 1024 || self.undo_bytes > 32 * 1024 * 1024)
        {
            self.undo_bytes -= self.undo.pop_front().unwrap().bytes();
        }
    }

    pub(crate) fn isolate_ai_edit_sessions(&mut self) {
        self.cancel_linked();
        self.snippet_cancel();
    }

    pub(crate) fn apply_single_inline_hunk(
        &mut self,
        doc: &mut Document,
        hunk: crate::ghost::InlineDiffHunk,
    ) {
        self.isolate_ai_edit_sessions();
        let caret = hunk.range.start + hunk.replacement.len();
        self.replace_and_select(doc, hunk.range, hunk.replacement, caret..caret);
    }

    pub(crate) fn apply_batch_inline_hunks(
        &mut self,
        doc: &mut Document,
        hunks: &[crate::ghost::InlineDiffHunk],
    ) {
        self.isolate_ai_edit_sessions();
        let first = hunks.first().unwrap().range.start;
        let last = hunks.last().unwrap().range.end;
        let mut insert = String::new();
        let mut parts = Vec::with_capacity(hunks.len());
        let mut cursor = first;
        for hunk in hunks {
            insert.push_str(&doc.text[cursor..hunk.range.start]);
            insert.push_str(&hunk.replacement);
            parts.push((hunk.range.start, hunk.range.end, first + insert.len()));
            cursor = hunk.range.end;
        }
        let caret = first + insert.len();
        self.commit_parts(
            doc,
            Patch {
                range: first..last,
                insert,
                head: caret,
                anchor: caret,
            },
            Vec::new(),
            parts,
        );
    }

    fn replace(&mut self, doc: &mut Document, range: Range<usize>, insert: String) {
        let head = range.start + insert.len();
        self.replace_and_select(doc, range, insert, head..head);
    }

    /// Commit one normalized replacement, then select UTF-8 bytes in the result.
    /// The history entry retains the selection from before this transaction.
    pub fn replace_and_select(
        &mut self,
        doc: &mut Document,
        range: Range<usize>,
        insert: String,
        selection: Range<usize>,
    ) {
        self.commit(
            doc,
            Patch {
                range,
                insert,
                head: selection.end,
                anchor: selection.start,
            },
        );
    }

    /// Apply a validated, LF-normalized workspace snapshot. A matching file
    /// undo/redo consumes its local history entry rather than inserting a
    /// second edit in the opposite direction. Never consume unrelated edits.
    pub fn replace_workspace_text(&mut self, doc: &mut Document, target: &str, undo: bool) {
        if doc.text != target
            && self
                .pending_history(!undo)
                .is_some_and(|entry| entry.link.is_none() && entry.restores_workspace(target))
        {
            self.replay_workspace_text(doc, undo);
        } else {
            self.write_workspace_text(doc, target, None);
        }
    }

    fn replay_workspace_text(&mut self, doc: &mut Document, undo: bool) {
        if self.has_inlays(doc) {
            self.clear_injections(doc);
        }
        if undo {
            self.undo(doc);
        } else {
            self.redo(doc);
        }
    }

    fn write_workspace_text(
        &mut self,
        doc: &mut Document,
        target: &str,
        link: Option<HistoryLink>,
    ) {
        self.cancel_linked();
        self.snippet_cancel();
        if doc.text == target {
            return;
        }
        if self.has_inlays(doc) {
            self.clear_injections(doc);
        }
        let span @ (start, end, inserted_end) = doc.workspace_span(target);
        let map = |byte: usize| {
            if byte < start {
                byte
            } else {
                inserted_end + byte.saturating_sub(end)
            }
        };
        let history = History {
            sequence: 0,
            link,
            transaction: Transaction::Lines {
                changes: doc.workspace_lines(target, span),
                head: map(self.head),
                anchor: map(self.anchor),
            },
            detail: edit_view::Detail::new(vec![span]),
            tracked: None,
            secondary: Vec::new(),
            whole_word: false,
            upstream: false,
        };
        let inverse = self.apply(doc, history);
        self.remember(inverse);
    }

    pub fn insert(&mut self, doc: &mut Document, s: &str) {
        if self.snippet.is_some() && !self.folds.current(doc) {
            self.resync(doc);
        }
        if self.secondary.is_empty() {
            self.replace(doc, self.range(), normalized(s));
        } else {
            let text = normalized(s);
            self.edit_each(doc, |_, c| Patch::replacement(c.range(), text.clone()));
        }
    }

    pub fn backspace(&mut self, doc: &mut Document) {
        if self.snippet.is_some() && !self.folds.current(doc) {
            self.resync(doc);
        }
        if !self.secondary.is_empty() {
            return self.delete_many(doc, true);
        }
        let mut range = self.range();
        if range.is_empty() {
            if commands::empty_pair(doc, range.start) {
                self.replace(doc, range.start - 1..range.end + 1, String::new());
                return;
            }
            range.start = prev(&doc.text, range.start);
            if self.reveal_before_delete(doc, range.start) {
                return;
            }
        }
        self.replace(doc, range, String::new());
    }

    pub fn delete(&mut self, doc: &mut Document) {
        if self.snippet.is_some() && !self.folds.current(doc) {
            self.resync(doc);
        }
        if !self.secondary.is_empty() {
            return self.delete_many(doc, false);
        }
        let mut range = self.range();
        if range.is_empty() {
            if commands::empty_pair(doc, range.start) {
                self.replace(doc, range.start - 1..range.end + 1, String::new());
                return;
            }
            range.end = next(&doc.text, range.end);
            if self.reveal_before_delete(doc, range.end) {
                return;
            }
        }
        self.replace(doc, range, String::new());
    }

    pub fn undo(&mut self, doc: &mut Document) {
        if self.path_barrier(false) {
            return;
        }
        self.cancel_linked();
        self.snippet_cancel();
        if let Some(edit) = self.undo.pop_back() {
            self.undo_bytes -= edit.bytes();
            let mut inverse = self.apply(doc, edit);
            self.stamp_history(&mut inverse);
            self.redo.push(inverse);
        }
    }

    pub fn redo(&mut self, doc: &mut Document) {
        if self.path_barrier(true) {
            return;
        }
        self.cancel_linked();
        self.snippet_cancel();
        if let Some(edit) = self.redo.pop() {
            let inverse = self.apply(doc, edit);
            self.push_undo(inverse);
        }
    }

    pub fn find(&mut self, doc: &Document, query: &str, backward: bool) -> bool {
        if query.is_empty() {
            return false;
        }
        let range = self.range();
        let text = &doc.text;
        let hit = if backward {
            text[..range.start]
                .rfind(query)
                .or_else(|| text.rfind(query))
        } else {
            text[range.end..]
                .find(query)
                .map(|i| i + range.end)
                .or_else(|| text.find(query))
        };
        let Some(start) = hit else {
            return false;
        };
        self.set_head(start, false);
        self.set_head(start + query.len(), true);
        self.resync(doc);
        true
    }

    pub fn replace_all(&mut self, doc: &mut Document, query: &str, replacement: &str) -> usize {
        if query.is_empty() {
            return 0;
        }
        let replacement = normalized(replacement);
        let mut hits = doc.text.match_indices(query);
        let Some((start, _)) = hits.next() else {
            return 0;
        };
        let mut insert = replacement.clone();
        let mut end = start + query.len();
        let mut count = 1;
        let mut parts = Vec::new();
        for (i, _) in hits {
            if count == 1 {
                parts.push((start, end, start + insert.len()));
            }
            insert.push_str(&doc.text[end..i]);
            insert.push_str(&replacement);
            end = i + query.len();
            parts.push((i, end, start + insert.len()));
            count += 1;
        }
        self.commit_parts(doc, Patch::replacement(start..end, insert), vec![], parts);
        count
    }
}

#[cfg(test)]
mod tests {
    use super::{Editor, Motion::*};
    use crate::model::{Document, Tabs};

    fn fixture(raw: &str) -> (Editor, Document) {
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), raw.into());
        (Editor::default(), tabs.docs.pop().unwrap())
    }

    #[test]
    fn merge_ranges_preserve_line_endings_and_breakpoint_shifts_in_one_undo() {
        let before = "\u{feff}a\r\nold\n1\r\nb\nold\n2\r\nz";
        let (mut ed, mut doc) = fixture(before);
        ed.jump(&doc, 4, 1, false);
        let first = before.find("old").unwrap();
        let last = before.rfind("old").unwrap();
        let edits = vec![
            (first..first + 7, "甲\r\n".to_owned()),
            (last..last + 7, "".to_owned()),
        ];
        assert!(ed.replace_disk_lines(&mut doc, 1, edits.clone()).is_err());
        assert!(
            ed.replace_disk_lines(
                &mut doc,
                0,
                vec![edits[0].clone(), (last..last + 1, "".into())]
            )
            .is_err()
        );
        assert_eq!(doc.disk_text(), before);
        ed.replace_disk_lines(&mut doc, 0, edits).unwrap();
        let after = "\u{feff}a\r\n甲\r\nb\nz";
        assert_eq!(doc.disk_text(), after);
        assert_eq!(doc.take_line_edits(), [(5, 2, 0), (2, 2, 1)]);
        ed.undo(&mut doc);
        assert_eq!(doc.disk_text(), before);
        assert!(!doc.dirty());
        assert_eq!(ed.cursor(&doc), (4, 1));
        assert_eq!(doc.take_line_edits(), [(2, 1, 2), (5, 0, 2)]);
        ed.redo(&mut doc);
        assert_eq!(doc.disk_text(), after);
    }

    #[test]
    fn movement_and_deletion_preserve_clusters() {
        let (mut e, mut doc) = fixture("a\u{301}👩‍💻字");
        e.move_cursor(&doc, Right, false, 10);
        assert_eq!(e.cursor(&doc), (1, 3));
        e.move_cursor(&doc, Right, true, 10);
        assert_eq!(e.selected(&doc), "👩‍💻");
        e.move_cursor(&doc, Left, false, 10);
        e.delete(&mut doc);
        assert_eq!(doc.text, "a\u{301}字");
        e.backspace(&mut doc);
        assert_eq!(doc.text, "字");
        e.undo(&mut doc);
        e.undo(&mut doc);
        assert_eq!(doc.text, "a\u{301}👩‍💻字");
        assert!(!doc.dirty());
    }

    #[test]
    fn jump_uses_utf16_and_vertical_moves_preserve_cells() {
        let (mut e, doc) = fixture("a🐱\nx\n甲乙\n\ty\n");
        e.jump(&doc, 1, 3, false);
        assert_eq!(e.cursor(&doc), (1, 2));
        e.jump(&doc, 3, 3, false);
        e.move_cursor(&doc, Up, false, 5);
        assert_eq!(e.cursor(&doc), (2, 2));
        e.move_cursor(&doc, PageDown, false, 2);
        assert_eq!(e.cursor(&doc), (4, 2));
        e.move_cursor(&doc, PageUp, false, 1);
        assert_eq!(e.cursor(&doc), (3, 3));
        e.move_cursor(&doc, Down, false, 1);
        e.move_cursor(&doc, End, false, 1);
        assert_eq!(e.cursor(&doc), (4, 3));
        e.jump(&doc, 100, 100, false);
        assert_eq!(e.cursor(&doc), (5, 1));
    }

    #[test]
    fn word_and_line_motions_and_selection() {
        let (mut e, doc) = fixture("  hello_world  xyz\nend");
        e.move_cursor(&doc, Home, false, 1);
        assert_eq!(e.head, 2);
        e.move_cursor(&doc, WordRight, true, 1);
        assert_eq!(e.selected(&doc), "hello_world");
        e.move_cursor(&doc, End, false, 1);
        e.move_cursor(&doc, WordLeft, true, 1);
        assert_eq!(e.selected(&doc), "xyz");
        e.move_cursor(&doc, Finish, false, 1);
        e.move_cursor(&doc, Start, true, 1);
        assert_eq!(e.selected(&doc), doc.text);
    }

    #[test]
    fn multiline_indent_excludes_the_next_line_and_undo_restores_selection() {
        let (mut e, mut doc) = fixture("a\r\nb\r\nc");
        e.jump(&doc, 3, 1, true);
        e.indent(&mut doc, false);
        assert_eq!(doc.disk_text(), "    a\r\n    b\r\nc");
        e.indent(&mut doc, true);
        assert_eq!(doc.text, "a\nb\nc");
        e.undo(&mut doc);
        e.undo(&mut doc);
        assert_eq!(e.selected(&doc), "a\nb\n");
        e.insert(&mut doc, "    {");
        e.newline(&mut doc);
        assert_eq!(doc.disk_text(), "    {\r\n        c");
        e.indent(&mut doc, true);
        assert_eq!(e.cursor(&doc), (2, 5));
    }

    #[test]
    fn find_wraps_and_replace_all_is_one_step() {
        let (mut e, mut doc) = fixture("猫\r\n猫🐈猫");
        assert!(!e.find(&doc, "", false));
        assert!(e.find(&doc, "猫", true));
        assert_eq!(e.selected(&doc), "猫");
        assert_eq!(e.cursor(&doc), (2, 5));
        assert!(e.find(&doc, "猫", false));
        assert_eq!(e.cursor(&doc), (1, 2));
        assert_eq!(e.replace_all(&mut doc, "猫", "abc"), 3);
        assert_eq!(doc.disk_text(), "abc\r\nabc🐈abc");
        e.undo(&mut doc);
        assert!(!doc.dirty());
        assert_eq!(e.selected(&doc), "猫");
        e.redo(&mut doc);
        assert_eq!(doc.text, "abc\nabc🐈abc");
        e.undo(&mut doc);
        e.select_all(&doc);
        e.insert(&mut doc, "new\r\ntext");
        e.redo(&mut doc);
        assert_eq!(doc.text, "new\ntext");
    }

    #[test]
    fn standalone_document_and_editor_clone_preserve_history_folds_and_syntax() {
        let mut doc = Document::open(
            1,
            "demo.rs",
            "\u{feff}/* 头\r\n🦀 */\r\nfn main() {\r\n    let x = 1;\r\n}",
        );
        let mut ed = Editor::default();
        assert_eq!(doc.language, "Rust");
        assert!(doc.has_bom());
        assert!(ed.fold_at(&doc, 2, "fold"));
        assert!(ed.folds().hidden(3));

        ed.set_selection_utf16(&doc, 5, 7).unwrap();
        assert_eq!(ed.selected(&doc), "🦀");
        ed.replace_utf16(&mut doc, 5..7, "😃").unwrap();
        assert_eq!(ed.selection_utf16(&doc), (7, 7));
        assert!(doc.dirty());
        doc.mark_saved(None);
        assert!(!doc.dirty());

        let (mut cloned_ed, mut cloned_doc) = (ed.clone(), doc.clone());
        // Mutate the original independently of the clone.
        ed.replace_utf16(&mut doc, 5..7, "🚀").unwrap();
        let fn_offset = doc.text.find("fn main").unwrap();
        assert_eq!(doc.line_syntax(fn_offset).tokens[0].1, "tok-keyword");

        // The clone retains its own undo stack, saved baseline and closed fold.
        cloned_ed.resync(&cloned_doc);
        assert!(cloned_ed.folds().hidden(3));
        cloned_ed.undo(&mut cloned_doc);
        assert!(cloned_doc.dirty());
        assert_eq!(cloned_ed.selection_utf16(&cloned_doc), (5, 7));
        assert!(cloned_doc.disk_text().contains("🦀"));
        cloned_ed.redo(&mut cloned_doc);
        assert!(!cloned_doc.dirty());
        assert!(cloned_doc.disk_text().contains("😃"));
    }

    #[test]
    fn utf16_conversion_and_replacement_reject_surrogate_splits_and_bad_ranges() {
        let mut doc = Document::untitled(7, "a🦀b");
        let mut ed = Editor::default();
        assert_eq!(doc.utf16_offset(0).unwrap(), 0);
        assert_eq!(doc.utf16_offset(1).unwrap(), 1);
        assert_eq!(doc.utf16_offset(5).unwrap(), 3);
        assert!(doc.utf16_offset(2).is_err());
        assert!(doc.utf16_offset(99).is_err());
        assert!(doc.byte_offset_from_utf16(2).is_err());
        assert!(ed.set_selection_utf16(&doc, 0, 2).is_err());
        assert!(ed.replace_utf16(&mut doc, 1..2, "x").is_err());
        let reversed = std::ops::Range { start: 3, end: 1 };
        assert!(ed.replace_utf16(&mut doc, reversed, "x").is_err());
        assert_eq!(doc.text, "a🦀b");
    }

    #[test]
    fn configurable_indent_options_control_spaces_tabs_and_pane_swaps() {
        use super::IndentOptions;
        let mut doc = Document::open(2, "app.py", "if ok:\n  body");
        let mut ed = Editor::default();
        ed.set_indent_options(IndentOptions::new(2, true));
        assert_eq!(ed.indent_options(), IndentOptions::new(2, true));
        ed.set_head(6, false);
        ed.newline(&mut doc);
        assert_eq!(doc.text, "if ok:\n  \n  body");
        ed.select_all(&doc);
        ed.indent(&mut doc, false);
        assert_eq!(doc.text, "  if ok:\n    \n    body");
        ed.indent(&mut doc, true);
        assert_eq!(doc.text, "if ok:\n  \n  body");

        let mut other = Editor::default();
        other.set_indent_options(IndentOptions::new(0, false));
        assert_eq!(other.indent_options(), IndentOptions::new(1, false));
        ed.swap_view(&mut other);
        assert_eq!(ed.indent_options(), IndentOptions::new(1, false));
        ed.set_head(0, false);
        ed.indent(&mut doc, false);
        assert!(doc.text.starts_with("\tif ok:"));
    }
}
