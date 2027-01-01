//! Observe the list viewport, not individual slots. Apace captures the pointer
//! on Down, so recycling the source row during scrolling cannot lose the Up.
use super::*;
use glory::render::{Event, EventKind, PlotPointer, PlotPointerPhase as Phase};

const GRIP: f64 = 17.;
const EDGE: f64 = 18.;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Drag {
    id: ListId,
    source: usize,
    pointer: PlotPointer,
    origin_y: f64,
    moved: bool,
}

struct Destination {
    root: usize,
    after: bool,
    marker: usize,
}

impl Drag {
    fn edge(self) -> i8 {
        if !self.moved {
            0
        } else if self.pointer.y < EDGE {
            -1
        } else if self.pointer.y >= self.pointer.viewport.height - EDGE {
            1
        } else {
            0
        }
    }

    fn destination(self, rows: &[Slot], offset: f64) -> Option<Destination> {
        if !self.moved {
            return None;
        }
        let y = offset + self.pointer.y;
        let index = (y / PITCH) as usize;
        let slot = rows.get(index)?;
        let root = slot.address.root;
        // Dropping on a child or a pager means "after this whole expression".
        let after = slot.footer || slot.address.child.is_some() || y % PITCH >= PITCH / 2.;
        let boundary = root + usize::from(after);
        if boundary == self.source || boundary == self.source + 1 {
            return None;
        }
        let marker = if after {
            let end = rows.partition_point(|s| s.address.root <= root);
            let visible = ((offset + self.pointer.viewport.height) / PITCH).floor() as usize;
            end.min(visible).saturating_sub(1)
        } else {
            index
        };
        Some(Destination {
            root,
            after,
            marker,
        })
    }
}

impl Tree {
    pub(super) fn cancel(self) -> bool {
        if self.drag.get_untracked().is_none() {
            return false;
        }
        set(self.drag, None);
        true
    }

    pub(super) fn focus_watch(self, send: &impl Fn(Action)) {
        set(self.focused, true);
        send(Action::Focused(Focus::Watch));
    }

    pub(super) fn row_class(self, address: Address) -> String {
        let mut class = String::from("dbg-watch-item");
        if self.selected.get() == Some(address) {
            class.push_str(" selected");
            if self.focused.get() {
                class.push_str(" focused");
            }
        }
        if address.child.is_none() && self.drag.get().is_some_and(|d| d.source == address.root) {
            class.push_str(" dragging");
        }
        class
    }

    pub(super) fn drop_marker(self, index: usize) -> impl Widget {
        view().class_fn(move || {
            let marker = self.drag.get().and_then(|d| {
                let offset = self.position.get();
                self.rows.with(|rows| d.destination(rows, offset))
            });
            match marker {
                Some(dest) if dest.marker == index && dest.after => "dbg-watch-drop after",
                Some(dest) if dest.marker == index => "dbg-watch-drop before",
                _ => "hidden",
            }
            .to_owned()
        })
    }

    pub(super) fn viewport(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let list = self.list(send.clone());
        view()
            .class("dbg-watch-viewport")
            .role(Role::Group)
            .name("Watch list")
            .on(EventKind::PlotPointer, move |event| {
                if let Event::PlotPointer { pointer, .. } = event {
                    self.pointer(pointer, &send);
                }
            })
            .fill(list)
    }

    fn pointer(self, p: PlotPointer, send: &impl Fn(Action)) {
        let active_drag = self.drag.get_untracked();
        if active_drag.is_some_and(|d| d.pointer.pointer_id != p.pointer_id) {
            return;
        }
        if matches!(p.phase, Phase::Cancel | Phase::Leave)
            || !(0. ..p.viewport.width).contains(&p.x)
            || !(0. ..p.viewport.height).contains(&p.y)
        {
            self.cancel();
            return;
        }
        let offset = self.position.get_untracked();
        let header = self.header.get_untracked();
        if p.phase == Phase::Down {
            self.cancel();
            let index = ((offset + p.y) / PITCH) as usize;
            if let Some(slot) = self.rows.with_untracked(|rows| rows.get(index).copied()) {
                set(self.selected, Some(slot.address));
                if !slot.footer
                    && slot.address.child.is_none()
                    && p.x < GRIP
                    && header.ready
                    && header.roots > 1
                {
                    set(
                        self.drag,
                        Some(Drag {
                            id: header.id,
                            source: slot.address.root,
                            pointer: p,
                            origin_y: p.y,
                            moved: false,
                        }),
                    );
                }
            }
            self.focus_watch(send);
            return;
        }
        let Some(mut d) = active_drag else { return };
        if d.id != header.id || !header.ready || !self.focused.get_untracked() {
            self.cancel();
            return;
        }
        let old_edge = d.edge();
        d.pointer = p;
        d.moved |= (p.y - d.origin_y).abs() >= 4.;
        if p.phase == Phase::Move {
            set(self.drag, Some(d));
            if d.edge() != old_edge && d.edge() != 0 {
                send(Action::WatchScroll);
            }
        } else if p.phase == Phase::Up {
            self.cancel();
            let Some(dest) = self.rows.with_untracked(|rows| d.destination(rows, offset)) else {
                return;
            };
            let event = self.watches.with_untracked(|rows| {
                let source = &rows.get(d.source)?.0.id;
                let target = &rows.get(dest.root)?.0.id;
                if source.is_empty() || target.is_empty() || source == target {
                    return None;
                }
                Some(Action::WatchDrop(
                    d.id.session,
                    d.id.version,
                    source.clone(),
                    target.clone(),
                    dest.after,
                ))
            });
            if let Some(event) = event {
                send(event);
            }
        }
    }
}

impl DebugUi {
    pub(crate) fn watch_node(self) -> Node {
        self.watch_tree.node
    }

    pub(crate) fn watch_open(self) -> bool {
        self.sections[0].get_untracked()
    }

    pub(crate) fn watch_selected(self) -> Option<(usize, Option<usize>)> {
        self.watch_tree
            .selected
            .get_untracked()
            .map(|a| (a.root, a.child))
    }

    pub(crate) fn watch_focused(self, active: bool) {
        let tree = self.watch_tree;
        set(tree.focused, active);
        if !active {
            tree.cancel();
        }
    }

    pub(crate) fn cancel_watch_drag(self) -> bool {
        self.watch_tree.cancel()
    }

    /// Called by the workbench while a captured pointer rests near an edge.
    /// Each tick advances one row, preserving the remaining pointer offset.
    pub(crate) fn tick_watch_drag(self) -> bool {
        let tree = self.watch_tree;
        let Some(d) = tree.drag.get_untracked() else {
            return false;
        };
        if !self.watch_open()
            || !tree.focused.get_untracked()
            || tree.header.get_untracked().id != d.id
        {
            tree.cancel();
            return false;
        }
        let edge = d.edge();
        if edge == 0 {
            return false;
        }
        let limit = tree
            .rows
            .with_untracked(|r| r.len().saturating_sub(VISIBLE)) as f64
            * PITCH;
        let next = (tree.position.get_untracked() + f64::from(edge) * PITCH).clamp(0., limit);
        set(tree.position, next);
        if edge < 0 { next > 0. } else { next < limit }
    }
}
