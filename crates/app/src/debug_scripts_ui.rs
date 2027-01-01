//! Loaded sources are indexed by the adapter's snapshot, never by their display name.
use super::*;
use crate::dap::Script;
use std::sync::Arc;

const HEIGHT: f64 = 44.;
const VISIBLE: usize = 4;

#[derive(Clone, Copy)]
pub(super) struct Panel {
    icons: DebugIcons,
    node: Node,
    open: Cage<bool>,
    data: Cage<Data>,
    selected: Cage<Option<usize>>,
    position: Cage<f64>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Data {
    session: u64,
    revision: u64,
    root: PathBuf,
    items: Arc<Vec<Script>>,
    live: bool,
    refresh: bool,
    retry: bool,
    loading: Option<i64>,
    reply: Option<(u64, i64)>,
    failed: Option<i64>,
    message: String,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Row {
    session: u64,
    revision: u64,
    index: usize,
    name: String,
    detail: String,
    badge: String,
    enabled: bool,
}

fn clean(s: &str) -> String {
    s.replace(char::is_control, " ")
}

impl Data {
    fn new(state: &Snapshot, root: &Path) -> Self {
        let scripts = &state.scripts;
        let live = matches!(state.phase, Phase::Running | Phase::Paused) && !state.restart_pending;
        let failure = scripts
            .reply
            .as_ref()
            .and_then(|r| r.content.as_ref().err().map(|e| (r.reference, e)));
        let message = if state.restart_pending || state.phase == Phase::Starting {
            "Waiting for the debug adapter…".into()
        } else if !live {
            "Start debugging to see loaded scripts".into()
        } else if scripts.pending {
            "Loading scripts…".into()
        } else if !scripts.error.is_empty() {
            clean(&scripts.error)
        } else if let Some((id, error)) = failure {
            format!("#{id} · {} · Select the script to retry", clean(error))
        } else if scripts.items.is_empty() {
            if scripts.supported {
                "No scripts loaded".into()
            } else {
                "This adapter does not list loaded scripts".into()
            }
        } else {
            String::new()
        };
        let refresh = live && scripts.supported && !scripts.pending;
        Self {
            session: state.session_id,
            revision: scripts.revision,
            root: root.into(),
            items: scripts.items.clone(),
            live,
            refresh,
            retry: refresh && !scripts.error.is_empty(),
            loading: scripts.loading,
            reply: scripts.reply.as_ref().map(|r| (r.token, r.reference)),
            failed: failure.map(|(id, _)| id),
            message,
        }
    }

    fn row(&self, index: usize) -> Option<Row> {
        let item = self.items.get(index)?;
        let path = item.path.as_deref().filter(|p| !p.as_os_str().is_empty());
        let reference = (item.reference > 0).then_some(item.reference);
        let name = if item.name.is_empty() {
            path.and_then(Path::file_name)
                .map(|s| clean(&s.to_string_lossy()))
                .unwrap_or_else(|| "Unnamed script".into())
        } else {
            clean(&item.name)
        };
        let mut parts = Vec::new();
        if !item.origin.is_empty() {
            parts.push(clean(&item.origin));
        }
        if let Some(path) = path {
            parts.push(clean(&relative(path, &self.root)));
        }
        if parts.is_empty() {
            parts.push(
                if reference.is_some() {
                    "Debug adapter"
                } else {
                    "No source available"
                }
                .into(),
            );
        }
        let badge = match reference {
            Some(id) if self.loading == Some(id) => "Loading…".into(),
            Some(id) if self.failed == Some(id) => "Retry".into(),
            Some(id) => format!("#{id}"),
            None if path.is_some() => "File".into(),
            None => "—".into(),
        };
        Some(Row {
            session: self.session,
            revision: self.revision,
            index,
            name,
            detail: parts.join(" · "),
            badge,
            enabled: self.live
                && (reference.is_some() || path.is_some())
                && (reference.is_none() || reference != self.loading),
        })
    }
}

impl DebugUi {
    pub fn reveal_scripts(self, scope: &Scope) {
        if let Some(node) = self.scripts.node.get_untracked() {
            let _ = scope.action(glory::render::Action::ScrollIntoView(node));
        }
    }
}

impl Panel {
    #[cfg(test)]
    fn new(s: &Scope) -> Self {
        Self::with_icons(s, s.cage(Default::default()))
    }

    pub(super) fn with_icons(s: &Scope, icons: DebugIcons) -> Self {
        Self {
            icons,
            open: s.cage(false),
            node: s.cage(None),
            data: s.cage(Data::default()),
            selected: s.cage(None),
            position: s.cage(0.),
        }
    }

    pub(super) fn show(self) {
        set(self.open, true);
    }

    pub(super) fn update(self, state: &Snapshot, root: &Path) {
        let data = Data::new(state, root);
        let old = self.data.get_untracked();
        if old.session != data.session {
            set(self.position, 0.);
            set(self.selected, None);
        } else if old.revision != data.revision {
            // A removed script must not transfer selection to its replacement.
            let selected = self
                .selected
                .get_untracked()
                .and_then(|i| old.items.get(i))
                .and_then(|item| data.items.iter().position(|s| s == item));
            set(self.selected, selected);
        }
        // The worker coalesces snapshots. A fast reply may arrive without
        // a separate loading snapshot, including for a stack-frame jump.
        let load_changed = old.loading != data.loading
            || old.revision != data.revision
            || old.session != data.session;
        let selection = match data.loading {
            Some(id) if load_changed => Some(id),
            None if data.reply != old.reply => data.reply.map(|(_, id)| id),
            _ => None,
        };
        if let Some(id) = selection
            && let Some(index) = data.items.iter().position(|s| s.reference == id)
        {
            set(self.selected, Some(index));
            let first = self.position.get_untracked();
            let top = index as f64 * HEIGHT;
            if top < first || top + HEIGHT > first + VISIBLE as f64 * HEIGHT {
                set(self.position, top);
            }
        }
        set(self.data, data);
    }

    pub(super) fn widget(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let find = send.clone();
        let refresh = send.clone();
        view()
            .class("dbg-section dbg-scripts")
            .node_ref(self.node)
            .fill((
                view().class("dbg-heading").fill((
                    sapid::button()
                        .unstyled()
                        .class("dbg-collapse")
                        .name("Loaded Scripts")
                        .on_press(move || self.open.revise(|v| *v = !*v))
                        .fill((
                            text()
                                .class("dbg-disclosure")
                                .content(self.open.map(|v| chevron(*v).to_owned())),
                            text().class("dbg-section-title").content("Loaded Scripts"),
                            text()
                                .class("dbg-count")
                                .content(self.data.map(|d| d.items.len().to_string())),
                        )),
                    sapid::button()
                        .unstyled()
                        .class("dbg-clear")
                        .name("Find Loaded Script")
                        .enabled(self.data.map(|d| d.live && !d.items.is_empty()))
                        .fill(symbol(self.icons, "search", "Find"))
                        .on_press(move || {
                            self.show();
                            find(Action::Cmd("debugScriptPick".into()));
                        }),
                    each(
                        self.data
                            .map(|d| vec![(d.session, d.revision, d.refresh, d.retry)]),
                    )
                    .key(Clone::clone)
                    .seed(move |(session, revision, enabled, retry)| {
                        let send = refresh.clone();
                        sapid::button()
                            .unstyled()
                            .class("dbg-clear")
                            .name(if retry {
                                "Retry Loading Scripts"
                            } else {
                                "Refresh Loaded Scripts"
                            })
                            .fill(debug_picture(
                                self.icons,
                                "refresh",
                                15.,
                                enabled,
                                move || text().content(if retry { "Retry" } else { "Refresh" }),
                            ))
                            .enabled(enabled)
                            .on_press(move || {
                                self.show();
                                send(Action::DebugScript(session, revision, None));
                            })
                    }),
                )),
                each(self.open.map(|open| if *open { vec![()] } else { vec![] }))
                    .key(Clone::clone)
                    .seed(move |()| self.body(send.clone())),
            ))
    }

    fn body(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        view().class("dbg-script-body").fill((
            text()
                .class(self.data.map(|d| {
                    if d.message.is_empty() {
                        "hidden"
                    } else if d.retry || d.failed.is_some() {
                        "dbg-info dbg-script-error"
                    } else {
                        "dbg-info"
                    }
                    .to_owned()
                }))
                .content(self.data.map(|d| d.message.clone())),
            each(self.data.map(|d| {
                let count = d.items.len().min(VISIBLE);
                if count > 0 { vec![count] } else { vec![] }
            }))
            .key(Clone::clone)
            .seed(move |count| {
                let send = send.clone();
                // Only hydrate visible slots. Re-key their contents on revision changes.
                glory::ui::list(
                    self.data.map(|d| d.items.len()),
                    |i| i,
                    move |_, slot| {
                        let send = send.clone();
                        each(
                            self.data
                                .map(move |d| d.row(slot).into_iter().collect::<Vec<_>>()),
                        )
                        .key(Clone::clone)
                        .seed(move |row| row.button(self.selected, send.clone()))
                    },
                )
                .name("Loaded script rows")
                .height(HEIGHT * count as f64)
                .row_height(HEIGHT)
                .overscan(0)
                .position(self.position)
                .on_scroll(move |p| set(self.position, p))
            }),
        ))
    }
}

impl Row {
    fn button(self, selected: Cage<Option<usize>>, send: impl Fn(Action) + 'static) -> impl Widget {
        let index = self.index;
        sapid::button()
            .unstyled()
            .class(selected.map(move |v| {
                if *v == Some(index) {
                    "dbg-location dbg-script dbg-selected"
                } else {
                    "dbg-location dbg-script"
                }
                .to_owned()
            }))
            .name(format!("{} · {} · {}", self.name, self.detail, self.badge))
            .enabled(self.enabled)
            .on_press(move || {
                set(selected, Some(index));
                send(Action::DebugScript(
                    self.session,
                    self.revision,
                    Some(index),
                ));
            })
            .fill((
                text().class("dbg-frame-name").content(self.name),
                text().class("dbg-frame-source").content(self.detail),
                text().class("dbg-script-badge").content(self.badge),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::{ScriptReply, Scripts};
    use glory::render::{Event, NodeId, Rect};

    fn snapshot() -> Snapshot {
        Snapshot {
            phase: Phase::Running,
            session_id: 11,
            scripts: Scripts {
                revision: 8,
                supported: true,
                items: Arc::new(vec![
                    Script {
                        name: "start.js".into(),
                        path: Some(PathBuf::from("app").join("start.js")),
                        ..Default::default()
                    },
                    Script {
                        name: "start.js".into(),
                        reference: 19,
                        origin: "worker".into(),
                        ..Default::default()
                    },
                ]),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn find(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut ids = tree.roots().to_vec();
        while let Some(id) = ids.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return Some(id);
            }
            ids.extend_from_slice(&node.children);
        }
        None
    }

    fn named(app: &glory::App, name: &str) -> NodeId {
        find(app, name).unwrap_or_else(|| panic!("missing {name}"))
    }

    #[test]
    fn loaded_sources_start_closed_and_bind_identity_to_visible_rows() {
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let mut state = snapshot();
        ui.scripts.update(&state, Path::new("app"));
        app.mount(ui.scripts.widget(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let press = |name| {
            app.dispatch(named(&app, name), Event::Activate).unwrap();
            app.flush().unwrap();
        };
        assert!(find(&app, "Loaded script rows").is_none());
        press("Loaded Scripts");
        assert!(events.get_untracked().is_empty());
        press("start.js · start.js · File");
        let remote = "start.js · worker · #19";
        let old = named(&app, remote);
        press(remote);
        assert_eq!(ui.scripts.selected.get_untracked(), Some(1));
        state.scripts.revision += 1;
        Arc::make_mut(&mut state.scripts.items).swap(0, 1);
        ui.scripts.update(&state, Path::new("app"));
        app.flush().unwrap();
        assert!(!app.dispatch(old, Event::Activate).unwrap());
        assert_eq!(ui.scripts.selected.get_untracked(), Some(0));
        press(remote);
        press("Find Loaded Script");
        press("Refresh Loaded Scripts");
        assert!(
            events.get_untracked()
                == [
                    Action::DebugScript(11, 8, Some(0)),
                    Action::DebugScript(11, 8, Some(1)),
                    Action::DebugScript(11, 9, Some(0)),
                    Action::Cmd("debugScriptPick".into()),
                    Action::DebugScript(11, 9, None),
                ]
        );
        press("Loaded Scripts");
        assert!(find(&app, remote).is_none());
        ui.show_scripts();
        app.flush().unwrap();
        assert!(find(&app, remote).is_some());
    }

    #[test]
    fn retry_distinguishes_failed_list_and_failed_source() {
        let app = glory::App::memory();
        let panel = Panel::new(app.scope());
        let events = app.scope().cage(Vec::new());
        panel.show();
        app.mount(panel.widget(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let render = |state: &Snapshot| {
            panel.update(state, Path::new("app"));
            app.flush().unwrap();
        };
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        let mut state = snapshot();
        state.scripts.pending = true;
        render(&state);
        press("Refresh Loaded Scripts");
        assert!(events.get_untracked().is_empty());
        state.scripts.pending = false;
        state.scripts.error = "List timeout".into();
        render(&state);
        press("Retry Loading Scripts");
        state.scripts.error.clear();
        state.scripts.supported = false;
        state.scripts.loading = Some(19);
        render(&state);
        press("Refresh Loaded Scripts");
        press("start.js · worker · Loading…");
        press("start.js · start.js · File");
        state.scripts.loading = None;
        state.scripts.reply = Some(Arc::new(ScriptReply {
            token: 30,
            reference: 19,
            content: Err("Source timeout".into()),
            mime: String::new(),
        }));
        render(&state);
        assert!(
            panel
                .data
                .get_untracked()
                .message
                .contains("Source timeout")
        );
        press("start.js · worker · Retry");
        assert!(
            events.get_untracked()
                == [
                    Action::DebugScript(11, 8, None),
                    Action::DebugScript(11, 8, Some(0)),
                    Action::DebugScript(11, 8, Some(1)),
                ]
        );
    }

    #[test]
    fn long_lists_only_mount_the_visible_window_and_keep_the_original_index() {
        let app = glory::App::memory();
        let panel = Panel::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let mut state = snapshot();
        state.scripts.items = Arc::new(
            (1..=2000)
                .map(|reference| Script {
                    name: "index.js".into(),
                    reference,
                    ..Default::default()
                })
                .collect(),
        );
        panel.update(&state, Path::new("app"));
        panel.show();
        app.mount(panel.widget(move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let root = named(&app, "Loaded script rows");
        let viewport = Rect {
            width: 250.,
            height: VISIBLE as f64 * HEIGHT,
            ..Default::default()
        };
        app.dispatch(
            root,
            Event::Resize {
                size: viewport,
                viewport,
            },
        )
        .unwrap();
        app.flush().unwrap();
        let last = "index.js · Debug adapter · #2000";
        assert!(find(&app, last).is_none());
        state.scripts.reply = Some(Arc::new(ScriptReply {
            reference: 2000,
            token: 57,
            content: Ok(String::new()),
            mime: String::new(),
        }));
        panel.update(&state, Path::new("app"));
        assert_eq!(panel.selected.get_untracked(), Some(1999));
        app.flush().unwrap();
        assert!(find(&app, "index.js · Debug adapter · #1").is_none());
        app.dispatch(named(&app, last), Event::Activate).unwrap();
        assert!(events.get_untracked() == [Action::DebugScript(11, 8, Some(1999))]);
        state.session_id += 1;
        state.scripts.reply = None;
        panel.update(&state, Path::new("app"));
        assert_eq!(panel.selected.get_untracked(), None);
        assert_eq!(panel.position.get_untracked(), 0.);
    }

    #[test]
    fn long_script_paths_keep_actions_inside_the_narrow_sidebar() {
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
        let panel = Panel::new(app.scope());
        let mut state = snapshot();
        let long = "runtime".repeat(60);
        Arc::make_mut(&mut state.scripts.items)[1].origin = long.clone();
        panel.update(&state, Path::new("app"));
        panel.show();
        win.mount(
            view()
                .class("workbench debugging")
                .fill(view().class("sidebar").fill(panel.widget(|_| {}))),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        for name in [
            "Loaded Scripts",
            "Find Loaded Script",
            "Refresh Loaded Scripts",
            &format!("start.js · {long} · #19"),
        ] {
            let (tx, rx) = std::sync::mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |reply| {
                    if let Ok(QueryValue::Bounds(r)) = reply {
                        tx.send(r).unwrap();
                    }
                })
                .unwrap();
            settle();
            let r = rx.try_recv().unwrap();
            assert!(
                r.width >= 20. && r.x >= 0. && r.x + r.width <= 250. && r.height >= 20.,
                "{name} {r:?}"
            );
        }
    }
}
