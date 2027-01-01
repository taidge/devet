//! Commit selection is independent of the normal open-against-parent action.
//! Remount only the auxiliary button when a comparison changes, so the lanes,
//! focused primary entry and scroll host remain stable.
use super::*;

fn short(oid: &str) -> String {
    oid.chars().take(8).collect()
}

fn subject(value: &str) -> String {
    if value.trim().is_empty() {
        "(no subject)".to_owned()
    } else {
        value.replace(char::is_control, " ")
    }
}

fn endpoint(prefix: &'static str, oid: &str, title: &str) -> impl Widget + use<> {
    let hash = short(oid);
    let label = subject(title);
    view()
        .class("history-endpoint")
        .name(format!("{prefix} {hash} · {label}"))
        .fill((
            text().class("history-end").content(prefix),
            text().class("history-oid").content(hash).selectable(true),
            text().class("history-tip").content(label).selectable(true),
        ))
}

impl ScmUi {
    pub(super) fn history_pick(
        self,
        view_id: u64,
        index: usize,
        title: String,
        send: impl Fn(Action) + Clone + 'static,
    ) -> impl Widget {
        // History rows can survive a new pin or clear. Include the expected
        // base in the child key and callback, never read a newer base on press.
        each(self.comparison.map(move |v| {
            if !v.base.is_empty() && v.view_id != view_id {
                return vec![];
            }
            vec![(v.base.clone(), !v.base.is_empty() && v.index == Some(index))]
        }))
        .key(Clone::clone)
        .seed(move |(base, pinned)| {
            let (label, name, class) = if pinned {
                ("Clear", "Clear pinned commit", "history-pick pinned")
            } else if base.is_empty() {
                ("Pin", "Pin commit", "history-pick")
            } else {
                ("Diff", "Compare with commit", "history-pick target")
            };
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class(class)
                .name(format!("{name} {} · {}", index + 1, subject(&title)))
                .fill(product::symbol(
                    self.icons,
                    if pinned {
                        "pinned"
                    } else if base.is_empty() {
                        "pin"
                    } else {
                        "git-compare"
                    },
                    label,
                ))
                .on_press(move || {
                    let command = if pinned {
                        Git::HistoryClear(view_id, base.clone())
                    } else {
                        Git::HistoryPick(view_id, index, base.clone())
                    };
                    send(Action::Scm(command));
                })
        })
    }

    pub(super) fn history_comparison(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        each(self.comparison.map(|v| {
            if v.base.is_empty() {
                vec![]
            } else {
                vec![v.clone()]
            }
        }))
        .key(Clone::clone)
        .seed(move |v| {
            let pair = !v.target.is_empty();
            let view_id = v.view_id;
            let mut tools = view().class("history-compare-tools").fill((
                text().class("history-compare-title").content(if pair {
                    "Comparison"
                } else {
                    "Pinned base"
                }),
                view().class("spacer"),
            ));
            if pair {
                let swap = send.clone();
                tools = tools.fill(
                    sapid::button()
                        .unstyled()
                        .class("history-compare-swap")
                        .name("Swap comparison direction")
                        .fill(product::symbol(self.icons, "arrow-swap", "Swap"))
                        .on_press(move || swap(Action::Scm(Git::HistorySwap(view_id)))),
                );
            }
            let clear = send.clone();
            let base = v.base.clone();
            tools = tools.fill(
                sapid::button()
                    .unstyled()
                    .class("history-compare-clear")
                    .name("Clear commit comparison")
                    .fill(product::symbol(self.icons, "close", "Clear"))
                    .on_press(move || clear(Action::Scm(Git::HistoryClear(view_id, base.clone())))),
            );
            let mut panel = view()
                .class("history-compare")
                .name("Git commit comparison")
                .fill((tools, endpoint("From", &v.base, &v.subject)));
            if pair {
                panel = panel.fill(endpoint("To", &v.target, &v.target_subject));
            }
            panel
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, Query, QueryValue, Rect};

    fn find(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend_from_slice(&node.children);
        }
        None
    }

    fn named(app: &glory::App, name: &str) -> NodeId {
        find(app, name).unwrap_or_else(|| panic!("missing {name}"))
    }

    fn entries(view_id: u64) -> Vec<Item> {
        [("commit", "Start"), ("merge", "Finish")]
            .into_iter()
            .enumerate()
            .map(|(index, (icon, label))| Item {
                icon: icon.into(),
                label: label.into(),
                detail: format!("revision {index}"),
                depth: 0,
                active: index == 0,
                action: Action::Scm(Git::HistoryEntry(view_id, index)),
            })
            .collect()
    }
    fn panel(ui: ScmUi, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        view()
            .class("history-view")
            .fill((ui.history_comparison(send.clone()), ui.history_items(send)))
    }

    #[test]
    fn pin_and_repin_rebind_even_when_the_commit_items_are_unchanged() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        set(ui.history_rows, entries(17));
        app.mount(panel(ui, move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        let primary = named(&app, "Start · revision 0");
        let list = ui.history_node.get_untracked().unwrap();
        assert!(find(&app, "Git commit comparison").is_none());
        press("Pin commit 1 · Start");
        let first = "12345678".repeat(5);
        let second = "87654321".repeat(5);
        let mut state = CompareView {
            view_id: 17,
            base: first.clone(),
            index: Some(0),
            subject: "Start".into(),
            ..Default::default()
        };
        set(ui.comparison, state.clone());
        app.flush().unwrap();
        assert!(find(&app, "Pin commit 1 · Start").is_none());
        assert!(find(&app, "Swap comparison direction").is_none());
        assert_eq!(primary, named(&app, "Start · revision 0"));
        press("Start · revision 0");
        press("Clear pinned commit 1 · Start");
        press("Compare with commit 2 · Finish");
        // Same Diff label and same graph, different full expected base.
        state.base = second.clone();
        state.index = None;
        set(ui.comparison, state.clone());
        app.flush().unwrap();
        press("Compare with commit 2 · Finish");
        press("Clear commit comparison");
        let mut file = entries(18).remove(0);
        file.icon = "M".into();
        state.view_id = 18;
        state.target = first.clone();
        state.target_subject = "Finish".into();
        set(ui.comparison, state);
        set(ui.history_rows, vec![file]);
        app.flush().unwrap();
        assert!(find(&app, "Compare with commit 1 · Start").is_none());
        press("Swap comparison direction");
        press("Clear commit comparison");
        set(ui.comparison, CompareView::default());
        set(ui.history_rows, entries(19));
        app.flush().unwrap();
        press("Pin commit 2 · Finish");
        assert_eq!(ui.history_node.get_untracked(), Some(list));
        assert!(find(&app, "Git commit comparison").is_none());
        assert!(
            calls.get_untracked()
                == [
                    Action::Scm(Git::HistoryPick(17, 0, String::new())),
                    Action::Scm(Git::HistoryEntry(17, 0)),
                    Action::Scm(Git::HistoryClear(17, first.clone())),
                    Action::Scm(Git::HistoryPick(17, 1, first)),
                    Action::Scm(Git::HistoryPick(17, 1, second.clone())),
                    Action::Scm(Git::HistoryClear(17, second.clone())),
                    Action::Scm(Git::HistorySwap(18)),
                    Action::Scm(Git::HistoryClear(18, second)),
                    Action::Scm(Git::HistoryPick(19, 1, String::new())),
                ]
        );
    }

    #[test]
    fn long_subjects_leave_room_for_comparison_actions_and_wide_lanes() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            include_str!("../ui/scm.css"),
            include_str!("../ui/overview.css"),
            include_str!("../ui/history.css")
        ));
        let app = win.app();
        let ui = ScmUi::new(app.scope());
        let long = "長い変更 · ".repeat(50) + "末尾";
        let mut items = entries(24);
        items[1].label = long.clone();
        set(ui.history_rows, items);
        set(
            ui.history_graph,
            vec![
                GraphRow {
                    node: 0,
                    incoming: vec![],
                    outgoing: vec![0],
                    parents: vec![0],
                },
                GraphRow {
                    node: 5,
                    incoming: vec![0, 5, 6],
                    outgoing: vec![],
                    parents: vec![],
                },
            ],
        );
        let mut state = CompareView {
            view_id: 24,
            base: "abcdef01".repeat(5),
            index: Some(0),
            subject: long.clone(),
            ..Default::default()
        };
        set(ui.comparison, state.clone());
        win.mount(
            view().class("workbench scm").fill(
                view().class("body").fill(
                    view().class("sidebar").fill(
                        view()
                            .class("scm-pane history-mode")
                            .fill(view().class("scm-working").fill(panel(ui, |_| {}))),
                    ),
                ),
            ),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let query = |q| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(q, move |v| {
                    let _ = tx.send(v.unwrap());
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let bounds = |name: &str| -> Rect {
            let QueryValue::Bounds(rect) = query(Query::Bounds(named(app, name))) else {
                panic!("missing bounds")
            };
            rect
        };
        settle();
        let pick = format!("Compare with commit 2 · {long}");
        let first = bounds("Start · revision 0");
        let subject = bounds(&format!("{long} · revision 1"));
        let diff = bounds(&pick);
        assert!(
            (subject.y - first.y - 48.).abs() < 1. && subject.width > 94.,
            "{subject:?}"
        );
        assert!(
            subject.x + subject.width <= diff.x + 1.
                && diff.x + diff.width <= 250.
                && diff.width >= 36.,
            "{diff:?}"
        );
        let id = named(app, &pick);
        app.scope()
            .action(glory::render::Action::Focus(id))
            .unwrap();
        settle();
        assert!(matches!(query(Query::Focus(id)), QueryValue::Focus(true)));
        state.target = "ff123456".repeat(5);
        state.target_subject = long.clone();
        set(ui.comparison, state);
        set(ui.history_rows, vec![]);
        settle();
        let from = bounds(&format!("From abcdef01 · {long}"));
        let to = bounds(&format!("To ff123456 · {long}"));
        let swap = bounds("Swap comparison direction");
        let clear = bounds("Clear commit comparison");
        assert!(from.y + from.height <= to.y + 1. && to.x + to.width <= 250.);
        assert!(swap.x + swap.width <= clear.x + 1. && clear.x + clear.width <= 250.);
    }
}
