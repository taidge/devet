//! One marker session per window. A row index is only meaningful at the epoch
//! that produced it. Keep the actual issue for revalidation and stale previews.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use ui::marker_ui::{Marker, required_rows};

#[cfg(test)]
#[path = "marker_navigation_tests.rs"]
mod tests;

const EXPIRED: &str = "The problem changed. Select a current diagnostic.";
static SERIAL: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(super) struct Navigation {
    active: Option<Active>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Range {
    Filtered,
    File,
    Workspace,
}

struct Active {
    scope: Range,
    epoch: u64,
    row: Option<usize>,
    issue: Issue,
    doc: u64,
    revision: u64,
    cursor: Location,
    card: Marker,
}

fn contains(issue: &Issue, at: &Location) -> bool {
    issue.at.path == at.path
        && (issue.at.line, issue.at.column) <= (at.line, at.column)
        && (at.line, at.column) <= issue.end.max((issue.at.line, issue.at.column))
}

fn level(severity: u8) -> &'static str {
    match severity {
        1 => "Error",
        2 => "Warning",
        3 => "Info",
        _ => "Hint",
    }
}

impl Panel {
    fn order(&self, scope: Range, file: Option<&Path>) -> Vec<usize> {
        if scope == Range::Filtered {
            return self.view.matched.clone();
        }
        let mut rows: Vec<_> = (0..self.rows.len())
            .filter(|&i| {
                let d = &self.rows[i];
                d.severity <= 3 && (scope != Range::File || Some(d.at.path.as_path()) == file)
            })
            .collect();
        let by_position = self.filter.by_position;
        rows.sort_unstable_by_key(|&i| {
            let d = &self.rows[i];
            (
                &d.at.path,
                if by_position { 0 } else { d.severity },
                d.at.line,
                d.at.column,
                d.end,
                d.severity,
                i,
            )
        });
        rows
    }

    fn resolve(&self, issue: &Issue, previous: Option<usize>) -> Option<usize> {
        if let Some(index) = previous
            && self.rows.get(index) == Some(issue)
        {
            return Some(index);
        }
        if let Some(index) = self.rows.iter().position(|d| d == issue) {
            return Some(index);
        }
        // A message may be refined after a background check. Only accept a
        // single replacement at the exact range from the same provider/code.
        let mut same = self.rows.iter().enumerate().filter(|(_, d)| {
            d.at == issue.at
                && d.end == issue.end
                && d.source == issue.source
                && d.code == issue.code
                && d.severity == issue.severity
        });
        let (index, _) = same.next()?;
        same.next().is_none().then_some(index)
    }
}

impl App {
    // The pane owns the reservation, the problem list owns its lifetime.
    // Remove it before swapping views or before painting a different document.
    pub(in crate::app) fn detach_marker(&mut self) -> bool {
        let Some(current) = self.problems.navigation.active.take() else {
            return false;
        };
        self.release_preview(current.doc);
        for ui in self.ui.marker {
            set(ui.data, None);
        }
        true
    }

    pub(in crate::app) fn close_marker(&mut self) -> bool {
        if !self.detach_marker() {
            return false;
        }
        self.render(false);
        true
    }

    pub(in crate::app) fn prepare_marker(&mut self) {
        let Some(current) = self.problems.navigation.active.as_ref() else {
            return;
        };
        if self
            .tabs
            .current()
            .is_none_or(|doc| doc.id != current.doc || doc.revision != current.revision)
            || self.diff_open()
            || self.terminal_editor_id().is_some()
            || self
                .location()
                .is_none_or(|at| at != current.cursor && !contains(&current.issue, &at))
        {
            self.detach_marker();
            return;
        }
        let line = current.cursor.line;
        let rows = required_rows(self.preview_width(), self.bounds.height, &current.card);
        self.reserve_preview(Preview::Marker, line, rows);
    }

    pub(in crate::app) fn sync_marker(&mut self) {
        if self.problems.navigation.active.is_none() {
            return;
        }
        let frame = self.preview_frame(Preview::Marker);
        ui::peek_zone_ui::present(
            self.ui.marker.map(|pane| pane.data),
            self.panes.right,
            frame,
            &mut self.problems.navigation.active.as_mut().unwrap().card,
            |card, frame| {
                card.bounds = frame.bounds;
                card.offset = frame.offset;
                card.full_height = frame.full_height;
            },
        );
    }

    pub(super) fn reconcile_marker(&mut self) {
        let Some(mut current) = self.problems.navigation.active.take() else {
            return;
        };
        let opening = current.card.token == 0;
        let measure = |card: &Marker| required_rows(self.preview_width(), self.bounds.height, card);
        let previous = measure(&current.card);
        let panel = &self.problems;
        let row = panel.resolve(&current.issue, current.row);
        let order = panel.order(current.scope, Some(&current.issue.at.path));
        let item = row.and_then(|i| {
            order
                .iter()
                .position(|n| *n == i)
                .map(|position| (i, position))
        });
        current.epoch = panel.epoch;
        current.row = item.map(|(i, _)| i);
        current.card.token = SERIAL.fetch_add(1, Ordering::Relaxed);
        current.card.stale = item.is_none();
        if let Some((i, position)) = item {
            let issue = &panel.rows[i];
            let card = &mut current.card;
            card.title = format!(
                "{} · {} of {}",
                level(issue.severity),
                position + 1,
                order.len()
            );
            card.detail = describe(
                &self.root,
                &issue.at,
                format!("{} {}", issue.source, issue.code).trim(),
            );
            card.message = issue.message.clone();
            card.can_fix = issue.source != "Task";
            card.related = issue
                .related
                .iter()
                .map(|(at, msg)| (describe(&self.root, at, ""), msg.clone()))
                .collect();
            current.issue = issue.clone();
        }
        let resized = measure(&current.card) != previous;
        self.problems.navigation.active = Some(current);
        if opening || resized {
            // A background report must never pull a scrolled reader back to the caret.
            self.render(opening);
        } else {
            self.sync_marker();
        }
    }

    fn reveal_problem_row(&mut self, index: usize) {
        let p = &mut self.problems;
        if p.collapsed.remove(&p.rows[index].at.path) {
            self.filter_problems(Some(Row::Marker(index)), true);
        } else if let Some(position) = p
            .view
            .rows
            .iter()
            .position(|row| *row == Row::Marker(index))
        {
            p.selected = position;
            self.publish_problems(true);
        }
    }

    pub(super) fn preview_problem(&mut self, index: usize) -> Result<(), String> {
        self.show_marker(index, Range::Filtered, None)
    }

    pub(in crate::app) fn preview_diagnostic(
        &mut self,
        at: Location,
        diagnostic: &Diagnostic,
    ) -> Result<(), String> {
        let index = self
            .problems
            .rows
            .iter()
            .position(|d| {
                d.at.path == at.path
                    && d.at.line == diagnostic.line
                    && d.at.column == diagnostic.column
                    && d.end == (diagnostic.end_line, diagnostic.end_column)
                    && d.message == diagnostic.message
                    && d.source == diagnostic.source
                    && d.severity == diagnostic.severity
            })
            .ok_or(EXPIRED)?;
        self.show_marker(
            index,
            if diagnostic.severity > 3 {
                Range::Filtered
            } else {
                Range::File
            },
            Some(at),
        )
    }

    fn show_marker(
        &mut self,
        index: usize,
        scope: Range,
        at: Option<Location>,
    ) -> Result<(), String> {
        let issue = self.problems.rows.get(index).ok_or(EXPIRED)?.clone();
        let target = at.unwrap_or_else(|| issue.at.clone());
        self.detach_preview();
        self.dismiss_hover();
        self.reveal_problem_row(index);
        if self.panes.other.is_some()
            && self.panes.other != self.tabs.active
            && self.tabs.find_path(&target.path) == self.panes.other
        {
            self.focus_pane(!self.panes.right);
        }
        if self.location().as_ref() != Some(&target)
            || self.diff_open()
            || self.terminal_editor_id().is_some()
        {
            self.navigate(target.clone());
        } else {
            self.focus(Focus::Code);
            self.render(true);
        }
        let Some(cursor) = self.location().filter(|l| l.path == target.path) else {
            return Ok(());
        };
        let Some(d) = self.tabs.current() else {
            return Ok(());
        };
        let card = Marker {
            token: 0,
            bounds: Default::default(),
            offset: 0.,
            full_height: 0.,
            severity: issue.severity,
            title: level(issue.severity).into(),
            detail: describe(&self.root, &issue.at, &issue.source),
            message: issue.message.clone(),
            related: Vec::new(),
            stale: false,
            can_fix: false,
        };
        self.status(label(&issue.message));
        self.problems.navigation.active = Some(Active {
            scope,
            epoch: self.problems.epoch,
            row: Some(index),
            issue,
            doc: d.id,
            revision: d.revision,
            cursor,
            card,
        });
        self.reconcile_marker();
        Ok(())
    }

    fn cycle_marker(&mut self, scope: Range, back: bool) -> Result<(), String> {
        self.sync_problem_file();
        let current = self.location();
        let panel = &self.problems;
        let order = panel.order(scope, current.as_ref().map(|loc| loc.path.as_path()));
        let len = order.len();
        if len == 0 {
            self.close_marker();
            self.status(if scope == Range::File {
                "No problems in this file"
            } else if self.problems.rows.is_empty() {
                "No problems reported"
            } else {
                "No matching problems"
            });
            return Ok(());
        }
        let selected = panel
            .navigation
            .active
            .as_ref()
            .filter(|s| s.epoch == panel.epoch && s.scope == scope && !s.card.stale)
            .and_then(|s| s.row)
            .and_then(|row| order.iter().position(|&n| n == row));
        let mut anchor = None;
        let index = if let Some(position) = selected {
            order[if back {
                (position + len - 1) % len
            } else {
                (position + 1) % len
            }]
        } else if scope == Range::Filtered {
            problems::next(&panel.rows, &order, current.as_ref(), back).ok_or(EXPIRED)?
        } else if let Some(at) = current {
            // Locate the caret in the same UTF-16 space used by diagnostics.
            // Zero-width markers also cover the word surrounding their start.
            let line = self.tabs.current().and_then(|d| {
                let byte = self.editors.get(&d.id)?.head;
                let prefix = &d.text[..byte];
                Some(prefix.rsplit_once('\n').map_or(prefix, |(_, s)| s))
            });
            let found = order.iter().position(|&i| {
                let d = &panel.rows[i];
                contains(d, &at)
                    || d.at.path == at.path
                        && d.at.line == at.line
                        && d.end == (d.at.line, d.at.column)
                        && line.is_some_and(|line| same_word(line, d.at.column, at.column))
            });
            if let Some(pos) = found {
                anchor = Some(at);
                order[pos]
            } else {
                let pos = order
                    .iter()
                    .position(|&i| {
                        let pos = &panel.rows[i].at;
                        (&pos.path, pos.line, pos.column) >= (&at.path, at.line, at.column)
                    })
                    .unwrap_or(len);
                order[if back {
                    (pos + len - 1) % len
                } else {
                    pos % len
                }]
            }
        } else {
            order[if back { len - 1 } else { 0 }]
        };
        self.show_marker(index, scope, anchor)
    }

    pub(in crate::app) fn marker_command(&mut self, cmd: &str) -> Result<(), String> {
        match cmd {
            "closeMarkersNavigation" => {
                if self.close_marker() {
                    self.focus(Focus::Code);
                }
                return Ok(());
            }
            "nextProblem" | "prevProblem" => {
                return self.cycle_marker(Range::Filtered, cmd == "prevProblem");
            }
            "editor.action.marker.next" | "editor.action.marker.prev" => {
                return self.cycle_marker(Range::File, cmd.ends_with("prev"));
            }
            "editor.action.marker.nextInFiles" | "editor.action.marker.prevInFiles" => {
                return self.cycle_marker(Range::Workspace, cmd.ends_with("prevInFiles"));
            }
            "editor.action.marker.show" => {
                let at = self.location().ok_or("Open a file to view a problem")?;
                let d = self
                    .ui
                    .viewport
                    .diagnostic_at(at.line, at.column)
                    .ok_or("No problem at the cursor")?;
                return self.preview_diagnostic(at, &d);
            }
            _ => {}
        }
        let (token, op) = cmd
            .strip_prefix("problemPeek:")
            .and_then(|s| s.split_once(':'))
            .ok_or(EXPIRED)?;
        let current = self.problems.navigation.active.as_ref().ok_or(EXPIRED)?;
        if token.parse::<u64>().ok() != Some(current.card.token)
            || self
                .tabs
                .current()
                .is_none_or(|doc| doc.id != current.doc || doc.revision != current.revision)
        {
            return Err(EXPIRED.into());
        }
        match op {
            "close" => {
                self.close_marker();
                self.focus(Focus::Code);
            }
            "prev" | "next" => return self.cycle_marker(current.scope, op == "prev"),
            "copy" => {
                arboard::Clipboard::new()
                    .and_then(|mut c| c.set_text(current.issue.message.clone()))
                    .map_err(|e| format!("Clipboard: {e}"))?;
                self.status("Problem message copied");
            }
            _ if current.card.stale => return Err(EXPIRED.into()),
            "fix" if current.card.can_fix => {
                self.close_marker();
                self.focus(Focus::Code);
                self.cmd("codeActions")?;
            }
            "panel" => {
                let row = current.row.ok_or(EXPIRED)?;
                self.close_marker();
                self.panel_command("showProblems")?;
                if !self.problems.view.matched.contains(&row) {
                    self.problem_command("problemClear")?;
                }
                self.reveal_problem_row(row);
                self.focus(Focus::Problems);
            }
            _ => {
                let index = op
                    .strip_prefix("related:")
                    .and_then(|n| n.parse::<usize>().ok())
                    .ok_or(EXPIRED)?;
                let loc = current.issue.related.get(index).ok_or(EXPIRED)?.0.clone();
                let path = dunce::canonicalize(&loc.path).map_err(|e| e.to_string())?;
                if !path.starts_with(&self.root) || !path.is_file() {
                    return Err("Related location is outside the workspace".into());
                }
                self.close_marker();
                self.navigate(Location { path, ..loc });
            }
        }
        Ok(())
    }
}

fn same_word(prefix: &str, start: usize, caret: usize) -> bool {
    let count = prefix
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .map(char::len_utf16)
        .sum::<usize>();
    start < caret && start >= caret.saturating_sub(count)
}
