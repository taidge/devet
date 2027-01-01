//! The toolbar stays outside the scroll host. One native row per visible
//! group, entry or pager keeps reveal offsets independent of indentation.
use super::*;
use crate::git::{
    Group,
    tree::{Entry, GROUPS, Mode, Page, Row, Sort},
};
use std::path::PathBuf;

#[derive(Clone, Copy)]
pub(crate) struct TreeUi {
    art: ScmIcons,
    pub(crate) node: Node,
    mode: Cage<Mode>,
    rows: Cage<Vec<Visible>>,
}

// Include the snapshot in widget keys. A button retained across a refresh
// must never stage the new contents of an identically named directory.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Visible {
    epoch: u64,
    group: Group,
    tree: bool,
    data: DisplayRow,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum DisplayRow {
    Heading { total: usize, collapsed: bool },
    Change(Row),
    More,
}

impl TreeUi {
    pub(super) fn new(s: &Scope, art: ScmIcons) -> Self {
        Self {
            art,
            node: s.cage(None),
            mode: s.cage(Mode::default()),
            rows: s.cage(Vec::new()),
        }
    }

    pub(crate) fn update(self, epoch: u64, mode: Mode, pages: [Page; 3]) {
        let mut result = Vec::new();
        for (group, page) in GROUPS.into_iter().zip(pages) {
            if page.total == 0 {
                continue;
            }
            let visible = |data| Visible {
                // Files carry their own repository and index identity in Change.
                // Reuse unaffected files when another branch of the tree folds.
                epoch: if matches!(
                    &data,
                    DisplayRow::Change(Row {
                        entry: Entry::File(_),
                        ..
                    })
                ) {
                    0
                } else {
                    epoch
                },
                group,
                tree: mode.tree,
                data,
            };
            result.push(visible(DisplayRow::Heading {
                total: page.total,
                collapsed: page.collapsed,
            }));
            if !page.collapsed {
                result.extend(
                    page.rows
                        .into_iter()
                        .map(|row| visible(DisplayRow::Change(row))),
                );
                if page.more {
                    result.push(visible(DisplayRow::More));
                }
            }
        }
        set(self.mode, mode);
        set(self.rows, result);
    }

    pub(super) fn widget(self, bus: &Bus) -> impl Widget {
        let bus = bus.clone();
        self.panel(move |action| bus.send(action))
    }

    fn panel(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let mode = self.mode;
        let cmd = |key: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .on_press(move || send(Action::Cmd(key.into())))
        };
        view().class("changes-pane").fill((
            view()
                .class("changes-bar")
                .role(glory::render::Role::Group)
                .name("Change view options")
                .fill((
                    cmd("gitToggleTree")
                        .class("changes-option changes-mode")
                        .name(mode.map(|m| {
                            if m.tree {
                                "Show changes as list"
                            } else {
                                "Show changes as tree"
                            }
                            .to_owned()
                        }))
                        .fill(each(mode.map(|m| vec![m.tree])).key(Clone::clone).seed(
                            move |tree| {
                                if tree {
                                    product::symbol(self.art.product, "list-tree", "Tree")
                                } else {
                                    product::symbol(self.art.product, "list-flat", "List")
                                }
                            },
                        )),
                    cmd("gitSortChanges")
                        .class("changes-option changes-sort")
                        .enabled(mode.map(|m| !m.tree))
                        .name(
                            mode.map(|m| format!("Cycle change sort order, {}", sort_name(m.sort))),
                        )
                        .label(mode.map(|m| sort_name(m.sort).to_owned())),
                    cmd("gitCompactFolders")
                        .class(mode.map(|m| {
                            if m.tree && m.compact {
                                "changes-option changes-compact on"
                            } else {
                                "changes-option changes-compact"
                            }
                            .to_owned()
                        }))
                        .enabled(mode.map(|m| m.tree))
                        .name(mode.map(|m| {
                            format!("Compact folders, {}", if m.compact { "on" } else { "off" })
                        }))
                        .label("Compact"),
                    view().class("spacer"),
                    cmd("gitCollapseFolders")
                        .class("changes-icon")
                        .enabled(mode.map(|m| m.tree))
                        .name("Collapse all change folders")
                        .fill(product::symbol(self.art.product, "collapse-all", "⊟")),
                    cmd("gitExpandFolders")
                        .class("changes-icon")
                        .enabled(mode.map(|m| m.tree))
                        .name("Expand all change folders")
                        .fill(product::symbol(self.art.product, "expand-all", "⊞")),
                    cmd("gitRevealChange")
                        .class("changes-icon")
                        .name("Reveal active file in changes")
                        .fill(product::symbol(self.art.product, "target", "◎")),
                )),
            view()
                .class("scm-list scroll")
                .node_ref(self.node)
                .role(glory::render::Role::Group)
                .name("Git changes")
                .fill(
                    each(self.rows)
                        .key(Clone::clone)
                        .seed(move |item| line(self.art, item, send.clone())),
                ),
        ))
    }
}

fn sort_name(sort: Sort) -> &'static str {
    match sort {
        Sort::Path => "Path",
        Sort::Name => "Name",
        Sort::Status => "Status",
    }
}

fn line(art: ScmIcons, item: Visible, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    let Visible {
        epoch,
        group,
        tree,
        data,
    } = item;
    let button = |action: Action| {
        let send = send.clone();
        sapid::button()
            .unstyled()
            .on_press(move || send(action.clone()))
    };
    let action = |path: PathBuf, op: &'static str| button(Action::ScmTree(epoch, group, path, op));
    let title = group.title();
    let row = match data {
        DisplayRow::Heading { total, collapsed } => {
            let verb = if collapsed { "Expand" } else { "Collapse" };
            return view().class("changes-row changes-heading").fill((
                action(PathBuf::new(), "toggle")
                    .class("changes-main")
                    .name(format!("{verb} {title}, {total}"))
                    .fill((
                        artwork::disclosure(art.product, !collapsed),
                        text().class("changes-title").content(title),
                        text().class("scm-count").content(total.to_string()),
                    )),
                action(PathBuf::new(), "diff")
                    .name(format!("View all {title}"))
                    .class("changes-all")
                    .fill(product::symbol(art.product, "compare-changes", "View All")),
            ));
        }
        DisplayRow::More => {
            return view().class("changes-row").fill(
                action(PathBuf::new(), "more")
                    .class("changes-more")
                    .name(format!("Show more files in {title}"))
                    .label("Show more files…"),
            );
        }
        DisplayRow::Change(row) => row,
    };
    let staged = group == Group::Staged;
    let verb = if staged { "Unstage" } else { "Stage" };
    // Keep all actions reachable at 250px, even for deeply nested paths.
    let mut line = view()
        .class(if row.active {
            "changes-row changes-item current"
        } else {
            "changes-row changes-item"
        })
        .fill(
            view()
                .class("changes-indent")
                .style(Style::new().width(Length::Px(row.depth.min(6) as f64 * 9.))),
        );
    match row.entry {
        Entry::Folder {
            path,
            label,
            count,
            collapsed,
        } => {
            let op = if collapsed { "Expand" } else { "Collapse" };
            let name = path.to_string_lossy().replace(char::is_control, "�");
            line.fill((
                action(path.clone(), "toggle")
                    .class("changes-main")
                    .name(format!("{op} {title} folder {name}, {count}"))
                    .fill((
                        art.folder(&path, !collapsed),
                        text()
                            .class("changes-name")
                            .content(label.replace(char::is_control, "�")),
                        text().class("changes-count").content(count.to_string()),
                    )),
                action(path.clone(), "diff")
                    .class("scm-open")
                    .name(format!("Compare {title} folder {name}"))
                    .fill(product::symbol(
                        art.product,
                        "git-compare",
                        glyph("compare"),
                    )),
                action(path, "stage")
                    .class("scm-stage")
                    .name(format!("{verb} folder {name} in {title}"))
                    .fill(artwork::stage(art.product, staged)),
            ))
        }
        Entry::File(change) => {
            let code = change.kind;
            let path = change.path.to_string_lossy().replace(char::is_control, "�");
            let name = change
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .replace(char::is_control, "�");
            let old = change
                .previous()
                .map(|p| p.to_string_lossy().replace(char::is_control, "�"));
            let title = if code == 'U' {
                format!("Open Merge Editor for {path}")
            } else if let Some(previous) = &old {
                format!("Show changes in {path}, previously {previous}")
            } else {
                format!("Show changes in {path}")
            };
            let detail = if code == 'U' {
                "Merge".to_owned()
            } else if tree {
                String::new()
            } else if let Some(previous) = old {
                format!("← {previous}")
            } else {
                change
                    .path
                    .parent()
                    .map(|p| p.to_string_lossy().replace(char::is_control, "�"))
                    .unwrap_or_default()
            };
            line = line.fill(
                button(Action::Scm(Git::Compare(change.clone())))
                    .class("changes-main")
                    .name(title)
                    .fill((
                        text()
                            .class(change_class(code))
                            .content(change_mark(code).to_string()),
                        art.file(&change.path),
                        text().class("changes-name").content(name),
                        text()
                            .class(if code == 'U' {
                                "merge-open"
                            } else if detail.is_empty() {
                                "hidden"
                            } else {
                                "changes-parent"
                            })
                            .content(detail),
                    )),
            );
            if code != 'D' {
                line = line.fill(
                    button(Action::Scm(Git::Open(change.clone())))
                        .class("scm-open")
                        .name(format!("Open file {path}"))
                        .fill(product::symbol(art.product, "go-to-file", glyph("open"))),
                );
            }
            line.fill(
                button(Action::Scm(Git::Toggle(change)))
                    .class("scm-stage")
                    .name(format!("{verb} file {path}"))
                    .fill(artwork::stage(art.product, staged)),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, Query, QueryValue, Rect};

    fn named(app: &glory::App, name: &str) -> NodeId {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return id;
            }
            stack.extend_from_slice(&node.children);
        }
        panic!("missing {name}");
    }

    fn pages() -> [Page; 3] {
        let folder = Row {
            depth: 100,
            active: true,
            entry: Entry::Folder {
                path: "src/pkg".into(),
                label: "crates/backend/src/very-long-directory/pkg".into(),
                count: 18,
                collapsed: true,
            },
        };
        [
            Page {
                total: 18,
                rows: vec![folder.clone()],
                more: false,
                collapsed: false,
            },
            Page {
                total: 45,
                rows: vec![folder],
                more: true,
                collapsed: false,
            },
            Page {
                total: 8,
                collapsed: true,
                ..Default::default()
            },
        ]
    }

    fn tree_mode() -> Mode {
        Mode {
            tree: true,
            ..Mode::default()
        }
    }

    #[test]
    fn actions_use_rendered_epoch_group_and_full_folder_path() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope()).tree;
        let calls = app.scope().cage(Vec::new());
        app.mount(ui.panel(move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let click = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        click("Cycle change sort order, Path");
        click("Show changes as tree");
        ui.update(10, tree_mode(), pages());
        app.flush().unwrap();
        let node = ui.node.get_untracked().unwrap();
        assert_eq!(ui.rows.with_untracked(Vec::len), 6);
        click("Compact folders, on");
        click("Collapse all change folders");
        click("Expand all change folders");
        click("Reveal active file in changes");
        click("Expand Untracked, 8");
        click("View all Staged Changes");
        click("Expand Changes folder src/pkg, 18");
        click("Unstage folder src/pkg in Staged Changes");
        click("Compare Changes folder src/pkg");
        click("Show more files in Changes");
        ui.update(11, tree_mode(), pages());
        app.flush().unwrap();
        assert_eq!(ui.node.get_untracked(), Some(node));
        click("Stage folder src/pkg in Changes");
        let folder = |epoch, group, op| Action::ScmTree(epoch, group, "src/pkg".into(), op);
        assert!(
            calls.get_untracked()
                == [
                    Action::Cmd("gitSortChanges".into()),
                    Action::Cmd("gitToggleTree".into()),
                    Action::Cmd("gitCompactFolders".into()),
                    Action::Cmd("gitCollapseFolders".into()),
                    Action::Cmd("gitExpandFolders".into()),
                    Action::Cmd("gitRevealChange".into()),
                    Action::ScmTree(10, Group::Untracked, PathBuf::new(), "toggle"),
                    Action::ScmTree(10, Group::Staged, PathBuf::new(), "diff"),
                    folder(10, Group::Changes, "toggle"),
                    folder(10, Group::Staged, "stage"),
                    folder(10, Group::Changes, "diff"),
                    Action::ScmTree(10, Group::Changes, PathBuf::new(), "more"),
                    folder(11, Group::Changes, "stage"),
                ]
        );
        let mut data = pages();
        data[0].collapsed = true;
        data[1].collapsed = true;
        data[2].total = 0;
        ui.update(12, tree_mode(), data);
        assert_eq!(ui.rows.with_untracked(Vec::len), 2);
    }

    #[test]
    fn git_icons_repaint_in_place_and_follow_the_rename_target_in_a_narrow_sidebar() {
        use crate::file_icon_ui::{Mode as FileMode, Provider, resource_limits};
        use devet_config::theme::extensions::{
            icons::IconEntry,
            product::{Glyph, ProductTheme},
        };
        use glory::apace::{Config, Raster, shell::WindowApp};
        use std::{
            fs,
            sync::{Arc, mpsc},
        };

        let win = WindowApp::with_config(Config {
            provider: Some(Arc::new(Provider)),
            resources: resource_limits(),
            ..Default::default()
        });
        win.renderer().set_viewport(320, 480, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            include_str!("../ui/scm.css"),
            include_str!("../ui/scm_tree.css"),
            include_str!("../ui/history.css")
        ));
        let app = win.app();
        let scm = ScmUi::new(app.scope());
        scm.tree.update(17, tree_mode(), pages());
        let calls = app.scope().cage(Vec::new());
        let send = move |a| calls.revise(|items| items.push(a));
        let item = Item {
            label: "after.rs".into(),
            detail: "src/before.txt → src/after.rs".into(),
            icon: "R".into(),
            depth: usize::MAX,
            active: false,
            action: Action::Scm(Git::HistoryEntry(28, 1)),
        };
        win.mount(
            view()
                .class("workbench scm")
                .fill(view().class("body").fill(view().class("sidebar").fill(
                    view().class("scm-pane").fill((
                        scm.header(send),
                        scm.history_row(item, send),
                        scm.tree.panel(send),
                    )),
                ))),
        )
        .unwrap();
        let render = || {
            for _ in 0..4 {
                app.pump().unwrap();
            }
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let mut raster = Raster::new();
            raster.draw(win.renderer()).unwrap();
            raster.pixels().to_vec()
        };
        let query = |q| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(q, move |reply| tx.send(reply.unwrap()).unwrap())
                .unwrap();
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            rx.try_recv().unwrap()
        };
        let classes = |class: &str| {
            let tree = app.tree();
            let mut pending = tree.roots().to_vec();
            let mut count = 0;
            while let Some(id) = pending.pop() {
                let node = tree.node(id).unwrap();
                if node.descriptor.view().classes.iter().any(|c| c == class) {
                    count += 1;
                }
                pending.extend_from_slice(&node.children);
            }
            count
        };
        render();
        let stage = "Stage folder src/pkg in Changes";
        let cmp = "after.rs · src/before.txt → src/after.rs";
        let (button, file) = (named(app, stage), named(app, cmp));
        app.scope()
            .action(glory::render::Action::Focus(button))
            .unwrap();
        assert_eq!(classes("i-rust"), 1);
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let entry = IconEntry {
            root: root.clone(),
            path: root.join("icons.json"),
            id: "scm".into(),
            label: "SCM Test".into(),
            description: String::new(),
            extension: "local.scm".into(),
        };
        for (file, color) in [("rust", "#fe0991"), ("folder", "#33eaa1")] {
            fs::write(root.join(format!("{file}.svg")), format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="{color}"/></svg>"#
            )).unwrap();
        }
        fs::write(
            &entry.path,
            serde_json::json!({
                "iconDefinitions":{"code":{"iconPath":"rust.svg"},"dir":{"iconPath":"folder.svg"}},
                "languageIds":{"rust":"code"},"folder":"dir","hidesExplorerArrows":true
            })
            .to_string(),
        )
        .unwrap();
        set(
            scm.file_icons,
            file_icon_ui::Style {
                mode: FileMode::Theme(Arc::new(entry.compile().unwrap())),
                ..Default::default()
            },
        );
        let mut theme = ProductTheme::default();
        let font = std::env::var_os("DEVET_TEST_ICON_WOFF2")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("DEVET_TEST_PRODUCT_ICONS")
                    .map(|dir| PathBuf::from(dir).join("codicon.woff2"))
            });
        if let Some(path) = &font {
            theme.fonts.push(vec![Arc::from(fs::read(path).unwrap())]);
        }
        for id in ["add", "remove", "git-branch", "refresh"] {
            theme.definitions.insert(
                id.into(),
                Glyph {
                    font: 0,
                    character: '\u{eaa4}',
                },
            );
        }
        set(
            scm.icons,
            product::Style {
                theme: Some(Arc::new(theme)),
                foreground: [21, 18, 255, 255],
                ..Default::default()
            },
        );
        let pixels = render();
        assert_eq!(classes("file-icon"), 3);
        assert_eq!(classes("file-twistie"), 0);
        assert!(pixels.chunks_exact(4).any(|p| p == [254, 9, 145, 255]));
        assert!(pixels.chunks_exact(4).any(|p| p == [51, 234, 161, 255]));
        for class in ["pi-add", "pi-remove", "pi-git-branch", "pi-refresh"] {
            assert_eq!(classes(class), usize::from(font.is_some()), "{class}");
        }
        if font.is_some() {
            assert!(
                pixels
                    .chunks_exact(4)
                    .any(|p| p[0] < 70 && p[1] < 70 && p[2] > 190)
            );
        }
        assert_eq!(named(app, stage), button);
        assert_eq!(named(app, cmp), file);
        assert!(matches!(
            query(Query::Focus(button)),
            QueryValue::Focus(true)
        ));
        for id in [button, file] {
            let QueryValue::Bounds(rect) = query(Query::Bounds(id)) else {
                panic!()
            };
            assert!(rect.width > 20. && rect.x + rect.width <= 250., "{rect:?}");
            app.dispatch(id, Event::Activate).unwrap();
        }
        assert!(
            calls.get_untracked()
                == [
                    Action::ScmTree(17, Group::Changes, "src/pkg".into(), "stage"),
                    Action::Scm(Git::HistoryEntry(28, 1)),
                ]
        );
        set(
            scm.file_icons,
            file_icon_ui::Style {
                mode: FileMode::None,
                ..Default::default()
            },
        );
        set(scm.icons, product::Style::default());
        render();
        assert_eq!(classes("file-twistie"), 2);
        assert_eq!(classes("file-icon"), 0);
        assert_eq!(classes("product-icon"), 0);
        assert_eq!(named(app, stage), button);
    }

    #[test]
    fn narrow_tree_has_fixed_pitch_and_keeps_deep_folder_controls_on_screen() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/scm.css"),
            "\n",
            include_str!("../ui/scm_tree.css")
        ));
        let app = win.app();
        let ui = ScmUi::new(app.scope()).tree;
        ui.update(9, tree_mode(), pages());
        win.mount(
            view().class("workbench scm").fill(
                view().class("body").fill(
                    view()
                        .class("sidebar")
                        .fill(view().class("scm-pane").fill(ui.panel(|_| {}))),
                ),
            ),
        )
        .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |name| -> Rect {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |result| {
                    if let Ok(QueryValue::Bounds(rect)) = result {
                        let _ = tx.send(rect);
                    }
                })
                .unwrap();
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            rx.try_recv().unwrap()
        };
        let bar = bounds("Change view options");
        let list = bounds("Git changes");
        let title = bounds("Collapse Staged Changes, 18");
        let folder = bounds("Expand Changes folder src/pkg, 18");
        let stage = bounds("Stage folder src/pkg in Changes");
        let group = bounds("Expand Untracked, 8");
        assert!(
            bar.height >= 29. && bar.y + bar.height <= list.y + 1.,
            "{bar:?} {list:?}"
        );
        assert!(
            (group.y - title.y - 5. * 28.).abs() < 1.,
            "{title:?} {group:?}"
        );
        assert!(
            folder.width > 90. && folder.x + folder.width < stage.x,
            "{folder:?} {stage:?}"
        );
        assert!(
            stage.width > 20. && stage.x + stage.width <= list.x + list.width,
            "{list:?} {stage:?}"
        );
    }
}
