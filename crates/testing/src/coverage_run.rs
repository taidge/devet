//! Reviewed local coverage workflow. Only starts on explicit approval.
use crate::{
    Case,
    coverage::Report,
    debug::{Artifacts, Build, Program},
};
use devet_tasks::{
    Plan, Step,
    runner::{self, Run},
};
use std::{
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread,
    time::{Duration, SystemTime},
};

#[cfg(test)]
#[path = "coverage_run_tests.rs"]
mod tests;
#[path = "coverage_tools.rs"]
mod tools;

const MAX_INDIVIDUAL: usize = 32;
const INSTRUMENT: &str = "-Cinstrument-coverage";

#[derive(Debug)]
pub struct Reports {
    pub all: Arc<Report>,
    /// Entries retain the original step or case index, even for sparse results.
    pub targets: Vec<(usize, Arc<Report>)>,
    pub individual: Vec<(usize, Arc<Report>)>,
}

pub enum Event {
    Status(String),
    Log {
        stderr: bool,
        text: String,
    },
    Line {
        step: usize,
        stderr: bool,
        text: String,
    },
    /// A new libtest process is about to write to this same target stream.
    NextInvocation {
        step: usize,
    },
    Exit {
        step: usize,
        code: Option<i32>,
    },
    Done {
        success: bool,
        cancelled: bool,
        error: Option<String>,
        reports: Option<Reports>,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Request {
    pub plan: Plan,
    build: Build,
    root: PathBuf,
    invocations: Vec<Invocation>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Invocation {
    step: usize,
    case: Option<usize>,
    args: Vec<String>,
}

fn flags(
    encoded: Option<std::ffi::OsString>,
    plain: Option<std::ffi::OsString>,
) -> Result<Option<(&'static str, String)>, String> {
    // Cargo prefers encoded arguments, even if the variable is empty.
    let (key, existing, separator) = match (encoded, plain) {
        (Some(value), _) => ("CARGO_ENCODED_RUSTFLAGS", value, '\x1f'),
        (None, Some(value)) => ("RUSTFLAGS", value, ' '),
        (None, None) => return Ok(None),
    };
    let mut args = existing
        .into_string()
        .map_err(|_| format!("Non-UTF-8 {key}"))?;
    if !args.is_empty() {
        args.push(separator);
    }
    args.push_str(INSTRUMENT);
    Ok(Some((key, args)))
}

impl Request {
    pub fn new(run: &Plan, cases: &[Case], per_test: bool) -> Result<Self, String> {
        if per_test && cases.len() > MAX_INDIVIDUAL {
            return Err(format!(
                "Select at most {MAX_INDIVIDUAL} tests for per-test coverage"
            ));
        }
        let mut build = Build::new(run, cases)?;
        let flags = flags(
            env::var_os("CARGO_ENCODED_RUSTFLAGS"),
            env::var_os("RUSTFLAGS"),
        )?;
        build.plan.label = format!("Coverage · {}", run.label);
        for step in build.plan.steps.iter_mut().skip(1).step_by(2) {
            if let Some((key, args)) = &flags {
                step.env.insert((*key).into(), args.clone());
            } else {
                // Setting RUSTFLAGS here would silently replace the project's
                // configured flags. Cargo merges arrays supplied via --config.
                step.args.push("--config".into());
                step.args.push(format!("build.rustflags=[{INSTRUMENT:?}]"));
            }
        }
        let mut invocations = Vec::new();
        for (step, group) in crate::groups(cases).into_iter().enumerate() {
            let args = &build.targets[step].args;
            if per_test {
                // Keep libtest's --exact and the reviewed ignore policy. A
                // multi-test selection must not opt in to running #[ignore].
                let prefix = &args[..args.len() - group.names.len()];
                let mut ids: Vec<_> = group.names.into_values().flatten().collect();
                ids.sort_unstable();
                for i in ids {
                    let mut args = prefix.to_vec();
                    args.push(cases[i].name.clone());
                    invocations.push(Invocation {
                        step,
                        case: Some(i),
                        args,
                    });
                }
            } else {
                invocations.push(Invocation {
                    step,
                    case: None,
                    args: args.clone(),
                });
            }
        }
        Ok(Self {
            plan: build.plan.clone(),
            build,
            root: cases[0].root.clone(),
            invocations,
        })
    }

    pub fn describe(&self) -> String {
        let per_test = self.invocations[0].case.is_some();
        let launches = self.invocations.len();
        let targets = self.build.targets.len();
        let mut text = format!(
            "\n\nCoverage · {} · {launches} test executable {} across {targets} Cargo {}\n\
             Workspace  {:?}\n\
             Locate matching LLVM tools with rustc --print target-libdir.\n\
             Append {INSTRUMENT} to the inherited Rust flags. Cargo uses its configured target directory.\n\
             Cargo builds and tests may execute workspace and dependency code.\n\
             LLVM_PROFILE_FILE points to private temporary files, removed after collection.\n\
             Launch only the test executables reported by Cargo, with the following arguments:\n",
            if per_test {
                "Per test, per target and combined"
            } else {
                "Per target and combined"
            },
            if launches == 1 { "launch" } else { "launches" },
            if targets == 1 { "step" } else { "steps" },
            self.root
        );
        for invocation in &self.invocations {
            let target = &self.build.targets[invocation.step];
            let _ = writeln!(
                text,
                "{} · {:?}\n{:?}",
                target.label, target.cwd, invocation.args
            );
        }
        text.push_str("Merge raw profiles with llvm-profdata merge -sparse, then run llvm-cov export -format=lcov on the verified executables. Collect combined and per-target reports from available profiles, including failed tests.");
        if per_test {
            text.push_str("\nKeep a separate report for each test that produced a profile.");
        }
        text.push_str("\nReuse the same profiles for every report. No second test run.");
        text
    }
}

struct Signal {
    stop: AtomicBool,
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
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        if request.plan != request.build.plan {
            return Err("The coverage build changed. Review it again.".into());
        }
        let (tx, rx) = mpsc::sync_channel(128);
        let signal = Arc::new(Signal {
            stop: AtomicBool::new(false),
            queued: AtomicBool::new(false),
            wake: Box::new(wake),
        });
        let job = Job {
            signal: signal.clone(),
            tx,
            started: SystemTime::now(),
        };
        let worker = thread::Builder::new()
            .name("devet-coverage".into())
            .spawn(move || {
                let result = job.collect(request, &TaskRunner);
                let cancelled = job.stopped();
                let (success, reports, error) = match result {
                    _ if cancelled => (false, None, None),
                    Ok((success, reports)) => (success, Some(reports), None),
                    Err(message) => (false, None, Some(message)),
                };
                let _ = job.send(Event::Done {
                    success,
                    cancelled,
                    error,
                    reports,
                });
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            signal,
            thread: worker.thread().clone(),
            rx,
        })
    }

    pub fn cancel(&self) {
        self.signal.stop.store(true, Ordering::Release);
        self.thread.unpark();
    }

    pub fn drain(&self) -> Vec<Event> {
        self.signal.queued.store(false, Ordering::Release);
        let events: Vec<_> = self.rx.try_iter().take(128).collect();
        self.thread.unpark();
        if events.len() == 128 {
            (self.signal.wake)();
        }
        events
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The background owner reaps the task and removes the temporary
        // directory. Never wait for either on the workbench event thread.
        self.cancel();
    }
}

struct Job {
    signal: Arc<Signal>,
    tx: SyncSender<Event>,
    started: SystemTime,
}

impl Job {
    fn stopped(&self) -> bool {
        self.signal.stop.load(Ordering::Acquire)
    }

    fn check(&self) -> Result<(), String> {
        if self.stopped() {
            Err("Coverage cancelled".into())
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
                Err(TrySendError::Disconnected(_)) => return Err("Coverage view closed".into()),
                Err(TrySendError::Full(pending)) => {
                    event = pending;
                    thread::park_timeout(Duration::from_millis(20));
                }
            }
        }
    }

    fn log(&self, stderr: bool, mut text: String) -> Result<(), String> {
        if text.len() > 16 * 1024 {
            text.truncate(text.floor_char_boundary(16 * 1024));
            text.push('…');
        }
        self.send(Event::Log { stderr, text })
    }

    fn collect(&self, request: Request, driver: &impl Driver) -> Result<(bool, Reports), String> {
        self.check()?;
        let tools = tools::Tools::find(self, driver, &request.root)?;
        let temp = tempfile::Builder::new()
            .prefix("devet-coverage-")
            .tempdir()
            .map_err(|e| format!("Cannot create coverage directory: {e}"))?;
        let dir = dunce::canonicalize(temp.path()).map_err(|e| e.to_string())?;
        let mut build = request.plan;
        for step in &mut build.steps {
            tools::profile_env(step, &dir.join("build-%m-%p.profraw"))?;
        }
        self.send(Event::Status("Building instrumented tests…".into()))?;
        let mut artifacts = Artifacts::default();
        driver.execute(self, build, true, &mut |step, stderr, text| {
            if stderr {
                self.log(true, text)
            } else {
                artifacts.line(&request.build, step, &text)
            }
        })?;
        let programs = artifacts.finish(&request.build)?;
        let mut runs = Vec::new();
        let mut success = true;
        let mut exit_code = Some(0);
        for (i, invocation) in request.invocations.iter().enumerate() {
            let step = invocation.step;
            let program = &programs[step];
            let last = request
                .invocations
                .get(i + 1)
                .is_none_or(|next| next.step != step);
            let folder = dir.join(format!("run-{i}"));
            fs::create_dir(&folder).map_err(|e| e.to_string())?;
            let mut plan = single(
                &program.executable,
                &program.target.cwd,
                invocation.args.clone(),
            );
            tools::profile_env(&mut plan.steps[0], &folder.join("%m-%p.profraw"))?;
            self.send(Event::Status(format!(
                "Coverage {}/{} · {}",
                i + 1,
                request.invocations.len(),
                program.target.label
            )))?;
            program.validate()?;
            let code = driver.execute(self, plan, false, &mut |_, stderr, text| {
                // Tracker shares one stream per Cargo target. Its first
                // "test result:" summary would otherwise end the whole group.
                if !last && !stderr && text.trim_start().starts_with("test result: ") {
                    return self.log(false, text);
                }
                self.send(Event::Line { step, stderr, text })
            })?;
            if code != Some(0) {
                success = false;
                if exit_code == Some(0) {
                    exit_code = code;
                }
            }
            if last {
                self.send(Event::Exit {
                    step,
                    code: exit_code,
                })?;
                exit_code = Some(0);
            } else {
                self.send(Event::NextInvocation { step })?;
            }
            runs.push(tools::RunProfiles::new(folder, invocation, code));
        }
        let reports = tools.export(self, driver, &dir, &programs, &runs)?;
        Ok((success, reports))
    }
}

fn single(program: &Path, cwd: &Path, args: Vec<String>) -> Plan {
    Plan {
        label: "Test coverage".into(),
        steps: vec![Step {
            label: program
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            program: program.to_owned(),
            args,
            cwd: cwd.to_owned(),
            env: Default::default(),
            matchers: Vec::new(),
            background: None,
        }],
    }
}

// Only the real task runner launches processes. Tests use a synthetic stream
// with the same argv, files and callbacks, without executing workspace code.
type OnLine<'a> = dyn FnMut(usize, bool, String) -> Result<(), String> + 'a;

trait Driver {
    fn execute(
        &self,
        job: &Job,
        plan: Plan,
        strict: bool,
        line: &mut OnLine<'_>,
    ) -> Result<Option<i32>, String>;
}

struct TaskRunner;

impl Driver for TaskRunner {
    fn execute(
        &self,
        job: &Job,
        plan: Plan,
        strict: bool,
        line: &mut OnLine<'_>,
    ) -> Result<Option<i32>, String> {
        job.check()?;
        let current = thread::current();
        let task = if strict {
            Run::start_json(plan, move || current.unpark())?
        } else {
            Run::start(plan, false, move || current.unpark())?
        };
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
                    runner::Event::Line { step, stderr, text } => line(step, stderr, text)?,
                    runner::Event::Exit { code: result, .. } => code = result,
                    runner::Event::Done {
                        success,
                        cancelled,
                        error,
                    } => {
                        if let Some(message) = error {
                            return Err(message);
                        }
                        if cancelled {
                            return Err("Coverage task cancelled".into());
                        }
                        if strict && !success {
                            let why = code.map_or_else(
                                || "no exit code".into(),
                                |n| format!("exit code {n}"),
                            );
                            return Err(format!("Coverage tool failed ({why}). See task output."));
                        }
                        return Ok(code);
                    }
                    _ => {}
                }
            }
        }
    }
}
