//! Semantic selection and linked editing each operate on a frozen selection.
//! Keep requests separate from the completion picker and avoid polling idle views.
use super::*;
use crate::lsp::navigation::{self, MAX_SELECTION_POSITIONS};
use serde_json::Value;
use std::{
    ops::Range,
    time::{Duration, Instant},
};

type Point = (usize, usize);

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    doc: u64,
    revision: u64,
    path: Option<PathBuf>,
    right: bool,
    cursors: Vec<(usize, usize)>,
}

fn cursors(ed: &Editor) -> impl Iterator<Item = (usize, usize)> + '_ {
    std::iter::once((ed.anchor, ed.head)).chain(ed.secondary().iter().map(|c| (c.anchor, c.head)))
}

impl Snapshot {
    fn new(app: &App) -> Option<Self> {
        let doc = app.tabs.current()?;
        let ed = app.editors.get(&doc.id)?;
        Some(Self {
            doc: doc.id,
            revision: doc.revision,
            path: doc.path.clone(),
            right: app.panes.right,
            cursors: cursors(ed).collect(),
        })
    }
    fn current(&self, app: &App) -> bool {
        app.focus == Focus::Code
            && !app.diff_open()
            && app.panes.right == self.right
            && app.tabs.current().is_some_and(|doc| {
                doc.id == self.doc && doc.revision == self.revision && doc.path == self.path
            })
            && app.editors.get(&self.doc).is_some_and(|ed| {
                cursors(ed).eq(self.cursors.iter().copied())
                    && !ed.snippet_active(app.tabs.current().unwrap())
            })
    }
    // Several heads may share a very long line. Visit the text in ascending
    // byte order once and put the UTF-16 positions back in cursor order.
    fn positions(&self, doc: &Document, ed: &Editor) -> Vec<Point> {
        let mut positions = vec![(0, 0); self.cursors.len()];
        let mut heads: Vec<_> = self
            .cursors
            .iter()
            .enumerate()
            .map(|(i, (_, head))| (*head, i))
            .collect();
        heads.sort_unstable();
        let (mut line, mut col, mut byte) = (usize::MAX, 0, 0);
        for (head, i) in heads {
            let row = ed.folds().line_of(head);
            if row != line {
                line = row;
                col = 0;
                byte = ed.folds().start(row).unwrap_or(0);
            }
            col += doc.text[byte..head].encode_utf16().count();
            byte = head;
            positions[i] = (line, col);
        }
        positions
    }
}

#[derive(Clone, Copy)]
enum Task {
    Expand(usize),
    Link { manual: bool },
}
struct Request {
    token: u64,
    session: u64,
    snapshot: Snapshot,
    positions: Vec<Point>,
    task: Task,
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<Request>,
    // Don't query an unchanged position again, including after Escape.
    last: Option<(Snapshot, Option<u64>)>,
    wake: Option<u64>,
    deadline: Option<Instant>,
    #[cfg(test)]
    pub(super) semantic_heads: usize,
}

#[cfg(test)]
impl State {
    pub(super) fn waiting(&self) -> bool {
        self.pending.is_some()
    }
}

fn json_position(&(line, character): &Point) -> Value {
    json!({"line":line,"character":character})
}

fn semantic_ranges(
    doc: &Document,
    ed: &Editor,
    value: &Value,
    positions: &[Point],
) -> Option<Vec<Vec<Range<usize>>>> {
    let chains = navigation::selection_ranges(value, positions).ok()?;
    if chains.iter().all(Vec::is_empty) {
        return None;
    }
    let decode = highlights::byte_ranges(doc, ed, chains.iter().flatten());
    chains
        .iter()
        .map(|chain| chain.iter().map(&decode).collect())
        .collect()
}

fn apply_links(doc: &Document, ed: &mut Editor, value: &Value) -> Result<(), String> {
    let result = navigation::linked_ranges(value)?.ok_or("No linked ranges here")?;
    let decode = highlights::byte_ranges(doc, ed, result.ranges.iter());
    let spans = result
        .ranges
        .iter()
        .map(decode)
        .collect::<Option<Vec<_>>>()
        .ok_or("Invalid linked range in document")?;
    ed.begin_linked(doc, spans, result.pattern)
}

impl App {
    fn selection_server(&self, task: Task) -> Option<&Session> {
        let d = self.tabs.current()?;
        let file = self.services.tracked.get(&d.id)?;
        if d.revision != file.revision || d.path.as_ref() != Some(&file.path) {
            return None;
        }
        let s = self.services.servers.get(&file.language)?;
        let supported = match task {
            Task::Link { .. } => s.navigation.linked,
            Task::Expand(_) => s.navigation.selection,
        };
        (s.state == "Ready" && supported).then_some(s)
    }

    fn cancel_selection_request(&mut self) {
        if let Some(p) = self.services.selection.pending.take()
            && let Some(s) = self.services.servers.values().find(|s| s.id == p.session)
        {
            s.client.cancel(p.token);
        }
        self.services.selection.deadline = None;
    }

    fn send_selection(&mut self, task: Task) -> bool {
        let Some(s) = self.selection_server(task) else {
            return false;
        };
        let Some(d) = self.tabs.current() else {
            return false;
        };
        let ed = &self.editors[&d.id];
        if ed.selection_count() > MAX_SELECTION_POSITIONS {
            return false;
        }
        let Some(snapshot) = Snapshot::new(self) else {
            return false;
        };
        let Some(uri) = d.path.as_ref().and_then(|p| Url::from_file_path(p).ok()) else {
            return false;
        };
        let positions = snapshot.positions(d, ed);
        let mut params = json!({"textDocument":{"uri":uri.as_str()}});
        let method = match task {
            Task::Expand(_) => {
                params["positions"] = Value::Array(positions.iter().map(json_position).collect());
                "textDocument/selectionRange"
            }
            Task::Link { .. } => {
                params["position"] = json_position(&positions[0]);
                "textDocument/linkedEditingRange"
            }
        };
        let token = semantic::background_token();
        s.client.request(token, method, params);
        self.services.selection.pending = Some(Request {
            session: s.id,
            token,
            snapshot,
            task,
            positions,
        });
        true
    }

    fn step_smart(&mut self, forward: bool, count: usize, ranges: Option<&[Vec<Range<usize>>]>) {
        let subwords = !self.services.skip_subwords;
        let whitespace = !self.services.skip_whitespace;
        if let Some((d, ed)) = self.active() {
            for _ in 0..count {
                if !ed.smart_select_with_options(d, forward, ranges, subwords, whitespace) {
                    break;
                }
            }
        }
        self.render(true);
    }

    fn pending_current(&self) -> bool {
        self.services.selection.pending.as_ref().is_some_and(|p| {
            p.snapshot.current(self)
                && self
                    .selection_server(p.task)
                    .is_some_and(|s| s.id == p.session)
        })
    }

    pub(super) fn selection_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        if !self
            .services
            .selection
            .pending
            .as_ref()
            .is_some_and(|p| p.token == token && p.session == session)
        {
            return false;
        }
        let current = self.pending_current();
        let p = self.services.selection.pending.take().unwrap();
        if !current {
            return true;
        }
        let Some((doc, ed)) = self.active() else {
            return true;
        };
        match p.task {
            Task::Expand(count) => {
                let ranges = result
                    .as_ref()
                    .ok()
                    .and_then(|v| semantic_ranges(doc, ed, v, &p.positions));
                #[cfg(test)]
                {
                    self.services.selection.semantic_heads = ranges
                        .as_ref()
                        .map_or(0, |chains| chains.iter().filter(|c| !c.is_empty()).count());
                }
                self.step_smart(true, count, ranges.as_deref());
            }
            Task::Link { manual } => {
                let result = result
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|v| apply_links(doc, ed, v));
                if let Err(error) = result
                    && manual
                {
                    self.status(error);
                }
                self.render(false);
            }
        }
        true
    }

    fn stop_linked(&mut self) {
        self.cancel_selection_request();
        if let Some((_, ed)) = self.active() {
            ed.cancel_linked();
        }
        // Escape also suppresses the automatic query until the caret moves.
        self.services.selection.last = self.auto_position();
    }

    pub(in crate::app) fn cancel_range_action(&mut self) -> bool {
        if self.services.selection.pending.is_none()
            && self.services.selection.deadline.is_none()
            && !self
                .active()
                .is_some_and(|(d, ed)| !ed.linked_ranges(d).is_empty())
        {
            return false;
        }
        self.stop_linked();
        self.status("Ready");
        self.render(false);
        true
    }

    pub(in crate::app) fn selection_command(&mut self, cmd: &str) -> Result<(), String> {
        if self.diff_open() {
            return Err("Close the read-only diff first".into());
        }
        self.hide_suggestions();
        self.focus(Focus::Code);
        match cmd {
            "toggleLinkedEditing" => {
                self.stop_linked();
                self.services.linked_auto = !self.services.linked_auto;
                self.services.selection.last = None;
                self.status(if self.services.linked_auto {
                    "Automatic linked editing on"
                } else {
                    "Automatic linked editing off"
                });
            }
            "toggleSelectSubwords" | "toggleSelectWhitespace" => {
                let (option, label) = if cmd == "toggleSelectSubwords" {
                    (&mut self.services.skip_subwords, "Select subwords")
                } else {
                    (
                        &mut self.services.skip_whitespace,
                        "Select surrounding whitespace",
                    )
                };
                *option = !*option;
                let enabled = !*option;
                self.cancel_selection_request();
                for ed in self.editors.values_mut() {
                    ed.reset_smart();
                }
                self.status(format!("{label} {}", if enabled { "on" } else { "off" }));
            }
            "cancelLinkedEditing" => self.stop_linked(),
            "linkedEditing" => {
                self.stop_linked();
                let (doc, ed) = self.active().ok_or("Open a document first")?;
                if ed.selection_count() != 1 {
                    return Err("Linked editing requires one cursor".into());
                }
                ed.resync(doc);
                ed.snippet_cancel();
                ed.reset_smart();
                if !self.send_selection(Task::Link { manual: true }) {
                    let (doc, ed) = self.active().unwrap();
                    let result = ed.begin_linked_tags(doc);
                    self.render(false);
                    return result;
                }
            }
            "expandSelection" | "shrinkSelection" => {
                let forward = cmd == "expandSelection";
                if self.pending_current()
                    && let Some(Request {
                        task: Task::Expand(steps),
                        ..
                    }) = &mut self.services.selection.pending
                {
                    // Consume fast key repeats in the original cursor snapshot.
                    if forward {
                        *steps = (*steps + 1).min(128);
                    } else {
                        *steps -= 1;
                    }
                    if *steps == 0 {
                        self.cancel_selection_request();
                    }
                    return Ok(());
                }
                self.stop_linked();
                let (doc, ed) = self.active().ok_or("Open a document first")?;
                ed.resync(doc);
                ed.snippet_cancel();
                if forward && !ed.smart_valid(doc) && self.send_selection(Task::Expand(1)) {
                    return Ok(());
                }
                self.step_smart(forward, 1, None);
                return Ok(());
            }
            _ => return Err("Unknown selection command".into()),
        }
        self.render(false);
        Ok(())
    }

    fn auto_position(&self) -> Option<(Snapshot, Option<u64>)> {
        if !self.services.linked_auto || self.focus != Focus::Code || self.diff_open() {
            return None;
        }
        let d = self.tabs.current()?;
        let ed = self.editors.get(&d.id)?;
        if ed.selection_count() != 1
            || ed.head != ed.anchor
            || ed.snippet_active(d)
            || ed.smart_valid(d)
        {
            return None;
        }
        let session = self
            .selection_server(Task::Link { manual: false })
            .map(|s| s.id);
        if session.is_none() && !matches!(d.language.as_str(), "HTML" | "XML" | "JSX" | "TSX") {
            return None;
        }
        Some((Snapshot::new(self)?, session))
    }

    pub(in crate::app) fn update_selection(&mut self) {
        if self.services.selection.pending.is_some() && !self.pending_current() {
            self.cancel_selection_request();
        }
        if let Some((doc, ed)) = self.active() {
            if !ed.smart_valid(doc) {
                ed.reset_smart();
            }
            if !ed.linked_ranges(doc).is_empty() {
                return;
            }
            ed.cancel_linked();
        }
        if self.services.selection.pending.is_some() || !self.services.linked_auto {
            return;
        }
        let next = self.auto_position();
        let state = &mut self.services.selection;
        if state.last == next {
            return;
        }
        state.last = next;
        state.deadline = state
            .last
            .as_ref()
            .map(|_| Instant::now() + Duration::from_millis(130));
        self.schedule_link();
    }

    // At most one sleeper per burst. Further keystrokes only move the deadline.
    fn schedule_link(&mut self) {
        let state = &mut self.services.selection;
        let Some(deadline) = state.deadline else {
            return;
        };
        if state.wake.is_some() {
            return;
        }
        let token = semantic::background_token();
        state.wake = Some(token);
        let bus = self.bus.clone();
        thread::spawn(move || {
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            bus.post(Message::AutoLink(token));
        });
    }

    pub(in crate::app) fn auto_link_tick(&mut self, token: u64) {
        let state = &mut self.services.selection;
        if state.wake != Some(token) {
            return;
        }
        state.wake = None;
        let Some(deadline) = state.deadline else {
            return;
        };
        if deadline > Instant::now() {
            self.schedule_link();
            return;
        }
        state.deadline = None;
        if self.auto_position() != self.services.selection.last
            || self.services.selection.pending.is_some()
        {
            return;
        }
        if !self.send_selection(Task::Link { manual: false })
            && let Some((d, ed)) = self.active()
            && ed.begin_linked_tags(d).is_ok()
        {
            self.render(false);
        }
    }
}

#[cfg(test)]
#[path = "selection_service_tests.rs"]
mod tests;
