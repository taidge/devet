//! One controller per window and workspace. The disk watcher supplies changes,
//! the existing event loop provides the debounce deadline, and the task runner
//! owns Cargo, output, cancellation and test results.
use super::*;
use devet_testing::{
    Case, Catalog,
    continuous::{Coverage, Selection},
    profiles::Profile,
    watch::{self, Context},
};
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(350);

pub(in crate::app) struct WatchReview {
    root: PathBuf,
    version: u64,
    revision: u64,
    selection: Selection,
    compiled: bool,
    context: Context,
}

struct Prepared {
    plan: Plan,
    listing: Option<test_discovery::Request>,
    context: Context,
}

impl Prepared {
    fn capture(
        root: &Path,
        cases: &[Case],
        profile: &Profile,
        listing: Option<test_discovery::Request>,
    ) -> Result<Self, String> {
        let mut plan = devet_testing::continuous_plan(root, cases)?;
        profile.apply(&mut plan)?;
        let inputs = listing
            .as_ref()
            .map_or(cases, |request| request.run.catalog().targets.as_slice());
        let context = Context::capture(root, inputs)?;
        Ok(Self {
            plan,
            context,
            listing,
        })
    }
}

pub(in crate::app) struct ScanResult {
    token: Arc<()>,
    version: u64,
    job: Scan,
}

enum Scan {
    Review {
        selection: Selection,
        prepared: Result<Prepared, String>,
        review_id: u64,
    },
    List(Result<(test_discovery::Request, Context), String>),
    Run(Result<Snapshot, String>),
}

struct Snapshot {
    catalog: Option<Arc<Catalog>>,
    cases: Vec<Case>,
    ids: Vec<usize>,
    prepared: Result<Prepared, String>,
}

impl Snapshot {
    fn read(root: &Path, selection: &Selection, profile: &Profile) -> Result<Self, String> {
        Self::from_cases(
            root,
            selection,
            profile,
            devet_testing::discover(root)?,
            None,
        )
    }
    fn from_cases(
        root: &Path,
        selection: &Selection,
        profile: &Profile,
        cases: Vec<Case>,
        catalog: Option<Arc<Catalog>>,
    ) -> Result<Self, String> {
        let ids = selection.indices(&cases);
        let selected = ids.iter().map(|&i| cases[i].clone()).collect::<Vec<_>>();
        Ok(Self {
            cases,
            ids,
            catalog,
            prepared: Prepared::capture(root, &selected, profile, None),
        })
    }
}

#[derive(Default)]
pub(super) struct Controller {
    selection: Selection,
    revision: u64,
    approved: Option<Context>,
    compiled: bool,
    due: Option<Instant>,
    scanning: Option<Arc<()>>,
    proposing: Option<Arc<()>>,
    waiting: bool,
}

impl Controller {
    pub(super) fn active(&self) -> bool {
        self.approved.is_some()
    }

    pub(super) fn summary(&self) -> String {
        if !self.active() {
            return String::new();
        }
        let scope = if self.selection.covers_all() {
            "all tests".to_owned()
        } else if self.selection.len() == 1 {
            "1 selection".into()
        } else {
            format!("{} selections", self.selection.len())
        };
        let state = if self.due.is_some() {
            "Queued"
        } else if self.scanning.is_some() {
            "Checking"
        } else if self.waiting {
            "No match"
        } else {
            "Watching"
        };
        format!("{state} · {scope}")
    }

    pub(super) fn row(
        &self,
        version: u64,
        i: usize,
        case: &Case,
        group: bool,
    ) -> (String, Coverage) {
        let verb = if group {
            "testsWatchGroup"
        } else {
            "testsWatchOne"
        };
        (
            format!("{verb}:{version}:{}:{i}", self.revision),
            self.selection.coverage(case, group),
        )
    }

    fn replace(&mut self, selection: Selection, context: Option<Context>, compiled: bool) {
        *self = Self {
            revision: self.revision.wrapping_add(1),
            due: context.as_ref().map(|_| Instant::now()),
            selection,
            approved: context,
            compiled,
            ..Default::default()
        };
    }
}

impl App {
    pub(super) fn continuous_command(&mut self, cmd: &str) -> Result<(), String> {
        let cursor = if cmd == "testing.toggleContinuousRunForTest" {
            let (doc, ed) = self.active().ok_or("Open a Rust test first")?;
            if doc.dirty() {
                return Err("Save the test file before selecting by cursor".into());
            }
            Some((
                doc.path.clone().ok_or("Open a saved test file")?,
                ed.cursor(doc).0,
            ))
        } else {
            None
        };
        let suite = &self.jobs.tests;
        let watch = &self.jobs.continuous;
        if !suite.ready {
            return Err("Refresh the test tree before starting a continuous run".into());
        }
        let mut selection = watch.selection.clone();
        if cmd == "testing.startContinuousRun" {
            if selection.covers_all() {
                return Err("Already watching all tests".into());
            }
            selection = Selection::all();
        } else if cmd == "testsWatchFile" {
            let path = self
                .tabs
                .current()
                .and_then(|doc| doc.path.as_ref())
                .ok_or("Open a test file first")?;
            for case in suite.cases.iter().filter(|case| &case.path == path) {
                if matches!(
                    selection.coverage(case, true),
                    Coverage::Off | Coverage::Partial
                ) {
                    selection.toggle(case, true);
                }
            }
            if selection == watch.selection {
                return Err("No additional tests to watch in this file".into());
            }
        } else {
            let (case, group) = if let Some((path, line)) = cursor {
                let mut found = suite
                    .cases
                    .iter()
                    .filter(|case| case.path == path && case.line == line);
                let case = found
                    .next()
                    .ok_or("Place the cursor on a test function declaration")?;
                if found.next().is_some() {
                    return Err("Multiple targets on this line. Select a test in Testing".into());
                }
                (case, false)
            } else {
                let mut args = cmd.split(':');
                let group = match args.next() {
                    Some("testsWatchGroup") => true,
                    Some("testsWatchOne") => false,
                    _ => return Err("Unknown continuous run action".into()),
                };
                if args.next().and_then(|v| v.parse().ok()) != Some(suite.version)
                    || args.next().and_then(|v| v.parse().ok()) != Some(watch.revision)
                {
                    return Err("Continuous run selection changed. Select the test again".into());
                }
                let i = args
                    .next()
                    .and_then(|v| v.parse::<usize>().ok())
                    .ok_or("Invalid test selection")?;
                if args.next().is_some() {
                    return Err("Invalid test selection".into());
                }
                (suite.cases.get(i).ok_or("No such test")?, group)
            };
            let coverage = selection.coverage(case, group);
            if coverage == Coverage::Inherited {
                return Err("Stop the parent continuous run to change this test".into());
            }
            selection.toggle(case, group);
            if coverage == Coverage::Direct {
                if selection.is_empty() {
                    self.stop_continuous("Stopped continuous run");
                } else {
                    // Invalidate the in-flight scan and cancel only a run
                    // which belonged to the old selection.
                    let controller = &mut self.jobs.continuous;
                    let context = controller.approved.take();
                    controller.replace(selection, context, controller.compiled);
                    self.cancel_continuous_job();
                    self.test_rows();
                }
                return Ok(());
            }
        }

        let cases = suite.selected(&selection.indices(&suite.cases));
        if cases.is_empty() {
            return Err("No matching tests to watch".into());
        }
        let (root, version, bus, review_id) = (
            self.root.clone(),
            suite.version,
            self.bus.clone(),
            self.review_id,
        );
        let catalog = suite.compiled.clone();
        let profile = self.current_profile()?.clone();
        let token = Arc::new(());
        self.jobs.continuous.proposing = Some(token.clone());
        self.status("Checking Cargo targets for continuous run…");
        thread::spawn(move || {
            let prepared = catalog
                .as_ref()
                .map(|c| test_discovery::Request::new(&root, version, &profile, c))
                .transpose()
                .and_then(|listing| Prepared::capture(&root, &cases, &profile, listing));
            let job = Scan::Review {
                selection,
                prepared,
                review_id,
            };
            bus.post(Message::ContinuousScan(Box::new(ScanResult {
                token,
                version,
                job,
            })));
        });
        Ok(())
    }

    fn show_continuous_review(&mut self, selection: Selection, prepared: Prepared) {
        let Prepared {
            plan,
            context,
            listing,
        } = prepared;
        let watch = &self.jobs.continuous;
        let suite = &self.jobs.tests;
        let scope = if selection.covers_all() {
            "all workspace tests".into()
        } else {
            "the selected tests and file groups".to_owned()
        };
        let mut body = format!(
            "Watch {scope} in {}?\nRun now and automatically after Rust files change on disk, including external edits. Watched groups include new tests in the same Cargo targets. Only enable this in a trusted workspace. Stop with Testing: Stop Continuous Run.{}",
            self.root.display(),
            describe_steps(&plan, self.tabs.docs.iter().filter(|d| d.dirty()).count())
        );
        if let Some(request) = &listing {
            body.push_str("\n\nBefore each run, rebuild and list all the following targets to refresh the compiled test tree. Only selected tests will run.");
            body.push_str(&describe_steps(&request.run.plan, 0));
            body.push_str(&request.run.describe());
        }
        let review = WatchReview {
            compiled: listing.is_some(),
            root: self.root.clone(),
            version: suite.version,
            revision: watch.revision,
            selection,
            context,
        };
        self.review(
            Review::Continuous(Box::new(review)),
            "Enable Continuous Run",
            body,
        );
    }

    pub(in crate::app) fn confirm_continuous(
        &mut self,
        reviewed: WatchReview,
    ) -> Result<(), String> {
        let suite = &self.jobs.tests;
        if self.root != reviewed.root
            || suite.version != reviewed.version
            || !suite.ready
            || self.jobs.continuous.revision != reviewed.revision
        {
            return Err("Tests changed. Review the continuous run again".into());
        }
        self.current_profile()?;
        self.ensure_test_monitor()?;
        self.jobs.continuous.replace(
            reviewed.selection,
            Some(reviewed.context),
            reviewed.compiled,
        );
        self.test_rows();
        self.status("Continuous run enabled");
        Ok(())
    }

    pub(super) fn stop_continuous(&mut self, reason: &str) {
        self.jobs
            .continuous
            .replace(Selection::default(), None, false);
        self.cancel_continuous_job();
        self.test_rows();
        self.status(reason.to_owned());
    }

    pub(in crate::app) fn continuous_changes(&mut self, batch: &workspace::DiskEvents) {
        let controller = &mut self.jobs.continuous;
        let Some(context) = &controller.approved else {
            return;
        };
        if batch.rescan
            || batch
                .paths
                .iter()
                .any(|p| watch::relevant(&self.root, p) || context.tracks(p))
        {
            controller.due = Some(Instant::now() + QUIET);
            self.update_test_badge();
        }
    }

    fn continuous_busy(&self) -> bool {
        self.quit
            || self.job_blocking()
            || self.jobs.tests.pending.is_some()
            || self.git_writing()
            || self.files.busy
            || self.review.is_some()
            || !self.ui.palette.get_untracked().is_empty()
    }

    pub(in crate::app) fn continuous_deadline(&self) -> Option<Instant> {
        let watch = &self.jobs.continuous;
        let due = watch.due?;
        (watch.active()
            && watch.scanning.is_none()
            && watch.proposing.is_none()
            && !self.continuous_busy())
        .then_some(due)
    }

    pub(in crate::app) fn drive_continuous(&mut self) -> bool {
        if self
            .continuous_deadline()
            .is_none_or(|at| at > Instant::now())
        {
            return false;
        }
        let token = Arc::new(());
        let controller = &mut self.jobs.continuous;
        controller.due = None;
        controller.scanning = Some(token.clone());
        let selection = controller.selection.clone();
        let compiled = controller.compiled;
        let profile = self.jobs.tests.history.profile().clone();
        let (version, root, bus) = (self.jobs.tests.version, self.root.clone(), self.bus.clone());
        self.update_test_badge();
        thread::spawn(move || {
            let job = if compiled {
                Scan::List(devet_testing::catalog(&root).and_then(|catalog| {
                    let context = Context::capture(&root, &catalog.targets)?;
                    let request = test_discovery::Request::new(&root, version, &profile, &catalog)?;
                    Ok((request, context))
                }))
            } else {
                Scan::Run(Snapshot::read(&root, &selection, &profile))
            };
            bus.post(Message::ContinuousScan(Box::new(ScanResult {
                token,
                version,
                job,
            })));
        });
        true
    }

    pub(in crate::app) fn continuous_ready(&mut self, result: ScanResult) {
        let controller = &mut self.jobs.continuous;
        let discovered = match result.job {
            Scan::Review {
                selection,
                prepared,
                review_id,
            } => {
                if !controller
                    .proposing
                    .as_ref()
                    .is_some_and(|key| Arc::ptr_eq(key, &result.token))
                {
                    return;
                }
                controller.proposing = None;
                if self.quit
                    || self.panel != "testing"
                    || self.review_id != review_id
                    || !self.ui.palette.get_untracked().is_empty()
                    || result.version != self.jobs.tests.version
                {
                    return;
                }
                match prepared {
                    Ok(prepared) => self.show_continuous_review(selection, prepared),
                    Err(error) => self.status(format!("Cannot start continuous run · {error}")),
                }
                return;
            }
            pending => pending,
        };
        if !controller
            .scanning
            .as_ref()
            .is_some_and(|key| Arc::ptr_eq(key, &result.token))
        {
            return;
        }
        controller.scanning = None;
        if controller.due.is_some() {
            return;
        }
        if self.jobs.continuous.proposing.is_some()
            || self.continuous_busy()
            || result.version != self.jobs.tests.version
        {
            self.jobs.continuous.due = Some(Instant::now());
            self.update_test_badge();
            return;
        }
        if let Err(error) = self.current_profile() {
            self.stop_continuous(&error);
            return;
        }
        let discovered = match discovered {
            Scan::List(Ok((request, context))) => {
                if let Err(error) = self.start_continuous_list(result.token, &request, &context) {
                    self.stop_continuous(&format!("Continuous discovery stopped · {error}"));
                }
                return;
            }
            Scan::List(Err(error)) => Err(error),
            Scan::Run(snapshot) => snapshot,
            Scan::Review { .. } => unreachable!(),
        };
        let Snapshot {
            catalog,
            cases,
            ids,
            prepared,
        } = match discovered {
            Ok(cases) => cases,
            Err(error) => {
                // Keep listening while editing an incomplete test module.
                self.jobs.continuous.waiting = true;
                self.update_test_badge();
                self.status(format!("Continuous run waiting for valid tests · {error}"));
                return;
            }
        };
        self.jobs.tests.compiled = catalog;
        self.jobs.tests.refresh(cases);
        self.jobs.continuous.waiting = ids.is_empty();
        self.test_rows();
        if ids.is_empty() {
            self.status("No matching tests on disk. Waiting for changes.");
            return;
        }
        if let Err(error) = prepared.and_then(|p| self.launch_continuous(ids, p)) {
            self.stop_continuous(&format!(
                "Continuous run stopped · {error}. Review the run again"
            ));
        }
    }

    fn start_continuous_list(
        &mut self,
        token: Arc<()>,
        request: &test_discovery::Request,
        context: &Context,
    ) -> Result<(), String> {
        if !self
            .jobs
            .continuous
            .approved
            .as_ref()
            .is_some_and(|previous| previous.permits(context))
        {
            return Err(
                "Cargo configuration or discovery targets changed. Review the run again".into(),
            );
        }
        self.jobs.serial += 1;
        let (id, bus) = (self.jobs.serial, self.bus.clone());
        self.begin_discovery(id, request, Some(token.clone()), move || {
            bus.post(Message::Job(id))
        })?;
        self.jobs.continuous.scanning = Some(token);
        self.jobs.state = "Refreshing compiled tests…".into();
        set(self.ui.tools.jobs.running, true);
        self.output_rows();
        self.test_rows();
        Ok(())
    }

    // Recheck the target context after listing. The selection may have changed
    // while Cargo was running or a newer disk event may already be pending.
    pub(super) fn listed_continuous(
        &mut self,
        token: Arc<()>,
        version: u64,
        catalog: Arc<Catalog>,
        result: Result<Vec<Case>, String>,
        cancelled: bool,
    ) {
        let controller = &self.jobs.continuous;
        if !controller
            .scanning
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &token))
        {
            return;
        }
        if cancelled {
            self.stop_continuous("Continuous discovery cancelled");
            return;
        }
        let selection = controller.selection.clone();
        let profile = self.jobs.tests.history.profile().clone();
        let (root, bus) = (self.root.clone(), self.bus.clone());
        thread::spawn(move || {
            let job = Scan::Run(result.and_then(|cases| {
                Snapshot::from_cases(&root, &selection, &profile, cases, Some(catalog))
            }));
            bus.post(Message::ContinuousScan(Box::new(ScanResult {
                token,
                version,
                job,
            })));
        });
    }

    fn launch_continuous(&mut self, ids: Vec<usize>, prepared: Prepared) -> Result<(), String> {
        let Prepared {
            plan,
            context: current,
            ..
        } = prepared;
        if !self
            .jobs
            .continuous
            .approved
            .as_ref()
            .is_some_and(|old| old.permits(&current))
        {
            return Err("Cargo configuration or test targets changed".into());
        }
        self.begin_job(
            Proposal {
                root: self.root.clone(),
                plan,
                origin: Origin::Continuous(ids),
            },
            false,
        )
    }
}

#[cfg(test)]
#[path = "testing_continuous_tests.rs"]
mod tests;
