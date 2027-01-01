//! A review covers a concrete program, adapter, and both expanded task plans.
//! Re-read disk configuration before every execution boundary. Nothing here
//! starts on workspace open, discovery, or while another review is visible.
use super::*;
use devet_config::debug::TaskErrors;
#[path = "debug_restart.rs"]
mod restart;
pub(super) use restart::Restart;
pub(in crate::app) use restart::RestartPlan;

#[derive(Debug, Default, PartialEq)]
pub(in crate::app) struct LaunchPlan {
    version: u64,
    index: usize,
    root: PathBuf,
    source: Option<PathBuf>,
    program: PathBuf,
    cwd: PathBuf,
    adapter: PathBuf,
    args: Vec<String>,
    adapter_id: String,
    arguments: Value,
    hooks: Hooks,
    task_errors: TaskErrors,
    target: Option<dap::RunTarget>,
}

// A first build may create target/ as well as the executable. Bind the
// review to an existing ancestor and check again after the build, so that
// newly introduced symlinks cannot redirect the launch to another path.
fn reviewed_path(path: &Path, allow_missing: bool) -> Result<PathBuf, String> {
    let mut base = path;
    let mut suffix = vec![];
    let failure = |e: std::io::Error| format!("{} · {e}", path.display());
    loop {
        match dunce::canonicalize(base) {
            Ok(mut resolved) => {
                for part in suffix.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => {
                let Some(part) = base.file_name() else {
                    return Err(failure(e));
                };
                suffix.push(part);
                base = base.parent().ok_or_else(|| failure(e))?;
            }
            Err(e) => return Err(failure(e)),
        }
    }
}

impl LaunchPlan {
    fn describe_policy(&self, body: &mut String) {
        let consequence = match self.task_errors {
            TaskErrors::Prompt => "Ask before continuing",
            TaskErrors::Abort => "Stop debugging startup",
            TaskErrors::ShowErrors => "Stop and open Problems",
            TaskErrors::DebugAnyway => {
                "Continue without asking, even if the build fails. This may run an older program."
            }
        };
        body.push_str(&format!(
            "\n\ndebug.onTaskErrors = {} · {consequence}",
            self.task_errors.as_str()
        ));
    }

    fn details(&self) -> String {
        let mut body = format!(
            "Program  {}\nWorking directory  {}\nAdapter  {}\nArguments  {}",
            self.program.display(),
            self.cwd.display(),
            self.adapter.display(),
            self.arguments["args"]
        );
        if !self.args.is_empty() {
            body.push_str(&format!("\nAdapter arguments  {:?}", self.args));
        }
        if let Some(env) = self.arguments["env"].as_object() {
            body.push_str(&format!(
                "\nEnvironment keys  {:?}",
                env.keys().collect::<Vec<_>>()
            ));
        }
        if let Some(goal) = &self.target {
            body.push_str(&format!(
                "\n\nRun to  {}:{}",
                goal.path.display(),
                goal.line
            ));
        }
        body
    }

    fn description(&self, unsaved: usize) -> String {
        let mut body = format!(
            "Run this program with the reviewed configuration?\n\n{}",
            self.details()
        );
        if let Some(task) = &self.hooks.before {
            self.describe_policy(&mut body);
            body.push_str(&format!("\n\nBEFORE LAUNCH · {}", task.label));
            body.push_str(&tasks::describe_steps(task, unsaved));
        }
        if let Some(task) = &self.hooks.after {
            body.push_str(&format!("\n\nAFTER DEBUGGING · {}", task.label));
            body.push_str(&tasks::describe_steps(
                task,
                if self.hooks.before.is_none() {
                    unsaved
                } else {
                    0
                },
            ));
        }
        body.push_str("\n\nOnly continue if you trust this workspace.");
        body
    }
}

impl App {
    fn check_profile(&self, version: u64, index: usize) -> Result<&Profile, String> {
        if version != self.profiles.version {
            return Err("Launch selection expired".into());
        }
        let profile = self
            .profiles
            .rows
            .get(index)
            .ok_or("Launch selection expired")?;
        let data = workspace::read(&self.root.join(".vscode/launch.json"))?;
        if profiles(&data)?.get(index) != Some(profile) {
            return Err("launch.json changed · select the configuration again".into());
        }
        Ok(profile)
    }

    fn plan_launch(
        &self,
        version: u64,
        index: usize,
        source: Option<&Path>,
        target: Option<dap::RunTarget>,
        built: bool,
    ) -> Result<LaunchPlan, String> {
        let profile = self.check_profile(version, index)?;
        if let Some(goal) = &target
            && self.cursor_target()? != *goal
        {
            return Err("Run target changed · choose Run to Cursor again".into());
        }
        let adapter_id = env::var("DEVET_DAP_ID").unwrap_or_else(|_| "lldb".into());
        let config = profile.resolve(&self.root, source, &adapter_id)?;
        let hooks = resolve(
            &self.root,
            source,
            config.pre_launch_task.as_ref(),
            config.post_debug_task.as_ref(),
        )?;
        let mut plan = LaunchPlan {
            version,
            index,
            source: source.map(Path::to_owned),
            target,
            adapter_id,
            hooks,
            ..Default::default()
        };
        if plan.hooks.before.is_some() {
            plan.task_errors = TaskErrors::load(&self.root)?;
        }
        self.resolve_launch_paths(&mut plan, config, built)?;
        Ok(plan)
    }

    fn resolve_launch_paths(
        &self,
        plan: &mut LaunchPlan,
        mut config: devet_config::Resolved,
        built: bool,
    ) -> Result<(), String> {
        let future = plan.hooks.before.is_some() && !built;
        let program = reviewed_path(&config.program, future)?;
        let cwd = reviewed_path(&config.cwd, future)?;
        if (!future || program.exists()) && !program.is_file() {
            return Err("Check the launch program path".into());
        }
        if (!future || cwd.exists()) && !cwd.is_dir() {
            return Err("Check the launch working directory".into());
        }
        let (adapter, args) = adapter()?;
        config.arguments["program"] = json!(program);
        config.arguments["cwd"] = json!(cwd);
        plan.root = self.root.clone();
        plan.program = program;
        plan.cwd = cwd;
        plan.adapter = adapter;
        plan.args = args;
        plan.arguments = config.arguments;
        Ok(())
    }

    pub(super) fn review_launch(
        &mut self,
        version: u64,
        index: usize,
        target: Option<dap::RunTarget>,
    ) -> Result<(), String> {
        if self.debug.client.is_some()
            || self.launch_waiting()
            || self.git_writing()
            || self.files.busy
        {
            return Err("Launch selection expired or workspace busy".into());
        }
        let file = self.tabs.current().and_then(|d| d.path.as_deref());
        let plan = self.plan_launch(version, index, file, target, false)?;
        if plan
            .hooks
            .before
            .as_ref()
            .is_some_and(|task| !self.may_start_hook(task))
        {
            return Err("Stop the running task first".into());
        }
        let body = plan.description(self.tabs.docs.iter().filter(|d| d.dirty()).count());
        let label = if plan.hooks.before.is_some() {
            "Run Task and Debug"
        } else {
            "Start Debugging"
        };
        self.review(Review::Launch(Box::new(plan)), label, body);
        Ok(())
    }

    pub(in crate::app) fn approve_launch(&mut self, plan: Box<LaunchPlan>) -> Result<(), String> {
        if self.profiles.flow.phase() != Stage::Idle
            || self.debug.client.is_some()
            || self.git_writing()
            || self.files.busy
        {
            return Err("Workspace busy · review the launch again".into());
        }
        let file = self.tabs.current().and_then(|d| d.path.as_deref());
        let checked =
            self.plan_launch(plan.version, plan.index, file, plan.target.clone(), false)?;
        if checked != *plan {
            return Err("Launch target or tasks changed · review again".into());
        }
        let pre = if let Some(before) = &plan.hooks.before {
            Some(self.start_hook_job(before.clone(), false)?)
        } else {
            None
        };
        self.profiles.ticket = self.profiles.ticket.wrapping_add(1);
        self.profiles.selected = Some(plan.index);
        self.debug.program = Some(plan.program.clone());
        self.panel = "debugging";
        self.layout();
        let effect = self.profiles.flow.begin(pre, plan.hooks.after.is_some());
        self.profiles.plan = Some(plan);
        if effect == Effect::Launch {
            self.launch_ready()
        } else {
            self.debug_sidebar();
            self.status("Running preLaunchTask · Shift+F5 cancels");
            Ok(())
        }
    }

    fn launch_ready(&mut self) -> Result<(), String> {
        let result = self.start_reviewed_session();
        if result.is_err() {
            self.cancel_launch_flow();
            self.debug_sidebar();
        }
        result
    }

    fn start_reviewed_session(&mut self) -> Result<(), String> {
        if self.profiles.flow.phase() != Stage::Ready
            || self.debug.client.is_some()
            || self.git_writing()
            || self.files.busy
        {
            return Err("Workspace busy or launch expired".into());
        }
        let plan = self.profiles.plan.as_ref().ok_or("Launch expired")?;
        let checked = self.plan_launch(
            plan.version,
            plan.index,
            plan.source.as_deref(),
            plan.target.clone(),
            true,
        )?;
        if **plan != checked {
            return Err("Program path, debug configuration or tasks changed · review again".into());
        }
        self.debug.program = Some(checked.program);
        self.focus(Focus::Code);
        self.start_debug_session(
            dap::Launch {
                adapter: checked.adapter,
                args: checked.args,
                adapter_id: checked.adapter_id,
                root: checked.root,
                arguments: checked.arguments,
                points: self.debug.points.clone(),
            },
            None,
            checked.target,
        )?;
        let bound = self.profiles.flow.launched(self.debug.serial);
        debug_assert!(bound);
        self.debug_sidebar();
        Ok(())
    }

    pub(in crate::app) fn hook_finished(
        &mut self,
        id: u64,
        outcome: Outcome,
        failure: tasks::Failure,
    ) {
        if self.profiles.restart.is_some() {
            self.restart_hook_finished(id, outcome, failure);
            return;
        }
        match self.profiles.flow.task_done(id, outcome) {
            Effect::Ignore => return,
            Effect::Ask => self.profiles.failure = failure,
            Effect::Finish(_) => {
                self.release_debug_jobs();
                self.profiles.plan = None;
            }
            _ => {}
        }
        self.debug_sidebar();
    }

    pub(in crate::app::debugger) fn launch_ended(&mut self, serial: u64) {
        if self.profiles.restart.is_some() {
            self.restart_ended(serial);
            return;
        }
        match self.profiles.flow.ended(serial) {
            Effect::Ignore => return,
            Effect::Finish(_) => self.profiles.plan = None,
            _ => {}
        }
        self.release_debug_jobs();
        self.debug_sidebar();
    }

    fn run_post(&mut self) -> Result<(), String> {
        let plan = self.profiles.plan.as_ref().ok_or("Launch expired")?;
        if plan.root != self.root {
            return Err("Workspace changed".into());
        }
        let profile = self.check_profile(plan.version, plan.index)?;
        let config = profile.resolve(&self.root, plan.source.as_deref(), &plan.adapter_id)?;
        let verified = resolve(
            &self.root,
            plan.source.as_deref(),
            None,
            config.post_debug_task.as_ref(),
        )?;
        if verified.after != plan.hooks.after {
            return Err("postDebugTask changed since launch".into());
        }
        let after = verified.after.ok_or("postDebugTask removed")?;
        let job = self.start_hook_job(after, plan.hooks.before.is_some())?;
        let bound = self.profiles.flow.post_started(job);
        debug_assert!(bound);
        self.debug_sidebar();
        self.status("Running postDebugTask · Shift+F5 cancels");
        Ok(())
    }

    // A task finishing in the background must not replace another prompt,
    // start a second process in the task slot, or interrupt a Git write.
    pub(in crate::app) fn drive_launch(&mut self) -> bool {
        if !self.launch_waiting()
            || self.files.busy
            || self.git_writing()
            || self.process_open()
            || self.review.is_some()
            || !self.ui.palette.get_untracked().is_empty()
        {
            return false;
        }
        self.release_ready_hook();
        let stage = self.profiles.flow.phase();
        if self.job_blocking()
            || (self.profiles.restart.is_none()
                && !matches!(stage, Stage::Ready | Stage::Decision | Stage::QueuedPost))
        {
            return false;
        }
        let result = if self.profiles.restart.is_some() {
            match self.drive_restart() {
                Ok(changed) => return changed,
                Err(e) => Err(e),
            }
        } else {
            match stage {
                Stage::Ready => self.launch_ready(),
                Stage::QueuedPost => self.run_post(),
                Stage::Decision => {
                    let Some(plan) = self.profiles.plan.as_ref() else {
                        self.cancel_launch_flow();
                        return true;
                    };
                    let label = plan
                        .hooks
                        .before
                        .as_ref()
                        .map_or("preLaunchTask", |p| p.label.as_str());
                    let body = format!(
                        "Task {label:?} failed. Check Tasks and Problems for details.\n\nDebug the existing program anyway?\n{}\n\nIt may be an older build.",
                        plan.program.display()
                    );
                    self.handle_task_error(false, plan.task_errors, body)
                }
                _ => return false,
            }
        };
        if let Err(e) = result {
            self.cancel_launch_flow();
            self.debug_sidebar();
            self.status(format!("Debug task stopped · {e}"));
        }
        true
    }

    pub(in crate::app) fn task_decision_current(&self, ticket: u64, restart: bool) -> bool {
        ticket == self.profiles.ticket
            && if restart {
                self.profiles
                    .restart
                    .as_ref()
                    .is_some_and(Restart::deciding)
            } else {
                self.profiles.restart.is_none() && self.profiles.flow.phase() == Stage::Decision
            }
    }

    // Use the policy shown in the review. The plan (including this setting)
    // is checked again before the next task or debugger can start.
    fn handle_task_error(
        &mut self,
        restart: bool,
        policy: TaskErrors,
        body: String,
    ) -> Result<(), String> {
        let ticket = self.profiles.ticket;
        let failure = self.profiles.failure;
        if policy == TaskErrors::Prompt
            || (policy == TaskErrors::DebugAnyway && matches!(failure, tasks::Failure::Runner))
        {
            let (review, title) = if restart {
                (Review::RestartAnyway(ticket), "Continue Restart")
            } else {
                (Review::DebugAnyway(ticket), "Debug Anyway")
            };
            let reason = match failure {
                tasks::Failure::Diagnostics(_) => "Background build reported errors".to_owned(),
                tasks::Failure::Runner => "Task execution error".to_owned(),
                tasks::Failure::Exit(code) => format!("Exit code {code}"),
            };
            self.review(review, title, format!("{reason}\n{body}"));
            return Ok(());
        }
        let proceed = policy == TaskErrors::DebugAnyway;
        if restart {
            self.decide_restart(ticket, proceed)?;
        } else {
            self.decide_launch(ticket, proceed)?;
        }
        if policy == TaskErrors::ShowErrors {
            self.panel_command("showProblems")?;
        }
        if !proceed {
            self.status(format!(
                "Debug task failed · stopped by debug.onTaskErrors = {}",
                policy.as_str()
            ));
        }
        Ok(())
    }

    pub(in crate::app) fn decide_launch(
        &mut self,
        ticket: u64,
        proceed: bool,
    ) -> Result<(), String> {
        if ticket != self.profiles.ticket || self.profiles.flow.phase() != Stage::Decision {
            return Ok(());
        }
        if proceed && !self.current_task_failure(self.profiles.failure) {
            self.cancel_launch_flow();
            self.debug_sidebar();
            return Err("Background build changed · review the launch again".into());
        }
        if self.profiles.flow.decide(proceed) == Effect::Launch {
            return self.launch_ready();
        }
        self.release_debug_jobs();
        self.profiles.plan = None;
        self.debug_sidebar();
        self.status("Debug launch cancelled");
        Ok(())
    }

    pub(in crate::app) fn launch_waiting(&self) -> bool {
        self.profiles.restart.is_some()
            || !matches!(self.profiles.flow.phase(), Stage::Idle | Stage::Debug(_))
    }
    pub(in crate::app::debugger) fn launch_progress(&self) -> Option<String> {
        if let Some(restart) = &self.profiles.restart {
            return Some(restart.progress());
        }
        let plan = self.profiles.plan.as_ref()?;
        let text = match self.profiles.flow.phase() {
            Stage::Pre(_) => {
                let before = plan.hooks.before.as_ref()?;
                let label = if before.steps.iter().any(|s| s.background.is_some()) {
                    "Waiting for build"
                } else {
                    "Before launch"
                };
                format!("{label} · {}", before.label)
            }
            Stage::Decision => "Pre-launch task failed · review required".into(),
            Stage::Ready => "Waiting to start debugger".into(),
            Stage::QueuedPost => "Waiting for post-debug task".into(),
            Stage::Post(_) => format!("After debugging · {}", plan.hooks.after.as_ref()?.label),
            _ => return None,
        };
        Some(text)
    }
    pub(in crate::app::debugger) fn cancel_launch_flow(&mut self) {
        self.profiles.restart = None;
        self.release_debug_jobs();
        self.profiles.flow.cancel();
        self.profiles.plan = None;
    }
    pub(in crate::app::debugger) fn stop_launch_tasks(&mut self) -> Result<(), String> {
        self.cancel_launch_flow();
        self.debug_sidebar();
        self.status("Debug task cancelled");
        Ok(())
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    #[test]
    fn debug_anyway_cannot_reuse_a_previous_exit_code_for_a_runner_error() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        app.profiles.failure = tasks::Failure::Exit(12);
        app.profiles.plan = Some(Box::new(LaunchPlan {
            task_errors: TaskErrors::DebugAnyway,
            ..Default::default()
        }));
        app.profiles.flow.begin(Some(42), false);
        app.hook_finished(42, Outcome::Failed, tasks::Failure::Runner);
        app.hook_finished(41, Outcome::Failed, tasks::Failure::Exit(9));
        assert!(app.drive_launch());
        assert!(matches!(app.review, Some(Review::DebugAnyway(_))));
        assert!(
            app.ui
                .review
                .get_untracked()
                .contains("Task execution error")
        );
        assert!(app.debug.client.is_none());
        app.finish_review(app.review_id, false).unwrap();
        assert!(!app.launch_waiting());
    }
}
