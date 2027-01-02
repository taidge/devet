//! A projection of unfolded lines into soft-wrapped screen rows. Offsets in
//! the index are relative to a physical line. Only lines with continuations
//! have an entry; blocks bound the work of shifting rows after ordinary edits.
use super::*;
#[path = "inlays.rs"]
mod inlays;
#[path = "lens.rs"]
mod lens;
pub(super) use inlays::Injections;
pub use inlays::{Inlay, InlayPiece};
pub(super) use lens::Lenses;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRow {
    /// Zero-based physical line number.
    pub line: usize,
    /// Absolute UTF-8 byte range. Excludes the line terminator.
    pub start: usize,
    pub end: usize,
    /// Virtual screen cells before the first grapheme.
    pub indent: usize,
    pub first: bool,
    pub last: bool,
}

const BLOCK: usize = 256;

#[derive(Default)]
struct Block {
    first: usize,
    lines: Vec<WrappedLine>,
}

struct WrappedLine {
    // Both ordinals are relative to this block.
    visible: usize,
    row: usize,
    indent: usize,
    // Start byte of each continuation relative to the physical line start.
    cuts: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Text,
    Before,
    After,
    Ideograph,
}

fn class(c: char) -> Class {
    match c {
        '(' | '[' | '{' | '+' | '“' | '‘' | '（' | '【' | '「' | '『' | '《' | '〈' | '〔'
        | '［' | '｛' | '｢' | '£' | '¥' | '＄' | '￡' | '￥' | '＋' => Class::Before,
        ' '
        | '\t'
        | ')'
        | ']'
        | '}'
        | '?'
        | '|'
        | '/'
        | '&'
        | '.'
        | ','
        | ';'
        | '”'
        | '’'
        | '，'
        | '。'
        | '、'
        | '；'
        | '：'
        | '？'
        | '！'
        | '）'
        | '】'
        | '」'
        | '』'
        | '》'
        | '〉'
        | '〕'
        | '］'
        | '｝'
        | '｣'
        | '¢'
        | '°'
        | '′'
        | '″'
        | '‰'
        | '℃'
        | '｡'
        | '､'
        | '￠'
        | '．'
        | '％'
        | '･'
        | '々'
        | '〻'
        | '\u{31f0}'..='\u{31ff}'
        | '\u{ff67}'..='\u{ff70}' => Class::After,
        '\u{3040}'..='\u{30ff}'
        | '\u{3400}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7af}'
        | '\u{20000}'..='\u{323af}' => Class::Ideograph,
        _ => Class::Text,
    }
}

fn boundary(previous: Class, current: Class, keep_all: bool) -> bool {
    use Class::*;
    (previous == After || (!keep_all && previous == Ideograph)) && current != After
        || previous != Before && (current == Before || (!keep_all && current == Ideograph))
}

// A literal \n after some text forces a break only when the last backslash
// is not itself escaped. Each run of backslashes is scanned at most once.
fn escaped_feed(prefix: &[u8]) -> bool {
    let Some(before) = prefix.strip_suffix(b"n") else {
        return false;
    };
    let count = before.iter().rev().take_while(|&&b| b == b'\\').count();
    count < before.len() && count % 2 == 1
}

fn continuation_indent(
    text: &str,
    cols: usize,
    hints: &[Inlay],
    mode: WrapIndent,
    tab_width: usize,
) -> usize {
    let tabs = match mode {
        WrapIndent::None => return 0,
        WrapIndent::Same => 0,
        WrapIndent::Indent => 1,
        WrapIndent::DeepIndent => 2,
    };
    let body = text.trim_start_matches([' ', '\t']);
    if body.is_empty() {
        return 0;
    }
    let tab_width = tab_width.max(1);
    // Source tabs have the same fixed width as the grid. Additional indent
    // levels advance to the next tab stop, including from a partial indent.
    let mut indent = text[..text.len() - body.len()]
        .bytes()
        .map(|c| if c == b'\t' { tab_width } else { 1 })
        .sum::<usize>();
    for _ in 0..tabs {
        indent += tab_width - indent % tab_width;
    }
    let reserve = hints.iter().map(Inlay::cells).max().map_or(2, |n| n + 4);
    if indent.saturating_add(reserve) <= cols {
        indent
    } else {
        0
    }
}

fn wrap_line(
    text: &str,
    cols: usize,
    rules: WrapRules,
    tab_width: usize,
    visible: usize,
    offset: usize,
    hints: &[Inlay],
) -> Option<WrappedLine> {
    let tab_width = tab_width.max(1);
    // Non-tab graphemes cannot take more cells than their UTF-8 byte length.
    if hints.is_empty()
        && text.len() <= cols
        && !text.contains('\t')
        && (!rules.escaped || !text.contains("\\n"))
    {
        return None;
    }
    let indent = continuation_indent(text, cols, hints, rules.indent, tab_width);
    let mut cuts = vec![];
    let mut previous = Class::Text;
    let mut used = 0usize;
    let mut start = 0;
    let mut limit = cols;
    let mut candidate = None;
    // One pass, including a single long word. A saved break also records
    // its cell column so carrying text to the next row needs no rescanning.
    let mut labels = hints.iter().peekable();
    let mut push = |byte: usize, ch: char, len: usize, mut cells: usize| {
        if let Some(h) = labels.next_if(|h| h.byte == offset + byte) {
            cells += h.cells();
        }
        if let Some(h) = labels
            .peek()
            .filter(|h| h.byte == offset + text.len() && byte + len == text.len())
        {
            cells += h.cells();
        }
        let current = class(ch);
        let forced = rules.escaped && escaped_feed(&text.as_bytes()[..byte]);
        if byte > start && (forced || (ch != ' ' && boundary(previous, current, rules.keep_all))) {
            candidate = Some((byte, used));
        }
        if (forced || used + cells > limit) && byte > start {
            limit = cols - indent;
            let (cut, previous_used) = candidate
                .take()
                .filter(|(_, col)| used + cells - *col <= limit)
                .unwrap_or((byte, used));
            cuts.push(cut);
            start = cut;
            used -= previous_used;
        }
        used += cells;
        previous = current;
    };
    if text.is_ascii() {
        for (byte, c) in text.bytes().enumerate() {
            push(
                byte,
                char::from(c),
                1,
                if c == b'\t' { tab_width } else { 1 },
            );
        }
    } else {
        for (byte, g) in text.grapheme_indices(true) {
            push(
                byte,
                g.chars().next().unwrap(),
                g.len(),
                width_with_tab(g, tab_width),
            );
        }
    }
    (!cuts.is_empty()).then_some(WrappedLine {
        visible,
        row: 0,
        indent,
        cuts,
    })
}

fn bounds(doc: &Document, folds: &Folds, line: usize) -> (usize, usize) {
    let start = folds.start(line).unwrap();
    let end = folds.start(line + 1).map_or(doc.text.len(), |b| b - 1);
    (start, end)
}

pub(super) struct Projection {
    cols: usize,
    rules: WrapRules,
    pub(super) tab_width: usize,
    generation: u64,
    count: usize,
    blocks: Vec<Block>,
}

impl Projection {
    fn new(
        doc: &Document,
        folds: &Folds,
        cols: usize,
        rules: WrapRules,
        tab_width: usize,
        hints: &[Inlay],
    ) -> Self {
        let count = folds.visible(doc.line_count());
        let mut blocks = Vec::with_capacity(count.div_ceil(BLOCK));
        let mut extra = 0;
        for first in (0..count).step_by(BLOCK) {
            let mut block = Block {
                first: first + extra,
                ..Default::default()
            };
            for index in first..(first + BLOCK).min(count) {
                let (start, end) = bounds(doc, folds, folds.physical(index));
                if let Some(mut entry) = wrap_line(
                    &doc.text[start..end],
                    cols,
                    rules,
                    tab_width,
                    index - first,
                    start,
                    inlays::between(hints, start, end),
                ) {
                    entry.row = index + extra - block.first;
                    extra += entry.cuts.len();
                    block.lines.push(entry);
                }
            }
            blocks.push(block);
        }
        Self {
            cols,
            rules,
            tab_width,
            generation: folds.generation,
            count: count + extra,
            blocks,
        }
    }

    pub(super) fn update_line(
        &mut self,
        doc: &Document,
        folds: &Folds,
        line: usize,
        hints: &[Inlay],
    ) {
        if self.generation != folds.generation || folds.hidden(line) {
            return;
        }
        let visible = folds.visible(line);
        let number = visible / BLOCK;
        let local = visible % BLOCK;
        let block = &mut self.blocks[number];
        let (start, end) = bounds(doc, folds, line);
        let replacement = wrap_line(
            &doc.text[start..end],
            self.cols,
            self.rules,
            self.tab_width,
            local,
            start,
            inlays::between(hints, start, end),
        );
        let i = block.lines.partition_point(|e| e.visible < local);
        let exists = block.lines.get(i).is_some_and(|e| e.visible == local);
        if !exists && replacement.is_none() {
            return;
        }
        let before = if exists { block.lines[i].cuts.len() } else { 0 };
        let after = replacement.as_ref().map_or(0, |e| e.cuts.len());
        let mut extra = if i == 0 {
            0
        } else {
            let e = &block.lines[i - 1];
            e.row - e.visible + e.cuts.len()
        };
        block.lines.splice(i..i + usize::from(exists), replacement);
        for entry in &mut block.lines[i..] {
            entry.row = entry.visible + extra;
            extra += entry.cuts.len();
        }
        if before != after {
            self.count = self.count - before + after;
            for later in &mut self.blocks[number + 1..] {
                later.first = later.first - before + after;
            }
        }
    }

    // Map a screen row to its visible logical line, continuation start and
    // optional next cut. The physical line's end is supplied by Folds.
    fn lookup(&self, row: usize) -> (usize, usize, Option<usize>, usize) {
        let number = self.blocks.partition_point(|b| b.first <= row) - 1;
        let block = &self.blocks[number];
        let local = row - block.first;
        let i = block.lines.partition_point(|e| e.row <= local);
        let mut visible = number * BLOCK + local;
        if i != 0 {
            let entry = &block.lines[i - 1];
            let segment = local - entry.row;
            if segment <= entry.cuts.len() {
                let (start, indent) = if segment == 0 {
                    (0, 0)
                } else {
                    (entry.cuts[segment - 1], entry.indent)
                };
                return (
                    number * BLOCK + entry.visible,
                    start,
                    entry.cuts.get(segment).copied(),
                    indent,
                );
            }
            visible -= entry.row - entry.visible + entry.cuts.len();
        }
        (visible, 0, None, 0)
    }

    fn row(&self, visible: usize, byte: usize, upstream: bool) -> usize {
        let block = &self.blocks[visible / BLOCK];
        let local = visible % BLOCK;
        let i = block.lines.partition_point(|e| e.visible <= local);
        if i == 0 {
            return block.first + local;
        }
        let entry = &block.lines[i - 1];
        if entry.visible == local {
            block.first
                + entry.row
                + entry
                    .cuts
                    .partition_point(|&cut| cut < byte || (!upstream && cut == byte))
        } else {
            block.first + entry.row + (local - entry.visible) + entry.cuts.len()
        }
    }

    pub(super) fn anchor(&self, folds: &Folds, top: usize) -> (usize, usize) {
        let (visible, start, ..) = self.lookup(top.min(self.count - 1));
        (folds.physical(visible), start)
    }
}

pub(super) struct Anchor {
    physical: usize,
    byte: usize,
    lens: bool,
    zone: Option<ZoneRow>,
    at_start: bool,
}

impl Editor {
    /// Convenience for a view that follows the viewport with default rules.
    pub fn set_wrap(&mut self, doc: &Document, cols: Option<usize>) {
        self.configure_wrap(doc, cols, WrapRules::default());
    }

    pub fn wrap_rules(&self) -> WrapRules {
        self.wrap_rules
    }

    pub fn wrap_override(&self) -> Option<bool> {
        self.wrap_override
    }

    pub fn set_wrap_override(&mut self, value: Option<bool>) {
        self.wrap_override = value;
    }

    /// Apply a resolved column count (already excluding the indicator).
    /// None disables wrapping even if a viewport is measured later.
    pub fn configure_wrap(&mut self, doc: &Document, cols: Option<usize>, rules: WrapRules) {
        let cols = cols.map(|n| n.max(1));
        let tab_width = self.indent_options.width();
        self.resync(doc);
        self.wrap_rules = rules;
        if self.wrap.as_ref().map(|w| w.cols) == cols
            && self.wrap.as_ref().is_none_or(|w| {
                w.rules.break_key() == rules.break_key() && w.tab_width == tab_width
            })
        {
            if let Some(wrap) = &mut self.wrap {
                wrap.rules = rules;
                if !rules.fixed {
                    self.left = 0;
                }
            }
            return;
        }
        let anchor = self.view_anchor();
        self.wrap = cols.map(|width| {
            Box::new(Projection::new(
                doc,
                &self.folds,
                width,
                rules,
                tab_width,
                self.injections.current(doc),
            ))
        });
        self.desired_column = None;
        self.upstream = false;
        for c in &mut self.secondary {
            c.desired_column = None;
            c.upstream = false;
        }
        self.restore_wrap(doc, anchor);
        self.resize_inlays(doc);
    }

    /// A viewport measurement includes the optional indicator cell. Preserve
    /// the original bound when growing again after a temporary narrow split.
    pub fn resize_wrap(&mut self, doc: &Document, viewport: usize) {
        let rules = self.wrap_rules;
        let Some(wrap) = &self.wrap else {
            self.resync(doc);
            return;
        };
        let available = viewport.saturating_sub(usize::from(rules.indicator)).max(1);
        let width = if rules.fixed {
            wrap.cols
        } else {
            available.min(rules.bounded.unwrap_or(usize::MAX)).max(1)
        };
        self.configure_wrap(doc, Some(width), rules);
        if rules.fixed {
            self.left = self.left.min(width.saturating_sub(available));
        }
    }

    pub fn wrapping(&self) -> bool {
        self.wrap.is_some()
    }

    /// Combine this with the document revision when caching screen geometry.
    pub fn layout_key(&self) -> (usize, u64) {
        (
            self.wrap.as_ref().map_or(0, |w| w.cols),
            self.folds.generation
                ^ self.injections.serial.rotate_left(32)
                ^ self.lens_serial().rotate_left(16)
                ^ self.zone_serial().rotate_left(48)
                ^ (self.indent_options.width() as u64).rotate_left(24)
                ^ self.wrap.as_ref().map_or(0, |w| w.rules.layout_bits()),
        )
    }

    pub(super) fn view_anchor(&self) -> Anchor {
        let (row, lens, zone) = self.top_source();
        let (physical, byte) = match &self.wrap {
            Some(w) => w.anchor(&self.folds, row),
            None => (self.folds.physical(row), 0),
        };
        Anchor {
            physical,
            byte,
            lens,
            zone,
            at_start: self.top == 0,
        }
    }

    pub(super) fn restore_wrap(&mut self, doc: &Document, anchor: Anchor) {
        let Anchor {
            physical,
            byte,
            lens,
            zone,
            at_start,
        } = anchor;
        let physical = physical.min(doc.line_count() - 1);
        let visible = self.folds.visible(physical);
        let tab_width = self.indent_options.width();
        let row = if let Some(wrap) = self.wrap.as_mut() {
            if wrap.generation != self.folds.generation || wrap.tab_width != tab_width {
                **wrap = Projection::new(
                    doc,
                    &self.folds,
                    wrap.cols,
                    wrap.rules,
                    tab_width,
                    self.injections.current(doc),
                );
            }
            if !wrap.rules.fixed {
                self.left = 0;
            }
            wrap.row(
                visible,
                if self.folds.hidden(physical) { 0 } else { byte },
                false,
            )
        } else {
            visible
        };
        self.sync_lenses(doc);
        self.sync_view_zones(doc);
        let display = self.display_row(doc, row);
        self.top = if at_start {
            0
        } else if let Some(zone) = zone
            && let Some(rows) = self.zone_rows(doc, zone.id)
        {
            rows.start + zone.offset.min(rows.len() - 1)
        } else if lens && display > 0 && self.lens_line(doc, display - 1) == Some(physical) {
            display - 1
        } else {
            display
        };
    }

    pub(super) fn reveal_before_delete(&mut self, doc: &Document, byte: usize) -> bool {
        if !self.folds.current(doc) {
            return false;
        }
        let line = self.folds.line_of(byte);
        if !self.folds.hidden(line) {
            return false;
        }
        let anchor = self.view_anchor();
        self.folds.reveal(line);
        self.restore_wrap(doc, anchor);
        true
    }

    // The viewport normally calls set_wrap or resync once before reading.
    // A fresh editor or a stale split must never index old byte boundaries.
    fn with_projection<R>(
        &self,
        doc: &Document,
        read: impl FnOnce(&Folds, Option<&Projection>) -> R,
    ) -> R {
        let tab_width = self.indent_options.width();
        if self.folds.current(doc) {
            if self.wrap.as_ref().is_none_or(|w| w.tab_width == tab_width) {
                return read(&self.folds, self.wrap.as_deref());
            }
            let projection = self.wrap.as_ref().map(|w| {
                Projection::new(
                    doc,
                    &self.folds,
                    w.cols,
                    w.rules,
                    tab_width,
                    self.injections.current(doc),
                )
            });
            return read(&self.folds, projection.as_ref());
        }
        let mut folds = Folds::default();
        folds.sync(doc);
        let projection = self.wrap.as_ref().map(|w| {
            Projection::new(
                doc,
                &folds,
                w.cols,
                w.rules,
                tab_width,
                self.injections.current(doc),
            )
        });
        read(&folds, projection.as_ref())
    }

    pub fn row_count(&self, doc: &Document) -> usize {
        let count = if self.wrapping() {
            self.with_projection(doc, |_, w| w.unwrap().count)
        } else if self.folds.current(doc) {
            self.folds.visible(doc.line_count())
        } else {
            doc.line_count()
        };
        count + self.lens_count(doc) + self.zone_count(doc)
    }

    pub fn screen_row(&self, doc: &Document, row: usize) -> Option<ScreenRow> {
        let row = self.source_row(doc, row);
        self.with_projection(doc, |folds, w| {
            let (visible, start, end, indent) = if let Some(w) = w {
                if row >= w.count {
                    return None;
                }
                w.lookup(row)
            } else {
                if row >= folds.visible(doc.line_count()) {
                    return None;
                }
                (row, 0, None, 0)
            };
            let line = folds.physical(visible);
            let (base, limit) = bounds(doc, folds, line);
            Some(ScreenRow {
                line,
                start: base + start,
                end: end.map_or(limit, |at| base + at),
                indent,
                first: start == 0,
                last: end.is_none(),
            })
        })
    }

    /// The same byte is both the end of a soft row and the start of the
    /// next one. Prefer the next row except for an explicit upstream caret.
    pub fn row_at(&self, doc: &Document, byte: usize) -> usize {
        let upstream = self.wrapping()
            && if byte == self.head {
                self.upstream
            } else {
                self.secondary
                    .binary_search_by_key(&byte, |c| c.head)
                    .is_ok_and(|i| self.secondary[i].upstream)
            };
        self.row_for(doc, byte, upstream)
    }

    fn row_for(&self, doc: &Document, byte: usize, upstream: bool) -> usize {
        let source = self.with_projection(doc, |folds, w| {
            let line = folds.line_of(byte);
            let visible = folds.visible(line);
            if let Some(w) = w {
                let offset = if folds.physical(visible) != line {
                    usize::MAX
                } else {
                    byte - folds.start(line).unwrap()
                };
                w.row(visible, offset, upstream)
            } else {
                visible
            }
        });
        self.display_row(doc, source)
    }

    /// Mouse hit tests can preserve the upstream side of a soft break.
    pub fn set_head_on_row(&mut self, doc: &Document, byte: usize, row: usize, extend: bool) {
        self.set_head(byte, extend);
        self.upstream = self.wrapping()
            && self
                .screen_row(doc, row)
                .is_some_and(|s| !s.last && s.end == byte);
    }

    pub(super) fn wrapped_motion(
        &self,
        doc: &Document,
        cursor: Cursor,
        m: Motion,
        rows: usize,
    ) -> (usize, Option<usize>, bool) {
        use Motion::*;
        let head = cursor.head;
        let current = self.row_for(doc, head, cursor.upstream);
        let here = self.screen_row(doc, current).unwrap();
        let text = &doc.text;
        if matches!(m, Home) {
            let line = &text[here.start..here.end];
            let first = here.end - line.trim_start_matches([' ', '\t']).len();
            let pos = if !here.first || head == first || first == here.end && !here.last {
                here.start
            } else {
                first
            };
            return (pos, None, false);
        }
        if matches!(m, End) {
            return (here.end, None, !here.last);
        }
        let column = cursor
            .desired_column
            .unwrap_or_else(|| self.display_column(doc, here, head));
        let step = if matches!(m, PageUp | PageDown) {
            rows.max(1)
        } else {
            1
        };
        let upwards = matches!(m, Up | PageUp);
        let target = if upwards {
            current.saturating_sub(step)
        } else {
            current.saturating_add(step).min(self.row_count(doc) - 1)
        };
        // Page size includes all display rows. Any non-text destination
        // maps to an adjacent segment. If it is on the wrong side, skip to
        // its neighbor in the direction of travel in one step.
        let owner = self.display_row(doc, self.source_row(doc, target));
        let target = if upwards && owner > target {
            self.shift_source_rows(doc, owner, -1)
        } else if !upwards && owner < target {
            self.shift_source_rows(doc, owner, 1)
        } else {
            owner
        };
        let segment = self.screen_row(doc, target).unwrap();
        let pos = self.byte_in_row(doc, segment, column, false).0;
        (pos, Some(column), pos == segment.end && !segment.last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use Motion::*;

    fn fixture(text: &str, cols: usize) -> (Editor, Document) {
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), text.into());
        let doc = tabs.docs.pop().unwrap();
        let mut editor = Editor::default();
        editor.set_wrap(&doc, Some(cols));
        (editor, doc)
    }

    fn rows(ed: &Editor, doc: &Document) -> Vec<ScreenRow> {
        (0..ed.row_count(doc))
            .map(|row| ed.screen_row(doc, row).unwrap())
            .collect()
    }

    fn parts<'a>(ed: &Editor, doc: &'a Document) -> Vec<&'a str> {
        rows(ed, doc)
            .iter()
            .map(|r| &doc.text[r.start..r.end])
            .collect()
    }

    #[test]
    fn bounded_and_fixed_views_keep_their_limits_across_resizes() {
        let (mut e, d) = fixture("abcdefghijklmno", 4);
        let bounded = WrapRules {
            indicator: true,
            bounded: Some(8),
            ..Default::default()
        };
        e.set_wrap_override(Some(true));
        e.configure_wrap(&d, Some(5), bounded);
        assert_eq!(e.layout_key().0, 5);
        for (viewport, effective) in [(6, 5), (3, 2), (15, 8), (0, 1), (9, 8)] {
            e.resize_wrap(&d, viewport);
            assert_eq!(e.layout_key().0, effective);
            assert_eq!(e.wrap_rules(), bounded);
        }
        let fixed = WrapRules {
            fixed: true,
            indicator: true,
            ..Default::default()
        };
        e.configure_wrap(&d, Some(9), fixed);
        e.left = 3;
        e.resize_wrap(&d, 5);
        e.resync(&d);
        assert_eq!(e.left, 3);
        assert_eq!(parts(&e, &d), ["abcdefghi", "jklmno"]);
        e.resize_wrap(&d, 20);
        assert_eq!(e.left, 0);
        assert_eq!(e.layout_key().0, 9);
        e.set_wrap(&d, Some(6));
        e.resize_wrap(&d, 10);
        assert_eq!(e.layout_key().0, 10);
        e.configure_wrap(&d, None, bounded);
        e.resize_wrap(&d, 4);
        assert!(!e.wrapping());
        assert_eq!(e.wrap_override(), Some(true));
        e.set_wrap_override(None);
        assert_eq!(e.wrap_override(), None);
    }

    #[test]
    fn indent_levels_use_tab_stops_and_leave_room_for_a_wide_glyph() {
        let (mut e, d) = fixture("  abcdefghijklmnopqrstuvwxyz", 12);
        for (mode, indent) in [
            (WrapIndent::None, 0),
            (WrapIndent::Same, 2),
            (WrapIndent::Indent, 4),
            (WrapIndent::DeepIndent, 8),
        ] {
            e.configure_wrap(
                &d,
                Some(12),
                WrapRules {
                    indent: mode,
                    ..Default::default()
                },
            );
            let screen = rows(&e, &d);
            assert_eq!(screen[0].indent, 0);
            assert!(screen.len() > 1);
            for row in &screen[1..] {
                assert_eq!(row.indent, indent);
                assert_eq!(e.display_column(&d, *row, row.start), indent);
                assert!(e.display_column(&d, *row, row.end) <= 12);
            }
            assert_eq!(parts(&e, &d).concat(), d.text);
        }
        e.resize_wrap(&d, 9);
        assert!(rows(&e, &d).iter().all(|row| row.indent == 0));
        assert_eq!(
            continuation_indent("\tword", 12, &[], WrapIndent::Indent, 4),
            8
        );
        assert_eq!(
            continuation_indent("\tword", 24, &[], WrapIndent::Indent, 8),
            16
        );
        assert_eq!(
            continuation_indent("   ", 12, &[], WrapIndent::DeepIndent, 4),
            0
        );
    }

    #[test]
    fn keep_all_preserves_punctuation_and_falls_back_to_whole_graphemes() {
        let (mut e, d) = fixture("你好1234\nabcd（ef）", 5);
        assert_eq!(parts(&e, &d), ["你好", "1234", "abcd", "（ef", "）"]);
        let key = e.layout_key();
        e.configure_wrap(
            &d,
            Some(5),
            WrapRules {
                keep_all: true,
                ..Default::default()
            },
        );
        assert_ne!(key, e.layout_key());
        assert_eq!(parts(&e, &d), ["你好1", "234", "abcd", "（ef", "）"]);
        let (e, d) = fixture("this is a line of (text), text that sits on a line", 24);
        assert_eq!(
            parts(&e, &d),
            ["this is a line of ", "(text), text that sits ", "on a line"]
        );
    }

    #[test]
    fn escaped_feeds_reproject_lenses_inlays_and_incremental_changes() {
        let (mut e, mut d) = fixture("a\\ne\u{301}\\\\nZ\\\\\\n界\\n\nend", 80);
        let rules = WrapRules {
            escaped: true,
            ..Default::default()
        };
        e.set_lens_lines(&d, Some(std::sync::Arc::new(vec![1])));
        assert_eq!(e.lens_line(&d, 1), Some(1));
        e.top = 1;
        e.configure_wrap(&d, Some(80), rules);
        assert_eq!(e.lens_line(&d, 3), Some(1));
        assert_eq!(e.top, 3);
        e.set_lens_lines(&d, None);
        assert_eq!(
            parts(&e, &d),
            ["a\\n", "e\u{301}\\\\nZ\\\\\\n", "界\\n", "end"]
        );
        e.set_inline_slots(&d, &[3]);
        assert_eq!(e.row_at(&d, 3), 1);
        e.set_head(1, false);
        e.insert(&mut d, "\\");
        assert_eq!(
            parts(&e, &d),
            ["a\\\\ne\u{301}\\\\nZ\\\\\\n", "界\\n", "end"]
        );
        e.undo(&mut d);
        assert_eq!(e.row_count(&d), 4);
        assert_eq!(e.row_at(&d, 3), 1);
        assert!(!d.dirty());
    }

    #[test]
    fn swapped_views_keep_per_view_rules_override_and_stale_projection() {
        let (mut e, mut d) = fixture("x\\ny", 16);
        let mut peer = Editor::default();
        let rules = WrapRules {
            escaped: true,
            fixed: true,
            ..Default::default()
        };
        peer.configure_wrap(&d, Some(16), rules);
        peer.set_wrap_override(Some(true));
        e.insert(&mut d, "z");
        assert_eq!(parts(&peer, &d), ["zx\\n", "y"]);
        e.swap_view(&mut peer);
        e.resize_wrap(&d, 4);
        assert_eq!(e.wrap_override(), Some(true));
        assert_eq!(e.wrap_rules(), rules);
        assert_eq!(e.layout_key().0, 16);
        assert_eq!(parts(&e, &d), ["zx\\n", "y"]);
        assert_eq!(peer.wrap_override(), None);
        assert_eq!(parts(&peer, &d), ["zx\\ny"]);
    }

    #[test]
    fn inlays_are_atomic_visual_cells_with_revision_and_width_limits() {
        let (mut ed, mut doc) = fixture("abcdefghij\ne\u{301}好", 10);
        let hint = |byte, label: &str| Inlay {
            byte,
            label: label.into(),
            kind: 1,
            tooltip: String::new(),
            pieces: vec![],
        };
        ed.set_inlays(
            &doc,
            Some(std::sync::Arc::new(vec![
                hint(3, "abc"),
                hint(3, "!"),
                hint(12, "inside cluster"),
                hint(13, "inside char"),
                hint(14, "\r"),
                hint(doc.text.len(), "参数名: "),
            ])),
        );
        assert_eq!(ed.inlays(&doc, 0, doc.text.len()).len(), 2);
        assert_eq!(ed.row_count(&doc), 3);
        assert_eq!(ed.byte_in_row(&doc, rows(&ed, &doc)[0], 5, true).0, 3);
        assert_eq!(ed.inlays(&doc, 3, 3)[0].label, "abc!");
        for (byte, _) in doc
            .text
            .grapheme_indices(true)
            .chain([(doc.text.len(), "")])
        {
            let row = ed.screen_row(&doc, ed.row_at(&doc, byte)).unwrap();
            let col = ed.display_column(&doc, row, byte);
            assert_eq!(ed.byte_in_row(&doc, row, col, true).0, byte);
        }
        assert!(!doc.dirty());
        ed.set_wrap(&doc, Some(6));
        assert_eq!(ed.inlays(&doc, 3, 3)[0].label, "ab…");
        ed.set_wrap(&doc, None);
        assert_eq!(ed.inlays(&doc, 3, 3)[0].label, "abc!");
        ed.insert(&mut doc, "x");
        assert!(!ed.has_inlays(&doc));
        assert_eq!(doc.text, "xabcdefghij\ne\u{301}好");
    }

    #[test]
    fn merged_labels_keep_piece_offsets_and_never_assign_the_clip_marker() {
        let (mut ed, doc) = fixture("xyz", 12);
        let piece = |id, part, start, end| InlayPiece {
            id,
            part,
            start,
            end,
            link: id == 7,
        };
        let labels = std::sync::Arc::new(vec![
            Inlay {
                byte: 1,
                kind: 1,
                label: " a界".into(),
                tooltip: "first".into(),
                pieces: vec![piece(7, 0, 1, 2), piece(7, 1, 2, 4)],
            },
            Inlay {
                byte: 1,
                kind: 1,
                label: "bcX ".into(),
                tooltip: "second".into(),
                pieces: vec![piece(9, 0, 0, 3)],
            },
        ]);
        ed.set_inlays(&doc, Some(labels.clone()));
        let h = &ed.inlays(&doc, 1, 1)[0];
        assert_eq!(h.label, " a界b…");
        assert_eq!(
            h.pieces,
            [piece(7, 0, 1, 2), piece(7, 1, 2, 4), piece(9, 0, 4, 5)]
        );
        assert_eq!(h.tooltip, "first\nsecond");
        assert!(h.piece_at(0).is_none());
        assert_eq!(h.piece_at(2), h.piece_at(3));
        assert!(h.piece_at(5).is_none());
        ed.set_wrap(&doc, Some(8));
        let h = &ed.inlays(&doc, 1, 1)[0];
        assert_eq!(h.label, " a…");
        assert_eq!(h.pieces, [piece(7, 0, 1, 2)]);
        assert!(h.piece_at(2).is_none());
        ed.set_wrap(&doc, None);
        let h = &ed.inlays(&doc, 1, 1)[0];
        assert_eq!(h.label, " a界bcX ");
        assert_eq!(h.piece_at(6), Some(&piece(9, 0, 4, 7)));
        assert!(h.piece_at(7).is_none());
        assert_eq!(labels[1].pieces, [piece(9, 0, 0, 3)]);
        assert_eq!(doc.text, "xyz");
    }

    #[test]
    fn malformed_pieces_cannot_capture_a_wide_glyph_or_adjacent_label() {
        let (mut ed, doc) = fixture("x", 24);
        let piece = |id, start, end| InlayPiece {
            id,
            part: 0,
            start,
            end,
            link: true,
        };
        ed.set_inlays(
            &doc,
            Some(std::sync::Arc::new(vec![
                Inlay {
                    byte: 0,
                    label: "界 ".into(),
                    kind: 1,
                    tooltip: String::new(),
                    pieces: vec![piece(1, 0, 1), piece(2, 1, 2), piece(3, 2, usize::MAX)],
                },
                Inlay {
                    byte: 0,
                    label: "x".into(),
                    kind: 2,
                    tooltip: String::new(),
                    pieces: vec![piece(4, 0, 1)],
                },
            ])),
        );
        let projected = &ed.inlays(&doc, 0, 0)[0];
        assert_eq!(projected.pieces, [piece(4, 3, 4)]);
        assert!(projected.piece_at(0).is_none());
        assert!(projected.piece_at(2).is_none());
        assert_eq!(projected.piece_at(3).unwrap().id, 4);
    }

    #[test]
    fn resolving_piece_metadata_preserves_soft_end_affinity() {
        let (mut ed, doc) = fixture("abcdefghij", 8);
        let hints = |link| {
            std::sync::Arc::new(vec![Inlay {
                byte: 3,
                label: "xy".into(),
                kind: 1,
                tooltip: String::new(),
                pieces: vec![InlayPiece {
                    id: 2,
                    part: 0,
                    start: 0,
                    end: 2,
                    link,
                }],
            }])
        };
        ed.set_inlays(&doc, Some(hints(false)));
        let end = ed.screen_row(&doc, 0).unwrap().end;
        ed.set_head_on_row(&doc, end, 0, false);
        let layout = ed.layout_key();
        ed.set_inlays(&doc, Some(hints(true)));
        assert_eq!(layout, ed.layout_key());
        assert_eq!(ed.row_at(&doc, end), 0);
        assert!(ed.inlays(&doc, 3, 3)[0].pieces[0].link);
    }

    #[test]
    fn trailing_hint_wraps_with_the_whole_combining_cluster() {
        let (mut ed, doc) = fixture("12345e\u{301}", 6);
        ed.set_inlays(
            &doc,
            Some(std::sync::Arc::new(vec![Inlay {
                byte: doc.text.len(),
                label: ": x".into(),
                kind: 1,
                tooltip: String::new(),
                pieces: vec![],
            }])),
        );
        assert_eq!(parts(&ed, &doc), ["12345", "e\u{301}"]);
        let last = ed.screen_row(&doc, 1).unwrap();
        assert_eq!(ed.display_column(&doc, last, doc.text.len()), 4);
        ed.set_inlays(&doc, None);
        assert_eq!(ed.row_count(&doc), 1);
    }

    #[test]
    fn words_and_virtual_indent_never_change_the_underlying_text() {
        let raw = "  aa bb cc\r\n\txyzabc\r\ne\u{301}👩‍💻界Z\r\n";
        let (mut e, d) = fixture(raw, 7);
        assert_eq!(
            parts(&e, &d),
            ["  aa ", "bb cc", "\txyz", "abc", "e\u{301}👩‍💻界Z", ""]
        );
        let screen = rows(&e, &d);
        assert_eq!(
            screen.iter().map(|s| s.indent).collect::<Vec<_>>(),
            [0, 2, 0, 4, 0, 0]
        );
        assert_eq!(screen[0].end, screen[1].start);
        assert!(screen[0].first && !screen[0].last && !screen[1].first && screen[1].last);
        assert_eq!(e.row_at(&d, d.text.len()), 5);
        assert_eq!(e.screen_row(&d, 6), None);
        e.left = 5;
        e.top = 3;
        e.set_wrap(&d, Some(5));
        assert_eq!(e.left, 0);
        assert_eq!(e.screen_row(&d, e.top).unwrap().line, 1);
        e.set_wrap(&d, None);
        assert!(!e.wrapping());
        assert_eq!(e.top, 1);
        assert_eq!(e.row_count(&d), 4);
        assert!(
            rows(&e, &d)
                .iter()
                .all(|s| s.first && s.last && s.indent == 0)
        );
        assert_eq!(d.disk_text(), raw);
        assert!(!d.dirty());
    }

    #[test]
    fn tiny_width_always_advances_by_an_entire_grapheme() {
        let (mut e, d) = fixture("\t👩‍💻a\u{301}界\n", 0);
        assert_eq!(parts(&e, &d), ["\t", "👩‍💻", "a\u{301}", "界", ""]);
        for (i, row) in rows(&e, &d).into_iter().enumerate() {
            assert_eq!(e.row_at(&d, row.start), i);
            assert_eq!(row.indent, 0);
            assert_eq!(snap(&d.text, row.start), row.start);
            assert_eq!(snap(&d.text, row.end), row.end);
        }
        e.jump(&d, 1, 7, false);
        assert_eq!(e.row_at(&d, e.head), 2);
        assert_eq!(e.cursor(&d), (1, 7));
    }

    #[test]
    fn soft_end_affinity_survives_reveal_vertical_motion_and_undo() {
        let (mut e, mut d) = fixture("abcdefghijk\nAB\n12345678", 4);
        e.move_cursor(&d, End, false, 1);
        assert_eq!((e.head, e.row_at(&d, e.head)), (4, 0));
        e.insert(&mut d, "x");
        e.undo(&mut d);
        assert_eq!((e.head, e.row_at(&d, e.head)), (4, 0));
        e.move_cursor(&d, Down, false, 1);
        assert_eq!((e.head, e.row_at(&d, e.head)), (8, 1));
        e.move_cursor(&d, PageDown, false, 2);
        assert_eq!(e.cursor(&d), (2, 3));
        e.move_cursor(&d, Down, false, 1);
        assert_eq!(e.row_at(&d, e.head), 4);
        assert_eq!(e.cursor(&d), (3, 5));
        e.move_cursor(&d, PageUp, false, 3);
        e.move_cursor(&d, Home, false, 1);
        assert_eq!((e.head, e.row_at(&d, e.head)), (4, 1));
        e.move_cursor(&d, End, true, 1);
        assert_eq!(e.selected(&d), "efgh");
        assert_eq!(e.row_at(&d, e.head), 1);
        e.set_head_on_row(&d, 4, 0, false);
        assert_eq!(e.row_at(&d, 4), 0);
        e.jump(&d, 1, 5, false);
        assert_eq!(e.row_at(&d, 4), 1);
    }

    #[test]
    fn folding_maps_hidden_bytes_and_preserves_the_scrolled_source_line() {
        let (mut e, d) = fixture("abcdefgh {\n    hidden_value\n}\nqrstuvwx", 4);
        e.top = e.row_count(&d) - 1;
        let last = e.screen_row(&d, e.top).unwrap();
        let key = e.layout_key();
        assert!(e.fold_command(&d, "foldAll"));
        assert_ne!(key, e.layout_key());
        assert_eq!(e.screen_row(&d, e.top), Some(last));
        assert!(!rows(&e, &d).iter().any(|r| r.line == 1));
        let hidden = d.text.find("hidden").unwrap();
        let header = e.row_at(&d, hidden);
        assert!(e.screen_row(&d, header).unwrap().last);
        assert_eq!(e.screen_row(&d, header + 1).unwrap().line, 2);
        e.set_head(e.screen_row(&d, header).unwrap().start, false);
        e.move_cursor(&d, Down, false, 1);
        assert_eq!(e.cursor(&d).0, 3);
        assert!(e.find(&d, "hidden", false));
        assert_eq!(e.screen_row(&d, e.row_at(&d, hidden)).unwrap().line, 1);
        assert_eq!(e.screen_row(&d, e.top), Some(last));
    }

    #[test]
    fn ordinary_edits_shift_only_the_affected_block_and_later_row_totals() {
        let (mut e, mut d) = fixture(&"abcd\n".repeat(BLOCK * 2 + 7), 4);
        let key = e.layout_key();
        e.top = BLOCK + 12;
        e.set_head(1, false);
        e.insert(&mut d, "zz");
        assert_eq!(e.layout_key(), key);
        assert_eq!(e.top, BLOCK + 13);
        assert_eq!(e.row_count(&d), d.line_count() + 1);
        assert_eq!(e.screen_row(&d, BLOCK + 1).unwrap().line, BLOCK);
        e.undo(&mut d);
        assert_eq!(e.row_count(&d), d.line_count());
        e.redo(&mut d);
        for (line, text) in [
            (BLOCK, "xyz"),
            (6, "A"),
            (BLOCK * 2, "界"),
            (BLOCK + 1, "\nnew"),
        ] {
            e.jump(&d, line, 2, false);
            e.insert(&mut d, text);
            let mut rebuilt = Editor::default();
            rebuilt.set_wrap(&d, Some(4));
            assert_eq!(rows(&e, &d), rows(&rebuilt, &d));
            for (n, r) in rows(&e, &d).iter().enumerate() {
                assert_eq!(e.row_at(&d, r.start), n);
            }
        }
    }

    #[test]
    fn splits_keep_their_own_width_and_refresh_against_shared_edits() {
        let (mut e, mut d) = fixture("abcdefgh", 4);
        let mut peer = Editor::default();
        peer.set_wrap(&d, Some(3));
        peer.top = 2;
        e.set_head(1, false);
        e.insert(&mut d, "12");
        e.swap_view(&mut peer);
        e.resync(&d);
        assert_eq!(e.top, 2);
        assert_eq!(parts(&e, &d), ["a12", "bcd", "efg", "h"]);
        assert_eq!(parts(&peer, &d), ["a12b", "cdef", "gh"]);
        e.undo(&mut d);
        peer.resync(&d);
        assert_eq!(e.row_count(&d), 3);
        assert_eq!(peer.row_count(&d), 2);
        e.set_wrap(&d, None);
        assert!(peer.wrapping());
    }

    #[test]
    fn external_replacement_invalidates_equal_length_text_and_empty_documents_keep_one_row() {
        let (mut e, mut d) = fixture("abcdefgh", 4);
        e.top = 1;
        e.set_head(8, false);
        d.apply(
            d.revision,
            vec![Change {
                from: 0,
                to: 8,
                insert: "a\n\nb\ncde".into(),
            }],
        )
        .unwrap();
        e.resync(&d);
        assert_eq!(parts(&e, &d), ["a", "", "b", "cde"]);
        d.apply(
            d.revision,
            vec![Change {
                from: 0,
                to: 8,
                insert: String::new(),
            }],
        )
        .unwrap();
        e.resync(&d);
        assert_eq!(parts(&e, &d), [""]);
        assert_eq!((e.head, e.top), (0, 0));
        assert_eq!(e.row_at(&d, 0), 0);
        assert!(e.screen_row(&d, usize::MAX).is_none());
    }

    #[test]
    fn box_selection_and_added_carets_follow_wrapped_cells() {
        let (mut e, mut d) = fixture("0123456789ab", 4);
        e.column_select(&d, (2, 3), (0, 1));
        assert_eq!(e.clipboard_parts(&d).unwrap(), ["12", "56", "9a"]);
        e.insert(&mut d, "X");
        assert_eq!(d.text, "0X34X78Xb");
        e.undo(&mut d);
        assert_eq!(e.clipboard_parts(&d).unwrap(), ["12", "56", "9a"]);
        e.set_head(2, false);
        e.add_vertical(&d, false);
        e.add_vertical(&d, false);
        assert_eq!(e.ordered().map(|c| c.head).collect::<Vec<_>>(), [2, 6, 10]);
        let (mut e, d) = fixture("  123456789", 6);
        e.column_select(&d, (0, 2), (1, 4));
        assert_eq!(e.clipboard_parts(&d).unwrap(), ["12", "56"]);
    }

    #[test]
    fn custom_tab_width_updates_display_column_wrap_cuts_and_vertical_motion() {
        let mut tabs = Tabs::default();
        tabs.open("main.go".into(), "\tabcdef\n        xyz\n".into());
        let doc = tabs.docs.pop().unwrap();
        let mut ed = Editor::default();
        ed.set_indent_options(IndentOptions::new(8, false));
        ed.resync(&doc);

        let first = ed.screen_row(&doc, 0).unwrap();
        assert_eq!(ed.display_column(&doc, first, 1), 8);
        assert_eq!(ed.byte_in_row(&doc, first, 2, true), (0, 0));
        assert_eq!(ed.byte_in_row(&doc, first, 8, true), (1, 8));

        // Vertical motion from byte 1 ('a' at display column 8) lands on 'x' (byte 16) on line 2.
        ed.set_head(1, false);
        ed.move_cursor(&doc, Down, false, 10);
        assert_eq!(ed.head, doc.text.find("xyz").unwrap());

        // Soft wrapping at 12 columns breaks `\tabcdef` (8 + 6 = 14 cells) after `\tabcd`
        // and gives the continuation row an 8-cell hanging indent.
        let key_before = ed.layout_key();
        ed.set_wrap(&doc, Some(12));
        assert_ne!(ed.layout_key(), key_before);
        let wrapped = rows(&ed, &doc);
        assert_eq!(&doc.text[wrapped[0].start..wrapped[0].end], "\tabcd");
        assert_eq!(&doc.text[wrapped[1].start..wrapped[1].end], "ef");
        assert_eq!(wrapped[1].indent, 8);
        assert_eq!(ed.display_column(&doc, wrapped[1], wrapped[1].start), 8);

        // Changing tab width to 2 immediately updates layout_key, projection, and display_column.
        let key_8 = ed.layout_key();
        ed.set_indent_options(IndentOptions::new(2, false));
        assert_ne!(ed.layout_key(), key_8);
        assert_eq!(ed.row_count(&doc), 3);
        let row0 = ed.screen_row(&doc, 0).unwrap();
        assert_eq!(&doc.text[row0.start..row0.end], "\tabcdef");
        assert_eq!(ed.display_column(&doc, row0, 1), 2);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WrapIndent {
    None,
    #[default]
    Same,
    Indent,
    DeepIndent,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WrapRules {
    pub indent: WrapIndent,
    pub keep_all: bool,
    pub escaped: bool,
    pub indicator: bool,
    pub fixed: bool,
    /// Maximum width in bounded mode. A fixed projection uses its own width.
    pub bounded: Option<usize>,
}

impl WrapRules {
    // Only these settings can change the cuts at a given column count.
    fn break_key(self) -> u8 {
        self.indent as u8 | (u8::from(self.keep_all) << 2) | (u8::from(self.escaped) << 3)
    }

    fn layout_bits(self) -> u64 {
        let flags =
            self.break_key() | (u8::from(self.indicator) << 4) | (u8::from(self.fixed) << 5);
        u64::from(flags) << 56
    }
}
