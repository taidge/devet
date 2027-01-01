//! Editor decorations are bound to a saved document revision and a scan.
//! A click originating in recycled rows must never target a different test.
use super::*;
use devet_testing::decorations::{Index, Projection, Subject, source_key};
use editor_options::OpenTestPeek;
use ui::test_peek_ui::{Peek, required_rows};
const STALE: &str = "Test or file changed. Refresh tests and try again";
const NO_ERROR: &str = "No current test failure here";
#[path = "test_messages.rs"]
mod messages;

#[derive(Default)]
pub(super) struct Decorations {
    index: Index,
    pub(super) generation: u64,
    pub(super) token: u64,
    // Only the two mounted editors can contribute decorations.
    keys: [Option<(u64, u64, u64)>; 2],
    hidden: bool,
    peek: Option<ActivePeek>,
    history_visible: bool,
}
impl Decorations {
    pub(super) fn source_key(&mut self, doc: &Document, peer: bool) -> u64 {
        let id = doc.id;
        let cache = &mut self.keys[peer as usize];
        let key = if let Some((old, rev, key)) = *cache
            && old == id
            && rev == doc.revision
        {
            key
        } else {
            let key = source_key(&doc.text);
            *cache = Some((id, doc.revision, key));
            key
        };

        key
    }
}
struct ActivePeek {
    doc: u64,
    path: PathBuf,
    revision: u64,
    line: usize,
    subject: Subject,
    message: usize,
    page: usize,
    body: Peek,
    requested_rows: Option<usize>,
}

impl App {
    pub(in crate::app) fn discover_editor_tests(&mut self, save: bool) {
        let suite = &self.jobs.tests;
        if self.jobs.continuous.active()
            || self.main_bus.is_some()
            || !save
                && (suite.ready || suite.pending.is_some() || self.editor_options.no_test_gutter)
        {
            return;
        }
        let Some(path) = self.tabs.current().and_then(|d| d.path.as_deref()) else {
            return;
        };
        if !path.starts_with(&self.root)
            || !path.extension().is_some_and(|e| e == "rs")
            || !path
                .ancestors()
                .skip(1)
                .take_while(|p| p.starts_with(&self.root))
                .any(|p| p.join("Cargo.toml").is_file())
        {
            return;
        }
        if self.jobs.tests.pending.is_some()
            || self
                .jobs
                .tests
                .history
                .runs()
                .front()
                .is_some_and(|r| r.status == devet_testing::results::Status::Running)
        {
            self.jobs.tests.rescan |= save;
        } else {
            let _ = self.scan_tests("");
        }
    }

    pub(super) fn invalidate_test_marks(&mut self) {
        let detached = self.detach_test_peek();
        let marks = &mut self.jobs.test_editor;
        marks.index = Index::default();
        marks.generation += 1;
        self.ui.viewport.test_marks(None);
        self.ui.peer.test_marks(None);
        if detached
            || self.tabs.active.is_some()
                && self.jobs.tests.ready
                && !self.jobs.tests.cases.is_empty()
        {
            self.render(false);
        }
    }

    pub(super) fn refresh_test_marks(&mut self) {
        let s = &mut self.jobs.tests;
        if !std::mem::take(&mut s.marks_dirty) {
            return;
        }
        let marks = &mut self.jobs.test_editor;
        marks.generation += 1;
        marks.index = Index::build(&s.cases, &s.history);
        self.detach_test_peek();
        if self.tabs.active.is_some() {
            self.render(false);
        }
    }

    pub(in crate::app) fn sync_test_marks(&mut self, peer: bool) {
        let (view, id) = if peer {
            (self.ui.peer, self.panes.other)
        } else {
            (self.ui.viewport, self.tabs.active)
        };
        view.coverage_marks(self.coverage_projection(id, peer));
        let marks = &mut self.jobs.test_editor;
        let projection = id.and_then(|id| {
            if !self.jobs.tests.ready || self.jobs.tests.cases.is_empty() {
                return None;
            }
            let doc = self.tabs.docs.iter().find(|d| d.id == id && !d.dirty())?;
            let path = doc.path.as_ref()?;
            let key = marks.source_key(doc, peer);
            let file = marks.index.file(path, key)?;
            Some(Projection {
                doc: id,
                revision: doc.revision,
                generation: marks.generation * 2 + u64::from(self.panes.right ^ peer),
                file,
                gutter: !self.editor_options.no_test_gutter,
                inline: !marks.hidden,
            })
        });
        view.test_marks(projection);
    }

    fn test_mark(&self, doc: u64, line: usize) -> Option<devet_testing::decorations::Mark> {
        if !self.jobs.tests.ready
            || (self.tabs.active != Some(doc) && self.panes.other != Some(doc))
        {
            return None;
        }
        let d = self.tabs.docs.iter().find(|d| d.id == doc && !d.dirty())?;
        self.jobs
            .test_editor
            .index
            .file(d.path.as_ref()?, source_key(&d.text))?
            .lines
            .get(&line)
            .cloned()
    }

    pub(in crate::app) fn test_gutter_info(
        &self,
        doc: u64,
        line: usize,
    ) -> Option<(u64, usize, bool)> {
        if self.editor_options.no_test_gutter || self.jobs.tests.cases.is_empty() {
            return None;
        }
        let mark = self.test_mark(doc, line)?;
        Some((
            self.jobs.test_editor.generation,
            mark.ids.len(),
            !mark.failures.is_empty() || !mark.messages.is_empty(),
        ))
    }

    pub(in crate::app) fn test_line_action(
        &mut self,
        doc: u64,
        line: usize,
        op: &str,
    ) -> Result<(), String> {
        let mark = self.test_mark(doc, line).ok_or(STALE)?;
        if op == "peek" {
            let subject = *mark
                .messages
                .first()
                .or(mark.failures.first())
                .ok_or(NO_ERROR)?;
            return self.open_test_peek(subject);
        }
        let ids = mark.ids;
        let first = *ids.first().ok_or(STALE)?;
        match op {
            "run" if self.editor_options.test_gutter_menu => {
                let peer = self.tabs.active != Some(doc);
                let (view, r) = if peer {
                    (self.ui.peer, self.panes.bounds)
                } else {
                    (self.ui.viewport, self.bounds)
                };
                let y = view.line_anchor(line).ok_or(STALE)?;
                self.open_gutter(peer, line, r.x + 38., r.y + y + viewport::LINE)?;
            }
            "run" | "review" | "debug" | "coverage" => {
                let s = &self.jobs.tests;
                let case = &s.cases[first];
                let source = work_file(&self.root, &case.path).ok_or(STALE)?;
                if source_key(&workspace::read(&source)?) != case.source_key {
                    return Err(STALE.into());
                }
                let policy = if ids.len() == 1 {
                    IgnorePolicy::Explicit
                } else {
                    IgnorePolicy::Respect
                };
                if op == "coverage" || (op == "run" && self.editor_options.test_gutter_coverage) {
                    return self.review_coverage(s.version, ids, policy, false);
                }
                if op == "debug" || (op == "run" && self.editor_options.test_gutter_debug) {
                    return self.review_debug_tests(s.version, ids, policy);
                }
                self.review_tests(s.version, ids, policy, false)?;
            }
            "reveal" => {
                let s = &mut self.jobs.tests;
                let selected = &s.cases[first];
                s.collapsed.retain(|&id| {
                    let c = &s.cases[id];
                    c.path != selected.path
                        || c.manifest != selected.manifest
                        || c.target != selected.target
                });
                s.reveal = Some(first);
                self.panel = "testing";
                self.layout();
                self.test_rows();
                self.render(false);
            }
            _ => return Err(STALE.into()),
        }
        Ok(())
    }

    fn valid_test_peek(&self, peek: &ActivePeek) -> bool {
        self.tabs.current().is_some_and(|d| {
            d.id == peek.doc
                && d.revision == peek.revision
                && d.path.as_ref() == Some(&peek.path)
                && !d.dirty()
        }) && self.jobs.tests.history.get(peek.subject.run).is_some()
            && !self.diff_open()
            && self.terminal_editor_id().is_none()
    }

    pub(in crate::app) fn detach_test_peek(&mut self) -> bool {
        let Some(peek) = self.jobs.test_editor.peek.take() else {
            return false;
        };
        self.release_preview(peek.doc);
        for ui in self.ui.test_peek {
            set(ui.data, None);
        }
        true
    }

    pub(in crate::app) fn close_test_peek(&mut self) -> bool {
        if !self.detach_test_peek() {
            return false;
        }
        self.render(false);
        true
    }

    pub(in crate::app) fn prepare_test_peek(&mut self) {
        let Some(peek) = &self.jobs.test_editor.peek else {
            return;
        };
        if !self.valid_test_peek(peek) {
            self.detach_test_peek();
            return;
        }
        let rows = required_rows(
            self.preview_width(),
            self.bounds.height,
            &peek.body,
            peek.requested_rows,
        );
        self.reserve_preview(Preview::Test, peek.line, rows);
    }

    // Visibility belongs to the viewport, not the lifetime of the message.
    // Its anchor or the top of the widget may be well above the painted rows.
    pub(in crate::app) fn sync_test_peek(&mut self) {
        if self.jobs.test_editor.peek.is_none() {
            return;
        }
        let frame = self.preview_frame(Preview::Test);
        ui::peek_zone_ui::present(
            self.ui.test_peek.map(|pane| pane.data),
            self.panes.right,
            frame,
            &mut self.jobs.test_editor.peek.as_mut().unwrap().body,
            |card, frame| {
                card.bounds = frame.bounds;
                card.offset = frame.offset;
                card.full_height = frame.full_height;
            },
        );
    }

    pub(in crate::app) fn test_peek_sash(&self) -> Option<(u64, Rect, usize)> {
        let peek = self.jobs.test_editor.peek.as_ref()?;
        let frame = self.preview_frame(Preview::Test)?;
        let r = frame.bounds;
        if !self.valid_test_peek(peek) || frame.offset + r.height < frame.full_height {
            return None;
        }
        let sash = Rect {
            x: self.bounds.x + r.x,
            y: self.bounds.y + r.y + r.height - 4.,
            width: r.width,
            height: 4.,
        };
        Some((
            peek.body.token,
            sash,
            (frame.full_height / viewport::LINE) as usize,
        ))
    }

    pub(in crate::app) fn resize_test_peek(&mut self, token: u64, rows: usize) -> bool {
        let Some(peek) = self.jobs.test_editor.peek.as_ref() else {
            return false;
        };
        if peek.body.token != token || !(6..=34).contains(&rows) || !self.valid_test_peek(peek) {
            return false;
        }
        // Keep a live drag even when its handle has just scrolled out of view.
        if peek.requested_rows != Some(rows) {
            self.jobs.test_editor.peek.as_mut().unwrap().requested_rows = Some(rows);
            self.render(false);
        }
        true
    }

    fn open_test_peek(&mut self, subject: Subject) -> Result<(), String> {
        self.show_message(subject, None, 0)
    }

    fn cycle_failure(&mut self, previous: bool) -> Result<(), String> {
        let sites = self.jobs.test_editor.index.failures();
        if sites.is_empty() {
            return Err(NO_ERROR.into());
        }
        let n = sites.len();
        let current = self
            .jobs
            .test_editor
            .peek
            .as_ref()
            .and_then(|peek| sites.iter().position(|s| s.0 == peek.subject));
        let i = if previous {
            (current.unwrap_or(0) + n - 1) % n
        } else {
            current.map_or(0, |i| (i + 1) % n)
        };
        self.show_message(sites[i].0, None, 0)
    }

    pub(super) fn maybe_peek_failure(&mut self, id: u64, continuous: bool) {
        let setting = self.editor_options.open_test_peek;
        if setting == OpenTestPeek::Never
            || (continuous && !self.editor_options.auto_run_peek)
            || self.diff_open()
            || self.process_open()
            || self.terminal_editor_id().is_some()
            || self.review.is_some()
            || !self.ui.palette.with_untracked(String::is_empty)
        {
            return;
        }
        let sites = self.jobs.test_editor.index.failures();
        if let Some(i) = sites.iter().position(|(subject, path, _, _)| {
            subject.run == id
                && (setting == OpenTestPeek::Anywhere
                    || self.tabs.find_path(path).is_some_and(|doc| {
                        Some(doc) == self.tabs.active || Some(doc) == self.panes.other
                    }))
        }) {
            let _ = self.show_message(sites[i].0, None, 0);
        }
    }

    pub(in crate::app) fn test_editor_command(&mut self, cmd: &str) -> Result<(), String> {
        match cmd {
            "testing.toggleInlineTestOutput" => {
                let hidden = !self.jobs.test_editor.hidden;
                self.jobs.test_editor.hidden = hidden;
                self.jobs.test_editor.generation += 1;
                self.render(false);
                self.status(if hidden {
                    "Inline test output hidden"
                } else {
                    "Inline test output enabled"
                });
                return Ok(());
            }
            "editor.closeTestPeek" => {
                self.close_test_peek();
                return Ok(());
            }
            "testing.goToNextMessage" | "testing.goToPreviousMessage" => {
                return self.cycle_message(cmd == "testing.goToPreviousMessage", false);
            }
            "testing.toggleTestingPeekHistory" => return self.toggle_peek_history(),
            "testing.nextTestFailure" => return self.cycle_failure(false),
            "testing.previousTestFailure" => return self.cycle_failure(true),
            "testing.openOutputPeek"
            | "vscode.peekTestError"
            | "testing.runAtCursor"
            | "testing.debugAtCursor"
            | "testing.coverageAtCursor" => {
                let (doc, ed) = self.active().ok_or("Open a test source file first")?;
                let (id, line) = (doc.id, ed.cursor(doc).0);
                let op = if cmd == "testing.coverageAtCursor" {
                    "coverage"
                } else if cmd == "testing.debugAtCursor" {
                    "debug"
                } else if cmd == "testing.runAtCursor" {
                    "review"
                } else {
                    "peek"
                };
                return self.test_line_action(id, line, op);
            }
            _ => {}
        }
        if let Some(key) = cmd.strip_prefix("testing.peek.") {
            return self.peek_action(key);
        }
        let (op, raw) = cmd
            .strip_prefix("testing.editor.")
            .and_then(|s| s.split_once(':'))
            .ok_or(STALE)?;
        let mut parts = raw.split(':');
        let mut next = || {
            parts
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or(STALE)
        };
        let (id, rev, generation, line) = (
            next()?,
            next()?,
            next()?,
            usize::try_from(next()?).map_err(|_| STALE)?,
        );
        if parts.next().is_some()
            || !matches!(op, "run" | "peek")
            || self.diff_open()
            || self.terminal_editor_id().is_some()
            || self.process_open()
            || !self.ui.palette.with_untracked(String::is_empty)
            || self.jobs.test_editor.generation != generation / 2
            || !self
                .tabs
                .docs
                .iter()
                .any(|d| d.id == id && d.revision == rev)
            || (op == "run" && self.editor_options.no_test_gutter)
            || (op == "peek" && self.jobs.test_editor.hidden)
        {
            return Err(STALE.into());
        }
        let right = generation % 2 != 0;
        let peer = right != self.panes.right;
        if (if peer {
            self.panes.other
        } else {
            self.tabs.active
        }) != Some(id)
        {
            return Err(STALE.into());
        }
        if peer && (op == "peek" || self.editor_options.test_gutter_menu) {
            self.focus_pane(right);
        }
        self.test_line_action(id, line, op)
    }
}

#[cfg(test)]
#[path = "test_editor_tests.rs"]
mod tests;

impl Decorations {
    pub(super) fn peek_command(&self, id: usize) -> Option<String> {
        let Subject { run, case } = self.index.failure(id)?;
        Some(format!("vscode.peekTestError:{id}:{run}:{case}"))
    }
}

impl App {
    // Recheck the exact request. A stale control must not open another run,
    // even when the replacement case shares its name and declaration line.
    pub(in crate::app) fn peek_failure_by_id(&mut self, command: &str) -> Result<(), String> {
        let id = command
            .strip_prefix("vscode.peekTestError:")
            .and_then(|key| key.split_once(':'))
            .and_then(|(id, _)| id.parse::<usize>().ok())
            .ok_or(STALE)?;
        let marks = &self.jobs.test_editor;
        if !self.jobs.tests.ready || marks.peek_command(id).as_deref() != Some(command) {
            return Err(STALE.into());
        }
        self.open_test_peek(marks.index.failure(id).ok_or(STALE)?)
    }
}
