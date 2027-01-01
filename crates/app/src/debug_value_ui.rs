//! A pause-scoped value tree. Keep text outside the disclosure buttons so
//! names, values and types can be selected even on expandable variables.
use super::*;
use crate::{
    app::Action,
    dap::{Hover, Variable, VariableAction},
    ui::set,
};
use glory::render::{NodeId, Rect};

type Header = (u64, String, Option<u64>);

#[derive(Clone, Copy)]
pub(crate) struct ValueUi {
    pub(crate) node: Cage<Option<NodeId>>,
    bounds: Cage<Rect>,
    header: Cage<Vec<Header>>,
    rows: Cage<Vec<Row>>,
    pending: Cage<bool>,
    status: Cage<String>,
}

impl ValueUi {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            node: s.cage(None),
            bounds: s.cage(Rect::default()),
            header: s.cage(vec![]),
            rows: s.cage(vec![]),
            pending: s.cage(false),
            status: s.cage(String::new()),
        }
    }

    pub(crate) fn show(self, rect: Rect, data: Hover) {
        let root = data.rows.first().map(|v| v.target);
        let status = if data.pending && root.is_none() {
            "Loading value…".into()
        } else if !data.error.is_empty() {
            data.error
        } else if root.is_none() {
            "No value available".into()
        } else {
            String::new()
        };
        set(self.bounds, rect);
        set(self.pending, data.pending);
        set(self.status, status);
        set(self.rows, flatten(data.rows));
        set(self.header, vec![(data.token, data.expression, root)]);
    }

    pub(crate) fn visible(self) -> bool {
        self.header.with_untracked(|h| !h.is_empty())
    }

    pub(crate) fn clear(self) {
        if self.visible() {
            set(self.header, vec![]);
            set(self.rows, vec![]);
            set(self.pending, false);
            set(self.status, String::new());
        }
    }

    pub(crate) fn contains(self, (px, py): (f64, f64)) -> bool {
        self.visible()
            && self.bounds.with_untracked(|r| {
                px >= r.x && px < r.x + r.width && py >= r.y && py < r.y + r.height
            })
    }

    pub(crate) fn widget(self, bus: &crate::app::Bus) -> impl Widget {
        let bus = bus.clone();
        self.card(move |a| bus.send(a))
    }

    fn card(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        view()
            .node_ref(self.node)
            .role(glory::render::Role::Group)
            .name("Debug value")
            .class(self.header.map(|h| {
                if h.is_empty() {
                    "hidden"
                } else {
                    "dv-value-card"
                }
                .to_owned()
            }))
            .style(self.bounds.map(|r| {
                at(r.x, r.y)
                    .width(Length::Px(r.width))
                    .height(Length::Px(r.height))
            }))
            // A new expression starts at the top. Expanding children keeps
            // the same scroll host and the same immutable action token.
            .fill(
                each(self.header)
                    .key(Clone::clone)
                    .seed(move |(token, expression, root)| {
                        let watch = send.clone();
                        let close = send.clone();
                        let expand = send.clone();
                        view().class("dv-value-content").fill((
                            view().class("dv-value-heading").fill((
                                text()
                                    .class("dv-value-expression")
                                    .selectable(true)
                                    .content(expression),
                                sapid::button()
                                    .unstyled()
                                    .name("Add expression to Watch")
                                    .class("dv-value-watch")
                                    .label("+ Watch")
                                    .enabled(root.is_some())
                                    .on_press(move || {
                                        watch(Action::DebugHover(
                                            token,
                                            root.unwrap_or_default(),
                                            "watch",
                                        ))
                                    }),
                                sapid::button()
                                    .unstyled()
                                    .name("Close debug value")
                                    .class("dv-value-close")
                                    .label("×")
                                    .on_press(move || close(Action::DebugHover(token, 0, "close"))),
                            )),
                            view().class("dv-value-list scroll").fill((
                                text()
                                    .class_fn(move || {
                                        if self.status.with(|s| s.is_empty()) {
                                            "hidden"
                                        } else if self.pending.get() {
                                            "dv-value-info"
                                        } else {
                                            "dv-value-error"
                                        }
                                        .to_owned()
                                    })
                                    .selectable(true)
                                    .content(self.status),
                                each(
                                    self.bounds
                                        .map(|rect| vec![(rect.height - 40.).max(24.) as usize]),
                                )
                                .key(Clone::clone)
                                .seed(move |height| {
                                    let send = expand.clone();
                                    glory::ui::list(
                                        self.rows.map(|r| r.len()),
                                        |i| i,
                                        move |_, index| {
                                            let send = send.clone();
                                            each(self.rows.map(move |rows| {
                                                rows.get(index)
                                                    .cloned()
                                                    .into_iter()
                                                    .collect::<Vec<_>>()
                                            }))
                                            .key(Clone::clone)
                                            .seed(move |row| row.widget(token, send.clone()))
                                        },
                                    )
                                    .height(height as f64)
                                    .measure(24.)
                                    .overscan(2)
                                    .name("Debug hover values")
                                }),
                            )),
                        ))
                    }),
            )
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Row {
    Value(Variable),
    Page {
        key: u64,
        name: String,
        label: String,
        action: Option<VariableAction>,
    },
}

fn flatten(rows: Vec<Variable>) -> Vec<Row> {
    let mut pages: Vec<(usize, Row)> = vec![];
    let mut visible = Vec::with_capacity(rows.len());
    for v in rows {
        while pages.last().is_some_and(|(depth, _)| *depth >= v.depth) {
            visible.push(pages.pop().unwrap().1);
        }
        let t = &v.tree;
        if !t.lazy && (t.loading || !t.error.is_empty() || t.more) {
            let (verb, label, action) = if t.loading {
                ("Loading", "Loading…".into(), None)
            } else if !t.error.is_empty() {
                (
                    "Retry",
                    format!("Retry · {}", t.error),
                    Some(VariableAction::Retry),
                )
            } else {
                let total = t.named.unwrap_or(0).saturating_add(t.indexed.unwrap_or(0));
                let count = if total > t.loaded {
                    format!("{} / {total}", t.loaded)
                } else {
                    format!("{} loaded", t.loaded)
                };
                (
                    "Load More",
                    format!("Load More · {} · {count}", v.name),
                    Some(VariableAction::More),
                )
            };
            pages.push((
                v.depth,
                Row::Page {
                    key: t.key,
                    name: format!("{verb} {}", v.name),
                    label,
                    action,
                },
            ));
        }
        visible.push(Row::Value(v));
    }
    visible.extend(pages.into_iter().rev().map(|(_, p)| p));
    visible
}

impl Row {
    fn widget(self, token: u64, send: impl Fn(Action) + 'static) -> impl Widget {
        match self {
            Self::Value(v) => view()
                .class("dv-value-wrap scroll")
                .fill(variable(v, token, send)),
            Self::Page {
                key,
                name,
                label,
                action,
            } => view().class("dv-value-wrap").fill(
                sapid::button()
                    .unstyled()
                    .class(if action == Some(VariableAction::Retry) {
                        "dv-value-page retry"
                    } else {
                        "dv-value-page"
                    })
                    .name(name)
                    .label(label)
                    .enabled(action.is_some())
                    .on_press(move || {
                        if let Some(action) = action {
                            send(Action::DebugHoverTree(token, key, action))
                        }
                    }),
            ),
        }
    }
}

fn variable(v: Variable, token: u64, send: impl Fn(Action) + 'static) -> impl Widget {
    let left = 5. + v.depth.min(16) as f64 * 12.;
    let width = [&v.name, &v.value, &v.kind]
        .iter()
        .map(|s| s.lines().map(UnicodeWidthStr::width).max().unwrap_or(0))
        .sum::<usize>();
    let mut row = view()
        .class(if v.depth == 0 {
            "dv-value-row root"
        } else {
            "dv-value-row"
        })
        .style(
            Style::new()
                .padding(Edges {
                    left,
                    ..Edges::all(0.)
                })
                .min_width(Length::Px(left + 55. + width as f64 * 7.3)),
        );
    let key = v.tree.key;
    if v.tree.lazy {
        let (verb, action) = if v.tree.loading {
            ("Loading…", VariableAction::Evaluate)
        } else if v.tree.error.is_empty() {
            ("Evaluate", VariableAction::Evaluate)
        } else {
            ("Retry", VariableAction::Retry)
        };
        row = row.fill(
            sapid::button()
                .unstyled()
                .class("dv-value-solve")
                .name(format!("{verb} {}", v.name))
                .label(verb)
                .enabled(v.allows(action))
                .on_press(move || send(Action::DebugHoverTree(token, key, action))),
        );
    } else if v.expandable {
        let verb = if v.expanded { "Collapse" } else { "Expand" };
        row = row.fill(
            sapid::button()
                .unstyled()
                .name(format!("{verb} {}", v.name))
                .class("dv-value-toggle")
                .label(if v.expanded { "▼" } else { "▶" })
                .enabled(v.allows(VariableAction::Toggle))
                .on_press(move || send(Action::DebugHoverTree(token, key, VariableAction::Toggle))),
        );
    } else {
        row = row.fill(view().class("dv-value-space"));
    }
    if !v.name.is_empty() {
        row = row.fill(
            text()
                .class("dv-value-name")
                .selectable(true)
                .content(v.name),
        );
        if !v.value.is_empty() {
            row = row.fill(text().class("dv-value-equal").content(" = "));
        }
    }
    row.fill((
        text().class("dv-value-data").selectable(true).content(
            if v.tree.lazy && !v.tree.error.is_empty() {
                v.tree.error
            } else {
                v.value
            },
        ),
        text()
            .class("dv-value-type")
            .selectable(true)
            .content(v.kind),
    ))
}

/// Reserve one display cell for an ellipsis only if another grapheme is
/// actually clipped. A multi-codepoint emoji must stay intact.
pub(super) fn fit(text: &str, cells: usize) -> String {
    if cells == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut occupied = 0;
    let mut cut = 0;
    for g in text.graphemes(true) {
        let g = if g
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            " "
        } else {
            g
        };
        occupied += g.width();
        if occupied > cells {
            out.truncate(cut);
            out.push('…');
            break;
        }
        out.push_str(g);
        if occupied < cells {
            cut = out.len();
        }
    }
    out
}

pub(super) fn inline(value: String, col: usize) -> impl Widget {
    view()
        .class("dv-value-inline")
        .style(at(x(col), 0.).width(Length::Px(value.width() as f64 * CELL)))
        .fill(
            text()
                .class("dv-value-chip")
                .selectable(false)
                .content(value),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::Event;

    fn named(app: &glory::App, name: &str) -> Option<NodeId> {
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

    #[test]
    fn inline_preserves_whole_graphemes_and_one_line() {
        assert_eq!(fit("A界", 3), "A界");
        assert_eq!(fit("界xy", 3), "界…");
        assert_eq!(fit("e\u{301}xy", 2), "e\u{301}…");
        assert_eq!(fit("👩‍💻xy", 3), "👩‍💻…");
        assert_eq!(fit("界", 1), "…");
        assert_eq!(fit("a\r\nb", 3), "a b");
        assert_eq!(fit("a\tb", 0), "");
    }

    #[test]
    fn hover_lazy_and_page_buttons_renew_identity_and_follow_the_branch() {
        let app = glory::App::memory();
        let ui = ValueUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        app.mount(ui.card(move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let click = |name| {
            app.dispatch(named(&app, name).unwrap(), Event::Activate)
                .unwrap()
        };
        let rect = Rect {
            x: 0.,
            y: 0.,
            width: 424.,
            height: 232.,
        };
        let mut h = Hover {
            token: 19,
            expression: "cart".into(),
            rows: vec![
                Variable {
                    target: 1,
                    name: "cart".into(),
                    expandable: true,
                    expanded: true,
                    tree: crate::dap::VariableTree {
                        key: 51,
                        more: true,
                        loaded: 1,
                        indexed: Some(3),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Variable {
                    target: 2,
                    name: "item".into(),
                    depth: 1,
                    tree: crate::dap::VariableTree {
                        key: 52,
                        lazy: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        ui.show(rect, h.clone());
        app.flush().unwrap();
        click("Evaluate item");
        let old = named(&app, "Load More cart").unwrap();
        click("Load More cart");
        h.rows[0].tree.error = "No reply".into();
        h.rows[0].tree.key = 53;
        ui.show(rect, h);
        app.flush().unwrap();
        assert!(!app.dispatch(old, Event::Activate).unwrap());
        click("Retry cart");
        assert!(matches!(
            calls.get_untracked().as_slice(),
            [
                Action::DebugHoverTree(19, 52, VariableAction::Evaluate),
                Action::DebugHoverTree(19, 51, VariableAction::More),
                Action::DebugHoverTree(19, 53, VariableAction::Retry)
            ]
        ));
    }

    #[test]
    fn hover_buttons_target_displayed_tree_and_allow_collapse_while_loading() {
        let app = glory::App::memory();
        let ui = ValueUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        app.mount(ui.card(move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let click = |name| {
            app.dispatch(named(&app, name).unwrap(), Event::Activate)
                .unwrap()
        };
        let rect = Rect {
            x: 8.,
            y: 10.,
            width: 166.,
            height: 88.,
        };
        let mut h = Hover {
            token: 17,
            expression: "cart".into(),
            rows: vec![Variable {
                target: 3,
                tree: crate::dap::VariableTree {
                    key: 30,
                    ..Default::default()
                },
                name: "cart".into(),
                expandable: true,
                kind: "Cart".into(),
                value: "{…}".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        ui.show(rect, h.clone());
        app.flush().unwrap();
        assert!(ui.contains((8., 10.)));
        assert!(!ui.contains((174., 10.)));
        assert!(!ui.contains((8., 98.)));
        click("Expand cart");
        h.rows[0].expanded = true;
        h.pending = true;
        ui.show(rect, h.clone());
        app.flush().unwrap();
        click("Collapse cart");

        h.pending = false;
        h.token = 18;
        h.rows[0].target = 5;
        h.rows.push(Variable {
            target: 8,
            tree: crate::dap::VariableTree {
                key: 80,
                ..Default::default()
            },
            name: "items".into(),
            depth: 1,
            expandable: true,
            kind: "Vec<Product>".into(),
            ..Default::default()
        });
        ui.show(rect, h);
        app.flush().unwrap();
        click("Expand items");
        click("Add expression to Watch");
        click("Close debug value");
        assert!(matches!(
            calls.get_untracked().as_slice(),
            [
                Action::DebugHoverTree(17, 30, VariableAction::Toggle),
                Action::DebugHoverTree(17, 30, VariableAction::Toggle),
                Action::DebugHoverTree(18, 80, VariableAction::Toggle),
                Action::DebugHover(18, 5, "watch"),
                Action::DebugHover(18, 0, "close")
            ]
        ));
        ui.clear();
        app.flush().unwrap();
        assert!(!ui.visible() && !ui.contains((8., 10.)));
        assert!(named(&app, "Expand items").is_none());
    }
}
