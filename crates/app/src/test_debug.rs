//! One reviewed build and a serial queue of test debug sessions.
use super::*;
use crate::dap::ProcessLine;
use devet_testing::debug::{Artifacts, Build, Program};

#[derive(Clone, PartialEq, Eq)]
struct Adapter {
    path: PathBuf,
    args: Vec<String>,
    id: String,
    modified: std::time::SystemTime,
    size: u64,
}
impl Adapter {
    fn resolve() -> Result<Self, String> {
        let (path, args) = debugger::adapter()?;
        let path = dunce::canonicalize(path).map_err(|e| e.to_string())?;
        let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
        Ok(Self {
            path,
            args,
            id: std::env::var("DEVET_DAP_ID").unwrap_or_else(|_| "lldb".into()),
            modified: meta.modified().map_err(|e| e.to_string())?,
            size: meta.len(),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Request {
    version: u64,
    ids: Vec<usize>,
    policy: IgnorePolicy,
    build: Build,
    adapter: Adapter,
}
impl Request {
    pub(super) fn describe(&self, body: &mut String) {
        let adapter = &self.adapter;
        body.push_str(&format!(
            "\n\nDebug each matching Cargo test executable with {} · {:?} {:?}",
            adapter.id, adapter.path, adapter.args
        ));
        for target in &self.build.targets {
            body.push_str(&format!(
                "\n{} · {:?}\n{:?}",
                target.label, target.cwd, target.args
            ));
        }
    }
}

pub(super) struct Queue {
    id: u64,
    request: Request,
    artifacts: Artifacts,
    programs: VecDeque<Program>,
    step: usize,
    session: Option<u64>,
    success: bool,
}
impl Queue {
    pub(super) fn capture(&mut self, step: usize, line: &str) {
        // Artifacts keeps its first error and reports it at finish, even if
        // Cargo later returns another plausible executable.
        let _ = self.artifacts.line(&self.request.build, step, line);
    }
}
impl App {
    pub(in crate::app) fn debugging_tests(&self) -> bool {
        self.jobs.debug_tests.is_some()
    }

    pub(super) fn check_test_sources(&self, cases: &[devet_testing::Case]) -> Result<(), String> {
        let mut sources = HashMap::new();
        for case in cases {
            if !sources.contains_key(&case.path) {
                let file = work_file(&self.root, &case.path)
                    .ok_or("Test source is outside the workspace")?;
                if self
                    .tabs
                    .docs
                    .iter()
                    .any(|d| d.path.as_ref() == Some(&case.path) && d.dirty())
                {
                    return Err("Save your test sources before starting this run".into());
                }
                sources.insert(
                    &case.path,
                    devet_testing::decorations::source_key(&workspace::read(&file)?),
                );
            }
            if sources[&case.path] != case.source_key {
                return Err("Test source changed. Refresh tests".into());
            }
        }
        Ok(())
    }
    fn test_request(
        &self,
        version: u64,
        ids: Vec<usize>,
        policy: IgnorePolicy,
    ) -> Result<Request, String> {
        if self.debugger_busy() {
            return Err("End the current debug session first".into());
        }
        let plan = self.test_plan(version, &ids, policy)?;
        let cases = self.jobs.tests.selected(&ids);
        let build = Build::new(&plan, &cases)?;
        self.check_test_sources(&cases)?;
        Ok(Request {
            version,
            ids,
            policy,
            build,
            adapter: Adapter::resolve()?,
        })
    }
    pub(super) fn review_debug_tests(
        &mut self,
        version: u64,
        ids: Vec<usize>,
        policy: IgnorePolicy,
    ) -> Result<(), String> {
        let request = self.test_request(version, ids, policy)?;
        self.review_job(Proposal {
            root: self.root.clone(),
            plan: request.build.plan.clone(),
            origin: Origin::DebugTests(Box::new(request)),
        })
    }
    pub(super) fn check_test_request(&self, request: &Request, plan: &Plan) -> Result<(), String> {
        if &request.build.plan != plan
            || self.test_request(request.version, request.ids.clone(), request.policy)? != *request
        {
            return Err("Test debug configuration changed. Review it again".into());
        }
        Ok(())
    }

    pub(super) fn begin_test_build(&mut self, id: u64, request: &Request) {
        self.jobs.tests.begin_debug(id, &request.ids);
        if request
            .build
            .targets
            .iter()
            .any(|t| t.args.iter().any(|arg| arg == "--ignored"))
        {
            self.jobs.tests.history.mark_explicit_ignored();
        }
        self.jobs.debug_tests = Some(Queue {
            id,
            request: request.clone(),
            artifacts: Artifacts::default(),
            programs: VecDeque::new(),
            step: 0,
            session: None,
            success: true,
        });
    }
    pub(super) fn test_build_finished(
        &mut self,
        success: bool,
        cancelled: bool,
        error: Option<String>,
    ) {
        let queue = self.jobs.debug_tests.as_mut().unwrap();
        if cancelled || !success {
            self.finish_debug_tests(
                cancelled,
                error.or_else(|| (!cancelled).then(|| "Cargo test build failed".into())),
            );
            return;
        }
        match std::mem::take(&mut queue.artifacts).finish(&queue.request.build) {
            Ok(programs) => queue.programs = programs.into(),
            Err(e) => return self.finish_debug_tests(false, Some(e)),
        }
        self.next_debug_target();
    }

    fn next_debug_target(&mut self) {
        let queue = self.jobs.debug_tests.as_mut().unwrap();
        let Some(program) = queue.programs.pop_front() else {
            self.finish_debug_tests(false, None);
            return;
        };
        let request = &self.jobs.debug_tests.as_ref().unwrap().request;
        let adapter = request.adapter.clone();
        let checked = self.check_test_request(request, &request.build.plan);
        match checked
            .and_then(|_| self.launch_test_binary(&program, adapter.path, adapter.args, adapter.id))
        {
            Ok(session) => {
                self.jobs.debug_tests.as_mut().unwrap().session = Some(session);
                self.jobs.state = format!("Debugging · {}", program.target.label);
                self.jobs.log(
                    "task-title",
                    format!(
                        "▶ {} {:?}",
                        program.executable.display(),
                        program.target.args
                    ),
                );
                self.output_rows();
                self.test_rows();
            }
            Err(e) => self.finish_debug_tests(false, Some(e)),
        }
    }
    pub(in crate::app) fn test_debug_event(
        &mut self,
        id: u64,
        lines: Vec<ProcessLine>,
        ended: Option<(Option<i32>, bool, String)>,
    ) {
        let Some(queue) = self
            .jobs
            .debug_tests
            .as_ref()
            .filter(|q| q.session == Some(id))
        else {
            return;
        };
        let step = queue.step;
        let changed = !lines.is_empty();
        for line in lines {
            self.jobs.tests.history.line(step, line.stderr, &line.text);
            self.jobs
                .log(if line.stderr { "stderr" } else { "" }, line.text);
        }
        if let Some((code, stopping, info)) = ended {
            self.jobs.tests.history.exit(step, code);
            if stopping {
                return self.finish_debug_tests(true, None);
            }
            let Some(code) = code else {
                return self.finish_debug_tests(false, Some(format!("No test exit code · {info}")));
            };
            self.jobs.log(
                if code == 0 { "success" } else { "failure" },
                format!("Test process exited with code {code}"),
            );
            let queue = self.jobs.debug_tests.as_mut().unwrap();
            queue.success &= code == 0;
            queue.session = None;
            queue.step += 1;
            self.next_debug_target();
        } else if changed {
            self.output_rows();
            self.test_rows();
        }
    }
    fn finish_debug_tests(&mut self, cancelled: bool, error: Option<String>) {
        let queue = self.jobs.debug_tests.take().unwrap();
        let id = queue.id;
        let j = &mut self.jobs;
        j.tests.finish(
            queue.success && error.is_none() && !cancelled,
            cancelled,
            error.as_deref(),
        );
        let failed = j
            .tests
            .history
            .get(id)
            .is_some_and(|r| r.status == devet_testing::results::Status::Failed);
        let state = if cancelled {
            "Cancelled"
        } else if failed {
            "Failed"
        } else {
            "Succeeded"
        };
        j.state = format!("{state} · {}", queue.request.build.plan.label);
        if let Some(message) = error {
            j.log("failure", message);
        }
        set(self.ui.status, j.state.clone());
        set(self.ui.tools.jobs.running, self.job_running());
        self.output_rows();
        self.test_rows();
        self.after_tests(id, false, failed);
    }
}
