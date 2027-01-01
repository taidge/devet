//! Logical pixels shared by PTY layout, terminal drawing and input.
use glory::render::Rect;
use serde_json::{Map, Value};

/// Workspace spacing stays independent of the current local font zoom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Spacing {
    pub line_height: f64,
    pub letter_spacing: f64,
}

impl Default for Spacing {
    fn default() -> Self {
        Self {
            line_height: 1.,
            letter_spacing: 0.,
        }
    }
}

impl Spacing {
    pub(crate) fn load(settings: &Map<String, Value>) -> Self {
        let number = |key: &str| settings.get(key).and_then(Value::as_f64);
        let defaults = Self::default();
        Self {
            line_height: number("terminal.integrated.lineHeight").unwrap_or(defaults.line_height),
            letter_spacing: number("terminal.integrated.letterSpacing")
                .unwrap_or(defaults.letter_spacing),
        }
        .normalized()
    }

    pub(crate) fn normalized(self) -> Self {
        Self {
            line_height: if self.line_height.is_finite() && self.line_height > 0. {
                self.line_height.clamp(0.5, 10.)
            } else {
                1.
            },
            letter_spacing: if self.letter_spacing.is_finite() {
                self.letter_spacing.round().clamp(-100., 100.)
            } else {
                0.
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Metrics {
    pub font: f64,
    pub cw: f64,
    pub rh: f64,
    // The advance of a different typeface is not CSS letter spacing.
    pub letter_spacing: f64,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new(if cfg!(target_os = "macos") { 12. } else { 14. })
    }
}

impl Metrics {
    pub fn new(font: f64) -> Self {
        Self::with_spacing(font, Spacing::default())
    }

    pub(crate) fn with_spacing(font: f64, spacing: Spacing) -> Self {
        let font = if font.is_finite() {
            font.clamp(6., 100.)
        } else {
            14.
        };
        let spacing = spacing.normalized();
        // Keep Devet's existing base cell at each zoom level. Line spacing
        // scales that height; letter spacing stays in logical pixels.
        let base_height = (font * 20. / 14.).round();
        let advance = font * 1126. / 2048.;
        let cw = (advance + spacing.letter_spacing).max(1.);
        Self {
            font,
            cw,
            letter_spacing: cw - advance,
            rh: (base_height * spacing.line_height).floor().max(font.ceil()),
        }
    }

    pub fn html(self) -> crate::terminal::HtmlMetrics {
        let normal = Self::new(self.font);
        crate::terminal::HtmlMetrics {
            font: self.font,
            line_height: (self.rh != normal.rh).then_some(self.rh),
            letter_spacing: self.letter_spacing,
        }
    }

    pub fn grid(self, bounds: Rect) -> (u16, u16) {
        // Saturating float casts map NaN to zero before applying PTY minima.
        (
            (((bounds.height - 12.) / self.rh) as u16).clamp(2, 200),
            (((bounds.width - 28.) / self.cw) as u16).clamp(10, 500),
        )
    }

    pub fn mouse_cell(
        self,
        bounds: Rect,
        (x, y): (f64, f64),
        rows: usize,
        cols: usize,
    ) -> (usize, usize) {
        let row = ((y - bounds.y - 6.) / self.rh).floor() as usize;
        let col = ((x - bounds.x - 14.) / self.cw).floor() as usize;
        (
            row.min(rows.saturating_sub(1)),
            col.min(cols.saturating_sub(1)),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Wheel {
    Lines(f64),
    Pixels(f64),
}

/// Paint geometry for a fixed-width grid, in pane-local logical pixels.
/// A zero width means normal pane-fitting layout. The thumb is only present
/// on hover or while dragged and stays pinned to the outer pane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct HorizontalView {
    pub width: f64,
    pub offset: f64,
    pub thumb: Option<HorizontalThumb>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HorizontalThumb {
    pub x: f64,
    pub width: f64,
    pub hovered: bool,
    pub dragging: bool,
}

#[cfg(test)]
#[path = "terminal_metrics_tests.rs"]
mod tests;
