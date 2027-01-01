//! Explicitly reviewed builds followed by libtest list queries.
use crate::{
    Case, Catalog,
    catalog::{LINE_BYTES, LIST_BYTES, LIST_LINES},
    debug::{Artifacts, Build, Program},
};
use devet_tasks::{
    Plan, Step,
    runner::{self, Run},
};
use std::{
    fmt::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread,
    time::Duration,
};

#[cfg(test)]
#[path = "discovery_run_tests.rs"]
mod tests;

const CANCELLED: &str = "Test discovery cancelled";
const QUEUE: usize = 64;
const MAX_TARGETS: usize = 4096;

pub enum Event {
    Status(String),
    Log {
        stderr: bool,
        text: String,
    },
    Done {
        cancelled: bool,
        result: Result<Vec<Case>, String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// Exactly the Cargo commands presented for review.
    pub plan: Plan,
    build: Build,
    catalog: Arc<Catalog>,
}

impl Request {
    pub fn new(run: &Plan, catalog: &Catalog) -> Result<Self, String> {
        if catalog.targets.is_empty() {
            return Err("No Rust test targets to discover".into());
        }
        if catalog.targets.len() > MAX_TARGETS {
            return Err(format!(
                "Test discovery supports at most {MAX_TARGETS} targets"
            ));
        }
        let mut build = Build::new(run, &catalog.targets)?;
        if build.targets.len() != catalog.targets.len() {
            return Err("Duplicate test discovery target".into());
        }
        build.plan.label = format!("Discover tests · {} targets", build.targets.len());
        // Keep the reviewed profile label, without exposing the placeholder
        // test name used to plan a target that has no static cases.
        if let Some((_, profile)) = run.label.split_once(" · ") {
            let _ = write!(build.plan.label, " · {profile}");
        }
        Ok(Self {
            plan: build.plan.clone(),
            build,
            catalog: Arc::new(catalog.clone()),
        })
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub fn shared_catalog(&self) -> Arc<Catalog> {
        self.catalog.clone()
    }

    pub fn describe(&self) -> String {
        let count = self.build.targets.len();
        let mut text = format!(
            "\n\nDiscover tests · {count} Cargo targets · {} list queries\n\
             Build test executables without running test bodies. Cargo can execute build scripts, \
             procedural macros and dependency code. Starting a test executable can run workspace \
             initialization code even when listing tests.\n\
             Use only executables verified against Cargo metadata and artifacts. \
             Query each twice, for all tests and for ignored tests:\n\
             --list --format=pretty --color=never\n\
             --list --ignored --format=pretty --color=never\n",
            count * 2
        );
        for target in &self.build.targets {
            let _ = writeln!(text, "{} · {:?}", target.label, target.cwd);
        }
        text.push_str("Replace the test list only after every query succeeds and the workspace still matches this review.");
        text
    }

    fn verify(&self) -> Result<(), String> {
        let root = &self.catalog.targets[0].root;
        if crate::catalog(root)? != *self.catalog {
            return Err(
                "Test sources or targets changed. Refresh and review discovery again.".into(),
            );
        }
        Ok(())
    }
}

struct Signal {
    cancelled: AtomicBool,
    queued: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
}

pub struct Worker {
    signal: Arc<Signal>,
    thread: thread::Thread,
    rx: Receiver<Event>,
}

impl Worker {
    pub fn start(
        request: Request,
        wake: impl Fn() + Sync + Send + 'static,
    ) -> Result<Self, String> {
        if request.plan != request.build.plan {
            return Err("The discovery build changed. Review it again.".into());
        }
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let signal = Arc::new(Signal {
            cancelled: AtomicBool::new(false),
            queued: AtomicBool::new(false),
            wake: Box::new(wake),
        });
        let job = Job {
            tx,
            signal: signal.clone(),
        };
        let worker = thread::Builder::new()
            .name("devet-discover-tests".into())
            .spawn(move || {
                let result = job.collect(request, &TaskRunner);
                let cancelled = job.stopped();
                let result = if cancelled {
                    Err(CANCELLED.into())
                } else {
                    result
                };
                let _ = job.send(Event::Done { cancelled, result });
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            signal,
            thread: worker.thread().clone(),
            rx,
        })
    }

    pub fn cancel(&self) {
        self.signal.cancelled.store(true, Ordering::Release);
        self.thread.unpark();
    }

    pub fn drain(&self) -> Vec<Event> {
        self.signal.queued.store(false, Ordering::Release);
        let mut events: Vec<_> = self.rx.try_iter().take(QUEUE).collect();
        self.thread.unpark();
        if events.len() == QUEUE {
            (self.signal.wake)();
        }
        // A cancel can arrive after the final check but before the UI reads
        // the queue. Never publish that now-unwanted catalog.
        if self.signal.cancelled.load(Ordering::Acquire) {
            for event in &mut events {
                if matches!(event, Event::Done { .. }) {
                    *event = Event::Done {
                        cancelled: true,
                        result: Err(CANCELLED.into()),
                    };
                }
            }
        }
        events
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Run owns and reaps its process tree on the worker, not the UI thread.
        self.cancel();
    }
}

struct Job {
    tx: SyncSender<Event>,
    signal: Arc<Signal>,
}

impl Job {
    fn stopped(&self) -> bool {
        self.signal.cancelled.load(Ordering::Acquire)
    }

    fn check(&self) -> Result<(), String> {
        if self.stopped() {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }

    fn send(&self, mut event: Event) -> Result<(), String> {
        loop {
            if !matches!(event, Event::Done { .. }) {
                self.check()?;
            }
            match self.tx.try_send(event) {
                Ok(()) => {
                    if !self.signal.queued.swap(true, Ordering::AcqRel) {
                        (self.signal.wake)();
                    }
                    return Ok(());
                }
                Err(TrySendError::Disconnected(_)) => return Err(CANCELLED.into()),
                Err(TrySendError::Full(pending)) => {
                    event = pending;
                    thread::park_timeout(Duration::from_millis(20));
                }
            }
        }
    }

    fn collect(&self, request: Request, driver: &impl Driver) -> Result<Vec<Case>, String> {
        self.send(Event::Status("Checking test discovery inputs…".into()))?;
        request.verify()?;
        self.send(Event::Status(
            "Building test executables for discovery…".into(),
        ))?;
        let mut artifacts = Artifacts::default();
        driver.execute(self, request.plan.clone(), &mut |step, text| {
            artifacts.line(&request.build, step, &text)
        })?;
        self.check()?;
        let programs = artifacts.finish(&request.build)?;
        let mut budget = Budget::default();
        let mut listing = Vec::with_capacity(programs.len());
        for (i, program) in programs.iter().enumerate() {
            self.send(Event::Status(format!(
                "Listing tests {}/{} · {}",
                i + 1,
                programs.len(),
                program.target.label
            )))?;
            let all = self.list(driver, program, false, &mut budget)?;
            let ignored = self.list(driver, program, true, &mut budget)?;
            listing.push((all, ignored));
        }
        self.send(Event::Status("Checking discovered tests…".into()))?;
        let cases = request.catalog.merge(&listing)?;
        self.check()?;
        for program in &programs {
            self.check()?;
            program.validate()?;
        }
        request.verify()?;
        self.check()?;
        Ok(cases)
    }

    fn list(
        &self,
        driver: &impl Driver,
        program: &Program,
        ignored: bool,
        budget: &mut Budget,
    ) -> Result<Vec<String>, String> {
        self.check()?;
        // Never forward the synthetic case name, Cargo profile arguments,
        // libtest filters, or any other piece of the original run command.
        let mut args = vec!["--list".into()];
        if ignored {
            args.push("--ignored".into());
        }
        args.extend(["--format=pretty".into(), "--color=never".into()]);
        let target = &program.target;
        let label = format!(
            "List {} · {}",
            if ignored { "ignored tests" } else { "tests" },
            target.label
        );
        let plan = Plan {
            label: label.clone(),
            steps: vec![Step {
                label,
                program: program.executable.clone(),
                args,
                cwd: target.cwd.clone(),
                env: Default::default(),
                matchers: Vec::new(),
                background: None,
            }],
        };
        program.validate()?;
        let mut lines = Vec::new();
        driver.execute(self, plan, &mut |_, text| {
            self.check()?;
            budget.add(&text)?;
            lines.push(text);
            Ok(())
        })?;
        Ok(lines)
    }
}

// Bound the entire set of retained stdout lines, not just a single process.
// The catalog parser performs the same checks on independently supplied lists.
#[derive(Default)]
struct Budget {
    bytes: usize,
    lines: usize,
}

impl Budget {
    fn add(&mut self, text: &str) -> Result<(), String> {
        if text.len() > LINE_BYTES
            || self.lines >= LIST_LINES
            || text.len() > LIST_BYTES - self.bytes
        {
            return Err("Test listing exceeds the discovery limits".into());
        }
        self.bytes += text.len();
        self.lines += 1;
        Ok(())
    }
}

type OnLine<'a> = dyn FnMut(usize, String) -> Result<(), String> + 'a;

trait Driver {
    fn execute(&self, job: &Job, plan: Plan, line: &mut OnLine<'_>) -> Result<(), String>;
}

struct TaskRunner;

impl Driver for TaskRunner {
    fn execute(&self, job: &Job, plan: Plan, line: &mut OnLine<'_>) -> Result<(), String> {
        job.check()?;
        let label = plan.label.clone();
        let steps = plan.steps.len();
        let current = thread::current();
        // The strict reader preserves UTF-8 records without silently splitting
        // or replacing bytes. Decoding Cargo JSON is separate from list parsing.
        let task = Run::start_json(plan, move || current.unpark())?;
        let mut exited = 0;
        let mut code = None;
        loop {
            job.check()?;
            let batch = task.drain();
            if batch.is_empty() {
                thread::park_timeout(Duration::from_millis(100));
            }
            for event in batch {
                job.check()?;
                match event {
                    runner::Event::Line {
                        step,
                        stderr: false,
                        text,
                    } => line(step, text)?,
                    runner::Event::Line {
                        stderr: true, text, ..
                    } => {
                        let text = if text.len() > LINE_BYTES {
                            format!("{}…", &text[..text.floor_char_boundary(LINE_BYTES)])
                        } else {
                            text
                        };
                        job.send(Event::Log { stderr: true, text })?;
                    }
                    runner::Event::Exit { step, code: result } => {
                        if step != exited {
                            return Err(format!("Unexpected process exit during {label}"));
                        }
                        exited += 1;
                        code = result;
                    }
                    runner::Event::Done {
                        success,
                        cancelled,
                        error,
                    } => {
                        if let Some(error) = error {
                            return Err(format!("{label}: {error}"));
                        }
                        if cancelled {
                            return Err(CANCELLED.into());
                        }
                        if !success || exited != steps || code != Some(0) {
                            let why = code.map_or_else(
                                || "no exit code".into(),
                                |n| format!("exit code {n}"),
                            );
                            return Err(format!("{label} failed ({why}). See task output."));
                        }
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
    }
}
