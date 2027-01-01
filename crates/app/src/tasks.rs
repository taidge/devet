//! Task selection, explicit launch review, and shared run output for tests.
use super::*;
use devet_tasks::{
    Plan,
    config::Task,
    debug::configured,
    lifecycle::Outcome,
    matcher::{Collector, Problem},
    runner::{Event, Run},
};
use std::collections::VecDeque;
#[path = "task_runtime.rs"]
mod runtime;
use runtime::Execution;
pub(super) use runtime::Failure;
#[path = "testing_continuous.rs"]
mod continuous;
#[path = "test_coverage.rs"]
mod test_coverage;
#[path = "test_debug.rs"]
mod test_debug;
#[path = "test_discovery.rs"]
mod test_discovery;
#[path = "test_editor.rs"]
mod test_editor;
#[path = "test_inspection.rs"]
mod test_inspection;
#[path = "test_results.rs"]
mod test_results;
#[path = "testing.rs"]
mod testing;
pub(super) use continuous::{ScanResult, WatchReview};
pub(super) use testing::SourceScan;
#[cfg(test)]
#[path = "task_tests.rs"]
mod tests;

const PAGE: usize = 100;
const HISTORY: usize = 4000;
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Jobs {
    serial: u64,
    picker: u64,
    tasks: Vec<Task>,
    source: Option<PathBuf>,
    tests: testing::Suite,
    debug_tests: Option<test_debug::Queue>,
    coverage: test_coverage::State,
    discovery: test_discovery::State,
    test_editor: test_editor::Decorations,
    continuous: continuous::Controller,
    last: Option<Proposal>,
    run: Option<Execution>,
    watching: Vec<Execution>,
    reports: Vec<(u64, usize, Problem)>,
    pub(super) problems: Vec<Problem>,
    lines: VecDeque<(u64, String, String)>,
    bytes: usize,
    line_id: u64,
    page: usize,
    state: String,
}
#[derive(Clone)]
pub(super) struct Proposal {
    root: PathBuf,
    plan: Plan,
    origin: Origin,
}
#[derive(Clone)]
enum Origin {
    DebugHook,
    DebugTests(Box<test_debug::Request>),
    Coverage(Box<test_coverage::Request>),
    Discover(Box<test_discovery::Request>),
    Task(Option<PathBuf>),
    Tests(TestRequest),
    Continuous(Vec<usize>),
}

#[derive(Clone)]
struct TestRequest {
    version: u64,
    ids: Vec<usize>,
    policy: IgnorePolicy,
    backtrace: bool,
}

impl TestRequest {
    fn plan(&self, app: &App) -> Result<Plan, String> {
        let mut plan = app.test_plan(self.version, &self.ids, self.policy)?;
        if self.backtrace {
            app.check_test_sources(&app.jobs.tests.selected(&self.ids))?;
            for step in &mut plan.steps {
                step.env.insert("RUST_BACKTRACE".into(), "1".into());
            }
        }
        Ok(plan)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IgnorePolicy {
    Respect,
    Explicit,
}

impl Jobs {
    fn log(&mut self, style: &str, text: String) {
        self.line_id += 1;
        self.bytes += text.len();
        self.lines.push_back((self.line_id, style.into(), text));
        while self.lines.len() > HISTORY || self.bytes > MAX_OUTPUT {
            self.bytes -= self.lines.pop_front().unwrap().2.len();
        }
    }
}

pub(super) fn describe(plan: &Plan, unsaved: usize) -> String {
    let mut body = format!(
        "Run {}?\nOnly run commands from a workspace you trust.",
        plan.label.strip_prefix("Run ").unwrap_or(&plan.label)
    );
    body.push_str(&describe_steps(plan, unsaved));
    body
}

pub(super) fn describe_steps(plan: &Plan, unsaved: usize) -> String {
    let mut body = String::new();
    if unsaved != 0 {
        body.push_str(&format!(
            "\n{unsaved} unsaved editors · commands use files on disk."
        ));
    }
    for step in &plan.steps {
        // Use escaped argv instead of joining untrusted values as shell text.
        body.push_str(&format!(
            "\n\n{}\nFolder  {}\n{:?}",
            step.label,
            step.cwd.display(),
            step.program
        ));
        for arg in &step.args {
            body.push_str(&format!(" {arg:?}"));
        }
        if let Some(bg) = &step.background {
            body.push_str(&format!(
                "\nBackground · waits for output and keeps running\nStart {} · Ready {:?}",
                if bg.active_on_start {
                    format!("immediately or {:?}", bg.begins)
                } else {
                    format!("{:?}", bg.begins)
                },
                bg.ends
            ));
        }
        if !step.env.is_empty() {
            body.push_str(&format!(
                "\nEnvironment  {}",
                step.env.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    body
}

fn parse_row(s: &str, version: u64) -> Result<usize, String> {
    let (_, v) = s.split_once(':').ok_or("Invalid selection")?;
    let (v, index) = v.split_once(':').ok_or("Invalid selection")?;
    if v.parse::<u64>().ok() != Some(version) {
        return Err("Selection expired. Refresh and try again".into());
    }
    index.parse().map_err(|_| "Invalid selection".into())
}

impl App {
    pub(super) fn reset_jobs(&mut self) {
        self.close_test_snapshot();
        self.invalidate_test_marks();
        let generation = self.jobs.test_editor.generation + 1;
        let token = self.jobs.test_editor.token + 1;
        let serial = self.jobs.serial + 1;
        let picker = self.jobs.picker + 1;
        let version = self.jobs.tests.version + 1;
        self.jobs = Jobs {
            serial,
            picker,
            ..Default::default()
        };
        self.jobs.tests.version = version;
        self.reset_coverage();
        self.jobs.test_editor.generation = generation;
        self.jobs.test_editor.token = token;
        set(self.ui.activity.tests, ui::TestBadge::None);
        let ui = self.ui.tools.jobs;
        set(ui.running, false);
        self.result_rows();
        set(ui.continuous, String::new());
        set(ui.profile, self.jobs.tests.history.profile().label.clone());
        set(ui.log, vec![]);
        set(ui.status, "No tasks run yet".into());
        set(ui.page, String::new());
        set(ui.summary, "Refresh to discover Rust tests".into());
        set(ui.tests, vec![]);
        self.refresh_problems();
    }

    fn pick_task(&mut self, group: &str) -> Result<(), String> {
        let active = self
            .tabs
            .current()
            .and_then(|d| d.path.clone())
            .filter(|p| p.starts_with(&self.root));
        let mut list = configured(&self.root, active.as_deref())?;
        self.jobs.picker += 1;
        if !group.is_empty() {
            list.retain(|t| t.group == group);
        }
        if list.is_empty() {
            return Err("No matching tasks · Configure .vscode/tasks.json".into());
        }
        list.sort_by_key(|t| !t.default);
        self.jobs.tasks = list;
        self.jobs.source = active;
        if !group.is_empty()
            && (self.jobs.tasks.len() == 1
                || self.jobs.tasks.iter().filter(|t| t.default).count() == 1)
        {
            return self.choose_task(0);
        }
        self.job_picker("tasks");
        Ok(())
    }

    fn job_picker(&mut self, mode: &str) {
        self.choice = 0;
        set(self.ui.palette, mode.into());
        set(self.ui.filter, String::new());
        self.job_choices();
        self.focus(Focus::Palette);
    }
    pub(super) fn job_choices(&mut self) -> bool {
        let query = self.ui.filter.get_untracked().to_lowercase();
        let mut rows: Vec<Item> = match self.ui.palette.get_untracked().as_str() {
            "tasks" => self
                .jobs
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    [&t.plan.label, &t.detail, &t.group]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&query))
                })
                .map(|(i, t)| Item {
                    label: t.plan.label.clone(),
                    detail: if t.detail.is_empty() {
                        t.group.clone()
                    } else {
                        t.detail.clone()
                    },
                    depth: 0,
                    active: false,
                    icon: "task".into(),
                    action: Action::Cmd(format!("taskPick:{}:{i}", self.jobs.picker)),
                })
                .collect(),
            "tests" => self.test_choices(&query),
            "testProfiles" => self.profile_choices(&query),
            kind @ ("coverageFilter" | "coverageFileFilter" | "coverageSort"
            | "coverageHistory" | "coverageTarget") => self.coverage_choices(kind, &query),
            _ => return false,
        };
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(item) = rows.get_mut(self.choice) {
            item.active = true;
        }
        set(self.ui.choices, rows);
        true
    }
    fn choose_task(&mut self, index: usize) -> Result<(), String> {
        let task = self.jobs.tasks.get(index).ok_or("Task unavailable")?;
        self.review_job(Proposal {
            root: self.root.clone(),
            plan: task.plan.clone(),
            origin: Origin::Task(self.jobs.source.clone()),
        })
    }
    fn review_tests(
        &mut self,
        version: u64,
        ids: Vec<usize>,
        policy: IgnorePolicy,
        backtrace: bool,
    ) -> Result<(), String> {
        let request = TestRequest {
            version,
            ids,
            policy,
            backtrace,
        };
        self.review_job(Proposal {
            root: self.root.clone(),
            plan: request.plan(self)?,
            origin: Origin::Tests(request),
        })
    }

    fn review_job(&mut self, p: Proposal) -> Result<(), String> {
        if matches!(p.origin, Origin::DebugHook) {
            return Err("Use F5 to rerun a launch configuration with its tasks".into());
        }
        if self.job_running() {
            return Err("Stop the running task first".into());
        }
        let mut description =
            describe(&p.plan, self.tabs.docs.iter().filter(|d| d.dirty()).count());
        let label = if let Origin::Discover(request) = &p.origin {
            description.push_str(&request.run.describe());
            "Build and List Tests"
        } else if let Origin::Coverage(request) = &p.origin {
            description.push_str(&request.run.describe());
            "Run with Coverage"
        } else if let Origin::DebugTests(request) = &p.origin {
            request.describe(&mut description);
            "Debug tests"
        } else if matches!(&p.origin,Origin::Tests(request) if request.backtrace) {
            description.push_str("\nRust backtrace enabled for this run (RUST_BACKTRACE=1).\n");
            "Run with Backtrace"
        } else if matches!(p.origin, Origin::Tests(..)) {
            "Run tests"
        } else {
            "Run task"
        };
        self.review(Review::Run(Box::new(p)), label, description);
        Ok(())
    }
    pub(super) fn start_job(&mut self, p: Proposal) -> Result<(), String> {
        if self.job_running() || self.files.busy || self.git_writing() || p.root != self.root {
            return Err("Workspace changed or busy. Review the command again".into());
        }
        match &p.origin {
            Origin::Continuous(_) => return Err("Use Testing to start a continuous run".into()),
            Origin::DebugHook => {
                return Err("Launch tasks require a reviewed debug configuration".into());
            }
            Origin::Task(path) => {
                if !configured(&self.root, path.as_deref())?
                    .iter()
                    .any(|t| t.plan == p.plan)
                {
                    return Err("Task changed. Reopen the task picker".into());
                }
            }
            Origin::Discover(request) => self.check_discovery(request, &p.plan)?,
            Origin::Coverage(request) => self.check_coverage_request(request, &p.plan)?,
            Origin::DebugTests(request) => {
                self.check_test_request(request, &p.plan)?;
            }
            Origin::Tests(request) => {
                if request.plan(self)? != p.plan {
                    return Err("Test plan changed. Refresh tests".into());
                }
            }
        }
        self.begin_job(p, false)
    }

    fn begin_job(&mut self, p: Proposal, append: bool) -> Result<(), String> {
        self.jobs.serial += 1;
        let (bus, id) = (self.bus.clone(), self.jobs.serial);
        let background_test = matches!(p.origin, Origin::Continuous(_));
        let wake = move || bus.post(Message::Job(id));
        let listing = matches!(p.origin, Origin::Discover(_));
        let run = if let Origin::Discover(request) = &p.origin {
            self.begin_discovery(id, request, None, wake)?;
            None
        } else if let Origin::Coverage(request) = &p.origin {
            self.begin_coverage(id, request, wake)?;
            None
        } else if let Origin::DebugTests(request) = &p.origin {
            let run = Run::start_json(p.plan.clone(), wake)?;
            self.begin_test_build(id, request);
            Some(run)
        } else {
            Some(Run::start(
                p.plan.clone(),
                background_test || matches!(p.origin, Origin::Tests(..)),
                wake,
            )?)
        };
        if let Origin::Tests(TestRequest { ids, .. }) | Origin::Continuous(ids) = &p.origin {
            self.jobs.tests.begin(id, ids, background_test);
            if p.plan
                .steps
                .iter()
                .any(|step| step.args.iter().any(|arg| arg == "--ignored"))
            {
                self.jobs.tests.history.mark_explicit_ignored();
            }
        }
        self.jobs.run = run.map(|r| Execution::new(id, r, &p));
        if !append {
            self.jobs.lines.clear();
            self.jobs.bytes = 0;
            self.jobs.problems.clear();
            self.jobs.reports.clear();
        }
        self.jobs.page = 0;
        self.jobs.state = format!("Running · {}", p.plan.label);
        let manual_test = matches!(
            p.origin,
            Origin::Tests(..) | Origin::DebugTests(_) | Origin::Coverage(_)
        );
        if !background_test && !listing {
            self.jobs.last = Some(p);
        }
        self.refresh_problems();
        self.render(false);
        self.test_rows();
        set(self.ui.tools.jobs.running, true);
        if background_test || manual_test || listing {
            self.output_rows();
            if manual_test {
                self.open_on_test_start();
            }
        } else {
            self.show_output();
        }
        Ok(())
    }
    fn show_output(&mut self) {
        set(self.ui.tools.panel_kind, "tasks".into());
        self.suspend_terminal_panel();
        self.focus(Focus::Code);
        self.render(false);
        self.output_rows();
    }

    fn output_rows(&self) {
        let jobs = &self.jobs;
        let ui = self.ui.tools.jobs;
        let end = jobs.lines.len().saturating_sub(jobs.page * PAGE);
        let start = end.saturating_sub(PAGE);
        set(
            ui.status,
            if jobs.state.is_empty() {
                "No tasks run yet".into()
            } else {
                jobs.state.clone()
            },
        );
        set(
            ui.page,
            if end == 0 {
                String::new()
            } else {
                format!("{}–{} / {}", start + 1, end, jobs.lines.len())
            },
        );
        set(ui.log, jobs.lines.range(start..end).cloned().collect());
        if jobs.page == 0
            && let Some(node) = ui.log_node.get_untracked()
        {
            let _ = self.scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: 1_000_000.,
            });
        }
    }

    fn edit_tasks(&mut self) -> Result<(), String> {
        let dir = self.root.join(".vscode");
        let path = dir.join("tasks.json");
        if !dir.exists() {
            std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
        }
        if dunce::canonicalize(&dir).map_err(|e| e.to_string())? != dir {
            return Err("Configuration folder points outside workspace".into());
        }
        if !path.exists() {
            workspace::save(&path, include_str!("tasks-template.json"), None)?;
            self.refresh_index();
        }
        self.open(path, None)
    }

    pub(super) fn job_command(&mut self, cmd: &str) -> Result<(), String> {
        match cmd {
            "taskRun" => self.pick_task("")?,
            "taskBuild" => self.pick_task("build")?,
            "taskTest" => self.pick_task("test")?,
            "taskConfigure" => self.edit_tasks()?,
            "taskOutput" => self.show_output(),
            "taskStop" => self.stop_jobs()?,
            "taskRepeat" => self.review_job(self.jobs.last.clone().ok_or("No previous task")?)?,
            "taskPrev" | "taskNext" | "taskLatest" | "taskClear" => {
                let j = &mut self.jobs;
                j.page = match cmd {
                    "taskPrev" => (j.page + 1).min(j.lines.len().saturating_sub(1) / PAGE),
                    "taskNext" => j.page.saturating_sub(1),
                    "taskClear" => {
                        j.bytes = 0;
                        j.lines.clear();
                        0
                    }
                    _ => 0,
                };
                self.output_rows();
            }
            s if s.starts_with("taskPick:") => self.choose_task(parse_row(s, self.jobs.picker)?)?,
            "testing.openTestMessage" | "testing.rerunWithBacktrace" => {
                self.selected_test_action(cmd)?
            }
            "testing.results"
            | "testing.showMostRecentOutput"
            | "testing.reRunLastRun"
            | "testing.coverageLastRun"
            | "testing.coverageFailedFromLastRun"
            | "testing.debugLastRun"
            | "testing.debugFailedFromLastRun"
            | "testing.reRunFailedFromLastRun"
            | "testing.clearTestResults" => self.result_command(cmd)?,
            "testing.selectProfile" => self.pick_profile()?,
            s if s.starts_with("testing.profile:") => self.choose_profile(s)?,
            s if s.starts_with("testing.results.") => self.result_command(s)?,
            s if test_coverage::handles(s) => self.coverage_command(s)?,
            s if s.starts_with("tests") || s.starts_with("testing.") => self.test_command(s)?,
            _ => return Err("Unknown task command".into()),
        }
        Ok(())
    }
}
fn work_file(root: &Path, path: &Path) -> Option<PathBuf> {
    let path = dunce::canonicalize(path).ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}
