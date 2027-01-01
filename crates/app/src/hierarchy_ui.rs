//! An embedded editor and an expandable symbol tree. UI events carry
//! the tree generation so a recycled row cannot navigate into a newer query.
use super::*;
use glory::render::Role;

#[cfg(test)]
#[path = "hierarchy_ui_tests.rs"]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HierarchyRow {
    pub epoch: u64,
    pub id: usize,
    pub name: String,
    pub detail: String,
    pub depth: usize,
    pub active: bool,
    pub expanded: bool,
    pub busy: bool,
    pub leaf: bool,
    pub deprecated: bool,
    pub error: bool,
}

#[derive(Clone, Copy)]
pub struct PeekUi {
    pub focus: Node,
    pub tree: Node,
    pub rows: Cage<Vec<HierarchyRow>>,
    pub popup: EmbeddedPopup,
    pub editor: crate::viewport::Viewport,
    pub editing: Cage<bool>,
    pub grid: Node,
    pub title: Cage<String>,
    pub switch: Cage<String>,
    pub summary: Cage<String>,
    pub location: Cage<String>,
    pub message: Cage<String>,
    pub sites: Cage<String>,
    pub multiple: Cage<bool>,
    pub ready: Cage<bool>,
}

fn symbol(bus: Bus, row: HierarchyRow) -> impl Widget {
    let toggle = bus.clone();
    let depth = row.depth.min(16) as f64;
    let state = if row.busy {
        "…"
    } else if row.error {
        "!"
    } else if row.leaf {
        "·"
    } else if row.expanded {
        glyph("down")
    } else {
        glyph("collapsed")
    };
    let arrow = if row.busy || row.leaf || row.error {
        "hier-flag"
    } else {
        "hier-flag glyph"
    };
    view()
        .class(if row.active {
            "hier-row selected"
        } else {
            "hier-row"
        })
        .fill((
            view()
                .class("hier-indent")
                .style(Style::new().width(Length::Px(depth * 13.))),
            sapid::button()
                .unstyled()
                .name(format!("Toggle {}", row.name))
                .class(arrow)
                .label(state)
                .on_press(move || toggle.send(Action::Hierarchy(row.epoch, row.id, true))),
            sapid::button()
                .unstyled()
                .class("hier-symbol")
                .name(format!("Preview {}", row.name))
                .fill((
                    text()
                        .class(if row.deprecated {
                            "hier-name deprecated"
                        } else {
                            "hier-name"
                        })
                        .content(row.name),
                    text()
                        .class(if row.error {
                            "hier-note failed"
                        } else {
                            "hier-note"
                        })
                        .content(row.detail),
                ))
                .on_press(move || bus.send(Action::Hierarchy(row.epoch, row.id, false))),
        ))
}

impl PeekUi {
    pub fn new(s: &Scope) -> Self {
        Self {
            focus: s.cage(None),
            tree: s.cage(None),
            rows: s.cage(vec![]),
            popup: EmbeddedPopup::new(s),
            editor: crate::viewport::Viewport::new(s),
            editing: s.cage(false),
            grid: s.cage(None),
            title: s.cage(String::new()),
            switch: s.cage(String::new()),
            summary: s.cage(String::new()),
            location: s.cage(String::new()),
            message: s.cage(String::new()),
            sites: s.cage(String::new()),
            multiple: s.cage(false),
            ready: s.cage(false),
        }
    }

    pub fn scroll(self, scope: &Scope, index: usize) {
        if let Some(node) = self.tree.get_untracked() {
            let _ = scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: index.saturating_sub(2) as f64 * 25.,
            });
        }
    }

    fn focus_button(self, send: impl Fn(Action) + 'static) -> impl Widget {
        sapid::button()
            .unstyled()
            .class("hier-btn hier-focus")
            .name("Toggle Hierarchy Focus")
            .enabled(
                self.ready
                    .map(move |ready| *ready && self.message.get().is_empty()),
            )
            .pressed(self.editing)
            .label(
                self.editing
                    .map(|editing| if *editing { "Tree" } else { "Editor" }.to_owned()),
            )
            .on_press(move || send(Action::Cmd("hierarchyFocus".into())))
    }

    fn source(self, bus: Bus) -> impl Widget {
        // Keep the measured node mounted, even while reading a different
        // file. The editor owns its scrolling and internal top inset.
        let content = each(
            self.ready
                .map(move |ready| vec![*ready && self.message.get().is_empty()]),
        )
        .key(Clone::clone)
        .seed(move |available| {
            if available {
                let sender = bus.clone();
                view().class("hier-editor").fill((
                    self.editor.widget(bus.clone()),
                    self.editor.hover.widget(&bus),
                    self.popup.widget(move |action| sender.send(action)),
                ))
            } else {
                view().class("hier-notice scroll").fill(
                    text()
                        .class("hier-message")
                        .selectable(true)
                        .content(self.message),
                )
            }
        });
        view()
            .class(self.editing.map(|editing| {
                if *editing {
                    "hier-code editing"
                } else {
                    "hier-code"
                }
                .to_owned()
            }))
            .role(Role::Group)
            .name("Hierarchy Preview")
            .node_ref(self.grid)
            .fill(content)
    }

    pub fn widget(self, bus: &Bus, kind: Cage<String>, icons: ProductIcons) -> impl Widget + use<> {
        let tool = toolbar(icons);
        let select = bus.clone();
        let focus = bus.clone();
        let btn = |label: &'static str, title: &'static str, cmd: &'static str| {
            let bus = bus.clone();
            sapid::button()
                .unstyled()
                .class("hier-btn")
                .name(title)
                .label(label)
                .on_press(move || bus.send(Action::Cmd(cmd.into())))
        };
        view()
            .class(kind.map(|k| {
                if k == "hierarchy" {
                    "hier-peek"
                } else {
                    "hidden"
                }
                .to_owned()
            }))
            .fill((
                view().class("hier-head").fill((
                    text().class("hier-title").content(self.title),
                    text().class("hier-summary").content(self.summary),
                    view().class("spacer"),
                    btn("", "Switch direction (Tab)", "hierarchySwitch")
                        .label(self.switch)
                        .node_ref(self.focus),
                    btn(
                        "New Root",
                        "Show hierarchy for selected symbol (Shift+Enter)",
                        "hierarchyRefocus",
                    )
                    .enabled(self.ready),
                    btn("Definition", "Open definition (F12)", "hierarchyDefinition")
                        .enabled(self.ready),
                    btn("Open", "Open preview location (Enter)", "hierarchyOpen")
                        .class("hier-btn hier-open")
                        .enabled(self.ready),
                    tool(bus, "close", "Close hierarchy (Esc)", "hierarchyClose"),
                )),
                view().class("hier-body").fill((
                    view().class("hier-preview").fill((
                        view().class("hier-file").fill((
                            text().class("hier-path").content(self.location),
                            view()
                                .class(
                                    self.multiple.map(|v| {
                                        if *v { "hier-sites" } else { "hidden" }.to_owned()
                                    }),
                                )
                                .fill((
                                    tool(
                                        bus,
                                        "prev",
                                        "Previous call site (Shift+F4)",
                                        "hierarchyPrevSite",
                                    ),
                                    text().class("hier-count").content(self.sites),
                                    tool(bus, "next", "Next call site (F4)", "hierarchyNextSite"),
                                )),
                            self.focus_button(move |action| focus.send(action)),
                        )),
                        self.source(bus.clone()),
                    )),
                    view()
                        .class("hier-tree scroll")
                        .role(Role::Group)
                        .name("Hierarchy Results")
                        .node_ref(self.tree)
                        .fill(
                            each(self.rows)
                                .key(Clone::clone)
                                .seed(move |r| symbol(select.clone(), r)),
                        ),
                )),
            ))
    }
}
