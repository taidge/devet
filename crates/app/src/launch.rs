//! Local launch.json profiles. The picker never executes workspace commands.
use super::*;
use devet_config::{Profile, profiles};
use devet_tasks::{
    debug::{Hooks, resolve},
    lifecycle::{Effect, Flow, Outcome, Phase as Stage},
};
#[path = "launch_tasks.rs"]
mod hooks;
pub(in crate::app) use hooks::{LaunchPlan, RestartPlan};
#[cfg(test)]
#[path = "launch_task_tests.rs"]
mod hook_tests;

#[derive(Default)]
pub(in crate::app) struct Profiles {
    version: u64,
    rows: Vec<Profile>,
    selected: Option<usize>,
    flow: Flow,
    plan: Option<Box<LaunchPlan>>,
    restart: Option<hooks::Restart>,
    ticket: u64,
    failure: tasks::Failure,
}

impl App {
    pub(in crate::app) fn launch_profiles(&mut self) -> Result<(), String> {
        if self.debug.client.is_some() || self.launch_waiting() {
            return Err("Stop debugging before choosing a launch configuration".into());
        }
        let path = self.root.join(".vscode/launch.json");
        let contents = workspace::read(&path)?;
        let rows = profiles(&contents).map_err(|e| format!("launch.json · {e}"))?;
        self.profiles.version += 1;
        let was_selected = self.profiles.selected.is_some();
        self.profiles.selected = self
            .profiles
            .selected
            .and_then(|i| self.profiles.rows.get(i))
            .and_then(|profile| rows.iter().position(|p| p == profile));
        self.profiles.rows = rows;
        if was_selected && self.profiles.selected.is_none() {
            self.debug.program = None;
            self.debug_sidebar();
        }
        self.choice = self.profiles.selected.unwrap_or(0);
        set(self.ui.palette, "launchProfiles".into());
        set(self.ui.filter, String::new());
        self.launch_choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(in crate::app) fn launch_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != "launchProfiles" {
            return false;
        }
        let query = self.ui.filter.get_untracked().to_lowercase();
        let mut rows: Vec<_> = self
            .profiles
            .rows
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                [&p.name, &p.program, &p.kind]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&query))
            })
            .map(|(i, p)| Item {
                label: p.name.clone(),
                detail: format!("{} · {}", p.kind, p.program),
                icon: "debug".into(),
                depth: 0,
                active: false,
                action: Action::Launch(self.profiles.version, i),
            })
            .collect();
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(item) = rows.get_mut(self.choice) {
            item.active = true
        }
        set(self.ui.choices, rows);
        true
    }

    pub(in crate::app) fn select_launch(
        &mut self,
        version: u64,
        index: usize,
    ) -> Result<(), String> {
        self.review_launch(version, index, None)
    }
    pub(super) fn relaunch_selected(
        &mut self,
        target: Option<dap::RunTarget>,
    ) -> Result<(), String> {
        let Some(i) = self.profiles.selected else {
            return self.launch_profiles();
        };
        let source = workspace::read(&self.root.join(".vscode/launch.json"))?;
        if profiles(&source)?.get(i) != self.profiles.rows.get(i) {
            if target.is_some() {
                return Err(
                    "Launch configuration changed · select it again before Run to Cursor".into(),
                );
            }
            return self.launch_profiles();
        }
        self.review_launch(self.profiles.version, i, target)
    }
}

impl Profiles {
    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
    }
    pub(super) fn selected(&self) -> bool {
        self.selected.is_some()
    }
    pub(in crate::app) fn reset(&mut self) {
        self.flow.cancel();
        self.plan = None;
        self.restart = None;
        self.rows.clear();
        self.version += 1;
        self.selected = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a local debug adapter to prepare the launch review"]
    fn run_target_stays_in_the_launch_review_and_cannot_escape_cancel_or_cursor_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        std::fs::create_dir(root.join(".vscode")).unwrap();
        let data = json!({"configurations":[{"name":"Probe","request":"launch","program":std::env::current_exe().unwrap()}]});
        std::fs::write(root.join(".vscode/launch.json"), data.to_string()).unwrap();
        let file = root.join("calc.rs");
        std::fs::write(&file, "fn main(){\n    let v=1;\n}\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(file, Some((2, 5))).unwrap();
        app.launch_profiles().unwrap();
        app.profiles.selected = Some(0);
        app.act(Action::Cmd("debugRunToCursor".into())).unwrap();
        assert!(app.ui.review.get_untracked().contains("calc.rs:2"));
        assert!(app.debug.points.is_empty() && app.debug.client.is_none());
        app.finish_review(app.review_id, false).unwrap();
        app.cmd("debugStart").unwrap();
        assert!(!app.ui.review.get_untracked().contains("Run to  "));
        app.finish_review(app.review_id, false).unwrap();
        app.cmd("debugRunToCursor").unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.jump(doc, 3, 1, false);
        assert!(
            app.finish_review(app.review_id, true)
                .unwrap_err()
                .contains("target changed")
        );
        assert!(app.debug.client.is_none());
    }
    #[test]
    fn filter_profiles_reject_removed_and_stale_entries() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir(root.join(".vscode")).unwrap();
        let path = root.join(".vscode/launch.json");
        let data = r#"{"configurations":[
          {"request":"launch","program":"one.exe"},
          {"request":"launch","program":"two.exe"},
        ]}"#;
        std::fs::write(&path, data).unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root);
        app.cmd("launchProfiles").unwrap();
        app.act(Action::Filter("tWo".into())).unwrap();
        let rows = app.ui.choices.get_untracked();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "two.exe");
        let action = rows[0].action.clone();
        std::fs::write(&path, data.replace("two", "third")).unwrap();
        assert!(app.act(action.clone()).unwrap_err().contains("changed"));
        app.cmd("launchProfiles").unwrap();
        assert!(app.act(action).unwrap_err().contains("expired"));
        assert!(app.debug.client.is_none());
    }
}
