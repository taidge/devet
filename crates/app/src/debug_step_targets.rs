//! A target ID is meaningful only in the reply that supplied it. In
//! particular, neither the index in the filtered list nor the label is an ID.
use super::*;
use dap::{Motion, PausedAt, StepTarget};

const PICKER: &str = "debugStepIntoTarget";

fn detail(target: &StepTarget) -> String {
    let id = format!("#{}", target.id);
    let Some(line) = target.line else { return id };
    let position = |line: usize, column: Option<usize>| match column {
        Some(column) => format!("{line}:{column}"),
        None => line.to_string(),
    };
    let mut location = position(line, target.column);
    if target.end_line.is_some() || target.end_column.is_some() {
        let end = position(target.end_line.unwrap_or(line), target.end_column);
        if end != location {
            location.push('–');
            location.push_str(&end);
        }
    }
    format!("Ln {location} · {id}")
}

fn message(label: &str) -> Vec<Item> {
    vec![Item {
        label: label.replace(char::is_control, " "),
        detail: "Esc to close".into(),
        action: Action::DebugStepNotice,
        depth: 0,
        active: false,
        icon: "info".into(),
    }]
}

impl App {
    pub(super) fn request_step_targets(&mut self, at: PausedAt) -> Result<(), String> {
        if !self.debug.state.supports_step_targets {
            return Err("This adapter does not support Step Into Target".into());
        }
        if selected(&self.debug.state).is_none() || self.debug.stopping {
            return Err("Select a paused stack frame first".into());
        }
        self.debug.step_token += 1;
        let token = self.debug.step_token;
        self.debug_control(Control::StepTargets { at, token })?;
        self.debug_prompt(
            PICKER,
            String::new(),
            Prompt::StepTargets(self.debug.serial, at, token),
        );
        Ok(())
    }

    pub(super) fn close_step_picker(&mut self) {
        if self.ui.palette.get_untracked() == PICKER {
            set(self.ui.palette, String::new());
            set(self.ui.choices, vec![]);
            self.debug.prompt = None;
            if self.focus == Focus::Palette {
                self.focus(if self.diff_open() {
                    Focus::Diff
                } else {
                    Focus::Code
                });
            }
        }
    }

    fn step_request(&self) -> Option<(u64, PausedAt, u64)> {
        let Some(Prompt::StepTargets(serial, at, token)) = self.debug.prompt else {
            return None;
        };
        let s = &self.debug.state;
        (self.ui.palette.get_untracked() == PICKER
            && self.debug.serial == serial
            && s.paused_at() == Some(at)
            && selected(s).is_some()
            && s.supports_step_targets
            && !s.motion_pending
            && !self.debug.stopping
            && s.run_target.is_none())
        .then_some((serial, at, token))
    }

    fn step_rows(&self, serial: u64, at: PausedAt, token: u64) -> Vec<Item> {
        let Some(reply) = self
            .debug
            .state
            .step_targets
            .as_ref()
            .filter(|reply| reply.at == at && reply.token == token)
        else {
            return message("Requesting step targets…");
        };
        if let Some(error) = &reply.error {
            return message(error);
        }
        if reply.items.is_empty() {
            return message("No step targets in this frame");
        }
        let query = self.ui.filter.get_untracked().to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        reply
            .items
            .iter()
            .filter_map(|t| {
                let label = t.label.replace(char::is_control, " ");
                let detail = detail(t);
                let key = format!("{label} {detail}").to_lowercase();
                words.iter().all(|word| key.contains(word)).then(|| Item {
                    label,
                    detail,
                    action: Action::DebugStepTarget(serial, at, token, t.id),
                    depth: 0,
                    active: false,
                    icon: "debug".into(),
                })
            })
            .collect()
    }

    pub(super) fn step_target_choices(&mut self) {
        let Some((serial, at, token)) = self.step_request() else {
            self.close_step_picker();
            return;
        };
        let mut rows = self.step_rows(serial, at, token);
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(item) = rows.get_mut(self.choice)
            && !matches!(&item.action, Action::DebugStepNotice)
        {
            item.active = true;
        }
        set(self.ui.choices, rows);
    }

    pub(in crate::app) fn choose_step_target(
        &mut self,
        serial: u64,
        at: PausedAt,
        token: u64,
        id: i64,
    ) -> Result<(), String> {
        // A queued click must not dismiss a different picker or silently fall back
        // to an ordinary step when the debuggee has already resumed.
        if self.step_request() != Some((serial, at, token))
            || !self
                .step_rows(serial, at, token)
                .iter()
                .any(|i| i.action == Action::DebugStepTarget(serial, at, token, id))
        {
            return Err("Step target changed · choose a target again".into());
        }
        self.debug_control(Control::Motion {
            at,
            kind: Motion::StepIntoTarget { token, id },
        })?;
        self.close_step_picker();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pause(app: &mut App) -> PausedAt {
        app.debug.serial = 93;
        app.debug.state = dap::Snapshot {
            session_id: 93,
            phase: Phase::Paused,
            thread: Some(8),
            frame: Some(0),
            frames: vec![dap::Frame {
                id: 0,
                line: 3,
                ..Default::default()
            }],
            stop_id: 7,
            supports_step_targets: true,
            ..Default::default()
        };
        app.debug.state.paused_at().unwrap()
    }

    fn reply(at: PausedAt) -> dap::StepTargets {
        let target = |id, column| StepTarget {
            id,
            label: "compute(🦀)".into(),
            line: Some(3),
            column: Some(column),
            end_column: Some(column + 7),
            ..Default::default()
        };
        dap::StepTargets {
            token: 5,
            at,
            items: vec![target(50, 4), target(0, 19)],
            error: None,
        }
    }

    #[test]
    fn mounted_picker_distinguishes_same_labels_and_rechecks_filtered_actions() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1024, 750, 1.).unwrap();
        let mut app = create(&win, root.path());
        let at = pause(&mut app);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        app.debug_prompt(PICKER, String::new(), Prompt::StepTargets(93, at, 5));
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), PICKER);
        app.debug.state.step_targets = Some(Arc::new(reply(at)));
        app.step_target_choices();
        let rows = app.ui.choices.get_untracked();
        assert_eq!(rows.len(), 2);
        let old = rows[0].action.clone();
        app.act(Action::Filter("3:19 COMpute".into())).unwrap();
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let filtered = app.ui.choices.get_untracked();
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].active && filtered[0].detail.contains("3:19–3:26"));
        assert!(filtered[0].action == Action::DebugStepTarget(93, at, 5, 0));
        assert!(app.act(old).unwrap_err().contains("changed"));
        // There is intentionally no adapter. Enter must reach dispatch with
        // the selected ID, without first closing its own prompt.
        assert!(
            app.act(Action::Cmd("choose".into()))
                .unwrap_err()
                .contains("No active")
        );
        app.act(Action::Cmd("dismiss".into())).unwrap();
        app.act(Action::Cmd("commands".into())).unwrap();
        assert!(app.act(filtered[0].action.clone()).is_err());
        assert_eq!(app.ui.palette.get_untracked(), "commands");
    }

    #[test]
    fn inactive_replies_cannot_resume_or_reopen_a_picker() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, root.path());
        let at = pause(&mut app);
        let mut r = reply(at);
        let click = Action::DebugStepTarget(93, at, 5, 0);
        for (token, error, len, expected) in [
            (4, None, 2, "Requesting"),
            (5, Some("Targets\nunavailable"), 2, "Targets unavailable"),
            (5, None, 0, "No step targets"),
        ] {
            r.token = token;
            r.items.truncate(len);
            r.error = error.map(str::to_owned);
            app.debug.state.step_targets = Some(Arc::new(r.clone()));
            app.debug_prompt(PICKER, String::new(), Prompt::StepTargets(93, at, 5));
            let rows = app.ui.choices.get_untracked();
            assert!(rows.len() == 1 && rows[0].label.contains(expected));
            assert!(matches!(rows[0].action, Action::DebugStepNotice));
            assert!(app.act(click.clone()).is_err());
        }
        for change in 0..6 {
            pause(&mut app);
            app.debug.state.step_targets = Some(Arc::new(reply(at)));
            app.debug_prompt(PICKER, String::new(), Prompt::StepTargets(93, at, 5));
            match change {
                0 => app.debug.state.motion_pending = true,
                1 => app.debug.serial += 1,
                2 => app.debug.state.stop_id += 1,
                3 => app.debug.state.thread = Some(9),
                4 => app.debug.state.frame = Some(1),
                _ => app.debug.state.supports_step_targets = false,
            }
            app.step_target_choices();
            assert!(app.ui.palette.get_untracked().is_empty());
            assert!(app.act(click.clone()).is_err());
        }
        assert!(app.cmd(PICKER).unwrap_err().contains("support"));
    }
}
