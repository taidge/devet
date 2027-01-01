//! The Explorer outline retains its search field as symbols and pages change.
//! Row actions refer to source indexes in a particular outline generation.
use super::{Action, Bus, Focus, Node, field, glyph};
use devet_editor::outline_tree::{Options, Sort};
use glory::prelude::*;

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct OutlineRow {
    pub epoch: u64,
    pub index: usize,
    pub name: String,
    pub detail: String,
    pub kind: u32,
    pub line: usize,
    pub depth: usize,
    pub branch: bool,
    pub expanded: bool,
    pub active: bool,
    pub matched: bool,
    pub current: bool,
    pub errors: usize,
    pub warnings: usize,
}

#[derive(Clone, Copy)]
pub struct OutlineUi {
    pub node: Node,
    pub list: Node,
    pub query: Cage<String>,
    pub options: Cage<Options>,
    pub rows: Cage<Vec<OutlineRow>>,
    pub message: Cage<String>,
    pub count: Cage<String>,
}

impl OutlineUi {
    pub fn new(s: &Scope) -> Self {
        Self {
            node: s.cage(None),
            list: s.cage(None),
            query: s.cage(String::new()),
            options: s.cage(Options::default()),
            rows: s.cage(vec![]),
            message: s.cage(String::new()),
            count: s.cage(String::new()),
        }
    }

    pub fn scroll(self, scope: &Scope, index: usize) {
        if let Some(node) = self.list.get_untracked() {
            let _ = scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: index.saturating_sub(1) as f64 * 24.,
            });
        }
    }

    pub fn widget(self, bus: &Bus) -> impl Widget {
        let input = field(self.node, self.query, "Find symbols", bus, Focus::Outline);
        let bus = bus.clone();
        self.panel(input, move |action| bus.send(action))
    }

    fn panel(self, input: impl Widget, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let command = |cmd: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class("ol-opt")
                .on_press(move || send(Action::Cmd(cmd.into())))
        };
        let toggle = |cmd, label: &'static str, name: &'static str, on: fn(&Options) -> bool| {
            command(cmd)
                .label(label)
                .name(
                    self.options
                        .map(move |o| format!("{name}, {}", if on(o) { "on" } else { "off" })),
                )
                .class(
                    self.options
                        .map(move |o| if on(o) { "ol-opt enabled" } else { "ol-opt" }.to_owned()),
                )
        };
        let rows = send.clone();
        view()
            .role(glory::render::Role::Group)
            .name("Document outline")
            .class(
                self.options
                    .map(|o| if o.open { "ol-pane open" } else { "ol-pane" }.to_owned()),
            )
            .fill((
                view().class("ol-head").fill((
                    command("outlineToggle")
                        .class("ol-toggle")
                        .name(self.options.map(|o| {
                            if o.open {
                                "Collapse outline"
                            } else {
                                "Expand outline"
                            }
                            .to_owned()
                        }))
                        .fill((
                            text()
                                .class("ol-arrow glyph")
                                .content(self.options.map(|o| {
                                    glyph(if o.open { "down" } else { "collapsed" }).to_owned()
                                })),
                            text().class("ol-title").content("Outline"),
                            text().class("ol-count").content(self.count),
                        )),
                    view().class("ol-actions").fill((
                        toggle("outlineFollow", "Follow", "Follow cursor", |o| o.follow),
                        command("outlineSort")
                            .name("Cycle symbol sort order")
                            .label(self.options.map(|o| {
                                match o.sort {
                                    Sort::Position => "Position",
                                    Sort::Name => "Name",
                                    Sort::Kind => "Kind",
                                }
                                .to_owned()
                            })),
                        command("outlineCollapse")
                            .class("ol-icon-btn glyph")
                            .name("Collapse or expand all symbols")
                            .label(glyph("collapse")),
                    )),
                )),
                view().class("ol-body").fill((
                    view().class("ol-search").fill((
                        input,
                        command("outlineClear")
                            .class("ol-icon-btn glyph")
                            .name("Clear symbol search")
                            .enabled(self.query.map(|q| !q.is_empty()))
                            .label(glyph("close")),
                        toggle("outlineFilter", "Filter", "Hide nonmatching symbols", |o| {
                            o.filter
                        }),
                        toggle("outlineFuzzy", "Fuzzy", "Fuzzy matching", |o| o.fuzzy),
                    )),
                    text()
                        .class(
                            self.message.map(|m| {
                                if m.is_empty() { "hidden" } else { "ol-message" }.to_owned()
                            }),
                        )
                        .selectable(true)
                        .content(self.message),
                    view().class("ol-list scroll").node_ref(self.list).fill(
                        each(self.rows)
                            .key(Clone::clone)
                            .seed(move |row| symbol(row, rows.clone())),
                    ),
                )),
            ))
    }
}

// SymbolKind numbers, with zero reserved for local fold regions. Short
// type labels remain legible without a separate icon font.
fn kind(value: u32) -> (&'static str, &'static str) {
    match value {
        0 => ("{}", "Block"),
        1 => ("F", "File"),
        2 => ("M", "Module"),
        3 => ("N", "Namespace"),
        4 => ("P", "Package"),
        5 => ("C", "Class"),
        6 => ("m", "Method"),
        7 => ("p", "Property"),
        8 => ("f", "Field"),
        9 => ("+", "Constructor"),
        10 => ("E", "Enum"),
        11 => ("I", "Interface"),
        12 => ("fn", "Function"),
        13 => ("v", "Variable"),
        14 => ("K", "Constant"),
        15 => ("ab", "String"),
        16 => ("#", "Number"),
        17 => ("b", "Boolean"),
        18 => ("[]", "Array"),
        19 => ("O", "Object"),
        20 => ("k", "Key"),
        21 => ("∅", "Null"),
        22 => ("e", "Enum member"),
        23 => ("S", "Struct"),
        24 => ("!", "Event"),
        25 => ("±", "Operator"),
        26 => ("T", "Type parameter"),
        _ => ("·", "Symbol"),
    }
}

fn badge(count: usize, class: &'static str) -> impl Widget {
    text()
        .class(if count == 0 { "hidden" } else { class })
        .content(if count > 9 {
            "9+".into()
        } else {
            count.to_string()
        })
}

fn symbol(row: OutlineRow, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    let (epoch, index) = (row.epoch, row.index);
    let action = |op: &'static str| {
        let send = send.clone();
        sapid::button()
            .unstyled()
            .on_press(move || send(Action::Outline(epoch, index, op)))
    };
    let mut class = String::from("ol-row");
    if row.active {
        class.push_str(" selected");
    }
    if row.current {
        class.push_str(" at-cursor");
    }
    if row.matched {
        class.push_str(" matched");
    }
    let mut line = view().class(class);
    if row.kind == 100 {
        return line.fill(
            action("page")
                .class("ol-page")
                .name(row.name.clone())
                .label(row.name),
        );
    }
    let (tag, kind) = kind(row.kind);
    let mut name = format!("{kind} {}, line {}", row.name, row.line);
    if !row.detail.is_empty() {
        name.push_str(&format!(", {}", row.detail));
    }
    if row.current {
        name.push_str(", at cursor");
    }
    if row.active {
        name.push_str(", selected");
    }
    if row.errors != 0 || row.warnings != 0 {
        name.push_str(&format!(
            ", {} errors, {} warnings",
            row.errors, row.warnings
        ));
    }
    // Bound indentation so deeply nested declarations still leave room for
    // the name, both badges and opening a second editor in a 250px sidebar.
    line = line.fill(
        view()
            .class("ol-indent")
            .style(Style::new().width(Length::Px(row.depth.min(6) as f64 * 9.))),
    );
    if row.branch {
        let op = if row.expanded { "Collapse" } else { "Expand" };
        line = line.fill(
            action("toggle")
                .class("ol-branch glyph")
                .name(format!("{op} {}", row.name))
                .label(glyph(if row.expanded { "down" } else { "collapsed" })),
        );
    } else {
        line = line.fill(view().class("ol-no-branch"));
    }
    let tone = match row.kind {
        6 | 9 | 12 => "ol-kind ol-call",
        5 | 10 | 11 | 23 | 26 => "ol-kind ol-type",
        2..=4 | 14 | 22 => "ol-kind ol-value",
        _ => "ol-kind",
    };
    let side = action("side")
        .class("ol-side")
        .name(format!("Open {} to the side", row.name))
        .label(glyph("split"));
    line.fill((
        action("open").class("ol-open").name(name).fill((
            text().class(tone).content(tag),
            text()
                .class("ol-name")
                .content(row.name.replace(['\r', '\n'], " ")),
            text()
                .class(if row.detail.is_empty() {
                    "hidden"
                } else {
                    "ol-detail"
                })
                .content(row.detail.replace(['\r', '\n'], " ")),
            badge(row.errors, "ol-badge ol-error"),
            badge(row.warnings, "ol-badge ol-warning"),
            text().class("ol-line").content(row.line.to_string()),
        )),
        side,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::set;
    use glory::render::{Event, NodeId};

    fn selected() -> OutlineRow {
        OutlineRow {
            epoch: 8,
            index: 17,
            name: "amount".into(),
            detail: "u32".into(),
            kind: 12,
            line: 10,
            depth: 3,
            branch: true,
            expanded: false,
            active: true,
            current: true,
            matched: true,
            errors: 2,
            warnings: 11,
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
    fn page_and_branch_actions_capture_their_displayed_generation() {
        let app = glory::App::memory();
        let ui = OutlineUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        set(
            ui.options,
            Options {
                open: true,
                ..Default::default()
            },
        );
        set(ui.rows, vec![selected()]);
        app.mount(ui.panel(input().node_ref(ui.node), move |a| {
            calls.revise(|v| v.push(a))
        }))
        .unwrap();
        let click = |name| {
            app.dispatch(named(&app, name).unwrap(), Event::Activate)
                .unwrap()
        };
        click("Expand amount");
        click("Function amount, line 10, u32, at cursor, selected, 2 errors, 11 warnings");
        click("Open amount to the side");
        let node = ui.node.get_untracked().unwrap();
        set(
            ui.rows,
            vec![OutlineRow {
                kind: 100,
                epoch: 9,
                index: 18,
                name: "Next page".into(),
                ..selected()
            }],
        );
        app.flush().unwrap();
        assert!(named(&app, "Expand amount").is_none());
        assert!(named(&app, "Open amount to the side").is_none());
        click("Next page");
        assert!(matches!(
            calls.get_untracked().as_slice(),
            [
                Action::Outline(8, 17, "toggle"),
                Action::Outline(8, 17, "open"),
                Action::Outline(8, 17, "side"),
                Action::Outline(9, 18, "page"),
            ]
        ));
        assert_eq!(ui.node.get_untracked(), Some(node));
    }

    #[test]
    fn search_toggles_follow_the_current_options() {
        let app = glory::App::memory();
        let ui = OutlineUi::new(app.scope());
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
        click("Expand outline");
        set(
            ui.options,
            Options {
                open: true,
                follow: true,
                sort: Sort::Kind,
                ..Default::default()
            },
        );
        set(ui.query, "amt".into());
        app.flush().unwrap();
        for name in [
            "Follow cursor, on",
            "Cycle symbol sort order",
            "Collapse or expand all symbols",
            "Hide nonmatching symbols, on",
            "Fuzzy matching, on",
            "Clear symbol search",
            "Collapse outline",
        ] {
            click(name);
        }
        assert_eq!(
            calls.get_untracked(),
            [
                "outlineToggle",
                "outlineFollow",
                "outlineSort",
                "outlineCollapse",
                "outlineFilter",
                "outlineFuzzy",
                "outlineClear",
                "outlineToggle"
            ]
        );
    }

    #[test]
    fn opening_outline_leaves_both_scroll_regions_visible_in_a_narrow_explorer() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        use std::sync::mpsc;

        let win = WindowApp::new();
        win.renderer().set_viewport(760, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/outline.css")
        ));
        let app = win.app();
        let ui = OutlineUi::new(app.scope());
        let tree = app.scope().cage(None);
        let input = sapid::text_field()
            .unstyled()
            .class("field")
            .node_ref(ui.node)
            .name("Find symbols")
            .value(ui.query);
        set(ui.count, "2 / 240".into());
        set(
            ui.rows,
            (0..40)
                .map(|index| OutlineRow {
                    index,
                    depth: 200,
                    ..selected()
                })
                .collect(),
        );
        win.mount(view().class("workbench").fill(view().class("body").fill(
            view().class("sidebar").fill(view().class("files").fill((
                view().class("sidehead"),
                view().class("project"),
                view().class("tree scroll").node_ref(tree),
                ui.panel(input, |_| {}),
            ))),
        )))
        .unwrap();
        let bounds = |node: NodeId| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(node), move |result| {
                    if let Ok(QueryValue::Bounds(r)) = result {
                        let _ = tx.send(r);
                    }
                })
                .unwrap();
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            rx.try_recv().unwrap()
        };
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let panel = named(app, "Document outline").unwrap();
        let compact = bounds(panel);
        assert!((28.0..=34.0).contains(&compact.height), "{compact:?}");
        set(
            ui.options,
            Options {
                open: true,
                ..Default::default()
            },
        );
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let expanded = bounds(panel);
        let files = bounds(tree.get_untracked().unwrap());
        let query = bounds(ui.node.get_untracked().unwrap());
        let list = bounds(ui.list.get_untracked().unwrap());
        assert!((265.0..315.0).contains(&expanded.height), "{expanded:?}");
        assert!(
            files.height > 220. && files.y + files.height <= expanded.y + 1.,
            "{files:?} {expanded:?}"
        );
        assert!(
            query.width > 90. && list.width > 230. && list.height > 160.,
            "{query:?} {list:?}"
        );
    }
}
