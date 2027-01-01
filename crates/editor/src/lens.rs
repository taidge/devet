//! View-only rows above declarations. Keep this index separate from the
//! soft-wrap projection: resolving a lens should never re-wrap a document.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Debug)]
struct Zone {
    line: usize,    // original physical line
    source: usize,  // screen row before adding lenses
    display: usize, // the lens itself, immediately before its source
}

pub(in crate::kernel) struct Lenses {
    lines: Arc<Vec<usize>>,
    stamp: (u64, u64, usize, usize),
    layout: Option<(u64, usize, u8, u64)>,
    serial: u64,
    zones: Vec<Zone>,
}

fn stamp(doc: &Document) -> (u64, u64, usize, usize) {
    (
        doc.id,
        doc.revision,
        doc.text.as_ptr() as usize,
        doc.text.len(),
    )
}

// Count only lenses strictly above the row. A lens and its following
// first segment deliberately map to the same source screen row.
fn source(zones: &[Zone], row: usize) -> (usize, bool) {
    let before = zones.partition_point(|z| z.display < row);
    (
        row - before,
        zones.get(before).is_some_and(|z| z.display == row),
    )
}

impl Editor {
    /// Set this view's zero-based CodeLens lines. Multiple commands on one
    /// line share one row. A folded declaration keeps its lens but a hidden
    /// descendant takes up no space until the fold is opened.
    pub fn set_lens_lines(&mut self, doc: &Document, lines: Option<Arc<Vec<usize>>>) {
        let mut lines = lines.filter(|v| !v.is_empty());
        if self.lenses.is_none() && lines.is_none() {
            return;
        }
        if !self.folds.current(doc) {
            self.resync(doc);
        }
        if let (Some(old), Some(next)) = (&self.lenses, &lines)
            && old.stamp == stamp(doc)
            && (Arc::ptr_eq(&old.lines, next) || old.lines == *next)
        {
            return;
        }
        if let Some(rows) = lines.as_mut()
            && (rows.windows(2).any(|pair| pair[0] >= pair[1])
                || *rows.last().unwrap() >= doc.line_count())
        {
            let values = Arc::make_mut(rows);
            values.retain(|&line| line < doc.line_count());
            values.sort_unstable();
            values.dedup();
        }
        let anchor = self.view_anchor();
        self.lenses = lines.filter(|rows| !rows.is_empty()).map(|rows| {
            Box::new(Lenses {
                lines: rows,
                stamp: stamp(doc),
                layout: None,
                serial: 0,
                zones: vec![],
            })
        });
        self.restore_wrap(doc, anchor);
    }

    /// The physical source line owning a CodeLens row, if any. The argument
    /// is an absolute display row (including soft wraps and earlier lenses).
    pub fn lens_line(&self, doc: &Document, row: usize) -> Option<usize> {
        let (row, zone) = self.strip_zones(doc, row);
        if zone.is_some() {
            return None;
        }
        let zones = self.zones(doc);
        let index = zones.binary_search_by_key(&row, |z| z.display).ok()?;
        Some(zones[index].line)
    }

    fn zones(&self, doc: &Document) -> &[Zone] {
        self.lenses
            .as_deref()
            .filter(|l| l.stamp == stamp(doc) && self.folds.current(doc))
            .map_or(&[], |l| l.zones.as_slice())
    }

    pub(super) fn lens_serial(&self) -> u64 {
        self.lenses.as_deref().map_or(0, |l| l.serial)
    }

    pub(super) fn lens_count(&self, doc: &Document) -> usize {
        self.zones(doc).len()
    }

    pub(in crate::kernel) fn display_row(&self, doc: &Document, row: usize) -> usize {
        self.add_zones(
            doc,
            row + self.zones(doc).partition_point(|z| z.source <= row),
        )
    }

    pub(in crate::kernel) fn source_row(&self, doc: &Document, row: usize) -> usize {
        source(self.zones(doc), self.strip_zones(doc, row).0).0
    }

    // (Insertion boundary, owning text segment), both in lens coordinates.
    // Keep each lens adjacent to the first segment of its declaration.
    pub(in crate::kernel) fn zone_boundary(
        &self,
        doc: &Document,
        zone: ViewZone,
    ) -> (usize, usize) {
        let visible = self.folds.visible(zone.line);
        let byte = if zone.before { 0 } else { usize::MAX };
        let row = self
            .wrap
            .as_ref()
            .map_or(visible, |w| w.row(visible, byte, false));
        let lenses = self.zones(doc);
        let anchor = row + lenses.partition_point(|z| z.source <= row);
        let at = if zone.before {
            row + lenses.partition_point(|z| z.source < row)
        } else {
            anchor + 1
        };
        (at, anchor)
    }

    // Read the old projection even just after a revision change. We need its
    // coordinates once to remap the scroll origin before dropping stale rows.
    pub(super) fn top_source(&self) -> (usize, bool, Option<ZoneRow>) {
        let (base, zone) = self.top_without_zones();
        let (row, lens) = self
            .lenses
            .as_ref()
            .map_or((base, false), |l| source(&l.zones, base));
        (row, lens, zone)
    }

    pub(super) fn sync_lenses(&mut self, doc: &Document) {
        let Some(lenses) = self.lenses.as_mut() else {
            return;
        };
        if lenses.stamp != stamp(doc) {
            self.lenses = None;
            return;
        }
        let layout = (
            self.folds.generation,
            self.wrap.as_ref().map_or(0, |w| w.cols),
            self.wrap.as_ref().map_or(0, |w| w.rules.break_key()),
            self.injections.serial,
        );
        if lenses.layout == Some(layout) {
            return;
        }
        lenses.zones.clear();
        for &line in lenses.lines.iter() {
            if self.folds.hidden(line) {
                continue;
            }
            let visible = self.folds.visible(line);
            let source = self
                .wrap
                .as_ref()
                .map_or(visible, |w| w.row(visible, 0, false));
            lenses.zones.push(Zone {
                line,
                source,
                display: source + lenses.zones.len(),
            });
        }
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        lenses.serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        lenses.layout = Some(layout);
    }

    // A rectangle's vertical delta counts selectable rows, not view zones.
    pub(in crate::kernel) fn shift_source_rows(
        &self,
        doc: &Document,
        display: usize,
        dy: isize,
    ) -> usize {
        let last = self.row_count(doc) - self.lens_count(doc) - self.zone_count(doc) - 1;
        self.display_row(
            doc,
            self.source_row(doc, display)
                .saturating_add_signed(dy)
                .min(last),
        )
    }
}

#[cfg(test)]
#[path = "lens_tests.rs"]
mod tests;
