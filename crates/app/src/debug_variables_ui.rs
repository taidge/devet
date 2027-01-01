//! Flatten the visible DAP tree once per update. A page control belongs to
//! its parent, but follows the last visible descendant (including its pager).
use super::*;
use crate::dap::{PausedAt, VariableAction, VariableTree};
use glory::render::{ContextEditPolicy, Role, SemanticId, Semantics};
use std::sync::atomic::{AtomicU64, Ordering};

const PITCH: f64 = 44.;
const WINDOW: usize = 5;

#[derive(Clone, Copy)]
pub(super) struct Panel {
    data: Cage<Data>,
    lazy: Cage<(String, String)>,
    selected: Cage<u64>,
    position: Cage<f64>,
    node: Node,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Context {
    owner: Option<(u64, PausedAt)>,
    busy: bool,
    memory: bool,
    data_breakpoints: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Item(usize),
    Footer(usize),
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Data {
    context: Context,
    items: Vec<(Variable, write::Edit)>,
    rows: Vec<Slot>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Row {
    context: Context,
    var: Variable,
    edit: write::Edit,
    footer: bool,
}

// Full copy text and evaluateName stay in the debugger snapshot. They may
// dwarf the value preview and are not needed to bind a visible action.
fn preview(v: &Variable) -> Variable {
    let t = &v.tree;
    Variable {
        tree: VariableTree {
            key: t.key,
            named: t.named,
            indexed: t.indexed,
            loaded: t.loaded,
            more: t.more,
            loading: t.loading,
            lazy: t.lazy,
            error: t.error.replace(char::is_control, " "),
            ..Default::default()
        },
        target: v.target,
        has_memory: v.has_memory,
        name: v.name.replace(char::is_control, " "),
        value: v.value.replace(char::is_control, " "),
        kind: v.kind.replace(char::is_control, " "),
        depth: v.depth,
        expandable: v.expandable,
        expanded: v.expanded,
        ..Default::default()
    }
}

impl Data {
    fn from_state(s: &Snapshot) -> Self {
        let context = Context {
            owner: s
                .paused_at()
                .filter(|a| a.frame.is_some())
                .map(|a| (s.session_id, a)),
            busy: s.motion_pending || s.value_pending() || s.run_target.is_some(),
            memory: s.supports_memory,
            data_breakpoints: s.supports_data,
        };
        let mut items = Vec::with_capacity(s.variables.len());
        let mut rows = Vec::with_capacity(s.variables.len());
        let mut pending: Vec<(usize, usize)> = Vec::new();
        for (i, v) in s.variables.iter().enumerate() {
            while pending.last().is_some_and(|(depth, _)| *depth >= v.depth) {
                rows.push(Slot::Footer(pending.pop().unwrap().1));
            }
            items.push((preview(v), write::Edit::variable(s, v)));
            rows.push(Slot::Item(i));
            if !v.tree.lazy
                && (v.tree.loading || !v.tree.error.is_empty() || v.expanded && v.tree.more)
            {
                pending.push((v.depth, i));
            }
        }
        rows.extend(pending.into_iter().rev().map(|(_, i)| Slot::Footer(i)));
        Self {
            context,
            items,
            rows,
        }
    }

    fn row(&self, index: usize) -> Option<Row> {
        let slot = *self.rows.get(index)?;
        let (Slot::Item(i) | Slot::Footer(i)) = slot;
        let (var, edit) = self.items.get(i)?;
        Some(Row {
            context: self.context,
            var: var.clone(),
            edit: edit.clone(),
            footer: matches!(slot, Slot::Footer(_)),
        })
    }
}

impl Panel {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            data: s.cage(Data::default()),
            lazy: s.cage(("Auto · Off".into(), String::new())),
            position: s.cage(0.),
            selected: s.cage(0),
            node: s.cage(None),
        }
    }

    pub(super) fn update(self, state: &Snapshot) {
        let data = Data::from_state(state);
        let selected = self.selected.get_untracked();
        if self
            .data
            .with_untracked(|old| old.context.owner != data.context.owner)
        {
            set(self.position, 0.);
            set(self.selected, 0);
        } else if selected != 0 && !data.items.iter().any(|(v, _)| v.tree.key == selected) {
            // Keys rotate during expansion. Keep the visual highlight only
            // when the adapter's inspection target still identifies this row.
            let target = self.data.with_untracked(|old| {
                old.items
                    .iter()
                    .find(|(v, _)| v.tree.key == selected)
                    .map(|(v, _)| v.target)
            });
            let next = target
                .filter(|&id| id != 0)
                .and_then(|id| data.items.iter().find(|(v, _)| v.target == id))
                .map_or(0, |(v, _)| v.tree.key);
            set(self.selected, next);
        }
        set(self.data, data);
    }

    pub(super) fn index(self, key: u64) -> Option<usize> {
        self.data.with_untracked(|d| {
            d.rows
                .iter()
                .position(|row| matches!(*row, Slot::Item(i) if d.items[i].0.tree.key == key))
        })
    }

    #[cfg(test)]
    pub(super) fn edit(self, index: usize) -> write::Edit {
        self.data.with_untracked(|d| d.items[index].1.clone())
    }

    fn list(
        self,
        send: impl Fn(Action) + Clone + 'static,
        inspect: impl Fn(&Variable, bool) -> sapid::Button + Clone + 'static,
    ) -> impl Widget {
        each(self.data.map(|d| vec![d.rows.len().min(WINDOW)]))
            .key(Clone::clone)
            .seed(move |count| {
                let mut body = view().class("dbg-value-list");
                if count == 0 {
                    return body.fill(text().class("dbg-empty").content("No variables in scope"));
                }
                let render = send.clone();
                let tools = inspect.clone();
                body = body.fill(
                    glory::ui::list(
                        self.data.map(|d| d.rows.len()),
                        |i| i,
                        move |_, slot| {
                            let send = render.clone();
                            let inspect = tools.clone();
                            // Preserve the focus of unrelated rows. A recycled
                            // slot still replaces its old action and pause key.
                            each(
                                self.data
                                    .map(move |d| d.row(slot).into_iter().collect::<Vec<_>>()),
                            )
                            .key(Clone::clone)
                            .seed(move |row| {
                                row.widget(self.selected, send.clone(), inspect.clone())
                            })
                        },
                    )
                    .name("Variable tree rows")
                    .height(count as f64 * PITCH)
                    .row_height(PITCH)
                    .overscan(0)
                    .position(self.position)
                    .on_scroll(move |p| set(self.position, p)),
                );
                body
            })
    }
}

impl DebugUi {
    pub fn set_lazy_mode(self, label: &str, detail: &str) {
        let state = self.variables.lazy;
        if !state.with_untracked(|(l, d)| l == label && d == detail) {
            set(state, (label.to_owned(), detail.to_owned()));
        }
    }

    fn lazy_picker(self, send: impl Fn(Action) + 'static) -> impl Widget {
        let state = self.variables.lazy;
        sapid::button()
            .unstyled()
            .class("dbg-lazy-picker")
            .name(state.map(|(label, detail)| {
                if detail.is_empty() {
                    format!("Lazy evaluation · {label}")
                } else if detail.starts_with("Lazy ") && detail.contains(label.as_str()) {
                    // The workbench supplies a complete, already labelled status.
                    detail.clone()
                } else {
                    format!("Lazy evaluation · {label} · {detail}")
                }
            }))
            .fill((
                text().class("dbg-lazy-title").content("Lazy evaluation"),
                text()
                    .class("dbg-lazy-mode")
                    .content(state.map(|(label, _)| label.clone())),
                text().class("glyph dbg-lazy-arrow").content(glyph("down")),
            ))
            .on_press(move || send(Action::Cmd("debugLazyMode".into())))
    }

    pub fn show_variables(self) {
        set(self.sections[3], true);
    }

    pub fn reveal_variable(self, scope: &Scope, key: u64) {
        self.show_variables();
        if key != 0 {
            let Some(index) = self.variables.index(key) else {
                return;
            };
            set(self.variables.selected, key);
            let end = self
                .variables
                .data
                .with_untracked(|d| d.rows.len().saturating_sub(WINDOW));
            set(
                self.variables.position,
                index.saturating_sub(WINDOW / 2).min(end) as f64 * PITCH,
            );
        }
        if let Some(id) = self.variables.node.get_untracked() {
            let _ = scope.action(glory::render::Action::ScrollIntoView(id));
        }
    }

    pub(super) fn variable_section(
        self,
        send: impl Fn(Action) + Clone + 'static,
        inspect: impl Fn(&Variable, bool) -> sapid::Button + Clone + 'static,
    ) -> impl Widget {
        let open = self.sections[3];
        let data = self.variables.data;
        let tool = |label: &'static str, name: &'static str, cmd: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class("dbg-clear")
                .name(name)
                .label(label)
                .on_press(move || send(Action::Cmd(cmd.into())))
        };
        view()
            .class("dbg-section dbg-variables")
            .node_ref(self.variables.node)
            .fill((
                view().class("dbg-heading").fill((
                    sapid::button()
                        .unstyled()
                        .class("dbg-collapse")
                        .name("Variables")
                        .on_press(move || open.revise(|v| *v = !*v))
                        .fill((
                            text()
                                .class("dbg-disclosure")
                                .content(open.map(|v| chevron(*v).to_owned())),
                            text().class("dbg-section-title").content("Variables"),
                            text()
                                .class("dbg-count")
                                .content(data.map(|d| d.items.len().to_string())),
                        )),
                    tool("Find", "Find Variable", "debugVariablesPick").enabled(data.map(|d| {
                        !d.items.is_empty() && d.context.owner.is_some() && !d.context.busy
                    })),
                    tool("Memory…", "Inspect Variable Memory", "debugMemory"),
                )),
                each(open.map(|v| if *v { vec![()] } else { vec![] }))
                    .key(Clone::clone)
                    .seed(move |()| {
                        view().class("dbg-value-list").fill((
                            self.lazy_picker(send.clone()),
                            self.writes.variable_note(),
                            self.variables.list(send.clone(), inspect.clone()),
                        ))
                    }),
            ))
    }
}

fn count(t: &VariableTree, expanded: bool) -> String {
    let total = match (t.named, t.indexed) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
    };
    match total {
        Some(n) if expanded && n > t.loaded => format!("{} / {n}", t.loaded),
        Some(n) if n > 0 => n.to_string(),
        _ if t.more => format!("{}+", t.loaded),
        _ if t.loaded > 0 => t.loaded.to_string(),
        _ => String::new(),
    }
}

impl Row {
    fn action(&self, action: VariableAction) -> Option<Action> {
        let (session, at) = self.context.owner?;
        (!self.context.busy && self.var.allows(action)).then_some(Action::DebugVariable(
            session,
            at,
            self.var.tree.key,
            action,
        ))
    }

    fn footer(&self, send: impl Fn(Action) + 'static) -> sapid::Button {
        let v = &self.var;
        let t = &v.tree;
        let (title, detail, action) = if t.loading {
            ("Loading…", v.name.clone(), None)
        } else if !t.error.is_empty() {
            ("Retry", t.error.clone(), self.action(VariableAction::Retry))
        } else {
            (
                "Load More",
                format!("{}  ·  {}", v.name, count(t, true)),
                self.action(VariableAction::More),
            )
        };
        sapid::button()
            .unstyled()
            .class(if title == "Retry" {
                "dbg-v-page retry"
            } else {
                "dbg-v-page"
            })
            .name(format!("{title} {}", v.name))
            .enabled(action.is_some())
            .on_press(move || {
                if let Some(a) = &action {
                    send(a.clone());
                }
            })
            .fill((
                text().class("dbg-v-page-title").content(title),
                text().class("dbg-frame-source").content(detail),
            ))
    }

    fn widget(
        self,
        selected: Cage<u64>,
        send: impl Fn(Action) + Clone + 'static,
        inspect: impl Fn(&Variable, bool) -> sapid::Button,
    ) -> impl Widget {
        static REGION: AtomicU64 = AtomicU64::new(1);
        if self.footer {
            return view().class("dbg-value-list").fill(self.footer(send));
        }
        let v = &self.var;
        let t = &v.tree;
        let key = t.key;
        let mut row = view().class(selected.map(move |id| {
            if key != 0 && *id == key {
                "dbg-v-row dbg-selected"
            } else {
                "dbg-v-row"
            }
            .to_owned()
        }));
        if let Some((session, at)) = self
            .context
            .owner
            .filter(|_| key != 0 && !self.context.busy)
        {
            let menu = send.clone();
            let id = SemanticId::new(format!(
                "variable-{}",
                REGION.fetch_add(1, Ordering::Relaxed)
            ))
            .unwrap();
            row = row
                .role(Role::Group)
                .name(format!("Variable {}", v.name))
                .semantics(Some(Box::new(Semantics {
                    id: Some(id),
                    context_menu: Some(ContextEditPolicy::Native),
                    ..Default::default()
                })))
                .on(context_menu, move |_| {
                    set(selected, key);
                    menu(Action::DebugVariableMenu(session, at, key));
                });
        }
        let (label, requested) = if !t.lazy {
            ("", VariableAction::Toggle)
        } else if t.loading {
            ("Loading…", VariableAction::Evaluate)
        } else if t.error.is_empty() {
            ("Evaluate", VariableAction::Evaluate)
        } else {
            ("Retry", VariableAction::Retry)
        };
        let contents = (
            text()
                .class("dbg-disclosure")
                .content(if v.expandable && !t.lazy {
                    chevron(v.expanded)
                } else {
                    ""
                }),
            text()
                .class(if v.depth == 0 {
                    "dbg-v-name scope"
                } else {
                    "dbg-v-name"
                })
                .content(v.name.clone()),
            text().class("dbg-v-count").content(if t.lazy {
                label.to_owned()
            } else {
                count(t, v.expanded)
            }),
        );
        let style = Style::new().padding(Edges {
            left: 5. + v.depth.min(6) as f64 * 7.,
            ..Edges::default()
        });
        if v.expandable || t.lazy {
            let a = self.action(requested);
            let activate_variable = send.clone();
            row = row.fill(
                sapid::button()
                    .unstyled()
                    .class("dbg-v-top")
                    .style(style)
                    .name(if t.lazy {
                        format!("{label} {}", v.name)
                    } else {
                        v.name.clone()
                    })
                    .enabled(a.is_some())
                    .on_press(move || {
                        if let Some(a) = &a {
                            set(selected, key);
                            activate_variable(a.clone());
                        }
                    })
                    .fill(contents),
            );
        } else {
            row = row.fill(view().class("dbg-v-top").style(style).fill(contents));
        }
        let mut actions = view().class("dbg-v-actions");
        if v.target != 0 {
            let ready = self.context.owner.is_some() && !self.context.busy;
            actions = actions.fill((
                self.edit
                    .button(format!("Set variable value for {}", v.name), send),
                inspect(v, false).enabled(ready && self.context.data_breakpoints && !t.lazy),
            ));
            if v.inspectable(true) {
                actions = actions.fill(inspect(v, true).enabled(ready && self.context.memory));
            }
        }
        // Keep page errors visible when a palette command leaves the parent
        // in view and the retry footer is hundreds of rows below it.
        let (style, detail) = if !t.error.is_empty() {
            ("dbg-v-detail retry", t.error.clone())
        } else if v.depth == 0 && v.value.is_empty() && v.kind.is_empty() {
            let summary = match (t.named, t.indexed) {
                (Some(n), Some(i)) => format!("{n} named · {i} indexed"),
                (Some(n), None) => format!("{n} named"),
                (None, Some(i)) => format!("{i} indexed"),
                _ if v.expanded => format!("{} loaded", t.loaded),
                _ => "Scope".to_owned(),
            };
            ("dbg-v-detail scope", summary)
        } else {
            let label = match (v.value.is_empty(), v.kind.is_empty()) {
                (false, false) => format!("{}  ·  {}", v.value, v.kind),
                (true, _) => v.kind.clone(),
                _ => v.value.clone(),
            };
            ("dbg-v-detail", label)
        };
        row.fill(actions.fill(text().class(style).selectable(true).content(detail)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::Frame;
    use glory::render::{ContextPoint, ContextSource, Event, NodeId};

    fn branch(key: u64, depth: usize, name: &str) -> Variable {
        Variable {
            target: key,
            depth,
            name: name.into(),
            expandable: true,
            expanded: true,
            tree: VariableTree {
                key,
                indexed: Some(1000),
                loaded: 1,
                more: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn state(variables: Vec<Variable>) -> Snapshot {
        Snapshot {
            phase: Phase::Paused,
            thread: Some(0),
            frame: Some(0),
            stop_id: 13,
            session_id: 4,
            frames: vec![Frame::default()],
            supports_set_variable: true,
            variables,
            ..Default::default()
        }
    }

    fn mount(app: &glory::App, s: &Snapshot) -> (DebugUi, Cage<Vec<Action>>) {
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        ui.variables.update(s);
        app.mount(ui.variable_section(
            move |a| events.revise(|v| v.push(a)),
            |_, _| sapid::button().label("Inspect"),
        ))
        .unwrap();
        (ui, events)
    }

    fn find(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut nodes = tree.roots().to_vec();
        while let Some(id) = nodes.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return Some(id);
            }
            nodes.extend_from_slice(&node.children);
        }
        None
    }

    fn named(app: &glory::App, name: &str) -> NodeId {
        find(app, name).unwrap_or_else(|| panic!("missing {name}"))
    }

    #[test]
    fn pagers_follow_descendants_and_address_their_actual_parent() {
        let app = glory::App::memory();
        let mut s = state(vec![
            branch(44, 0, "a"),
            branch(27, 1, "b"),
            Variable {
                name: "c".into(),
                depth: 2,
                tree: VariableTree {
                    key: 5,
                    ..Default::default()
                },
                ..Default::default()
            },
        ]);
        let at = s.paused_at().unwrap();
        let (ui, events) = mount(&app, &s);
        assert!(ui.variables.data.with_untracked(|d| d.rows
            == [
                Slot::Item(0),
                Slot::Item(1),
                Slot::Item(2),
                Slot::Footer(1),
                Slot::Footer(0)
            ]));
        assert_eq!(count(&s.variables[0].tree, true), "1 / 1000");
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        let old = named(&app, "Load More b");
        press("a");
        press("Load More b");
        press("Load More a");
        s.variables[1].tree.key = 28;
        s.variables[1].tree.loading = true;
        ui.variables.update(&s);
        app.flush().unwrap();
        assert!(!app.dispatch(old, Event::Activate).unwrap());
        assert!(!press("Loading… b"));
        press("b"); // Expanded parents remain collapsible during a request.
        s.variables[1].tree.loading = false;
        s.variables[1].tree.error = "Timed out".into();
        s.variables[1].tree.key = 29;
        ui.variables.update(&s);
        app.flush().unwrap();
        press("Retry b");
        assert!(find(&app, "Load More b").is_none());
        assert!(
            events.get_untracked()
                == [
                    Action::DebugVariable(4, at, 44, VariableAction::Toggle),
                    Action::DebugVariable(4, at, 27, VariableAction::More),
                    Action::DebugVariable(4, at, 44, VariableAction::More),
                    Action::DebugVariable(4, at, 28, VariableAction::Toggle),
                    Action::DebugVariable(4, at, 29, VariableAction::Retry),
                ]
        );
        // Finishing "a" and entering a sibling close all pending pagers.
        s.variables.push(branch(400, 0, "d"));
        ui.variables.update(&s);
        assert_eq!(ui.variables.index(400), Some(5));
    }

    #[test]
    fn lazy_actions_use_the_snapshot_key_and_menu_identity() {
        let app = glory::App::memory();
        let mut s = state(vec![Variable {
            target: 73,
            name: "result".into(),
            has_parent: true,
            depth: 1,
            tree: VariableTree {
                key: 55,
                lazy: true,
                full_value: Some("not rendered".into()),
                ..Default::default()
            },
            ..Default::default()
        }]);
        let at = s.paused_at().unwrap();
        let (ui, events) = mount(&app, &s);
        assert!(
            ui.variables
                .data
                .with_untracked(|d| d.items[0].0.tree.full_value.is_none())
        );
        let activate_variable = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        activate_variable("Find Variable");
        let id = named(&app, "Evaluate result");
        let menu = named(&app, "Variable result");
        app.dispatch(
            menu,
            Event::ContextMenu {
                from: id,
                source: ContextSource::Pointer,
                point: ContextPoint { x: 9., y: 10. },
            },
        )
        .unwrap();
        activate_variable("Evaluate result");
        s.variables[0].tree.key = 56;
        s.variables[0].tree.loading = true;
        ui.variables.update(&s);
        app.flush().unwrap();
        assert!(!app.dispatch(id, Event::Activate).unwrap());
        assert!(!activate_variable("Loading… result"));
        assert_eq!(ui.variables.selected.get_untracked(), 56);
        s.variables[0].tree.error = "Timeout".into();
        s.variables[0].tree.loading = false;
        s.variables[0].tree.key = 57;
        ui.variables.update(&s);
        app.flush().unwrap();
        activate_variable("Retry result");
        s.motion_pending = true;
        ui.variables.update(&s);
        app.flush().unwrap();
        assert!(!activate_variable("Retry result"));
        assert!(
            events.get_untracked()
                == [
                    Action::Cmd("debugVariablesPick".into()),
                    Action::DebugVariableMenu(4, at, 55),
                    Action::DebugVariable(4, at, 55, VariableAction::Evaluate),
                    Action::DebugVariable(4, at, 57, VariableAction::Retry),
                ]
        );
    }

    #[test]
    fn mode_is_available_without_a_session_and_updates_without_recycling_the_tree() {
        let app = glory::App::memory();
        let (ui, events) = mount(&app, &Snapshot::default());
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        assert!(press("Lazy evaluation · Auto · Off"));
        ui.variables.update(&state(vec![branch(11, 0, "locals")]));
        app.flush().unwrap();
        let list = named(&app, "Variable tree rows");
        let description =
            "Lazy variables · On · Temporary override · Getters may run automatically";
        ui.set_lazy_mode("On", description);
        app.flush().unwrap();
        assert_eq!(list, named(&app, "Variable tree rows"));
        assert!(press(description));
        press("Variables");
        app.flush().unwrap();
        assert!(find(&app, description).is_none());
        ui.set_lazy_mode("Off", "Evaluate manually");
        ui.show_variables();
        app.flush().unwrap();
        assert!(press("Lazy evaluation · Off · Evaluate manually"));
        assert!(events.get_untracked() == vec![Action::Cmd("debugLazyMode".into()); 3]);
    }

    #[test]
    fn long_mode_details_keep_the_picker_and_variable_tools_in_the_narrow_sidebar() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 500, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/debug.css")
        ));
        let app = win.app();
        let ui = DebugUi::new(app.scope());
        let detail = format!("Lazy variables · Auto · On · {}", "settings".repeat(100));
        ui.set_lazy_mode("Auto · On", &detail);
        ui.variables.update(&state(vec![branch(1, 0, "locals")]));
        win.mount(
            view().class("workbench debugging").fill(
                view()
                    .class("sidebar")
                    .fill(ui.variable_section(|_| {}, |_, _| sapid::button().label("Inspect"))),
            ),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let bounds = |name| {
            let (tx, rx) = std::sync::mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |reply| {
                    if let Ok(QueryValue::Bounds(r)) = reply {
                        tx.send(r).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let find = bounds("Find Variable");
        let memory = bounds("Inspect Variable Memory");
        let picker = bounds(&detail);
        let list = bounds("Variable tree rows");
        assert!(find.width > 20. && find.x + find.width <= memory.x + 1.);
        assert!(memory.width > 42. && memory.x + memory.width <= 250.);
        assert!(
            picker.width > 190. && picker.x + picker.width <= 250. && picker.height >= 22.,
            "{picker:?}"
        );
        assert!(
            memory.y + memory.height <= picker.y + 1. && picker.y + picker.height <= list.y + 1.,
            "{memory:?} {picker:?} {list:?}"
        );
    }

    #[test]
    fn reveal_reopens_the_section_and_mounts_a_distant_key_without_mounting_the_array() {
        let app = glory::App::memory();
        let mut s = state(
            (1..=2000)
                .map(|key| Variable {
                    name: format!("[{key}]"),
                    depth: 1,
                    expandable: true,
                    tree: VariableTree {
                        key,
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
        );
        let (ui, events) = mount(&app, &s);
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        assert!(find(&app, "[1500]").is_none());
        press("Variables");
        app.flush().unwrap();
        assert!(find(&app, "Variable tree rows").is_none());
        ui.reveal_variable(app.scope(), 1500);
        app.flush().unwrap();
        assert!(find(&app, "[1]").is_none());
        press("[1500]");
        assert!(
            events.get_untracked()
                == [Action::DebugVariable(
                    4,
                    s.paused_at().unwrap(),
                    1500,
                    VariableAction::Toggle
                )]
        );
        s.stop_id += 1;
        ui.variables.update(&s);
        app.flush().unwrap();
        assert_eq!(ui.variables.position.get_untracked(), 0.);
        assert_eq!(ui.variables.selected.get_untracked(), 0);
        assert!(find(&app, "[1]").is_some());
    }
}
