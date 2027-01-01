//! In-memory test history, newest first. Never stores executable commands.
use super::{Case, Outcome, State, Tracker, continuous};
use crate::tracker::{Capture, Part};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

mod archive;

const MAX_RUNS: usize = 128;
const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_LINES: usize = 4096;
const MAX_LINE_BYTES: usize = 16 * 1024;

#[derive(Default)]
pub struct History {
    profile: crate::profiles::Profile,
    runs: VecDeque<Record>,
    tracker: Option<Tracker>,
    open_steps: Vec<bool>,
    failed_exit: bool,
    // Logs behind the newest run are immutable. Avoid walking the entire
    // history (or the current suite) on every line of process output.
    older_bytes: usize,
    selected_coverage: Option<CoverageKey>,
}
pub struct Record {
    pub profile: crate::profiles::Profile,
    pub id: u64,
    pub continuous: bool,
    /// The executed harness plan explicitly requested ignored tests.
    pub explicit_ignored: bool,
    pub debug: bool,
    pub coverage: bool,
    reports: Option<crate::coverage_run::Reports>,
    // Clearing an archive must not let a delayed completion recreate it.
    coverage_received: bool,
    pub cases: Vec<Case>,
    pub steps: Vec<usize>, // indexed by case
    pub lines: VecDeque<Output>,
    pub dropped: usize,
    pub status: Status,
    pub error: Option<String>,
    started: Instant,
    elapsed: Option<Duration>,
    outcomes: Vec<Outcome>,
    metadata_bytes: usize,
    output_bytes: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoverageScope {
    All,
    Step(usize),
    Case(usize),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CoverageKey {
    pub run: u64,
    pub scope: CoverageScope,
}
pub struct Output {
    pub step: usize,
    pub stderr: bool,
    pub text: String,
    pub(super) capture: Option<Capture>,
}

impl Output {
    fn bytes(&self) -> usize {
        let location = match self.capture.as_ref().map(|c| &c.part) {
            Some(Part::Panic(Some(position))) => {
                std::mem::size_of_val(position.as_ref()) + position.0.capacity()
            }
            _ => 0,
        };
        self.text.capacity() + location
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    Passed,
    Failed,
    Cancelled,
}
#[derive(Clone, Copy, Debug)]
pub enum Scope {
    All,
    Failed,
    Case(usize),
    Step(usize),
}

fn bounded(text: &str) -> String {
    if text.len() <= MAX_LINE_BYTES {
        return text.to_owned();
    }
    let mut result = String::with_capacity(MAX_LINE_BYTES);
    result.push_str(&text[..text.floor_char_boundary(MAX_LINE_BYTES - '…'.len_utf8())]);
    result.push('…');
    result
}

impl Record {
    pub fn duration(&self) -> Duration {
        self.elapsed.unwrap_or_else(|| self.started.elapsed())
    }

    fn push(&mut self, step: usize, stderr: bool, text: String, capture: Option<Capture>) {
        let output = Output {
            step,
            stderr,
            text,
            capture,
        };
        let bytes = output.bytes();
        // Evict before pushing to avoid growing the deque at its capacity.
        while self.lines.len() >= MAX_LINES || self.output_bytes + bytes > MAX_OUTPUT_BYTES {
            let Some(removed) = self.lines.pop_front() else {
                break;
            };
            self.output_bytes -= removed.bytes();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.output_bytes += bytes;
        self.lines.push_back(output);
    }

    fn measure(&mut self) {
        self.metadata_bytes = size_of::<Self>()
            + self.cases.capacity() * size_of::<Case>()
            + self.steps.capacity() * size_of::<usize>()
            + self.outcomes.capacity().max(self.cases.len()) * size_of::<Outcome>()
            + self.error.as_ref().map_or(0, String::capacity);
        for case in &self.cases {
            self.metadata_bytes += case.name.capacity()
                + case.package.capacity()
                + case.target.capacity()
                + case.manifest.capacity()
                + case.path.capacity()
                + case.root.capacity();
        }
        for outcome in &self.outcomes {
            self.metadata_bytes += outcome.message.capacity()
                + outcome
                    .location
                    .as_ref()
                    .map_or(0, |(path, _, _)| path.capacity());
        }
    }

    fn retained(&self) -> usize {
        self.metadata_bytes + self.output_bytes + self.lines.capacity() * size_of::<Output>()
    }
}

impl History {
    pub fn runs(&self) -> &VecDeque<Record> {
        &self.runs
    }

    pub fn get(&self, id: u64) -> Option<&Record> {
        self.runs.iter().find(|r| r.id == id)
    }

    pub fn outcomes(&self, id: u64) -> &[Outcome] {
        if let Some(tracker) = &self.tracker
            && self.runs.front().is_some_and(|r| r.id == id)
        {
            return tracker.results();
        }
        self.get(id)
            .map(|r| r.outcomes.as_slice())
            .unwrap_or_default()
    }

    fn trim(&mut self) {
        let latest = self.runs.front().map_or(0, Record::retained);
        // Keep the latest suite complete even when its case identities alone
        // exceed the history budget. Never leave a partially rerunnable record.
        while self.runs.len() > 1
            && (self.runs.len() > MAX_RUNS || self.older_bytes + latest > MAX_HISTORY_BYTES)
        {
            if let Some(evicted) = self.runs.pop_back() {
                self.older_bytes -= evicted.retained();
                if self
                    .selected_coverage
                    .is_some_and(|key| key.run == evicted.id)
                {
                    self.selected_coverage = None;
                }
            }
        }
    }

    pub fn begin_debug(&mut self, id: u64, cases: Vec<Case>) {
        self.start(id, cases, false, true);
    }

    pub fn begin(&mut self, id: u64, cases: Vec<Case>, continuous: bool) {
        self.start(id, cases, continuous, false);
    }

    fn start(&mut self, id: u64, cases: Vec<Case>, continuous: bool, debug: bool) {
        if self.get(id).is_some() {
            return;
        }
        if self.tracker.is_some() {
            self.finish(false, true, None);
        }
        self.older_bytes += self.runs.front().map_or(0, Record::retained);
        let tracker = Tracker::new(&cases);
        let (steps, count) = tracker.step_indices();
        self.tracker = Some(tracker);
        self.open_steps = vec![true; count];
        self.failed_exit = false;
        let mut record = Record {
            profile: self.profile.clone(),
            id,
            continuous,
            explicit_ignored: false,
            debug,
            coverage: false,
            reports: None,
            coverage_received: false,
            cases,
            steps,
            lines: VecDeque::new(),
            dropped: 0,
            status: Status::Running,
            error: None,
            started: Instant::now(),
            elapsed: None,
            outcomes: Vec::new(),
            metadata_bytes: 0,
            output_bytes: 0,
        };
        record.measure();
        self.runs.push_front(record);
        self.trim();
    }

    pub fn profile(&self) -> &crate::profiles::Profile {
        &self.profile
    }

    pub fn select_profile(&mut self, profile: crate::profiles::Profile) {
        self.profile = profile;
        self.selected_coverage = None;
    }

    pub fn mark_coverage(&mut self) {
        if self.tracker.is_some()
            && let Some(record) = self.runs.front_mut()
        {
            record.coverage = true;
        }
    }
    pub fn mark_explicit_ignored(&mut self) {
        if self.tracker.is_some()
            && let Some(record) = self.runs.front_mut()
        {
            record.explicit_ignored = true;
        }
    }

    pub fn line(&mut self, step: usize, stderr: bool, text: &str) {
        if self.open_steps.get(step) != Some(&true) {
            return;
        }
        let (Some(tracker), Some(record)) = (&mut self.tracker, self.runs.front_mut()) else {
            return;
        };
        // Cargo diagnostics and raw process stderr never drive harness state.
        // Parse stdout before clipping the display copy: names can be long.
        let capture = if stderr {
            None
        } else {
            tracker.observe(step, text)
        };
        record.push(step, stderr, bounded(text), capture);
        self.trim();
    }

    /// An explicit process boundary in per-test coverage runs. Output alone
    /// must never be able to re-enable parsing of harness status rows.
    pub fn next_invocation(&mut self, step: usize) {
        if self.open_steps.get(step) == Some(&true)
            && let Some(tracker) = &mut self.tracker
        {
            tracker.next_invocation(step);
        }
    }

    pub fn exit(&mut self, step: usize, code: Option<i32>) {
        let Some(open) = self.open_steps.get_mut(step).filter(|s| **s) else {
            return;
        };
        *open = false;
        let (Some(tracker), Some(record)) = (&mut self.tracker, self.runs.front_mut()) else {
            return;
        };
        if code == Some(0) {
            tracker.step_succeeded(step);
        } else {
            // The final task event distinguishes a cancelled process from a
            // broken test binary. Leave unresolved outcomes pending until then.
            self.failed_exit = true;
        }
        let message = match code {
            Some(code) => format!("Process exited with code {code}"),
            None => "Process terminated without an exit code".into(),
        };
        record.push(step, code != Some(0), message, None);
        self.trim();
    }

    pub fn finish(&mut self, success: bool, cancelled: bool, error: Option<&str>) {
        let (Some(mut tracker), Some(record)) = (self.tracker.take(), self.runs.front_mut()) else {
            return;
        };
        self.selected_coverage = None;
        self.open_steps = Vec::new();
        record.elapsed = Some(record.started.elapsed());
        record.error = error.filter(|text| !text.is_empty()).map(bounded);
        let success = success && !self.failed_exit && record.error.is_none();
        tracker.finish(success, cancelled);
        record.outcomes = tracker.into_results();
        record.status = if cancelled {
            Status::Cancelled
        } else if !success || record.outcomes.iter().any(failed) {
            Status::Failed
        } else {
            Status::Passed
        };
        record.measure();
        self.trim();
    }

    pub fn clear(&mut self) {
        self.runs.truncate(usize::from(self.tracker.is_some()));
        self.older_bytes = 0;
        self.selected_coverage = None;
    }

    pub fn remap(&self, id: u64, scope: Scope, discovered: &[Case]) -> Result<Vec<usize>, String> {
        let run = self.get(id).ok_or("This test run is no longer available")?;
        if run.status == Status::Running {
            return Err("Wait for this test run to finish before rerunning it".into());
        }
        let selected = |i: usize| match scope {
            Scope::All => true,
            Scope::Failed => failed(&run.outcomes[i]),
            Scope::Case(case) => i == case,
            Scope::Step(step) => run.steps[i] == step,
        };
        let count = (0..run.cases.len()).filter(|&i| selected(i)).count();
        if count == 0 {
            return Err(match scope {
                Scope::Failed => "No failed tests in this run",
                _ => "No tests in this selection",
            }
            .into());
        }
        // Resolve against the entire old scan, even for a single row. Filtering
        // first would conceal ambiguous old identities and permit stale actions.
        let indices: Vec<_> = continuous::remap(&run.cases, discovered)
            .into_iter()
            .filter_map(|(old, new)| selected(old).then_some(new))
            .collect();
        if indices.len() != count {
            return Err(
                "Some tests are missing or ambiguous. Refresh tests and select again.".into(),
            );
        }
        Ok(indices)
    }
}

fn failed(outcome: &Outcome) -> bool {
    matches!(outcome.state, State::Failed | State::Errored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(target: &str, name: &str) -> Case {
        Case {
            root: "workspace".into(),
            package: "example".into(),
            manifest: "workspace/Cargo.toml".into(),
            path: "workspace/src/lib.rs".into(),
            line: 3,
            source_key: 1,
            target: target.into(),
            name: name.into(),
            ignored: false,
        }
    }

    pub(super) fn suite() -> Vec<Case> {
        vec![
            case("lib", "tests::same"),
            case("bin:demo", "tests::same"),
            case("lib", "tests::other"),
        ]
    }

    #[test]
    fn stdout_alone_updates_the_live_tracker_and_its_results_move_into_history() {
        let mut history = History::default();
        history.begin(9, suite(), true);
        let run = history.get(9).unwrap();
        assert!(run.continuous);
        assert_eq!(run.status, Status::Running);
        assert_eq!(run.steps, [0, 1, 0]);
        assert!(run.outcomes.is_empty());
        let live = history.outcomes(9).as_ptr();
        history.line(1, true, "test tests::same ... FAILED");
        history.line(0, true, "test result: ok.");
        history.line(99, false, "test tests::same ... ok");
        assert!(history.outcomes(9).iter().all(|o| o.state == State::Queued));
        assert_eq!(history.get(9).unwrap().lines.len(), 2);
        history.line(0, false, "running 2 tests");
        history.line(1, false, "test tests::same ... FAILED");
        history.line(1, false, "---- tests::same stdout ----");
        history.line(
            1,
            false,
            "thread 'tests::same' panicked at src/lib.rs:41:2:",
        );
        history.line(1, true, "noisy warning");
        history.line(1, false, "expected 2");
        assert_eq!(history.outcomes(9)[0].state, State::Running);
        assert_eq!(history.outcomes(9)[1].message, "expected 2");
        history.line(0, false, "test tests::same ... ok");
        history.exit(0, Some(0));
        history.line(0, false, "test tests::same ... FAILED");
        history.exit(0, Some(1));
        history.exit(1, Some(101));
        let run = history.get(9).unwrap();
        assert!(run.lines[0].stderr);
        assert_eq!(run.lines[0].step, 1);
        assert!(run.lines.back().unwrap().text.contains("101"));
        history.finish(false, false, None);
        let run = history.get(9).unwrap();
        assert_eq!(run.status, Status::Failed);
        assert_eq!(run.elapsed, Some(run.duration()));
        assert_eq!(live, history.outcomes(9).as_ptr());
        assert!(history.tracker.is_none());
        let results = history.outcomes(9);
        assert_eq!(results[0].state, State::Passed);
        assert_eq!(results[1].state, State::Failed);
        assert_eq!(
            results[1].location,
            Some((run.cases[1].path.clone(), 41, 2))
        );
        assert_eq!(results[2].state, State::Skipped);
    }

    #[test]
    fn ignore_mode_comes_from_the_actual_plan_and_only_marks_the_active_run() {
        let mut history = History::default();
        let mut ignored = case("lib", "opt_in");
        ignored.ignored = true;
        history.mark_explicit_ignored();
        history.begin(1, vec![ignored.clone()], true);
        assert!(!history.runs()[0].explicit_ignored);
        history.finish(true, false, None);
        history.mark_explicit_ignored();
        assert!(!history.runs()[0].explicit_ignored);
        history.begin(2, vec![ignored], false);
        history.mark_explicit_ignored();
        history.finish(true, false, None);
        history.begin(3, suite(), false);
        assert!(history.get(2).unwrap().explicit_ignored);
        assert!(!history.get(3).unwrap().explicit_ignored);
    }

    #[test]
    fn clear_and_late_events_preserve_only_the_active_record() {
        let mut history = History::default();
        history.begin(1, suite(), false);
        history.line(0, false, "test tests::same ... ok");
        history.finish(true, false, None);
        assert_eq!(history.get(1).unwrap().status, Status::Passed);
        history.begin(2, suite(), true);
        history.line(0, false, "test tests::same ... FAILED");
        assert_eq!(history.outcomes(1)[0].state, State::Passed);
        history.clear();
        assert!(history.get(1).is_none());
        assert!(history.outcomes(1).is_empty());
        assert_eq!(history.runs().len(), 1);
        assert_eq!(history.runs()[0].lines.len(), 1);
        assert_eq!(history.outcomes(2)[0].state, State::Failed);
        history.exit(0, None);
        history.finish(false, true, Some("stopped"));
        history.line(1, false, "test tests::same ... ok");
        history.exit(1, Some(0));
        history.finish(true, false, None);
        let run = history.get(2).unwrap();
        assert_eq!(run.status, Status::Cancelled);
        assert_eq!(run.error.as_deref(), Some("stopped"));
        assert_eq!(run.lines.len(), 2);
        assert_eq!(history.outcomes(2)[0].state, State::Failed);
        assert_eq!(history.outcomes(2)[1].state, State::Cancelled);
        assert_eq!(history.outcomes(2)[2].state, State::Cancelled);
        history.clear();
        assert!(history.runs().is_empty());
    }

    #[test]
    fn remapping_is_atomic_for_each_requested_scope() {
        let cases = suite();
        let mut history = History::default();
        history.begin(7, cases.clone(), false);
        assert!(history.remap(7, Scope::All, &cases).is_err());
        history.line(0, false, "test tests::same ... ok");
        history.line(0, false, "test tests::other ... FAILED");
        history.exit(1, None);
        history.finish(true, false, None);
        assert_eq!(history.get(7).unwrap().status, Status::Failed);
        assert_eq!(history.outcomes(7)[1].state, State::Errored);
        let mut next: Vec<_> = cases.iter().rev().cloned().collect();
        next[0].line = 500;
        next[1].ignored = true;
        assert_eq!(history.remap(7, Scope::All, &next).unwrap(), [2, 1, 0]);
        assert_eq!(history.remap(7, Scope::Failed, &next).unwrap(), [1, 0]);
        assert_eq!(history.remap(7, Scope::Step(0), &next).unwrap(), [2, 0]);
        assert_eq!(history.remap(7, Scope::Case(1), &next).unwrap(), [1]);
        for scope in [Scope::Step(2), Scope::Case(3)] {
            assert!(history.remap(7, scope, &next).is_err());
        }
        next[1].path = "workspace/src/bin.rs".into();
        assert!(history.remap(7, Scope::Failed, &next).is_err());
        assert!(history.remap(7, Scope::All, &next).is_err());
        assert_eq!(history.remap(7, Scope::Step(0), &next).unwrap(), [2, 0]);
        next.push(cases[0].clone());
        assert!(history.remap(7, Scope::Case(0), &next).is_err());
        history.begin(8, vec![cases[2].clone(), cases[2].clone()], false);
        history.finish(true, false, None);
        assert!(history.remap(8, Scope::Case(0), &cases).is_err());
        assert!(history.remap(8, Scope::Failed, &cases).is_err());
        assert!(history.remap(999, Scope::All, &cases).is_err());
    }

    #[test]
    fn split_target_steps_follow_argument_limits_and_parse_before_clipping() {
        let long = "a".repeat(17_000);
        let cases = vec![
            case("lib", &long),
            case("lib", &"b".repeat(8_000)),
            case("lib", "after"),
        ];
        let mut history = History::default();
        history.begin(1, cases.clone(), false);
        assert_eq!(history.runs()[0].steps, [0, 1, 1]);
        history.line(0, false, &format!("test {long} ... ok"));
        history.line(
            1,
            false,
            &format!("test after ... ignored, {}", "🌊".repeat(5000)),
        );
        assert_eq!(history.outcomes(1)[0].state, State::Passed);
        assert_eq!(history.outcomes(1)[2].state, State::Skipped);
        assert!(history.outcomes(1)[2].message.len() <= 1024);
        history.finish(true, false, None);
        assert_eq!(history.remap(1, Scope::Step(1), &cases).unwrap(), [1, 2]);
        assert!(
            history.runs()[0]
                .lines
                .iter()
                .all(|l| l.text.ends_with('…'))
        );
    }

    #[test]
    fn output_evicts_oldest_lines_on_both_limits_and_bounds_errors() {
        let mut history = History::default();
        history.begin(1, suite(), false);
        for i in 0..MAX_LINES + 5 {
            history.line(0, true, &i.to_string());
        }
        let run = &history.runs()[0];
        assert_eq!(run.dropped, 5);
        assert_eq!(run.lines.len(), MAX_LINES);
        assert_eq!(run.lines[0].text, "5");
        let large = "测试".repeat(MAX_LINE_BYTES / 3);
        for _ in 0..140 {
            history.line(1, true, &large);
        }
        history.finish(false, false, Some(&large));
        let run = &history.runs()[0];
        assert_eq!(run.dropped + run.lines.len(), MAX_LINES + 5 + 140);
        assert!(run.output_bytes <= MAX_OUTPUT_BYTES);
        assert!(run.lines.len() <= MAX_OUTPUT_BYTES / MAX_LINE_BYTES);
        let last = run.lines.back().unwrap();
        assert!(last.text.ends_with('…'));
        assert!(last.text.len() <= MAX_LINE_BYTES);
        assert_eq!(run.error.as_deref(), Some(last.text.as_str()));
    }

    #[test]
    fn retention_evicts_whole_records_but_never_the_latest_cases() {
        let mut history = History::default();
        for id in 0..=MAX_RUNS {
            history.begin(id as u64, suite(), false);
            history.finish(true, false, None);
        }
        assert_eq!(history.runs().len(), MAX_RUNS);
        assert_eq!(history.runs()[0].id, MAX_RUNS as u64);
        assert!(history.get(0).is_none());
        let row = "a".repeat(MAX_LINE_BYTES);
        for id in 200..210 {
            history.begin(id, suite(), false);
            for _ in 0..MAX_OUTPUT_BYTES / MAX_LINE_BYTES {
                history.line(0, true, &row);
            }
            history.finish(true, false, None);
            assert!(
                history.runs().iter().map(Record::retained).sum::<usize>() <= MAX_HISTORY_BYTES
            );
        }
        assert!(history.get(200).is_none());
        let mut cases = suite();
        cases[0].package.reserve(MAX_HISTORY_BYTES);
        history.begin(210, cases, false);
        history.finish(true, false, None);
        assert_eq!(history.runs().len(), 1);
        assert_eq!(history.runs()[0].cases.len(), 3);
        assert_eq!(history.outcomes(210).len(), 3);
    }
}
