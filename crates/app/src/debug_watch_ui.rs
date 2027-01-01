//! Watch expression controls and a virtual list of visible DAP children.
//! Keep the document-order index small. Text is projected only for mounted slots.
use super::*;
use crate::dap::{PausedAt, VariableAction, WatchNode};
use glory::render::{ContextEditPolicy, Role, SemanticId, Semantics};
use std::sync::atomic::{AtomicU64, Ordering};
#[path = "debug_watch_drag.rs"]
mod drag;

const PITCH: f64 = 48.;
const VISIBLE: usize = 5;

#[derive(Clone, Copy, Debug, Default, Hash, Eq, PartialEq)]
struct ListId {
    session: u64,
    version: u64,
}

impl ListId {
    fn action(self, watch_id: &str, command: &'static str) -> Action {
        Action::WatchAction(self.session, self.version, watch_id.to_owned(), command)
    }
}

impl crate::ui::Ui {
    /// Number repeated expressions in their visible order. The prefix belongs
    /// only to the presentation, never to DAP requests or clipboard contents.
    pub(crate) fn watch_labels(watches: &[Watch]) -> Vec<String> {
        let mut occurrences = std::collections::HashMap::new();
        for w in watches {
            let (total, _) = occurrences
                .entry(w.expression.as_str())
                .or_insert((0usize, 0usize));
            *total += 1;
        }
        watches
            .iter()
            .map(|w| {
                let (total, ordinal) = occurrences.get_mut(w.expression.as_str()).unwrap();
                *ordinal += 1;
                if *total == 1 {
                    w.expression.clone()
                } else {
                    format!("#{ordinal} · {}", w.expression)
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, Eq, PartialEq)]
struct Header {
    id: ListId,
    roots: usize,
    busy: bool,
    ready: bool,
    copy_all: bool,
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
struct Address {
    root: usize,
    child: Option<usize>,
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
struct Slot {
    address: Address,
    footer: bool,
}

impl Slot {
    fn footer_needed(node: &WatchNode) -> bool {
        node.expanded && (node.more || node.loading || !node.error.is_empty())
    }
}

// The adapter publishes a preorder list of visible children per expression.
// Insert page buttons on leaving each branch, never between its descendants.
fn slots(watches: &[Watch]) -> Vec<Slot> {
    let mut rows = Vec::with_capacity(watches.len());
    let mut pending = Vec::<(usize, Address)>::new();
    for (root, w) in watches.iter().enumerate() {
        let root_address = Address { root, child: None };
        rows.push(Slot {
            address: root_address,
            footer: false,
        });
        if !w.node.expanded {
            continue;
        }
        for (index, c) in w.children.iter().enumerate() {
            while pending.last().is_some_and(|(depth, _)| *depth >= c.depth) {
                rows.push(Slot {
                    address: pending.pop().unwrap().1,
                    footer: true,
                });
            }
            let address = Address {
                root,
                child: Some(index),
            };
            rows.push(Slot {
                address,
                footer: false,
            });
            if Slot::footer_needed(&c.node) {
                pending.push((c.depth, address));
            }
        }
        rows.extend(pending.drain(..).rev().map(|(_, address)| Slot {
            address,
            footer: true,
        }));
        if Slot::footer_needed(&w.node) {
            rows.push(Slot {
                address: root_address,
                footer: true,
            });
        }
    }
    rows
}

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
struct Row {
    header: Header,
    at: Option<PausedAt>,
    slot: Slot,
    depth: usize,
    watch_id: String,
    name: String,
    value: String,
    kind: String,
    node: WatchNode,
    error: bool,
    edit: Option<write::Edit>,
}

#[derive(Clone, Copy)]
pub(super) struct Tree {
    icons: super::DebugIcons,
    header: Cage<Header>,
    at: Cage<Option<PausedAt>>,
    watches: Cage<Vec<(Watch, write::Edit)>>,
    labels: Cage<Vec<String>>,
    child_edits: Cage<Vec<Vec<Option<write::Edit>>>>,
    rows: Cage<Vec<Slot>>,
    position: Cage<f64>,
    selected: Cage<Option<Address>>,
    focused: Cage<bool>,
    drag: Cage<Option<drag::Drag>>,
    node: Node,
}

impl Tree {
    pub(super) fn new(
        s: &Scope,
        watches: Cage<Vec<(Watch, write::Edit)>>,
        icons: super::DebugIcons,
    ) -> Self {
        Self {
            icons,
            header: s.cage(Header::default()),
            at: s.cage(None),
            watches,
            labels: s.cage(vec![]),
            child_edits: s.cage(Vec::new()),
            rows: s.cage(vec![]),
            position: s.cage(0.),
            selected: s.cage(None),
            focused: s.cage(false),
            drag: s.cage(None),
            node: s.cage(None),
        }
    }

    pub(super) fn update(self, s: &Snapshot) {
        let header = Header {
            id: ListId {
                session: s.session_id,
                version: s.watch_version,
            },
            roots: s.watches.len(),
            busy: s.value_pending(),
            ready: !s.value_pending() && !s.motion_pending && s.run_target.is_none(),
            copy_all: !s.watches.is_empty() && !s.watches.iter().any(|w| w.text.truncated),
        };
        let at = s.paused_at();
        let previous = self.header.get_untracked().id;
        let rows = slots(&s.watches);
        if self.drag.get_untracked().is_some()
            && (previous != header.id
                || !header.ready
                || self.at.get_untracked() != at
                || self.rows.with_untracked(|old| *old != rows)
                || self.watches.with_untracked(|old| {
                    old.len() != s.watches.len()
                        || old
                            .iter()
                            .zip(&s.watches)
                            .any(|((old, _), next)| old != next)
                }))
        {
            self.cancel();
        }
        if previous.session != header.id.session || self.at.get_untracked() != at {
            set(self.selected, None);
            set(self.position, 0.);
        } else if previous.version != header.id.version {
            // The same expression can appear multiple times or be renamed.
            // Only the durable watch ID survives both operations.
            let next = self.selected.get_untracked().and_then(|selected| {
                self.watches.with_untracked(|old| {
                    let id = &old.get(selected.root)?.0.id;
                    let root = s.watches.iter().position(|w| &w.id == id)?;
                    Some(Address { root, child: None })
                })
            });
            set(self.selected, next);
            if let Some(address) = next {
                self.center(&rows, address);
            }
        } else if let Some(Address {
            root,
            child: Some(i),
        }) = self.selected.get_untracked()
        {
            // A page insertion above a selection shifts its flat child index.
            // Branches retain their target. Leaves have an immutable result key.
            let new = self.watches.with_untracked(|old| {
                let prev = old.get(root)?.0.children.get(i)?;
                let watch = s.watches.get(root).filter(|w| w.node.expanded)?;
                let child = if prev.node.target != 0 {
                    watch
                        .children
                        .iter()
                        .position(|c| c.node.target == prev.node.target)?
                } else if prev.node.key != 0 {
                    watch
                        .children
                        .iter()
                        .position(|c| c.node.key == prev.node.key)?
                } else {
                    if old[root].0.children.get(..=i) != watch.children.get(..=i) {
                        return None;
                    }
                    i
                };
                Some(Address {
                    root,
                    child: Some(child),
                })
            });
            set(self.selected, new);
            if let Some(address) = new
                && address.child != Some(i)
                && self.focused.get_untracked()
            {
                self.center(&rows, address);
            }
        }
        set(self.at, at);
        set(self.header, header);
        set(self.rows, rows);
        self.sync_watches(s);
    }

    fn sync_watches(self, s: &Snapshot) {
        // Keep the previous branch while it is unchanged. A DAP watch contains
        // a whole flattened subtree. Long original values stay shared via Arc,
        // and the keys of mounted rows only contain display previews.
        let names_changed = self.watches.with_untracked(|old| {
            old.len() != s.watches.len()
                || old
                    .iter()
                    .zip(&s.watches)
                    .any(|((w, _), next)| w.expression != next.expression)
        });
        if names_changed {
            set(self.labels, crate::ui::Ui::watch_labels(&s.watches));
        }
        let edits: Vec<_> = s.watches.iter().map(|w| write::Edit::watch(s, w)).collect();
        let changed = self.watches.with_untracked(|old| {
            old.len() != s.watches.len()
                || old
                    .iter()
                    .zip(s.watches.iter().zip(&edits))
                    .any(|((w, e), (watch, edit))| w != watch || e != edit)
        });
        if changed {
            self.watches.revise(|list| {
                list.truncate(s.watches.len());
                for (index, (watch, edit)) in s.watches.iter().zip(edits).enumerate() {
                    if let Some((old, button)) = list.get_mut(index) {
                        if old != watch {
                            old.clone_from(watch);
                        }
                        *button = edit;
                    } else {
                        list.push((watch.clone(), edit));
                    }
                }
            });
        }
        set(
            self.child_edits,
            s.watches
                .iter()
                .map(|w| {
                    if !w.node.expanded {
                        return vec![];
                    }
                    w.children
                        .iter()
                        .map(|c| write::Edit::watch_child(s, c))
                        .collect()
                })
                .collect(),
        );
    }

    fn center(self, rows: &[Slot], address: Address) {
        if let Some(index) = rows.iter().position(|s| !s.footer && s.address == address) {
            let first = index
                .saturating_sub(VISIBLE / 2)
                .min(rows.len().saturating_sub(VISIBLE));
            set(self.selected, Some(address));
            set(self.position, first as f64 * PITCH);
        }
    }

    fn row(self, slot: Slot) -> Option<Row> {
        let header = self.header.get();
        let at = self.at.get();
        self.watches.with(|list| {
            let (w, edit) = list.get(slot.address.root)?;
            Some(if let Some(index) = slot.address.child {
                let child = w.children.get(index)?;
                Row {
                    header,
                    at,
                    slot,
                    depth: child.depth,
                    watch_id: w.id.clone(),
                    name: child.name.clone(),
                    value: child.value.clone(),
                    kind: child.kind.clone(),
                    node: child.node.clone(),
                    error: false,
                    edit: self
                        .child_edits
                        .with(|buttons| buttons.get(slot.address.root)?.get(index)?.clone()),
                }
            } else {
                Row {
                    header,
                    at,
                    slot,
                    depth: 0,
                    watch_id: w.id.clone(),
                    name: self
                        .labels
                        .with(|labels| labels.get(slot.address.root).cloned())?,
                    value: w
                        .value
                        .clone()
                        .unwrap_or_else(|| if at.is_some() { "Evaluating…" } else { "—" }.into()),
                    kind: w.kind.clone(),
                    node: w.node.clone(),
                    error: w.error,
                    edit: Some(edit.clone()),
                }
            })
        })
    }

    fn list(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        each(self.rows.map(|v| vec![v.len().min(VISIBLE)]))
            .key(Clone::clone)
            .seed(move |count| {
                let body = view().class("dbg-value-list");
                if count == 0 {
                    return body.fill(
                        text()
                            .class("dbg-empty")
                            .content("Add an expression or toggle a selection"),
                    );
                }
                let render = send.clone();
                body.fill(
                    glory::ui::list(
                        self.rows.map(Vec::len),
                        |i| i,
                        move |_, slot| {
                            let send = render.clone();
                            // A stable slot keeps unrelated rows mounted, while the
                            // snapshot key discards stale buttons after a transition.
                            each(self.rows.map(move |rows| {
                                rows.get(slot)
                                    .and_then(|s| self.row(*s))
                                    .into_iter()
                                    .collect::<Vec<_>>()
                            }))
                            .key(Clone::clone)
                            .seed(move |row| {
                                view()
                                    .class("dbg-watch-slot")
                                    .fill((row.widget(self, send.clone()), self.drop_marker(slot)))
                            })
                        },
                    )
                    .name("Watch tree rows")
                    .height(count as f64 * PITCH)
                    .row_height(PITCH)
                    .overscan(0)
                    .position(self.position)
                    .on_scroll(move |p| set(self.position, p)),
                )
            })
    }
}

impl Header {
    fn toolbar(
        self,
        icons: super::DebugIcons,
        send: impl Fn(Action) + Clone + 'static,
    ) -> impl Widget {
        let button = |name: &'static str, label: &'static str, op: &'static str, enabled: bool| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class("dbg-clear")
                .name(name)
                .fill(super::debug_picture(
                    icons,
                    match op {
                        "add" => "watch-expressions-add",
                        "toggle" => "watch",
                        "copyAll" => "copy",
                        _ => "watch-expressions-remove-all",
                    },
                    15.,
                    enabled,
                    move || text().content(label),
                ))
                .enabled(enabled)
                .on_press(move || send(self.id.action("", op)))
        };
        view().class("dbg-tools dbg-watch-tools").fill((
            button("Add Watch Expression", "+", "add", !self.busy).class("dbg-clear dbg-watch-add"),
            button(
                "Toggle Watch on Selection or Word",
                "Toggle",
                "toggle",
                !self.busy,
            ),
            button(
                "Copy All Watch Values",
                "Copy All",
                "copyAll",
                self.copy_all,
            ),
            button(
                "Remove All Watch Expressions",
                "Clear",
                "clear",
                self.roots != 0 && !self.busy,
            ),
            sapid::button()
                .unstyled()
                .class("dbg-clear")
                .name("Find Watch")
                .fill(super::debug_picture(
                    icons,
                    "search",
                    15.,
                    self.roots != 0 && self.ready,
                    || text().content("Find"),
                ))
                .enabled(self.roots != 0 && self.ready)
                .on_press(move || send(Action::Cmd("debugFindWatch".into()))),
        ))
    }
}

fn clean(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn count(node: &WatchNode) -> String {
    match node.total {
        Some(total) if node.expanded && total > node.loaded => format!("{} / {total}", node.loaded),
        Some(total) if total > 0 => total.to_string(),
        _ if node.more => format!("{}+", node.loaded),
        _ if node.loaded > 0 => node.loaded.to_string(),
        _ => String::new(),
    }
}

impl Row {
    fn action(&self, action: VariableAction) -> Option<Action> {
        let at = self.at.filter(|a| a.frame.is_some())?;
        let id = self.header.id;
        (self.header.ready && self.node.allows(action)).then_some(Action::WatchTree(
            id.session,
            at,
            id.version,
            self.node.target,
            self.node.key,
            action,
        ))
    }

    fn title(&self, op: &str) -> String {
        let label = if self.slot.address.child.is_none() {
            "watch"
        } else {
            "watch child"
        };
        format!("{op} {label} {}", clean(&self.name))
    }

    fn footer(&self, send: impl Fn(Action) + 'static) -> sapid::Button {
        let node = &self.node;
        let (op, detail, action) = if node.loading {
            ("Loading children…", clean(&self.name), None)
        } else if !node.error.is_empty() {
            (
                "Retry",
                clean(&node.error),
                self.action(VariableAction::Retry),
            )
        } else {
            (
                "Load More",
                format!("{}  ·  {}", clean(&self.name), count(node)),
                self.action(VariableAction::More),
            )
        };
        sapid::button()
            .unstyled()
            .class(if node.error.is_empty() {
                "dbg-watch-page"
            } else {
                "dbg-watch-page retry"
            })
            .name(self.title(op))
            .enabled(action.is_some())
            .on_press(move || {
                if let Some(a) = &action {
                    send(a.clone());
                }
            })
            .fill((
                text().class("dbg-watch-page-title").content(op),
                text().class("dbg-frame-source").content(detail),
            ))
    }

    fn label<F: Fn(Action) + 'static>(
        &self,
        selected: Cage<Option<Address>>,
        send: F,
    ) -> impl Widget + use<F> {
        let name = clean(&self.name);
        let node = &self.node;
        let line = view().class("dbg-watch-label");
        if node.target == 0 {
            return line.fill(
                text()
                    .class("dbg-watch-name")
                    .selectable(true)
                    .content(name),
            );
        }
        let (op, badge, request) = if node.expanded {
            ("Collapse", "", VariableAction::Toggle)
        } else if node.loading {
            ("Loading", "Loading…", VariableAction::Evaluate)
        } else if !node.error.is_empty() {
            ("Retry", "Retry", VariableAction::Retry)
        } else if node.lazy {
            ("Evaluate", "Evaluate", VariableAction::Evaluate)
        } else {
            ("Expand", "", VariableAction::Toggle)
        };
        let action = self.action(request);
        let address = self.slot.address;
        line.fill(
            sapid::button()
                .unstyled()
                .class(if badge == "Retry" {
                    "dbg-watch-expand retry"
                } else {
                    "dbg-watch-expand"
                })
                .name(self.title(op))
                .enabled(action.is_some())
                .on_press(move || {
                    if let Some(a) = &action {
                        set(selected, Some(address));
                        send(a.clone());
                    }
                })
                .fill((
                    text().class("dbg-disclosure").content(if badge.is_empty() {
                        chevron(node.expanded)
                    } else {
                        ""
                    }),
                    text().class("dbg-watch-name").content(name),
                    text().class("dbg-watch-badge").content(badge),
                )),
        )
    }

    fn widget(self, tree: Tree, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        if self.slot.footer {
            return view().class("dbg-value-list").fill(self.footer(send));
        }
        let address = self.slot.address;
        let selected = tree.selected;
        let name = clean(&self.name);
        let root = address.child.is_none();
        let handle = root && self.header.roots > 1 && self.header.ready;
        let inset = if handle {
            0.
        } else if root {
            6.
        } else {
            7. + self.depth.clamp(1, 8) as f64 * 7.
        };
        let node = &self.node;
        let label = self.label(selected, send.clone());
        let mut top = view()
            .class("dbg-watch-root")
            .style(Style::new().padding(Edges {
                left: inset,
                right: 5.,
                ..Edges::default()
            }))
            .fill(label);
        let mut bottom = view()
            .class("dbg-watch-value")
            .style(Style::new().padding(Edges {
                left: inset,
                right: 5.,
                ..Edges::default()
            }));
        let action = |command: &'static str, title: &str, caption: &'static str, enabled: bool| {
            let send = send.clone();
            let event = self.header.id.action(&self.watch_id, command);
            let enabled = enabled && (!self.header.busy || command == "copy");
            sapid::button()
                .unstyled()
                .class("dbg-watch-action")
                .name(format!("{title} {name}"))
                .fill(super::debug_picture(
                    tree.icons,
                    match command {
                        "rename" => "edit",
                        "copy" => "copy",
                        "up" => "arrow-up",
                        "down" => "arrow-down",
                        _ => "watch-expression-remove",
                    },
                    14.,
                    enabled,
                    move || text().content(caption),
                ))
                .enabled(enabled)
                .on_press(move || {
                    if matches!(command, "up" | "down") {
                        set(selected, Some(address));
                    }
                    send(event.clone())
                })
        };
        if root {
            top = top.fill((
                action("rename", "Rename watch", "Rename", true),
                action("copy", "Copy watch expression", "Copy", true),
                action("remove", "Remove watch", "×", true).class("dbg-remove"),
            ));
        }
        if let Some(edit) = self.edit {
            let kind = if root { "watch" } else { "watch child" };
            bottom = bottom.fill(edit.button(format!("Set {kind} value for {name}"), send.clone()));
        }
        let failure = !node.expanded && !node.error.is_empty();
        let value = if failure && node.target == 0 && !self.value.is_empty() {
            clean(&format!("{}  ·  {}", self.value, node.error))
        } else if failure {
            clean(&node.error)
        } else if self.kind.is_empty() || self.value.is_empty() {
            clean(&format!("{}{}", self.value, self.kind))
        } else {
            clean(&format!("{}  ·  {}", self.value, self.kind))
        };
        let total = count(node);
        if !total.is_empty() {
            bottom = bottom.fill(text().class("dbg-watch-count").content(total));
        }
        bottom = bottom.fill(
            text()
                .class(if failure || self.error {
                    "dbg-watch-detail dbg-watch-error"
                } else {
                    "dbg-watch-detail"
                })
                .selectable(true)
                .content(value),
        );
        if root && self.header.roots > 1 {
            bottom = bottom.fill((
                action("up", "Move watch up", "↑", address.root > 0)
                    .class("dbg-watch-action dbg-watch-move"),
                action(
                    "down",
                    "Move watch down",
                    "↓",
                    address.root + 1 < self.header.roots,
                )
                .class("dbg-watch-action dbg-watch-move"),
            ));
        }
        let mut row = view().class_fn(move || tree.row_class(address));
        if self.header.ready
            && (root || node.key != 0 && self.at.is_some_and(|a| a.frame.is_some()))
        {
            static REGION: AtomicU64 = AtomicU64::new(1);
            let id = SemanticId::new(format!(
                "watch-row-{}",
                REGION.fetch_add(1, Ordering::Relaxed)
            ))
            .unwrap();
            let action = Action::WatchMenu(
                self.header.id.session,
                self.at,
                self.header.id.version,
                address.root,
                node.key,
            );
            let label = if root {
                "Watch expression"
            } else {
                "Watch child"
            };
            row = row
                .role(Role::Group)
                .name(format!("{label} {name}"))
                .semantics(Some(Box::new(Semantics {
                    id: Some(id),
                    context_menu: Some(ContextEditPolicy::Native),
                    ..Default::default()
                })))
                .on(context_menu, move |_| {
                    set(selected, Some(address));
                    send(action.clone());
                });
        }
        if handle {
            row = row.fill(
                view()
                    .class("dbg-watch-grip")
                    .name(format!("Drag to reorder watch {name}"))
                    .fill(text().class("glyph").content("\u{e76f}")),
            );
        }
        row.fill(view().class("dbg-watch-lines").fill((top, bottom)))
    }
}

impl DebugUi {
    pub fn reveal_watch(self, scope: &Scope, root: usize, child: Option<usize>) {
        self.show_watches();
        let tree = self.watch_tree;
        tree.cancel();
        let address = Address { root, child };
        tree.rows.with_untracked(|rows| tree.center(rows, address));
        if let Some(node) = tree.node.get_untracked() {
            let _ = scope.action(glory::render::Action::ScrollIntoView(node));
        }
    }

    pub(super) fn watch_section(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let tree = self.watch_tree;
        let open = self.sections[0];
        let toolbar = send.clone();
        let focus = send.clone();
        view()
            .class("dbg-section dbg-watches")
            .node_ref(tree.node)
            .focus(glory::render::FocusMode::Programmatic)
            .on(focus_changed, move |event| {
                if matches!(event, glory::render::Event::FocusChanged(true)) && open.get_untracked()
                {
                    tree.focus_watch(&focus);
                } else {
                    self.watch_focused(false);
                }
            })
            .fill((
                view().class("dbg-heading").fill((
                    sapid::button()
                        .unstyled()
                        .class("dbg-collapse")
                        .name("Watch")
                        .on_press(move || {
                            self.watch_focused(false);
                            open.revise(|v| *v = !*v);
                        })
                        .fill((
                            text()
                                .class("dbg-disclosure")
                                .content(open.map(|v| chevron(*v).to_owned())),
                            text().class("dbg-section-title").content("Watch"),
                            text()
                                .class("dbg-count")
                                .content(self.watches.map(|w| w.len().to_string())),
                        )),
                    each(tree.header.map(|bar| vec![*bar]))
                        .key(Clone::clone)
                        .seed(move |bar| bar.toolbar(self.icons, toolbar.clone())),
                )),
                each(open.map(|v| if *v { vec![()] } else { vec![] }))
                    .key(Clone::clone)
                    .seed(move |()| {
                        view()
                            .class("dbg-value-list")
                            .fill((self.writes.watch_note(), tree.viewport(send.clone())))
                    }),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::{Frame, Phase, ValueTarget, ValueWrite, WatchChild};
    use glory::render::{ContextPoint, ContextSource, Event, NodeId, Props};
    use glory::render::{PlotPointer, PlotPointerDevice, PlotPointerPhase as Pointer, Rect};

    fn find(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let item = tree.node(id).unwrap();
            if item.descriptor.view().name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend_from_slice(&item.children);
        }
        None
    }

    fn node(app: &glory::App, name: &str) -> NodeId {
        find(app, name).unwrap_or_else(|| panic!("missing {name}"))
    }

    fn text_visible(app: &glory::App, value: &str) -> bool {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let item = tree.node(id).unwrap();
            if let Props::Text(t) = item.descriptor.view().props
                && t.content.contains(value)
            {
                return true;
            }
            stack.extend_from_slice(&item.children);
        }
        false
    }

    fn update(app: &glory::App, ui: DebugUi, s: &Snapshot) {
        ui.update(
            s,
            &Points::new(),
            &PointSettings::new(),
            &[],
            Path::new("."),
            "",
        );
        app.flush().unwrap();
    }

    fn sample() -> Snapshot {
        Snapshot {
            session_id: 25,
            stop_id: 7,
            watch_version: 30,
            phase: Phase::Paused,
            frame: Some(0),
            frames: vec![Frame::default()],
            thread: Some(4),
            watches: vec![Watch {
                id: "data-id".into(),
                expression: "data".into(),
                value: Some("Record".into()),
                node: WatchNode {
                    target: 13,
                    key: 100,
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn with_child() -> Snapshot {
        let mut s = sample();
        s.supports_set_expression = true;
        s.watches[0].node.expanded = true;
        s.watches[0].children.push(WatchChild {
            depth: 1,
            name: "count".into(),
            expression: Some("data.count".into()),
            value: "24".into(),
            node: WatchNode {
                key: 800,
                ..Default::default()
            },
            ..Default::default()
        });
        s.watches.insert(0, Watch::new("other".into()));
        s
    }

    const CHILD: &str = "Set watch child value for count";

    fn point(app: &glory::App, phase: Pointer, x: f64, y: f64) {
        let from = node(app, "Watch list");
        let event = Event::PlotPointer {
            from,
            pointer: PlotPointer {
                pointer_id: 0,
                device: PlotPointerDevice::Mouse,
                phase,
                x,
                y,
                viewport: Rect {
                    width: 250.,
                    height: PITCH * VISIBLE as f64,
                    ..Rect::default()
                },
            },
        };
        assert!(app.dispatch(from, event).unwrap());
        app.flush().unwrap();
    }

    #[test]
    fn pointer_focus_selects_children_and_only_root_grips_start_drags() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(vec![]);
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        point(&app, Pointer::Down, 40., 8.);
        assert!(ui.watch_tree.focused.get_untracked());
        assert_eq!(ui.watch_selected(), None);
        assert!(events.get_untracked() == [Action::Focused(Focus::Watch)]);
        let s = with_child();
        update(&app, ui, &s);
        let click = |x, y| point(&app, Pointer::Down, x, y);
        click(6., 2. * PITCH + 8.);
        assert_eq!(ui.watch_selected(), Some((1, Some(0))));
        assert_eq!(
            ui.watch_tree.row_class(Address {
                root: 1,
                child: Some(0)
            }),
            "dbg-watch-item selected focused"
        );
        assert!(!ui.cancel_watch_drag());
        click(50., 12.);
        assert_eq!(ui.watch_selected(), Some((0, None)));
        assert!(!ui.cancel_watch_drag());
        click(6., 12.);
        point(&app, Pointer::Up, 100., 2. * PITCH + 8.);
        assert!(
            events.get_untracked().last()
                == Some(&Action::WatchDrop(
                    25,
                    30,
                    s.watches[0].id.clone(),
                    s.watches[1].id.clone(),
                    true
                ))
        );
        click(6., PITCH + 5.);
        point(&app, Pointer::Up, 36., 9.);
        assert!(
            events.get_untracked().last()
                == Some(&Action::WatchDrop(
                    25,
                    30,
                    s.watches[1].id.clone(),
                    s.watches[0].id.clone(),
                    false
                ))
        );
    }

    #[test]
    fn captured_drag_survives_virtual_slot_recycling_and_stops_at_the_end() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(vec![]);
        let mut s = sample();
        s.watches.extend((1..12).map(|i| Watch {
            id: format!("id-{i}"),
            expression: "data".into(),
            ..Default::default()
        }));
        update(&app, ui, &s);
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let viewport = node(&app, "Watch list");
        let bottom = VISIBLE as f64 * PITCH - 4.;
        point(&app, Pointer::Down, 7., 8.);
        point(&app, Pointer::Move, 20., bottom);
        point(&app, Pointer::Move, 25., bottom);
        assert!(events.get_untracked() == [Action::Focused(Focus::Watch), Action::WatchScroll]);
        for steps in 1..=7 {
            assert_eq!(ui.tick_watch_drag(), steps < 7);
            app.flush().unwrap();
        }
        assert!(!ui.tick_watch_drag());
        assert_eq!(ui.watch_tree.position.get_untracked(), 7. * PITCH);
        assert_eq!(viewport, node(&app, "Watch list"));
        assert!(find(&app, "Watch expression #1 · data").is_none());
        assert!(find(&app, "Watch expression #12 · data").is_some());
        point(&app, Pointer::Up, 25., bottom);
        assert!(!ui.cancel_watch_drag() && !ui.tick_watch_drag());
        assert!(
            events.get_untracked().last()
                == Some(&Action::WatchDrop(
                    25,
                    30,
                    "data-id".into(),
                    "id-11".into(),
                    true
                ))
        );
    }

    #[test]
    fn stale_outside_cancelled_and_no_op_drags_do_not_dispatch_moves() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(vec![]);
        let mut s = with_child();
        update(&app, ui, &s);
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let start = || point(&app, Pointer::Down, 8., 10.);
        let end = || point(&app, Pointer::Up, 8., 90.);
        start();
        point(&app, Pointer::Up, 8., 52.); // Already before this root.
        start();
        point(&app, Pointer::Move, -1., 54.);
        end();
        start();
        point(&app, Pointer::Cancel, 8., 29.);
        end();
        start();
        ui.watch_focused(false);
        end();
        start();
        assert!(ui.cancel_watch_drag() && !ui.cancel_watch_drag());
        end();
        start();
        s.watch_version += 1;
        update(&app, ui, &s);
        end();
        start();
        s.watches[1].children.clear();
        update(&app, ui, &s);
        end();
        start();
        let watch = ui.watch_node().get_untracked();
        app.dispatch(node(&app, "Watch"), Event::Activate).unwrap();
        app.flush().unwrap();
        assert!(!ui.watch_open() && !ui.cancel_watch_drag());
        assert!(watch.is_some() && watch == ui.watch_node().get_untracked());
        assert!(
            events
                .get_untracked()
                .iter()
                .all(|a| matches!(a, Action::Focused(Focus::Watch)))
        );
    }

    #[test]
    fn native_menu_distinguishes_offline_roots_and_keyed_children() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(vec![]);
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let menu = |group, from, source| {
            app.dispatch(
                group,
                Event::ContextMenu {
                    from,
                    source,
                    point: ContextPoint { x: 44., y: 60. },
                },
            )
            .unwrap()
        };
        update(
            &app,
            ui,
            &Snapshot {
                watches: vec![Watch::new("offline".into())],
                ..Default::default()
            },
        );
        let group = node(&app, "Watch expression offline");
        let from = node(&app, "Rename watch offline");
        assert!(menu(group, from, ContextSource::Pointer));
        let mut s = with_child();
        let at = s.paused_at().unwrap();
        update(&app, ui, &s);
        assert!(!menu(group, from, ContextSource::Pointer));
        assert!(menu(
            node(&app, "Watch expression data"),
            node(&app, "Collapse watch data"),
            ContextSource::Pointer
        ));
        let group = node(&app, "Watch child count");
        let edit = node(&app, CHILD);
        assert!(menu(group, edit, ContextSource::Keyboard));
        assert_eq!(
            ui.watch_tree.selected.get_untracked(),
            Some(Address {
                root: 1,
                child: Some(0)
            })
        );
        assert!(app.dispatch(edit, Event::Activate).unwrap());
        s.watches[1].children[0].node.key = 801;
        update(&app, ui, &s);
        assert!(!menu(group, edit, ContextSource::Pointer));
        assert!(!app.dispatch(edit, Event::Activate).unwrap());
        assert!(menu(
            node(&app, "Watch child count"),
            node(&app, CHILD),
            ContextSource::Pointer
        ));
        assert!(
            events.get_untracked()
                == [
                    Action::WatchMenu(0, None, 0, 0, 0),
                    Action::WatchMenu(25, Some(at), 30, 1, 100),
                    Action::WatchMenu(25, Some(at), 30, 1, 800),
                    Action::EditDebugValue(
                        25,
                        at,
                        ValueTarget::WatchChild {
                            version: 30,
                            key: 800
                        }
                    ),
                    Action::WatchMenu(25, Some(at), 30, 1, 801),
                ]
        );
    }

    #[test]
    fn child_edit_obeys_capabilities_and_retries_only_the_same_visible_key() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(vec![]);
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let render = |s: &Snapshot| update(&app, ui, s);
        let mut s = with_child();
        let at = s.paused_at().unwrap();
        let target = ValueTarget::WatchChild {
            version: 30,
            key: 800,
        };
        for mutate in [
            (|s: &mut Snapshot| s.supports_set_expression = false) as fn(&mut Snapshot),
            |s| s.watches[1].children[0].read_only = true,
            |s| s.watches[1].children[0].node.loading = true,
            |s| s.watches[1].children[0].node.lazy = true,
            |s| s.watches[1].children[0].node.key = 0,
            |s| s.watches[1].children[0].expression = None,
            |s| s.watches[1].children[0].expression = Some("bad\0name".into()),
        ] {
            let mut disabled = s.clone();
            mutate(&mut disabled);
            render(&disabled);
            assert!(find(&app, CHILD).is_none());
        }
        s.value_write = Some(ValueWrite {
            at,
            token: 21,
            target: target.clone(),
            result: None,
        });
        render(&s);
        assert!(!app.dispatch(node(&app, CHILD), Event::Activate).unwrap());
        assert!(text_visible(&app, "Setting data.count"));
        assert!(find(&app, "Watch child count").is_none());
        s.value_write.as_mut().unwrap().result = Some(Err("out of range".into()));
        render(&s);
        assert!(text_visible(&app, "Could not set data.count. out of range"));
        let retry = node(&app, CHILD);
        assert!(app.dispatch(retry, Event::Activate).unwrap());
        assert!(events.get_untracked() == [Action::EditDebugValue(25, at, target)]);
        s.watches[1].children[0].node.key += 1;
        render(&s);
        assert!(!text_visible(&app, "out of range"));
        assert!(!app.dispatch(retry, Event::Activate).unwrap());
    }

    #[test]
    fn refresh_preserves_preview_storage_and_keeps_large_originals_out_of_the_row() {
        use std::sync::Arc;
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let mut s = with_child();
        let raw: Arc<str> = "large stored debugger value ".repeat(2048).into();
        s.watches[1].children[0].text.full = Some(raw.clone());
        s.watches[1].text.full = Some(raw.clone());
        update(&app, ui, &s);
        app.mount(ui.watch_section(|_| {})).unwrap();
        let preview = || {
            ui.watches.with_untracked(|list| {
                let watch = &list[1].0;
                assert!(Arc::ptr_eq(watch.text.full.as_ref().unwrap(), &raw));
                let child = &watch.children[0];
                assert!(Arc::ptr_eq(child.text.full.as_ref().unwrap(), &raw));
                child.value.as_ptr()
            })
        };
        let original = preview();
        s.watches[0].value = Some("unrelated update".into());
        update(&app, ui, &s);
        assert_eq!(original, preview());
        assert!(text_visible(&app, "24"));
        assert!(!text_visible(&app, "large stored debugger value"));
        s.watches[0].text.truncated = true;
        update(&app, ui, &s);
        assert!(
            !app.dispatch(node(&app, "Copy All Watch Values"), Event::Activate)
                .unwrap()
        );
    }

    #[test]
    fn actions_capture_list_identity_even_with_no_watches_or_no_session() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let activate_row = |name| app.dispatch(node(&app, name), Event::Activate).unwrap();
        activate_row("Add Watch Expression");
        activate_row("Copy All Watch Values");
        activate_row("Remove All Watch Expressions");
        activate_row("Watch");
        assert!(!ui.sections[0].get_untracked());
        ui.show_watches();
        let mut s = sample();
        update(&app, ui, &s);
        assert!(ui.sections[0].get_untracked());
        for name in [
            "Find Watch",
            "Toggle Watch on Selection or Word",
            "Copy All Watch Values",
            "Rename watch data",
            "Copy watch expression data",
            "Remove watch data",
            "Remove All Watch Expressions",
        ] {
            activate_row(name);
        }
        let stale = [
            "Add Watch Expression",
            "Rename watch data",
            "Remove watch data",
        ]
        .map(|name| node(&app, name));
        s.watch_version += 1;
        update(&app, ui, &s);
        for id in stale {
            assert!(!app.dispatch(id, Event::Activate).unwrap());
        }
        activate_row("Add Watch Expression");
        assert!(
            events.get_untracked()
                == [
                    Action::WatchAction(0, 0, "".into(), "add"),
                    Action::Cmd("debugFindWatch".into()),
                    Action::WatchAction(25, 30, "".into(), "toggle"),
                    Action::WatchAction(25, 30, "".into(), "copyAll"),
                    Action::WatchAction(25, 30, "data-id".into(), "rename"),
                    Action::WatchAction(25, 30, "data-id".into(), "copy"),
                    Action::WatchAction(25, 30, "data-id".into(), "remove"),
                    Action::WatchAction(25, 30, "".into(), "clear"),
                    Action::WatchAction(25, 31, "".into(), "add"),
                ]
        );
    }

    #[test]
    fn tree_routes_nested_disclosures_loading_collapse_and_failure_retry() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let activate_row = |name| app.dispatch(node(&app, name), Event::Activate).unwrap();
        let mut s = sample();
        let at = s.paused_at().unwrap();
        update(&app, ui, &s);
        activate_row("Expand watch data");
        s.watches[0].node.key = 101;
        s.watches[0].node.expanded = true;
        s.watches[0].node.loading = true;
        update(&app, ui, &s);
        assert!(text_visible(&app, "Loading children"));
        activate_row("Collapse watch data");
        s.watches[0].node.loading = false;
        s.watches[0].node.key = 102;
        s.watches[0].children = vec![WatchChild {
            depth: 1,
            name: "nested".into(),
            node: WatchNode {
                target: 42,
                key: 200,
                ..Default::default()
            },
            ..Default::default()
        }];
        update(&app, ui, &s);
        assert!(!text_visible(&app, "Loading children"));
        activate_row("Expand watch child nested");
        s.watches[0].children[0].node.error = "Adapter timed out".into();
        s.watches[0].children[0].node.key = 201;
        update(&app, ui, &s);
        assert!(text_visible(&app, "Adapter timed out"));
        activate_row("Retry watch child nested");
        s.watches[0].children[0].node = WatchNode {
            target: 42,
            key: 202,
            expanded: true,
            error: "Showing first 64".into(),
            ..Default::default()
        };
        // Identical leaf labels are common in debugger object trees.
        s.watches[0].children.extend(vec![
            WatchChild {
                name: "x".into(),
                depth: 2,
                value: "叶节点".into(),
                ..Default::default()
            };
            2
        ]);
        update(&app, ui, &s);
        assert!(text_visible(&app, "Showing first 64"));
        assert!(text_visible(&app, "叶节点"));
        assert_eq!(ui.watch_tree.rows.get_untracked().len(), 5);
        let stale = node(&app, "Collapse watch child nested");
        activate_row("Collapse watch child nested");
        s.stop_id += 1;
        update(&app, ui, &s);
        assert!(!app.dispatch(stale, Event::Activate).unwrap());
        activate_row("Collapse watch data");
        s.watches[0].node.expanded = false;
        update(&app, ui, &s);
        assert!(!text_visible(&app, "叶节点"));
        s.motion_pending = true;
        update(&app, ui, &s);
        activate_row("Expand watch data");
        s.motion_pending = false;
        s.value_write = Some(ValueWrite {
            at: s.paused_at().unwrap(),
            token: 2,
            target: ValueTarget::Variable(41),
            result: None,
        });
        update(&app, ui, &s);
        activate_row("Expand watch data");
        s.value_write = None;
        s.phase = Phase::Running;
        update(&app, ui, &s);
        activate_row("Expand watch data");
        assert!(
            events.get_untracked()
                == [
                    Action::WatchTree(25, at, 30, 13, 100, VariableAction::Toggle),
                    Action::WatchTree(25, at, 30, 13, 101, VariableAction::Toggle),
                    Action::WatchTree(25, at, 30, 42, 200, VariableAction::Toggle),
                    Action::WatchTree(25, at, 30, 42, 201, VariableAction::Retry),
                    Action::WatchTree(25, at, 30, 42, 202, VariableAction::Toggle),
                    Action::WatchTree(
                        25,
                        PausedAt { stop_id: 8, ..at },
                        30,
                        13,
                        102,
                        VariableAction::Toggle
                    ),
                ]
        );
    }

    #[test]
    fn nested_pages_follow_descendants_and_renew_the_key_on_retry() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(vec![]);
        let mut s = sample();
        let at = s.paused_at().unwrap();
        let root = &mut s.watches[0];
        root.node.expanded = true;
        root.node.loaded = 1;
        root.node.more = true;
        root.node.total = Some(280);
        root.children = vec![
            WatchChild {
                name: "records".into(),
                depth: 1,
                node: WatchNode {
                    target: 15,
                    key: 61,
                    loaded: 64,
                    total: Some(130),
                    more: true,
                    expanded: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            WatchChild {
                name: "deferred".into(),
                depth: 2,
                node: WatchNode {
                    target: 16,
                    key: 79,
                    lazy: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        ];
        update(&app, ui, &s);
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let press = |name| app.dispatch(node(&app, name), Event::Activate).unwrap();
        let rows = ui.watch_tree.rows.get_untracked();
        assert_eq!(rows.len(), 5);
        assert!(rows[3].footer && rows[3].address.child == Some(0));
        assert!(rows[4].footer && rows[4].address.child.is_none());
        assert!(text_visible(&app, "64 / 130"));
        let stale = node(&app, "Load More watch child records");
        press("Evaluate watch child deferred");
        press("Load More watch child records");
        press("Load More watch data");
        s.watches[0].children[0].node.key = 62;
        s.watches[0].children[0].node.error = "Read timeout".into();
        update(&app, ui, &s);
        assert!(!app.dispatch(stale, Event::Activate).unwrap());
        press("Retry watch child records");
        assert!(text_visible(&app, "Read timeout"));
        s.watches[0].children[0].node.error.clear();
        s.watches[0].children[0].node.key = 63;
        s.watches[0].children[0].node.loading = true;
        update(&app, ui, &s);
        press("Collapse watch child records");
        assert!(
            events.get_untracked()
                == [
                    Action::WatchTree(25, at, 30, 16, 79, VariableAction::Evaluate),
                    Action::WatchTree(25, at, 30, 15, 61, VariableAction::More),
                    Action::WatchTree(25, at, 30, 13, 100, VariableAction::More),
                    Action::WatchTree(25, at, 30, 15, 62, VariableAction::Retry),
                    Action::WatchTree(25, at, 30, 15, 63, VariableAction::Toggle),
                ]
        );
    }

    #[test]
    fn duplicate_labels_and_selection_follow_the_row_id_across_moves_and_rename() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(vec![]);
        let mut s = sample();
        s.watches.push(Watch {
            id: "second-id".into(),
            expression: "data".into(),
            ..Default::default()
        });
        update(&app, ui, &s);
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        assert!(text_visible(&app, "#1 · data"));
        assert!(text_visible(&app, "#2 · data"));
        let press = |name| app.dispatch(node(&app, name), Event::Activate).unwrap();
        press("Move watch up #2 · data");
        assert_eq!(ui.watch_tree.selected.get_untracked().unwrap().root, 1);
        s.watches.swap(0, 1);
        s.watch_version += 1;
        update(&app, ui, &s);
        assert_eq!(ui.watch_tree.selected.get_untracked().unwrap().root, 0);
        press("Copy watch expression #1 · data");
        press("Rename watch #2 · data");
        assert!(
            events.get_untracked()
                == [
                    Action::WatchAction(25, 30, "second-id".into(), "up"),
                    Action::WatchAction(25, 31, "second-id".into(), "copy"),
                    Action::WatchAction(25, 31, "data-id".into(), "rename"),
                ]
        );
        s.watches[0].expression = "newName".into();
        s.watch_version += 1;
        update(&app, ui, &s);
        assert_eq!(ui.watch_tree.selected.get_untracked().unwrap().root, 0);
        assert!(find(&app, "Watch expression newName").is_some());
        assert!(find(&app, "Watch expression data").is_some());
        s.watches.remove(0);
        s.watch_version += 1;
        update(&app, ui, &s);
        assert!(ui.watch_tree.selected.get_untracked().is_none());
    }

    #[test]
    fn virtual_watch_search_finds_original_indices_and_keeps_root_actions() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(vec![]);
        let mut s = sample();
        let at = s.paused_at().unwrap();
        s.watches.push(Watch {
            id: "second-id".into(),
            expression: "second".into(),
            ..Default::default()
        });
        let root = &mut s.watches[0];
        root.node.expanded = true;
        root.node.loaded = 2048;
        root.children = (0..2048)
            .map(|index| WatchChild {
                name: format!("[{index}]"),
                depth: 1,
                node: WatchNode {
                    target: 100 + index,
                    key: 1000 + index,
                    ..Default::default()
                },
                ..Default::default()
            })
            .collect();
        update(&app, ui, &s);
        app.mount(ui.watch_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let press = |name| app.dispatch(node(&app, name), Event::Activate).unwrap();
        assert!(text_visible(&app, "[0]"));
        assert!(!text_visible(&app, "[1987]"));
        press("Move watch down data");
        assert!(!press("Move watch up data"));
        press("Watch");
        app.flush().unwrap();
        assert!(!text_visible(&app, "[0]"));
        ui.reveal_watch(app.scope(), 0, Some(1987));
        app.flush().unwrap();
        assert!(text_visible(&app, "[1987]"));
        assert!(!text_visible(&app, "[0]"));
        assert_eq!(
            ui.watch_tree.selected.get_untracked(),
            Some(Address {
                root: 0,
                child: Some(1987)
            })
        );
        press("Expand watch child [1987]");
        ui.reveal_watch(app.scope(), 1, None);
        app.flush().unwrap();
        press("Move watch up second");
        assert!(
            events.get_untracked()
                == [
                    Action::WatchAction(25, 30, "data-id".into(), "down"),
                    Action::WatchTree(25, at, 30, 2087, 2987, VariableAction::Toggle),
                    Action::WatchAction(25, 30, "second-id".into(), "up"),
                ]
        );
        s.stop_id += 1;
        update(&app, ui, &s);
        assert_eq!(ui.watch_tree.selected.get_untracked(), None);
        assert_eq!(ui.watch_tree.position.get_untracked(), 0.);
    }
}
