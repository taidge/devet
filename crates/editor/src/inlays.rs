//! Display-only labels keyed by the UTF-8 byte immediately after the label.
//! These cells belong to a view, never to Document or undo history.
use super::*;
use std::sync::Arc;

/// Half-open display cells of one actionable part inside a projected label.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InlayPiece {
    pub id: u64,
    pub part: usize,
    pub start: usize,
    pub end: usize,
    pub link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inlay {
    pub byte: usize,
    pub label: String,
    pub kind: u8,
    pub tooltip: String,
    pub pieces: Vec<InlayPiece>,
}

impl Inlay {
    const SLOT: &'static str = "  ";
    pub const SLOT_CELLS: usize = Self::SLOT.len();

    pub fn cells(&self) -> usize {
        if self.label.is_ascii() {
            self.label.len()
        } else {
            self.label.graphemes(true).map(width).sum()
        }
    }

    /// The owner of a rendered display cell. Padding and the clipping
    /// marker are visual only, and gaps between parts stay non-interactive.
    pub fn piece_at(&self, cell: usize) -> Option<&InlayPiece> {
        let i = self.pieces.partition_point(|part| part.end <= cell);
        self.pieces.get(i).filter(|part| part.start <= cell)
    }
}

#[derive(Default)]
pub(in crate::kernel) struct Injections {
    raw: Option<Arc<Vec<Inlay>>>,
    slots: Vec<usize>,
    hints: Vec<Inlay>,
    version: (u64, u64),
    limit: usize,
    pub(super) serial: u64,
}

impl Injections {
    pub(super) fn current(&self, doc: &Document) -> &[Inlay] {
        if self.version == (doc.id, doc.revision) {
            &self.hints
        } else {
            &[]
        }
    }
}

pub(super) fn between(data: &[Inlay], from: usize, to: usize) -> &[Inlay] {
    let start = data.partition_point(|h| h.byte < from);
    let end = data.partition_point(|h| h.byte <= to);
    &data[start..end]
}

fn prepare(doc: &Document, raw: &[Inlay], limit: usize) -> Vec<Inlay> {
    let mut output: Vec<Inlay> = vec![];
    if limit < 2 {
        return output;
    }
    let mut label_cells = 0;
    for h in raw {
        if h.label.is_empty()
            || h.label.chars().any(char::is_control)
            || !doc.text.is_char_boundary(h.byte)
            || output.last().is_some_and(|p| p.byte > h.byte)
        {
            continue;
        }
        let at = h.byte;
        let mut cursor = GraphemeCursor::new(at, doc.text.len(), true);
        if !matches!(cursor.is_boundary(&doc.text, 0), Ok(true)) {
            continue;
        }
        let size = h.cells();
        if size == 0 {
            continue;
        }
        if output.last().is_some_and(|p| p.byte == at) {
            let prev = output.last_mut().unwrap();
            prev.label.push_str(&h.label);
            if !h.tooltip.is_empty() {
                if !prev.tooltip.is_empty() {
                    prev.tooltip.push('\n');
                }
                prev.tooltip.push_str(&h.tooltip);
            }
        } else {
            label_cells = 0;
            output.push(Inlay {
                byte: at,
                label: h.label.clone(),
                kind: h.kind,
                tooltip: h.tooltip.clone(),
                pieces: Vec::new(),
            });
        }
        let merged = output.last_mut().unwrap();
        for part in &h.pieces {
            if part.start < part.end && part.end <= size && label_cells + part.start < limit {
                merged.pieces.push(InlayPiece {
                    start: label_cells + part.start,
                    end: label_cells + part.end,
                    ..part.clone()
                });
            }
        }
        // Adjacent labels can form a single grapheme. Only measure while
        // later parts can still be visible, keeping large merges linear.
        if label_cells < limit {
            label_cells = merged.cells();
        }
    }
    // Clip the combined label once. Even an exact fit of its first part
    // must signal when a later part was hidden by the view width.
    for hint in &mut output {
        let clipped = hint.cells() > limit;
        let mut boundaries = vec![0];
        let mut visible = 0;
        let mut cut = 0;
        for (i, g) in hint.label.grapheme_indices(true) {
            let next = visible + width(g);
            if clipped && next >= limit {
                break;
            }
            visible = next;
            boundaries.push(visible);
            cut = i + g.len();
        }
        if clipped {
            if hint.tooltip.is_empty() {
                hint.tooltip = hint.label.clone();
            }
            hint.label.truncate(cut);
            hint.label.push('…');
        }
        // Offsets come from external providers. A malformed half of a wide
        // glyph must never steal the other half's activation.
        hint.pieces.sort_by_key(|piece| piece.start);
        let mut last = 0;
        hint.pieces.retain_mut(|piece| {
            piece.end = piece.end.min(visible);
            if piece.start < last
                || piece.start >= piece.end
                || boundaries.binary_search(&piece.start).is_err()
                || boundaries.binary_search(&piece.end).is_err()
            {
                return false;
            }
            last = piece.end;
            true
        });
    }
    output
}

// Insert marker cells after the clipped label. Existing label parts, tooltip
// text and activation ranges then keep their exact positions and identities.
fn reserve_slots(hints: Vec<Inlay>, slots: &[usize]) -> Vec<Inlay> {
    if slots.is_empty() {
        return hints;
    }
    let mut projected = Vec::with_capacity(hints.len() + slots.len());
    let mut hints = hints.into_iter().peekable();
    for &byte in slots {
        while let Some(h) = hints.next_if(|h| h.byte < byte) {
            projected.push(h);
        }
        let mut h = hints.next_if(|h| h.byte == byte).unwrap_or_else(|| Inlay {
            byte,
            label: String::new(),
            kind: 0,
            tooltip: String::new(),
            pieces: Vec::new(),
        });
        h.label.push_str(Inlay::SLOT);
        projected.push(h);
    }
    projected.extend(hints);
    projected
}

impl Editor {
    pub(super) fn resize_inlays(&mut self, doc: &Document) {
        if self.injections.version == (doc.id, doc.revision) && self.injections.raw.is_some() {
            self.set_inlays(doc, self.injections.raw.clone());
        }
    }

    pub fn line_start_byte(&self, doc: &Document, physical: usize) -> Option<usize> {
        self.folds
            .current(doc)
            .then(|| self.folds.start(physical))
            .flatten()
    }

    fn inlay_limit(&self) -> usize {
        self.wrap.as_ref().map_or(36, |w| (w.cols / 2).min(36))
    }

    pub fn set_inlays(&mut self, doc: &Document, raw: Option<Arc<Vec<Inlay>>>) {
        let limit = self.inlay_limit();
        let version = (doc.id, doc.revision);
        if self.injections.version == version
            && self.injections.limit == limit
            && match (&self.injections.raw, &raw) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        {
            return;
        }
        if self.injections.version != version {
            self.injections.slots.clear();
        }
        self.injections.raw = raw;
        self.project_inlays(doc, limit);
    }

    /// Reserve two cells before the source glyph at each sorted UTF-8 byte.
    /// Slots are independent of language hint visibility and pane width.
    pub fn set_inline_slots(&mut self, doc: &Document, bytes: &[usize]) {
        let same_version = self.injections.version == (doc.id, doc.revision);
        if same_version && self.injections.slots == bytes {
            return;
        }
        if !same_version {
            self.injections.raw = None;
        }
        let slots = &mut self.injections.slots;
        slots.clear();
        for &byte in bytes {
            if slots.last().is_none_or(|&prev| prev < byte)
                && doc.text.is_char_boundary(byte)
                && matches!(
                    GraphemeCursor::new(byte, doc.text.len(), true).is_boundary(&doc.text, 0),
                    Ok(true)
                )
            {
                slots.push(byte);
            }
        }
        self.project_inlays(doc, self.inlay_limit());
    }

    pub fn has_inline_slot(&self, doc: &Document, byte: usize) -> bool {
        self.injections.version == (doc.id, doc.revision)
            && self.injections.slots.binary_search(&byte).is_ok()
    }

    pub(in crate::kernel) fn clear_injections(&mut self, doc: &Document) {
        self.injections.slots.clear();
        self.injections.raw = None;
        self.project_inlays(doc, self.injections.limit);
    }

    fn project_inlays(&mut self, doc: &Document, limit: usize) {
        let version = (doc.id, doc.revision);
        let hints = self
            .injections
            .raw
            .as_ref()
            .map(|v| prepare(doc, v, limit))
            .unwrap_or_default();
        let hints = reserve_slots(hints, &self.injections.slots);
        self.injections.limit = limit;
        let same_version = self.injections.version == version;
        self.injections.version = version;
        if hints == self.injections.hints && (same_version || hints.is_empty()) {
            return;
        }
        let old = std::mem::replace(&mut self.injections.hints, hints);
        // Resolving a tooltip or link can change the metadata without
        // changing the layout. Keep the caret's wrap affinity in that case.
        if same_version
            && old.len() == self.injections.hints.len()
            && old
                .iter()
                .zip(&self.injections.hints)
                .all(|(a, b)| a.byte == b.byte && a.cells() == b.cells())
        {
            return;
        }
        self.injections.serial = self.injections.serial.wrapping_add(1);
        self.desired_column = None;
        self.upstream = false;
        for cursor in &mut self.secondary {
            cursor.desired_column = None;
            cursor.upstream = false;
        }
        let anchor = self.view_anchor();
        if let Some(wrap) = &mut self.wrap
            && self.folds.current(doc)
        {
            let tab_width = self.indent_options.width();
            if (same_version || old.is_empty()) && wrap.tab_width == tab_width {
                let mut changed = std::collections::BTreeSet::new();
                for h in old.iter().chain(&self.injections.hints) {
                    changed.insert(self.folds.line_of(h.byte));
                }
                for physical in changed {
                    wrap.update_line(doc, &self.folds, physical, &self.injections.hints);
                }
            } else {
                **wrap = Projection::new(
                    doc,
                    &self.folds,
                    wrap.cols,
                    wrap.rules,
                    tab_width,
                    &self.injections.hints,
                );
            }
            self.restore_wrap(doc, anchor);
        }
    }

    pub fn has_inlays(&self, doc: &Document) -> bool {
        !self.injections.current(doc).is_empty()
    }
    pub fn inlays(&self, doc: &Document, start: usize, end: usize) -> &[Inlay] {
        between(self.injections.current(doc), start, end)
    }
    pub fn display_column(&self, doc: &Document, row: ScreenRow, head: usize) -> usize {
        let tab_width = self.indent_options.width();
        let end = head.clamp(row.start, row.end);
        let injected = self
            .inlays(doc, row.start, end)
            .iter()
            .filter(|h| h.byte != row.end || row.last)
            .map(Inlay::cells)
            .sum::<usize>();
        row.indent
            + injected
            + doc.text[row.start..end]
                .graphemes(true)
                .map(|g| width_with_tab(g, tab_width))
                .sum::<usize>()
    }
    pub(in crate::kernel) fn byte_in_row(
        &self,
        doc: &Document,
        row: ScreenRow,
        target: usize,
        nearest: bool,
    ) -> (usize, usize) {
        let tab_width = self.indent_options.width();
        let mut col = row.indent;
        let mut hints = self.inlays(doc, row.start, row.end).iter().peekable();
        for (offset, g) in doc.text[row.start..row.end].grapheme_indices(true) {
            let at = row.start + offset;
            if let Some(h) = hints.next_if(|h| h.byte == at) {
                col += h.cells();
            }
            let n = width_with_tab(g, tab_width);
            if target < col + if nearest { n.div_ceil(2) } else { n } {
                return (at, col);
            }
            col += n;
        }
        if row.last
            && let Some(h) = hints.next_if(|h| h.byte == row.end)
        {
            col += h.cells();
        }
        (row.end, col)
    }
}
