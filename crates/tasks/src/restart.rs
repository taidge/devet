//! Planning and job transitions for an explicit debug restart. The caller owns
//! the session boundary, actual task execution and confirmation prompts.
use crate::{
    Plan, debug,
    lifecycle::{Effect, Outcome},
};
use devet_config::Resolved;
use std::{collections::VecDeque, path::Path};

/// The field name is part of the reviewed plan. Reusing a task in two fields
/// schedules two invocations, each with its own dependency sequence.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Steps(VecDeque<(&'static str, Plan)>);

impl Steps {
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &Plan)> {
        self.0.iter().map(|(field, plan)| (*field, plan))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Validate all four hooks from the same tasks.json snapshot before returning
/// any plans. A restart without hooks does not depend on that file.
pub fn resolve(root: &Path, file: Option<&Path>, config: &Resolved) -> Result<Steps, String> {
    let fields = [
        ("preRestartTask", config.pre_restart_task.as_ref()),
        ("postDebugTask", config.post_debug_task.as_ref()),
        ("preLaunchTask", config.pre_launch_task.as_ref()),
        ("postRestartTask", config.post_restart_task.as_ref()),
    ];
    let mut steps = Steps::default();
    if fields.iter().all(|(_, reference)| reference.is_none()) {
        return Ok(steps);
    }
    let mut catalog = debug::workspace(root, file, true)?;
    for (field, reference) in fields {
        if let Some(reference) = reference {
            let plan = debug::plan(&mut catalog, field, reference)?;
            steps.0.push_back((field, plan));
        }
    }
    Ok(steps)
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Running(u64),
    Decision,
}

#[derive(Debug)]
pub struct Queue {
    remaining: Steps,
    phase: Phase,
    // At most four ids. A delayed completion must never match a later hook.
    used: Vec<u64>,
}

impl Queue {
    pub fn new(steps: Steps) -> Self {
        Self {
            remaining: steps,
            phase: Phase::Ready,
            used: Vec::new(),
        }
    }

    /// A failed task stays current while its confirmation prompt is open.
    pub fn current(&self) -> Option<(&'static str, &Plan)> {
        self.remaining.iter().next()
    }

    pub fn start(&mut self, job: u64) -> bool {
        if self.phase != Phase::Ready || self.remaining.is_empty() || self.used.contains(&job) {
            return false;
        }
        self.used.push(job);
        self.phase = Phase::Running(job);
        true
    }

    pub fn done(&mut self, job: u64, outcome: Outcome) -> Effect {
        if self.phase != Phase::Running(job) {
            return Effect::Ignore;
        }
        match outcome {
            Outcome::Success => self.advance(),
            Outcome::Failed => {
                self.phase = Phase::Decision;
                Effect::Ask
            }
            Outcome::Cancelled => self.cancel(),
        }
    }

    pub fn decide(&mut self, proceed: bool) -> Effect {
        if self.phase != Phase::Decision {
            Effect::Ignore
        } else if proceed {
            self.advance()
        } else {
            self.cancel()
        }
    }

    fn advance(&mut self) -> Effect {
        self.remaining.0.pop_front();
        self.phase = Phase::Ready;
        if self.remaining.is_empty() {
            Effect::Launch
        } else {
            Effect::RunPost
        }
    }

    fn cancel(&mut self) -> Effect {
        self.remaining.0.clear();
        self.phase = Phase::Ready;
        Effect::Finish(Outcome::Cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{Effect::*, Outcome::*};
    use serde_json::{Value, json};
    use std::fs;

    fn config(root: &Path, fields: Value) -> Resolved {
        let mut launch = fields;
        launch["request"] = json!("launch");
        launch["program"] = json!("app");
        let source = json!({"configurations":[launch]}).to_string();
        devet_config::profiles(&source).unwrap()[0]
            .resolve(root, None, "lldb")
            .unwrap()
    }

    #[test]
    fn resolves_in_restart_order_with_independent_dependency_plans() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("测试.rs");
        let launch = config(
            root,
            json!({
                "preLaunchTask":"Cargo: build",
                "postRestartTask":"setup",
                "preRestartTask":{"type":"process", "command":"prepare"},
                "postDebugTask":"cleanup"
            }),
        );
        fs::create_dir(root.join(".vscode")).unwrap();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        let write = |arg: &str| {
            let tasks = json!({"tasks":[
                {"label":"cleanup","command":"clean","dependsOn":"setup"},
                {"label":"prepare","command":"prepare","dependsOn":"setup"},
                {"label":"setup","command":"setup","args":[arg,"${fileBasename}"],"hide":true}
            ]});
            fs::write(root.join(".vscode/tasks.json"), tasks.to_string()).unwrap();
        };
        write("one");
        let steps = resolve(root, Some(&file), &launch).unwrap();
        assert_eq!(
            steps
                .iter()
                .map(|(field, plan)| (field, plan.label.as_str()))
                .collect::<Vec<_>>(),
            [
                ("preRestartTask", "prepare"),
                ("postDebugTask", "cleanup"),
                ("preLaunchTask", "Cargo: build"),
                ("postRestartTask", "setup"),
            ]
        );
        for (field, plan) in steps.iter() {
            if field != "preLaunchTask" {
                assert_eq!(plan.steps[0].args, ["one", "测试.rs"]);
            }
        }
        assert_eq!(steps, resolve(root, Some(&file), &launch).unwrap());
        write("two");
        assert_ne!(steps, resolve(root, Some(&file), &launch).unwrap());
    }

    #[test]
    fn omitted_fields_are_skipped_and_errors_name_the_original_hook() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        for field in [
            "preRestartTask",
            "postDebugTask",
            "preLaunchTask",
            "postRestartTask",
        ] {
            let invalid = config(root, json!({(field):"missing"}));
            assert!(
                resolve(root, None, &invalid)
                    .unwrap_err()
                    .starts_with(field)
            );
        }
        let repeated = config(
            root,
            json!({"postDebugTask":"Cargo: test","postRestartTask":"Cargo: test"}),
        );
        let steps = resolve(root, None, &repeated).unwrap();
        assert_eq!(
            steps.iter().map(|(field, _)| field).collect::<Vec<_>>(),
            ["postDebugTask", "postRestartTask"]
        );
        let single = config(root, json!({"preRestartTask":"Cargo: test"}));
        let other = config(root, json!({"postRestartTask":"Cargo: test"}));
        assert_ne!(
            resolve(root, None, &single).unwrap(),
            resolve(root, None, &other).unwrap()
        );
        fs::create_dir(root.join(".vscode")).unwrap();
        fs::write(root.join(".vscode/tasks.json"), "{").unwrap();
        let steps = resolve(root, None, &config(root, json!({}))).unwrap();
        assert!(steps.is_empty());
        let mut queue = Queue::new(steps);
        assert!(queue.current().is_none());
        assert!(!queue.start(1));
        assert_eq!(queue.done(1, Success), Ignore);
        assert_eq!(queue.decide(true), Ignore);
    }

    fn queue() -> Queue {
        let mut steps = Steps::default();
        for field in [
            "preRestartTask",
            "postDebugTask",
            "preLaunchTask",
            "postRestartTask",
        ] {
            steps.0.push_back((
                field,
                Plan {
                    label: field.into(),
                    steps: vec![],
                },
            ));
        }
        Queue::new(steps)
    }

    #[test]
    fn each_success_advances_exactly_once_and_only_the_last_launches() {
        let mut q = queue();
        for (job, field) in [
            (1, "preRestartTask"),
            (2, "postDebugTask"),
            (3, "preLaunchTask"),
            (4, "postRestartTask"),
        ] {
            assert_eq!(q.current().unwrap().0, field);
            if job > 1 {
                assert!(!q.start(job - 1));
            }
            assert_eq!(q.done(job, Success), Ignore);
            assert!(q.start(job));
            assert!(!q.start(job + 1));
            assert_eq!(q.done(job - 1, Cancelled), Ignore);
            assert_eq!(q.decide(false), Ignore);
            assert_eq!(
                q.done(job, Success),
                if job == 4 { Launch } else { RunPost }
            );
            assert_eq!(q.done(job, Failed), Ignore);
        }
        assert!(q.current().is_none());
        assert!(!q.start(5));
    }

    #[test]
    fn override_only_applies_to_the_current_failure() {
        let mut q = queue();
        for job in 1..=4 {
            let field = q.current().unwrap().0;
            assert!(q.start(job));
            assert_eq!(q.done(job, Failed), Ask);
            assert_eq!(q.current().unwrap().0, field);
            assert!(!q.start(job + 1));
            assert_eq!(q.done(job, Success), Ignore);
            assert_eq!(q.decide(true), if job == 4 { Launch } else { RunPost });
            assert_eq!(q.decide(true), Ignore);
        }
        assert!(q.current().is_none());
    }

    #[test]
    fn cancellation_or_declining_a_failure_discards_all_remaining_hooks() {
        for cancelled in 1..=4 {
            for ask in [true, false] {
                let mut q = queue();
                for job in 1..cancelled {
                    assert!(q.start(job));
                    assert_eq!(q.done(job, Success), RunPost);
                }
                assert!(q.start(cancelled));
                let result = if ask {
                    assert_eq!(q.done(cancelled, Failed), Ask);
                    q.decide(false)
                } else {
                    q.done(cancelled, Cancelled)
                };
                assert_eq!(result, Finish(Cancelled));
                assert!(q.current().is_none());
                assert!(!q.start(cancelled + 1));
                assert_eq!(q.decide(true), Ignore);
                assert_eq!(q.done(cancelled, Success), Ignore);
            }
        }
    }
}
