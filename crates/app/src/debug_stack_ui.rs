//! Keep adapter stack positions separate from visible rows. Labels and
//! collapsed groups still count towards the next stackTrace startFrame.
use super::*;
use crate::dap::{StackAction, StackKey};
use std::collections::BTreeSet;

type Context = (u64, StackKey);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Thread {
    context: Option<Context>,
    pub(super) id: i64,
    name: String,
    pub(super) active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct FrameRow {
    context: Option<Context>,
    index: usize,
    pub(super) id: i64,
    label: bool,
    faded: bool,
    has_source: bool,
    active: bool,
    name: String,
    file: String,
    path: String,
    position: String,
    origin: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Page {
    context: Option<Context>,
    loaded: usize,
    total: Option<usize>,
    more: bool,
    pending: bool,
    error: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Owner {
    session: u64,
    stop: u64,
    thread: i64,
    epoch: u64,
}

#[derive(Clone, Debug, Default)]
struct Groups {
    owner: Option<Owner>,
    open: BTreeSet<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Row {
    Frame(FrameRow),
    Group {
        owner: Option<Owner>,
        first: i64,
        index: usize,
        label: String,
        open: bool,
    },
}

fn clean(value: &str) -> String {
    value.replace(char::is_control, " ")
}

fn grouped(frames: &[FrameRow], groups: &Groups) -> Vec<Row> {
    let mut out = Vec::with_capacity(frames.len());
    let mut start = 0;
    while let Some(first) = frames.get(start) {
        let mut end = start;
        while let Some(f) = frames.get(end)
            && !f.label
            && f.faded
            && f.has_source
        {
            end += 1;
        }
        let count = end - start;
        if count < 2 {
            out.push(Row::Frame(first.clone()));
            start += 1;
            continue;
        }
        let run = &frames[start..end];
        let active = run.iter().any(|f| f.active);
        let open = groups.open.contains(&first.id);
        // A selected frame must never be buried behind a disclosure.
        if !active {
            let label = if open {
                format!("Hide {count} Stack Frames")
            } else if !first.origin.is_empty() && run.iter().all(|f| f.origin == first.origin) {
                format!("Show {count} More · {}", first.origin)
            } else {
                format!("Show {count} More Stack Frames")
            };
            out.push(Row::Group {
                owner: groups.owner,
                first: first.id,
                index: start,
                label,
                open,
            });
        }
        if active || open {
            out.extend(run.iter().cloned().map(Row::Frame));
        }
        start = end;
    }
    out
}

#[derive(Clone, Copy)]
pub(super) struct Stack {
    viewport: Node,
    selected: Node,
    page: Cage<Page>,
    groups: Cage<Groups>,
    rows: Bond<Vec<Row>>,
}

impl Stack {
    pub(super) fn new(scope: &Scope, frames: Cage<Vec<FrameRow>>) -> Self {
        let groups = scope.cage(Groups::default());
        Self {
            viewport: scope.cage(None),
            selected: scope.cage(None),
            groups,
            page: scope.cage(Page::default()),
            rows: scope
                .bond(move || frames.with(|frames| groups.with(|groups| grouped(frames, groups)))),
        }
    }
}

impl DebugUi {
    pub(super) fn update_stack(self, state: &Snapshot, root: &Path) {
        let key = state.stack_key();
        let owner = key.map(|k| Owner {
            session: state.session_id,
            stop: k.at.stop_id,
            thread: k.at.thread,
            epoch: k.epoch,
        });
        if self.stack.groups.with_untracked(|s| s.owner != owner) {
            self.stack.groups.revise(|s| {
                s.owner = owner;
                s.open.clear();
            });
        }
        let context = |action| {
            key.filter(|&k| state.can_stack(k, action))
                .map(|k| (state.session_id, k))
        };
        // can_stack checks ID membership. These rows already come from the
        // snapshot, so probe once per kind rather than scanning per frame.
        let thread_context = state
            .threads
            .first()
            .and_then(|t| context(StackAction::Thread(t.0)));
        let frame_context = state
            .frames
            .iter()
            .find(|f| !f.is_label)
            .and_then(|f| context(StackAction::Frame(f.id)));
        set(
            self.threads,
            state
                .threads
                .iter()
                .map(|(id, name)| Thread {
                    context: thread_context,
                    id: *id,
                    name: clean(name),
                    active: Some(*id) == state.thread,
                })
                .collect(),
        );
        set(
            self.frames,
            state
                .frames
                .iter()
                .enumerate()
                .map(|(index, f)| {
                    let mut file = f
                        .path
                        .as_deref()
                        .and_then(Path::file_name)
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| f.source_name.clone());
                    if file.is_empty() || file == "Unknown Source" {
                        file = "External code".into();
                    }
                    let path = f
                        .path
                        .as_deref()
                        .map_or_else(|| file.clone(), |p| relative(p, root));
                    FrameRow {
                        context: frame_context,
                        index,
                        id: f.id,
                        label: f.is_label,
                        faded: f.deemphasized,
                        has_source: f.has_source,
                        active: !f.is_label && Some(f.id) == state.frame,
                        name: clean(&f.name),
                        file: clean(&file),
                        path: clean(&path),
                        position: if f.line == 0 {
                            String::new()
                        } else {
                            position_suffix(f.line, (f.column > 0).then_some(f.column))
                        },
                        origin: clean(&f.origin),
                    }
                })
                .collect(),
        );
        set(
            self.stack.page,
            Page {
                context: context(StackAction::More(state.frames.len())),
                loaded: state.frames.len(),
                total: state.stack.total,
                more: state.stack.more,
                pending: state.stack.pending,
                error: clean(&state.stack.error),
            },
        );
    }

    pub(super) fn thread_section(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        list(
            self.sections[1],
            "Threads",
            self.threads,
            "No active threads",
            each(self.threads).key(Clone::clone).seed(move |row| {
                let send = send.clone();
                let selected = if row.active { " dbg-selected" } else { "" };
                sapid::button()
                    .unstyled()
                    .class(format!("dbg-location dbg-thread{selected}"))
                    .name(format!("{} #{}", row.name, row.id))
                    .enabled(row.context.is_some())
                    .on_press(move || {
                        if let Some((session, key)) = row.context {
                            send(Action::DebugStack(
                                session,
                                key,
                                StackAction::Thread(row.id),
                            ));
                        }
                    })
                    .fill((
                        text().class("dbg-location-name").content(row.name),
                        text().class("dbg-detail").content(format!("#{}", row.id)),
                    ))
            }),
            view().class("hidden"),
        )
    }

    // Wait for the keyed rows to be reconciled before reading their node IDs.
    // The adapter may append pages without changing the selection.
    pub fn reveal_stack(self, scope: &Scope) {
        use glory::render::{Action as Host, Query};
        let Some(panel) = self.stack.viewport.get_untracked() else {
            return;
        };
        let weak = scope.downgrade();
        let _ = scope.request(Query::Bounds(panel), move |result| {
            if result.is_ok()
                && let Some(scope) = weak.upgrade()
                && self.sections[2].get_untracked()
                && let Some(id) = self.stack.selected.get_untracked()
            {
                let _ = scope.action(Host::ScrollIntoView(id));
            }
        });
    }

    pub(super) fn stack_section(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let rows = send.clone();
        let page = send.clone();
        let open = self.sections[2];
        list_with_scroll(
            open,
            "Call Stack",
            self.frames,
            "",
            view().class("dbg-value-list").fill((
                view()
                    .class("dbg-stack-bar")
                    .fill(self.motion.stack(send.clone())),
                each(self.stack.rows).key(Clone::clone).seed(move |row| {
                    row.widget(
                        self.icons,
                        self.stack.groups,
                        self.stack.selected,
                        rows.clone(),
                    )
                }),
                each(self.stack.page.map(|page| vec![page.clone()]))
                    .key(Clone::clone)
                    .seed(move |p| p.footer(page.clone())),
            )),
            self.writes.copy(self.icons, send),
            Some(self.stack.viewport),
        )
    }
}

impl Row {
    fn widget(
        self,
        icons: DebugIcons,
        groups: Cage<Groups>,
        selected: Node,
        send: impl Fn(Action) + 'static,
    ) -> impl Widget {
        let mut row = view().class("dbg-frame-row");
        match self {
            Self::Frame(f) if f.label => {
                row = row.fill(text().class("dbg-stack-label").content(f.name));
            }
            Self::Frame(f) => {
                if f.active {
                    row = row.node_ref(selected);
                }
                row = row.fill(f.button(icons, send));
            }
            Self::Group {
                owner,
                first,
                label,
                open,
                ..
            } => {
                row = row.fill(
                    sapid::button()
                        .unstyled()
                        .class("dbg-stack-group")
                        .name(label.clone())
                        .on_press(move || {
                            groups.revise(|s| {
                                if s.owner != owner {
                                    return;
                                }
                                if open {
                                    s.open.remove(&first);
                                } else {
                                    s.open.insert(first);
                                }
                            });
                        })
                        .fill((
                            text().class("dbg-disclosure").content(chevron(open)),
                            text().class("dbg-location-name").content(label),
                        )),
                );
            }
        }
        row
    }
}

impl FrameRow {
    fn button(self, icons: DebugIcons, send: impl Fn(Action) + 'static) -> impl Widget {
        let class = if self.active {
            "dbg-selected"
        } else if self.faded {
            "dbg-faded"
        } else {
            ""
        };
        let mut name = format!("{} {}", self.name, self.path);
        if !self.position.is_empty() {
            name.push(':');
            name.push_str(&self.position);
        }
        if !self.origin.is_empty() {
            name.push_str(" · ");
            name.push_str(&self.origin);
        }
        let source = if self.origin.is_empty() {
            self.file
        } else {
            format!("{} · {}", self.file, self.origin)
        };
        let badge = if self.position.is_empty() {
            0.
        } else {
            14. + self.position.len() as f64 * 7.
        };
        let mut marker = glory::ui::group();
        if self.active || self.index == 0 {
            let id = if self.index == 0 {
                "debug-stackframe"
            } else {
                "debug-stackframe-focused"
            };
            marker = marker.fill(debug_picture(icons, id, 13., true, || {
                glory::ui::fragment(())
            }));
        }
        sapid::button()
            .unstyled()
            .class(format!("dbg-location dbg-stack {class}"))
            .name(name)
            .enabled(self.context.is_some())
            .on_press(move || {
                if let Some((session, key)) = self.context {
                    send(Action::DebugStack(
                        session,
                        key,
                        StackAction::Frame(self.id),
                    ));
                }
            })
            .fill((
                marker,
                text().class("dbg-frame-name").content(self.name),
                text()
                    .class("dbg-frame-source")
                    .content(source)
                    .style(Style::new().padding(Edges {
                        right: badge,
                        ..Edges::all(0.)
                    })),
                text()
                    .class(if badge == 0. {
                        "hidden"
                    } else {
                        "dbg-frame-position"
                    })
                    .content(self.position),
            ))
    }
}

impl Page {
    fn footer(self, send: impl Fn(Action) + 'static) -> impl Widget {
        let mut footer = view().class("dbg-stack-footer");
        if !self.error.is_empty() {
            footer = footer.fill(
                text()
                    .class("dbg-write-note failed")
                    .selectable(true)
                    .content(self.error.clone()),
            );
        }
        let count = self.total.map_or_else(
            || format!("{} loaded", self.loaded),
            |total| format!("{} of {total}", self.loaded),
        );
        if self.pending {
            footer = footer.fill(
                text()
                    .class("dbg-stack-progress")
                    .content(format!("Loading stack frames…  {count}")),
            );
        } else if self.more {
            let label = if self.error.is_empty() {
                "Load More Stack Frames"
            } else {
                "Retry Loading Stack Frames"
            };
            footer = footer.fill(
                sapid::button()
                    .unstyled()
                    .class("dbg-stack-more")
                    .name(label)
                    .enabled(self.context.is_some())
                    .on_press(move || {
                        if let Some((session, key)) = self.context {
                            send(Action::DebugStack(
                                session,
                                key,
                                StackAction::More(self.loaded),
                            ));
                        }
                    })
                    .fill((
                        text().class("dbg-frame-name").content(label),
                        text().class("dbg-detail").content(count),
                    )),
            );
        } else if self.loaded == 0 && self.error.is_empty() {
            footer = footer.fill(text().class("dbg-empty").content("No stack frames"));
        }
        footer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::{Frame, StackPage};
    use glory::render::{Event, NodeId, Props};

    const MORE: &str = "Load More Stack Frames";
    const RETRY: &str = "Retry Loading Stack Frames";

    fn frame(id: i64) -> Frame {
        Frame {
            id,
            name: format!("call{id}"),
            line: 18,
            column: 3,
            has_source: true,
            path: Some(PathBuf::from("project").join("main.rs")),
            ..Default::default()
        }
    }

    fn sample() -> Snapshot {
        let mut frames: Vec<_> = (0..4).map(frame).collect();
        for f in &mut frames[1..3] {
            f.deemphasized = true;
            f.origin = "runtime".into();
        }
        frames[3].is_label = true;
        frames[3].name = "async boundary".into();
        Snapshot {
            session_id: 11,
            phase: Phase::Paused,
            thread: Some(5),
            stop_id: 9,
            frame: Some(0),
            frames,
            threads: vec![(5, "main".into()), (7, "worker".into())],
            stack: StackPage {
                epoch: 12,
                more: true,
                total: Some(75),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn update(ui: DebugUi, state: &Snapshot) {
        ui.update(
            state,
            &Points::new(),
            &PointSettings::new(),
            &[],
            Path::new("project"),
            "",
        );
    }

    fn find(app: &glory::App, test: impl Fn(Option<&str>, &str) -> bool) -> Option<NodeId> {
        let tree = app.tree();
        let mut pending = tree.roots().to_vec();
        while let Some(id) = pending.pop() {
            let node = tree.node(id).unwrap();
            let d = node.descriptor.view();
            let content = if let Props::Text(t) = d.props {
                t.content.as_str()
            } else {
                ""
            };
            if test(d.name.as_deref(), content) {
                return Some(id);
            }
            pending.extend_from_slice(&node.children);
        }
        None
    }

    fn named(app: &glory::App, name: &str) -> NodeId {
        find(app, |n, _| n == Some(name)).unwrap_or_else(|| panic!("missing {name}"))
    }

    #[test]
    fn stack_actions_use_loaded_count_including_folded_frames_and_labels() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let send = move |a| events.revise(|e| e.push(a));
        let mut state = sample();
        let key = state.stack_key().unwrap();
        update(ui, &state);
        app.mount(view().fill((ui.thread_section(send), ui.stack_section(send))))
            .unwrap();
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        assert!(find(&app, |_, t| t == "4 of 75").is_some());
        assert!(find(&app, |_, t| t == "call1").is_none());
        let label = find(&app, |_, t| t == "async boundary").unwrap();
        assert!(matches!(
            app.tree().node(label).unwrap().descriptor.view().props,
            Props::Text(_)
        ));
        assert!(
            find(&app, |n, _| n
                .is_some_and(|s| s.starts_with("async boundary")))
            .is_none()
        );
        press(MORE);
        press("worker #7");
        press("Show 2 More · runtime");
        app.flush().unwrap();
        press("call2 main.rs:18:3 · runtime");
        press("Copy Call Stack");
        let stale = [
            MORE,
            "worker #7",
            "call2 main.rs:18:3 · runtime",
            "Copy Call Stack",
        ]
        .map(|name| named(&app, name));
        state.stack.epoch += 1;
        update(ui, &state);
        app.flush().unwrap();
        assert!(find(&app, |_, t| t == "call2").is_none());
        for old in stale {
            assert!(!app.dispatch(old, Event::Activate).unwrap());
        }
        press("Copy Call Stack");
        assert!(
            events.get_untracked()
                == [
                    Action::DebugStack(11, key, StackAction::More(4)),
                    Action::DebugStack(11, key, StackAction::Thread(7)),
                    Action::DebugStack(11, key, StackAction::Frame(2)),
                    Action::CopyStack(11, key),
                    Action::CopyStack(11, state.stack_key().unwrap()),
                ]
        );
    }

    #[test]
    fn first_and_later_pages_offer_retry_but_pending_and_terminal_errors_do_not() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        app.mount(ui.stack_section(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let mut state = sample();
        let render = |s: &Snapshot| {
            update(ui, s);
            app.flush().unwrap();
        };
        state.frames.clear();
        state.frame = None;
        state.stack.total = None;
        state.stack.error = "First request failed".into();
        render(&state);
        let key = state.stack_key().unwrap();
        assert!(find(&app, |_, t| t == "No stack frames").is_none());
        assert!(find(&app, |_, t| t == "First request failed").is_some());
        let retry = named(&app, RETRY);
        app.dispatch(retry, Event::Activate).unwrap();
        state.stack.pending = true;
        state.stack.error.clear();
        render(&state);
        assert!(!app.dispatch(retry, Event::Activate).unwrap());
        assert!(find(&app, |_, t| t.contains("Loading stack frames")).is_some());
        state.stack.pending = false;
        state.frames.push(frame(7));
        state.stack.error = "Page two failed".into();
        render(&state);
        app.dispatch(named(&app, RETRY), Event::Activate).unwrap();
        state.motion_pending = true;
        render(&state);
        app.dispatch(named(&app, RETRY), Event::Activate).unwrap();
        state.stack.more = false;
        state.stack.error = "Stack limit reached".into();
        render(&state);
        assert!(find(&app, |n, _| n == Some(RETRY) || n == Some(MORE)).is_none());
        assert!(find(&app, |_, t| t == "Stack limit reached").is_some());
        assert!(
            events.get_untracked()
                == [
                    Action::DebugStack(11, key, StackAction::More(0)),
                    Action::DebugStack(11, key, StackAction::More(1)),
                ]
        );
    }

    #[test]
    fn groups_preserve_selection_and_open_state_only_within_the_same_thread_and_epoch() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let mut state = sample();
        state.frames[2].origin = "other".into();
        update(ui, &state);
        app.mount(ui.stack_section(|_| {})).unwrap();
        let reveal = || {
            app.dispatch(named(&app, "Show 2 More Stack Frames"), Event::Activate)
                .unwrap();
            app.flush().unwrap();
        };
        let render = |s: &Snapshot| {
            update(ui, s);
            app.flush().unwrap();
        };
        let visible = || find(&app, |_, t| t == "call1").is_some();
        reveal();
        state.frames.push(frame(5));
        render(&state);
        assert!(visible());
        app.dispatch(named(&app, "Hide 2 Stack Frames"), Event::Activate)
            .unwrap();
        app.flush().unwrap();
        assert!(!visible());
        state.frame = Some(1);
        render(&state);
        assert!(visible());
        let id = named(&app, "call1 main.rs:18:3 · runtime");
        assert!(
            app.tree()
                .node(id)
                .unwrap()
                .descriptor
                .view()
                .classes
                .join(" ")
                .contains("dbg-selected")
        );
        state.frame = Some(0);
        render(&state);
        reveal();
        state.thread = Some(7);
        render(&state);
        assert!(!visible());
        reveal();
        state.session_id += 1;
        render(&state);
        assert!(!visible());
        state.frames[2].has_source = false;
        render(&state);
        assert!(visible());
    }

    #[test]
    fn switching_between_distant_pages_reveals_the_actual_selected_row() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 500, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/debug.css")
        ));
        let app = win.app();
        let ui = DebugUi::new(app.scope());
        let mut state = sample();
        state.frames = (0..60).map(frame).collect();
        state.frames[13].deemphasized = true;
        state.frames[14].deemphasized = true;
        state.frames[20].is_label = true;
        update(ui, &state);
        win.mount(
            view()
                .class("workbench debugging")
                .fill(view().class("sidebar").fill(ui.stack_section(|_| {}))),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |id| {
            let (send, recv) = std::sync::mpsc::channel();
            app.scope()
                .request(Query::Bounds(id), move |result| {
                    if let Ok(QueryValue::Bounds(r)) = result {
                        send.send(r).unwrap();
                    }
                })
                .unwrap();
            settle();
            recv.try_recv().unwrap()
        };
        settle();
        for id in [46, 0, 14, 55, 2] {
            state.frame = Some(id);
            update(ui, &state);
            ui.reveal_stack(app.scope());
            settle();
            let area = bounds(ui.stack.viewport.get_untracked().unwrap());
            let prefix = format!("call{id} ");
            let row = bounds(find(app, |n, _| n.is_some_and(|s| s.starts_with(&prefix))).unwrap());
            assert!(
                row.height > 20.
                    && row.y >= area.y - 1.
                    && row.y + row.height <= area.y + area.height + 1.,
                "frame {id} outside viewport: {row:?} {area:?}"
            );
        }
    }

    #[test]
    fn long_function_and_source_do_not_push_the_position_or_pager_out_of_a_narrow_sidebar() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 500, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/debug.css")
        ));
        let app = win.app();
        let ui = DebugUi::new(app.scope());
        let mut state = sample();
        state.frames[0].name = "long_function".repeat(20);
        state.frames[0].path = None;
        state.frames[0].source_name = "very_long_source_name".repeat(20);
        state.frames[0].line = 104857;
        state.frames[0].column = 777;
        update(ui, &state);
        win.mount(
            view()
                .class("workbench debugging")
                .fill(view().class("sidebar").fill(ui.stack_section(|_| {}))),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let bounds = |node| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(node), move |reply| {
                    if let Ok(QueryValue::Bounds(r)) = reply {
                        tx.send(r).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let position = bounds(find(app, |_, t| t == "104857:777").unwrap());
        assert!(
            position.width > 60. && position.x + position.width <= 250.,
            "{position:?}"
        );
        for name in ["Show 2 More · runtime", MORE] {
            let r = bounds(named(app, name));
            assert!(
                r.width >= 150. && r.height >= 24. && r.x >= 0. && r.x + r.width <= 250.,
                "{name} {r:?}"
            );
        }
    }
}
