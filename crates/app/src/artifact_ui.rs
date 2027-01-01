//! Keep the search field and native scroll host mounted across ref snapshots.
use super::*;
use crate::git::{artifacts::Row, history::RefKind};

const PAGE: usize = 100;
const PITCH: f64 = 36.;

#[derive(Clone, Copy)]
pub struct ArtifactUi {
    icons: ProductIcons,
    pub open: Cage<bool>,
    pub rows: Cage<Vec<Row>>,
    pub epoch: Cage<u64>,
    pub query: Cage<String>,
    pub node: Node,
    pub list: Node,
    pub message: Cage<String>,
    owner: Cage<Option<u64>>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Entry {
    Ref(Row),
    Page { id: String, label: String },
}

fn selected(rows: &[Row]) -> usize {
    rows.iter().position(|row| row.selected).unwrap_or(0)
}

// Page controls select a real id on the adjacent page. The same model can
// therefore move across page boundaries via the keyboard, reveal or search.
fn page(rows: &[Row], epoch: u64) -> Vec<(u64, Entry)> {
    let start = selected(rows) / PAGE * PAGE;
    let end = (start + PAGE).min(rows.len());
    let mut result = Vec::with_capacity(end - start + 2);
    if start > 0 {
        result.push((
            epoch,
            Entry::Page {
                id: rows[start - 1].id.clone(),
                label: format!("↑  Previous {PAGE}"),
            },
        ));
    }
    result.extend(
        rows[start..end]
            .iter()
            .cloned()
            .map(|row| (epoch, Entry::Ref(row))),
    );
    if end < rows.len() {
        result.push((
            epoch,
            Entry::Page {
                id: rows[end].id.clone(),
                label: format!("↓  Next {}", PAGE.min(rows.len() - end)),
            },
        ));
    }
    result
}

impl ArtifactUi {
    pub(super) fn new(s: &Scope, owner: Cage<Option<u64>>, icons: ProductIcons) -> Self {
        Self {
            icons,
            open: s.cage(false),
            rows: s.cage(Vec::new()),
            epoch: s.cage(0),
            query: s.cage(String::new()),
            node: s.cage(None),
            list: s.cage(None),
            message: s.cage(String::new()),
            owner,
        }
    }

    pub fn scroll(self, scope: &Scope) {
        if let Some(node) = self.list.get_untracked() {
            let index = self.rows.with_untracked(|rows| selected(rows));
            let local = index % PAGE + usize::from(index >= PAGE);
            let _ = scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: local.saturating_sub(1) as f64 * PITCH,
            });
        }
    }

    pub(super) fn widget(self, bus: &Bus) -> impl Widget {
        let input = field(
            self.node,
            self.query,
            "Find branches or tags",
            bus,
            Focus::Refs,
        );
        let bus = bus.clone();
        self.panel(input, move |action| bus.send(action))
    }

    fn panel(self, input: impl Widget, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let tool = |name: &'static str, icon: &'static str, command: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class("refs-tool")
                .name(name)
                .fill(artwork::control(self.icons, command, icon))
                .on_press(move || send(Action::Cmd(command.into())))
        };
        view().class("refs-panel").fill((
            view().class("refs-search").fill((
                input,
                tool("Reveal current branch", "◎", "gitRefsReveal"),
                tool("Collapse branch and tag groups", "⊟", "gitRefsCollapse"),
            )),
            text()
                .class(self.message.map(|message| {
                    if message.is_empty() {
                        "hidden"
                    } else {
                        "refs-message"
                    }
                    .to_owned()
                }))
                .selectable(true)
                .content(self.message),
            view()
                .class("refs-list scroll")
                .node_ref(self.list)
                .role(glory::render::Role::Group)
                .name("Branch and tag tree")
                .fill(
                    // Include the generation in each key and capture it in the
                    // action, even when another repository has identical refs.
                    each(self.rows.map(move |rows| page(rows, self.epoch.get())))
                        .key(Clone::clone)
                        .seed(move |(epoch, entry)| {
                            // A Sapid context menu mounts both a target and a
                            // floating layer. Keep one ordinary list child per
                            // item so groups, pages and leaves stay interleaved.
                            view()
                                .class("refs-slot")
                                .style(
                                    Style::new()
                                        .display(glory::style::Display::Flex)
                                        .flex_direction(glory::style::FlexDirection::Column)
                                        .width(Length::Percent(100.))
                                        .min_width(Length::Px(0.))
                                        .height(Length::Px(PITCH))
                                        .shrink(0.),
                                )
                                .fill(menu_row(self.icons, epoch, entry, self.owner, send.clone()))
                        }),
                ),
            view()
                .name("Selected reference details")
                .class(self.rows.map(|rows| {
                    if rows
                        .iter()
                        .any(|row| row.selected && row.expanded.is_none())
                    {
                        "refs-selection"
                    } else {
                        "hidden"
                    }
                    .to_owned()
                }))
                .fill(
                    text()
                        .class("refs-selection-body")
                        .selectable(true)
                        .content(self.rows.map(|rows| {
                            let Some(row) =
                                rows.iter().find(|r| r.selected && r.expanded.is_none())
                            else {
                                return String::new();
                            };
                            format!("{}\n{}", row.id, row.detail.replace(char::is_control, "�"))
                        })),
                ),
        ))
    }
}

fn commands(kind: RefKind) -> Vec<(&'static str, &'static str)> {
    let mut actions = vec![
        ("gitBranchFrom", "Create Branch Here…"),
        ("gitCreateTag", "Create Tag Here…"),
        ("gitCheckoutDetached", "Checkout Detached…"),
        ("gitMerge", "Merge into Current…"),
        ("gitRebase", "Rebase onto…"),
        ("gitCherryPick", "Cherry-pick Commit…"),
    ];
    match kind {
        RefKind::Local => actions.push(("gitRenameBranch", "Rename Branch…")),
        RefKind::Tag => actions.push(("gitDeleteTag", "Delete Local Tag…")),
        RefKind::Remote => {}
    }
    actions
}

fn menu_row(
    icons: ProductIcons,
    epoch: u64,
    entry: Entry,
    owner: Cage<Option<u64>>,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    use history_menu_ui::{fit_target, next_menu_id, release};
    glory::ui::widget(move |scope| {
        let leaf = match &entry {
            Entry::Ref(row) if row.expanded.is_none() => Some((row.id.clone(), row.kind)),
            _ => None,
        };
        let row = line(icons, epoch, entry.clone(), send.clone());
        let Some((reference, kind)) = leaf else {
            return row.show_in(scope);
        };
        let id = next_menu_id();
        let target = scope.cage(None);
        let mut menu = sapid::context_menu(format!("reference-{id}"))
            .unstyled()
            .class("history-menu")
            .name("Branch and Tag Actions")
            .target_name(format!("Actions for {reference}"))
            .target_ref(target)
            .target(row)
            .open(scope.bond(move || owner.get() == Some(id)))
            .on_open_change(move |open| {
                if open {
                    set(owner, Some(id));
                } else {
                    release(owner, id);
                }
            });
        for (verb, label) in commands(kind) {
            let reference = reference.clone();
            let send = send.clone();
            if verb == "gitDeleteTag" {
                menu = menu.separator("destructive");
            }
            menu = menu.item(
                sapid::menu_item(verb)
                    .unstyled()
                    .class("history-menu-item")
                    .label(label)
                    .name(label)
                    .on_activate(move || {
                        if owner.get_untracked() == Some(id) {
                            send(Action::Artifact(epoch, reference.clone(), verb));
                        }
                    }),
            );
        }
        menu.show_in(scope)?;
        scope.on_cleanup(move || release(owner, id))?;
        fit_target(scope, target, PITCH)
    })
}

fn line(
    icons: ProductIcons,
    epoch: u64,
    entry: Entry,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let action = |id: String, verb: &'static str| {
        let send = send.clone();
        sapid::button()
            .unstyled()
            .on_press(move || send(Action::Artifact(epoch, id.clone(), verb)))
    };
    let row = match entry {
        Entry::Page { id, label } => {
            return view().class("refs-row").fill(
                action(id, "select")
                    .class("refs-page")
                    .name(label.clone())
                    .label(label),
            );
        }
        Entry::Ref(row) => row,
    };
    let mut class = String::from("refs-row");
    if row.depth == 0 {
        class.push_str(" refs-root");
    }
    if row.current {
        class.push_str(" current");
    }
    if row.selected {
        class.push_str(" selected");
    }
    let mut line = view().class(class).fill(
        view()
            .class("refs-indent")
            .style(Style::new().width(Length::Px(row.depth.min(5) as f64 * 8.))),
    );
    let label = row.label.replace(char::is_control, "�");
    let detail = row.detail.replace(char::is_control, "�");
    let open = action(row.id.clone(), "open");
    if let Some(expanded) = row.expanded {
        let op = if expanded { "Collapse" } else { "Expand" };
        return line.fill(
            open.class("refs-group")
                .name(format!("{op} {label}, {detail}"))
                .fill((
                    artwork::disclosure(icons, expanded),
                    text().class("refs-title").content(label),
                    text().class("refs-count").content(detail),
                )),
        );
    }
    let (id, icon, class) = match row.kind {
        _ if row.current => ("check", "✓", "refs-icon"),
        RefKind::Local => ("git-branch", "⑂", "refs-icon"),
        RefKind::Remote => ("cloud", "↗", "refs-icon remote"),
        RefKind::Tag => ("tag", "◇", "refs-icon tag"),
    };
    let current = if row.current { ", current branch" } else { "" };
    line = line.fill((
        product::picture(
            icons,
            id,
            16.,
            |s| s.foreground,
            move || text().class(class).content(icon),
        ),
        open.class("refs-leaf")
            .name(format!("History of {}{current}, {detail}", row.id))
            .fill((
                text().class("refs-title").content(label),
                text().class("refs-detail").content(detail),
            )),
    ));
    if row.can_switch && !row.current {
        let name = format!("Switch to {}", row.id);
        line = line.fill(
            action(row.id, "switch")
                .class("refs-switch")
                .name(name)
                .label("Switch"),
        );
    }
    line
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

    fn branch(i: usize) -> Row {
        Row {
            id: format!("refs/heads/test/{i}"),
            kind: RefKind::Local,
            depth: 20,
            label: format!("测试/feature/a-very-long-name/{i}"),
            detail: "2026-05-15 · abc123 · origin/feature".into(),
            expanded: None,
            current: i == 1,
            selected: i == 1,
            can_switch: i != 1,
        }
    }

    #[test]
    fn page_follows_the_selected_row_and_keeps_identity() {
        assert!(page(&[], 0).is_empty());
        let mut rows = (0..205).map(branch).collect::<Vec<_>>();
        rows[1].selected = false;
        rows[150].selected = true;
        let middle = page(&rows, 9);
        assert_eq!(middle.len(), 102);
        assert!(matches!(&middle[0], (9, Entry::Page{id, ..}) if id == "refs/heads/test/99"));
        assert!(matches!(&middle[51], (9, Entry::Ref(row)) if row.selected));
        assert!(matches!(&middle[101], (9, Entry::Page{id, ..}) if id == "refs/heads/test/200"));
        rows[150].selected = false;
        rows[204].selected = true;
        let tail = page(&rows, 10);
        assert_eq!(tail.len(), 6);
        assert!(matches!(&tail[5], (10, Entry::Ref(row)) if row.selected));
    }

    #[test]
    fn actions_are_scoped_to_the_exact_reference_kind_and_rendered_snapshot() {
        use glory::render::{ContextPoint, ContextSource};
        assert_eq!(
            commands(RefKind::Remote)
                .iter()
                .map(|e| e.0)
                .collect::<Vec<_>>(),
            [
                "gitBranchFrom",
                "gitCreateTag",
                "gitCheckoutDetached",
                "gitMerge",
                "gitRebase",
                "gitCherryPick"
            ]
        );
        for (kind, prefix, title, verb) in [
            (RefKind::Local, "heads", "Rename Branch…", "gitRenameBranch"),
            (RefKind::Tag, "tags", "Delete Local Tag…", "gitDeleteTag"),
            (
                RefKind::Remote,
                "remotes/origin",
                "Create Branch Here…",
                "gitBranchFrom",
            ),
            (RefKind::Local, "heads", "Create Tag Here…", "gitCreateTag"),
            (
                RefKind::Remote,
                "remotes/origin",
                "Merge into Current…",
                "gitMerge",
            ),
            (RefKind::Local, "heads", "Merge into Current…", "gitMerge"),
            (
                RefKind::Remote,
                "remotes/origin",
                "Rebase onto…",
                "gitRebase",
            ),
            (RefKind::Local, "heads", "Rebase onto…", "gitRebase"),
            (RefKind::Tag, "tags", "Rebase onto…", "gitRebase"),
            (RefKind::Tag, "tags", "Cherry-pick Commit…", "gitCherryPick"),
            (
                RefKind::Tag,
                "tags",
                "Checkout Detached…",
                "gitCheckoutDetached",
            ),
        ] {
            let app = glory::App::memory();
            let scm = ScmUi::new(app.scope());
            let ui = scm.artifacts;
            let events = app.scope().cage(Vec::new());
            let id = format!("refs/{prefix}/same");
            set(ui.epoch, 24);
            set(
                ui.rows,
                vec![Row {
                    id: id.clone(),
                    kind,
                    ..branch(0)
                }],
            );
            app.mount(ui.panel(view(), move |a| events.revise(|v| v.push(a))))
                .unwrap();
            let open = || {
                let target = named(&app, &format!("Actions for {id}"));
                assert!(
                    app.dispatch(
                        target,
                        Event::ContextMenu {
                            from: target,
                            point: ContextPoint { x: 95., y: 64. },
                            source: ContextSource::Pointer
                        }
                    )
                    .unwrap()
                );
                app.flush().unwrap();
                assert!(scm.history_menu.get_untracked().is_some());
            };
            open();
            let old = named(&app, title);
            set(ui.epoch, 25);
            app.flush().unwrap();
            assert!(scm.history_menu.get_untracked().is_none());
            assert!(!app.dispatch(old, Event::Activate).unwrap());
            open();
            app.dispatch(named(&app, title), Event::Activate).unwrap();
            app.flush().unwrap();
            assert!(scm.history_menu.get_untracked().is_none());
            assert!(events.get_untracked() == [Action::Artifact(25, id.clone(), verb)]);
        }
    }

    #[test]
    fn controls_capture_the_rendered_generation_even_for_identical_refs() {
        let app = glory::App::memory();
        let scm = ScmUi::new(app.scope());
        let ui = scm.artifacts;
        let calls = app.scope().cage(Vec::new());
        let send = move |a| calls.revise(|v| v.push(a));
        set(ui.epoch, 11);
        set(ui.rows, (0..101).map(branch).collect());
        app.mount(view().fill((scm.header(send), ui.panel(view(), send))))
            .unwrap();
        let click = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        click("Branches and Tags");
        set(ui.open, true);
        app.flush().unwrap();
        let list = ui.list.get_untracked();
        click("Reveal current branch");
        click("Collapse branch and tag groups");
        click("Switch to refs/heads/test/2");
        click("↓  Next 1");
        set(ui.epoch, 12);
        app.flush().unwrap();
        assert!(list.is_some() && list == ui.list.get_untracked());
        click("Switch to refs/heads/test/2");
        click("History of refs/heads/test/1, current branch, 2026-05-15 · abc123 · origin/feature");
        click("Refresh Source Control");
        click("Back to Changes");
        assert!(
            calls.get_untracked()
                == [
                    Action::Cmd("gitRefs".into()),
                    Action::Cmd("gitRefsReveal".into()),
                    Action::Cmd("gitRefsCollapse".into()),
                    Action::Artifact(11, "refs/heads/test/2".into(), "switch"),
                    Action::Artifact(11, "refs/heads/test/100".into(), "select"),
                    Action::Artifact(12, "refs/heads/test/2".into(), "switch"),
                    Action::Artifact(12, "refs/heads/test/1".into(), "open"),
                    Action::Cmd("gitRefresh".into()),
                    Action::Cmd("gitRefsClose".into()),
                ]
        );
    }

    #[test]
    fn narrow_sidebar_keeps_the_header_search_and_switch_button_visible() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            include_str!("../ui/scm.css"),
            include_str!("../ui/artifacts.css"),
            include_str!("../ui/repositories.css"),
            include_str!("../ui/scm_tree.css"),
            include_str!("../ui/history.css")
        ));
        let app = win.app();
        let scm = ScmUi::new(app.scope());
        let ui = scm.artifacts;
        let input = sapid::text_field()
            .unstyled()
            .class("field")
            .node_ref(ui.node)
            .name("Find branches or tags")
            .value(ui.query);
        let mut rows = (0..50).map(branch).collect::<Vec<_>>();
        rows[0] = Row {
            id: "local".into(),
            label: "Local".into(),
            detail: "49".into(),
            expanded: Some(true),
            depth: 0,
            can_switch: false,
            ..branch(0)
        };
        set(ui.rows, rows);
        win.mount(
            view().class("workbench scm").fill(
                view().class("body").fill(view().class("sidebar").fill(
                    view().class_fn(move || scm.pane_class()).fill((
                        scm.header(|_| {}),
                        view().class("repo-toolbar").name("Repositories"),
                        ui.panel(input, |_| {}),
                        view().class("scm-commit"),
                        view().class("changes-pane"),
                    )),
                )),
            ),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |name: &str| -> Rect {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |result| {
                    if let Ok(QueryValue::Bounds(rect)) = result {
                        let _ = tx.send(rect);
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        settle();
        let refs = bounds("Branches and Tags");
        let history = bounds("History");
        let refresh = bounds("Refresh Source Control");
        assert!(refs.width > 24. && refs.x + refs.width <= history.x + 1.);
        assert!(history.x + history.width <= refresh.x + 1. && refresh.x + refresh.width <= 250.);
        set(ui.open, true);
        settle();
        let back = bounds("Back to Changes");
        let repo = bounds("Repositories");
        let field = bounds("Find branches or tags");
        let reveal = bounds("Reveal current branch");
        let collapse = bounds("Collapse branch and tag groups");
        let list = bounds("Branch and tag tree");
        assert!(back.width > 30. && back.y + back.height <= repo.y + 1.);
        assert!(
            repo.y + repo.height <= field.y + 1. && field.width > 130.,
            "{repo:?} {field:?}"
        );
        assert!(field.x + field.width <= reveal.x && collapse.x + collapse.width <= 250.);
        let details = bounds("Selected reference details");
        assert!(
            field.y + field.height <= list.y
                && list.height > 340.
                && list.y + list.height <= details.y + 1.
                && (35. ..=96.).contains(&details.height),
            "{list:?} {details:?}"
        );
        let group = bounds("Collapse Local, 49");
        let leaf = bounds("History of refs/heads/test/2, 2026-05-15 · abc123 · origin/feature");
        let switch = bounds("Switch to refs/heads/test/2");
        assert!(
            (leaf.y - group.y - 2. * PITCH).abs() < 1.,
            "{leaf:?} {group:?}"
        );
        assert!(
            leaf.width > 90. && leaf.x + leaf.width <= switch.x,
            "{leaf:?} {switch:?}"
        );
        assert!(switch.width > 38. && switch.x + switch.width <= list.x + list.width);

        // Repopulate an already mounted list, as after the worker returns a
        // refreshed snapshot. The last page mixes controls, folders and
        // independently mounted context-menu targets.
        let mut rows = (0..PAGE).map(branch).collect::<Vec<_>>();
        rows[1].selected = false;
        let group = |id: &str, label: &str, depth, kind| Row {
            id: id.into(),
            label: label.into(),
            detail: "1".into(),
            depth,
            kind,
            expanded: Some(true),
            can_switch: false,
            ..branch(0)
        };
        rows.extend([
            group("local", "Local", 0, RefKind::Local),
            group("local/test", "test", 1, RefKind::Local),
            Row {
                selected: true,
                depth: 2,
                ..branch(102)
            },
            group("tags", "Tags", 0, RefKind::Tag),
            Row {
                id: "refs/tags/v1".into(),
                label: "v1".into(),
                detail: "version".into(),
                depth: 1,
                kind: RefKind::Tag,
                can_switch: false,
                ..branch(104)
            },
        ]);
        set(ui.rows, rows);
        settle();
        let check_positions = |names: &[&str]| {
            let center = |r: Rect| r.y + r.height / 2.;
            let top = center(bounds("↑  Previous 100"));
            for (i, &name) in names.iter().enumerate() {
                let actual = bounds(name);
                let expected = top + (i + 1) as f64 * PITCH;
                assert!(
                    (center(actual) - expected).abs() < 1.,
                    "Expected {name} centered at {expected}, got {actual:?}"
                );
            }
        };
        let leaf = "History of refs/heads/test/102, 2026-05-15 · abc123 · origin/feature";
        let tag = "History of refs/tags/v1, version";
        check_positions(&[
            "Collapse Local, 1",
            "Collapse test, 1",
            leaf,
            "Collapse Tags, 1",
            tag,
        ]);
        // Keyed reconciliation must keep the surviving tag under its header.
        ui.rows.revise(|rows| {
            rows[101].expanded = Some(false);
            rows[101].selected = true;
            rows.remove(102);
        });
        settle();
        check_positions(&[
            "Collapse Local, 1",
            "Expand test, 1",
            "Collapse Tags, 1",
            tag,
        ]);
    }
}
