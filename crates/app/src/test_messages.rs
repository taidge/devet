//! A retained message stays attached to its original run and case. Reading a
//! historical failure never promotes it to a current editor decoration.
use super::*;
use devet_testing::{
    results::{History, Record},
    results_view::message_detail,
};
use ui::test_peek_ui::HistoryRow;

const HISTORY_PAGE: usize = 16;
const EMPTY: &str = "No retained test messages";
const CHANGED: &str = "Source changed since this test ran. View the message in Test Results";

fn history_subjects(history: &History) -> Vec<Subject> {
    history
        .runs()
        .iter()
        .flat_map(|run| {
            history
                .message_cases(run.id)
                .into_iter()
                .map(move |case| Subject { run: run.id, case })
        })
        .collect()
}

fn history_rows(
    history: &History,
    current: Subject,
    page: Option<usize>,
) -> Result<Vec<HistoryRow>, String> {
    let entries = history_subjects(history);
    let selected = entries.iter().position(|s| *s == current).ok_or(STALE)?;
    let start = page
        .unwrap_or(selected / HISTORY_PAGE)
        .checked_mul(HISTORY_PAGE)
        .filter(|start| *start < entries.len())
        .ok_or(STALE)?;
    let mut rows = Vec::new();
    let pager = |name: &str, dest: usize| HistoryRow {
        label: name.into(),
        detail: String::new(),
        selected: false,
        op: format!("list.{dest}"),
    };
    if start > 0 {
        rows.push(pager("Newer Test Messages", start / HISTORY_PAGE - 1));
    }
    for &subject in entries.iter().skip(start).take(HISTORY_PAGE) {
        let run = history.get(subject.run).ok_or(STALE)?;
        let case = &run.cases[subject.case];
        let outcome = &history.outcomes(subject.run)[subject.case];
        rows.push(HistoryRow {
            label: format!("#{} · {}", run.id, case.name),
            detail: format!("{:?} · {} · {}", outcome.state, case.package, case.target),
            selected: current == subject,
            op: format!("pick.{}.{}", run.id, subject.case),
        });
    }
    if start + HISTORY_PAGE < entries.len() {
        rows.push(pager("Older Test Messages", start / HISTORY_PAGE + 1));
    }
    Ok(rows)
}

// A panic may point into a helper that was not part of discovery. In that
// case anchor the peek at the original declaration, keeping the reported
// path visible in the text. Never attach to another version of a source.
fn source_version(record: &Record, path: &Path) -> Result<Option<u64>, String> {
    let mut keys = record
        .cases
        .iter()
        .filter(|c| c.path == path)
        .map(|c| c.source_key);
    let first = keys.next();
    if keys.any(|key| Some(key) != first) {
        return Err(CHANGED.into());
    }
    Ok(first)
}

impl App {
    pub(in crate::app::tasks) fn checked_test_source(
        &self,
        record: &Record,
        path: &Path,
        line: usize,
    ) -> Result<PathBuf, String> {
        self.test_source_text(record, path, line)
            .map(|_| path.to_owned())
    }
    pub(in crate::app::tasks) fn test_source_text(
        &self,
        record: &Record,
        path: &Path,
        line: usize,
    ) -> Result<String, String> {
        let source = work_file(&self.root, path)
            .filter(|p| p == path)
            .ok_or("Test source unavailable in this workspace")?;
        let key = source_version(record, &source)?;
        let disk = workspace::read(&source)?;
        let disk_key = source_key(&disk);
        if line == 0
            || line > disk.lines().count().max(1)
            || key.is_some_and(|key| disk_key != key)
            || self.tabs.docs.iter().any(|d| {
                d.path.as_ref() == Some(&source) && (d.dirty() || source_key(&d.text) != disk_key)
            })
        {
            return Err(CHANGED.into());
        }
        Ok(disk)
    }

    pub(in crate::app::tasks) fn peek_result_message(
        &mut self,
        request: &str,
    ) -> Result<(), String> {
        let mut parts = request.split(':');
        let run = parts.next().and_then(|s| s.parse().ok()).ok_or(STALE)?;
        let mut next = || {
            parts
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or(STALE)
        };
        let (case, message, page) = (next()?, next()?, next()?);
        if parts.next().is_some() {
            return Err(STALE.into());
        }
        self.show_message(Subject { run, case }, Some(message), page)
    }

    pub(super) fn show_message(
        &mut self,
        subject: Subject,
        requested: Option<usize>,
        page: usize,
    ) -> Result<(), String> {
        let history = &self.jobs.tests.history;
        let record = history.get(subject.run).ok_or(STALE)?;
        let case = record.cases.get(subject.case).ok_or(STALE)?;
        let messages = history.messages(subject.run, subject.case);
        let index =
            requested.unwrap_or_else(|| messages.iter().rposition(|m| m.error).unwrap_or(0));
        let message = messages.get(index).ok_or(STALE)?;
        let (path, line, column) = match &message.location {
            Some((path, line, col)) if source_version(record, path)?.is_some() => {
                (path, *line, *col)
            }
            _ if case.has_source() => (&case.path, case.line, 1),
            _ => {
                return Err(
                    "This compiled test has no source anchor. Open its message in the editor."
                        .into(),
                );
            }
        };
        let path = self.checked_test_source(record, path, line)?;
        let key = source_version(record, &path)?.ok_or(CHANGED)?;
        let (panel, next_page) =
            message_detail(history, subject.run, subject.case, index, page).ok_or(STALE)?;
        let list = self
            .jobs
            .test_editor
            .history_visible
            .then(|| history_rows(history, subject, None))
            .transpose()?;
        let total = messages.len();
        let requested_rows = self
            .jobs
            .test_editor
            .peek
            .as_ref()
            .and_then(|p| p.requested_rows);
        self.detach_preview();
        self.close_test_snapshot();
        let open = self.tabs.find_path(&path);
        if open.is_some() && self.tabs.active != open && self.panes.other == open {
            self.focus_pane(!self.panes.right);
        }
        self.hide_suggestions();
        self.dismiss_hover();
        if open.is_none()
            || open != self.tabs.active
            || self.diff_open()
            || self.terminal_editor_id().is_some()
        {
            if let Err(error) = self.open(path.clone(), Some((line, column))) {
                // The checked source may have disappeared in the meantime.
                // Paint the removal of the previous reservation, too.
                self.render(false);
                return Err(error);
            }
        } else {
            let (doc, ed) = self.active().ok_or(STALE)?;
            ed.jump(doc, line, column, false);
            self.focus(Focus::Code);
        }
        let d = self
            .tabs
            .current()
            .filter(|d| {
                d.path.as_ref() == Some(&path)
                    && !d.dirty()
                    && source_key(&d.text) == key
                    && line <= d.line_count()
            })
            .ok_or(STALE)?;
        let editor = &mut self.jobs.test_editor;
        editor.token += 1;
        let page_label = if page != 0 || next_page {
            format!("Page {} · ", page + 1)
        } else {
            String::new()
        };
        let body = Peek {
            token: editor.token,
            title: panel.title,
            detail: format!(
                "Run #{} · Message {}/{} · {page_label}{}:{line}",
                subject.run,
                index + 1,
                total,
                relative(&self.root, &path)
            ),
            lines: panel.lines,
            bounds: Default::default(),
            offset: 0.,
            full_height: 0.,
            multiple: editor.index.failures().len() > 1,
            history: list,
            messages: total > 1,
            previous_page: page != 0,
            next_page,
        };
        editor.peek = Some(ActivePeek {
            doc: d.id,
            path,
            revision: d.revision,
            line,
            subject,
            message: index,
            page,
            body,
            requested_rows,
        });
        self.render(true);
        Ok(())
    }

    fn peek_cursor(&self) -> Option<(Subject, usize, usize)> {
        if let Some(peek) = &self.jobs.test_editor.peek {
            return Some((peek.subject, peek.message, peek.page));
        }
        let tests = &self.jobs.tests;
        if self
            .ui
            .tools
            .panel_kind
            .with_untracked(|kind| kind == "test-results")
        {
            let (run, case, index, page) = tests.browser.selected_message(&tests.history)?;
            return Some((Subject { run, case }, index, page));
        }
        None
    }

    pub(super) fn toggle_peek_history(&mut self) -> Result<(), String> {
        if self.jobs.test_editor.peek.is_none() {
            if let Some((s, i, page)) = self.peek_cursor() {
                self.show_message(s, Some(i), page)?;
            } else {
                let subject = history_subjects(&self.jobs.tests.history)
                    .into_iter()
                    .next()
                    .ok_or(EMPTY)?;
                self.show_message(subject, None, 0)?;
            }
            return self.set_peek_history(true, None);
        }
        self.set_peek_history(!self.jobs.test_editor.history_visible, None)
    }

    fn set_peek_history(&mut self, visible: bool, page: Option<usize>) -> Result<(), String> {
        if !self
            .jobs
            .test_editor
            .peek
            .as_ref()
            .is_some_and(|p| self.valid_test_peek(p))
        {
            return Err(STALE.into());
        }
        let editor = &mut self.jobs.test_editor;
        let peek = editor.peek.as_mut().ok_or(STALE)?;
        peek.body.history = visible
            .then(|| history_rows(&self.jobs.tests.history, peek.subject, page))
            .transpose()?;
        editor.history_visible = visible;
        editor.token += 1;
        peek.body.token = editor.token;
        self.render(false);
        Ok(())
    }

    // Toolbar arrows stay in the selected case. Global navigation continues
    // across the other cases and runs when it reaches the first/last message.
    pub(super) fn cycle_message(&mut self, previous: bool, local: bool) -> Result<(), String> {
        let h = &self.jobs.tests.history;
        let cursor = self.peek_cursor();
        if let Some((s, i, _)) = cursor {
            let n = h.messages(s.run, s.case).len();
            if i >= n {
                return Err(STALE.into());
            }
            if local || (previous && i > 0) || (!previous && i + 1 < n) {
                let next = if previous {
                    (i + n - 1) % n
                } else {
                    (i + 1) % n
                };
                return self.show_message(s, Some(next), 0);
            }
        }
        let subjects = history_subjects(h);
        let n = subjects.len();
        if n == 0 {
            return Err(EMPTY.into());
        }
        let current = cursor.and_then(|(s, _, _)| subjects.iter().position(|item| *item == s));
        let subject = subjects[if previous {
            (current.unwrap_or(0) + n - 1) % n
        } else {
            current.map_or(0, |i| (i + 1) % n)
        }];
        let index = if previous {
            h.messages(subject.run, subject.case)
                .len()
                .checked_sub(1)
                .ok_or(STALE)?
        } else {
            0
        };
        self.show_message(subject, Some(index), 0)
    }

    pub(super) fn peek_action(&mut self, key: &str) -> Result<(), String> {
        let (op, token) = key.split_once(':').ok_or(STALE)?;
        let token: u64 = token.parse().map_err(|_| STALE)?;
        let peek = self
            .jobs
            .test_editor
            .peek
            .as_ref()
            .filter(|p| {
                p.body.token == token
                    && self.valid_test_peek(p)
                    && self.preview_frame(Preview::Test).is_some()
            })
            .ok_or(STALE)?;
        let ActivePeek {
            subject,
            message,
            page,
            ..
        } = *peek;
        match op {
            "close" => {
                self.close_test_peek();
            }
            "prev" | "next" if peek.body.multiple => self.cycle_failure(op == "prev")?,
            "prevMessage" | "nextMessage" if peek.body.messages => {
                self.cycle_message(op == "prevMessage", true)?
            }
            "prevPage" if peek.body.previous_page => {
                self.show_message(subject, Some(message), page - 1)?
            }
            "nextPage" if peek.body.next_page => {
                self.show_message(subject, Some(message), page + 1)?
            }
            "history" => self.toggle_peek_history()?,
            "run" | "debug" => self.result_command(&format!(
                "testing.results.{op}:{}:case:{}",
                subject.run, subject.case
            ))?,
            "results" => {
                let s = &mut self.jobs.tests;
                s.browser
                    .select_message(&s.history, subject.run, subject.case, message, page)?;
                self.close_test_peek();
                self.show_results();
            }
            op if peek
                .body
                .history
                .as_ref()
                .is_some_and(|rows| rows.iter().any(|r| r.op == op)) =>
            {
                if let Some(page) = op.strip_prefix("list.") {
                    self.set_peek_history(true, Some(page.parse().map_err(|_| STALE)?))?;
                } else {
                    let (run, case) = op
                        .strip_prefix("pick.")
                        .and_then(|s| s.split_once('.'))
                        .ok_or(STALE)?;
                    self.show_message(
                        Subject {
                            run: run.parse().map_err(|_| STALE)?,
                            case: case.parse().map_err(|_| STALE)?,
                        },
                        None,
                        0,
                    )?;
                }
            }
            _ => return Err(STALE.into()),
        }
        Ok(())
    }
}
