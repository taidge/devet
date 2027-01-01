//! The adapter never receives a search string. Selections dispatch one
//! opaque token, which is resolved again before each read or installation.
use super::*;

const PAGE: usize = 100;
const STALE: &str = "Inspection selection expired. Choose a variable or watch again.";

pub(in crate::app::debugger) struct Picker {
    session: u64,
    stop: u64,
    frame: Option<i64>,
    thread: Option<i64>,
    memory: bool,
    token: u64,
    query: String,
    start: usize,
}

impl Picker {
    fn valid(&self, state: &Snapshot) -> bool {
        state.session_id == self.session
            && state.stop_id == self.stop
            && state.thread == self.thread
            && state.frame == self.frame
            && available(state, self.memory).is_ok()
    }
}

pub(super) struct Target<'a> {
    key: u64,
    name: &'a str,
    value: &'a str,
    kind: &'a str,
    expression: &'a str,
    scope: String,
}

pub(super) fn targets(s: &Snapshot, memory: bool) -> impl Iterator<Item = Target<'_>> {
    let mut path = Vec::new();
    let variables = s.variables.iter().filter_map(move |v| {
        path.truncate(v.depth);
        let visible = v.inspectable(memory);
        let scope = visible.then(|| path.join(" › "));
        path.push(v.name.as_str());
        Some(Target {
            key: v.target,
            name: &v.name,
            value: &v.value,
            kind: &v.kind,
            expression: v.tree.expression.as_deref().unwrap_or_default(),
            scope: scope?,
        })
    });
    let watches = s
        .watches
        .iter()
        .zip(crate::ui::Ui::watch_labels(&s.watches))
        .filter(move |(w, _)| !w.error && w.value.is_some() && s.paused_at().is_some())
        .flat_map(move |(w, label)| {
            let scope = if label == w.expression {
                "Watch".to_owned()
            } else {
                format!("Watch › {label}")
            };
            let root = w.node.inspectable(memory).then(|| Target {
                key: w.node.key,
                name: &w.expression,
                value: w.value.as_deref().unwrap_or_default(),
                kind: &w.kind,
                expression: "",
                scope,
            });
            let mut path = vec![];
            root.into_iter()
                .chain(w.children.iter().filter_map(move |c| {
                    path.truncate(c.depth.saturating_sub(1));
                    let scope = c.node.inspectable(memory).then(|| {
                        if path.is_empty() {
                            format!("Watch › {label}")
                        } else {
                            format!("Watch › {label} › {}", path.join(" › "))
                        }
                    });
                    path.push(c.name.as_str());
                    Some(Target {
                        key: c.node.key,
                        name: &c.name,
                        value: &c.value,
                        kind: &c.kind,
                        expression: c.evaluate_name().unwrap_or_default(),
                        scope: scope?,
                    })
                }))
        });
    variables.chain(watches)
}

fn line(s: &str) -> String {
    let mut output: String = s.chars().take(256).collect();
    if output.len() < s.len() {
        output.push('…');
    }
    output.replace(char::is_control, " ")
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

fn notice(label: &str) -> Item {
    item(label.into(), "Esc to close".into(), Action::DebugStepNotice)
}

fn matches_all(terms: &[&str], fields: &[&str]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let text = fields.join(" ").to_lowercase();
    terms.iter().all(|word| text.contains(word))
}

fn results(s: &Snapshot, p: &mut Picker) -> Vec<Item> {
    let filter = p.query.to_lowercase();
    let terms: Vec<_> = filter.split_whitespace().collect();
    let mode = if p.memory {
        "debugMemory"
    } else {
        "debugDataBreak"
    };
    let mut matches = targets(s, p.memory)
        .filter(|v| matches_all(&terms, &[&v.scope, v.name, v.kind, v.value, v.expression]))
        .skip(p.start);
    let mut rows = Vec::new();
    for v in matches.by_ref().take(PAGE) {
        let detail = [&v.scope[..], v.expression, v.kind, v.value]
            .into_iter()
            .filter(|field| !field.is_empty() && *field != v.name)
            .map(line)
            .collect::<Vec<_>>()
            .join(" · ");
        rows.push(item(
            line(v.name),
            detail,
            Action::Cmd(format!("{mode}:{}", v.key)),
        ));
    }
    if rows.is_empty() && p.start != 0 {
        p.start = 0;
        return results(s, p);
    }
    let page = |label: &str, start| {
        item(
            label.into(),
            format!("From {}", start + 1),
            Action::InspectPage(p.token, p.query.clone(), start),
        )
    };
    if matches.next().is_some() {
        rows.push(page("Next variables and watches", p.start + PAGE));
    }
    if p.start != 0 {
        rows.push(page(
            "Previous variables and watches",
            p.start.saturating_sub(PAGE),
        ));
    }
    rows
}

fn access_rows(s: &Snapshot, target: u64, query: &str) -> Vec<Item> {
    if check_variable(s, false, Some(target)).is_err() {
        return vec![notice(STALE)];
    }
    let Some(info) = s.data_info.as_ref().filter(|info| info.target == target) else {
        if let Some((_, message)) = s.data_error.as_ref().filter(|(key, _)| *key == target) {
            return vec![item(
                line(message),
                "Retry data breakpoint lookup".into(),
                Action::Cmd(format!("debugDataBreak:{target}")),
            )];
        }
        return vec![notice("Waiting for the debug adapter…")];
    };
    let filter = query.to_lowercase();
    let terms: Vec<_> = filter.split_whitespace().collect();
    access_types(info)
        .filter(|(kind, label)| matches_all(&terms, &[&info.name, label, kind, &info.description]))
        .map(|(kind, label)| {
            item(
                format!("{} · {label}", line(&info.name)),
                line(&info.description),
                Action::Cmd(format!("debugAddData:{}:{kind}", info.token)),
            )
        })
        .collect()
}

impl App {
    pub(super) fn pick_inspection(&mut self, memory: bool) {
        let s = &self.debug.state;
        self.debug.value_token += 1;
        let picker = Picker {
            session: s.session_id,
            stop: s.stop_id,
            frame: s.frame,
            thread: s.thread,
            memory,
            token: self.debug.value_token,
            start: 0,
            query: String::new(),
        };
        let mode = if memory {
            "debugMemory"
        } else {
            "debugDataBreak"
        };
        self.debug_prompt(mode, String::new(), Prompt::InspectTargets(picker));
    }

    pub(in crate::app::debugger) fn inspection_choices(&mut self) -> bool {
        let mode = self.ui.palette.get_untracked();
        if !matches!(
            mode.as_str(),
            "debugMemory" | "debugDataBreak" | "debugDataAccess"
        ) {
            return false;
        }
        let s = &self.debug.state;
        let query = self.ui.filter.get_untracked();
        let mut rows = match &mut self.debug.prompt {
            Some(Prompt::Inspect(target)) if mode == "debugDataAccess" && !self.debug.stopping => {
                access_rows(s, *target, &query)
            }
            Some(Prompt::InspectTargets(p))
                if !self.debug.stopping
                    && p.valid(s)
                    && mode != "debugDataAccess"
                    && p.memory == (mode == "debugMemory") =>
            {
                if p.query != query {
                    self.choice = 0;
                    p.query = query;
                    p.start = 0;
                }
                results(s, p)
            }
            _ => vec![notice(STALE)],
        };
        if rows.is_empty() {
            rows.push(notice(if mode == "debugDataAccess" {
                "No matching access types"
            } else {
                "No matching variables or watches"
            }));
        }
        self.choice = self.choice.min(rows.len() - 1);
        rows[self.choice].active = !matches!(rows[self.choice].action, Action::DebugStepNotice);
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn inspect_page(
        &mut self,
        token: u64,
        query: String,
        start: usize,
    ) -> Result<(), String> {
        let Some(Prompt::InspectTargets(p)) = &mut self.debug.prompt else {
            return Err(STALE.into());
        };
        let action = Action::InspectPage(token, query.clone(), start);
        let mode = if p.memory {
            "debugMemory"
        } else {
            "debugDataBreak"
        };
        if self.ui.palette.get_untracked() != mode
            || self.debug.stopping
            || !p.valid(&self.debug.state)
            || token != p.token
            || p.query != query
            || self.ui.filter.get_untracked() != query
            || !self
                .ui
                .choices
                .with_untracked(|rows| rows.iter().any(|i| i.action == action))
        {
            return Err(STALE.into());
        }
        p.start = start;
        self.choice = 0;
        self.inspection_choices();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(app: &mut App) {
        let mut w = Watch::new("records".into());
        w.value = Some("Rows".into());
        w.node = dap::WatchNode {
            key: 1,
            has_data: true,
            expanded: true,
            ..Default::default()
        };
        for i in 0..112u64 {
            w.children.push(dap::WatchChild {
                depth: 1,
                name: "item".into(),
                value: format!("cost={}", i + 100),
                expression: Some(format!("items[{i}].cost").into()),
                node: dap::WatchNode {
                    key: 10 + i,
                    has_memory: true,
                    has_data: true,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        app.debug.serial = 7;
        app.debug.state = Snapshot {
            session_id: 7,
            phase: Phase::Paused,
            stop_id: 8,
            frame: Some(41),
            thread: Some(3),
            watch_version: 1,
            watches: vec![w],
            variables: vec![dap::Variable {
                name: "item".into(),
                target: 9,
                has_memory: true,
                ..Default::default()
            }],
            supports_memory: true,
            supports_data: true,
            ..Default::default()
        };
    }

    #[test]
    fn inspect_picker_keeps_names_separate_and_checks_paging_and_search_context() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1024, 750, 1.).unwrap();
        let mut app = create(&win, dir.path());
        setup(&mut app);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        app.act(Action::Cmd("debugMemory".into())).unwrap();
        let rows = app.ui.choices.get_untracked();
        assert_eq!(rows.len(), 101);
        assert!(rows[0].action == Action::Cmd("debugMemory:9".into()));
        assert!(rows[1].action == Action::Cmd("debugMemory:10".into()));
        let next = rows[100].action.clone();
        app.choice = 100;
        app.act(Action::Cmd("choose".into())).unwrap();
        let rows = app.ui.choices.get_untracked();
        assert_eq!(rows.len(), 14);
        assert!(rows[0].action == Action::Cmd("debugMemory:109".into()));
        app.act(Action::Filter("RECORDS cost=211 items[111]".into()))
            .unwrap();
        let rows = app.ui.choices.get_untracked();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].detail.contains("Watch › records"));
        assert!(rows[0].action == Action::Cmd("debugMemory:121".into()));
        assert!(app.act(next.clone()).is_err());
        app.act(Action::Cmd("debugDataBreak".into())).unwrap();
        assert!(app.act(next).is_err());
        let rows = app.ui.choices.get_untracked();
        assert!(rows[1].action == Action::Cmd("debugDataBreak:1".into()));
        app.debug.state.frame = Some(92);
        assert!(app.act(rows[100].action.clone()).is_err());
    }

    #[test]
    fn watch_only_commands_filter_by_capability_and_reject_a_replaced_row() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        setup(&mut app);
        app.act(Action::Cmd("debugWatchMemory".into())).unwrap();
        let first = app.ui.choices.get_untracked()[0].action.clone();
        assert!(matches!(&first, Action::WatchPick(_, 0, Some(0), 10)));
        app.debug.state.watches[0].children[0].node.key = 201;
        assert!(app.act(first).is_err());
        app.act(Action::Cmd("debugWatchDataBreak".into())).unwrap();
        assert!(matches!(
            app.ui.choices.get_untracked()[0].action,
            Action::WatchPick(_, 0, None, 1)
        ));
        app.debug.state.supports_data = false;
        assert!(app.cmd("debugWatchDataBreak").is_err());
    }

    #[test]
    fn changed_watch_list_clears_stale_retries_without_losing_a_local_page() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        setup(&mut app);
        let s = &mut app.debug.state;
        s.memory = Some(dap::MemoryPage {
            target: 9,
            bytes: vec![3],
            ..Default::default()
        });
        s.info = "unrelated status".into();
        s.data_error = Some((10, "unavailable".into()));
        let rows = access_rows(s, 10, "");
        assert!(rows[0].action == Action::Cmd("debugDataBreak:10".into()));
        assert!(access_rows(s, 11, "")[0].action == Action::DebugStepNotice);
        let mut list = s.watches.clone();
        list.push(Watch::new("more".into()));
        app.set_watches(list).unwrap();
        let s = &app.debug.state;
        assert!(s.data_error.is_none());
        assert!(s.inspection_label(10, false).is_none());
        assert_eq!(s.memory.as_ref().unwrap().bytes, [3]);
        assert!(access_rows(s, 10, "")[0].action == Action::DebugStepNotice);
    }
}
