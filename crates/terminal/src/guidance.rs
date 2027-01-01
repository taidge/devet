//! Terminal initial prompt hint and transient resize dimensions.
use super::Frame;
use serde_json::{Map, Value};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

const STARTUP: Duration = Duration::from_secs(1);
const SHOW_FOR: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub hint: bool,
    pub resize: bool,
}
impl Settings {
    pub const HINT: &'static str = "terminal.integrated.initialHint";
    pub const RESIZE: &'static str = "terminal.integrated.resizeDimensionsOverlay.enabled";
    pub fn load(map: &Map<String, Value>) -> Self {
        let enabled = |key: &str, default| map.get(key).and_then(Value::as_bool).unwrap_or(default);
        Self {
            hint: enabled(Self::HINT, true)
                && !enabled("terminal.integrated.sendKeybindingsToShell", false)
                && enabled("terminal.integrated.suggest.enabled", true),
            resize: enabled(Self::RESIZE, true),
        }
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self::load(&Map::new())
    }
}

pub struct State {
    started: Instant,
    dismissed: bool,
    size: Option<(usize, usize)>,
    hide_at: Option<Instant>,
}

impl State {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            dismissed: false,
            size: None,
            hide_at: None,
        }
    }

    pub fn dismiss(&mut self) {
        self.dismissed = true;
    }

    pub fn dismissed(&self) -> bool {
        self.dismissed
    }

    /// Return visible cursor (row, col) while at the first empty prompt.
    pub fn initial(&mut self, frame: &Frame, settings: Settings) -> Option<(usize, usize)> {
        if self.dismissed || frame.alternate {
            return None;
        }
        // Remember execution even after the command leaves scrollback.
        // Only a confirmed execution or an explicit user action dismisses
        // permanently. A partially painted prompt may move its cursor.
        if frame
            .marks
            .iter()
            .any(|m| m.executed.is_some() || m.exit.is_some())
        {
            self.dismiss();
            return None;
        }
        if !settings.hint || frame.scrollback != 0 {
            return None;
        }
        let mark = frame.marks.last()?;
        let command = mark.command?;
        let row = command.checked_sub(frame.top)?;
        let col = mark.command_col;
        if mark.end.is_some()
            || mark.row < frame.base
            || mark.row > command
            || col == 0
            || col >= frame.cols
            || frame.cursor? != (row, col)
            || frame.wrapped.get(row) == Some(&true)
        {
            return None;
        }
        // Home can put the cursor back at B with editable text to its
        // right. Each span begins at a grid column and a wide glyph ends
        // its run. Combining marks belong to the preceding prompt glyph.
        for span in frame.lines.get(row)? {
            if span
                .text
                .graphemes(true)
                .skip(col.saturating_sub(span.col))
                .any(|s| s != " ")
            {
                return None;
            }
        }
        Some((row, col))
    }

    /// Observe actual PTY dimensions. Return current label and deadline.
    pub fn dimensions(
        &mut self,
        now: Instant,
        cols: usize,
        rows: usize,
        settings: Settings,
    ) -> Option<(String, Instant)> {
        if cols == 0 || rows == 0 {
            self.size = None;
            self.hide_at = None;
            return None;
        }
        // Record the baseline even when hidden. Enabling the setting or
        // repainting a stable frame must not simulate another resize.
        let size = (cols, rows);
        let last = self.size.replace(size);
        if !settings.resize || now.saturating_duration_since(self.started) < STARTUP {
            self.hide_at = None;
        } else if last.is_some_and(|previous| previous != size) {
            self.hide_at = now.checked_add(SHOW_FOR);
        } else if self.hide_at.is_some_and(|deadline| now >= deadline) {
            self.hide_at = None;
        }
        let deadline = self.hide_at?;
        Some((format!("{cols} x {rows}"), deadline))
    }
}

#[cfg(test)]
#[path = "guidance_tests.rs"]
mod tests;
