//! Resolve watch actions again at dispatch. A tree mutation can move an
//! unchanged child, and siblings are allowed to have the same display name.
use super::*;
use dap::{PausedAt, ValueTarget, VariableAction, WatchChild, WatchNode};

#[derive(Clone, Copy)]
pub(super) struct Target {
    pub(super) session: u64,
    pub(super) at: Option<PausedAt>,
    pub(super) version: u64,
    pub(super) root: usize,
    pub(super) key: u64,
}

struct Row<'a> {
    root: usize,
    watch: &'a Watch,
    child: Option<&'a WatchChild>,
}

impl<'a> Row<'a> {
    fn node(&self) -> &'a WatchNode {
        self.child.map_or(&self.watch.node, |c| &c.node)
    }
    fn expression(&self) -> Option<&'a str> {
        match self.child {
            Some(c) => c.evaluate_name(),
            None => Some(&self.watch.expression),
        }
    }
    fn target(&self, version: u64) -> ValueTarget {
        match self.child {
            Some(c) => ValueTarget::WatchChild {
                version,
                key: c.node.key,
            },
            None => ValueTarget::Watch {
                version,
                id: self.watch.id.clone(),
                expression: self.watch.expression.clone(),
            },
        }
    }

    fn label(&self, s: &dap::Snapshot, op: &str) -> Option<&'static str> {
        let node = self.node();
        let paused = s.paused_at().is_some_and(|at| at.frame.is_some());
        let inspect = paused
            && self.watch.value.is_some()
            && !self.watch.error
            && !s.value_pending()
            && !s.motion_pending
            && s.run_target.is_none();
        let child = self.child.is_some();
        let more_room = s.watches.len() < MAX_WATCHES;
        let can_pin =
            || more_room && child && self.expression().is_some_and(dap::WatchEntry::valid_name);
        Some(match op {
            "menu" => "Watch Row Actions",
            "set"
                if paused
                    && selected(s).is_some()
                    && self.child.map_or_else(
                        || s.can_set_value(&self.target(s.watch_version)),
                        |c| s.watch_child_writable(c),
                    ) =>
            {
                "Set Value"
            }
            "copyValue"
                if paused
                    && node.key != 0
                    && !node.lazy
                    && !node.loading
                    && self.child.map_or_else(
                        || self.watch.value.is_some() && !self.watch.error,
                        |c| {
                            c.evaluate_name().is_some()
                                || c.original_value().is_some_and(|v| !v.contains('\0'))
                        },
                    ) =>
            {
                "Copy Value"
            }
            "path" if self.expression().is_some() => "Copy Expression",
            "pin" if can_pin() => "Add to Watch",
            "memory" if inspect && s.supports_memory && node.inspectable(true) => "View Memory",
            "data" if inspect && s.supports_data && node.inspectable(false) => {
                "Add Data Breakpoint"
            }
            "rename" if !child => "Rename Expression",
            "up" if !child && self.root > 0 => "Move Up",
            "down" if !child && self.root + 1 < s.watches.len() => "Move Down",
            "remove" if !child => "Remove Expression",
            "add" if more_room => "Add Expression",
            "copyAll" if !s.watches.iter().any(|w| w.text.truncated) => "Copy All Watch Values",
            "reveal" => "Reveal in Watch",
            _ if paused && tree_op(op).is_some_and(|a| node.allows(a)) => match op {
                "toggle" if node.expanded => "Collapse",
                "toggle" => "Expand",
                "more" => "Load More",
                "retry" => "Retry",
                _ => "Evaluate Lazy Value",
            },
            _ => return None,
        })
    }
}

fn tree_op(op: &str) -> Option<VariableAction> {
    Some(match op {
        "toggle" => VariableAction::Toggle,
        "evaluate" => VariableAction::Evaluate,
        "retry" => VariableAction::Retry,
        "more" => VariableAction::More,
        _ => return None,
    })
}

pub(super) fn offered(
    s: &dap::Snapshot,
    root: usize,
    w: &Watch,
    c: Option<&WatchChild>,
    op: &str,
) -> bool {
    if matches!(op, "pin" | "path" | "set") && c.is_none() {
        return false;
    }
    Row {
        root,
        watch: w,
        child: c,
    }
    .label(s, op)
    .is_some()
}

impl Target {
    fn resolve(self, app: &App) -> Option<Row<'_>> {
        let s = &app.debug.state;
        if !app.current_watch_list(self.session, self.version)
            || s.paused_at() != self.at
            || app.debug.stopping
            || s.value_pending()
            || s.motion_pending
            || s.run_target.is_some()
            || self.at.is_some_and(|at| !app.same_pause(self.session, at))
        {
            return None;
        }
        let w = s.watches.get(self.root)?;
        let child = if w.node.key == self.key {
            None
        } else {
            if self.key == 0 || self.at?.frame.is_none() {
                return None;
            }
            Some(w.children.iter().find(|c| c.node.key == self.key)?)
        };
        Some(Row {
            root: self.root,
            watch: w,
            child,
        })
    }
}

impl App {
    pub(in crate::app) fn watch_menu(
        &mut self,
        session: u64,
        at: Option<PausedAt>,
        version: u64,
        root: usize,
        key: u64,
    ) -> Result<(), String> {
        let target = Target {
            session,
            at,
            version,
            root,
            key,
        };
        target.resolve(self).ok_or(STALE)?;
        self.debug.value_token += 1;
        let dialog = Dialog {
            return_to_watch: self.watch_dialog_origin(),
            session,
            version,
            token: self.debug.value_token,
            op: "menu",
            edit_id: None,
            search: None,
            menu: Some(target),
        };
        self.debug_prompt(MENU, String::new(), Prompt::Watches(dialog));
        Ok(())
    }

    pub(super) fn watch_menu_choices(&mut self) {
        let Some(Prompt::Watches(Dialog {
            token,
            menu: Some(target),
            ..
        })) = &self.debug.prompt
        else {
            self.dismiss_watch_prompt();
            return;
        };
        let Some(entry) = target.resolve(self) else {
            self.dismiss_watch_prompt();
            return;
        };
        let mut items = vec![];
        let labels = crate::ui::Ui::watch_labels(&self.debug.state.watches);
        let root_label = &labels[entry.root];
        let filter = self.ui.filter.get_untracked().to_lowercase();
        for op in [
            "evaluate",
            "retry",
            "toggle",
            "more",
            "set",
            "copyValue",
            "path",
            "pin",
            "memory",
            "data",
            "reveal",
            "rename",
            "up",
            "down",
            "add",
            "copyAll",
            "remove",
        ] {
            let Some(label) = entry.label(&self.debug.state, op) else {
                continue;
            };
            if !filter
                .split_whitespace()
                .all(|q| label.to_lowercase().contains(q))
            {
                continue;
            }
            let detail = match op {
                "retry" => entry.node().error.clone(),
                "add" | "copyAll" => "Watch".to_owned(),
                _ => match entry.child {
                    None => root_label.clone(),
                    Some(c) => {
                        let text = c.evaluate_name().unwrap_or(&c.name);
                        if *root_label == entry.watch.expression {
                            text.to_owned()
                        } else {
                            format!("{root_label} › {text}")
                        }
                    }
                },
            };
            let detail: String = detail.chars().take(256).collect();
            items.push(row(
                label.into(),
                &detail.replace(char::is_control, " "),
                Action::WatchCommand(*token, op),
            ));
        }
        if items.is_empty() {
            items.push(row(
                "No matching actions".into(),
                "Esc to close",
                Action::DebugStepNotice,
            ));
        }
        self.choice = self.choice.min(items.len() - 1);
        items[self.choice].active = !matches!(items[self.choice].action, Action::DebugStepNotice);
        set(self.ui.choices, items);
        self.reveal_choice();
    }

    pub(in crate::app) fn watch_menu_command(
        &mut self,
        token: u64,
        op: &'static str,
    ) -> Result<(), String> {
        let Some(Prompt::Watches(Dialog {
            token: current,
            menu: Some(target),
            ..
        })) = &self.debug.prompt
        else {
            return Err(STALE.into());
        };
        if self.ui.palette.get_untracked() != MENU
            || token != *current
            || !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|i| i.action == Action::WatchCommand(token, op))
            })
        {
            return Err(STALE.into());
        }
        self.apply_watch_op(*target, op)
    }

    pub(super) fn apply_watch_op(
        &mut self,
        target: Target,
        op: &'static str,
    ) -> Result<(), String> {
        let entry = target.resolve(self).ok_or(STALE)?;
        let s = &self.debug.state;
        entry.label(s, op).ok_or(STALE)?;
        let Target {
            session,
            at,
            version,
            root,
            key,
        } = target;
        let child = entry
            .child
            .and_then(|_| entry.watch.children.iter().position(|c| c.node.key == key));
        if let Some(action) = tree_op(op) {
            self.watch_tree(
                session,
                at.ok_or(STALE)?,
                version,
                entry.node().target,
                key,
                action,
            )?;
        } else {
            match op {
                "menu" => return self.watch_menu(session, at, version, root, key),
                "set" => {
                    return self.edit_debug_value(session, at.ok_or(STALE)?, entry.target(version));
                }
                "memory" | "data" => {
                    // Scalar watches have no expansion target. Inspection binds
                    // to this exact value's key, including for unnamed children.
                    let command = if op == "memory" {
                        "debugMemory"
                    } else {
                        "debugDataBreak"
                    };
                    self.dismiss_watch_prompt();
                    self.inspect_command(&format!("{command}:{key}"))?;
                    return Ok(());
                }
                "copyValue" => {
                    self.request_value_copy(session, at.ok_or(STALE)?, Some(version), key)?;
                    self.dismiss_watch_prompt();
                    return Ok(());
                }
                "path" => {
                    let text = entry.expression().ok_or(STALE)?.to_owned();
                    self.debug.variable_copy = None;
                    variables::write_clipboard(text)?;
                    self.dismiss_watch_prompt();
                    self.status("Watch expression copied");
                    return Ok(());
                }
                "pin" => {
                    let mut list = s.watches.clone();
                    list.push(Watch::new(entry.expression().ok_or(STALE)?.to_owned()));
                    let index = list.len() - 1;
                    self.set_watches(list)?;
                    self.panel = "debugging";
                    self.ui.debug.show_watches();
                    self.layout();
                    self.ui.debug.reveal_watch(&self.scope, index, None);
                    self.status("Watch added");
                    return Ok(());
                }
                "reveal" => {}
                _ => {
                    let id = if matches!(op, "add" | "copyAll") {
                        String::new()
                    } else {
                        entry.watch.id.clone()
                    };
                    return self.watch_action(session, version, id, op);
                }
            }
        }
        self.dismiss_watch_prompt();
        self.panel = "debugging";
        self.ui.debug.show_watches();
        self.layout();
        self.ui.debug.reveal_watch(&self.scope, root, child);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn command(text: &str) -> Action {
        Action::Cmd(text.into())
    }
    fn setup(app: &mut App) {
        let mut w = Watch::new("orders".into());
        w.value = Some("Orders".into());
        w.node = WatchNode {
            key: 1,
            target: 3,
            expanded: true,
            loaded: 210,
            ..Default::default()
        };
        for i in 0..210 {
            w.children.push(WatchChild {
                name: "field".into(),
                value: i.to_string(),
                depth: 1,
                expression: Some(format!("orders[{i}].price").into()),
                node: WatchNode {
                    key: i + 10,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        app.debug.serial = 5;
        app.debug.state = dap::Snapshot {
            session_id: 5,
            phase: Phase::Paused,
            thread: Some(3),
            frame: Some(42),
            frames: vec![dap::Frame {
                id: 42,
                ..Default::default()
            }],
            watches: vec![w],
            watch_version: 7,
            supports_set_expression: true,
            ..Default::default()
        };
        app.debug_sidebar();
    }

    #[test]
    fn scalar_watch_inspection_uses_capabilities_and_the_value_key() {
        let mut s = dap::Snapshot {
            phase: Phase::Paused,
            thread: Some(1),
            frame: Some(0),
            supports_memory: true,
            supports_data: true,
            watches: vec![Watch {
                id: "orders-id".into(),
                expression: "orders".into(),
                value: Some("42".into()),
                node: WatchNode {
                    key: 30,
                    has_memory: true,
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let label = |state: &dap::Snapshot, op: &str| {
            Row {
                root: 0,
                watch: &state.watches[0],
                child: None,
            }
            .label(state, op)
        };
        assert_eq!(label(&s, "memory"), Some("View Memory"));
        assert_eq!(label(&s, "data"), None);
        s.supports_memory = false;
        assert_eq!(label(&s, "memory"), None);
        s.watches[0].node.has_data = true;
        assert_eq!(label(&s, "data"), Some("Add Data Breakpoint"));
        s.supports_data = false;
        assert_eq!(label(&s, "data"), None);
        s.supports_data = true;
        s.supports_memory = true;
        for change in [
            (|s: &mut dap::Snapshot| s.phase = Phase::Running) as fn(&mut dap::Snapshot),
            |s| s.frame = None,
            |s| s.motion_pending = true,
            |s| s.watches[0].value = None,
            |s| s.watches[0].error = true,
            |s| s.watches[0].node.key = 0,
            |s| s.watches[0].node.loading = true,
            |s| s.watches[0].node.lazy = true,
        ] {
            let mut inactive = s.clone();
            change(&mut inactive);
            assert_eq!(label(&inactive, "memory"), None);
            assert_eq!(label(&inactive, "data"), None);
        }
    }

    #[test]
    fn child_inspection_menu_rechecks_the_node_before_switching_dialogs() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        setup(&mut app);
        let s = &mut app.debug.state;
        let at = s.paused_at();
        s.supports_data = true;
        s.supports_memory = true;
        let child = &mut s.watches[0].children[173];
        child.expression = None;
        child.node.has_data = true;
        child.node.has_memory = true;
        assert_eq!(child.node.target, 0);
        app.act(Action::WatchMenu(5, at, 7, 0, 183)).unwrap();
        let choices = app.ui.choices.get_untracked();
        let action = |label| {
            choices
                .iter()
                .find(|i| i.label == label)
                .unwrap()
                .action
                .clone()
        };
        let memory = action("View Memory");
        let data = action("Add Data Breakpoint");
        app.debug.state.supports_memory = false;
        assert!(app.act(memory).is_err());
        app.debug.state.watches[0].children[173].node.key = 999;
        assert!(app.act(data).is_err());
        assert_ne!(app.ui.palette.get_untracked(), "debugDataAccess");
        app.debug.state.watches[0].error = true;
        let state = &app.debug.state;
        let w = &state.watches[0];
        assert!(!offered(state, 0, w, Some(&w.children[173]), "data"));
    }

    #[test]
    fn keyboard_menu_finds_full_expression_and_accepts_repeated_pin_with_a_fresh_action() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(1024, 750, 1.).unwrap();
        let mut app = create(&window, temp.path());
        setup(&mut app);
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        app.act(command("debugWatchActions")).unwrap();
        app.act(Action::Filter("orders[173].PRICE".into())).unwrap();
        assert_eq!(app.ui.choices.get_untracked().len(), 1);
        app.act(command("choose")).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), MENU);
        app.act(Action::Filter("add to watch".into())).unwrap();
        let pin = app.ui.choices.get_untracked()[0].action.clone();
        app.act(command("choose")).unwrap();
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        assert_eq!(app.saved_watches(), ["orders", "orders[173].price"]);
        let at = app.debug.state.paused_at();
        app.act(Action::WatchMenu(5, at, 8, 0, 183)).unwrap();
        assert!(app.act(pin).is_err());
        let repeat = app
            .ui
            .choices
            .get_untracked()
            .iter()
            .find(|i| i.label == "Add to Watch")
            .unwrap()
            .action
            .clone();
        app.act(repeat).unwrap();
        assert_eq!(
            app.saved_watches(),
            ["orders", "orders[173].price", "orders[173].price"]
        );
        assert_ne!(app.debug.state.watches[1].id, app.debug.state.watches[2].id);
        app.act(Action::WatchMenu(5, at, 9, 0, 183)).unwrap();
        app.debug.state.watches[0].children[173].node.key = 999;
        app.watch_choices();
        assert!(app.ui.palette.get_untracked().is_empty());
    }

    #[test]
    fn writable_pages_and_watch_picker_use_complete_values_and_clear_truncated_drafts() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        setup(&mut app);
        let c = &mut app.debug.state.watches[0].children[173];
        c.text.full = Some("x".repeat(1030).into());
        app.act(command("debugSetValue")).unwrap();
        let page = app
            .ui
            .choices
            .get_untracked()
            .last()
            .unwrap()
            .action
            .clone();
        app.act(page.clone()).unwrap();
        assert_eq!(app.ui.choices.get_untracked()[0].label, "field = 99");
        app.act(Action::Filter("orders[173]".into())).unwrap();
        assert!(app.act(page).is_err());
        app.act(command("choose")).unwrap();
        assert_eq!(app.ui.filter.get_untracked(), "x".repeat(1030));
        app.debug.state.watches[0].children[173].text.truncated = true;
        app.act(command("debugEditWatchChild")).unwrap();
        app.act(Action::Filter("orders[173]".into())).unwrap();
        app.act(command("choose")).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "debugValue");
        assert!(app.ui.filter.get_untracked().is_empty());
        app.debug.state.watches[0].text.truncated = true;
        assert!(app.debug_watches_text().is_err());
    }

    #[test]
    fn menu_and_pickers_address_one_duplicate_without_changing_the_expression_text() {
        let dir = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, dir.path());
        let first = dap::WatchEntry::new("总数 + 1".into());
        let second = dap::WatchEntry::new(first.name.clone());
        app.restore_watches(vec![first.clone(), second.clone()]);
        app.debug.state.watches[0].value = Some("10".into());
        app.debug.state.watches[1].value = Some("20".into());
        assert_eq!(
            app.debug_watches_text().unwrap(),
            "总数 + 1: 10\n总数 + 1: 20"
        );

        app.act(command("debugWatchActions")).unwrap();
        app.act(Action::Filter("总数 #2".into())).unwrap();
        let choices = app.ui.choices.get_untracked();
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].label, "#2 · 总数 + 1 = 20");
        app.act(command("choose")).unwrap();
        let pick = |app: &App, label: &str| {
            let rows = app.ui.choices.get_untracked();
            let choice = rows.iter().find(|row| row.label == label).unwrap();
            assert_eq!(choice.detail, "#2 · 总数 + 1");
            choice.action.clone()
        };
        let stale = pick(&app, "Remove Expression");
        app.act(pick(&app, "Move Up")).unwrap();
        assert_eq!(app.saved_watch_entries(), [second.clone(), first.clone()]);
        assert_eq!(
            app.debug_watches_text().unwrap(),
            "总数 + 1: 20\n总数 + 1: 10"
        );
        assert!(app.act(stale).is_err());

        app.act(command("debugRenameWatch")).unwrap();
        app.act(Action::Filter("#1".into())).unwrap();
        app.act(command("choose")).unwrap();
        assert_eq!(app.ui.filter.get_untracked(), second.name);
        app.act(Action::Filter("renamed".into())).unwrap();
        app.act(command("choose")).unwrap();
        assert_eq!(app.debug.state.watches[0].id, second.id);
        assert_eq!(app.saved_watches(), ["renamed", "总数 + 1"]);
        assert_eq!(app.debug_watches_text().unwrap(), "renamed: \n总数 + 1: 10");
    }

    #[test]
    fn offline_root_allows_list_operations_but_cannot_edit_or_copy_a_runtime_value() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        app.restore_watches(vec![
            dap::WatchEntry::new("a".into()),
            dap::WatchEntry::new("b".into()),
        ]);
        let s = &app.debug.state;
        app.act(Action::WatchMenu(s.session_id, None, s.watch_version, 0, 0))
            .unwrap();
        let items = app.ui.choices.get_untracked();
        assert!(
            !items
                .iter()
                .any(|i| matches!(i.label.as_str(), "Set Value" | "Copy Value" | "Move Up"))
        );
        app.act(
            items
                .iter()
                .find(|i| i.label == "Move Down")
                .unwrap()
                .action
                .clone(),
        )
        .unwrap();
        assert_eq!(app.saved_watches(), ["b", "a"]);
    }
}
