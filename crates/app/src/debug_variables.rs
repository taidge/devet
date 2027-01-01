//! Never address a variable by its list offset. A sibling's asynchronous
//! expansion can move every later row without changing the paused frame.
use super::*;
use dap::{PausedAt, ValueTarget, Variable, VariableAction};

const PICK: &str = "debugVariablesPick";
const MENU: &str = "debugVariableMenu";
const PAGE: usize = 100;
const STALE: &str = "Variables changed. Select the row again.";

pub(super) struct Dialog {
    session: u64,
    at: PausedAt,
    op: &'static str,
    menu_key: Option<u64>,
    query: String,
    start: usize,
}

pub(super) struct CopyRequest {
    watch_version: Option<u64>,
    session: u64,
    at: PausedAt,
    key: u64,
    token: u64,
    navigation: u64,
}

fn clean(s: &str) -> String {
    s.replace(char::is_control, " ")
}

fn item(label: String, detail: String, action: Action) -> Item {
    Item {
        label,
        detail,
        action,
        icon: "debug".into(),
        depth: 0,
        active: false,
    }
}

fn expression(v: &Variable) -> Option<&str> {
    v.tree
        .expression
        .as_deref()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
}

fn operation(s: &dap::Snapshot, v: &Variable, op: &'static str) -> Option<&'static str> {
    if v.tree.key == 0 {
        return None;
    }
    match op {
        "menu" => Some("Variable Actions"),
        "reveal" => Some("Reveal in Variables"),
        "toggle" if v.allows(VariableAction::Toggle) => {
            Some(if v.expanded { "Collapse" } else { "Expand" })
        }
        "evaluate" if v.allows(VariableAction::Evaluate) => Some("Evaluate Lazy Variable"),
        "more" if v.allows(VariableAction::More) => Some("Load More Variables"),
        "retry" if v.allows(VariableAction::Retry) => Some("Retry Loading Variables"),
        "set" if s.variable_writable(v) => Some("Set Value"),
        "copy" if !v.tree.lazy && v.target != 0 => Some("Copy Value"),
        "path" if expression(v).is_some() => Some("Copy Expression"),
        "watch" if expression(v).is_some() => Some("Add to Watch"),
        "memory" if s.supports_memory && v.inspectable(true) => Some("View Memory"),
        "data" if s.supports_data && v.inspectable(false) => Some("Add Data Breakpoint"),
        _ => None,
    }
}

fn menu_rows(s: &dap::Snapshot, d: &Dialog, key: u64) -> Option<Vec<Item>> {
    let v = s.variable_row(d.at, key)?;
    let mut rows = vec![];
    let filter = d.query.to_lowercase();
    for op in [
        "evaluate", "retry", "toggle", "more", "set", "copy", "path", "watch", "memory", "data",
        "reveal",
    ] {
        let Some(label) = operation(s, v, op) else {
            continue;
        };
        if !filter
            .split_whitespace()
            .all(|q| label.to_lowercase().contains(q))
        {
            continue;
        }
        let detail = match op {
            "watch" | "path" => expression(v).unwrap_or_default(),
            "retry" => &v.tree.error,
            _ => &v.name,
        };
        rows.push(item(
            label.into(),
            clean(detail),
            Action::VariableCommand(d.session, d.at, key, op),
        ));
    }
    Some(rows)
}

fn variable_rows(s: &dap::Snapshot, d: &mut Dialog) -> Vec<Item> {
    let filter = d.query.to_lowercase();
    let terms: Vec<_> = filter.split_whitespace().collect();
    let mut path = Vec::new();
    let mut rows = Vec::new();
    let mut count = 0;
    for v in &s.variables {
        path.truncate(v.depth);
        let scope = path.join(" › ");
        path.push(v.name.as_str());
        if operation(s, v, d.op).is_none() {
            continue;
        }
        if !terms.is_empty() {
            let text = format!(
                "{scope} {} {} {} {}",
                v.name,
                v.value,
                v.kind,
                expression(v).unwrap_or_default()
            )
            .to_lowercase();
            if !terms.iter().all(|q| text.contains(q)) {
                continue;
            }
        }
        count += 1;
        if count <= d.start {
            continue;
        }
        if rows.len() == PAGE {
            break;
        }
        let mut label = clean(&v.name);
        if v.tree.lazy {
            label.push_str(" · lazy");
        } else if !v.value.is_empty() {
            label.push_str(" = ");
            label.push_str(&clean(&v.value));
        }
        let mut detail = clean(&scope);
        if d.op == "retry" && !v.tree.error.is_empty() {
            label.push_str(" · ");
            label.push_str(&clean(&v.tree.error));
        }
        if !v.kind.is_empty() {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(&clean(&v.kind));
        }
        let action = if d.op == "menu" {
            Action::DebugVariableMenu(d.session, d.at, v.tree.key)
        } else {
            Action::VariableCommand(d.session, d.at, v.tree.key, d.op)
        };
        rows.push(item(label, detail, action));
    }
    if d.start > 0 && rows.is_empty() {
        // A collapse or refreshed scope may have removed the current page.
        d.start = 0;
        return variable_rows(s, d);
    }
    let page = |start| Action::VariablePage(d.session, d.at, d.query.clone(), start);
    if count > d.start + PAGE {
        rows.push(item(
            "Next variables".into(),
            format!("After {}", d.start + PAGE),
            page(d.start + PAGE),
        ));
    }
    if d.start > 0 {
        rows.push(item(
            "Previous variables".into(),
            format!("Before {}", d.start + 1),
            page(d.start.saturating_sub(PAGE)),
        ));
    }
    rows
}

impl App {
    fn reveal_variable(&mut self, key: u64) {
        self.panel = "debugging";
        self.ui.debug.show_variables();
        self.layout();
        self.ui.debug.reveal_variable(&self.scope, key);
    }

    pub(in crate::app) fn debug_variable(
        &mut self,
        session: u64,
        at: PausedAt,
        key: u64,
        action: VariableAction,
    ) -> Result<(), String> {
        if !self.same_pause(session, at)
            || self.debug.state.variable_index(at, key, action).is_none()
        {
            return Err(STALE.into());
        }
        self.debug_control(Control::Variable { at, key, action })?;
        if matches!(self.ui.palette.get_untracked().as_str(), PICK | MENU) {
            self.dismiss_variable_picker();
            self.reveal_variable(key);
        }
        Ok(())
    }

    pub(super) fn pick_variable(&mut self, cmd: &str) -> Result<(), String> {
        let op = match cmd {
            "debugVariables" => {
                self.reveal_variable(0);
                return Ok(());
            }
            "debugVariablesPick" => "reveal",
            "debugVariableActions" => "menu",
            "debugEvaluateVariable" => "evaluate",
            "debugLoadVariables" => "more",
            "debugRetryVariables" => "retry",
            "debugCopyVariable" => "copy",
            "debugCopyExpression" => "path",
            "debugWatchVariable" => "watch",
            _ => return Err("Unknown variable command".into()),
        };
        let s = &self.debug.state;
        let session = s.session_id;
        let at = s
            .paused_at()
            .filter(|at| at.frame.is_some() && self.same_pause(session, *at) && !s.value_pending())
            .ok_or("Pause the program and select a stack frame first")?;
        self.debug_prompt(
            PICK,
            String::new(),
            Prompt::Variables(Dialog {
                session,
                at,
                op,
                menu_key: None,
                query: String::new(),
                start: 0,
            }),
        );
        Ok(())
    }

    pub(in crate::app) fn variable_menu(
        &mut self,
        session: u64,
        at: PausedAt,
        key: u64,
    ) -> Result<(), String> {
        if !self.same_pause(session, at) || self.debug.state.variable_row(at, key).is_none() {
            return Err(STALE.into());
        }
        self.debug_prompt(
            MENU,
            String::new(),
            Prompt::Variables(Dialog {
                session,
                at,
                op: "menu",
                menu_key: Some(key),
                query: String::new(),
                start: 0,
            }),
        );
        Ok(())
    }

    pub(in crate::app) fn variable_command(
        &mut self,
        session: u64,
        at: PausedAt,
        key: u64,
        op: &'static str,
    ) -> Result<(), String> {
        if !matches!(self.ui.palette.get_untracked().as_str(), PICK | MENU)
            || !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|i| i.action == Action::VariableCommand(session, at, key, op))
            })
        {
            return Err(STALE.into());
        }
        let s = &self.debug.state;
        let v = s
            .variable_row(at, key)
            .filter(|v| self.same_pause(session, at) && operation(s, v, op).is_some())
            .ok_or(STALE)?;
        let tree_action = match op {
            "toggle" => Some(VariableAction::Toggle),
            "evaluate" => Some(VariableAction::Evaluate),
            "more" => Some(VariableAction::More),
            "retry" => Some(VariableAction::Retry),
            _ => None,
        };
        if let Some(action) = tree_action {
            return self.debug_variable(session, at, key, action);
        }
        let target = v.target;
        let expr = expression(v).map(str::to_owned);
        match op {
            "reveal" => {
                self.dismiss_variable_picker();
                self.reveal_variable(key);
            }
            "set" => self.edit_debug_value(session, at, ValueTarget::Variable(target))?,
            "watch" => {
                let mut list = s.watches.clone();
                list.push(Watch::new(expr.ok_or(STALE)?));
                self.set_watches(list)?;
                self.dismiss_variable_picker();
                self.panel = "debugging";
                self.ui.debug.show_watches();
                self.layout();
                self.status("Watch added");
            }
            "path" => {
                self.debug.variable_copy = None;
                write_clipboard(expr.ok_or(STALE)?)?;
                self.dismiss_variable_picker();
                self.status("Copied variable expression");
            }
            "copy" => {
                self.request_value_copy(session, at, None, key)?;
                self.dismiss_variable_picker();
            }
            "data" | "memory" => {
                let cmd = if op == "memory" {
                    "debugMemory"
                } else {
                    "debugDataBreak"
                };
                self.dismiss_variable_picker();
                self.inspect_command(&format!("{cmd}:{target}"))?;
            }
            _ => return Err(STALE.into()),
        }
        Ok(())
    }

    pub(in crate::app) fn dismiss_variable_picker(&mut self) {
        if !matches!(self.ui.palette.get_untracked().as_str(), PICK | MENU) {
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

    pub(in crate::app) fn variable_page(
        &mut self,
        session: u64,
        at: PausedAt,
        query: String,
        start: usize,
    ) -> Result<(), String> {
        if !self.same_pause(session, at)
            || self.ui.palette.get_untracked() != PICK
            || self.ui.filter.get_untracked() != query
            || start >= self.debug.state.variables.len()
        {
            return Err(STALE.into());
        }
        let Some(Prompt::Variables(d)) = &mut self.debug.prompt else {
            return Err(STALE.into());
        };
        if session != d.session || at != d.at || d.query != query || d.menu_key.is_some() {
            return Err(STALE.into());
        }
        d.start = start;
        self.choice = 0;
        self.variable_choices();
        Ok(())
    }

    pub(super) fn variable_choices(&mut self) -> bool {
        let mode = self.ui.palette.get_untracked();
        if !matches!(mode.as_str(), PICK | MENU) {
            return false;
        }
        let Some(Prompt::Variables(dialog)) = self.debug.prompt.as_ref() else {
            self.dismiss_variable_picker();
            return true;
        };
        if !self.same_pause(dialog.session, dialog.at)
            || self.debug.state.value_pending()
            || (mode == MENU) != dialog.menu_key.is_some()
        {
            self.dismiss_variable_picker();
            return true;
        }
        let query = self.ui.filter.get_untracked();
        let Some(Prompt::Variables(d)) = &mut self.debug.prompt else {
            unreachable!()
        };
        if d.query != query {
            d.query = query;
            d.start = 0;
            self.choice = 0;
        }
        let mut rows = if let Some(key) = d.menu_key {
            let Some(rows) = menu_rows(&self.debug.state, d, key) else {
                self.dismiss_variable_picker();
                return true;
            };
            rows
        } else {
            variable_rows(&self.debug.state, d)
        };
        if rows.is_empty() {
            let message = match d.op {
                "evaluate" => "No matching lazy variables",
                "more" => "No matching variables with more children",
                "retry" => "No matching failed requests",
                "menu" if d.menu_key.is_some() => "No matching actions",
                _ => "No matching variables",
            };
            rows.push(item(
                message.into(),
                "Esc to close".into(),
                Action::DebugStepNotice,
            ));
        }
        self.choice = self.choice.min(rows.len() - 1);
        rows[self.choice].active = !matches!(rows[self.choice].action, Action::DebugStepNotice);
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(super) fn request_value_copy(
        &mut self,
        session: u64,
        at: PausedAt,
        watch_version: Option<u64>,
        key: u64,
    ) -> Result<(), String> {
        if !self.same_pause(session, at)
            || self
                .debug
                .state
                .copy_input(at, watch_version, key)
                .is_none()
        {
            return Err(STALE.into());
        }
        self.debug.value_token += 1;
        let token = self.debug.value_token;
        self.debug_control(match watch_version {
            Some(version) => Control::CopyWatch {
                at,
                version,
                key,
                token,
            },
            None => Control::CopyVariable { at, key, token },
        })?;
        self.debug.variable_copy = Some(CopyRequest {
            watch_version,
            session,
            at,
            key,
            token,
            navigation: self.comparison,
        });
        Ok(())
    }

    fn take_variable_copy(&mut self) -> Option<Result<String, String>> {
        let pending = self.debug.variable_copy.as_ref()?;
        if !self.same_pause(pending.session, pending.at)
            || self.comparison != pending.navigation
            || self
                .debug
                .state
                .copy_input(pending.at, pending.watch_version, pending.key)
                .is_none()
        {
            self.debug.variable_copy = None;
            return None;
        }
        let reply = self.debug.state.copied_value.as_deref().filter(|r| {
            r.token == pending.token
                && r.key == pending.key
                && r.at == pending.at
                && r.watch_version == pending.watch_version
        })?;
        self.debug.variable_copy = None;
        Some(
            reply
                .text
                .clone()
                .ok_or_else(|| "Cannot copy a complete text value for this variable".into()),
        )
    }

    pub(super) fn finish_variable_copy(&mut self) {
        if let Some(result) = self.take_variable_copy() {
            match result.and_then(write_clipboard) {
                Ok(()) => self.status("Copied variable value"),
                Err(e) => self.status(e),
            }
        }
    }
}

pub(super) fn write_clipboard(text: String) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_text(text))
        .map_err(|e| format!("Clipboard: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn paused(app: &mut App) -> PausedAt {
        let mut variables = vec![Variable {
            name: "Locals".into(),
            expanded: true,
            expandable: true,
            tree: dap::VariableTree {
                key: 1,
                ..Default::default()
            },
            ..Default::default()
        }];
        for i in 0..220 {
            variables.push(Variable {
                name: "field".into(),
                depth: 1,
                kind: "Widget".into(),
                value: format!("preview {i}"),
                target: 500 + i,
                has_parent: true,
                has_evaluate_name: true,
                tree: dap::VariableTree {
                    key: 2 + i,
                    expression: Some(format!("obj[{i}].field")),
                    lazy: i == 0,
                    full_value: Some("x".repeat(1050)),
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        app.debug.serial = 6;
        app.debug.state = dap::Snapshot {
            session_id: 6,
            phase: Phase::Paused,
            thread: Some(12),
            frame: Some(3),
            frames: vec![dap::Frame {
                id: 3,
                ..Default::default()
            }],
            supports_set_variable: true,
            variables,
            ..Default::default()
        };
        app.debug_sidebar();
        app.debug.state.paused_at().unwrap()
    }

    #[test]
    fn mounted_variable_pages_filter_duplicate_names_and_watch_adapter_expression() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1024, 750, 1.).unwrap();
        let mut app = create(&win, dir.path());
        paused(&mut app);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let cmd = |s: &str| Action::Cmd(s.into());
        app.act(cmd("debugVariableActions")).unwrap();
        let next = app
            .ui
            .choices
            .get_untracked()
            .last()
            .unwrap()
            .action
            .clone();
        app.act(next.clone()).unwrap();
        assert!(
            app.ui.choices.get_untracked()[0]
                .label
                .contains("preview 99")
        );
        app.act(Action::Filter("locALS widget [215] preview".into()))
            .unwrap();
        assert!(app.act(next).is_err());
        assert_eq!(app.ui.choices.get_untracked().len(), 1);
        app.act(cmd("choose")).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), MENU);
        app.act(Action::Filter("add to watch".into())).unwrap();
        app.act(cmd("choose")).unwrap();
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert_eq!(app.saved_watches(), ["obj[215].field"]);
    }

    #[test]
    fn row_menu_checks_lazy_revision_and_prefills_only_complete_values() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        let at = paused(&mut app);
        app.variable_menu(6, at, 2).unwrap();
        assert!(
            !app.ui
                .choices
                .get_untracked()
                .iter()
                .any(|r| r.label == "Set Value")
        );
        let stale = app.ui.choices.get_untracked()[0].action.clone();
        app.debug.state.variables[1].tree.key = 1000;
        assert!(app.act(stale).is_err());
        app.variable_choices();
        assert!(app.ui.palette.get_untracked().is_empty());
        for truncated in [false, true] {
            app.debug.state.variables[2].tree.value_truncated = truncated;
            app.variable_menu(6, at, 3).unwrap();
            app.variable_command(6, at, 3, "set").unwrap();
            assert_eq!(
                app.ui.filter.get_untracked(),
                "x".repeat(if truncated { 0 } else { 1050 })
            );
        }
    }

    #[test]
    fn copy_consumes_one_matching_reply_and_expires_on_navigation_row_or_stop_change() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        for change in 0..4 {
            let at = paused(&mut app);
            app.debug.variable_copy = Some(CopyRequest {
                watch_version: None,
                session: 6,
                at,
                key: 3,
                token: 9,
                navigation: app.comparison,
            });
            let reply = |token| {
                Some(std::sync::Arc::new(dap::CopiedValue {
                    watch_version: None,
                    at,
                    key: 3,
                    token,
                    text: Some("原文\n完整".into()),
                }))
            };
            app.debug.state.copied_value = reply(8);
            assert!(app.take_variable_copy().is_none());
            app.debug.state.copied_value = reply(9);
            match change {
                1 => app.comparison += 1,
                2 => app.debug.state.variables[2].tree.key = 1000,
                3 => app.debug.state.stop_id += 1,
                _ => assert_eq!(app.take_variable_copy().unwrap().unwrap(), "原文\n完整"),
            }
            assert!(app.take_variable_copy().is_none());
            assert!(app.debug.variable_copy.is_none());
        }
    }
}
