//! Result selection and bounded presentation, independent of the GUI.
use super::{
    Case, Outcome, State,
    results::{CoverageKey, CoverageScope, History, Record, Status},
};
use std::collections::BTreeMap;

mod inspection_view;
use inspection_view::View;

#[derive(Default)]
pub struct Browser {
    id: Option<u64>,
    subject: Subject,
    failures: bool,
    case_page: usize,
    output_page: Option<usize>,
    // None follows the latest error, or the first captured output.
    message: Option<(usize, usize)>,
    view: View,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Panel {
    pub heading: String,
    pub actions: Vec<Button>,
    pub rows: Vec<Row>,
    pub title: String,
    pub tools: Vec<Button>,
    pub lines: Vec<Line>,
    pub inspection: Option<InspectionView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum InspectionView {
    Stack(Vec<FrameRow>),
    Diff(Vec<DiffRow>),
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FrameRow {
    pub label: String,
    pub detail: String,
    pub preview: Option<String>,
    pub open: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiffRow {
    pub left: Option<DiffCell>,
    pub right: Option<DiffCell>,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiffCell {
    pub number: usize,
    pub text: String,
    /// Changed UTF-8 byte range. None denotes an unchanged cell.
    pub changed: Option<std::ops::Range<usize>>,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Button {
    pub label: String,
    pub icon: &'static str,
    pub command: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Row {
    pub label: String,
    /// Total for this exact run, Cargo target or test. Pager rows and scopes
    /// without a retained report have no badge.
    pub coverage: Option<u8>,
    pub depth: u8,
    pub selected: bool,
    pub style: &'static str,
    pub command: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Line {
    pub text: String,
    pub style: &'static str,
}
const PREFIX: &str = "testing.results.view:";
const RUNS: usize = 8;
const CASES: usize = 40;
const OUTPUT: usize = 112;
const WIDTH: usize = 1024;
const STALE: &str = "Test result is no longer available";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Subject {
    #[default]
    Automatic,
    Run,
    Target(usize),
    Test(usize),
}

fn failed(state: State) -> bool {
    matches!(state, State::Failed | State::Errored)
}

fn state(state: State) -> (&'static str, &'static str) {
    match state {
        State::Queued => ("Queued", "running"),
        State::Running => ("Running", "running"),
        State::Passed => ("Passed", "passed"),
        State::Failed => ("Failed", "failed"),
        State::Errored => ("Errored", "failed"),
        State::Skipped => ("Skipped", "skipped"),
        State::Cancelled => ("Cancelled", "skipped"),
    }
}

fn run_state(record: &Record) -> (&'static str, &'static str) {
    match record.status {
        Status::Running => state(State::Running),
        Status::Cancelled => state(State::Cancelled),
        Status::Passed => state(State::Passed),
        Status::Failed => state(State::Failed),
    }
}

fn run_title(record: &Record) -> String {
    let mode = if record.debug {
        " · Debug"
    } else if record.coverage {
        " · Coverage"
    } else {
        ""
    };
    format!("Run #{}{mode}", record.id)
}

fn clean(s: &str, limit: usize) -> String {
    let end = s.floor_char_boundary(limit.min(s.len()));
    let mut result = s[..end].replace(char::is_control, " ");
    if end < s.len() {
        result.push('…');
    }
    result
}

fn elapsed(record: &Record) -> String {
    let time = record.duration();
    if time.as_secs() > 0 {
        format!("{:.2} s", time.as_secs_f64())
    } else {
        format!("{} ms", time.as_millis())
    }
}

fn button(label: &str, icon: &'static str, command: impl Into<String>) -> Button {
    Button {
        label: label.into(),
        icon,
        command: command.into(),
    }
}

impl Row {
    fn with_report(mut self, run: &Record, scope: CoverageScope) -> Self {
        self.coverage = run.report(scope).map(|report| {
            let value = report.stats.total().percent();
            // Match the coverage tree: never round a missed count up to 100%.
            if value >= 100. {
                100
            } else {
                value.round().min(99.) as u8
            }
        });
        self
    }
}

fn report_action(history: &History, run: u64, scope: CoverageScope) -> Option<Button> {
    let key = CoverageKey { run, scope };
    history.report(key)?;
    let label = match scope {
        CoverageScope::All => "View Test Coverage",
        CoverageScope::Step(_) => "View Target Coverage",
        CoverageScope::Case(_) => "View Test Case Coverage",
    };
    let (label, icon, op) = if history.selected_coverage() == Some(key) {
        ("Close Test Coverage", "close", "close")
    } else {
        (label, "testing-coverage", "select")
    };
    Some(button(label, icon, format!("testing.coverage.{op}:{key}")))
}

fn number<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(STALE.into());
    }
    s.parse().map_err(|_| STALE.into())
}

#[derive(Default)]
struct Counts {
    passed: usize,
    failed: usize,
    running: usize,
    skipped: usize,
    cancelled: usize,
}

impl Counts {
    fn add(&mut self, state: State) {
        match state {
            State::Passed => self.passed += 1,
            State::Failed | State::Errored => self.failed += 1,
            State::Running | State::Queued => self.running += 1,
            State::Skipped => self.skipped += 1,
            State::Cancelled => self.cancelled += 1,
        }
    }

    fn total(&self) -> usize {
        self.passed + self.failed + self.running + self.skipped + self.cancelled
    }

    fn style(&self) -> &'static str {
        if self.failed > 0 {
            "failed"
        } else if self.running > 0 {
            "running"
        } else if self.cancelled > 0 || self.passed == 0 {
            "skipped"
        } else {
            "passed"
        }
    }

    fn summary(&self) -> String {
        let mut label = format!("{} passed · {} failed", self.passed, self.failed);
        for (count, kind) in [
            (self.skipped, "skipped"),
            (self.running, "pending"),
            (self.cancelled, "cancelled"),
        ] {
            if count > 0 {
                label.push_str(&format!(" · {count} {kind}"));
            }
        }
        label
    }
}

// Keep absolute case and Cargo step indices. Identical names in distinct
// binaries must not share their actions, counts, or output streams.
#[derive(Default)]
struct Tree {
    runs: Counts,
    steps: BTreeMap<usize, Counts>,
    order: Vec<usize>,
}

impl Tree {
    fn new(record: &Record, outcomes: &[Outcome], failures: bool) -> Self {
        let mut tree = Self::default();
        for (i, (&step, outcome)) in record
            .steps
            .iter()
            .zip(outcomes)
            .take(record.cases.len())
            .enumerate()
        {
            tree.runs.add(outcome.state);
            tree.steps.entry(step).or_default().add(outcome.state);
            if !failures || failed(outcome.state) {
                tree.order.push(i);
            }
        }
        tree.order.sort_by_key(|&i| {
            let step = record.steps[i];
            (
                tree.steps[&step].failed == 0,
                step,
                !failed(outcomes[i].state),
            )
        });
        tree
    }

    fn resolve(&self, record: &Record, requested: Subject, page: usize) -> (Subject, usize) {
        let first = self.order.first().copied();
        let subject = match requested {
            Subject::Automatic if self.runs.failed > 0 => first.map_or(Subject::Run, Subject::Test),
            Subject::Automatic => Subject::Run,
            other => other,
        };
        if let Subject::Target(step) = subject
            && self
                .order
                .iter()
                .skip(page * CASES)
                .take(CASES)
                .any(|&i| record.steps[i] == step)
        {
            return (subject, page);
        }
        let index = self.order.iter().position(|&i| match subject {
            Subject::Target(step) => record.steps[i] == step,
            Subject::Test(case) => case == i,
            _ => false,
        });
        index.map_or((Subject::Run, 0), |i| (subject, i / CASES))
    }
}

impl Browser {
    /// Follow the newest run, including a failure arriving after the start.
    pub fn latest(&mut self) {
        *self = Self::default();
    }

    fn selected<'a>(&self, history: &'a History) -> Option<&'a Record> {
        self.id
            .and_then(|id| history.get(id))
            .or_else(|| history.runs().front())
    }

    pub fn selected_message(&self, history: &History) -> Option<(u64, usize, usize, usize)> {
        let run = self.selected(history)?;
        let tree = Tree::new(run, history.outcomes(run.id), self.failures);
        let (Subject::Test(case), _) = self.selection(&tree, run) else {
            return None;
        };
        let message = self.message_page(history, run.id, case)?;
        Some((run.id, case, message.index, message.page))
    }

    /// Returning from an editor peek may select a different run, including a
    /// passing test while the panel is currently showing failures only.
    pub fn select_message(
        &mut self,
        history: &History,
        id: u64,
        case: usize,
        index: usize,
        page: usize,
    ) -> Result<(), String> {
        let run = history.get(id).ok_or(STALE)?;
        let outcomes = history.outcomes(id);
        let outcome = outcomes.get(case).ok_or(STALE)?;
        let failures = self.failures && failed(outcome.state);
        let subject = Subject::Test(case);
        let (resolved, case_page) = Tree::new(run, outcomes, failures).resolve(run, subject, 0);
        let message = Some((index, page));
        if resolved != subject || MessagePage::read(history, id, case, message).is_none() {
            return Err(STALE.into());
        }
        *self = Self {
            id: Some(id),
            subject,
            failures,
            case_page,
            message,
            output_page: None,
            view: View::Text,
        };
        Ok(())
    }

    fn selection(&self, tree: &Tree, run: &Record) -> (Subject, usize) {
        let requested = if self.id.is_none_or(|id| id == run.id) {
            self.subject
        } else {
            Subject::Automatic
        };
        tree.resolve(run, requested, self.case_page)
    }

    fn message_page(&self, history: &History, id: u64, case: usize) -> Option<MessagePage> {
        let wanted = if self.id == Some(id) {
            self.message
        } else {
            None
        };
        MessagePage::read(history, id, case, wanted)
    }

    pub fn apply(&mut self, history: &History, command: &str) -> Result<(), String> {
        let raw = command.strip_prefix(PREFIX).ok_or(STALE)?;
        let (id, op) = raw.split_once(':').ok_or(STALE)?;
        let id = number(id)?;
        let record = history.get(id).ok_or(STALE)?;
        if op == "run" {
            self.id = Some(id);
            self.subject = Subject::Run;
            self.case_page = 0;
            self.output_page = None;
            self.message = None;
            self.view = View::Text;
            return Ok(());
        }
        if self.selected(history).is_none_or(|r| r.id != id) {
            return Err(STALE.into());
        }
        if op.starts_with("message:") {
            return self.navigate_message(history, record, command);
        }
        let outcomes = history.outcomes(id);
        let visible = |i: usize| {
            i < record.cases.len()
                && i < record.steps.len()
                && outcomes
                    .get(i)
                    .is_some_and(|out| !self.failures || failed(out.state))
        };
        let mut parts = op.split(':');
        let mut page = None;
        let mut case_page = self.case_page;
        let subject = match parts.next() {
            Some("all" | "failed") if op == "all" || op == "failed" => {
                self.failures = op == "failed";
                case_page = 0;
                Subject::Automatic
            }
            Some("case") => {
                let case = number(parts.next().ok_or(STALE)?)?;
                if !visible(case) {
                    return Err(STALE.into());
                }
                Subject::Test(case)
            }
            Some("step") => {
                let step = number(parts.next().ok_or(STALE)?)?;
                if !record
                    .steps
                    .iter()
                    .enumerate()
                    .any(|(i, &n)| n == step && visible(i))
                {
                    return Err(STALE.into());
                }
                Subject::Target(step)
            }
            Some("cases") => {
                let p: usize = number(parts.next().ok_or(STALE)?)?;
                let tree = Tree::new(record, outcomes, self.failures);
                let first = p
                    .checked_mul(CASES)
                    .and_then(|i| tree.order.get(i))
                    .ok_or(STALE)?;
                case_page = p;
                Subject::Test(*first)
            }
            Some("log") => {
                let step = match parts.next() {
                    Some("run") => None,
                    Some(index) => Some(number(index)?),
                    _ => return Err(STALE.into()),
                };
                let p: usize = number(parts.next().ok_or(STALE)?)?;
                let current = Tree::new(record, outcomes, self.failures)
                    .resolve(record, self.subject, self.case_page)
                    .0;
                if current != step.map_or(Subject::Run, Subject::Target)
                    || p >= chunks(record, step).len().div_ceil(OUTPUT)
                {
                    return Err(STALE.into());
                }
                page = Some(p);
                current
            }
            _ => return Err(STALE.into()),
        };
        if parts.next().is_some() {
            return Err(STALE.into());
        }
        self.case_page = case_page;
        self.id = Some(id);
        self.subject = subject;
        self.output_page = page;
        self.message = None;
        self.view = View::Text;
        Ok(())
    }

    pub fn panel(&self, history: &History) -> Panel {
        let Some(record) = self.selected(history) else {
            return Panel {
                heading: "Test Results".into(),
                title: "No test results".into(),
                lines: vec![line("Run a test to see its results here.", "")],
                ..Panel::default()
            };
        };
        let id = record.id;
        let outcomes = history.outcomes(id);
        let tree = Tree::new(record, outcomes, self.failures);
        let current = self.id.is_none_or(|value| value == id);
        let (subject, page) = self.selection(&tree, record);
        let count = history.runs().len();
        let mut panel = Panel {
            heading: format!(
                "Test Results · {count} {}",
                if count == 1 { "run" } else { "runs" }
            ),
            ..Panel::default()
        };
        panel.actions.push(if self.failures {
            button("Show All Tests", "list-flat", format!("{PREFIX}{id}:all"))
        } else {
            button(
                "Show Failures Only",
                "testing-filter",
                format!("{PREFIX}{id}:failed"),
            )
        });
        if record.status != Status::Running {
            panel
                .actions
                .extend(report_action(history, id, CoverageScope::All));
            panel.actions.push(button(
                "Rerun Test Run",
                "testing-rerun-icon",
                format!("testing.results.run:{id}:all"),
            ));
            panel.actions.push(button(
                "Debug Test Run",
                "testing-debug-all-icon",
                format!("testing.results.debug:{id}:all"),
            ));
            panel.actions.push(button(
                "Rerun Test Run with Coverage",
                "testing-coverage-all-icon",
                format!("testing.results.coverageRun:{id}:all"),
            ));
            if tree.runs.failed > 0 {
                panel.actions.push(button(
                    "Rerun Failed Tests",
                    "testing-failed-icon",
                    format!("testing.results.run:{id}:failed"),
                ));
                panel.actions.push(button(
                    "Debug Failed Tests",
                    "testing-debug-icon",
                    format!("testing.results.debug:{id}:failed"),
                ));
                panel.actions.push(button(
                    "Rerun Failed Tests with Coverage",
                    "testing-coverage-icon",
                    format!("testing.results.coverageRun:{id}:failed"),
                ));
            }
        }
        panel.actions.push(button(
            "Show Most Recent Output",
            "output",
            "testing.showMostRecentOutput",
        ));
        panel.actions.push(button(
            "Clear Test Results",
            "clear-all",
            "testing.clearTestResults",
        ));
        let start = history.runs().iter().position(|r| r.id == id).unwrap_or(0) / RUNS * RUNS;
        if start > 0 {
            panel.rows.push(row(
                "Newer runs…",
                0,
                "",
                false,
                history.runs()[start - 1].id,
                "run",
            ));
        }
        for run in history.runs().iter().skip(start).take(RUNS) {
            let (status, style) = run_state(run);
            let passed = history
                .outcomes(run.id)
                .iter()
                .filter(|o| o.state == State::Passed)
                .count();
            let profile = if run.profile == Default::default() {
                String::new()
            } else {
                format!(" · {}", run.profile.label)
            };
            let mode = if run.continuous { " · Continuous" } else { "" };
            let label = format!(
                "{} · {status} · {passed}/{} · {}{mode}{profile}",
                run_title(run),
                run.cases.len(),
                elapsed(run)
            );
            panel.rows.push(
                row(
                    label,
                    0,
                    style,
                    run.id == id && subject == Subject::Run,
                    run.id,
                    "run",
                )
                .with_report(run, CoverageScope::All),
            );
            if run.id == id {
                tree_rows(&mut panel, record, outcomes, &tree, subject, page);
            }
        }
        if let Some(older) = history.runs().get(start + RUNS) {
            panel
                .rows
                .push(row("Older runs…", 0, "", false, older.id, "run"));
        }
        let detail_scope = match subject {
            Subject::Test(i) => Some(CoverageScope::Case(i)),
            Subject::Target(i) => Some(CoverageScope::Step(i)),
            _ => None,
        };
        if let Some(scope) = detail_scope {
            panel.tools.extend(report_action(history, id, scope));
        }
        match subject {
            Subject::Test(index) => {
                let message = self.message_page(history, id, index);
                case_detail(
                    &mut panel,
                    record,
                    outcomes,
                    index,
                    message,
                    self.view_for(id),
                );
            }
            _ => {
                let step = if let Subject::Target(n) = subject {
                    Some(n)
                } else {
                    None
                };
                logs(
                    &mut panel,
                    record,
                    &tree,
                    step,
                    if current { self.output_page } else { None },
                );
            }
        }
        panel
    }
}

fn row(
    label: impl Into<String>,
    depth: u8,
    style: &'static str,
    selected: bool,
    id: u64,
    op: &str,
) -> Row {
    Row {
        label: label.into(),
        coverage: None,
        depth,
        style,
        selected,
        command: format!("{PREFIX}{id}:{op}"),
    }
}

fn target(case: &Case) -> String {
    format!("{} · {}", clean(&case.package, 92), clean(&case.target, 92))
}

fn tree_rows(
    panel: &mut Panel,
    run: &Record,
    outcomes: &[Outcome],
    tree: &Tree,
    subject: Subject,
    page: usize,
) {
    let id = run.id;
    let pages = tree.order.len().div_ceil(CASES);
    let pager = |label: &str, p: usize| {
        row(
            format!("{label} · {}/{}", p + 1, pages),
            1,
            "",
            false,
            id,
            &format!("cases:{p}"),
        )
    };
    if page > 0 {
        panel.rows.push(pager("Previous tests", page - 1));
    }
    let mut previous = None;
    for &i in tree.order.iter().skip(page * CASES).take(CASES) {
        let case = &run.cases[i];
        let step = run.steps[i];
        if previous != Some(step) {
            let counts = &tree.steps[&step];
            let label = format!("{} · {}/{}", target(case), counts.passed, counts.total());
            panel.rows.push(
                row(
                    label,
                    1,
                    counts.style(),
                    subject == Subject::Target(step),
                    id,
                    &format!("step:{step}"),
                )
                .with_report(run, CoverageScope::Step(step)),
            );
            previous = Some(step);
        }
        let (status, style) = state(outcomes[i].state);
        let label = format!("{status} · {}", clean(&case.name, 240));
        panel.rows.push(
            row(
                label,
                2,
                style,
                subject == Subject::Test(i),
                id,
                &format!("case:{i}"),
            )
            .with_report(run, CoverageScope::Case(i)),
        );
    }
    if page + 1 < pages {
        panel.rows.push(pager("Next tests", page + 1));
    }
    if pages == 0 {
        let text = if run.cases.is_empty() {
            "No tests"
        } else {
            "No failed tests"
        };
        panel.rows.push(row(text, 1, "skipped", false, id, "run"));
    }
}

fn line(text: impl AsRef<str>, style: &'static str) -> Line {
    Line {
        text: clean(text.as_ref(), WIDTH),
        style,
    }
}

struct MessagePage {
    index: usize,
    count: usize,
    page: usize,
    pages: usize,
    error: bool,
    location: Option<(std::path::PathBuf, usize, usize)>,
    lines: Vec<Line>,
    inspection: crate::inspection::Inspection,
}

fn message_line<'a>(
    original: &'a str,
    style: &'static str,
) -> (std::borrow::Cow<'a, str>, &'static str) {
    // Never rewrite ordinary stdout as an assertion, even on a failed test.
    if style == "failed" {
        if let Some(value) = original.trim_start().strip_prefix("left:") {
            return (format!("Left: {}", value.trim_start()).into(), "left");
        }
        if let Some(value) = original.trim_start().strip_prefix("right:") {
            return (format!("Right: {}", value.trim_start()).into(), "right");
        }
    }
    (original.into(), style)
}

impl MessagePage {
    fn read(
        history: &History,
        id: u64,
        case: usize,
        wanted: Option<(usize, usize)>,
    ) -> Option<Self> {
        let messages = history.messages(id, case);
        let (index, page) =
            wanted.unwrap_or_else(|| (messages.iter().rposition(|m| m.error).unwrap_or(0), 0));
        let message = messages.get(index)?;
        let start = page.checked_mul(OUTPUT)?;
        let inspection =
            crate::inspection::inspect_test(message, history.get(id)?.cases.get(case)?);
        let mut lines = Vec::new();
        let mut total = 0;
        for original in inspection.text.split('\n') {
            let (formatted, style) =
                message_line(original, if message.error { "failed" } else { "" });
            let mut text: &str = &formatted;
            // Count all visual chunks, but materialize only the requested page.
            loop {
                let (part, tail) = text.split_at(text.floor_char_boundary(WIDTH.min(text.len())));
                if total >= start && lines.len() < OUTPUT {
                    lines.push(line(part, style));
                }
                total += 1;
                if tail.is_empty() {
                    break;
                }
                text = tail;
            }
        }
        if start >= total {
            return None;
        }
        Some(Self {
            index,
            count: messages.len(),
            page,
            pages: total.div_ceil(OUTPUT),
            error: message.error,
            location: message.location.clone(),
            lines,
            inspection,
        })
    }

    fn display(self, panel: &mut Panel, run: &Record, case: usize, view: &View) {
        let id = run.id;
        panel.tools.extend(
            self.navigation(id, case, view)
                .into_iter()
                .map(|(tool, _)| tool),
        );
        panel.tools.push(button(
            "Peek Test Message",
            "eye",
            format!(
                "testing.results.peek:{id}:{case}:{}:{}",
                self.index, self.page
            ),
        ));
        self.inspect_panel(panel, run, case, view);
        if panel.inspection.is_some() {
            panel.lines.clear();
            return;
        }
        let Self {
            index,
            count,
            page,
            pages,
            error,
            lines,
            ..
        } = self;
        let kind = if error { "Error" } else { "Output" };
        if count > 1 || pages > 1 {
            let mut caption = format!("Message {}/{count}", index + 1);
            if pages > 1 {
                caption.push_str(&format!(" · Page {}/{pages}", page + 1));
            }
            panel.title.push_str(&format!(" · {caption}"));
            panel
                .lines
                .push(line(format!("{kind} · {caption}"), "message"));
        } else if !error {
            panel.lines.push(line("Captured output", "message"));
        }
        panel.lines.extend(lines);
    }
}

/// Selected message page shared with the editor. None for stale indices.
pub fn message_detail(
    history: &History,
    id: u64,
    case: usize,
    index: usize,
    page: usize,
) -> Option<(Panel, bool)> {
    let run = history.get(id)?;
    let message = MessagePage::read(history, id, case, Some((index, page)))?;
    let more = page + 1 < message.pages;
    let mut panel = Panel::default();
    case_detail(
        &mut panel,
        run,
        history.outcomes(id),
        case,
        Some(message),
        &View::Text,
    );
    Some((panel, more))
}

/// Share the exact assertion, source and failure formatting with the editor.
pub fn failure_detail(history: &History, id: u64, case: usize) -> Option<Panel> {
    let run = history.get(id)?;
    let outcomes = history.outcomes(id);
    if !failed(outcomes.get(case)?.state) {
        return None;
    }
    let mut panel = Panel::default();
    let message = MessagePage::read(history, id, case, None);
    case_detail(&mut panel, run, outcomes, case, message, &View::Text);
    Some(panel)
}

fn case_detail(
    panel: &mut Panel,
    run: &Record,
    outcomes: &[Outcome],
    i: usize,
    message: Option<MessagePage>,
    view: &View,
) {
    let id = run.id;
    let case = &run.cases[i];
    let result = &outcomes[i];
    let (label, style) = state(result.state);
    panel.title = format!("{label} · {}", clean(&case.name, 240));
    let relative = |path: &std::path::Path| {
        let path = path.strip_prefix(&case.root).unwrap_or(path);
        clean(&path.to_string_lossy(), 420)
    };
    if case.has_source() {
        panel.lines.push(line(
            format!("{} · {}:{}", target(case), relative(&case.path), case.line),
            "",
        ));
        panel.tools.push(button(
            "Go to Test",
            "go-to-file",
            format!("testing.results.source:{id}:{i}"),
        ));
    } else {
        panel.lines.push(line(
            format!(
                "{} · Compiled · target root {}",
                target(case),
                relative(&case.path)
            ),
            "",
        ));
    }
    let location = match &message {
        Some(m) => &m.location,
        None => &result.location,
    };
    if let Some((path, row, column)) = location {
        panel.lines.push(line(
            format!("Panic at {}:{row}:{column}", relative(path)),
            "failed",
        ));
        let mut command = format!("testing.results.failure:{id}:{i}");
        if let Some(m) = &message
            && m.count > 1
        {
            command.push_str(&format!(":{}", m.index));
        }
        panel.tools.push(button("Go to Failure", "error", command));
    }
    if run.status != Status::Running {
        panel.tools.push(button(
            "Rerun Test",
            "testing-run-icon",
            format!("testing.results.run:{id}:case:{i}"),
        ));
    }
    if run.status != Status::Running && matches!(view, View::Text) {
        panel.tools.push(button(
            "Debug Test",
            "testing-debug-icon",
            format!("testing.results.debug:{id}:case:{i}"),
        ));
        panel.tools.push(button(
            "Rerun Test with Coverage",
            "testing-coverage-icon",
            format!("testing.results.coverageRun:{id}:case:{i}"),
        ));
    }
    if matches!(view, View::Text) {
        panel.tools.push(button(
            "Show Target Output",
            "terminal",
            format!("{PREFIX}{id}:step:{}", run.steps[i]),
        ));
        panel.tools.push(button(
            "Show Run Output",
            "output",
            format!("{PREFIX}{id}:run"),
        ));
    }
    if let Some(message) = message {
        message.display(panel, run, i, view);
    } else if result.message.is_empty() {
        panel
            .lines
            .push(line(format!("{label} · No test message"), style));
    } else {
        // A running invocation can have status text before capture is final.
        for original in result.message.lines().take(OUTPUT) {
            let (text, style) = message_line(original, style);
            panel.lines.push(line(text, style));
        }
    }
}

// Preserve every retained log line. Split unusually long lines at UTF-8
// boundaries before paging so a single compiler diagnostic cannot monopolize
// the native panel. The browser only owns strings for the current page.
fn chunks(record: &Record, step: Option<usize>) -> Vec<(&str, bool)> {
    let mut result = Vec::new();
    for log in &record.lines {
        if step.is_some_and(|s| s != log.step) {
            continue;
        }
        let mut text = log.text.as_str();
        while text.len() > WIDTH {
            let (head, tail) = text.split_at(text.floor_char_boundary(WIDTH));
            result.push((head, log.stderr));
            text = tail;
        }
        result.push((text, log.stderr));
    }
    result
}

fn logs(panel: &mut Panel, run: &Record, tree: &Tree, step: Option<usize>, page: Option<usize>) {
    let id = run.id;
    let (title, key, counts) = match step {
        Some(step) => {
            let i = run.steps.iter().position(|&s| s == step).unwrap();
            if run.status != Status::Running {
                panel.tools.push(button(
                    "Rerun Target",
                    "testing-run-all-icon",
                    format!("testing.results.run:{id}:step:{step}"),
                ));
                panel.tools.push(button(
                    "Debug Target",
                    "testing-debug-all-icon",
                    format!("testing.results.debug:{id}:step:{step}"),
                ));
                panel.tools.push(button(
                    "Rerun Target with Coverage",
                    "testing-coverage-all-icon",
                    format!("testing.results.coverageRun:{id}:step:{step}"),
                ));
            }
            panel.tools.push(button(
                "Show Run Output",
                "output",
                format!("{PREFIX}{id}:run"),
            ));
            (target(&run.cases[i]), step.to_string(), &tree.steps[&step])
        }
        None => (run_title(run), "run".into(), &tree.runs),
    };
    let entries = chunks(run, step);
    let pages = entries.len().div_ceil(OUTPUT).max(1);
    let page = page.unwrap_or(pages - 1).min(pages - 1);
    panel.title = if pages == 1 {
        format!("{title} · Output")
    } else {
        format!("{title} · Output {}/{}", page + 1, pages)
    };
    let summary = counts.summary();
    if step.is_some() {
        panel.lines.push(line(summary, counts.style()));
    } else {
        panel.lines.push(line(
            format!("{summary} · {}", elapsed(run)),
            run_state(run).1,
        ));
    }
    if let Some(err) = run.error.as_deref().filter(|_| step.is_none()) {
        panel.lines.push(line(err, "stderr"));
    }
    if run.dropped > 0 {
        panel.lines.push(line(
            format!("{} earlier lines omitted from this run", run.dropped),
            "skipped",
        ));
    }
    if entries.is_empty() {
        panel.lines.push(line("No output for this selection", ""));
    }
    for &(text, stderr) in entries.iter().skip(page * OUTPUT).take(OUTPUT) {
        panel
            .lines
            .push(line(text, if stderr { "stderr" } else { "" }));
    }
    if page > 0 {
        panel.tools.push(button(
            "Previous Output Page",
            "chevron-left",
            format!("{PREFIX}{id}:log:{key}:{}", page - 1),
        ));
    }
    if page + 1 < pages {
        panel.tools.push(button(
            "Next Output Page",
            "chevron-right",
            format!("{PREFIX}{id}:log:{key}:{}", page + 1),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn case(target: &str, name: &str) -> Case {
        Case {
            root: "workspace".into(),
            package: "demo".into(),
            manifest: "workspace/Cargo.toml".into(),
            path: "workspace/src/lib.rs".into(),
            line: 4,
            source_key: 1,
            target: target.into(),
            name: name.into(),
            ignored: false,
        }
    }

    fn mixed() -> History {
        let mut history = History::default();
        history.begin(
            7,
            vec![
                case("lib", "tests::same"),
                case("bin:demo", "other"),
                case("bin:demo", "tests::same"),
            ],
            true,
        );
        history.line(0, true, "library warning");
        history.line(0, false, "test tests::same ... ok");
        history.exit(0, Some(0));
        history.line(1, true, "binary warning");
        history.line(1, false, "test other ... ok");
        history.line(1, false, "test tests::same ... FAILED");
        history.line(1, false, "---- tests::same stdout ----");
        history.line(
            1,
            false,
            "thread 'tests::same' panicked at src/lib.rs:17:9:",
        );
        history.line(1, false, "assertion failed");
        history.line(1, false, "  left: 1");
        history.line(1, false, " right: 2");
        history.exit(1, Some(101));
        history.finish(false, false, None);
        history
    }

    pub(super) fn button_command<'a>(panel: &'a Panel, label: &str) -> &'a str {
        &panel
            .actions
            .iter()
            .chain(&panel.tools)
            .find(|b| b.label == label)
            .unwrap()
            .command
    }

    fn select(browser: &mut Browser, history: &History, prefix: &str) -> Panel {
        let panel = browser.panel(history);
        let command = &panel
            .rows
            .iter()
            .find(|r| r.label.starts_with(prefix))
            .unwrap()
            .command;
        browser.apply(history, command).unwrap();
        browser.panel(history)
    }

    #[test]
    fn duplicate_names_keep_original_case_indices_and_target_streams() {
        let history = mixed();
        let mut browser = Browser::default();
        let panel = browser.panel(&history);
        assert_eq!(panel.heading, "Test Results · 1 run");
        assert!(panel.rows[0].label.starts_with("Run #7 · Failed · 2/3 · "));
        assert!(panel.rows[0].label.ends_with("Continuous"));
        assert_eq!(panel.rows[1].label, "demo · bin:demo · 1/2");
        assert!(panel.rows[2].selected);
        assert_eq!(panel.rows[2].label, "Failed · tests::same");
        assert_eq!(panel.rows[2].command, "testing.results.view:7:case:2");
        assert_eq!(panel.actions.len(), 9);
        assert_eq!(panel.tools.len(), 10);
        assert!(panel.rows.iter().all(|row| row.coverage.is_none()));
        for (label, command) in [
            ("Rerun Test Run", "testing.results.run:7:all"),
            ("Rerun Failed Tests", "testing.results.run:7:failed"),
            ("Debug Test Run", "testing.results.debug:7:all"),
            ("Debug Failed Tests", "testing.results.debug:7:failed"),
            (
                "Rerun Test Run with Coverage",
                "testing.results.coverageRun:7:all",
            ),
            (
                "Rerun Failed Tests with Coverage",
                "testing.results.coverageRun:7:failed",
            ),
            ("Go to Test", "testing.results.source:7:2"),
            ("Go to Failure", "testing.results.failure:7:2"),
            ("Peek Test Message", "testing.results.peek:7:2:0:0"),
            (
                "Open Test Message in Editor",
                "testing.results.inspect:7:2:0:text",
            ),
            ("Rerun with Backtrace", "testing.results.trace:7:case:2"),
            ("Rerun Test", "testing.results.run:7:case:2"),
            ("Debug Test", "testing.results.debug:7:case:2"),
            (
                "Rerun Test with Coverage",
                "testing.results.coverageRun:7:case:2",
            ),
        ] {
            assert_eq!(button_command(&panel, label), command);
        }
        assert!(
            panel
                .lines
                .iter()
                .any(|l| l.text.starts_with("Panic at ") && l.text.ends_with(":17:9"))
        );
        assert!(panel.lines.contains(&line("assertion failed", "failed")));
        assert!(panel.lines.contains(&line("Left: 1", "left")));
        assert!(panel.lines.contains(&line("Right: 2", "right")));
        assert!(!panel.lines.iter().any(|l| l.text.contains("warning")));

        browser
            .apply(&history, button_command(&panel, "Show Target Output"))
            .unwrap();
        let panel = browser.panel(&history);
        assert_eq!(
            button_command(&panel, "Rerun Target"),
            "testing.results.run:7:step:1"
        );
        assert_eq!(
            button_command(&panel, "Debug Target"),
            "testing.results.debug:7:step:1"
        );
        assert_eq!(
            button_command(&panel, "Rerun Target with Coverage"),
            "testing.results.coverageRun:7:step:1"
        );
        assert!(panel.lines.contains(&line("binary warning", "stderr")));
        assert!(
            !panel
                .lines
                .iter()
                .any(|l| l.text.contains("library warning"))
        );
        browser
            .apply(&history, button_command(&panel, "Show Run Output"))
            .unwrap();
        let panel = browser.panel(&history);
        assert!(panel.lines.contains(&line("library warning", "stderr")));
        assert!(panel.lines.contains(&line("binary warning", "stderr")));
        assert!(panel.lines[0].text.starts_with("2 passed · 1 failed"));
    }

    #[test]
    fn message_navigation_and_peek_share_pages_locations_and_stale_checks() {
        let mut history = History::default();
        history.begin(42, vec![case("lib", "probe")], false);
        history.line(0, false, "test probe ... FAILED");
        history.line(0, false, "---- probe stdout ----");
        for i in 0..OUTPUT {
            history.line(0, false, &format!("item {i}"));
        }
        let long = "界".repeat(WIDTH);
        history.line(0, false, &long);
        for row in [11, 12] {
            history.line(
                0,
                false,
                &format!("thread 'probe' panicked at src/lib.rs:{row}:3:"),
            );
            history.line(0, false, &format!(" left: {row}"));
            history.line(0, false, "right: 2");
        }
        history.finish(false, false, None);
        let mut browser = Browser::default();
        assert_eq!(browser.selected_message(&history), Some((42, 0, 2, 0)));
        let last = browser.panel(&history);
        assert_eq!(
            button_command(&last, "Go to Failure"),
            "testing.results.failure:42:0:2"
        );
        assert!(last.lines.contains(&line("Left: 12", "left")));
        assert_eq!(failure_detail(&history, 42, 0).unwrap().lines, last.lines);
        let previous = button_command(&last, "Previous Test Message");
        browser.apply(&history, previous).unwrap();
        assert!(browser.apply(&history, previous).is_err());
        let first = browser.panel(&history);
        assert_eq!(
            button_command(&first, "Go to Failure"),
            "testing.results.failure:42:0:1"
        );
        assert!(first.lines.contains(&line("Left: 11", "left")));
        assert!(first.lines.contains(&line("Right: 2", "right")));
        assert!(!first.lines.contains(&line("Left: 12", "left")));
        browser
            .apply(&history, button_command(&first, "Previous Test Message"))
            .unwrap();
        let output = browser.panel(&history);
        assert!(
            !output
                .tools
                .iter()
                .any(|tool| tool.label == "Go to Failure")
        );
        assert_eq!(
            output.lines.last().unwrap().text,
            format!("item {}", OUTPUT - 1)
        );
        let (peek, more) = message_detail(&history, 42, 0, 0, 0).unwrap();
        assert!(more);
        assert_eq!(peek.title, output.title);
        assert_eq!(peek.lines, output.lines);
        let next = button_command(&output, "Next Message Page");
        browser.apply(&history, next).unwrap();
        let tail = browser.panel(&history);
        assert!(browser.apply(&history, next).is_err());
        assert_eq!(browser.selected_message(&history), Some((42, 0, 0, 1)));
        assert_eq!(
            button_command(&tail, "Peek Test Message"),
            "testing.results.peek:42:0:0:1"
        );
        let (peek, more) = message_detail(&history, 42, 0, 0, 1).unwrap();
        assert!(!more);
        assert_eq!(peek.lines, tail.lines);
        assert!(peek.lines.iter().all(|l| l.text.len() <= WIDTH));
        assert_eq!(
            peek.lines
                .iter()
                .skip(2)
                .map(|l| l.text.as_str())
                .collect::<String>(),
            long
        );
        for (case, index, page) in [(1, 0, 0), (0, 3, 0), (0, 0, 2), (0, 0, usize::MAX)] {
            assert!(message_detail(&history, 42, case, index, page).is_none());
            assert!(
                browser
                    .select_message(&history, 42, case, index, page)
                    .is_err()
            );
        }
        assert_eq!(browser.panel(&history), tail);
        browser
            .apply(&history, button_command(&tail, "Previous Message Page"))
            .unwrap();
        assert_eq!(browser.panel(&history), output);
        browser
            .apply(&history, button_command(&output, "Next Test Message"))
            .unwrap();
        assert_eq!(browser.panel(&history), first);
        browser
            .apply(&history, button_command(&first, "Show Run Output"))
            .unwrap();
        assert!(browser.selected_message(&history).is_none());
        assert!(browser.apply(&history, previous).is_err());
        browser.select_message(&history, 42, 0, 0, 1).unwrap();
        assert_eq!(browser.panel(&history), tail);
        history.clear();
        assert!(browser.selected_message(&history).is_none());
        assert!(message_detail(&history, 42, 0, 0, 1).is_none());
    }

    #[test]
    fn passing_output_restores_the_original_case_page_and_does_not_format_assertions() {
        let mut history = mixed();
        history.begin(
            8,
            (0..=CASES)
                .map(|i| case("lib", &format!("pass{i}")))
                .collect(),
            false,
        );
        for i in 0..=CASES {
            history.line(0, false, &format!("test pass{i} ... ok"));
        }
        history.line(0, false, "successes:");
        history.line(0, false, &format!("---- pass{CASES} stdout ----"));
        history.line(0, false, "  left: captured");
        history.line(0, false, "right: stdout");
        history.finish(true, false, None);
        let mut browser = Browser::default();
        browser
            .apply(&history, "testing.results.view:7:run")
            .unwrap();
        browser
            .apply(&history, "testing.results.view:7:failed")
            .unwrap();
        browser.select_message(&history, 8, CASES, 0, 0).unwrap();
        assert_eq!(browser.selected_message(&history), Some((8, CASES, 0, 0)));
        let panel = browser.panel(&history);
        assert!(
            panel
                .rows
                .iter()
                .any(|r| r.label.starts_with("Previous tests"))
        );
        assert!(
            panel
                .rows
                .iter()
                .any(|r| r.selected && r.label == format!("Passed · pass{CASES}"))
        );
        assert!(panel.lines.contains(&line("  left: captured", "")));
        assert!(panel.lines.contains(&line("right: stdout", "")));
        assert!(!panel.tools.iter().any(|b| b.label == "Go to Failure"));
        assert_eq!(
            button_command(&panel, "Show Failures Only"),
            "testing.results.view:8:failed"
        );
        assert!(failure_detail(&history, 8, CASES).is_none());
    }

    #[test]
    fn filters_and_expired_commands_do_not_rebind_to_another_case() {
        let mut history = mixed();
        let mut browser = Browser::default();
        let panel = select(&mut browser, &history, "Passed · tests::same");
        assert_eq!(
            button_command(&panel, "Go to Test"),
            "testing.results.source:7:0"
        );
        assert_eq!(
            button_command(&panel, "Debug Test"),
            "testing.results.debug:7:case:0"
        );
        assert!(!panel.tools.iter().any(|b| b.label == "Go to Failure"));
        browser
            .apply(&history, button_command(&panel, "Show Failures Only"))
            .unwrap();
        let filtered = browser.panel(&history);
        assert_eq!(filtered.rows.len(), 3);
        assert_eq!(filtered.rows[2].style, "failed");
        assert!(filtered.rows[2].selected);
        assert_eq!(
            button_command(&filtered, "Debug Test"),
            "testing.results.debug:7:case:2"
        );
        for suffix in [
            "7:case:0",
            "7:step:0",
            "7:step:2",
            "7:case:3",
            "7:case:+2",
            "7:cases:18446744073709551615",
            "7:all:unexpected",
            "7:log:run:0",
            "44:run",
        ] {
            assert!(
                browser
                    .apply(&history, &format!("{PREFIX}{suffix}"))
                    .is_err()
            );
        }
        assert_eq!(browser.panel(&history), filtered);
        browser
            .apply(&history, button_command(&filtered, "Show All Tests"))
            .unwrap();
        assert_eq!(browser.panel(&history).rows.len(), 6);
        history.clear();
        assert!(browser.apply(&history, &filtered.rows[2].command).is_err());
        let empty = browser.panel(&history);
        assert!(empty.rows.is_empty() && empty.actions.is_empty() && empty.tools.is_empty());
        assert_eq!(empty.title, "No test results");
    }

    #[test]
    fn test_and_log_pages_have_independent_boundaries_and_utf8_is_preserved() {
        let mut history = History::default();
        let cases = (0..2 * CASES + 1)
            .map(|i| case("lib", &format!("t{i}")))
            .collect();
        history.begin(12, cases, false);
        for i in 0..2 * OUTPUT {
            history.line(0, false, &format!("item {i}"));
        }
        let long = "测".repeat(WIDTH);
        history.line(0, true, &long);
        history.finish(true, false, None);
        let mut browser = Browser::default();
        let last = browser.panel(&history);
        assert!(last.title.ends_with("3/3"));
        let joined = last
            .lines
            .iter()
            .filter(|l| l.style == "stderr")
            .map(|l| l.text.as_str())
            .collect::<String>();
        assert_eq!(joined, long);
        assert!(last.lines.iter().all(|l| l.text.len() <= WIDTH));
        let previous = button_command(&last, "Previous Output Page");
        browser.apply(&history, previous).unwrap();
        let middle = browser.panel(&history);
        assert_eq!(middle.lines.len(), OUTPUT + 1);
        assert_eq!(middle.lines[1].text, format!("item {OUTPUT}"));
        assert!(middle.tools.iter().any(|b| b.label == "Next Output Page"));
        browser
            .apply(&history, button_command(&middle, "Previous Output Page"))
            .unwrap();
        assert_eq!(browser.panel(&history).lines[1].text, "item 0");

        let second = select(&mut browser, &history, "Next tests");
        assert_eq!(
            button_command(&second, "Rerun Test"),
            format!("testing.results.run:12:case:{CASES}")
        );
        assert_eq!(
            button_command(&second, "Debug Test"),
            format!("testing.results.debug:12:case:{CASES}")
        );
        assert!(browser.apply(&history, previous).is_err());
        let target = select(&mut browser, &history, "demo · lib");
        assert!(
            target
                .rows
                .iter()
                .any(|r| r.label.starts_with("Previous tests"))
        );
        assert!(browser.apply(&history, previous).is_err());
        let final_page = select(&mut browser, &history, "Next tests");
        assert_eq!(final_page.rows.iter().filter(|r| r.depth == 2).count(), 1);
        assert!(
            !final_page
                .rows
                .iter()
                .any(|r| r.label.starts_with("Next tests"))
        );
        assert_eq!(select(&mut browser, &history, "Previous tests"), second);
    }

    #[test]
    fn coverage_buttons_track_sparse_original_indices_and_selected_report() {
        use crate::coverage::{Count, Report};
        use crate::coverage_run::Reports;
        use std::sync::Arc;

        let report = |covered, total| {
            let mut report = Report::default();
            report.stats.lines = Count { covered, total };
            Arc::new(report)
        };
        let mut history = History::default();
        history.begin(
            21,
            vec![case("lib", "same"), case("bin:demo", "same")],
            false,
        );
        history.mark_coverage();
        let mut browser = Browser::default();
        let live = browser.panel(&history);
        assert!(live.rows[0].label.starts_with("Run #21 · Coverage"));
        assert!(!live.actions.iter().any(|b| b.label.contains("Coverage")));
        for step in 0..2 {
            history.line(step, false, "test same ... ok");
            history.exit(step, Some(0));
        }
        history.finish(true, false, None);
        history
            .attach_coverage(
                21,
                Reports {
                    all: report(999, 1000),
                    targets: vec![(1, report(3, 4))],
                    individual: vec![(1, report(0, 2))],
                },
            )
            .unwrap();
        let totals = browser.panel(&history);
        assert_eq!(
            button_command(&totals, "Close Test Coverage"),
            "testing.coverage.close:21:all"
        );
        assert_eq!(totals.rows[0].coverage, Some(99));
        let percent = |suffix: &str| {
            let command = format!("{PREFIX}21:{suffix}");
            totals
                .rows
                .iter()
                .find(|r| r.command == command)
                .unwrap()
                .coverage
        };
        assert_eq!(percent("step:0"), None);
        assert_eq!(percent("case:0"), None);
        assert_eq!(percent("step:1"), Some(75));
        assert_eq!(percent("case:1"), Some(0));
        browser
            .apply(&history, "testing.results.view:21:case:0")
            .unwrap();
        let missing = browser.panel(&history);
        assert!(
            !missing
                .tools
                .iter()
                .any(|b| b.label == "View Test Case Coverage")
        );
        assert_eq!(
            button_command(&missing, "Rerun Test with Coverage"),
            "testing.results.coverageRun:21:case:0"
        );
        browser
            .apply(&history, "testing.results.view:21:step:1")
            .unwrap();
        let target = browser.panel(&history);
        assert_eq!(
            button_command(&target, "View Target Coverage"),
            "testing.coverage.select:21:step:1"
        );
        history
            .select_coverage(Some(CoverageKey {
                run: 21,
                scope: CoverageScope::Step(1),
            }))
            .unwrap();
        let selected = browser.panel(&history);
        assert_eq!(
            button_command(&selected, "Close Test Coverage"),
            "testing.coverage.close:21:step:1"
        );
        assert_eq!(
            button_command(&selected, "View Test Coverage"),
            "testing.coverage.select:21:all"
        );
        browser
            .apply(&history, "testing.results.view:21:case:1")
            .unwrap();
        assert_eq!(
            button_command(&browser.panel(&history), "View Test Case Coverage"),
            "testing.coverage.select:21:case:1"
        );
        history
            .select_coverage(Some(CoverageKey {
                run: 21,
                scope: CoverageScope::Case(1),
            }))
            .unwrap();
        assert_eq!(
            button_command(&browser.panel(&history), "Close Test Coverage"),
            "testing.coverage.close:21:case:1"
        );

        // Finishing another run closes the report but preserves the old row.
        history.begin(22, vec![case("lib", "same")], false);
        history.finish(true, false, None);
        let old = browser.panel(&history);
        assert!(old.rows[0].coverage.is_none());
        assert_eq!(old.rows[1].coverage, Some(99));
        assert_eq!(
            button_command(&old, "View Test Case Coverage"),
            "testing.coverage.select:21:case:1"
        );
        history.clear_coverage();
        let cleared = browser.panel(&history);
        assert!(cleared.rows.iter().all(|r| r.coverage.is_none()));
        assert!(
            !cleared
                .actions
                .iter()
                .chain(&cleared.tools)
                .any(|b| b.command.starts_with("testing.coverage."))
        );
        assert_eq!(
            button_command(&cleared, "Rerun Test with Coverage"),
            "testing.results.coverageRun:21:case:1"
        );
    }

    #[test]
    fn debug_runs_retain_their_mode_and_only_completed_records_offer_debugging() {
        let mut history = mixed();
        history.begin_debug(8, vec![case("lib", "tests::same")]);
        let mut browser = Browser::default();
        let live = browser.panel(&history);
        assert!(live.rows[0].label.starts_with("Run #8 · Debug · Running"));
        assert_eq!(live.title, "Run #8 · Debug · Output");
        assert!(!live.actions.iter().any(|b| b.label.starts_with("Debug")));
        let target = select(&mut browser, &history, "demo · lib");
        assert!(!target.tools.iter().any(|b| b.label == "Debug Target"));
        let pending = select(&mut browser, &history, "Queued · tests::same");
        assert!(!pending.tools.iter().any(|b| b.label == "Debug Test"));
        history.line(0, false, "test tests::same ... ok");
        history.exit(0, Some(0));
        history.finish(true, false, None);
        let finished = browser.panel(&history);
        assert!(
            finished.rows[0]
                .label
                .starts_with("Run #8 · Debug · Passed")
        );
        assert_eq!(
            button_command(&finished, "Debug Test"),
            "testing.results.debug:8:case:0"
        );
        assert_eq!(
            button_command(&finished, "Debug Test Run"),
            "testing.results.debug:8:all"
        );
        assert!(
            !finished
                .actions
                .iter()
                .any(|b| b.label == "Debug Failed Tests")
        );
        let previous = select(&mut browser, &history, "Run #7 ·");
        assert_eq!(previous.title, "Run #7 · Output");
        assert_eq!(
            button_command(&previous, "Debug Failed Tests"),
            "testing.results.debug:7:failed"
        );
    }

    #[test]
    fn history_pages_and_latest_follow_live_failures_but_keep_explicit_selection() {
        let mut history = History::default();
        for i in 1..=RUNS as u64 + 1 {
            history.begin(i, vec![case("lib", "probe")], false);
            history.finish(false, true, None);
        }
        let mut browser = Browser::default();
        let historical = select(&mut browser, &history, "Older runs");
        assert!(historical.title.starts_with("Run #1 ·"));
        assert!(
            historical
                .rows
                .iter()
                .any(|r| r.label.starts_with("Cancelled · probe"))
        );
        let newer = select(&mut browser, &history, "Newer runs");
        assert!(newer.rows.iter().any(|r| r.label.starts_with("Older runs")));
        history.begin(42, vec![case("lib", "probe")], false);
        browser.latest();
        history.line(0, false, "running 1 test");
        let live = browser.panel(&history);
        assert_eq!(live.rows[0].style, "running");
        assert!(live.rows[0].selected);
        assert!(!live.actions.iter().any(|b| b.label.starts_with("Rerun")));
        history.line(0, false, "test probe ... FAILED");
        let failure = browser.panel(&history);
        assert_eq!(failure.title, "Failed · probe");
        assert!(!failure.tools.iter().any(|b| b.label.starts_with("Rerun")));
        browser
            .apply(&history, button_command(&failure, "Show Run Output"))
            .unwrap();
        history.finish(false, false, Some("harness crashed"));
        let completed = browser.panel(&history);
        assert_eq!(completed.title, "Run #42 · Output");
        assert!(completed.lines.contains(&line("harness crashed", "stderr")));
        browser.latest();
        assert_eq!(browser.panel(&history).title, "Failed · probe");
    }
}
