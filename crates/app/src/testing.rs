//! Test discovery is read-only. The picker and tree reference a scan version,
//! so even a delayed click cannot select a different target after a refresh.
use super::*;
use crate::language::Location;
use devet_testing::{Case, Outcome, State, results::History, results_view::Browser};
use std::collections::BTreeMap;
use ui::{TestBadge, TestRow};

// The tree retains the last outcome for each test. A badge describes
// one launch only, so rerunning a subset must not count older failures.
#[derive(Clone, Copy, Default)]
struct Results {
    failed: usize,
    passed: usize,
    skipped: usize,
}

impl Results {
    fn badge(self, mode: editor_options::TestCount) -> TestBadge {
        use editor_options::TestCount::*;
        let (n, label) = match mode {
            Failed => (self.failed, "failed tests"),
            Passed => (self.passed, "passed tests"),
            Skipped => (self.skipped, "skipped tests"),
            Off => return TestBadge::None,
        };
        if n == 0 {
            TestBadge::None
        } else {
            TestBadge::Count(n, label)
        }
    }
}

pub(in crate::app) enum SourceScan {
    Static(Vec<Case>),
    Snapshot(Arc<devet_testing::Catalog>),
}

#[derive(Default)]
pub(super) struct Suite {
    pub(super) version: u64,
    pub(super) pending: Option<String>,
    pub(super) ready: bool,
    pub(super) cases: Vec<Case>,
    // A binary listing can be reused only for identical target inputs.
    pub(super) compiled: Option<Arc<devet_testing::Catalog>>,
    pub(super) collapsed: HashSet<usize>,
    pub(super) marks_dirty: bool,
    pub(super) rescan: bool,
    pub(super) reveal: Option<usize>,
    outcomes: HashMap<usize, Outcome>,
    current: Option<(u64, Vec<usize>)>,
    pub(super) history: History,
    pub(super) browser: Browser,
    limit: usize,
    last_run: Results,
}

impl Suite {
    pub(super) fn selected(&self, ids: &[usize]) -> Vec<Case> {
        ids.iter()
            .filter_map(|&i| self.cases.get(i).cloned())
            .collect()
    }
    // A scan may add tests before a collapsed group or move a test to
    // another line. Never transfer state by list index alone.
    pub(super) fn refresh(&mut self, cases: Vec<Case>) {
        self.marks_dirty = true;
        self.reveal = None;
        if self.cases != cases {
            self.version = self.version.wrapping_add(1);
            let mut previous = std::mem::take(&mut self.outcomes);
            for (old, new) in devet_testing::continuous::remap(&self.cases, &cases) {
                if let Some(value) = previous.remove(&old) {
                    self.outcomes.insert(new, value);
                }
            }
            let group = |c: &Case| (c.manifest.clone(), c.target.clone(), c.path.clone());
            let mut folded = self
                .collapsed
                .iter()
                .filter_map(|&i| self.cases.get(i))
                .map(group)
                .collect::<HashSet<_>>();
            self.collapsed.clear();
            for (i, c) in cases.iter().enumerate() {
                if folded.is_empty() {
                    break;
                }
                if folded.remove(&group(c)) {
                    self.collapsed.insert(i);
                }
            }
            self.cases = cases;
        }
        self.ready = true;
        self.limit = self.limit.max(250);
    }

    pub(super) fn begin(&mut self, id: u64, ids: &[usize], continuous: bool) {
        self.history.begin(id, self.selected(ids), continuous);
        self.started(id, ids);
    }
    pub(super) fn begin_debug(&mut self, id: u64, ids: &[usize]) {
        self.history.begin_debug(id, self.selected(ids));
        self.started(id, ids);
    }
    fn started(&mut self, id: u64, ids: &[usize]) {
        self.marks_dirty = true;
        self.browser.latest();
        self.current = Some((id, ids.to_vec()));
        self.sync();
    }

    pub(super) fn switch_profile(&mut self, profile: devet_testing::profiles::Profile) {
        self.compiled = None;
        self.history.select_profile(profile);
        self.outcomes.clear();
        self.last_run = Results::default();
        self.marks_dirty = true;
    }

    pub(super) fn clear_results(&mut self) {
        self.marks_dirty = true;
        self.history.clear();
        self.browser.latest();
        self.outcomes.clear();
        self.last_run = Results::default();
        self.sync();
    }

    fn sync(&mut self) {
        if let Some((id, ids)) = &self.current {
            for (&idx, result) in ids.iter().zip(self.history.outcomes(*id)) {
                if self.outcomes.get(&idx) != Some(result) {
                    self.marks_dirty = true;
                    self.outcomes.insert(idx, result.clone());
                }
            }
        }
    }
    pub(super) fn finish(&mut self, success: bool, cancelled: bool, error: Option<&str>) {
        if let Some((id, _)) = &self.current {
            self.marks_dirty = true;
            self.history.finish(success, cancelled, error);
            self.last_run = Results::default();
            for outcome in self.history.outcomes(*id) {
                match outcome.state {
                    State::Failed | State::Errored => self.last_run.failed += 1,
                    State::Passed => self.last_run.passed += 1,
                    State::Skipped => self.last_run.skipped += 1,
                    _ => {}
                }
            }
            self.sync();
            self.current = None;
        }
    }
    fn failed(&self, i: usize) -> bool {
        self.outcomes
            .get(&i)
            .is_some_and(|r| matches!(r.state, State::Failed | State::Errored))
    }
    fn group(&self, i: usize) -> Result<Vec<usize>, String> {
        let case = self.cases.get(i).ok_or("Missing test")?;
        Ok(self
            .cases
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.path == case.path && c.target == case.target && c.manifest == case.manifest
            })
            .map(|(i, _)| i)
            .collect())
    }
}

fn source(c: &Case) -> Action {
    if !c.has_source() {
        return Action::Open(c.path.clone(), None);
    }
    Action::Navigate(Location {
        path: c.path.clone(),
        line: c.line,
        column: 1,
    })
}
fn marker(r: Option<&Outcome>, ignored: bool) -> (&'static str, &'static str) {
    match r.map(|o| o.state) {
        Some(State::Passed) => ("✓", "passed"),
        Some(State::Queued) => ("…", "queued"),
        Some(State::Running) => ("◷", "running"),
        Some(State::Failed | State::Errored) => ("×", "failed"),
        Some(State::Cancelled) => ("■", "stopped"),
        Some(State::Skipped) => ("–", "skipped"),
        None if ignored => ("–", "skipped"),
        None => ("○", "untested"),
    }
}

impl App {
    pub(super) fn scan_tests(&mut self, next: &str) -> Result<(), String> {
        if self.discovering_tests() {
            if next.is_empty() {
                self.jobs.tests.rescan = true;
                return Ok(());
            }
            return Err("Wait for compiled test discovery to finish".into());
        }
        if self.jobs.tests.current.is_some() {
            return Err("Wait for tests to finish before refreshing".into());
        }
        if let Some(pending) = self.jobs.tests.pending.as_mut() {
            if pending.is_empty() {
                *pending = next.into();
                return Ok(());
            }
            if next.is_empty() {
                return Ok(());
            }
            return Err("Test discovery already running".into());
        }
        self.invalidate_test_marks();
        let suite = &mut self.jobs.tests;
        suite.version += 1;
        suite.pending = Some(next.into());
        suite.ready = false;
        let (bus, id, root) = (self.bus.clone(), suite.version, self.root.clone());
        set(self.ui.tools.jobs.tests, vec![]);
        set(self.ui.tools.jobs.summary, "Discovering tests…".into());
        let snapshot = suite.compiled.is_some() || next == "testing.discoverCompiled";
        thread::spawn(move || {
            let result = if snapshot {
                devet_testing::catalog(&root).map(|c| SourceScan::Snapshot(Arc::new(c)))
            } else {
                devet_testing::discover(&root).map(SourceScan::Static)
            };
            bus.post(Message::Cases(id, result));
        });
        Ok(())
    }
    pub(in crate::app) fn test_cases(&mut self, id: u64, result: Result<SourceScan, String>) {
        if self.jobs.tests.version != id {
            return;
        }
        let Some(next) = self.jobs.tests.pending.take() else {
            return;
        };
        if std::mem::take(&mut self.jobs.tests.rescan) {
            if let Err(e) = self.scan_tests(&next) {
                self.status(e);
            }
            return;
        }
        match result {
            Ok(scan) => {
                let suite = &mut self.jobs.tests;
                let catalog = match scan {
                    SourceScan::Static(cases) => {
                        suite.refresh(cases);
                        None
                    }
                    SourceScan::Snapshot(catalog) => {
                        if suite.compiled.as_deref() == Some(&*catalog) {
                            suite.ready = true;
                            suite.marks_dirty = true;
                        } else {
                            if suite.compiled.take().is_some() {
                                self.status("Test inputs changed. Discover compiled tests again to refresh generated cases.");
                            }
                            self.jobs.tests.refresh(catalog.cases.clone());
                        }
                        Some(catalog)
                    }
                };
                self.test_rows();
                if next.is_empty()
                    || !self.ui.palette.get_untracked().is_empty()
                    || self.review.is_some()
                {
                    return;
                }
                let result = if let Some(request) = next.strip_prefix("testing.results.run:") {
                    self.review_result_run(request, test_results::Retest::Run)
                } else if let Some(request) = next.strip_prefix("testing.results.trace:") {
                    self.review_result_run(request, test_results::Retest::Backtrace)
                } else if let Some(request) = next.strip_prefix("testing.results.debug:") {
                    self.review_result_run(request, test_results::Retest::Debug)
                } else if let Some(request) = next.strip_prefix("testing.results.coverageRun:") {
                    self.review_result_run(request, test_results::Retest::Coverage)
                } else if self.panel == "testing" && next == "testing.discoverCompiled" {
                    // A click can join a passive scan already in flight.
                    if let Some(catalog) = catalog {
                        self.review_discovery(&catalog)
                    } else {
                        self.scan_tests(&next)
                    }
                } else if self.panel == "testing" {
                    self.test_command(&next)
                } else {
                    return;
                };
                if let Err(e) = result {
                    self.status(e);
                }
            }
            Err(e) => {
                set(
                    self.ui.tools.jobs.summary,
                    "Could not discover tests".into(),
                );
                self.status(e);
            }
        }
    }
    pub(in crate::app) fn update_test_badge(&self) {
        let suite = &self.jobs.tests;
        let badge = if suite.current.is_some() {
            TestBadge::Running
        } else {
            suite.last_run.badge(self.editor_options.test_count)
        };
        let watch = &self.jobs.continuous;
        set(self.ui.tools.jobs.continuous, watch.summary());
        set(
            self.ui.activity.tests,
            if badge == TestBadge::None && watch.active() {
                TestBadge::Watching
            } else {
                badge
            },
        );
    }

    pub(super) fn test_rows(&mut self) {
        if self
            .test_snapshot_run()
            .is_some_and(|id| self.jobs.tests.history.get(id).is_none())
        {
            self.close_test_snapshot();
        }
        self.sync_coverage_selection();
        self.update_test_badge();
        self.result_rows();
        self.jobs.tests.sync();
        self.refresh_test_marks();
        let suite = &mut self.jobs.tests;
        if !suite.ready {
            return;
        }
        let ui = self.ui.tools.jobs;
        let total = suite.cases.len();
        if total == 0 {
            set(ui.summary, "No Rust tests found in this workspace".into());
            set(ui.tests, vec![]);
            return;
        }
        let count = |state| suite.outcomes.values().filter(|r| r.state == state).count();
        let passed = count(State::Passed);
        let failed = count(State::Failed) + count(State::Errored);
        let skipped = count(State::Skipped);
        let suffix = if self.jobs.discovery.running() {
            " · Discovering…"
        } else if suite.current.is_some() {
            " · Running"
        } else if suite.compiled.is_some() {
            " · Compiled"
        } else {
            ""
        };
        set(
            ui.summary,
            format!("{total} tests{suffix}\n{passed} passed · {failed} failed · {skipped} skipped"),
        );
        let mut groups = BTreeMap::new();
        for (i, c) in suite.cases.iter().enumerate() {
            groups
                .entry((&c.manifest, &c.target, &c.path))
                .or_insert_with(Vec::new)
                .push(i);
        }
        let mut rows = Vec::new();
        let version = suite.version;
        let watch = |index, group| {
            Some(
                self.jobs
                    .continuous
                    .row(version, index, &suite.cases[index], group),
            )
        };
        // Reveal also works for suites larger than the current row budget.
        // Promote the requested group/leaf without mounting the whole suite.
        let mut groups = groups.into_iter().collect::<Vec<_>>();
        if let Some(i) = suite.reveal
            && total + groups.len() > suite.limit
        {
            groups.sort_by_key(|(_, ids)| !ids.contains(&i));
        }
        for ((_, target, path), mut ids) in groups {
            if rows.len() >= suite.limit {
                break;
            }
            let first = ids[0];
            let collapsed = suite.collapsed.contains(&first);
            let failures = ids.iter().filter(|i| suite.failed(**i)).count();
            let extra = if failures > 0 {
                format!(" · {failures} failed")
            } else {
                String::new()
            };
            rows.push(TestRow {
                title: format!("{} · {}{extra}", name(path), ids.len()),
                detail: format!("{} · {target}", suite.cases[first].package),
                mark: if collapsed { "›" } else { "⌄" }.into(),
                style: "test-group".into(),
                revealed: false,
                open: Action::Cmd(format!("testsToggle:{version}:{first}")),
                run: format!("testsGroup:{version}:{first}"),
                debug: Some(format!("testing.debugGroup:{version}:{first}")),
                coverage: Some(format!("testing.coverageGroup:{version}:{first}")),
                watch: watch(first, true),
                peek: ids
                    .iter()
                    .find_map(|&i| self.jobs.test_editor.peek_command(i)),
                failure: None,
            });
            if collapsed {
                continue;
            }
            if let Some(i) = suite.reveal
                && rows.len() + ids.len() > suite.limit
            {
                ids.sort_by_key(|id| *id != i);
            }
            for i in ids {
                if rows.len() >= suite.limit {
                    break;
                }
                let case = &suite.cases[i];
                let result = suite.outcomes.get(&i);
                let (mark, style) = marker(result, case.ignored);
                let label = case.name.rsplit("::").next().unwrap();
                let status = match result {
                    Some(r) => format!("{:?}", r.state),
                    None if case.ignored => "Ignored".into(),
                    None => case
                        .name
                        .rsplit_once("::")
                        .map_or("Test", |(module, _)| module)
                        .to_string(),
                };
                let failure = result
                    .and_then(|r| r.location.as_ref())
                    .map(|_| Action::Cmd(format!("testsJump:{version}:{i}")));
                rows.push(TestRow {
                    title: label.into(),
                    detail: if case.has_source() {
                        format!("{status} · {}:{}", name(&case.path), case.line)
                    } else {
                        format!("{status} · Compiled · target root {}", name(&case.path))
                    },
                    mark: mark.into(),
                    style: style.into(),
                    revealed: suite.reveal == Some(i),
                    open: source(case),
                    run: format!("testsOne:{version}:{i}"),
                    debug: Some(format!("testing.debug:{version}:{i}")),
                    coverage: Some(format!("testing.coverage:{version}:{i}")),
                    watch: watch(i, false),
                    peek: self.jobs.test_editor.peek_command(i),
                    failure,
                });
            }
        }
        if rows.len() >= suite.limit {
            rows.push(TestRow {
                title: "Show more tests".into(),
                detail: "Load next 250".into(),
                mark: "+".into(),
                style: "more".into(),
                revealed: false,
                open: Action::Cmd("testsMore".into()),
                run: "testsMore".into(),
                debug: None,
                coverage: None,
                watch: None,
                peek: None,
                failure: None,
            });
        }
        set(ui.tests, rows);
    }
    pub(super) fn test_choices(&self, query: &str) -> Vec<Item> {
        self.jobs
            .tests
            .cases
            .iter()
            .filter_map(|case| {
                let path = relative(&self.root, &case.path);
                let key = format!("{} {} {} {}", case.name, case.package, case.target, path)
                    .to_lowercase();
                query
                    .split_whitespace()
                    .all(|q| key.contains(q))
                    .then(|| Item {
                        label: case.name.clone(),
                        detail: if case.has_source() {
                            format!("{path}:{}", case.line)
                        } else {
                            format!("Compiled · {} · {} · {path}", case.package, case.target)
                        },
                        action: source(case),
                        icon: "testing".into(),
                        depth: 0,
                        active: false,
                    })
            })
            .take(200)
            .collect()
    }
    pub(super) fn test_plan(
        &self,
        version: u64,
        ids: &[usize],
        policy: IgnorePolicy,
    ) -> Result<Plan, String> {
        let s = &self.jobs.tests;
        if !s.ready || version != s.version || ids.iter().any(|&id| id >= s.cases.len()) {
            return Err("Tests changed. Refresh the test tree".into());
        }
        let mut plan = match policy {
            IgnorePolicy::Explicit => devet_testing::plan(&self.root, &s.selected(ids)),
            IgnorePolicy::Respect => devet_testing::continuous_plan(&self.root, &s.selected(ids)),
        }?;
        self.current_profile()?.apply(&mut plan)?;
        Ok(plan)
    }
    pub(in crate::app) fn review_lens_test(&mut self, id: u64) -> Result<(), String> {
        self.panel = "testing";
        self.layout();
        self.focus(Focus::Code);
        self.render(false);
        self.scan_tests(&format!("testsLens:{id}"))
    }

    pub(super) fn test_command(&mut self, cmd: &str) -> Result<(), String> {
        if matches!(cmd, "testsView" | "testsRefresh") {
            self.hide_coverage();
        }
        if cmd == "testing.stopContinuousRun" {
            self.stop_continuous("Stopped continuous run");
            return Ok(());
        }
        if self.panel != "testing" {
            self.panel = "testing";
            self.layout();
            self.focus(Focus::Code);
            self.render(false);
        }
        if cmd == "testing.discoverCompiled" {
            if self.job_running() || self.jobs.continuous.active() {
                return Err(
                    "Stop the active task or continuous run before discovering compiled tests"
                        .into(),
                );
            }
            self.hide_coverage();
            return self.scan_tests(cmd);
        }
        if cmd == "testsRefresh" || !self.jobs.tests.ready && !cmd.contains(':') {
            return self.scan_tests(if cmd == "testsView" || cmd == "testsRefresh" {
                ""
            } else {
                cmd
            });
        }
        let debug = cmd.starts_with("testing.debug");
        let coverage = cmd.starts_with("testing.coverage");
        if !debug && !coverage && (cmd.starts_with("testing.") || cmd.starts_with("testsWatch")) {
            return self.continuous_command(cmd);
        }
        let target = cmd
            .strip_prefix("testsLens:")
            .map(|token| self.lens_test_target(token.parse().map_err(|_| "Invalid CodeLens")?))
            .transpose()?;
        let debug = debug || target.as_ref().is_some_and(|t| t.3);
        let direct = target.is_some()
            || cmd.starts_with("testing.coverage:")
            || cmd.starts_with("testsOne:")
            || cmd.starts_with("testing.debug:");
        let suite = &mut self.jobs.tests;
        let v = suite.version;
        let ids = match cmd {
            _ if target.is_some() => {
                let (path, line, name, _) = target.unwrap();
                let mut matches = suite
                    .cases
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.path == path && c.name == name && c.line == line);
                let (index, _) = matches
                    .next()
                    .ok_or("No matching local test. Refresh CodeLens")?;
                if matches.next().is_some() {
                    return Err("Multiple test targets. Select a test in Testing".into());
                }
                vec![index]
            }
            "testsView" => return Ok(()),
            "testsFilter" => {
                self.job_picker("tests");
                return Ok(());
            }
            "testsMore" => {
                suite.limit += 250;
                self.test_rows();
                return Ok(());
            }
            "testsRun" | "testing.debugAll" | "testing.coverageAll" | "testing.coveragePerTest" => {
                (0..suite.cases.len()).collect()
            }
            "testsFailed" => (0..suite.cases.len())
                .filter(|&i| suite.failed(i))
                .collect(),
            "testsFile"
            | "testing.debugCurrentFile"
            | "testing.coverageCurrentFile"
            | "testing.coverageFilePerTest" => {
                let path = self
                    .tabs
                    .current()
                    .and_then(|d| d.path.as_ref())
                    .ok_or("Open a test file first")?;
                suite
                    .cases
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| &c.path == path)
                    .map(|(i, _)| i)
                    .collect()
            }
            s if s.starts_with("testsToggle:") => {
                let i = parse_row(s, v)?;
                if !suite.collapsed.insert(i) {
                    suite.collapsed.remove(&i);
                }
                self.test_rows();
                return Ok(());
            }
            s if s.starts_with("testsJump:") => {
                let i = parse_row(s, v)?;
                let result = suite.outcomes.get(&i).ok_or("No test failure available")?;
                let (path, line, column) = result.location.as_ref().ok_or("No failure location")?;
                let path = work_file(&self.root, path).ok_or("Failure is outside the workspace")?;
                let detail = result.message.lines().next().unwrap_or("Failed").to_owned();
                let location = Location {
                    path,
                    line: *line,
                    column: *column,
                };
                self.navigate(location);
                self.status(detail);
                return Ok(());
            }
            s if s.starts_with("testsOne:")
                || s.starts_with("testing.debug:")
                || s.starts_with("testing.coverage:") =>
            {
                vec![parse_row(s, v)?]
            }
            s if s.starts_with("testsGroup:")
                || s.starts_with("testing.debugGroup:")
                || s.starts_with("testing.coverageGroup:") =>
            {
                suite.group(parse_row(s, v)?)?
            }
            _ => return Err("Unknown test action".into()),
        };
        if ids.is_empty() {
            return Err("No matching tests to run".into());
        }
        let policy = if direct {
            IgnorePolicy::Explicit
        } else {
            IgnorePolicy::Respect
        };
        if coverage {
            return self.review_coverage(
                v,
                ids,
                policy,
                matches!(
                    cmd,
                    "testing.coveragePerTest" | "testing.coverageFilePerTest"
                ),
            );
        }
        if debug {
            return self.review_debug_tests(v, ids, policy);
        }
        self.review_tests(v, ids, policy, false)
    }
}
