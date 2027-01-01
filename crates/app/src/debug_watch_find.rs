//! Keyboard access to all loaded Watch nodes, including off-screen leaves.
use super::*;
use dap::{PausedAt, VariableAction};
const PAGE: usize = 100;

pub(super) struct Search {
    at: Option<PausedAt>,
    operation: Option<&'static str>,
    action: Option<VariableAction>,
    start: usize,
    query: String,
}

fn results(s: &dap::Snapshot, token: u64, d: &mut Search) -> Vec<Item> {
    let list = &s.watches;
    let labels = crate::ui::Ui::watch_labels(list);
    let lower = d.query.to_lowercase();
    let words = lower.split_whitespace().collect::<Vec<_>>();
    let mut rows = vec![];
    let mut count = 0;
    for (root, w) in list.iter().enumerate() {
        let mut path = vec![];
        let items = std::iter::once((
            None,
            0,
            &labels[root],
            w.value.as_deref().unwrap_or(""),
            &w.kind,
            &w.node,
        ))
        .chain(w.children.iter().enumerate().map(|(i, c)| {
            (
                Some(i),
                c.depth,
                &c.name,
                c.value.as_str(),
                &c.kind,
                &c.node,
            )
        }));
        for (child, depth, name, value, kind, node) in items {
            path.truncate(depth);
            let scope = path.join(" › ");
            path.push(name.as_str());
            if d.action.is_some_and(|action| !node.allows(action)) {
                continue;
            }
            let c = child.map(|i| &w.children[i]);
            if d.operation
                .is_some_and(|op| !menu::offered(s, root, w, c, op))
            {
                continue;
            }
            let mut label = name.clone();
            if !value.is_empty() {
                label.push_str(" = ");
                label.push_str(value);
            }
            if node.lazy {
                label.push_str(" · lazy");
            }
            if !node.error.is_empty() {
                label.push_str(" · ");
                label.push_str(&node.error);
            }
            if node.more {
                let total = node.total.map(|n| format!(" / {n}")).unwrap_or_default();
                label.push_str(&format!(" · {}{total} loaded", node.loaded));
            }
            let expression = c
                .and_then(dap::WatchChild::evaluate_name)
                .unwrap_or_default();
            let mut detail = [scope.as_str(), kind.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            if !words.is_empty() {
                let text = format!("{label} {detail} {expression}").to_lowercase();
                if !words.iter().all(|q| text.contains(q)) {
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
            if !expression.is_empty() {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.extend(expression.chars().take(256));
            }
            rows.push(row(
                label,
                &detail.replace(char::is_control, " "),
                Action::WatchPick(token, root, child, node.key),
            ));
        }
        if count > d.start + PAGE {
            break;
        }
    }
    if d.start > 0 && rows.is_empty() {
        d.start = 0;
        return results(s, token, d);
    }
    let page = |n| Action::WatchPage(token, d.query.clone(), n);
    if count > d.start + PAGE {
        rows.push(row("Next watch values".into(), "", page(d.start + PAGE)));
    }
    if d.start > 0 {
        rows.push(row(
            "Previous watch values".into(),
            "",
            page(d.start.saturating_sub(PAGE)),
        ));
    }
    if rows.is_empty() {
        rows.push(row(
            "No matching watch values".into(),
            "Esc to close",
            Action::DebugStepNotice,
        ));
    }
    rows
}

impl App {
    pub(in crate::app::debugger) fn find_watch(&mut self, cmd: &str) -> Result<(), String> {
        let operation = match cmd {
            "debugWatchActions" => Some("menu"),
            "debugCopyWatchValue" => Some("copyValue"),
            "debugCopyWatchPath" => Some("path"),
            "debugPinWatch" => Some("pin"),
            "debugEditWatchChild" => Some("set"),
            "debugWatchMemory" => Some("memory"),
            "debugWatchDataBreak" => Some("data"),
            _ => None,
        };
        let action = match cmd {
            "debugToggleWatchNode" => Some(VariableAction::Toggle),
            "debugEvaluateWatchNode" => Some(VariableAction::Evaluate),
            "debugMoreWatch" => Some(VariableAction::More),
            "debugRetryWatch" => Some(VariableAction::Retry),
            _ => None,
        };
        let s = &self.debug.state;
        if s.watches.is_empty() {
            return Err("Add a watch expression first".into());
        }
        if operation == Some("memory") && !s.supports_memory {
            return Err("The debug adapter does not support reading memory".into());
        }
        if operation == Some("data") && !s.supports_data {
            return Err("The debug adapter does not support data breakpoints".into());
        }
        let at = s.paused_at();
        if (action.is_some() || operation.is_some_and(|op| op != "menu"))
            && !at.is_some_and(|at| {
                at.frame.is_some() && self.same_pause(s.session_id, at) && !s.value_pending()
            })
        {
            return Err("Pause the program and select a stack frame first".into());
        }
        self.debug.value_token += 1;
        let dialog = Dialog {
            return_to_watch: self.watch_dialog_origin(),
            session: s.session_id,
            version: s.watch_version,
            token: self.debug.value_token,
            op: "find",
            edit_id: None,
            menu: None,
            search: Some(Search {
                operation,
                at,
                action,
                start: 0,
                query: String::new(),
            }),
        };
        self.debug_prompt(TREE, String::new(), Prompt::Watches(dialog));
        Ok(())
    }

    fn active_search(&self) -> Option<(&Dialog, &Search)> {
        if self.ui.palette.get_untracked() != TREE {
            return None;
        }
        let Prompt::Watches(d) = self.debug.prompt.as_ref()? else {
            return None;
        };
        let search = d.search.as_ref()?;
        if !self.current_watch_list(d.session, d.version)
            || self.debug.state.paused_at() != search.at
            || search.at.is_some_and(|at| {
                !self.same_pause(d.session, at) || self.debug.state.value_pending()
            })
        {
            return None;
        }
        Some((d, search))
    }

    pub(super) fn watch_matches(&mut self) {
        if self.active_search().is_none() {
            self.dismiss_watch_prompt();
            return;
        }
        let Some(Prompt::Watches(d)) = &mut self.debug.prompt else {
            return;
        };
        let Some(search) = &mut d.search else { return };
        let query = self.ui.filter.get_untracked();
        if query != search.query {
            search.start = 0;
            search.query = query;
            self.choice = 0;
        }
        let mut rows = results(&self.debug.state, d.token, search);
        self.choice = self.choice.min(rows.len() - 1);
        rows[self.choice].active = !matches!(rows[self.choice].action, Action::DebugStepNotice);
        set(self.ui.choices, rows);
        self.reveal_choice();
    }

    pub(in crate::app) fn watch_page(
        &mut self,
        token: u64,
        query: String,
        start: usize,
    ) -> Result<(), String> {
        let (d, search) = self.active_search().ok_or(STALE)?;
        if token != d.token
            || query != search.query
            || query != self.ui.filter.get_untracked()
            || !self.ui.choices.with_untracked(|v| {
                v.iter()
                    .any(|i| i.action == Action::WatchPage(token, query.clone(), start))
            })
        {
            return Err(STALE.into());
        }
        let Some(Prompt::Watches(d)) = &mut self.debug.prompt else {
            return Err(STALE.into());
        };
        d.search.as_mut().ok_or(STALE)?.start = start;
        self.choice = 0;
        self.watch_matches();
        Ok(())
    }

    pub(in crate::app) fn pick_watch_row(
        &mut self,
        token: u64,
        root: usize,
        child: Option<usize>,
        key: u64,
    ) -> Result<(), String> {
        let (d, search) = self.active_search().ok_or(STALE)?;
        if d.token != token
            || search.query != self.ui.filter.get_untracked()
            || !self.ui.choices.with_untracked(|v| {
                v.iter()
                    .any(|i| i.action == Action::WatchPick(token, root, child, key))
            })
        {
            return Err(STALE.into());
        }
        let w = self.debug.state.watches.get(root).ok_or(STALE)?;
        let node = match child {
            None => &w.node,
            Some(i) => &w.children.get(i).ok_or(STALE)?.node,
        };
        if node.key != key {
            return Err(STALE.into());
        }
        if let Some(op) = search.operation {
            if !menu::offered(
                &self.debug.state,
                root,
                w,
                child.map(|i| &w.children[i]),
                op,
            ) {
                return Err(STALE.into());
            }
            return self.apply_watch_op(
                menu::Target {
                    session: d.session,
                    at: search.at,
                    version: d.version,
                    root,
                    key,
                },
                op,
            );
        }
        if let Some(action) = search.action {
            self.watch_tree(
                d.session,
                search.at.ok_or(STALE)?,
                d.version,
                node.target,
                key,
                action,
            )?;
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
    use dap::WatchNode;
    #[test]
    fn mounted_search_pages_filter_and_reject_moved_watch_child() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1024, 750, 1.).unwrap();
        let mut app = create(&win, dir.path());
        let mut w = Watch::new("order.lines".into());
        w.node = WatchNode {
            key: 1,
            target: 2,
            expanded: true,
            loaded: 205,
            ..Default::default()
        };
        for i in 0..205 {
            w.children.push(dap::WatchChild {
                name: "cost".into(),
                depth: 1,
                kind: "Money".into(),
                value: i.to_string(),
                node: WatchNode {
                    key: 100 + i,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        app.debug.state.watches = vec![w];
        app.debug.state.phase = Phase::Paused;
        app.debug.state.thread = Some(1);
        app.debug.state.frame = Some(2);
        app.debug_sidebar();
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        app.act(Action::Cmd("debugFindWatch".into())).unwrap();
        let next = app
            .ui
            .choices
            .get_untracked()
            .last()
            .unwrap()
            .action
            .clone();
        app.act(next.clone()).unwrap();
        assert_eq!(app.ui.choices.get_untracked()[0].label, "cost = 99");
        app.act(Action::Filter("LINES money 199".into())).unwrap();
        assert!(app.act(next).is_err());
        let items = app.ui.choices.get_untracked();
        assert_eq!(items.len(), 1);
        assert!(items[0].detail.contains("order.lines"));
        let stale = items[0].action.clone();
        app.debug.state.watches[0].children.remove(0);
        assert!(app.act(stale).is_err());
        app.debug_sidebar();
        app.watch_matches();
        app.act(Action::Cmd("choose".into())).unwrap();
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert_eq!(app.panel, "debugging");
        assert!(app.ui.palette.get_untracked().is_empty());
        app.act(Action::Cmd("debugFindWatch".into())).unwrap();
        app.debug.state.frame = Some(3);
        app.watch_matches();
        assert!(app.ui.palette.get_untracked().is_empty());
    }
}
