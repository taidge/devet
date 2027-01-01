//! Transient, per-view vertical space. Anchors are zero-based document lines.
use super::{Document, Editor};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewZone {
    pub id: u64,
    pub line: usize,
    pub before: bool,
    pub rows: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZoneRow {
    pub id: u64,
    pub offset: usize,
    pub rows: usize,
}

// Project on top of the lens layout. One entry represents an entire interval,
// regardless of its height. Its end minus its insertion point is the cumulative
// number of added rows through this entry.
struct Placement {
    id: u64,
    at: usize,
    anchor: usize,
    display: Range<usize>,
}

pub(super) struct Zones {
    requested: Vec<ViewZone>,
    stamp: (u64, u64, usize, usize),
    layout: Option<(usize, u64)>,
    serial: u64,
    visible: Vec<Placement>,
    ids: HashMap<u64, usize>,
}

fn stamp(doc: &Document) -> (u64, u64, usize, usize) {
    (
        doc.id,
        doc.revision,
        doc.text.as_ptr() as usize,
        doc.text.len(),
    )
}

impl Zones {
    fn height_before(&self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let prev = &self.visible[n - 1];
        prev.display.end - prev.at
    }

    fn locate(&self, screen: usize) -> (usize, Option<ZoneRow>) {
        let n = self.visible.partition_point(|z| z.display.end <= screen);
        if let Some(zone) = self.visible.get(n)
            && screen >= zone.display.start
        {
            let row = ZoneRow {
                id: zone.id,
                offset: screen - zone.display.start,
                rows: zone.display.len(),
            };
            return (zone.anchor, Some(row));
        }
        (screen - self.height_before(n), None)
    }
}

impl Editor {
    /// Replace this pane's zones for this revision. Omit invalid or empty
    /// intervals and use only the first valid occurrence of each id. Hidden
    /// anchors are retained, so unfolding restores their zones.
    pub fn set_view_zones(&mut self, doc: &Document, zones: &[ViewZone]) {
        if self.view_zones.is_none() && zones.is_empty() {
            return;
        }
        if !self.folds.current(doc) {
            self.resync(doc);
        }
        if self
            .current_zones(doc)
            .is_some_and(|z| z.requested.as_slice() == zones)
        {
            return;
        }
        let mut ids = HashSet::new();
        let mut budget = isize::MAX as usize;
        let mut requested = Vec::new();
        for &zone in zones {
            if zone.line < doc.line_count()
                && zone.rows != 0
                && zone.rows <= budget
                && ids.insert(zone.id)
            {
                budget -= zone.rows;
                requested.push(zone);
            }
        }
        if self
            .current_zones(doc)
            .map_or(&[][..], |z| z.requested.as_slice())
            == requested.as_slice()
        {
            return;
        }
        let anchor = self.view_anchor();
        self.view_zones = (!requested.is_empty()).then(|| {
            Box::new(Zones {
                requested,
                stamp: stamp(doc),
                layout: None,
                serial: 0,
                visible: Vec::new(),
                ids: HashMap::new(),
            })
        });
        self.restore_wrap(doc, anchor);
    }

    pub fn has_view_zones(&self) -> bool {
        self.view_zones.is_some()
    }

    pub fn zone_at(&self, doc: &Document, screen: usize) -> Option<ZoneRow> {
        self.current_zones(doc)?.locate(screen).1
    }

    /// Absolute display rows occupied by this pane's visible zone.
    pub fn zone_rows(&self, doc: &Document, id: u64) -> Option<Range<usize>> {
        let zones = self.current_zones(doc)?;
        Some(zones.visible[*zones.ids.get(&id)?].display.clone())
    }

    fn current_zones(&self, doc: &Document) -> Option<&Zones> {
        self.view_zones
            .as_deref()
            .filter(|z| z.stamp == stamp(doc) && self.folds.current(doc))
    }

    pub(super) fn zone_serial(&self) -> u64 {
        self.view_zones.as_ref().map_or(0, |z| z.serial)
    }

    pub(super) fn zone_count(&self, doc: &Document) -> usize {
        self.current_zones(doc)
            .map_or(0, |z| z.height_before(z.visible.len()))
    }

    pub(super) fn add_zones(&self, doc: &Document, row: usize) -> usize {
        let Some(zones) = self.current_zones(doc) else {
            return row;
        };
        row + zones.height_before(zones.visible.partition_point(|z| z.at <= row))
    }

    pub(super) fn strip_zones(&self, doc: &Document, screen: usize) -> (usize, Option<ZoneRow>) {
        self.current_zones(doc)
            .map_or((screen, None), |z| z.locate(screen))
    }

    // As with lenses, read the old geometry once while resynchronizing.
    pub(super) fn top_without_zones(&self) -> (usize, Option<ZoneRow>) {
        self.view_zones
            .as_ref()
            .map_or((self.top, None), |z| z.locate(self.top))
    }

    pub(super) fn sync_view_zones(&mut self, doc: &Document) {
        let Some(mut zones) = self.view_zones.take() else {
            return;
        };
        if zones.stamp != stamp(doc) {
            return;
        }
        // No zone serial is present while detached, so this key describes
        // just the underlying folds, wraps, inlays and lenses.
        let layout = self.layout_key();
        if zones.layout != Some(layout) {
            zones.visible.clear();
            zones.ids.clear();
            for &zone in &zones.requested {
                if self.folds.hidden(zone.line) {
                    continue;
                }
                let (at, anchor) = self.zone_boundary(doc, zone);
                zones.visible.push(Placement {
                    id: zone.id,
                    at,
                    anchor,
                    display: at..at + zone.rows,
                });
            }
            // At a shared boundary, trailing zones of the previous line come
            // first. Within either group preserve the order supplied by the UI.
            zones.visible.sort_by_key(|z| (z.at, z.anchor));
            let mut height = 0;
            for (i, zone) in zones.visible.iter_mut().enumerate() {
                zone.display.start += height;
                zone.display.end += height;
                height = zone.display.end - zone.at;
                zones.ids.insert(zone.id, i);
            }
            static SERIAL: AtomicU64 = AtomicU64::new(1);
            zones.serial = SERIAL.fetch_add(1, Ordering::Relaxed);
            zones.layout = Some(layout);
        }
        self.view_zones = Some(zones);
    }
}

#[cfg(test)]
#[path = "view_zone_tests.rs"]
mod tests;
