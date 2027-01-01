//! Keep edits anchored to their paused frame and opaque row, even if another
//! row with the same display name appears while the picker is open.
use super::*;
use dap::{PausedAt, ValueTarget};

const PICK: &str = "debugSetValue";
const EDIT: &str = "debugValue";
const EXPIRED: &str = "Debug frame or value changed. Reopen Set Value.";
const PAGE: usize = 100;

pub(super) struct Picker {
    session: u64,
    at: PausedAt,
    token: u64,
    start: usize,
    query: String,
}

pub(super) struct Draft {
    session: u64,
    at: PausedAt,
    target: ValueTarget,
    name: String,
    original: String,
    token: u64,
    pending: bool,
    error: String,
}

fn one_line(s: &str) -> String {
    s.replace(char::is_control, " ")
}

fn target_value<'a>(s: &'a dap::Snapshot, target: &ValueTarget) -> Option<(&'a str, &'a str)> {
    match target {
        ValueTarget::WatchChild { version, key } => {
            let c = s.watch_child(*version, *key)?;
            Some((c.evaluate_name()?, c.original_value().unwrap_or_default()))
        }
        ValueTarget::Variable(id) => s
            .variables
            .iter()
            .find(|v| v.target == *id)
            .map(|v| (v.name.as_str(), v.original_value().unwrap_or_default())),
        ValueTarget::Watch {
            version,
            id,
            expression,
        } if *version == s.watch_version => s
            .watches
            .iter()
            .find(|w| w.id == *id && w.expression == *expression)
            .filter(|w| w.value.is_some())
            .map(|w| {
                (
                    w.expression.as_str(),
                    w.original_value().unwrap_or_default(),
                )
            }),
        _ => None,
    }
}

fn target_rows(s: &dap::Snapshot, picker: &mut Picker) -> Vec<Item> {
    let at = picker.at;
    let query = picker.query.trim().to_lowercase();
    let mut rows = vec![];
    let mut count = 0;
    let mut push = |target, name: &str, value: &str, scope: &str| {
        if count > picker.start + PAGE {
            return;
        }
        if !name.to_lowercase().contains(&query) && !scope.to_lowercase().contains(&query) {
            return;
        }
        count += 1;
        if count <= picker.start || count > picker.start + PAGE {
            return;
        }
        rows.push(Item {
            label: format!("{} = {}", one_line(name), one_line(value)),
            detail: one_line(&scope.chars().take(512).collect::<String>()),
            icon: "debug".into(),
            action: Action::EditDebugValue(s.session_id, at, target),
            depth: 0,
            active: false,
        });
    };
    let mut path = vec![];
    for row in &s.variables {
        path.truncate(row.depth);
        if s.variable_writable(row) {
            push(
                ValueTarget::Variable(row.target),
                &row.name,
                &row.value,
                &path.join(" › "),
            );
        }
        path.push(row.name.as_str());
    }
    let labels = crate::ui::Ui::watch_labels(&s.watches);
    for (w, label) in s.watches.iter().zip(&labels) {
        let target = ValueTarget::Watch {
            version: s.watch_version,
            id: w.id.clone(),
            expression: w.expression.clone(),
        };
        if s.can_set_value(&target)
            && let Some(value) = &w.value
        {
            push(target, label, value, "Watch");
        }
        path.clear();
        path.push(label.as_str());
        for child in &w.children {
            path.truncate(child.depth);
            if s.watch_child_writable(child) {
                let scope = format!(
                    "Watch › {} · {}",
                    path.join(" › "),
                    child.evaluate_name().unwrap_or_default()
                );
                push(
                    ValueTarget::WatchChild {
                        version: s.watch_version,
                        key: child.node.key,
                    },
                    &child.name,
                    &child.value,
                    &scope,
                );
            }
            path.push(child.name.as_str());
        }
    }
    if picker.start > 0 && rows.is_empty() {
        picker.start = 0;
        return target_rows(s, picker);
    }
    let page = |label: &str, start| Item {
        label: label.into(),
        action: Action::DebugValuePage(picker.token, picker.query.clone(), start),
        icon: "debug".into(),
        detail: String::new(),
        active: false,
        depth: 0,
    };
    if count > picker.start + PAGE {
        rows.push(page("Next writable values", picker.start + PAGE));
    }
    if picker.start > 0 {
        rows.push(page(
            "Previous writable values",
            picker.start.saturating_sub(PAGE),
        ));
    }
    rows
}

impl App {
    pub(super) fn same_pause(&self, session: u64, at: PausedAt) -> bool {
        let s = &self.debug.state;
        self.debug.serial == session
            && s.session_id == session
            && s.paused_at() == Some(at)
            && !s.motion_pending
            && !self.debug.stopping
            && s.run_target.is_none()
    }

    pub(super) fn pick_debug_value(&mut self) -> Result<(), String> {
        let s = &self.debug.state;
        let at = s.paused_at().ok_or("Pause the program first")?;
        if !self.same_pause(s.session_id, at) || selected(s).is_none() || s.value_pending() {
            return Err("Select a paused stack frame and wait for pending changes".into());
        }
        if !s.supports_set_expression && !s.supports_set_variable {
            return Err("This adapter cannot set values".into());
        }
        self.debug.value_token += 1;
        self.debug_prompt(
            PICK,
            String::new(),
            Prompt::ValueTargets(Picker {
                session: s.session_id,
                at,
                token: self.debug.value_token,
                start: 0,
                query: String::new(),
            }),
        );
        Ok(())
    }

    pub(in crate::app) fn assignment_page(
        &mut self,
        token: u64,
        query: String,
        start: usize,
    ) -> Result<(), String> {
        let Some(Prompt::ValueTargets(p)) = &self.debug.prompt else {
            return Err(EXPIRED.into());
        };
        if self.ui.palette.get_untracked() != PICK
            || token != p.token
            || query != p.query
            || query != self.ui.filter.get_untracked()
            || !self.same_pause(p.session, p.at)
            || self.debug.state.value_pending()
            || !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|i| i.action == Action::DebugValuePage(token, query.clone(), start))
            })
        {
            return Err(EXPIRED.into());
        }
        let Some(Prompt::ValueTargets(p)) = &mut self.debug.prompt else {
            unreachable!()
        };
        p.start = start;
        self.choice = 0;
        self.assignment_choices();
        Ok(())
    }

    pub(in crate::app) fn edit_debug_value(
        &mut self,
        session: u64,
        at: PausedAt,
        target: ValueTarget,
    ) -> Result<(), String> {
        let s = &self.debug.state;
        if !self.same_pause(session, at)
            || selected(s).is_none()
            || !s.can_set_value(&target)
            || (self.ui.palette.get_untracked() == EDIT
                && matches!(&self.debug.prompt, Some(Prompt::Assign(d)) if d.pending))
        {
            return Err("Value is read-only, busy or no longer available".into());
        }
        let (name, value) = target_value(s, &target).ok_or(EXPIRED)?;
        self.debug.value_token += 1;
        let draft = Draft {
            session,
            at,
            target,
            name: one_line(name),
            original: value.to_owned(),
            token: self.debug.value_token,
            pending: false,
            error: String::new(),
        };
        // Never submit an automatic transformation of a multiline value.
        let initial = if value.len() > 4096 || value.contains(['\n', '\r', '\0']) {
            String::new()
        } else {
            value.to_owned()
        };
        self.debug_prompt(EDIT, initial, Prompt::Assign(draft));
        Ok(())
    }

    pub(in crate::app) fn dismiss_assignment(&mut self) {
        if !matches!(self.ui.palette.get_untracked().as_str(), EDIT | PICK) {
            return;
        }
        self.debug.prompt = None;
        set(self.ui.palette, String::new());
        set(self.ui.filter, String::new());
        set(self.ui.choices, vec![]);
        if self.focus == Focus::Palette {
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
        }
    }

    pub(in crate::app) fn submit_debug_value(&mut self, token: u64) -> Result<(), String> {
        let Some(Prompt::Assign(d)) = &self.debug.prompt else {
            return Err(EXPIRED.into());
        };
        if self.ui.palette.get_untracked() != EDIT || d.token != token || d.pending {
            return Err(EXPIRED.into());
        }
        let s = &self.debug.state;
        if !self.same_pause(d.session, d.at)
            || selected(s).is_none()
            || !s.can_set_value(&d.target)
            || target_value(s, &d.target).is_none_or(|(_, value)| value != d.original)
        {
            self.dismiss_assignment();
            return Err(EXPIRED.into());
        }
        let input = self.ui.filter.get_untracked();
        if input.trim().is_empty() || input.len() > 4096 || input.contains(['\r', '\n', '\0']) {
            let message = "Enter a non-empty value on one line, up to 4096 bytes";
            if let Some(Prompt::Assign(d)) = &mut self.debug.prompt {
                d.error = message.into();
            }
            self.assignment_choices();
            return Err(message.into());
        }
        if input == d.original && matches!(d.target, ValueTarget::Variable(_)) {
            self.dismiss_assignment();
            return Ok(());
        }
        self.debug_control(Control::SetValue {
            at: d.at,
            token,
            target: d.target.clone(),
            value: input,
        })?;
        if let Some(Prompt::Assign(d)) = &mut self.debug.prompt {
            d.pending = true;
            d.error.clear();
        }
        self.assignment_choices();
        Ok(())
    }

    pub(super) fn assignment_choices(&mut self) -> bool {
        let mode = self.ui.palette.get_untracked();
        if !matches!(mode.as_str(), PICK | EDIT) {
            return false;
        }
        if !self.refresh_assignment(&mode) {
            self.dismiss_assignment();
        }
        true
    }

    fn refresh_assignment(&mut self, mode: &str) -> bool {
        let s = &self.debug.state;
        let (session, at) = match &self.debug.prompt {
            Some(Prompt::ValueTargets(p)) if mode == PICK => (p.session, p.at),
            Some(Prompt::Assign(d)) if mode == EDIT => (d.session, d.at),
            _ => return false,
        };
        if !self.same_pause(session, at) || selected(s).is_none() {
            return false;
        }
        let mut rows = vec![];
        if let Some(Prompt::Assign(d)) = &mut self.debug.prompt {
            if d.pending
                && let Some(write) = &s.value_write
                && write.at == at
                && write.token == d.token
                && write.target == d.target
                && let Some(result) = &write.result
            {
                match result {
                    Ok(()) => {
                        self.status("Value updated");
                        return false;
                    }
                    Err(e) => {
                        self.debug.value_token += 1;
                        d.token = self.debug.value_token;
                        d.pending = false;
                        d.error = one_line(e);
                    }
                }
            }
            if target_value(s, &d.target).is_none_or(|(_, value)| value != d.original)
                || (!d.pending && !s.can_set_value(&d.target))
            {
                return false;
            }
            let (label, action) = if d.pending {
                (format!("Setting {}…", d.name), Action::DebugStepNotice)
            } else {
                (format!("Set {}", d.name), Action::SubmitDebugValue(d.token))
            };
            rows.push(Item {
                label,
                detail: format!("Frame {}", at.frame.unwrap()),
                icon: "debug".into(),
                action,
                depth: 0,
                active: !d.pending,
            });
            if !d.error.is_empty() {
                rows.push(notice(&d.error, "Edit and retry"));
            }
            self.choice = 0;
        } else {
            if s.value_pending() {
                return false;
            }
            let query = self.ui.filter.get_untracked();
            let Some(Prompt::ValueTargets(p)) = &mut self.debug.prompt else {
                return false;
            };
            if p.query != query {
                p.start = 0;
                p.query = query.clone();
                self.choice = 0;
            }
            rows = target_rows(s, p);
            self.choice = self.choice.min(rows.len().saturating_sub(1));
            if let Some(row) = rows.get_mut(self.choice) {
                row.active = true;
            } else {
                rows.push(notice(
                    if query.is_empty() {
                        "No writable values in this frame"
                    } else {
                        "No matching values"
                    },
                    "Esc to close",
                ));
            }
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }
}

fn notice(label: &str, detail: &str) -> Item {
    Item {
        label: label.into(),
        detail: detail.into(),
        icon: "info".into(),
        action: Action::DebugStepNotice,
        depth: 0,
        active: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stopped(app: &mut App) -> PausedAt {
        app.debug.serial = 6;
        app.debug.state = dap::Snapshot {
            phase: Phase::Paused,
            thread: Some(2),
            frame: Some(0),
            session_id: 6,
            frames: vec![dap::Frame {
                source_name: "generated.rs".into(),
                name: "f".into(),
                line: 24,
                ..Default::default()
            }],
            supports_set_expression: true,
            supports_set_variable: true,
            variables: vec![
                dap::Variable {
                    name: "Locals".into(),
                    ..Default::default()
                },
                dap::Variable {
                    target: 11,
                    depth: 1,
                    name: "x".into(),
                    value: "1".into(),
                    has_parent: true,
                    ..Default::default()
                },
                dap::Variable {
                    target: 12,
                    depth: 1,
                    name: "obj".into(),
                    read_only: true,
                    has_parent: true,
                    ..Default::default()
                },
                dap::Variable {
                    target: 13,
                    depth: 2,
                    name: "x".into(),
                    value: "3".into(),
                    has_evaluate_name: true,
                    ..Default::default()
                },
            ],
            watch_version: 1,
            watches: vec![Watch {
                id: "watch-x".into(),
                expression: "x".into(),
                value: Some("1".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        app.debug.state.paused_at().unwrap()
    }

    #[test]
    fn mounted_set_value_keyboard_path_and_delayed_click() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1024, 750, 1.).unwrap();
        let mut app = create(&win, root.path());
        let at = stopped(&mut app);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        assert_eq!(app.debug_stack_text(6, at).unwrap(), "f (generated.rs:24)");
        let cmd = |name: &str| Action::Cmd(name.to_owned());
        app.act(cmd("commands")).unwrap();
        app.act(Action::Filter("Set Variable or Watch".into()))
            .unwrap();
        app.act(cmd("choose")).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), PICK);
        assert_eq!(app.ui.choices.get_untracked().len(), 3);
        app.act(Action::Filter("OBJ".into())).unwrap();
        let rows = app.ui.choices.get_untracked();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].action == Action::EditDebugValue(6, at, ValueTarget::Variable(13)));
        app.act(cmd("choose")).unwrap();
        assert_eq!(app.ui.filter.get_untracked(), "3");
        let stale = app.ui.choices.get_untracked()[0].action.clone();
        app.act(cmd("dismiss")).unwrap();
        app.act(cmd(PICK)).unwrap();
        app.act(Action::Filter("Watch".into())).unwrap();
        app.act(cmd("choose")).unwrap();
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert!(app.act(stale).is_err());
        assert_eq!(app.ui.palette.get_untracked(), EDIT);
        assert_eq!(app.ui.filter.get_untracked(), "1");
        app.set_watches(vec![]).unwrap();
        assert!(app.ui.palette.get_untracked().is_empty());
    }

    #[test]
    fn queued_snapshots_do_not_complete_a_different_request_or_revive_dismissed_prompt() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, root.path());
        let at = stopped(&mut app);
        let target = ValueTarget::Variable(11);
        app.edit_debug_value(6, at, target.clone()).unwrap();
        app.act(Action::Filter("test".into())).unwrap();
        let Some(Prompt::Assign(d)) = &mut app.debug.prompt else {
            panic!()
        };
        d.pending = true;
        let token = d.token;
        app.debug.state.value_write = Some(dap::ValueWrite {
            at,
            target,
            token: token - 1,
            result: Some(Ok(())),
        });
        app.assignment_choices();
        assert_eq!(app.ui.palette.get_untracked(), EDIT);
        app.act(Action::Cmd("choose".into())).unwrap();
        app.debug.state.value_write.as_mut().unwrap().token = token;
        app.debug.state.value_write.as_mut().unwrap().result = Some(Err("invalid\nnumber".into()));
        app.assignment_choices();
        assert_eq!(app.ui.filter.get_untracked(), "test");
        assert_eq!(app.ui.choices.get_untracked()[1].label, "invalid number");
        assert!(app.act(Action::SubmitDebugValue(token)).is_err());
        app.act(Action::Cmd("dismiss".into())).unwrap();
        app.debug.state.value_write.as_mut().unwrap().result = Some(Ok(()));
        assert!(!app.assignment_choices());
        assert!(app.ui.palette.get_untracked().is_empty());
    }
}
