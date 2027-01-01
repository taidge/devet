//! The source scan is passive. Only a reviewed request may build and query
//! executables. A watch additionally needs permission to repeat that request.
use super::*;
use devet_testing::{
    Catalog,
    discovery_run::{self, Event, Worker},
    profiles::{self, Profile},
};

#[cfg(test)]
#[path = "test_discovery_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct State {
    choices: Vec<Profile>,
    active: Option<Active>,
}

impl State {
    pub(super) fn running(&self) -> bool {
        self.active.is_some()
    }
}

struct Active {
    id: u64,
    worker: Worker,
    stopping: bool,
    version: u64,
    catalog: Arc<Catalog>,
    watch: Option<Arc<()>>,
}

#[derive(Clone)]
pub(super) struct Request {
    version: u64,
    pub(super) run: discovery_run::Request,
}

impl Request {
    pub(super) fn new(
        root: &Path,
        version: u64,
        profile: &Profile,
        catalog: &Catalog,
    ) -> Result<Self, String> {
        if catalog.targets.is_empty() {
            return Err("No Rust test targets to discover".into());
        }
        let mut plan = devet_testing::plan(root, &catalog.targets)?;
        profile.apply(&mut plan)?;
        Ok(Self {
            version,
            run: discovery_run::Request::new(&plan, catalog)?,
        })
    }
}

fn configured_profiles(root: &Path) -> Result<Vec<Profile>, String> {
    profiles::parse(devet_config::settings::load(root)?.get("testing.rustProfiles"))
}

impl App {
    pub(super) fn current_profile(&self) -> Result<&Profile, String> {
        let profile = self.jobs.tests.history.profile();
        if !profiles::parse(None)?.contains(profile)
            && !configured_profiles(&self.root)?.contains(profile)
        {
            return Err("Test profile changed. Choose a test profile again.".into());
        }
        Ok(profile)
    }

    fn can_pick_profile(&self) -> Result<(), String> {
        if self.job_running() || self.jobs.continuous.active() || self.jobs.tests.pending.is_some()
        {
            return Err(
                "Wait for discovery or stop the active run before switching test profiles".into(),
            );
        }
        Ok(())
    }

    pub(super) fn pick_profile(&mut self) -> Result<(), String> {
        self.can_pick_profile()?;
        self.jobs.picker += 1;
        self.jobs.discovery.choices = configured_profiles(&self.root)?;
        self.job_picker("testProfiles");
        Ok(())
    }

    pub(super) fn profile_choices(&self, query: &str) -> Vec<Item> {
        self.jobs
            .discovery
            .choices
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let mut detail = p.description();
                if p == self.jobs.tests.history.profile() {
                    detail = format!("Selected · {detail}");
                }
                let searchable = format!("{} {detail}", p.label).to_lowercase();
                query
                    .split_whitespace()
                    .all(|q| searchable.contains(q))
                    .then(|| Item {
                        label: p.label.clone(),
                        detail,
                        active: false,
                        depth: 0,
                        icon: "testing".into(),
                        action: Action::Cmd(format!("testing.profile:{}:{i}", self.jobs.picker)),
                    })
            })
            .collect()
    }

    pub(super) fn choose_profile(&mut self, cmd: &str) -> Result<(), String> {
        self.can_pick_profile()?;
        let index = parse_row(cmd, self.jobs.picker)?;
        let options = std::mem::take(&mut self.jobs.discovery.choices);
        let profile = options.get(index).ok_or("Choose a test profile again")?;
        if configured_profiles(&self.root)?.get(index) != Some(profile) {
            return Err("Test profiles changed. Choose a test profile again.".into());
        }
        if self.jobs.tests.history.profile() == profile {
            return Ok(());
        }
        self.jobs.tests.switch_profile(profile.clone());
        self.hide_coverage();
        set(self.ui.tools.jobs.profile, profile.label.clone());
        self.status(format!(
            "Test profile · {} · {}",
            profile.label,
            profile.description()
        ));
        self.scan_tests("")
    }

    pub(super) fn review_discovery(&mut self, catalog: &Catalog) -> Result<(), String> {
        let request = Request::new(
            &self.root,
            self.jobs.tests.version,
            self.current_profile()?,
            catalog,
        )?;
        self.review_job(Proposal {
            root: self.root.clone(),
            plan: request.run.plan.clone(),
            origin: Origin::Discover(Box::new(request)),
        })
    }

    pub(super) fn check_discovery(&self, request: &Request, plan: &Plan) -> Result<(), String> {
        let suite = &self.jobs.tests;
        if suite.version != request.version
            || !suite.ready
            || self.jobs.continuous.active()
            || &request.run.plan != plan
            || Request::new(
                &self.root,
                suite.version,
                self.current_profile()?,
                request.run.catalog(),
            )?
            .run != request.run
        {
            return Err("Test discovery changed. Review it again.".into());
        }
        Ok(())
    }

    pub(super) fn discovering_tests(&self) -> bool {
        self.jobs.discovery.running()
    }

    pub(super) fn begin_discovery(
        &mut self,
        id: u64,
        request: &Request,
        watch: Option<Arc<()>>,
        wake: impl Fn() + Sync + Send + 'static,
    ) -> Result<(), String> {
        let worker = Worker::start(request.run.clone(), wake)?;
        self.jobs.discovery.active = Some(Active {
            id,
            worker,
            stopping: false,
            version: request.version,
            catalog: request.run.shared_catalog(),
            watch,
        });
        Ok(())
    }

    pub(super) fn cancel_discovery(&mut self, watch_only: bool) {
        if let Some(active) = &mut self.jobs.discovery.active
            && (!watch_only || active.watch.is_some())
        {
            active.stopping = true;
            active.worker.cancel();
        }
    }

    pub(super) fn poll_discovery(&mut self, id: u64) -> bool {
        let Some(active) = self.jobs.discovery.active.as_ref().filter(|a| a.id == id) else {
            return false;
        };
        let stopping = active.stopping;
        for event in active.worker.drain() {
            let jobs = &mut self.jobs;
            match event {
                Event::Status(text) => {
                    if !stopping {
                        jobs.state = text.clone()
                    }
                    jobs.log("task-title", text);
                }
                Event::Log { stderr, text } => jobs.log(if stderr { "stderr" } else { "" }, text),
                Event::Done { cancelled, result } => {
                    let active = jobs.discovery.active.take().unwrap();
                    let retry = std::mem::take(&mut jobs.tests.rescan);
                    let cancelled = cancelled || stopping;
                    let result = result.and_then(|cases| {
                        self.current_profile()?;
                        if self.jobs.tests.version != active.version || retry {
                            return Err(
                                "Sources changed during test discovery. Refresh tests.".into()
                            );
                        }
                        Ok(cases)
                    });
                    let message = if cancelled {
                        "Cancelled · Test discovery".into()
                    } else {
                        match &result {
                            Ok(cases) => format!("Discovered {} compiled tests", cases.len()),
                            Err(error) => format!("Test discovery failed · {error}"),
                        }
                    };
                    self.jobs.state = message.clone();
                    self.jobs.log(
                        if result.is_err() && !cancelled {
                            "failure"
                        } else {
                            "task-title"
                        },
                        message.clone(),
                    );
                    self.status(message);
                    set(self.ui.tools.jobs.running, self.job_running());
                    self.output_rows();
                    if let Some(token) = active.watch {
                        self.listed_continuous(
                            token,
                            active.version,
                            active.catalog,
                            result,
                            cancelled,
                        );
                    } else if !cancelled && let Ok(cases) = result {
                        self.jobs.tests.compiled = Some(active.catalog);
                        self.jobs.tests.refresh(cases);
                    }
                    self.test_rows();
                    if retry {
                        let _ = self.scan_tests("");
                    }
                    return true;
                }
            }
        }
        self.output_rows();
        true
    }
}
