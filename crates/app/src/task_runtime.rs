//! A task may become ready long before it exits. The launch flow consumes a
//! wait ticket once, while the task worker keeps collecting build diagnostics.
use super::*;

#[derive(Clone, Copy, Default)]
pub(in crate::app) enum Failure {
    #[default]
    Runner,
    Exit(i32),
    Diagnostics(Option<(u64, u64)>),
}

pub(super) struct Execution {
    id: u64,
    worker: Run,
    plan: Plan,
    debug_owned: bool,
    tests: bool,
    continuous: bool,
    waiting: Option<u64>,
    stopping: bool,
    ready: bool,
    cycle: u64,
    busy: HashSet<usize>,
    errors: HashSet<usize>,
    collectors: HashMap<usize, [Collector; 2]>,
    exit_code: Option<i32>,
}

impl Execution {
    pub(super) fn new(id: u64, worker: Run, proposal: &Proposal) -> Self {
        let debug_owned = matches!(proposal.origin, Origin::DebugHook);
        Self {
            id,
            worker,
            plan: proposal.plan.clone(),
            debug_owned,
            tests: matches!(proposal.origin, Origin::Tests(..) | Origin::Continuous(_)),
            continuous: matches!(proposal.origin, Origin::Continuous(_)),
            waiting: debug_owned.then_some(id),
            stopping: false,
            ready: false,
            cycle: 0,
            busy: HashSet::new(),
            errors: HashSet::new(),
            collectors: HashMap::new(),
            exit_code: None,
        }
    }

    fn watch(&self) -> bool {
        self.plan.steps.iter().any(|s| s.background.is_some())
    }

    fn reusable(&self, plan: &Plan) -> bool {
        self.watch() && !self.stopping && self.waiting.is_none() && self.plan == *plan
    }

    fn cancel(&mut self) {
        self.stopping = true;
        self.worker.cancel();
    }

    fn reset_streams(&mut self, index: usize) {
        let step = &self.plan.steps[index];
        self.collectors.insert(
            index,
            std::array::from_fn(|_| Collector::new(&step.cwd, &step.matchers)),
        );
    }

    fn watch_status(&self) -> String {
        let state = if self.stopping {
            "Stopping"
        } else if !self.busy.is_empty() {
            "Building"
        } else if !self.ready {
            "Waiting for ready signal"
        } else if self.errors.is_empty() {
            "Watching"
        } else {
            "Watching · errors"
        };
        format!("{state} · {}", self.plan.label)
    }
}

impl Jobs {
    fn executions(&self) -> impl Iterator<Item = &Execution> {
        self.run.iter().chain(&self.watching)
    }

    fn executions_mut(&mut self) -> impl Iterator<Item = &mut Execution> {
        self.run.iter_mut().chain(&mut self.watching)
    }

    fn remove_execution(&mut self, id: u64) -> Option<Execution> {
        if self.run.as_ref().is_some_and(|r| r.id == id) {
            return self.run.take();
        }
        let i = self.watching.iter().position(|r| r.id == id)?;
        Some(self.watching.remove(i))
    }

    fn clear_cycle(&mut self, id: u64, step: usize) -> bool {
        let initial = self.reports.len();
        self.reports
            .retain(|(owner, index, _)| (*owner, *index) != (id, step));
        if self.reports.len() == initial {
            return false;
        }
        self.problems.clear();
        for (_, _, p) in &self.reports {
            if !self.problems.contains(p) {
                self.problems.push(p.clone());
            }
        }
        true
    }

    fn report(&mut self, run: &mut Execution, step: usize, issue: Problem) -> bool {
        if issue.severity == 1 {
            run.errors.insert(step);
        }
        if self.reports.len() >= 1000
            || self
                .reports
                .iter()
                .any(|(id, i, p)| *id == run.id && *i == step && *p == issue)
        {
            return false;
        }
        if !self.problems.contains(&issue) {
            self.problems.push(issue.clone());
        }
        self.reports.push((run.id, step, issue));
        true
    }
}

impl App {
    pub(in crate::app) fn job_running(&self) -> bool {
        self.discovering_tests()
            || self.coverage_running()
            || self.debugging_tests()
            || self.jobs.run.is_some()
            || !self.jobs.watching.is_empty()
    }

    /// Idle watchers retain their workers but release the foreground slot.
    pub(in crate::app) fn job_blocking(&self) -> bool {
        self.discovering_tests()
            || self.coverage_running()
            || self.debugging_tests()
            || self.jobs.run.is_some()
            || self
                .jobs
                .watching
                .iter()
                .any(|w| w.stopping || w.waiting.is_some())
    }

    pub(in crate::app) fn may_start_hook(&self, plan: &Plan) -> bool {
        !self.job_blocking()
            || (self.jobs.run.as_ref().is_some_and(|r| r.reusable(plan))
                && !self
                    .jobs
                    .watching
                    .iter()
                    .any(|w| w.stopping || w.waiting.is_some()))
    }

    /// The caller has already checked the reviewed task definition on disk.
    /// A matching user-started watcher can be borrowed, never adopted.
    pub(in crate::app) fn start_hook_job(
        &mut self,
        plan: Plan,
        append: bool,
    ) -> Result<u64, String> {
        if !self.may_start_hook(&plan) || self.files.busy || self.git_writing() {
            return Err("Workspace busy. Review the launch again".into());
        }
        let ticket = self.jobs.serial + 1;
        let reuse = self
            .jobs
            .executions_mut()
            .find(|r| r.reusable(&plan))
            .map(|r| {
                r.waiting = Some(ticket);
                r.id
            });
        if let Some(id) = reuse {
            self.jobs.serial = ticket;
            self.jobs.log(
                "task-title",
                format!("Using existing background task · {}", plan.label),
            );
            self.bus.post(Message::Job(id));
            self.show_output();
            return Ok(ticket);
        }
        let append = !self.jobs.watching.is_empty()
            || (append
                && self
                    .jobs
                    .last
                    .as_ref()
                    .is_some_and(|p| matches!(p.origin, Origin::DebugHook)));
        self.begin_job(
            Proposal {
                root: self.root.clone(),
                plan,
                origin: Origin::DebugHook,
            },
            append,
        )?;
        Ok(self.jobs.serial)
    }

    /// Wait until reviews and other modal UI have closed. A new build can
    /// start during a prompt, so evaluate readiness at the point of use.
    pub(in crate::app) fn release_ready_hook(&mut self) {
        let signal = self.jobs.watching.iter_mut().find_map(|w| {
            if w.stopping || !w.busy.is_empty() {
                return None;
            }
            let ticket = w.waiting.take()?;
            Some((
                ticket,
                if w.errors.is_empty() {
                    Outcome::Success
                } else {
                    Outcome::Failed
                },
                (w.id, w.cycle),
            ))
        });
        if let Some((ticket, outcome, generation)) = signal {
            self.hook_finished(ticket, outcome, Failure::Diagnostics(Some(generation)));
        }
    }

    pub(in crate::app) fn current_task_failure(&self, failure: Failure) -> bool {
        let Failure::Diagnostics(Some((id, cycle))) = failure else {
            return true;
        };
        self.jobs
            .executions()
            .any(|w| w.id == id && w.cycle == cycle && w.ready && w.busy.is_empty() && !w.stopping)
    }

    pub(in crate::app) fn release_debug_jobs(&mut self) {
        for job in self.jobs.executions_mut() {
            job.waiting = None;
            if job.debug_owned {
                job.cancel();
            }
        }
    }

    pub(super) fn cancel_continuous_job(&mut self) {
        self.cancel_discovery(true);
        if let Some(run) = self.jobs.run.as_mut().filter(|r| r.continuous) {
            run.cancel();
            self.jobs.state = "Stopping continuous test run…".into();
            self.output_rows();
        }
    }

    pub(in crate::app) fn stop_jobs(&mut self) -> Result<(), String> {
        if self.debugging_tests() && self.jobs.run.is_none() {
            self.debug_control(crate::dap::Control::Stop)?;
        }
        if !self.job_running() {
            return Err("No task running".into());
        }
        self.cancel_discovery(false);
        self.stop_coverage();
        for job in self.jobs.executions_mut() {
            job.cancel();
        }
        self.jobs.state = "Stopping…".into();
        self.output_rows();
        Ok(())
    }

    pub(in crate::app) fn poll_job(&mut self, id: u64) {
        if self.poll_discovery(id) || self.poll_coverage(id) {
            return;
        }
        let Some(mut run) = self.jobs.remove_execution(id) else {
            return;
        };
        let events = run.worker.drain();
        let changed = !events.is_empty();
        let j = &mut self.jobs;
        let mut refresh = false;
        let mut finished = None;
        let mut done = false;
        let mut reveal_failure = false;
        let mut completed_tests = None;
        let mut build_done = None;
        for event in events {
            match event {
                Event::Start(index) => {
                    run.exit_code = None;
                    run.reset_streams(index);
                    let step = &run.plan.steps[index];
                    j.state = if step.background.is_some() {
                        run.watch_status()
                    } else {
                        format!("Running · {}", step.label)
                    };
                    j.log(
                        "task-title",
                        format!("▶ {}   ·   {}", step.label, step.cwd.display()),
                    );
                }
                Event::Activity { step, busy } => {
                    if busy && run.busy.insert(step) {
                        run.cycle = run.cycle.wrapping_add(1);
                        run.reset_streams(step);
                        run.errors.remove(&step);
                        refresh |= j.clear_cycle(id, step);
                    } else if !busy {
                        run.busy.remove(&step);
                    }
                    j.state = run.watch_status();
                }
                Event::Waiting { step, started } => {
                    if !run.stopping {
                        let item = &run.plan.steps[step];
                        if let Some(bg) = &item.background {
                            let (name, pattern) = if started {
                                ("endsPattern", &bg.ends)
                            } else {
                                ("beginsPattern", &bg.begins)
                            };
                            let hint = if run.waiting.is_some() {
                                "Shift+F5 to cancel"
                            } else {
                                "Stop to cancel"
                            };
                            j.state = format!("Waiting for {name} · {} · {hint}", item.label);
                            j.log("stderr",format!("{} · Check problemMatcher.background.{name} {pattern:?} against the task output.",item.label));
                        }
                    }
                }
                Event::Ready => {
                    run.ready = true;
                    j.state = run.watch_status();
                    if !run.stopping {
                        j.log("task-title", format!("Ready · {}", run.plan.label));
                    }
                }
                Event::Line { step, stderr, text } => {
                    if let Some(queue) = j.debug_tests.as_mut() {
                        if !stderr {
                            queue.capture(step, &text);
                            continue;
                        }
                        j.tests.history.line(step / 2, true, &text);
                    }
                    if let Some(m) = run.collectors.get_mut(&step)
                        && let Some(mut issue) = m[usize::from(stderr)].line(&text)
                        && let Some(path) = work_file(&self.root, &issue.path)
                    {
                        issue.path = path;
                        refresh |= j.report(&mut run, step, issue);
                    }
                    if run.tests {
                        j.tests.history.line(step, stderr, &text);
                    }
                    j.log(if stderr { "stderr" } else { "" }, text);
                }
                Event::Exit { step, code } => {
                    if run.tests {
                        j.tests.history.exit(step, code);
                    }
                    run.exit_code = code;
                    let name = &run.plan.steps[step].label;
                    let msg = code.map_or("terminated".into(), |n| format!("exit code {n}"));
                    j.log(
                        if code == Some(0) {
                            "success"
                        } else {
                            "failure"
                        },
                        format!("{name} · {msg}"),
                    );
                    run.collectors.remove(&step);
                    run.busy.remove(&step);
                }
                Event::Done {
                    success,
                    cancelled,
                    error,
                } => {
                    done = true;
                    let cancelled = cancelled || run.stopping;
                    let success = success && !cancelled;
                    if j.debug_tests.is_some() {
                        build_done = Some((success, cancelled, error));
                        continue;
                    }
                    if let Some(ticket) = run.waiting.take() {
                        let code = run.exit_code.filter(|_| error.is_none());
                        let outcome = if cancelled || (code.is_none() && error.is_none()) {
                            Outcome::Cancelled
                        } else if success && (!run.watch() || run.errors.is_empty()) {
                            Outcome::Success
                        } else {
                            Outcome::Failed
                        };
                        let reason = if success && run.watch() {
                            Failure::Diagnostics(None)
                        } else {
                            code.map_or(Failure::Runner, Failure::Exit)
                        };
                        finished = Some((ticket, outcome, reason));
                    }
                    if run.tests {
                        j.tests.finish(success, cancelled, error.as_deref());
                        completed_tests = Some(run.continuous);
                        reveal_failure = !run.continuous
                            && j.tests.history.get(id).is_some_and(|r| {
                                r.status == devet_testing::results::Status::Failed
                            });
                    }
                    let state = if cancelled {
                        "Cancelled"
                    } else if success {
                        "Succeeded"
                    } else {
                        "Failed"
                    };
                    j.state = format!("{state} · {}", run.plan.label);
                    if let Some(e) = error {
                        j.log("failure", e);
                    }
                    if !run.stopping || !run.debug_owned {
                        set(self.ui.status, j.state.clone());
                    }
                }
            }
        }
        if !done {
            if run.ready {
                j.watching.push(run);
            } else {
                j.run = Some(run);
            }
        } else if let Some(other) = j.watching.last()
            && j.run.is_none()
        {
            j.state = other.watch_status();
        }
        set(self.ui.tools.jobs.running, self.job_running());
        if refresh {
            self.refresh_problems();
            self.render(false);
        }
        if changed {
            self.output_rows();
            self.test_rows();
        }
        if let Some((success, cancelled, error)) = build_done {
            return self.test_build_finished(success, cancelled, error);
        }
        if let Some(continuous) = completed_tests {
            self.after_tests(id, continuous, reveal_failure);
        }
        if let Some((ticket, outcome, reason)) = finished {
            self.hook_finished(ticket, outcome, reason);
        }
    }
    pub(super) fn after_tests(&mut self, id: u64, continuous: bool, reveal_failure: bool) {
        if reveal_failure
            && self.editor_options.open_results == editor_options::OpenResults::Failure
        {
            self.show_results();
        }
        if std::mem::take(&mut self.jobs.tests.rescan) {
            let _ = self.scan_tests("");
        } else {
            self.maybe_peek_failure(id, continuous);
        }
    }
}
