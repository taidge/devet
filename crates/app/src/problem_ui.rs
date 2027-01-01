//! The filter stays mounted while keyed diagnostic rows are replaced. Every
//! location action uses the epoch of its row, including secondary actions.
use super::{Action, Bus, Focus, Item, Node, field, glyph};
use crate::problems::Filter;
use glory::prelude::*;

#[derive(Clone, Copy)]
pub struct ProblemUi {
    pub node: Node,
    pub query: Cage<String>,
    pub options: Cage<Filter>,
    pub rows: Cage<Vec<Item>>,
    pub count: Cage<String>,
    pub empty: Cage<String>,
    pub detail: Cage<String>,
    list: Node,
}

impl ProblemUi {
    pub fn new(s: &Scope) -> Self {
        Self {
            node: s.cage(None),
            query: s.cage(String::new()),
            options: s.cage(Filter::default()),
            rows: s.cage(Vec::new()),
            count: s.cage(String::new()),
            empty: s.cage("No problems reported.".into()),
            detail: s.cage(String::new()),
            list: s.cage(None),
        }
    }

    pub fn scroll(self, scope: &Scope, index: usize) {
        if let Some(node) = self.list.get_untracked() {
            let _ = scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: index.saturating_sub(1) as f64 * 26.,
            });
        }
    }

    pub(super) fn widget(self, bus: &Bus) -> impl Widget {
        let input = field(
            self.node,
            self.query,
            "Filter problems · text, *.rs, @source:name",
            bus,
            Focus::Problems,
        );
        let bus = bus.clone();
        self.panel(input, move |action| bus.send(action))
    }

    fn panel(self, input: impl Widget, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let command = |name: &'static str, cmd: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class("pb-control")
                .name(name)
                .on_press(move || send(Action::Cmd(cmd.into())))
        };
        let toggle =
            |name: &'static str, cmd: &'static str, icon: &'static str, on: fn(&Filter) -> bool| {
                command(name, cmd)
                    .name(
                        self.options
                            .map(move |f| format!("{name}, {}", if on(f) { "on" } else { "off" })),
                    )
                    .class(self.options.map(move |f| {
                        let state = if on(f) { " enabled" } else { "" };
                        if icon.is_empty() {
                            format!("pb-control{state}")
                        } else {
                            format!("pb-control glyph pb-{icon}{state}")
                        }
                    }))
                    .label(if icon.is_empty() {
                        "Active file"
                    } else {
                        glyph(icon)
                    })
            };
        let rows = send.clone();
        view()
            .class("pb-panel")
            .role(glory::render::Role::Group)
            .name("Problems")
            .fill((
                view().class("pb-toolbar").fill((
                    view().class("pb-search").fill((
                        input,
                        command("Reset problem filters", "problemClear")
                            .class("pb-control glyph")
                            .label(glyph("clear")),
                    )),
                    view().class("pb-switches").fill((
                        toggle("Errors", "problemErrors", "error", |f| f.errors),
                        toggle("Warnings", "problemWarnings", "warning", |f| f.warnings),
                        toggle("Information", "problemInfo", "info", |f| f.info),
                        toggle("Active file only", "problemActive", "", |f| f.active_file),
                    )),
                    view().class("pb-switches").fill((
                        command("Toggle problem sort order", "problemSort").label(
                            self.options.map(|f| {
                                if f.by_position {
                                    "Position"
                                } else {
                                    "Severity"
                                }
                                .to_owned()
                            }),
                        ),
                        command("Switch between file tree and table", "problemTable").label(
                            self.options
                                .map(|f| if f.table { "Table" } else { "Tree" }.to_owned()),
                        ),
                        command("Collapse problem groups", "problemCollapse")
                            .class("pb-control glyph")
                            .label(glyph("collapse"))
                            .enabled(self.options.map(|f| !f.table)),
                        command("Refresh diagnostics", "problemRefresh")
                            .class("pb-control glyph")
                            .label(glyph("refresh")),
                    )),
                )),
                view().class("pb-body").fill((
                    view()
                        .class(self.options.map(|f| {
                            if f.table {
                                "pb-results pb-table"
                            } else {
                                "pb-results"
                            }
                            .to_owned()
                        }))
                        .fill((
                            view().class("pb-header").fill((
                                text().class("pb-message").content("Message"),
                                text().class("pb-location").content("Source and location"),
                            )),
                            view().class("pb-list scroll").node_ref(self.list).fill((
                                text()
                                    .class(self.rows.map(|rows| {
                                        if rows.is_empty() {
                                            "pb-empty"
                                        } else {
                                            "hidden"
                                        }
                                        .to_owned()
                                    }))
                                    .content(self.empty),
                                each(self.rows)
                                    .key(Clone::clone)
                                    .seed(move |r| row(r, rows.clone())),
                            )),
                        )),
                    // Replace the scroller on selection changes so users always
                    // start at the first line of the new diagnostic.
                    each(self.detail.map(|detail| {
                        if detail.is_empty() {
                            vec![]
                        } else {
                            vec![detail.clone()]
                        }
                    }))
                    .key(Clone::clone)
                    .seed(|detail| {
                        view()
                            .class("pb-detail scroll")
                            .role(glory::render::Role::Group)
                            .name("Problem details")
                            .fill(
                                text()
                                    .class("pb-description")
                                    .selectable(true)
                                    .content(detail),
                            )
                    }),
                )),
            ))
    }
}

fn row(item: Item, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    let (icon, role, class) = match item.icon.as_str() {
        "group-open" => ("down", "Collapse file", "pb-file"),
        "group-closed" => ("collapsed", "Expand file", "pb-file"),
        "related" => ("references", "Related location", "pb-related"),
        "prev" => ("prev", "Previous page", "pb-page"),
        "next" => ("next", "Next page", "pb-page"),
        "error" => ("error", "Error", "pb-issue"),
        "warning" => ("warning", "Warning", "pb-issue"),
        _ => ("info", "Information", "pb-issue"),
    };
    let depth = item.depth.min(2);
    let selected = if item.active { " selected" } else { "" };
    let name = format!("{role}{selected}, {}, {}", item.label, item.detail);
    let open = send.clone();
    let mut line = view()
        .class(format!("pb-row pb-depth-{depth} {class}{selected}"))
        .fill(
            sapid::button()
                .unstyled()
                .name(name)
                .class("pb-open")
                .fill((
                    text()
                        .class(format!("pb-icon glyph i-{icon}"))
                        .content(glyph(icon)),
                    text().class("pb-message").content(item.label),
                    text().class("pb-location").content(item.detail),
                ))
                .on_press({
                    let action = item.action.clone();
                    move || open(action.clone())
                }),
        );
    if let Action::Problem(epoch, index, _) = item.action
        && matches!(class, "pb-issue" | "pb-related")
    {
        let extra = |label: &'static str, title: &'static str, op: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .name(title)
                .class("pb-extra glyph")
                .label(label)
                .on_press(move || send(Action::Problem(epoch, index, op)))
        };
        let mut actions = view().class("pb-actions").fill(extra(
            glyph("info"),
            "Show problem details",
            "details",
        ));
        if item.active {
            if class == "pb-issue" {
                actions = actions
                    .fill(extra(glyph("eye"), "View Problem in Editor", "peek"))
                    .fill(extra("Fix", "Quick fixes", "fix").class("pb-extra pb-fix"));
            }
            actions = actions
                .fill(extra(glyph("split"), "Open to the side", "side").class("pb-extra pb-side"));
        }
        line = line.fill(actions);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::set;
    use glory::render::{Event, NodeId};

    fn item(icon: &str, epoch: u64) -> Item {
        Item {
            label: "missing value".into(),
            detail: "test.rs:12".into(),
            icon: icon.into(),
            action: Action::Problem(epoch, 5, "open"),
            depth: 1,
            active: true,
        }
    }

    fn named(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut pending = tree.roots().to_vec();
        while let Some(id) = pending.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return Some(id);
            }
            pending.extend_from_slice(&node.children);
        }
        None
    }

    #[test]
    fn actions_keep_row_identity_and_skip_non_marker_fixes() {
        let app = glory::App::memory();
        let ui = ProblemUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        app.mount(ui.panel(input().node_ref(ui.node), move |a| {
            calls.revise(|v| v.push(a))
        }))
        .unwrap();
        let click = |name| {
            app.dispatch(named(&app, name).unwrap(), Event::Activate)
                .unwrap()
        };
        let field = ui.node.get_untracked().unwrap();
        set(ui.rows, vec![item("error", 3)]);
        set(ui.detail, "missing value\nmore details".into());
        app.flush().unwrap();
        assert!(named(&app, "Problem details").is_some());
        click("Error selected, missing value, test.rs:12");
        click("Show problem details");
        click("View Problem in Editor");
        click("Quick fixes");
        click("Open to the side");
        set(ui.rows, vec![item("related", 4)]);
        app.flush().unwrap();
        assert!(named(&app, "Quick fixes").is_none());
        click("Open to the side");
        assert!(matches!(
            calls.get_untracked().as_slice(),
            [
                Action::Problem(3, 5, "open"),
                Action::Problem(3, 5, "details"),
                Action::Problem(3, 5, "peek"),
                Action::Problem(3, 5, "fix"),
                Action::Problem(3, 5, "side"),
                Action::Problem(4, 5, "side"),
            ]
        ));
        for icon in ["prev", "next", "group-open", "group-closed"] {
            set(ui.rows, vec![item(icon, 5)]);
            app.flush().unwrap();
            assert!(named(&app, "Show problem details").is_none());
            assert!(named(&app, "Quick fixes").is_none());
            assert!(named(&app, "Open to the side").is_none());
        }
        set(ui.rows, vec![]);
        set(ui.detail, String::new());
        app.flush().unwrap();
        assert!(named(&app, "Problem details").is_none());
        assert_eq!(ui.node.get_untracked(), Some(field));
    }

    #[test]
    fn narrow_table_keeps_filter_and_results_visible_alongside_details() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        use std::sync::mpsc;

        let win = WindowApp::new();
        win.renderer().set_viewport(390, 620, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/problems.css")
        ));
        let scope = win.app().scope();
        let ui = ProblemUi::new(scope);
        set(ui.rows, vec![item("warning", 2)]);
        set(ui.detail, "diagnostic\n".repeat(50));
        set(
            ui.options,
            Filter {
                table: true,
                ..Default::default()
            },
        );
        let filter = sapid::text_field()
            .unstyled()
            .class("field")
            .name("Filter problems")
            .node_ref(ui.node)
            .value(ui.query);
        win.mount(
            view().class("workbench").fill(
                view()
                    .class("bottom-panel problems")
                    .fill((view().class("panel-tabs"), ui.panel(filter, |_| {}))),
            ),
        )
        .unwrap();
        let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let (tx, rx) = mpsc::channel();
        for node in [ui.node, ui.list] {
            let tx = tx.clone();
            scope
                .request(
                    Query::Bounds(node.get_untracked().unwrap()),
                    move |result| {
                        if let Ok(QueryValue::Bounds(rect)) = result {
                            let _ = tx.send(rect);
                        }
                    },
                )
                .unwrap();
        }
        settle();
        let input = rx.try_recv().unwrap();
        let list = rx.try_recv().unwrap();
        assert!(input.width > 100. && input.height >= 20., "{input:?}");
        assert!(
            list.width > 160. && list.height >= 26. && list.y >= input.y + input.height,
            "{list:?} {input:?}"
        );
    }

    #[test]
    fn toolbar_exposes_filter_state_and_disables_group_operations_in_table_mode() {
        let app = glory::App::memory();
        let ui = ProblemUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        app.mount(ui.panel(input(), move |a| {
            if let Action::Cmd(cmd) = a {
                calls.revise(|v| v.push(cmd));
            }
        }))
        .unwrap();
        let click = |name| {
            app.dispatch(named(&app, name).unwrap(), Event::Activate)
                .unwrap()
        };
        for name in [
            "Errors, on",
            "Warnings, on",
            "Information, on",
            "Active file only, off",
            "Toggle problem sort order",
            "Switch between file tree and table",
            "Collapse problem groups",
            "Reset problem filters",
            "Refresh diagnostics",
        ] {
            click(name);
        }
        set(
            ui.options,
            Filter {
                errors: false,
                table: true,
                ..Default::default()
            },
        );
        app.flush().unwrap();
        assert!(named(&app, "Errors, off").is_some());
        click("Collapse problem groups");
        assert_eq!(
            calls.get_untracked(),
            [
                "problemErrors",
                "problemWarnings",
                "problemInfo",
                "problemActive",
                "problemSort",
                "problemTable",
                "problemCollapse",
                "problemClear",
                "problemRefresh"
            ]
        );
    }
}
