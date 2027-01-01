//! A reviewed coverage job uses one history record, even when it collects
//! separate profiles for each case. A stopped job cannot publish late results.
use super::*;
use crate::viewport::CoverageMarks;
use devet_testing::{
    coverage::{self, Sort, Stats},
    coverage_run,
    decorations::source_key,
    results::{CoverageKey, CoverageScope},
};
use ui::{CoveragePanel, CoverageRow};

#[path = "coverage_view.rs"]
mod view;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Request {
    version: u64,
    ids: Vec<usize>,
    policy: IgnorePolicy,
    per_test: bool,
    explicit_ignored: bool,
    pub(super) run: coverage_run::Request,
}
struct Active {
    id: u64,
    worker: coverage_run::Worker,
    stopping: bool,
}

#[derive(Default)]
pub(super) struct State {
    active: Option<Active>,
    rendered: Option<CoverageKey>,
    epoch: u64,
    visible: bool,
    inline: bool,
    explorer: Option<bool>,
    toolbar: Option<bool>,
    sort: Sort,
    collapsed: HashSet<PathBuf>,
    expanded: HashSet<PathBuf>,
    rows: Vec<coverage::Row>,
    start: usize,
    explorer_labels: HashMap<PathBuf, String>,
}
impl App {
    pub(super) fn coverage_running(&self) -> bool {
        self.jobs.coverage.active.is_some()
    }
    pub(super) fn stop_coverage(&mut self) {
        if let Some(job) = &mut self.jobs.coverage.active {
            job.stopping = true;
            job.worker.cancel();
        }
    }

    fn coverage_request(
        &self,
        version: u64,
        ids: Vec<usize>,
        policy: IgnorePolicy,
        per_test: bool,
    ) -> Result<Request, String> {
        let plan = self.test_plan(version, &ids, policy)?;
        let cases = self.jobs.tests.selected(&ids);
        self.check_test_sources(&cases)?;
        let run = coverage_run::Request::new(&plan, &cases, per_test)?;
        let explicit_ignored = plan
            .steps
            .iter()
            .any(|s| s.args.iter().any(|a| a == "--ignored"));
        Ok(Request {
            version,
            ids,
            policy,
            per_test,
            run,
            explicit_ignored,
        })
    }
    pub(super) fn review_coverage(
        &mut self,
        version: u64,
        ids: Vec<usize>,
        policy: IgnorePolicy,
        per_test: bool,
    ) -> Result<(), String> {
        let request = self.coverage_request(version, ids, policy, per_test)?;
        self.review_job(Proposal {
            root: self.root.clone(),
            plan: request.run.plan.clone(),
            origin: Origin::Coverage(Box::new(request)),
        })
    }
    pub(super) fn check_coverage_request(
        &self,
        request: &Request,
        plan: &Plan,
    ) -> Result<(), String> {
        let current = self.coverage_request(
            request.version,
            request.ids.clone(),
            request.policy,
            request.per_test,
        )?;
        if &current != request || &current.run.plan != plan {
            return Err("Coverage plan changed. Refresh tests and review again".into());
        }
        Ok(())
    }
    pub(super) fn begin_coverage(
        &mut self,
        id: u64,
        request: &Request,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), String> {
        let worker = coverage_run::Worker::start(request.run.clone(), wake)?;
        self.jobs.coverage.active = Some(Active {
            id,
            worker,
            stopping: false,
        });
        let suite = &mut self.jobs.tests;
        suite.begin(id, &request.ids, false);
        suite.history.mark_coverage();
        if request.explicit_ignored {
            suite.history.mark_explicit_ignored();
        }
        self.hide_coverage();
        Ok(())
    }

    pub(super) fn poll_coverage(&mut self, id: u64) -> bool {
        use coverage_run::Event;
        let Some(active) = self.jobs.coverage.active.as_ref().filter(|a| a.id == id) else {
            return false;
        };
        let stopping = active.stopping;
        let events = active.worker.drain();
        if events.is_empty() {
            return true;
        }
        for event in events {
            let jobs = &mut self.jobs;
            match event {
                Event::Status(text) => {
                    if !stopping {
                        jobs.state = text.clone();
                    }
                    jobs.log("task-title", text);
                }
                Event::Log { stderr, text } => jobs.log(if stderr { "stderr" } else { "" }, text),
                Event::Line { step, stderr, text } => {
                    jobs.tests.history.line(step, stderr, &text);
                    jobs.log(if stderr { "stderr" } else { "" }, text);
                }
                Event::NextInvocation { step } => jobs.tests.history.next_invocation(step),
                Event::Exit { step, code } => jobs.tests.history.exit(step, code),
                Event::Done {
                    success,
                    cancelled,
                    error,
                    reports,
                } => {
                    jobs.coverage.active.take();
                    let cancelled = cancelled || stopping;
                    let error = error.filter(|_| !cancelled);
                    jobs.tests
                        .finish(success && !cancelled, cancelled, error.as_deref());
                    let failed = jobs
                        .tests
                        .history
                        .get(id)
                        .is_some_and(|r| r.status == devet_testing::results::Status::Failed);
                    let status = if cancelled {
                        "Cancelled"
                    } else if failed {
                        "Failed"
                    } else {
                        "Succeeded"
                    };
                    jobs.state = format!("{status} · Test coverage");
                    if let Some(err) = error {
                        jobs.log("failure", err.clone());
                        self.status(err);
                        self.show_output();
                    } else {
                        self.status(self.jobs.state.clone());
                    }
                    set(self.ui.tools.jobs.running, self.job_running());
                    if !cancelled && let Some(reports) = reports {
                        match self.jobs.tests.history.attach_coverage(id, reports) {
                            Ok(()) => {
                                self.jobs.coverage.visible = true;
                                self.panel = "testing";
                            }
                            Err(e) => {
                                self.jobs.log("failure", e.clone());
                                self.status(e);
                            }
                        }
                    }
                    self.output_rows();
                    self.test_rows();
                    self.after_tests(id, false, failed);
                    return true;
                }
            }
        }
        self.output_rows();
        self.test_rows();
        true
    }

    pub(super) fn sync_coverage_selection(&mut self) {
        let history = &self.jobs.tests.history;
        if self.jobs.coverage.rendered != history.selected_coverage()
            || (self.ui.tools.jobs.coverage.with_untracked(|p| p.available)
                && !history.runs().iter().any(|r| r.reports().is_some()))
        {
            self.rebuild_coverage();
        }
    }
    pub(super) fn reset_coverage(&mut self) {
        let active = self.jobs.coverage.active.take();
        let had_report = self.jobs.coverage.rendered.is_some();
        self.jobs.coverage = State {
            active,
            ..Default::default()
        };
        set(self.ui.tools.jobs.coverage, Default::default());
        self.ui.viewport.coverage_marks(None);
        self.ui.peer.coverage_marks(None);
        if had_report {
            self.tree();
            self.render(false);
        }
    }
    pub(super) fn hide_coverage(&mut self) {
        if self.jobs.coverage.visible {
            self.jobs.coverage.visible = false;
            self.ui.tools.jobs.coverage.revise(|p| p.visible = false);
        }
    }
    pub(super) fn coverage_projection(
        &mut self,
        id: Option<u64>,
        peer: bool,
    ) -> Option<CoverageMarks> {
        let state = &self.jobs.coverage;
        let history = &self.jobs.tests.history;
        let report = history.report(history.selected_coverage()?)?;
        let id = id?;
        let doc = self.tabs.docs.iter().find(|d| d.id == id && !d.dirty())?;
        let file = report.files.get(doc.path.as_ref()?)?;
        let key = self.jobs.test_editor.source_key(doc, peer);
        (file.source_key == key).then(|| CoverageMarks {
            doc: id,
            revision: doc.revision,
            lines: file.lines.clone(),
            inline: state.inline,
            minimap: !self.editor_options.no_coverage_minimap,
        })
    }
    pub(in crate::app) fn explorer_coverage(&self, path: &Path) -> String {
        self.jobs
            .coverage
            .explorer_labels
            .get(path)
            .cloned()
            .unwrap_or_default()
    }
}

pub(super) fn handles(cmd: &str) -> bool {
    cmd.starts_with("testing.coverage.")
        || matches!(
            cmd,
            "testing.openCoverage"
                | "testing.coverageViewChangeSorting"
                | "testing.coverageViewCollapseAll"
                | "testing.coverageFilterToTest"
                | "testing.coverageFilterToTestInEditor"
                | "testing.toggleInlineCoverage"
                | "testing.toggleCoverageInExplorer"
                | "testing.coverageToggleToolbar"
        )
}
