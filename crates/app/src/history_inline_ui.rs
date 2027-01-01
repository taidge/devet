//! File actions inside a graph are scoped to one expansion, even when
//! separate commits or comparison ranges contain the same path.
use super::*;

pub(super) fn expand(
    icons: ProductIcons,
    open: bool,
    group: String,
    action: Git,
    send: impl Fn(Action) + 'static,
) -> sapid::Button {
    let verb = if open { "Collapse" } else { "Expand" };
    sapid::button()
        .unstyled()
        .class("history-expand")
        .name(format!("{verb} {group}"))
        .fill(artwork::disclosure(icons, open))
        .pressed(open)
        .on_press(move || send(Action::Scm(action.clone())))
}

impl ScmUi {
    pub(super) fn history_child(
        self,
        item: &Item,
        send: &(impl Fn(Action) + Clone + 'static),
    ) -> Option<glory::ui::View> {
        let Action::Scm(action) = &item.action else {
            return None;
        };
        let mut row = view().class(if item.active {
            "history-row history-inline history-head"
        } else {
            "history-row history-inline"
        });
        let group = match action {
            Git::HistoryInline { commit: index, .. }
            | Git::HistoryInlineNote(_, index, _)
            | Git::HistoryInlineMore(_, index, _) => {
                if let Some(graph) = self
                    .history_graph
                    .with_untracked(|rows| rows.get(*index).map(|g| lanes(g, None)))
                {
                    row = row.fill(graph);
                }
                format!("commit {}", index + 1)
            }
            Git::RangeInline { direction, .. }
            | Git::RangeInlineNote(_, direction, _)
            | Git::RangeInlineMore(_, direction, _) => {
                row = row.fill(self.direction_lane(*direction, false));
                direction.label().to_owned()
            }
            _ => return None,
        };
        let label = item.label.replace(char::is_control, "�");
        let detail = item.detail.replace(char::is_control, "�");
        if matches!(
            action,
            Git::HistoryInlineNote(..) | Git::RangeInlineNote(..)
        ) {
            // Loading, empty and failed reads must not introduce an action.
            return Some(
                row.fill(
                    view()
                        .class(if item.icon == "error" {
                            "history-child-note error"
                        } else {
                            "history-child-note"
                        })
                        .name(format!("{label} · {group}"))
                        .fill((
                            text().class("history-subject").content(label),
                            text().class("history-info").content(detail),
                        )),
                ),
            );
        }
        let primary = send.clone();
        let action_value = item.action.clone();
        let main = sapid::button()
            .unstyled()
            .class("history-entry")
            .on_press(move || primary(action_value.clone()));
        if let Git::HistoryInline { open, .. } | Git::RangeInline { open, .. } = action {
            let name = |open: bool| {
                let verb = match (open, item.icon.as_str()) {
                    (false, _) => "Diff",
                    (true, "D") => "Open read-only version before deletion",
                    (true, _) => "Open read-only history version",
                };
                format!("{verb} · {group} · {detail}")
            };
            let mut other = action.clone();
            if let Git::HistoryInline { open, .. } | Git::RangeInline { open, .. } = &mut other {
                *open = !*open;
            }
            let alternate = send.clone();
            row = row.fill((
                view().class("history-child-icons").fill((
                    self.artwork()
                        .snapshot(&detail, item.icon.chars().next().unwrap_or(' ')),
                    text()
                        .class(format!("history-child-kind kind-{}", item.icon))
                        .content(item.icon.clone()),
                )),
                main.name(name(*open)).fill((
                    text().class("history-subject").content(label),
                    text().class("history-info").content(detail.clone()),
                )),
                sapid::button()
                    .unstyled()
                    .class("history-child-alt")
                    .name(name(!*open))
                    .fill(if *open {
                        product::symbol(self.icons, "git-compare", "Diff")
                    } else {
                        product::symbol(self.icons, "go-to-file", "Open")
                    })
                    .on_press(move || alternate(Action::Scm(other.clone()))),
            ));
        } else {
            row = row.fill((
                text().class("history-child-kind").content("…"),
                main.name(format!("Load more files for {group}")).fill((
                    text().class("history-subject kind-more").content(label),
                    text().class("history-info").content(detail),
                )),
            ));
        }
        Some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, NodeId, Props, Query, QueryValue, Rect};

    fn named(app: &glory::App, name: &str) -> NodeId {
        let tree = app.tree();
        let mut nodes = tree.roots().to_vec();
        while let Some(id) = nodes.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return id;
            }
            nodes.extend_from_slice(&node.children);
        }
        panic!("missing {name}")
    }

    fn pick(index: usize, token: u64, file: usize, open: bool) -> Git {
        Git::HistoryInline {
            view: 27,
            commit: index,
            token,
            file,
            open,
        }
    }

    fn entries(token: u64) -> Vec<Item> {
        let row = |icon: &str, label: &str, detail: &str, action| Item {
            icon: icon.into(),
            label: label.into(),
            detail: detail.into(),
            active: icon == "M",
            depth: 0,
            action: Action::Scm(action),
        };
        vec![
            row("merge-open", "Merge", "aaa", Git::HistoryEntry(27, 0)),
            row("M", "same.rs", "src/same.rs", pick(0, token, 81, false)),
            row("D", "prior.rs", "temp/prior.rs", pick(0, token, 84, true)),
            row(
                "more",
                "More files",
                "8 remaining",
                Git::HistoryInlineMore(27, 0, token),
            ),
            row("commit-open", "Start", "bbb", Git::HistoryEntry(27, 1)),
            row("A", "same.rs", "src/same.rs", pick(1, 11, 3, true)),
            row(
                "error",
                "Unable to load changes",
                "git read failure",
                Git::HistoryInlineNote(27, 1, 11),
            ),
        ]
    }

    #[test]
    fn graph_actions_keep_the_correct_group_and_original_file_across_reopens() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let mut closed = entries(9);
        closed.truncate(1);
        closed[0].icon = "merge".into();
        set(ui.history_rows, closed.clone());
        app.mount(ui.history_items(move |a| events.revise(|calls| calls.push(a))))
            .unwrap();
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        press("Expand commit 1 · Merge");
        set(ui.history_rows, entries(9));
        app.flush().unwrap();
        press("Merge · aaa");
        press("Pin commit 1 · Merge");
        press("Diff · commit 1 · src/same.rs");
        press("Open read-only history version · commit 1 · src/same.rs");
        press("Open read-only version before deletion · commit 1 · temp/prior.rs");
        press("Diff · commit 1 · temp/prior.rs");
        press("Load more files for commit 1");
        press("Open read-only history version · commit 2 · src/same.rs");
        press("Diff · commit 2 · src/same.rs");
        let note = named(&app, "Unable to load changes · commit 2");
        assert!(matches!(
            app.tree().node(note).unwrap().descriptor.view().props,
            Props::View
        ));
        press("Collapse commit 1 · Merge");
        set(ui.history_rows, closed);
        app.flush().unwrap();
        press("Expand commit 1 · Merge");
        set(ui.history_rows, entries(15));
        app.flush().unwrap();
        press("Diff · commit 1 · src/same.rs");
        let expected = [
            Git::HistoryExpand(27, 0, true),
            Git::HistoryEntry(27, 0),
            Git::HistoryPick(27, 0, String::new()),
            pick(0, 9, 81, false),
            pick(0, 9, 81, true),
            pick(0, 9, 84, true),
            pick(0, 9, 84, false),
            Git::HistoryInlineMore(27, 0, 9),
            pick(1, 11, 3, true),
            pick(1, 11, 3, false),
            Git::HistoryExpand(27, 0, false),
            Git::HistoryExpand(27, 0, true),
            pick(0, 15, 81, false),
        ];
        assert!(events.get_untracked() == expected.map(Action::Scm));
    }

    #[test]
    fn children_continue_the_parent_lanes_and_fit_a_narrow_graph() {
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
        let mut items = entries(9);
        items[1].label = "src/长文件名".repeat(30);
        set(ui.history_rows, items);
        set(
            ui.history_graph,
            vec![
                GraphRow {
                    node: 0,
                    incoming: vec![0],
                    outgoing: vec![0, 5, 6],
                    parents: vec![0, 5],
                },
                GraphRow {
                    node: 5,
                    incoming: vec![0, 5, 6],
                    outgoing: vec![0],
                    parents: vec![0],
                },
            ],
        );
        win.mount(
            view().class("workbench scm").fill(
                view().class("body").fill(
                    view().class("sidebar").fill(
                        view().class("scm-pane history-mode").fill(
                            view()
                                .class("scm-working")
                                .fill(view().class("history-view").fill(ui.history_items(|_| {}))),
                        ),
                    ),
                ),
            ),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let query = |q| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(q, move |reply| {
                    let _ = tx.send(reply.unwrap());
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let rect = |id| -> Rect {
            let QueryValue::Bounds(r) = query(Query::Bounds(id)) else {
                panic!("missing bounds")
            };
            r
        };
        let bounds = |name| rect(named(app, name));
        settle();
        let arrow = "Collapse commit 1 · Merge";
        let alt = "Open read-only history version · commit 1 · src/same.rs";
        let expand = bounds(arrow);
        let title = bounds("Merge · aaa");
        let pin = bounds("Pin commit 1 · Merge");
        let file = bounds("Diff · commit 1 · src/same.rs");
        let open = bounds(alt);
        assert!(expand.width >= 18. && expand.x + expand.width <= title.x + 1.);
        assert!(
            title.width > 94. && title.x + title.width <= pin.x + 1. && pin.x + pin.width <= 250.
        );
        assert!(
            (file.x - title.x).abs() < 1.
                && file.width >= 85.
                && file.x + file.width <= open.x + 1.
                && open.x + open.width <= 250.
        );
        assert!((file.y - title.y - 48.).abs() < 1.);
        assert!((bounds("Start · bbb").y - title.y - 192.).abs() < 1.);
        let lanes = {
            let tree = app.tree();
            let mut stack = tree.roots().to_vec();
            let mut ids = Vec::new();
            while let Some(id) = stack.pop() {
                let node = tree.node(id).unwrap();
                if node
                    .descriptor
                    .view()
                    .classes
                    .iter()
                    .any(|c| c.split_whitespace().any(|part| part == "history-lane"))
                {
                    ids.push(id);
                }
                stack.extend_from_slice(&node.children);
            }
            ids
        };
        let full: Vec<_> = lanes
            .into_iter()
            .map(rect)
            .filter(|r| r.height == 48.)
            .collect();
        // Three children with lanes 0 and 5, two children with lane 0.
        // Lane 6 is represented by the same overflow marker as the parent.
        assert_eq!(full.len(), 8);
        for name in [arrow, alt, "Load more files for commit 1"] {
            let id = named(app, name);
            app.scope()
                .action(glory::render::Action::Focus(id))
                .unwrap();
            settle();
            assert!(matches!(query(Query::Focus(id)), QueryValue::Focus(true)));
        }
    }
}
