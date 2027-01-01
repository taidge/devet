//! Workbench ownership of column breakpoints. Positions use the editor's
//! one-based UTF-16 coordinates, never the number of rendered cells.
use super::breakpoint_policy::Configuration;
use super::*;
use crate::model::{AnchorEdit, Document};
use crate::viewport::{InlineKind, InlineMark};
use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;

#[derive(PartialEq)]
pub(super) struct Request {
    serial: u64,
    phase: Phase,
    restart: u64,
    stop: u64,
    lines: dap::Points,
}

pub(super) fn label(line: usize, column: Option<usize>) -> String {
    column.map_or_else(|| line.to_string(), |c| format!("{line}:{c}"))
}

impl Debugger {
    pub(super) fn source_options(
        &self,
        path: &Path,
        line: usize,
        column: Option<usize>,
    ) -> Option<PointOptions> {
        match column {
            Some(c) => self.settings.inline.get(path)?.get(&(line, c)).cloned(),
            None => self
                .points
                .get(path)?
                .binary_search(&line)
                .ok()
                .map(|_| self.options(path, line)),
        }
    }

    pub(super) fn reanchor(&mut self, path: &Path, d: &Document, edits: &[AnchorEdit]) -> bool {
        let Some(rows) = self.settings.inline.get_mut(path) else {
            return false;
        };
        let mut moved = BTreeMap::new();
        // When deletion merges anchors, the following surviving token wins.
        for (&at, options) in rows.iter() {
            let (line, col) = edits.iter().fold(at, |p, e| e.map(p));
            moved.insert((line.min(d.line_count()), col), options.clone());
        }
        if *rows == moved {
            return false;
        }
        *rows = moved;
        self.state.verified_inline.remove(path);
        true
    }
}

impl Configuration {
    pub(super) fn put(
        &mut self,
        path: &Path,
        line: usize,
        column: Option<usize>,
        point: PointOptions,
    ) {
        let new = match column {
            Some(c) => self
                .settings
                .inline
                .entry(path.to_owned())
                .or_default()
                .insert((line, c), point)
                .is_none(),
            None => {
                store_options(&mut self.settings, path, line, point);
                let lines = self.points.entry(path.to_owned()).or_default();
                match lines.binary_search(&line) {
                    Ok(_) => false,
                    Err(i) => {
                        lines.insert(i, line);
                        true
                    }
                }
            }
        };
        if new {
            self.muted = false;
        }
    }
}

fn valid_column(body: &str, col: usize) -> bool {
    if col == 0 {
        return false;
    }
    let mut pos = 1;
    for ch in body.graphemes(true) {
        if pos >= col {
            break;
        }
        pos += ch.encode_utf16().count();
    }
    pos == col
}

impl App {
    pub(in crate::app) fn sync_inline_points(&mut self) {
        let debug = &mut self.debug;
        let s = &debug.state;
        let enabled = s.supports_breakpoint_locations
            && !debug.hide_inline_candidates
            && matches!(s.phase, Phase::Running | Phase::Paused)
            && !s.restart_pending;
        let mut lines = dap::Points::new();
        for d in &mut self.tabs.docs {
            let Some(path) = d.path.as_ref() else {
                continue;
            };
            if debug.settings.inline.is_empty() && !enabled {
                d.track_columns(false);
                continue;
            }
            let file = debug.source_path(path.clone());
            let cols = debug.settings.inline.get(&file);
            if enabled
                && !d.dirty()
                && (Some(d.id) == self.tabs.active || Some(d.id) == self.panes.other)
            {
                let mut wanted = debug.points.get(&file).cloned().unwrap_or_default();
                if let Some(rows) = cols {
                    wanted.extend(rows.keys().map(|&(n, _)| n));
                }
                wanted.retain(|&n| n <= d.line_count());
                wanted.sort_unstable();
                wanted.dedup();
                if !wanted.is_empty() {
                    lines.insert(file, wanted);
                }
            }
            d.track_columns(cols.is_some());
        }
        let Some(client) = &debug.client else {
            debug.locations = None;
            return;
        };
        let request = Request {
            serial: debug.serial,
            phase: s.phase.clone(),
            restart: s.restart_count,
            stop: s.stop_id,
            lines,
        };
        if debug.locations.as_ref() == Some(&request) {
            return;
        }
        let clear = debug
            .locations
            .as_ref()
            .is_some_and(|old| old.serial == request.serial && !old.lines.is_empty());
        if (!request.lines.is_empty() || clear)
            && client
                .send(Control::BreakpointLocations(request.lines.clone()))
                .is_err()
        {
            return;
        }
        debug.locations = Some(request);
    }

    pub(super) fn inline_marks(&self, path: &Path, id: u64) -> Vec<InlineMark> {
        let debug = &self.debug;
        if debug.settings.inline.is_empty() && debug.state.breakpoint_locations.is_empty() {
            return vec![];
        }
        let file = debug.source_path(path.to_owned());
        let state = &debug.state;
        let mut marks = BTreeMap::new();
        let verified = state.verified_inline.get(&file);
        if let Some(rows) = debug.settings.inline.get(&file) {
            for (&at, options) in rows {
                let kind = if options.disabled || debug.muted {
                    InlineKind::Disabled
                } else if options.triggered_by.is_some_and(|parent| {
                    debug.client.is_none()
                        || state.triggered.get(&options.point_id) != Some(&parent)
                }) {
                    InlineKind::Waiting
                } else if debug.client.is_some() && !verified.is_some_and(|v| v.contains(&at)) {
                    InlineKind::Pending
                } else {
                    InlineKind::Active
                };
                marks.insert(at, kind);
            }
        }
        if !debug.hide_inline_candidates
            && state.supports_breakpoint_locations
            && let Some(request) = &debug.locations
            && let Some(asked) = request.lines.get(&file)
            && let Some(candidates) = state.breakpoint_locations.get(&file)
            && let Some(d) = self.tabs.docs.iter().find(|d| d.id == id && !d.dirty())
        {
            let mut bodies = d.text.split('\n').enumerate().peekable();
            let mut sorted = candidates.clone();
            sorted.sort_unstable();
            sorted.dedup();
            for (line, col) in sorted {
                if asked.binary_search(&line).is_err() || marks.contains_key(&(line, col)) {
                    continue;
                }
                while bodies.peek().is_some_and(|(n, _)| *n + 1 < line) {
                    bodies.next();
                }
                let Some(&(_, body)) = bodies.peek() else {
                    break;
                };
                let first = body.len() - body.trim_start().len();
                let first = body[..first].encode_utf16().count() + 1;
                let last = body.trim_end().encode_utf16().count();
                let later = debug.settings.inline.get(&file).is_some_and(|rows| {
                    rows.range((line, first + 1)..=(line, usize::MAX))
                        .next()
                        .is_some()
                });
                if col > last || (col <= first && !later) || !valid_column(body, col) {
                    continue;
                }
                if col == first
                    && debug
                        .points
                        .get(&file)
                        .is_some_and(|v| v.binary_search(&line).is_ok())
                {
                    continue;
                }
                marks.insert((line, col), InlineKind::Candidate);
            }
        }
        marks
            .into_iter()
            .map(|((line, column), kind)| InlineMark { line, column, kind })
            .collect()
    }

    pub(super) fn install_inline(
        &mut self,
        path: PathBuf,
        line: usize,
        column: usize,
        options: PointOptions,
    ) -> Result<(), String> {
        if line == 0 || column == 0 {
            return Err("Select a source position first".into());
        }
        let path = self.debug.source_path(path);
        if let Some(d) = self
            .tabs
            .docs
            .iter()
            .find(|d| d.path.as_ref().is_some_and(|p| same_path(p, &path)))
            && !d
                .text
                .split('\n')
                .nth(line - 1)
                .is_some_and(|body| valid_column(body, column))
        {
            return Err("The source position is no longer available".into());
        }
        let mut next = Configuration::from(&self.debug);
        if !options.disabled
            && self
                .debug
                .source_options(&path, line, Some(column))
                .is_none_or(|p| p.disabled)
        {
            next.muted = false;
        }
        next.put(&path, line, Some(column), options);
        self.commit_breakpoints(next, None)
    }

    pub(in crate::app) fn toggle_inline(
        &mut self,
        path: PathBuf,
        line: usize,
        column: usize,
    ) -> Result<(), String> {
        if self.diff_open() {
            return Err("Open a source file to set a breakpoint".into());
        }
        let path = self.debug.source_path(path);
        let mut next = Configuration::from(&self.debug);
        if let Some(rows) = next.settings.inline.get_mut(&path)
            && rows.remove(&(line, column)).is_some()
        {
            if rows.is_empty() {
                next.settings.inline.remove(&path);
            }
            self.commit_breakpoints(next, None)
        } else {
            self.install_inline(path, line, column, PointOptions::default())
        }
    }

    pub(in crate::app) fn set_inline_enabled(
        &mut self,
        path: PathBuf,
        line: usize,
        column: usize,
        enabled: bool,
    ) -> Result<(), String> {
        let mut point = self
            .debug
            .source_options(&path, line, Some(column))
            .ok_or("Inline breakpoint changed")?;
        point.disabled = !enabled;
        self.install_inline(path, line, column, point)
    }

    pub(in crate::app) fn inline_action(
        &mut self,
        serial: u64,
        path: PathBuf,
        line: usize,
        column: usize,
        point: PointOptions,
        enable: Option<bool>,
    ) -> Result<(), String> {
        if serial != self.debug.serial
            || self
                .debug
                .source_options(&path, line, Some(column))
                .as_ref()
                != Some(&point)
        {
            return Err("Inline breakpoint changed. Select it again.".into());
        }
        if let Some(enable) = enable {
            self.set_inline_enabled(path, line, column, enable)
        } else {
            self.toggle_inline(path, line, column)
        }
    }

    pub(in crate::app) fn press_inline(
        &mut self,
        peer: bool,
        mark: InlineMark,
    ) -> Result<(), String> {
        let doc = if peer {
            self.panes.other
        } else {
            self.tabs.active
        };
        let path = self
            .tabs
            .docs
            .iter()
            .find(|d| Some(d.id) == doc)
            .and_then(|d| d.path.clone())
            .ok_or("Select a saved file first")?;
        let path = self.debug.source_path(path);
        let (line, column) = (mark.line, mark.column);
        let point = self.debug.source_options(&path, line, Some(column));
        match point {
            Some(o) if o.disabled => self.set_inline_enabled(path, line, column, true),
            None if mark.kind != InlineKind::Candidate => {
                Err("Breakpoint changed. Try again.".into())
            }
            Some(_) if mark.kind == InlineKind::Candidate => {
                Err("Candidate changed. Try again.".into())
            }
            _ => self.toggle_inline(path, line, column),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GutterAction::*;

    #[test]
    fn choose_column_from_gutter_edit_and_run_without_affecting_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let file = root.join("test.rs");
        std::fs::write(&file, "a(); b();").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(file.clone(), Some((1, 1))).unwrap();
        app.cmd("debugBreak").unwrap();
        for c in [1, 6] {
            app.toggle_inline(file.clone(), 1, c).unwrap();
        }
        let id = app.open_gutter(false, 1, 15., 25.).unwrap();
        app.act(Action::Gutter(id, Column(6))).unwrap();
        let menu = app.ui.gutter.get_untracked().unwrap();
        assert_eq!(menu.column, Some(6));
        app.act(Action::Gutter(menu.id, Condition)).unwrap();
        app.act(Action::Filter("n > 2".into())).unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(app.debug.settings.inline[&file][&(1, 6)].condition, "n > 2");
        assert!(app.source_run_target(&file, 1, Some(6)).is_err());
        assert!(app.source_run_target(&file, 1, Some(1)).is_ok());
        assert!(app.debug.options(&file, 1).condition.is_empty());
        assert!(
            app.debug.settings.inline[&file][&(1, 1)]
                .condition
                .is_empty()
        );
    }

    #[test]
    fn candidates_are_bound_to_requested_clean_lines_and_do_not_replace_user_points() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let file = root.join("demo.rs");
        std::fs::write(&file, "  🦀 x(); y();   \nsecond();").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(file.clone(), Some((1, 1))).unwrap();
        app.cmd("debugBreak").unwrap();
        app.toggle_inline(file.clone(), 1, 6).unwrap();
        app.debug.state.supports_breakpoint_locations = true;
        app.debug.locations = Some(Request {
            serial: 1,
            phase: Phase::Paused,
            restart: 0,
            stop: 1,
            lines: app.debug.points.clone(),
        });
        app.debug.state.breakpoint_locations.insert(
            file.clone(),
            vec![(1, 3), (1, 4), (1, 6), (1, 11), (1, 11), (1, 16), (2, 3)],
        );
        let id = app.tabs.active.unwrap();
        let rows = app.inline_marks(&file, id);
        assert_eq!(
            rows.iter().map(|m| (m.column, m.kind)).collect::<Vec<_>>(),
            [(6, InlineKind::Active), (11, InlineKind::Candidate)]
        );
        app.press_inline(false, rows[1]).unwrap();
        assert!(app.debug.settings.inline[&file].contains_key(&(1, 11)));
        assert!(app.press_inline(false, rows[1]).is_err());
    }
}
