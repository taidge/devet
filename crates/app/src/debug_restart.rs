//! A manual restart either reuses the current adapter or replaces it once
//! the previous launch has ended. The old session never owns the new jobs.
use super::*;
use devet_tasks::restart::{Queue, Steps};
use std::time::Duration;

#[derive(Debug, PartialEq)]
pub(in crate::app) struct RestartPlan {
    serial: u64,
    count: u64,
    profile: Option<Profile>,
    launch: LaunchPlan,
    steps: Steps,
    native: bool,
    lazy: crate::app::debugger::lazy::Preferences,
}

#[derive(PartialEq)]
enum State {
    Stopping,
    Delay,
    Ready,
    Job,
    Decision,
}

pub(in crate::app::debugger::launch) struct Restart {
    plan: Box<RestartPlan>,
    queue: Queue,
    state: State,
    append: bool,
}

impl Restart {
    pub(super) fn deciding(&self) -> bool {
        self.state == State::Decision
    }
    pub(super) fn progress(&self) -> String {
        match self.state {
            State::Stopping => "Restart · stopping previous session".into(),
            State::Delay => "Restart · waiting for program to close".into(),
            State::Decision => "Restart task failed · review required".into(),
            State::Ready | State::Job => match self.queue.current() {
                Some((field, job)) => format!("{field} · {}", job.label),
                None => "Restart · launching debugger".into(),
            },
        }
    }
}

fn applies_policy(field: &str) -> bool {
    matches!(field, "preLaunchTask" | "postRestartTask")
}

fn checks_task_errors(steps: &Steps) -> bool {
    steps.iter().any(|(field, _)| applies_policy(field))
}

impl RestartPlan {
    fn policy_for(&self, field: &str) -> TaskErrors {
        if applies_policy(field) {
            self.launch.task_errors
        } else {
            TaskErrors::Prompt
        }
    }
}

impl App {
    fn can_restart(&self) -> Result<(), String> {
        let d = &self.debug;
        if d.state.attached || d.attached_pid.is_some() {
            return Err(
                "Restart requires a launched program · attached processes cannot be restarted"
                    .into(),
            );
        }
        if self.launch_waiting()
            || d.stopping
            || d.state.motion_pending
            || d.state.restart_pending
            || d.state.run_target.is_some()
        {
            return Err("A debug action is already in progress".into());
        }
        if d.client.is_none() || !matches!(d.state.phase, Phase::Running | Phase::Paused) {
            return Err("Start debugging a program before restarting it".into());
        }
        if self.job_blocking() || self.git_writing() || self.files.busy || self.review.is_some() {
            return Err("Workspace busy · finish the current operation first".into());
        }
        Ok(())
    }

    // Keep the file used to resolve the initial launch. Breakpoint navigation
    // can change the active tab without changing the program being debugged.
    fn restart_plan(&self, built: bool) -> Result<(RestartPlan, Vec<Profile>), String> {
        let old = self
            .debug
            .launched
            .as_ref()
            .ok_or("No program to restart")?;
        let mut plan = RestartPlan {
            serial: self.debug.serial,
            count: self.debug.state.restart_count,
            profile: None,
            launch: LaunchPlan::default(),
            steps: Steps::default(),
            native: self.debug.state.supports_restart,
            lazy: self.refreshed_lazy(),
        };
        let launch = &mut plan.launch;
        let mut rows = vec![];
        if let Some(initial) = &self.profiles.plan {
            let original = self
                .profiles
                .rows
                .get(initial.index)
                .ok_or("Original launch profile expired")?;
            rows = profiles(&workspace::read(&self.root.join(".vscode/launch.json"))?)?;
            launch.index = devet_config::restart_profile(&rows, original)?;
            let profile = &rows[launch.index];
            launch.source = initial.source.clone();
            launch.version = self.profiles.version.wrapping_add(1);
            launch.adapter_id = old.adapter_id.clone();
            let source = launch.source.as_deref();
            let config = profile.resolve(&self.root, source, &launch.adapter_id)?;
            plan.steps = devet_tasks::restart::resolve(&self.root, source, &config)?;
            if checks_task_errors(&plan.steps) {
                launch.task_errors = TaskErrors::load(&self.root)?;
            }
            for (field, task) in plan.steps.iter() {
                match field {
                    "preLaunchTask" => launch.hooks.before = Some(task.clone()),
                    "postDebugTask" => launch.hooks.after = Some(task.clone()),
                    _ => {}
                }
            }
            self.resolve_launch_paths(launch, config, built)?;
            plan.profile = Some(profile.clone());
            // A build needs the previous executable unlocked on Windows.
            // A changed target needs a fresh launch with the reviewed arguments.
            plan.native &= plan.steps.is_empty()
                && original == profile
                && launch.arguments == old.arguments
                && launch.adapter == old.adapter
                && launch.args == old.args
                && launch.index == initial.index;
        } else {
            launch.program = PathBuf::from(
                old.arguments["program"]
                    .as_str()
                    .ok_or("Missing launch program")?,
            );
            launch.cwd = old.arguments["cwd"]
                .as_str()
                .map(PathBuf::from)
                .unwrap_or_else(|| old.root.clone());
            launch.root = old.root.clone();
            launch.adapter = old.adapter.clone();
            launch.adapter_id = old.adapter_id.clone();
            launch.args = old.args.clone();
            launch.arguments = old.arguments.clone();
            if !launch.program.is_file() || !launch.adapter.is_file() || !launch.cwd.is_dir() {
                return Err(
                    "Restart program, adapter or working directory no longer exists".into(),
                );
            }
        }
        Ok((plan, rows))
    }

    pub(in crate::app::debugger) fn review_restart(&mut self) -> Result<(), String> {
        self.can_restart()?;
        let (plan, _) = self.restart_plan(false)?;
        let method = if plan.native {
            "Restart this program with the current adapter?"
        } else {
            "Stop this program and launch it again with a new adapter?"
        };
        let mut body = format!("{method}\n\n{}", plan.launch.details());
        body.push_str(&format!("\nLazy variables · {}", plan.lazy.label()));
        if plan.lazy.enabled() {
            body.push_str(" · Getters may run automatically");
        }
        if !plan.steps.is_empty() {
            if checks_task_errors(&plan.steps) {
                plan.launch.describe_policy(&mut body);
                body.push_str("\nSee the failure policy beside each task.");
            }
            body.push_str("\n\nTasks after the current program stops, in order");
            let mut unsaved = self.tabs.docs.iter().filter(|d| d.dirty()).count();
            for (i, (field, job)) in plan.steps.iter().enumerate() {
                let policy = plan.policy_for(field);
                body.push_str(&format!(
                    "\n\n{}. {field} · {} · On failure · {}",
                    i + 1,
                    job.label,
                    policy.as_str()
                ));
                body.push_str(&tasks::describe_steps(job, unsaved));
                unsaved = 0;
            }
            if let Some(post) = &plan.launch.hooks.after {
                body.push_str(&format!("\n\nAfter the new session ends · {}", post.label));
            }
        }
        body.push_str("\n\nOnly continue if you trust this workspace.");
        self.review(Review::Restart(Box::new(plan)), "Restart Session", body);
        Ok(())
    }

    pub(in crate::app) fn approve_restart(&mut self, plan: Box<RestartPlan>) -> Result<(), String> {
        self.can_restart()?;
        if self.restart_plan(false)?.0 != *plan {
            return Err("Restart configuration or session changed · review again".into());
        }
        self.panel = "debugging";
        self.layout();
        if plan.native {
            let enabled = plan.lazy.enabled();
            self.debug
                .client
                .as_ref()
                .unwrap()
                .restart_with_lazy(enabled)?;
            self.debug.lazy = plan.lazy;
            self.debug.state.restart_pending = true;
            self.debug.state.info = "Restarting session…".into();
            self.debug_sidebar();
            self.status("Restart requested");
            return Ok(());
        }
        self.debug_control(Control::Stop)?;
        self.profiles.ticket = self.profiles.ticket.wrapping_add(1);
        // Retire the old flow now. Its postDebugTask belongs to the ordered
        // queue, never to a second callback on the outgoing session.
        self.profiles.flow.cancel();
        self.profiles.restart = Some(Restart {
            queue: Queue::new(plan.steps.clone()),
            state: State::Stopping,
            plan,
            append: false,
        });
        self.debug_sidebar();
        self.status("Stopping for restart · Shift+F5 cancels the relaunch");
        Ok(())
    }

    pub(super) fn restart_ended(&mut self, serial: u64) {
        let Some(r) = &mut self.profiles.restart else {
            return;
        };
        if r.plan.serial != serial || r.state != State::Stopping {
            return;
        }
        if !self.debug.state.termination_confirmed {
            self.cancel_launch_flow();
            self.debug_sidebar();
            self.status("Restart cancelled · debugger did not confirm that the program stopped");
            return;
        }
        r.state = State::Delay;
        self.release_debug_jobs();
        let ticket = self.profiles.ticket;
        let bus = self.bus.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            bus.post(Message::RestartReady(ticket));
        });
        self.debug_sidebar();
    }

    pub(in crate::app) fn restart_ready(&mut self, ticket: u64) {
        if self.profiles.ticket == ticket
            && let Some(r) = &mut self.profiles.restart
            && r.state == State::Delay
        {
            r.state = State::Ready;
            self.debug_sidebar();
        }
    }

    pub(super) fn restart_hook_finished(
        &mut self,
        job: u64,
        outcome: Outcome,
        failure: tasks::Failure,
    ) {
        if let Some(r) = &mut self.profiles.restart {
            let effect = r.queue.done(job, outcome);
            if effect == Effect::Ask {
                self.profiles.failure = failure;
            }
            self.restart_transition(effect);
        }
    }

    fn restart_transition(&mut self, effect: Effect) {
        let Some(r) = &mut self.profiles.restart else {
            return;
        };
        match effect {
            Effect::Ignore => return,
            Effect::Ask => r.state = State::Decision,
            Effect::Finish(_) => {
                self.cancel_launch_flow();
                self.status("Restart cancelled");
            }
            Effect::Launch | Effect::RunPost => r.state = State::Ready,
        }
        self.debug_sidebar();
    }

    pub(in crate::app) fn decide_restart(
        &mut self,
        ticket: u64,
        proceed: bool,
    ) -> Result<(), String> {
        if !self.task_decision_current(ticket, true) {
            return Ok(());
        }
        if proceed && !self.current_task_failure(self.profiles.failure) {
            self.cancel_launch_flow();
            self.debug_sidebar();
            return Err("Background build changed · review the restart again".into());
        }
        if let Some(r) = &mut self.profiles.restart {
            let effect = r.queue.decide(proceed);
            self.restart_transition(effect);
        }
        Ok(())
    }

    pub(super) fn drive_restart(&mut self) -> Result<bool, String> {
        let Some(r) = &self.profiles.restart else {
            return Ok(false);
        };
        if r.state == State::Decision {
            let (field, job) = r.queue.current().ok_or("Missing failed restart task")?;
            let body = format!(
                "{field} · {:?} failed. See Tasks and Problems.\n\nContinue with the remaining tasks and restart anyway?\n{}\n\nThe program may be an older build.",
                job.label,
                r.plan.launch.program.display()
            );
            let policy = r.plan.policy_for(field);
            self.handle_task_error(true, policy, body)?;
        }
        let Some(r) = &self.profiles.restart else {
            return Ok(true);
        };
        if r.state != State::Ready {
            return Ok(r.deciding());
        }
        if self.debug.client.is_some() || self.debug.state.phase != Phase::Ended {
            return Err("A new session is already active".into());
        }
        let (checked, rows) = self.restart_plan(r.queue.current().is_none())?;
        if checked != *r.plan {
            return Err("Restart program or tasks changed · launch again".into());
        }
        if let Some((field, job)) = r.queue.current() {
            let id = self.start_hook_job(job.clone(), r.append)?;
            let r = self.profiles.restart.as_mut().unwrap();
            if !r.queue.start(id) {
                let _ = self.job_command("taskStop");
                return Err("Restart task expired".into());
            }
            r.state = State::Job;
            r.append = true;
            self.status(format!("Running {field} · Shift+F5 cancels restart"));
            self.debug_sidebar();
            return Ok(true);
        }
        let plan = checked.launch;
        let launch = dap::Launch {
            root: plan.root.clone(),
            adapter: plan.adapter.clone(),
            args: plan.args.clone(),
            adapter_id: plan.adapter_id.clone(),
            arguments: plan.arguments.clone(),
            points: self.debug.points.clone(),
        };
        self.open_debug_session(launch, None, None, Some(checked.lazy), false)?;
        self.profiles.restart = None;
        self.debug.program = Some(plan.program.clone());
        if checked.profile.is_some() {
            self.profiles.rows = rows;
            self.profiles.version = plan.version;
            self.profiles.selected = Some(plan.index);
            self.profiles.flow.begin(None, plan.hooks.after.is_some());
            let bound = self.profiles.flow.launched(self.debug.serial);
            debug_assert!(bound);
            self.profiles.plan = Some(Box::new(plan));
        }
        self.focus(Focus::Code);
        self.debug_sidebar();
        Ok(true)
    }
}
