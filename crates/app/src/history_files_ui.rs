//! Snapshot controls. Keep these outside the scroll host so the graph and
//! files share a stable node and an identical 48px vertical step.
use super::*;
use std::path::Path;

impl ScmUi {
    pub(super) fn history_header(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let back = send.clone();
        let reveal = send.clone();
        let graph = |class: &'static str| {
            self.history_back
                .map(move |files| if *files { "hidden" } else { class }.to_owned())
        };
        view().class("scm-subhead").fill((
            sapid::button()
                .unstyled()
                .class(
                    self.history_back
                        .map(|files| if *files { "history-back" } else { "hidden" }.to_owned()),
                )
                .name("Back to Commits")
                .fill(product::symbol(self.icons, "arrow-left", glyph("back")))
                .on_press(move || back(Action::Scm(Git::HistoryBack))),
            text().class("history-title").content(self.history_title),
            sapid::button()
                .unstyled()
                .class(graph("history-reveal-head"))
                .name("Reveal current commit (HEAD)")
                .label("HEAD")
                .on_press(move || reveal(Action::Cmd("gitHistoryHead".into()))),
            sapid::button()
                .unstyled()
                .class(graph("history-filter"))
                .name("Filter History by Branch or Tag")
                .fill((
                    product::symbol(self.icons, "git-branch", ""),
                    text()
                        .class("history-filter-label")
                        .content(self.history_filter),
                    artwork::disclosure(self.icons, true),
                ))
                .on_press(move || send(Action::Cmd("gitHistoryFilter".into()))),
        ))
    }

    pub(super) fn history_tools(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let tree = self.history_tree;
        let command = |cmd: &'static str, name: &'static str, label: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class("history-tool")
                .name(name)
                .fill(artwork::control(self.icons, cmd, label))
                .on_press(move || send(Action::Cmd(cmd.into())))
        };
        let mode = |as_tree| {
            tree.map(move |v| {
                if *v == as_tree {
                    "history-tool mode selected"
                } else {
                    "history-tool mode"
                }
                .to_owned()
            })
        };
        view()
            .name("History file actions")
            .class(
                self.history_back
                    .map(|v| if *v { "history-tools" } else { "hidden" }.to_owned()),
            )
            .fill((
                command("gitHistoryList", "View history changes as list", "List")
                    .class(mode(false))
                    .pressed(tree.map(|v| !*v)),
                command("gitHistoryTree", "View history changes as tree", "Tree")
                    .class(mode(true))
                    .pressed(tree),
                view().class("spacer"),
                command(
                    "gitHistoryCollapse",
                    "Collapse all history folders",
                    "Collapse",
                )
                .enabled(tree),
                command("gitHistoryExpand", "Expand all history folders", "Expand").enabled(tree),
                command("gitHistoryReveal", "Reveal selected history file", "Reveal"),
            ))
    }
}

/// Pin the original snapshot and file index even when the visible order is
/// compacted or sorted. The adjacent primary action still opens its patch.
pub(super) fn open(
    icons: ProductIcons,
    id: u64,
    index: usize,
    deleted: bool,
    path: String,
    send: impl Fn(Action) + 'static,
) -> sapid::Button {
    let (class, label, description) = if deleted {
        (
            "history-open deleted",
            "Open prior",
            "Open read-only version before deletion",
        )
    } else {
        ("history-open", "Open", "Open read-only history version")
    };
    sapid::button()
        .unstyled()
        .class(class)
        .name(format!("{description} · {path}"))
        .fill(product::symbol(
            icons,
            if deleted { "" } else { "go-to-file" },
            label,
        ))
        .on_press(move || send(Action::Scm(Git::HistoryOpen(id, index))))
}

pub(super) fn indent(depth: usize) -> impl Widget {
    // Limit visual indentation only. The full repository-relative path
    // remains available to both callbacks and accessibility names.
    view()
        .class("history-indent")
        .style(Style::new().width(Length::Px(depth.min(6) as f64 * 9.)))
}

pub(super) fn folder(
    art: ScmIcons,
    id: u64,
    path: &Path,
    item: &Item,
    send: impl Fn(Action) + Clone + 'static,
) -> glory::ui::View {
    let expanded = item.icon == "folder-open";
    let verb = if expanded { "Collapse" } else { "Expand" };
    let name = path.to_string_lossy().replace(char::is_control, "�");
    let button = |diff| {
        let send = send.clone();
        let path = path.to_path_buf();
        sapid::button()
            .unstyled()
            .on_press(move || send(Action::Scm(Git::HistoryFolder(id, path.clone(), diff))))
    };
    view().class("history-row history-folder").fill((
        indent(item.depth),
        button(false)
            .class("history-folder-main")
            .name(format!("{verb} history folder {name}, {}", item.detail))
            .pressed(expanded)
            .fill((
                art.folder(path, expanded),
                text()
                    .class("history-folder-name")
                    .content(item.label.replace(char::is_control, "�")),
                text()
                    .class("history-folder-count")
                    .content(item.detail.clone()),
            )),
        button(true)
            .class("history-folder-diff")
            .name(format!("View history diff for folder {name}"))
            .fill(product::symbol(art.product, "git-compare", "Diff")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, Props, Query, QueryValue, Rect};
    use std::path::PathBuf;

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

    fn files(id: u64) -> Vec<Item> {
        let folder = |path: &str, open: bool, depth| Item {
            icon: if open { "folder-open" } else { "folder" }.into(),
            label: "shared/长目录".repeat(5),
            detail: "12 files".into(),
            depth,
            active: false,
            action: Action::Scm(Git::HistoryFolder(id, PathBuf::from(path), false)),
        };
        vec![
            folder("left/shared", false, 0),
            folder("right/shared", true, 1),
            Item {
                icon: "R".into(),
                label: "重命名.rs".into(),
                detail: format!("before.rs → {}重命名.rs", "right/shared/".repeat(10)),
                depth: 2,
                active: true,
                action: Action::Scm(Git::HistoryEntry(id, 34)),
            },
            folder("deep/path", false, usize::MAX),
            Item {
                icon: "D".into(),
                label: "removed.rs".into(),
                detail: "deep/path/removed.rs".into(),
                depth: usize::MAX,
                active: false,
                action: Action::Scm(Git::HistoryEntry(id, 5)),
            },
        ]
    }

    fn panel(ui: ScmUi, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        view().class("history-view").fill((
            ui.history_header(send.clone()),
            ui.history_tools(send.clone()),
            ui.history_items(send),
        ))
    }

    #[test]
    fn switching_modes_and_snapshots_keeps_the_host_and_rebinds_directory_actions() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        assert!(!ui.history_tree.get_untracked());
        set(ui.history_back, true);
        set(ui.history_rows, files(3));
        app.mount(panel(ui, move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let host = ui.history_node.get_untracked().unwrap();
        let press = |name, enabled| {
            let id = named(&app, name);
            assert_eq!(
                matches!(app.tree().node(id).unwrap().descriptor.view().props,Props::Button(v) if v.enabled),
                enabled,
                "{name}"
            );
            app.dispatch(id, Event::Activate).unwrap();
        };
        press("Collapse all history folders", false);
        press("Expand all history folders", false);
        press("View history changes as tree", true);
        set(ui.history_tree, true);
        app.flush().unwrap();
        press("Expand history folder left/shared, 12 files", true);
        press("View history diff for folder right/shared", true);
        let deleted = "Open read-only version before deletion · deep/path/removed.rs";
        press(deleted, true);
        let items = files(4);
        let file = format!("{} · {}", items[2].label, items[2].detail);
        let open = format!("Open read-only history version · {}", items[2].detail);
        set(ui.history_rows, items);
        app.flush().unwrap();
        press("Collapse history folder right/shared, 12 files", true);
        press("View history diff for folder left/shared", true);
        press(&file, true);
        press(&open, true);
        press("removed.rs · deep/path/removed.rs", true);
        press(deleted, true);
        press("Collapse all history folders", true);
        press("Expand all history folders", true);
        press("Reveal selected history file", true);
        press("View history changes as list", true);
        set(ui.history_tree, false);
        set(ui.history_back, false);
        app.flush().unwrap();
        press("Reveal current commit (HEAD)", true);
        press("Filter History by Branch or Tag", true);
        assert_eq!(ui.history_node.get_untracked(), Some(host));
        assert!(
            calls.get_untracked()
                == [
                    Action::Cmd("gitHistoryTree".into()),
                    Action::Scm(Git::HistoryFolder(3, "left/shared".into(), false)),
                    Action::Scm(Git::HistoryFolder(3, "right/shared".into(), true)),
                    Action::Scm(Git::HistoryOpen(3, 5)),
                    Action::Scm(Git::HistoryFolder(4, "right/shared".into(), false)),
                    Action::Scm(Git::HistoryFolder(4, "left/shared".into(), true)),
                    Action::Scm(Git::HistoryEntry(4, 34)),
                    Action::Scm(Git::HistoryOpen(4, 34)),
                    Action::Scm(Git::HistoryEntry(4, 5)),
                    Action::Scm(Git::HistoryOpen(4, 5)),
                    Action::Cmd("gitHistoryCollapse".into()),
                    Action::Cmd("gitHistoryExpand".into()),
                    Action::Cmd("gitHistoryReveal".into()),
                    Action::Cmd("gitHistoryList".into()),
                    Action::Cmd("gitHistoryHead".into()),
                    Action::Cmd("gitHistoryFilter".into()),
                ]
        );
    }

    #[test]
    fn narrow_sidebar_keeps_diff_reachable_and_preserves_graph_pitch() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let window = WindowApp::new();
        window.renderer().set_viewport(760, 640, 1.).unwrap();
        window.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            include_str!("../ui/scm.css"),
            include_str!("../ui/overview.css"),
            include_str!("../ui/history.css")
        ));
        let app = window.app();
        let ui = ScmUi::new(app.scope());
        let rows = files(31);
        let file = format!("{} · {}", rows[2].label, rows[2].detail);
        let open = format!("Open read-only history version · {}", rows[2].detail);
        let prior = "Open read-only version before deletion · deep/path/removed.rs";
        set(ui.history_rows, rows);
        set(ui.history_tree, true);
        set(ui.history_back, true);
        window
            .mount(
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
                .request(q, move |result| {
                    let _ = tx.send(result.unwrap());
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let bounds = |name| -> Rect {
            let QueryValue::Bounds(r) = query(Query::Bounds(named(app, name))) else {
                panic!("missing bounds")
            };
            r
        };
        settle();
        for action in [
            "View history changes as list",
            "View history changes as tree",
            "Collapse all history folders",
            "Expand all history folders",
            "Reveal selected history file",
        ] {
            let rect = bounds(action);
            assert!(
                rect.width >= 27. && rect.x >= 0. && rect.x + rect.width <= 250.,
                "{action} {rect:?}"
            );
        }
        let rows = bounds("Git history rows");
        let root = bounds("Expand history folder left/shared, 12 files");
        let folder = bounds("Collapse history folder right/shared, 12 files");
        let leaf = bounds(&file);
        let deep = bounds("Expand history folder deep/path, 12 files");
        let diff = "View history diff for folder deep/path";
        let compare = bounds(diff);
        let read = bounds(&open);
        let deleted = bounds("removed.rs · deep/path/removed.rs");
        let before = bounds(prior);
        assert!(
            leaf.x + leaf.width <= read.x + 1. && read.width > 36. && read.x + read.width <= 250.,
            "{leaf:?} {read:?}"
        );
        assert!(
            deleted.width > 106.
                && deleted.x + deleted.width <= before.x + 1.
                && before.width >= 64.
                && before.x + before.width <= 250.,
            "{deleted:?} {before:?}"
        );
        assert!((root.y - rows.y - 4.).abs() < 1.);
        assert!((folder.y - root.y - 48.).abs() < 1. && (leaf.y - folder.y - 48.).abs() < 1.);
        assert!(root.x < folder.x && folder.x < leaf.x && leaf.x < deep.x);
        assert!(
            deep.width > 125.
                && deep.x + deep.width <= compare.x + 1.
                && compare.x + compare.width <= 250.,
            "{deep:?} {compare:?}"
        );
        let focus = |name: &str| {
            let id = named(app, name);
            app.scope()
                .action(glory::render::Action::Focus(id))
                .unwrap();
            settle();
            assert!(matches!(query(Query::Focus(id)), QueryValue::Focus(true)));
        };
        focus(diff);
        focus(&open);
        focus(prior);
        set(ui.history_title, "1234 commits".into());
        set(
            ui.history_filter,
            "feature/very-long-branch-name-for-testing".into(),
        );
        set(ui.history_back, false);
        settle();
        assert!(bounds("Git history rows").y < rows.y - 20.);
        let head = bounds("Reveal current commit (HEAD)");
        let filter = bounds("Filter History by Branch or Tag");
        assert!(
            head.width > 34.
                && head.x + head.width <= filter.x + 1.
                && filter.width > 85.
                && filter.x + filter.width <= 250.,
            "{head:?} {filter:?}"
        );
        focus("Reveal current commit (HEAD)");
    }
}
