//! Shared, pane-local layout of editor previews.
use super::*;
use crate::kernel::ViewZone;
use ui::peek_zone_ui::Frame;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Preview {
    Marker = 1,
    Test = 2,
    Reference = 3,
}

pub(super) struct ReferenceSashes {
    pub token: u64,
    pub bottom: Option<Rect>,
    pub divider: Option<Rect>,
    pub rows: usize,
    pub left: f64,
    pub width: f64,
}

impl App {
    pub(super) fn preview_width(&self) -> f64 {
        viewport::zone_width(self.bounds.width, !self.minimap_hidden)
    }

    /// The workbench uses one-based source lines. ViewZone uses zero-based lines.
    pub(super) fn reserve_preview(&mut self, kind: Preview, line: usize, rows: usize) {
        if let Some((doc, editor)) = self.active() {
            let zone = ViewZone {
                id: kind as u64,
                line: line.saturating_sub(1),
                before: false,
                rows,
            };
            let zones = if rows == 0 {
                &[][..]
            } else {
                std::slice::from_ref(&zone)
            };
            editor.set_view_zones(doc, zones);
        }
    }

    pub(super) fn release_preview(&mut self, id: u64) {
        if let Some(editor) = self.editors.get_mut(&id)
            && editor.has_view_zones()
            && let Some(doc) = self.tabs.docs.iter().find(|d| d.id == id)
        {
            editor.set_view_zones(doc, &[]);
        }
    }

    pub(super) fn preview_frame(&self, kind: Preview) -> Option<Frame> {
        let area = self.ui.viewport.zone_area(kind as u64)?;
        Some(Frame {
            bounds: Rect {
                x: 0.,
                y: area.y,
                width: self.preview_width(),
                height: area.height,
            },
            offset: area.offset,
            full_height: area.full_height,
        })
    }

    pub(super) fn over_preview(&self, (x, y): (f64, f64)) -> bool {
        (0.0..self.preview_width()).contains(&(x - self.bounds.x))
            && self.ui.viewport.in_zone(y - self.bounds.y)
    }

    pub(super) fn detach_preview(&mut self) {
        self.detach_marker();
        self.detach_test_peek();
        self.detach_reference();
    }
}
