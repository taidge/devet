//! Stable filter and scroll host, with actions bound to the displayed process
//! snapshot. A PID by itself is never an attachment target.
use super::*;
use devet_processes::{Identity, Row, Sort, View as ProcessView};
use glory::render::Role;

#[derive(Clone, Copy)]
pub(crate) struct ProcessUi {
    pub(crate) input: Node,
    pub(crate) query: Cage<String>,
    pub(crate) list: Node,
    tools: Cage<Vec<Tools>>,
    rows: Cage<Vec<(u64, Row)>>,
    more: Cage<Vec<u64>>,
    selection: Cage<Vec<Selection>>,
    empty: Cage<String>,
    status: Cage<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Tools {
    epoch: u64,
    busy: bool,
    own: bool,
    sort: Sort,
    shown: usize,
    total: usize,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Selection {
    epoch: u64,
    id: Option<Identity>,
    detail: String,
    enabled: bool,
}

impl ProcessUi {
    pub(super) fn visible(self) -> bool {
        self.tools.with(|items| !items.is_empty())
    }
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            input: s.cage(None),
            query: s.cage(String::new()),
            list: s.cage(None),
            tools: s.cage(vec![]),
            rows: s.cage(vec![]),
            more: s.cage(vec![]),
            selection: s.cage(vec![]),
            empty: s.cage(String::new()),
            status: s.cage(String::new()),
        }
    }

    pub(crate) fn update(self, view: Option<ProcessView>) {
        let Some(v) = view else {
            set(self.tools, vec![]);
            set(self.rows, vec![]);
            set(self.more, vec![]);
            set(self.selection, vec![]);
            set(self.empty, String::new());
            set(self.status, String::new());
            return;
        };
        let epoch = v.epoch;
        let shown = v.rows.len();
        let selected = v.rows.iter().find(|row| row.selected);
        let id = selected.map(|row| row.id);
        let detail = selected
            .map(|r| {
                let mut name = format!("{}   ·   PID {}", clean(&r.name), r.id.pid);
                if r.parent != 0 {
                    name.push_str(&format!("   ·   Parent {}", r.parent));
                }
                name
            })
            .unwrap_or_else(|| "Select a process to inspect it".into());
        set(
            self.selection,
            vec![Selection {
                epoch,
                id,
                detail,
                enabled: v.can_attach && id.is_some_and(|id| id.pid != 0 && id.started != 0),
            }],
        );
        set(
            self.empty,
            if shown != 0 {
                ""
            } else if v.busy {
                "Reading processes…"
            } else {
                "No matching processes"
            }
            .to_owned(),
        );
        // The title already reports refreshes and the empty list owns its hint.
        let redundant = (v.busy && v.status == "Refreshing…")
            || (shown == 0 && v.status == "No matching processes");
        set(
            self.status,
            if redundant { String::new() } else { v.status },
        );
        set(
            self.more,
            if shown < v.total { vec![epoch] } else { vec![] },
        );
        set(self.rows, v.rows.into_iter().map(|r| (epoch, r)).collect());
        set(
            self.tools,
            vec![Tools {
                epoch,
                busy: v.busy,
                own: v.own,
                sort: v.sort,
                shown,
                total: v.total,
            }],
        );
    }

    pub(super) fn widget(self, bus: &Bus) -> impl Widget {
        let input = field(
            self.input,
            self.query,
            "Filter by name or PID",
            bus,
            Focus::Processes,
        );
        let bus = bus.clone();
        self.panel(input, move |action| bus.send(action))
    }

    fn panel(self, input: impl Widget, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let header = send.clone();
        let filters = send.clone();
        let select = send.clone();
        let more = send.clone();
        let column = |sort: Sort, class: &'static str, title: &'static str| {
            text()
                .class(self.tools.map(move |v| {
                    if v.first().is_some_and(|tools| tools.sort == sort) {
                        format!("{class} proc-sorted")
                    } else {
                        class.to_owned()
                    }
                }))
                .content(self.tools.map(move |v| {
                    if v.first().is_some_and(|tools| tools.sort == sort) {
                        let arrow = if matches!(sort, Sort::Cpu | Sort::Memory) {
                            "↓"
                        } else {
                            "↑"
                        };
                        format!("{title} {arrow}")
                    } else {
                        title.to_owned()
                    }
                }))
        };
        view()
            .class(self.tools.map(|v| {
                if v.is_empty() {
                    "hidden"
                } else {
                    "proc-backdrop"
                }
                .to_owned()
            }))
            .fill(
                view()
                    .class("proc-dialog")
                    .role(Role::Dialog)
                    .name("Process Explorer")
                    .fill((
                        each(self.tools).key(Clone::clone).seed(move |tools| {
                            let count = if tools.shown < tools.total {
                                format!("{} / {}", tools.shown, tools.total)
                            } else {
                                tools.total.to_string()
                            };
                            view().class("proc-head").fill((
                                text().class("proc-title").content("Process Explorer"),
                                text().class("proc-count").content(count),
                                view().class("spacer"),
                                text().class("proc-busy").content(if tools.busy {
                                    "Refreshing…"
                                } else {
                                    ""
                                }),
                                command(tools.epoch, "refresh", header.clone())
                                    .class("proc-icon")
                                    .name("Refresh processes")
                                    .label(glyph("refresh"))
                                    .enabled(!tools.busy),
                                command(tools.epoch, "close", header.clone())
                                    .class("proc-icon")
                                    .name("Close Process Explorer")
                                    .label(glyph("close")),
                            ))
                        }),
                        view().class("proc-filter").fill((
                            input,
                            each(self.tools).key(Clone::clone).seed(move |tools| {
                                let sort = match tools.sort {
                                    Sort::Name => "Name",
                                    Sort::Pid => "PID",
                                    Sort::Cpu => "CPU",
                                    Sort::Memory => "Memory",
                                };
                                view().class("proc-tools").fill((
                                    command(tools.epoch, "scope", filters.clone())
                                        .class(if tools.own {
                                            "proc-option own"
                                        } else {
                                            "proc-option"
                                        })
                                        .name(if tools.own {
                                            "Show all processes"
                                        } else {
                                            "Show Devet process tree"
                                        })
                                        .label(if tools.own {
                                            "Devet tree"
                                        } else {
                                            "All processes"
                                        }),
                                    command(tools.epoch, "sort", filters.clone())
                                        .class("proc-option")
                                        .name(format!("Cycle process sort order, {sort}"))
                                        .label(format!("Sort · {sort}")),
                                ))
                            }),
                        )),
                        view().class("proc-columns").fill((
                            column(Sort::Name, "proc-name", "Process"),
                            column(Sort::Pid, "proc-pid", "PID"),
                            column(Sort::Cpu, "proc-cpu", "CPU"),
                            column(Sort::Memory, "proc-memory", "Memory"),
                        )),
                        view()
                            .class("proc-list scroll")
                            .node_ref(self.list)
                            .role(Role::Group)
                            .name("Process tree")
                            .fill((
                                text()
                                    .class(self.empty.map(|s| {
                                        if s.is_empty() { "hidden" } else { "proc-empty" }
                                            .to_owned()
                                    }))
                                    .content(self.empty),
                                each(self.rows).key(Clone::clone).seed(move |(epoch, row)| {
                                    process_row(epoch, row, select.clone())
                                }),
                                each(self.more).key(Clone::clone).seed(move |epoch| {
                                    command(epoch, "more", more.clone())
                                        .class("proc-more")
                                        .label("Show more processes")
                                        .name("Show more processes")
                                }),
                            )),
                        view().class("proc-footer").fill((
                            each(self.selection).key(Clone::clone).seed(move |sel| {
                                let send = send.clone();
                                view().class("proc-target").fill((
                                    text()
                                        .class("proc-identity")
                                        .selectable(true)
                                        .content(sel.detail),
                                    sapid::button()
                                        .unstyled()
                                        .name("Attach debugger to selected process")
                                        .class("proc-attach")
                                        .label("Attach")
                                        .enabled(sel.enabled)
                                        .on_press(move || {
                                            if sel.enabled {
                                                send(Action::Process(sel.epoch, sel.id, "attach"));
                                            }
                                        }),
                                ))
                            }),
                            text()
                                .class(self.status.map(|s| {
                                    if s.is_empty() {
                                        "hidden"
                                    } else {
                                        "proc-status"
                                    }
                                    .to_owned()
                                }))
                                .selectable(true)
                                .content(self.status),
                        )),
                    )),
            )
    }
}

fn command(epoch: u64, op: &'static str, send: impl Fn(Action) + 'static) -> sapid::Button {
    sapid::button()
        .unstyled()
        .on_press(move || send(Action::Process(epoch, None, op)))
}

fn clean(s: &str) -> String {
    s.replace(char::is_control, "�")
}

fn cpu(value: Option<u32>) -> String {
    value
        .map(|n| format!("{}.{}%", n / 10, n % 10))
        .unwrap_or_else(|| "—".into())
}

fn memory(value: Option<u64>) -> String {
    let Some(bytes) = value else {
        return "—".into();
    };
    let mut size = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if size < 1024. {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{size:.1} {unit}")
            };
        }
        size /= 1024.;
    }
    unreachable!("u64 bytes fit in EiB")
}

fn process_row(epoch: u64, row: Row, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    let id = row.id;
    let name = clean(&row.name);
    let pid = id.pid;
    let cpu_label = cpu(row.cpu);
    let memory_label = memory(row.memory);
    let selected = if row.selected { ", selected" } else { "" };
    let mut line = view()
        .class(if row.selected {
            "proc-row selected"
        } else {
            "proc-row"
        })
        .fill(
            view()
                .class("proc-indent")
                .style(Style::new().width(Length::Px(row.depth.min(7) as f64 * 10.))),
        );
    if row.branch {
        let toggle = send.clone();
        let op = if row.collapsed { "Expand" } else { "Collapse" };
        line = line.fill(
            sapid::button()
                .unstyled()
                .class("proc-twist")
                .name(format!("{op} {name}, PID {pid}"))
                .label(glyph(if row.collapsed { "collapsed" } else { "down" }))
                .on_press(move || toggle(Action::Process(epoch, Some(id), "toggle"))),
        );
    } else {
        line = line.fill(view().class("proc-leaf"));
    }
    line.fill(
        sapid::button()
            .unstyled()
            .class("proc-select")
            .name(format!(
                "{name}, PID {pid}, CPU {cpu_label}, memory {memory_label}{selected}"
            ))
            .fill((
                text().class("proc-name").content(name),
                text().class("proc-pid").content(pid.to_string()),
                text()
                    .class(if row.cpu.is_some_and(|n| n >= 500) {
                        "proc-cpu high"
                    } else {
                        "proc-cpu"
                    })
                    .content(cpu_label),
                text().class("proc-memory").content(memory_label),
            ))
            .on_press(move || send(Action::Process(epoch, Some(id), "select"))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, Query, QueryValue, Rect};

    fn snapshot(epoch: u64, started: u64) -> ProcessView {
        ProcessView {
            epoch,
            rows: vec![
                Row {
                    id: Identity {
                        pid: 40,
                        started: 2,
                    },
                    name: "Devet".into(),
                    branch: true,
                    ..Default::default()
                },
                Row {
                    id: Identity { pid: 42, started },
                    parent: 40,
                    name: "worker".into(),
                    selected: true,
                    cpu: Some(137),
                    memory: Some(1 << 20),
                    depth: 1,
                    ..Default::default()
                },
            ],
            total: 35,
            status: "Select a process".into(),
            can_attach: true,
            ..Default::default()
        }
    }

    fn named(app: &glory::App, name: &str) -> NodeId {
        let tree = app.tree();
        let mut nodes = tree.roots().to_vec();
        while let Some(id) = nodes.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return id;
            }
            nodes.extend_from_slice(&node.children);
        }
        panic!("missing control {name}");
    }

    fn filter(ui: ProcessUi) -> impl Widget {
        sapid::text_field()
            .unstyled()
            .class("field")
            .name("Filter by name or PID")
            .node_ref(ui.input)
            .value(ui.query)
    }

    const WORKER: &str = "worker, PID 42, CPU 13.7%, memory 1.0 MiB, selected";
    const ATTACH: &str = "Attach debugger to selected process";

    #[test]
    fn snapshot_actions_preserve_creation_stamp_and_filter_nodes() {
        let app = glory::App::memory();
        let ui = ProcessUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        app.mount(ui.panel(filter(ui), move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let click = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        ui.update(Some(snapshot(5, 9)));
        app.flush().unwrap();
        let input = ui.input.get_untracked().unwrap();
        let list = ui.list.get_untracked().unwrap();
        click("Collapse Devet, PID 40");
        click(WORKER);
        click("Refresh processes");
        click("Show Devet process tree");
        click("Cycle process sort order, Name");
        click("Show more processes");
        click(ATTACH);
        set(ui.query, "42".into());
        ui.update(Some(snapshot(6, 10)));
        app.flush().unwrap();
        click(ATTACH);
        click("Close Process Explorer");
        assert_eq!(ui.input.get_untracked(), Some(input));
        assert_eq!(ui.list.get_untracked(), Some(list));
        assert_eq!(ui.query.get_untracked(), "42");
        let old = Some(Identity {
            pid: 42,
            started: 9,
        });
        assert!(
            calls.get_untracked()
                == [
                    Action::Process(
                        5,
                        Some(Identity {
                            pid: 40,
                            started: 2
                        }),
                        "toggle"
                    ),
                    Action::Process(5, old, "select"),
                    Action::Process(5, None, "refresh"),
                    Action::Process(5, None, "scope"),
                    Action::Process(5, None, "sort"),
                    Action::Process(5, None, "more"),
                    Action::Process(5, old, "attach"),
                    Action::Process(
                        6,
                        Some(Identity {
                            pid: 42,
                            started: 10
                        }),
                        "attach"
                    ),
                    Action::Process(6, None, "close"),
                ]
        );
        ui.update(Some(snapshot(7, 0)));
        app.flush().unwrap();
        assert!(!ui.selection.with_untracked(|s| s[0].enabled));
        ui.update(Some(ProcessView::default()));
        assert_eq!(ui.empty.get_untracked(), "No matching processes");
        assert!(ui.more.get_untracked().is_empty());
        ui.update(None);
        app.flush().unwrap();
        assert!(ui.tools.get_untracked().is_empty());
        assert!(ui.rows.get_untracked().is_empty());
    }

    #[test]
    fn missing_samples_differ_from_zero_and_large_samples_keep_units() {
        assert_eq!(cpu(None), "—");
        assert_eq!(cpu(Some(0)), "0.0%");
        assert_eq!(cpu(Some(1003)), "100.3%");
        assert_eq!(memory(None), "—");
        assert_eq!(memory(Some(0)), "0 B");
        assert_eq!(memory(Some(1536)), "1.5 KiB");
        assert_eq!(memory(Some(3 << 30)), "3.0 GiB");
    }

    #[test]
    fn centered_card_keeps_tools_and_attachment_outside_scroll_host() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(620, 490, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/processes.css")
        ));
        let app = win.app();
        let ui = ProcessUi::new(app.scope());
        let mut data = snapshot(9, 50);
        data.rows.extend((43..76).map(|pid| Row {
            id: Identity { pid, started: 90 },
            name: "nested".repeat(25),
            depth: 70,
            ..Default::default()
        }));
        ui.update(Some(data));
        win.mount(view().class("workbench").fill(ui.panel(filter(ui), |_| {})))
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |name| -> Rect {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |result| {
                    if let Ok(QueryValue::Bounds(rect)) = result {
                        let _ = tx.send(rect);
                    }
                })
                .unwrap();
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            rx.try_recv().unwrap()
        };
        let card = bounds("Process Explorer");
        let list = bounds("Process tree");
        let input = bounds("Filter by name or PID");
        let row = bounds(WORKER);
        let attach = bounds(ATTACH);
        assert!(
            (card.x * 2. + card.width - 620.).abs() < 3.
                && (card.y * 2. + card.height - 490.).abs() < 3.,
            "{card:?}"
        );
        assert!(
            list.height > 100. && input.width > 120. && input.y + input.height <= list.y,
            "{input:?} {list:?}"
        );
        assert!(
            (row.y - list.y - 26.).abs() < 1. && (row.height - 26.).abs() < 1.,
            "{list:?} {row:?}"
        );
        assert!(
            list.y + list.height <= attach.y && attach.y + attach.height < card.y + card.height,
            "{list:?} {attach:?}"
        );
    }
}
