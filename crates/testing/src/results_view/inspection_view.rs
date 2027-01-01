//! The editor always peeks the original message page. The panel can project
//! that same immutable message as an aligned assertion or a stack trace.
use super::*;
use crate::inspection::{Assertion, Frame};
use similar::{Algorithm, capture_diff_deadline};
use std::{
    ops::Range,
    path::{Component, Path},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

const PAGE: usize = 48;

#[derive(Default)]
pub(super) enum View {
    #[default]
    Text,
    Stack(usize),
    // Keep this one alignment until we leave it. A timeout must not make a
    // page boundary move between a click and a repaint.
    Diff(usize, Vec<DiffRow>),
}

pub(super) enum Move {
    Message(usize, usize),
    Text,
    Stack,
    Diff,
    Page(usize),
}

impl Browser {
    pub(super) fn view_for(&self, id: u64) -> &View {
        if self.id == Some(id) {
            &self.view
        } else {
            &View::Text
        }
    }

    pub(super) fn navigate_message(
        &mut self,
        history: &History,
        run: &Record,
        command: &str,
    ) -> Result<(), String> {
        let id = run.id;
        let tree = Tree::new(run, history.outcomes(id), self.failures);
        let (Subject::Test(case), case_page) = self.selection(&tree, run) else {
            return Err(STALE.into());
        };
        let message = self.message_page(history, id, case).ok_or(STALE)?;
        // Only accept an operation still presented for this exact selection.
        // In particular an old Next button cannot also advance a new page.
        let movement = message
            .navigation(id, case, self.view_for(id))
            .into_iter()
            .find(|(button, _)| button.command == command)
            .ok_or(STALE)?
            .1;
        match movement {
            Move::Message(index, page) => {
                return self.select_message(history, id, case, index, page);
            }
            Move::Text => self.view = View::Text,
            Move::Stack => self.view = View::Stack(0),
            Move::Diff => {
                let values = message.inspection.assertion.as_ref().ok_or(STALE)?;
                self.view = View::Diff(0, align(values));
            }
            Move::Page(next) => match &mut self.view {
                View::Text => return Err(STALE.into()),
                View::Stack(page) | View::Diff(page, _) => *page = next,
            },
        }
        self.id = Some(id);
        self.subject = Subject::Test(case);
        self.case_page = case_page;
        self.output_page = None;
        self.message = Some((message.index, message.page));
        Ok(())
    }
}

impl MessagePage {
    pub(super) fn navigation(&self, run: u64, case: usize, view: &View) -> Vec<(Button, Move)> {
        let (mode, page, pages) = match view {
            View::Text => ("text", self.page, self.pages),
            View::Stack(p) => ("stack", *p, self.inspection.frames.len().div_ceil(PAGE)),
            View::Diff(p, rows) => ("diff", *p, rows.len().div_ceil(PAGE)),
        };
        let prefix = format!(
            "{PREFIX}{run}:message:{case}:{}:{}:{mode}:{page}",
            self.index, self.page
        );
        let mut buttons = Vec::new();
        let mut add = |label: &str, icon: &'static str, movement: Move| {
            let action = match &movement {
                Move::Message(i, p) => format!("select:{i}:{p}"),
                Move::Text => "text".to_owned(),
                Move::Stack => "stack".to_owned(),
                Move::Diff => "diff".to_owned(),
                Move::Page(p) => format!("page:{p}"),
            };
            buttons.push((button(label, icon, format!("{prefix}:{action}")), movement));
        };
        if self.index > 0 {
            add(
                "Previous Test Message",
                "chevron-up",
                Move::Message(self.index - 1, 0),
            );
        }
        if self.index + 1 < self.count {
            add(
                "Next Test Message",
                "chevron-down",
                Move::Message(self.index + 1, 0),
            );
        }
        if !matches!(view, View::Text) {
            add("Show Test Message", "comment", Move::Text);
        }
        if self.inspection.assertion.is_some() && !matches!(view, View::Diff(..)) {
            add("Compare Assertion Values", "diff", Move::Diff);
        }
        if !self.inspection.frames.is_empty() && !matches!(view, View::Stack(_)) {
            add("Show Test Call Stack", "callstack", Move::Stack);
        }
        let (previous, next) = match view {
            View::Text => ("Previous Message Page", "Next Message Page"),
            View::Stack(_) => ("Previous Stack Page", "Next Stack Page"),
            View::Diff(..) => ("Previous Diff Page", "Next Diff Page"),
        };
        let go = |p| match view {
            View::Text => Move::Message(self.index, p),
            _ => Move::Page(p),
        };
        if page > 0 {
            add(previous, "chevron-left", go(page - 1));
        }
        if page + 1 < pages {
            add(next, "chevron-right", go(page + 1));
        }
        buttons
    }

    pub(super) fn inspect_panel(&self, panel: &mut Panel, run: &Record, case: usize, view: &View) {
        let id = run.id;
        let prefix = format!("testing.results.inspect:{id}:{case}:{}", self.index);
        panel.tools.push(button(
            "Open Test Message in Editor",
            "file-code",
            format!("{prefix}:text"),
        ));
        match view {
            View::Text => {
                if self.error && self.inspection.frames.is_empty() && run.status != Status::Running
                {
                    panel.tools.push(button(
                        "Rerun with Backtrace",
                        "debug-rerun",
                        format!("testing.results.trace:{id}:case:{case}"),
                    ));
                }
            }
            View::Diff(page, rows) => {
                panel.title.push_str(&format!(
                    " · Left ↔ Right {}/{}",
                    page + 1,
                    rows.len().div_ceil(PAGE)
                ));
                for (label, icon, suffix) in [
                    ("Open Left Value", "arrow-left", "left"),
                    ("Copy Left Value", "copy", "copyLeft"),
                    ("Open Right Value", "arrow-right", "right"),
                    ("Copy Right Value", "copy", "copyRight"),
                ] {
                    panel
                        .tools
                        .push(button(label, icon, format!("{prefix}:{suffix}")));
                }
                let visible = rows.iter().skip(page * PAGE).take(PAGE).cloned().collect();
                panel.inspection = Some(InspectionView::Diff(visible));
            }
            View::Stack(page) => {
                let frames = &self.inspection.frames;
                let root = &run.cases[case].root;
                panel.title.push_str(&format!(
                    " · Call Stack {}/{}",
                    page + 1,
                    frames.len().div_ceil(PAGE)
                ));
                let visible = frames
                    .iter()
                    .enumerate()
                    .skip(page * PAGE)
                    .take(PAGE)
                    .map(|(i, frame)| frame_row(root, frame, &prefix, i))
                    .collect();
                panel.inspection = Some(InspectionView::Stack(visible));
            }
        }
    }
}

// Lexical prefilter only. Opening the file must still canonicalize it and
// validate the workspace, source generation and position in the workbench.
fn relative_frame<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    let path = dunce::simplified(path);
    let root = dunce::simplified(root);
    let relative = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let raw = relative.to_str()?;
    if raw.starts_with(['/', '\\'])
        || raw.contains([':', '<', '>', '|', '?', '*'])
        || raw.chars().any(char::is_control)
        || raw.split(['/', '\\']).any(|part| part == "..")
        || relative.file_name().is_none()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(relative)
}

fn frame_row(root: &Path, frame: &Frame, prefix: &str, index: usize) -> FrameRow {
    let mut row = FrameRow {
        label: clean(&frame.label, WIDTH),
        detail: String::new(),
        preview: None,
        open: None,
    };
    if let Some((path, line, col)) = &frame.location {
        let relative = relative_frame(root, path);
        let display = relative.unwrap_or(path.as_path());
        row.detail = format!("{}:{line}:{col}", clean(&display.to_string_lossy(), WIDTH));
        if relative.is_some() && *line != 0 && *col != 0 {
            row.preview = Some(format!("{prefix}:preview:{index}"));
            row.open = Some(format!("{prefix}:frame:{index}"));
        }
    }
    row
}

// Inspection bounds the decoded values to 64 KiB and 16384 lines per side.
// Diff complete lines first, then split long display cells. Keep trailing
// blank lines so a final newline is a visible insertion or deletion.
fn align(values: &Assertion) -> Vec<DiffRow> {
    let left: Vec<_> = values.left.split('\n').collect();
    let right: Vec<_> = values.right.split('\n').collect();
    let deadline = Instant::now() + Duration::from_millis(20);
    let ops = capture_diff_deadline(
        Algorithm::Myers,
        &left[..],
        0..left.len(),
        &right[..],
        0..right.len(),
        Some(deadline),
    );
    let mut rows = Vec::new();
    for op in ops {
        let (mut old, mut new) = (op.old_range(), op.new_range());
        while !old.is_empty() || !new.is_empty() {
            let old_line = old.next().map(|i| (i + 1, left[i]));
            let new_line = new.next().map(|i| (i + 1, right[i]));
            let mut a = cells(old_line, new_line.map(|(_, s)| s));
            let mut b = cells(new_line, old_line.map(|(_, s)| s));
            while a.remaining.is_some() || b.remaining.is_some() {
                rows.push(DiffRow {
                    left: a.take(),
                    right: b.take(),
                });
            }
        }
    }
    rows
}

struct Cells<'a> {
    number: usize,
    remaining: Option<&'a str>,
    offset: usize,
    changed: Option<Range<usize>>,
}

fn cells<'a>(line: Option<(usize, &'a str)>, other: Option<&str>) -> Cells<'a> {
    let original = line.map(|(_, text)| text);
    let changed = match (original, other) {
        (Some(a), Some(b)) if a != b => {
            // Compute the common prefix and a non-overlapping suffix by
            // Unicode scalar value, never by an arbitrary UTF-8 byte prefix.
            let prefix = a
                .chars()
                .zip(b.chars())
                .take_while(|(x, y)| x == y)
                .map(|(ch, _)| ch.len_utf8())
                .sum::<usize>();
            let suffix = a[prefix..]
                .chars()
                .rev()
                .zip(b[prefix..].chars().rev())
                .take_while(|(x, y)| x == y)
                .map(|(ch, _)| ch.len_utf8())
                .sum::<usize>();
            Some(prefix..a.len() - suffix)
        }
        (Some(a), None) => Some(0..a.len()),
        _ => None,
    };
    Cells {
        number: line.map_or(0, |(number, _)| number),
        remaining: original,
        offset: 0,
        changed,
    }
}

impl Cells<'_> {
    fn take(&mut self) -> Option<DiffCell> {
        let rest = self.remaining.take()?;
        let (text, tail) = rest.split_at(rest.floor_char_boundary(WIDTH.min(rest.len())));
        let start = self.offset;
        let end = start + text.len();
        self.offset = end;
        self.remaining = (!tail.is_empty()).then_some(tail);
        let changed = self.changed.as_ref().and_then(|r| {
            if r.is_empty()
                && r.start >= start
                && (r.start < end || r.start == end && tail.is_empty())
            {
                let caret = r.start - start;
                Some(caret..caret)
            } else if r.end > start && r.start < end && !r.is_empty() {
                Some(r.start.max(start) - start..r.end.min(end) - start)
            } else {
                None
            }
        });
        Some(DiffCell {
            number: self.number,
            text: text.to_owned(),
            changed,
        })
    }
}
