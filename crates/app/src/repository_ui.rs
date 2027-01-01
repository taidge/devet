//! The active repository stays above the scroll host, including when a
//! palette selection comes from well beyond the visible list.
use super::*;
use glory::render::{ContextEditPolicy, Role, SemanticId, Semantics};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn branch_label(branch: &str) -> String {
    branch
        .strip_prefix("Detached · ")
        .unwrap_or(branch)
        .to_owned()
}

fn menu_region() -> Box<Semantics> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    Box::new(Semantics {
        id: Some(
            SemanticId::new(format!(
                "repo-menu-{}",
                NEXT.fetch_add(1, Ordering::Relaxed)
            ))
            .unwrap(),
        ),
        context_menu: Some(ContextEditPolicy::Native),
        ..Default::default()
    })
}

fn terminal_button(icons: ProductIcons, name: String, send: impl Fn() + 'static) -> impl Widget {
    sapid::button()
        .unstyled()
        .class("repo-tool repo-terminal")
        .name(name)
        .fill(product::symbol(icons, "terminal", glyph("terminal")))
        .on_press(send)
}

// Retain the repository name and its nearest parents in narrow panes. The
// accessible name always uses the full label and the action the original path.
fn compact(label: &str, cells: usize) -> String {
    if label.width() <= cells {
        return label.to_owned();
    }
    let mut start = label.len();
    let mut used = 1;
    for (offset, g) in label.grapheme_indices(true).rev() {
        used += g.width();
        if used > cells {
            break;
        }
        start = offset;
    }
    format!("…{}", &label[start..])
}

#[derive(Clone, Copy)]
pub(crate) struct RepositoryUi {
    icons: ProductIcons,
    header: Cage<Header>,
    active: Cage<Vec<Item>>,
    others: Cage<Vec<Item>>,
}

#[derive(Clone, Default, PartialEq)]
struct Header {
    count: usize,
    selected: String,
    current: Option<(u64, PathBuf)>,
    branch: String,
    scanning: bool,
    truncated: bool,
    by_name: bool,
    collapsed: bool,
}

impl Header {
    fn multiple(&self) -> bool {
        self.count > 1
    }

    fn expanded(&self) -> bool {
        self.multiple() && !self.collapsed
    }

    fn title(&self) -> String {
        if self.scanning && (self.selected.is_empty() || self.expanded()) {
            "Scanning…".into()
        } else if self.expanded() {
            "Repositories".into()
        } else if !self.selected.is_empty() {
            compact(&self.selected, if self.multiple() { 13 } else { 16 })
        } else if self.count == 0 {
            "No repositories".into()
        } else {
            "Choose repository".into()
        }
    }

    fn count_label(&self) -> String {
        if self.truncated {
            format!("{}+", self.count)
        } else if self.multiple() {
            self.count.to_string()
        } else {
            String::new()
        }
    }

    fn name(&self) -> String {
        let verb = if self.expanded() {
            "Collapse repositories"
        } else if self.multiple() {
            "Expand repositories"
        } else {
            "Choose repository"
        };
        let mut name = format!("{verb}, {}", self.count);
        if self.truncated {
            name.push_str(", partial results");
        }
        if !self.selected.is_empty() {
            name.push_str(&format!(", {} on {}", self.selected, self.branch));
        }
        name
    }
}

impl RepositoryUi {
    pub(super) fn new(s: &Scope, icons: ProductIcons) -> Self {
        Self {
            icons,
            header: s.cage(Header::default()),
            active: s.cage(Vec::new()),
            others: s.cage(Vec::new()),
        }
    }

    pub(crate) fn update(self, rows: Vec<Item>, scanning: bool, truncated: bool, by_name: bool) {
        let mut header = Header {
            count: rows.len(),
            scanning,
            truncated,
            by_name,
            collapsed: self.header.with_untracked(|h| h.collapsed),
            ..Default::default()
        };
        if let Some(selected) = rows.iter().find(|r| r.active) {
            header.selected = selected.label.clone();
            header.branch = selected.detail.clone();
            if let Action::Repository(epoch, root) = &selected.action {
                header.current = Some((*epoch, root.clone()));
            }
        }
        let (active, others) = if header.multiple() {
            rows.into_iter().partition(|r| r.active)
        } else {
            (Vec::new(), Vec::new())
        };
        set(self.header, header);
        set(self.active, active);
        set(self.others, others);
    }

    pub(super) fn widget(self, bus: &Bus) -> impl Widget {
        let bus = bus.clone();
        self.panel(move |a| bus.send(a))
    }

    fn panel(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let command = |cmd: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .on_press(move || send(Action::Cmd(cmd.into())))
        };
        let header = self.header;
        let toggle = send.clone();
        let menu = send.clone();
        let current = send.clone();
        // A single repository and a folded list both retain a visible
        // terminal action. Key its callback by the rendered epoch and path.
        let header_button = each(header.map(|h| {
            h.current
                .iter()
                .filter(|_| !h.expanded())
                .cloned()
                .collect::<Vec<_>>()
        }))
        .key(Clone::clone)
        .seed(move |(epoch, root)| {
            let current = current.clone();
            terminal_button(
                self.icons,
                "Terminal actions for current repository".into(),
                move || current(Action::RepositoryTerminal(epoch, root.clone(), None)),
            )
        });
        let entries = |items: Cage<Vec<Item>>| {
            let send = send.clone();
            each(items).key(Clone::clone).seed(move |row| {
                let send = send.clone();
                let name = if row.active {
                    "Current repository"
                } else {
                    "Switch to repository"
                };
                let switch = row.action.clone();
                let menu = send.clone();
                let open_menu = move || {
                    if let Action::Repository(epoch, root) = &row.action {
                        menu(Action::RepositoryTerminal(*epoch, root.clone(), None));
                    }
                };
                let context = open_menu.clone();
                let select = sapid::button()
                    .unstyled()
                    .name(format!("{name} {}, branch {}", row.label, row.detail))
                    .class(if row.active {
                        "repo-row repo-selected"
                    } else {
                        "repo-row"
                    })
                    .fill((
                        product::picture(
                            self.icons,
                            if row.active { "repo-selected" } else { "repo" },
                            14.,
                            |s| s.foreground,
                            move || {
                                text()
                                    .class("glyph repo-mark")
                                    .selectable(false)
                                    .content(glyph(if row.active { "ref-on" } else { "folder" }))
                            },
                        ),
                        text().class("repo-path").content(compact(&row.label, 19)),
                        text()
                            .class("repo-branch")
                            .content(branch_label(&row.detail)),
                    ))
                    .on_press(move || send(switch.clone()));
                view()
                    .role(Role::Group)
                    .name(format!("Repository {}", row.label))
                    .class("repo-entry")
                    .semantics(Some(menu_region()))
                    .on(context_menu, move |_| context())
                    .fill((
                        select,
                        terminal_button(
                            self.icons,
                            format!("Terminal actions for {}", row.label),
                            open_menu,
                        ),
                    ))
            })
        };
        view()
            .role(glory::render::Role::Group)
            .name("Git repositories")
            .class(header.map(|h| {
                if h.expanded() {
                    "repo-pane repo-open"
                } else if h.multiple() {
                    "repo-pane"
                } else {
                    "repo-pane repo-single"
                }
                .to_owned()
            }))
            .fill((
                view()
                    .class("repo-toolbar")
                    .role(Role::Group)
                    .name("Repository actions")
                    .semantics(Some(menu_region()))
                    .on(context_menu, move |_| {
                        if let Some((epoch, root)) = header.with_untracked(|h| h.current.clone()) {
                            menu(Action::RepositoryTerminal(epoch, root, None));
                        }
                    })
                    .fill((
                        sapid::button()
                            .unstyled()
                            .class("repo-toggle")
                            .name(header.map(Header::name))
                            .fill((
                                text().class("glyph repo-chevron").content(header.map(|h| {
                                    glyph(if h.expanded() {
                                        "down"
                                    } else if h.multiple() {
                                        "collapsed"
                                    } else {
                                        "folder"
                                    })
                                    .to_owned()
                                })),
                                text()
                                    .class("repo-title")
                                    .content(header.map(Header::title)),
                                text()
                                    .class(header.map(|h| {
                                        if h.multiple() || h.branch.is_empty() {
                                            "hidden"
                                        } else {
                                            "repo-branch"
                                        }
                                        .to_owned()
                                    }))
                                    .content(header.map(|h| branch_label(&h.branch))),
                                text()
                                    .class(header.map(|h| {
                                        if h.truncated {
                                            "repo-count partial"
                                        } else if h.multiple() {
                                            "repo-count"
                                        } else {
                                            "hidden"
                                        }
                                        .to_owned()
                                    }))
                                    .content(header.map(Header::count_label)),
                            ))
                            .on_press(move || {
                                if header.with_untracked(Header::multiple) {
                                    header.revise(|h| h.collapsed = !h.collapsed);
                                } else {
                                    toggle(Action::Cmd("gitRepositories".into()));
                                }
                            }),
                        header_button,
                        command("gitSortRepositories")
                            .class("repo-sort")
                            .name(header.map(|h| {
                                if h.by_name {
                                    "Sort repositories by path"
                                } else {
                                    "Sort repositories by name"
                                }
                                .to_owned()
                            }))
                            .label(
                                header.map(|h| if h.by_name { "Name" } else { "Path" }.to_owned()),
                            ),
                        command("gitRepositories")
                            .class("repo-tool")
                            .name("Search repositories")
                            .fill(product::symbol(self.icons, "search", glyph("search"))),
                        command("gitRescan")
                            .class("repo-tool")
                            .enabled(header.map(|h| !h.scanning))
                            .name("Rescan repositories")
                            .fill(product::symbol(self.icons, "refresh", glyph("refresh"))),
                    )),
                view().class("repo-body").fill((
                    entries(self.active),
                    view()
                        .class("repo-list scroll")
                        .role(glory::render::Role::Group)
                        .name("Other repositories")
                        .style(self.others.map(|rows| {
                            Style::new().height(Length::Px(rows.len().min(3) as f64 * 26.))
                        }))
                        .fill(entries(self.others)),
                )),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, Query, QueryValue, Rect};
    use std::sync::mpsc;

    fn row(epoch: u64, label: &str, active: bool) -> Item {
        Item {
            label: label.into(),
            detail: "main".into(),
            active,
            action: Action::Repository(epoch, std::path::Path::new("workspace").join(label)),
            depth: 0,
            icon: "git".into(),
        }
    }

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
        panic!("missing control {name}");
    }

    #[test]
    fn terminal_controls_carry_their_own_repository_without_selecting_it() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope()).repositories;
        let calls = app.scope().cage(Vec::new());
        app.mount(ui.panel(move |a| calls.revise(|list| list.push(a))))
            .unwrap();
        let click = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        ui.update(
            vec![row(5, "one", false), row(5, "two", true)],
            false,
            false,
            false,
        );
        app.flush().unwrap();
        click("Terminal actions for one");
        click("Terminal actions for two");
        click("Collapse repositories, 2, two on main");
        app.flush().unwrap();
        click("Terminal actions for current repository");
        ui.update(vec![row(9, "one", true)], false, false, false);
        app.flush().unwrap();
        click("Terminal actions for current repository");
        let expected = |epoch, root: &str| {
            Action::RepositoryTerminal(epoch, PathBuf::from("workspace").join(root), None)
        };
        assert!(
            calls.get_untracked()
                == [
                    expected(5, "one"),
                    expected(5, "two"),
                    expected(5, "two"),
                    expected(9, "one"),
                ]
        );
    }

    #[test]
    fn selects_by_rendered_epoch_and_path_and_keeps_collapse_on_update() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope()).repositories;
        let calls = app.scope().cage(Vec::new());
        app.mount(ui.panel(move |a| calls.revise(|list| list.push(a))))
            .unwrap();
        let click = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        let rows = |epoch| vec![row(epoch, "api/tools", false), row(epoch, "ui/tools", true)];
        ui.update(rows(12), false, true, false);
        app.flush().unwrap();
        assert_eq!(ui.header.get_untracked().count_label(), "2+");
        click("Switch to repository api/tools, branch main");
        click("Search repositories");
        click("Rescan repositories");
        click("Sort repositories by name");
        click("Collapse repositories, 2, partial results, ui/tools on main");
        ui.update(rows(13), false, false, true);
        app.flush().unwrap();
        assert_eq!(ui.header.get_untracked().title(), "ui/tools");
        click("Expand repositories, 2, ui/tools on main");
        app.flush().unwrap();
        click("Switch to repository api/tools, branch main");
        click("Sort repositories by path");
        assert!(
            calls.get_untracked()
                == [
                    row(12, "api/tools", false).action,
                    Action::Cmd("gitRepositories".into()),
                    Action::Cmd("gitRescan".into()),
                    Action::Cmd("gitSortRepositories".into()),
                    row(13, "api/tools", false).action,
                    Action::Cmd("gitSortRepositories".into()),
                ]
        );
        ui.update(vec![], true, false, false);
        assert_eq!(ui.header.get_untracked().title(), "Scanning…");
        ui.update(vec![], false, false, false);
        assert_eq!(ui.header.get_untracked().title(), "No repositories");
        assert_eq!(compact("libraries/packages/api/tools", 10), "…api/tools");
        assert_eq!(compact("libraries/🧑‍💻/界", 6), "…🧑‍💻/界");
    }

    fn bounds(app: &glory::App, name: &str) -> Rect {
        let (tx, rx) = mpsc::channel();
        app.scope()
            .request(Query::Bounds(named(app, name)), move |result| {
                if let Ok(QueryValue::Bounds(r)) = result {
                    let _ = tx.send(r);
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    }

    #[test]
    fn narrow_sidebar_keeps_current_repository_above_a_bounded_list() {
        use glory::apace::shell::WindowApp;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/scm.css"),
            "\n",
            include_str!("../ui/repositories.css")
        ));
        let app = win.app();
        let ui = ScmUi::new(app.scope()).repositories;
        let mut entries: Vec<_> = (0..30)
            .map(|i| row(1, &format!("a/very/long/path/{i}/app"), false))
            .collect();
        entries.push(row(1, "team/app", true));
        ui.update(entries, false, false, false);
        win.mount(
            view().class("workbench scm").fill(
                view().class("body").fill(
                    view().class("sidebar").fill(
                        view()
                            .class("scm-pane")
                            .fill((ui.panel(|_| {}), view().class("scm-list scroll"))),
                    ),
                ),
            ),
        )
        .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let pane = bounds(app, "Git repositories");
        let active = bounds(app, "Current repository team/app, branch main");
        let terminal = bounds(app, "Terminal actions for team/app");
        assert!(
            terminal.width > 20.
                && terminal.x >= active.x + active.width - 1.
                && terminal.x + terminal.width <= pane.x + pane.width,
            "{terminal:?} {active:?}"
        );
        let list = bounds(app, "Other repositories");
        let scan = bounds(app, "Rescan repositories");
        assert!((245.0..=250.0).contains(&pane.width), "{pane:?}");
        assert!((75.0..=80.0).contains(&list.height), "{list:?}");
        assert!(
            active.height >= 25. && active.y + active.height <= list.y + 1.,
            "{active:?} {list:?}"
        );
        assert!(
            scan.width > 20. && scan.x + scan.width <= pane.x + pane.width,
            "{scan:?}"
        );
        ui.update(vec![row(2, "team/app", true)], false, false, false);
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let single = bounds(app, "Git repositories");
        assert!((29.0..=32.0).contains(&single.height), "{single:?}");
        let terminal = bounds(app, "Terminal actions for current repository");
        assert!(terminal.width > 20. && terminal.x + terminal.width <= single.x + single.width);
    }
}
