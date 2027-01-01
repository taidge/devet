//! A bounded window onto the workspace's repository, group and change rows.
use super::*;
use crate::git::overview::{Entry, Row};

const PAGE: usize = 100;
const PITCH: f64 = 36.;

#[derive(Clone, Copy)]
pub struct OverviewUi {
    art: ScmIcons,
    pub open: Cage<bool>,
    pub rows: Cage<Vec<Row>>,
    pub epoch: Cage<u64>,
    pub query: Cage<String>,
    pub node: Node,
    pub list: Node,
    pub message: Cage<String>,
}

pub(super) fn summary(value: Cage<String>, send: impl Fn(Action) + 'static) -> impl Widget {
    view().class("ov-summary").fill((
        text().class("scm-summary").content(value),
        sapid::button()
            .unstyled()
            .class("ov-launch")
            .name("Show changes across repositories")
            .label("Overview")
            .on_press(move || send(Action::Cmd("gitOverview".into()))),
    ))
}

fn selected(rows: &[Row]) -> usize {
    rows.iter().position(|row| row.selected).unwrap_or(0)
}

#[derive(Clone, Eq, PartialEq, Hash)]
enum Content {
    Row(Row),
    Pager(String),
}

// Bind absolute indexes to the snapshot that produced them. Two repositories
// may contain identical changes, and the next scan can reorder either one.
fn page(rows: &[Row], epoch: u64) -> Vec<(u64, usize, Content)> {
    let start = selected(rows) / PAGE * PAGE;
    let end = rows.len().min(start + PAGE);
    let mut items = Vec::with_capacity(end - start + 2);
    if start > 0 {
        items.push((
            epoch,
            start - 1,
            Content::Pager(format!("↑  Previous {PAGE}")),
        ));
    }
    items.extend(
        rows[start..end]
            .iter()
            .enumerate()
            .map(|(i, row)| (epoch, start + i, Content::Row(row.clone()))),
    );
    if end < rows.len() {
        let n = (rows.len() - end).min(PAGE);
        items.push((epoch, end, Content::Pager(format!("↓  Next {n}"))));
    }
    items
}

fn clean(value: &str) -> String {
    value.replace(char::is_control, "�")
}

fn details(rows: &[Row]) -> String {
    let Some(row) = rows.iter().find(|r| r.selected) else {
        return String::new();
    };
    let root = clean(&row.root.to_string_lossy());
    let title = match &row.entry {
        Entry::Repository { active, .. } => {
            if *active {
                format!("Active · {root}")
            } else {
                root
            }
        }
        Entry::Group(group, _) => format!("{} · {root}", group.title()),
        Entry::File(change) => {
            let path = clean(&row.root.join(&change.path).to_string_lossy());
            format!("{} · {path}", change.group.title())
        }
    };
    if row.detail.is_empty() {
        title
    } else {
        format!("{title}\n{}", clean(&row.detail))
    }
}

impl OverviewUi {
    pub(super) fn new(s: &Scope, art: ScmIcons) -> Self {
        Self {
            art,
            open: s.cage(false),
            rows: s.cage(Vec::new()),
            epoch: s.cage(0),
            query: s.cage(String::new()),
            node: s.cage(None),
            list: s.cage(None),
            message: s.cage(String::new()),
        }
    }

    pub fn scroll(self, scope: &Scope) {
        if let Some(node) = self.list.get_untracked() {
            let index = self.rows.with_untracked(|rows| selected(rows));
            let slot = index % PAGE + usize::from(index >= PAGE);
            let _ = scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: slot.saturating_sub(1) as f64 * PITCH,
            });
        }
    }

    pub(super) fn widget(self, bus: &Bus) -> impl Widget {
        let input = field(
            self.node,
            self.query,
            "Filter changes",
            bus,
            Focus::Overview,
        );
        let bus = bus.clone();
        self.panel(input, move |action| bus.send(action))
    }

    fn panel(self, input: impl Widget, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let command = |cmd: &'static str, label: &'static str, name: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .name(name)
                .fill(artwork::control(self.art.product, cmd, label))
                .class("ov-command")
                .on_press(move || send(Action::Cmd(cmd.into())))
        };
        view().class("ov-panel").fill((
            view().class("sidehead ov-header").fill((
                text().class("heading").content("Repositories"),
                command("gitOverviewClose", "Back", "Back to single repository"),
                command("gitRescan", "Rescan", "Rescan repositories"),
                command("gitRefresh", glyph("refresh"), "Refresh repository changes").class("tool"),
            )),
            view().class("ov-filter").fill((
                input,
                command("gitOverviewAll", "All", "Show all repositories"),
                command("gitOverviewOnly", "Active", "Show only active repository"),
            )),
            text()
                .class(
                    self.message
                        .map(|m| if m.is_empty() { "hidden" } else { "ov-message" }.to_owned()),
                )
                .selectable(true)
                .content(self.message),
            view()
                .class("ov-list scroll")
                .node_ref(self.list)
                .role(glory::render::Role::Group)
                .name("Changes by repository")
                .fill(
                    each(self.rows.map(move |rows| page(rows, self.epoch.get())))
                        .key(Clone::clone)
                        .seed(move |(epoch, index, item)| {
                            line(self.art, epoch, index, item, send.clone())
                        }),
                ),
            view()
                .name("Selected change details")
                .class(self.rows.map(|rows| {
                    if rows.iter().any(|r| r.selected) {
                        "ov-details"
                    } else {
                        "hidden"
                    }
                    .to_owned()
                }))
                .fill(
                    text()
                        .class("ov-path")
                        .selectable(true)
                        .content(self.rows.map(|rows| details(rows))),
                ),
        ))
    }
}

fn line(
    art: ScmIcons,
    epoch: u64,
    index: usize,
    item: Content,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let button = |verb: &'static str| {
        let send = send.clone();
        sapid::button()
            .unstyled()
            .on_press(move || send(Action::Overview(epoch, index, verb)))
    };
    let row = match item {
        Content::Pager(label) => {
            return view().class("ov-row").fill(
                button("select")
                    .class("ov-page")
                    .name(label.clone())
                    .label(label),
            );
        }
        Content::Row(row) => row,
    };
    let root = clean(&row.root.to_string_lossy());
    let label = clean(&row.label);
    let detail = clean(&row.detail);
    let class = |kind: &str| {
        format!(
            "ov-row {kind}{}",
            if row.selected { " focused" } else { "" }
        )
    };
    let fold = |expanded: bool, name: &str| {
        let op = if expanded { "Collapse" } else { "Expand" };
        button("fold")
            .class("ov-fold glyph")
            .name(format!("{op} {name}"))
            .fill(artwork::disclosure(art.product, expanded))
    };
    let count = || text().class("ov-count").content(row.count.to_string());
    match row.entry {
        Entry::Repository {
            visible,
            active,
            expanded,
        } => {
            let kind = match (visible, active) {
                (true, true) => "ov-repo active",
                (true, false) => "ov-repo",
                (false, _) => "ov-repo muted",
            };
            let mut line = view().class(class(kind)).fill(
                button("toggle")
                    .class("ov-check glyph")
                    .name(format!(
                        "{} repository {root}",
                        if visible { "Hide" } else { "Show" }
                    ))
                    .label(glyph(if visible { "ref-on" } else { "ref-off" })),
            );
            if visible {
                line = line.fill(fold(expanded, &format!("repository {root}")));
            }
            let title = if active {
                format!("●  {label}")
            } else {
                label
            };
            let state = if active { ", active" } else { "" };
            line = line.fill(
                button("open")
                    .class("ov-main")
                    .name(format!("Select repository {root}{state}, {detail}"))
                    .fill((
                        text().class("ov-title").content(title),
                        text().class("ov-detail").content(detail),
                    )),
            );
            if visible {
                line = line.fill((
                    count(),
                    button("rebase")
                        .class("ov-manage ov-rebase")
                        .name(format!("Rebase repository {root}"))
                        .label("Rebase"),
                ));
            }
            line.fill(
                button("manage")
                    .class("ov-manage")
                    .name(format!("Manage repository {root}"))
                    .label("Open"),
            )
        }
        Entry::Group(group, expanded) => {
            let title = format!("{} in {root}", group.title());
            view().class(class("ov-group")).fill((
                fold(expanded, &title),
                button("open")
                    .class("ov-group-main")
                    .name(format!("Toggle {title}, {}", row.count))
                    .fill((text().class("ov-title").content(label), count())),
            ))
        }
        Entry::File(change) => {
            let path = clean(&row.root.join(&change.path).to_string_lossy());
            let title = format!("{path} in {}", change.group.title());
            let mut line = view().class(class("ov-file")).fill((
                text()
                    .class(change_class(change.kind))
                    .content(change_mark(change.kind).to_string()),
                art.file(&change.path),
                button("open")
                    .class("ov-main")
                    .name(format!("Compare {title}"))
                    .fill((
                        text().class("ov-title").content(label),
                        text()
                            .class(if detail.is_empty() {
                                "hidden"
                            } else {
                                "ov-detail"
                            })
                            .content(detail),
                    )),
            ));
            if change.kind != 'D' {
                line = line.fill(
                    button("file")
                        .class("scm-open")
                        .name(format!("Open file {title}"))
                        .fill(product::symbol(art.product, "go-to-file", glyph("open"))),
                );
            }
            let staged = change.group == Group::Staged;
            let op = if staged { "Unstage" } else { "Stage" };
            line.fill(
                button("toggle")
                    .class("scm-stage")
                    .name(format!("{op} file {title}"))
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

    fn repo(i: usize) -> Row {
        Row {
            root: format!("{i}/lib").into(),
            entry: Entry::Repository {
                visible: i != 3,
                active: i == 0,
                expanded: i != 3,
            },
            label: "lib-with-a-very-long-display-name".into(),
            detail: "main".into(),
            count: 1234,
            selected: i == 1,
        }
    }

    fn rows() -> Vec<Row> {
        let mut rows = (0..105).map(repo).collect::<Vec<_>>();
        rows[1] = Row {
            entry: Entry::Group(Group::Changes, true),
            selected: true,
            label: "Changes".into(),
            detail: String::new(),
            ..repo(0)
        };
        rows
    }

    #[test]
    fn selected_page_uses_absolute_indexes_and_path() {
        let mut rows = rows();
        rows[1].selected = false;
        rows[103].selected = true;
        assert!(details(&rows).contains("103/lib"));
        let page = page(&rows, 17);
        assert_eq!(page.len(), 6);
        assert!(matches!(&page[0], (17, 99, Content::Pager(_))));
        assert!(matches!(&page[4], (17, 103, Content::Row(r)) if r.selected));
    }

    #[test]
    fn repeated_labels_bind_the_rendered_index_and_generation() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope()).overview;
        let calls = app.scope().cage(Vec::new());
        let send = move |a| calls.revise(|v| v.push(a));
        set(ui.epoch, 7);
        set(ui.rows, rows());
        app.mount(view().fill((
            summary(app.scope().cage(String::new()), send),
            ui.panel(view(), send),
        )))
        .unwrap();
        let click = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        click("Show changes across repositories");
        click("Show all repositories");
        click("Show only active repository");
        click("Refresh repository changes");
        click("Rescan repositories");
        click("Select repository 0/lib, active, main");
        click("Hide repository 2/lib");
        click("Show repository 3/lib");
        click("Collapse repository 0/lib");
        click("Collapse Changes in 0/lib");
        click("Toggle Changes in 0/lib, 1234");
        click("Manage repository 2/lib");
        click("Rebase repository 2/lib");
        click("↓  Next 5");
        let list = ui.list.get_untracked();
        set(ui.epoch, 8);
        app.flush().unwrap();
        assert!(list.is_some() && list == ui.list.get_untracked());
        click("Manage repository 2/lib");
        click("Back to single repository");
        assert!(
            calls.get_untracked()
                == [
                    Action::Cmd("gitOverview".into()),
                    Action::Cmd("gitOverviewAll".into()),
                    Action::Cmd("gitOverviewOnly".into()),
                    Action::Cmd("gitRefresh".into()),
                    Action::Cmd("gitRescan".into()),
                    Action::Overview(7, 0, "open"),
                    Action::Overview(7, 2, "toggle"),
                    Action::Overview(7, 3, "toggle"),
                    Action::Overview(7, 0, "fold"),
                    Action::Overview(7, 1, "fold"),
                    Action::Overview(7, 1, "open"),
                    Action::Overview(7, 2, "manage"),
                    Action::Overview(7, 2, "rebase"),
                    Action::Overview(7, 100, "select"),
                    Action::Overview(8, 2, "manage"),
                    Action::Cmd("gitOverviewClose".into()),
                ]
        );
    }

    #[test]
    fn overview_owns_the_narrow_sidebar_and_restores_the_previous_mode() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            include_str!("../ui/scm.css"),
            include_str!("../ui/artifacts.css"),
            include_str!("../ui/overview.css"),
            include_str!("../ui/repositories.css"),
            include_str!("../ui/scm_tree.css"),
            include_str!("../ui/history.css")
        ));
        let app = win.app();
        let scm = ScmUi::new(app.scope());
        let ui = scm.overview;
        let input = sapid::text_field()
            .unstyled()
            .class("field")
            .node_ref(ui.node)
            .name("Filter changes")
            .value(ui.query);
        set(
            scm.summary,
            "main · 1 staged · 1000 changes · origin/main".into(),
        );
        set(ui.message, "2 visible · 1 unavailable".into());
        set(ui.rows, rows());
        win.mount(
            view().class("workbench scm").fill(
                view().class("body").fill(view().class("sidebar").fill(
                    view().class_fn(move || scm.pane_class()).fill((
                        ui.panel(input, |_| {}),
                        view().class("scm-working").fill((
                            scm.header(|_| {}),
                            view().class("repo-toolbar").name("Repository picker"),
                            summary(scm.summary, |_| {}),
                            view().class("changes-pane"),
                        )),
                    )),
                )),
            ),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |name| -> Rect {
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
        let launch = bounds("Show changes across repositories");
        let picker = bounds("Repository picker");
        assert!(
            launch.width > 48. && launch.x + launch.width <= 250.,
            "{launch:?}"
        );
        assert!(picker.y + picker.height <= launch.y + 1.);
        set(ui.open, true);
        settle();
        let back = bounds("Back to single repository");
        let rescan = bounds("Rescan repositories");
        let refresh = bounds("Refresh repository changes");
        assert!(back.width > 28. && back.x + back.width <= rescan.x + 1.);
        assert!(rescan.x + rescan.width <= refresh.x + 1. && refresh.x + refresh.width <= 250.);
        let input = bounds("Filter changes");
        let all = bounds("Show all repositories");
        let active = bounds("Show only active repository");
        assert!(
            input.width > 120. && input.x + input.width <= all.x,
            "{input:?} {all:?}"
        );
        assert!(all.x + all.width <= active.x && active.x + active.width <= 250.);
        let list = bounds("Changes by repository");
        let details = bounds("Selected change details");
        assert!(
            list.height > 350. && list.y + list.height <= details.y + 1.,
            "{list:?} {details:?}"
        );
        let first = bounds("Select repository 0/lib, active, main");
        let group = bounds("Toggle Changes in 0/lib, 1234");
        let manage = bounds("Manage repository 0/lib");
        let rebase = bounds("Rebase repository 0/lib");
        assert!(rebase.width >= 42. && rebase.x + rebase.width <= manage.x);
        assert!(
            (group.y - first.y - PITCH).abs() < 1.,
            "{first:?} {group:?}"
        );
        assert!(first.width > 70. && first.x + first.width <= manage.x);
        assert!(manage.width >= 36. && manage.x + manage.width <= list.x + list.width);
        set(ui.open, false);
        set(scm.history, true);
        settle();
        assert!(bounds("Show Git Changes").width > 30.);
        set(scm.artifacts.open, true);
        settle();
        assert!(bounds("Back to Changes").width > 30.);
        set(scm.artifacts.open, false);
        set(scm.history, false);
        settle();
        assert_eq!(
            bounds("Show changes across repositories").width,
            launch.width
        );
    }
}
