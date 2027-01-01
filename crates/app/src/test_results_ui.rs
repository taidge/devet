//! The result tree and output keep separate scroll positions. Buttons capture
//! the command that produced the visible label, including the run identity.
use super::*;
use devet_testing::results_view::{
    Button as Tool, DiffCell, DiffRow, FrameRow, InspectionView, Line, Panel, Row,
};
use glory::render::Role;

#[derive(Clone, Copy)]
pub struct ResultsUi {
    pub panel: Cage<Panel>,
}

fn fallback(icon: &str) -> &'static str {
    match icon {
        "testing-filter" => "≡",
        "list-flat" => "☷",
        "testing-rerun-icon" => "↻",
        "testing-failed-icon" => "⊗",
        "output" => "▤",
        "clear-all" => "×",
        "go-to-file" => "↗",
        "file-code" => "▧",
        "diff" => "±",
        "callstack" => "☰",
        "comment" => "¶",
        "arrow-left" => "←",
        "arrow-right" => "→",
        "debug-rerun" => "⟳",
        "error" => "!",
        "testing-run-icon" => "▶",
        "testing-run-all-icon" => "▶▶",
        "testing-debug-icon" | "testing-debug-all-icon" => "D",
        "testing-coverage" => "▥",
        "testing-coverage-icon" | "testing-coverage-all-icon" => "▶%",
        "close" => "×",
        "terminal" => ">_",
        "chevron-left" => "‹",
        "chevron-right" => "›",
        "chevron-up" => "↑",
        "chevron-down" => "↓",
        "eye" => "◉",
        _ => "…",
    }
}

fn bar(
    panel: Cage<Panel>,
    icons: ProductIcons,
    detail: bool,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let title = panel.map(move |p| {
        if detail {
            p.title.clone()
        } else {
            p.heading.clone()
        }
    });
    let tools = panel.map(move |p| {
        if detail {
            p.tools.clone()
        } else {
            p.actions.clone()
        }
    });
    view().class("tr-bar").fill((
        text().class("tr-heading").content(title),
        view()
            .class("tr-actions")
            .fill(each(tools).key(Clone::clone).seed(move |item: Tool| {
                let send = send.clone();
                // Distinguish failure-only variants even when the theme
                // resolves them to the same icon as an entire run.
                let (class, glyph) = match (item.icon, item.command.ends_with(":failed")) {
                    ("testing-debug-icon", true) => ("tr-tool tr-failed-only", "D×"),
                    ("testing-coverage-icon", true) => ("tr-tool tr-failed-only", "%×"),
                    ("testing-coverage", _) => ("tr-tool tr-report", fallback(item.icon)),
                    ("close", _) => ("tr-tool tr-report-open", fallback(item.icon)),
                    ("eye", _) => ("tr-tool tr-peek", fallback(item.icon)),
                    ("chevron-up" | "chevron-down", _) => {
                        ("tr-tool tr-message", fallback(item.icon))
                    }
                    ("testing-coverage-icon" | "testing-coverage-all-icon", _) => {
                        ("tr-tool tr-collect", fallback(item.icon))
                    }
                    _ => ("tr-tool", fallback(item.icon)),
                };
                let side = match (item.icon, item.label.as_str()) {
                    ("copy", "Copy Left Value") => Some("L"),
                    ("copy", "Copy Right Value") => Some("R"),
                    _ => None,
                };
                let button = sapid::button()
                    .unstyled()
                    .name(item.label)
                    .enabled(!item.command.is_empty())
                    .on_press(move || send(Action::Cmd(item.command.clone())));
                if let Some(side) = side {
                    button.class("tr-tool tr-copy").fill((
                        product::picture(
                            icons,
                            item.icon,
                            13.,
                            |s| s.foreground,
                            || text().selectable(false).content("⧉"),
                        ),
                        text().selectable(false).content(side),
                    ))
                } else {
                    button
                        .class(class)
                        .fill(product::symbol(icons, item.icon, glyph))
                }
            })),
    ))
}

fn result_row(row: Row, send: impl Fn(Action) + 'static) -> impl Widget {
    let mark = match row.style {
        "passed" => "✓",
        "failed" => "×",
        "running" => "◌",
        "skipped" => "−",
        _ => "·",
    };
    let selected = if row.selected { " selected" } else { "" };
    let level = row.depth.min(2);
    let button = sapid::button()
        .unstyled()
        .class(format!("tr-row tr-level-{level} {}{selected}", row.style))
        .name(row.label.clone())
        .pressed(row.selected)
        .enabled(!row.command.is_empty());
    let status = text().class("tr-mark").selectable(false).content(mark);
    let title = text()
        .class("tr-label")
        .selectable(false)
        .content(row.label);
    let button = if let Some(percent) = row.coverage {
        button.fill((
            status,
            title,
            text()
                .selectable(false)
                .class("tr-coverage-value")
                .content(format!("{percent}%")),
        ))
    } else {
        button.fill((status, title))
    };
    button.on_press(move || send(Action::Cmd(row.command.clone())))
}

fn line(line: Line) -> impl Widget {
    text()
        .selectable(true)
        .class(format!("tr-line {}", line.style))
        .content(line.text)
}

fn frame_row(
    frame: FrameRow,
    icons: ProductIcons,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let mut title = view().class("tr-frame-text").fill(
        text()
            .class("tr-function")
            .selectable(true)
            .content(frame.label.clone()),
    );
    if !frame.detail.is_empty() {
        title = title.fill(
            text()
                .class("tr-location")
                .selectable(true)
                .content(frame.detail),
        );
    }
    let mut row = view().class("tr-frame").fill(title);
    for (action, icon, command) in [
        ("Preview Frame", "eye", frame.preview),
        ("Open Frame", "go-to-file", frame.open),
    ] {
        if let Some(command) = command.filter(|s| !s.is_empty()) {
            let send = send.clone();
            row = row.fill(
                sapid::button()
                    .unstyled()
                    .name(format!("{action} · {}", frame.label))
                    .class("tr-tool")
                    .fill(product::symbol(icons, icon, fallback(icon)))
                    .on_press(move || send(Action::Cmd(command.clone()))),
            );
        }
    }
    row
}

fn value_cell(side: &'static str, cell: Option<DiffCell>) -> glory::ui::View {
    let column = if side == "Left" {
        "tr-left"
    } else {
        "tr-right"
    };
    let Some(cell) = cell else {
        return view().class(format!("tr-cell {column} tr-gap"));
    };
    let changed = cell.changed.filter(|r| cell.text.get(r.clone()).is_some());
    let class = if changed.is_some() { " tr-changed" } else { "" };
    let label = format!("{side} line {}", cell.number);
    let mut value = view().class("tr-value");
    let part =
        |s: &str, class: &'static str| text().class(class).selectable(true).content(s.to_owned());
    if let Some(range) = changed {
        if range.start > 0 {
            value = value.fill(part(&cell.text[..range.start], "tr-part"));
        }
        // A pure insertion/deletion has a boundary on the opposite side,
        // not a character. Never add a selectable placeholder to the value.
        if range.is_empty() {
            value = value.fill(view().class("tr-boundary"));
        } else {
            value = value.fill(part(&cell.text[range.clone()], "tr-part tr-change"));
        }
        if range.end < cell.text.len() {
            value = value.fill(part(&cell.text[range.end..], "tr-part"));
        }
    } else {
        value = value.fill(part(&cell.text, "tr-part"));
    }
    view()
        .class(format!("tr-cell {column}{class}"))
        .role(Role::Group)
        .name(label)
        .fill((
            text()
                .class("tr-number")
                .selectable(false)
                .content(cell.number.to_string()),
            value,
        ))
}

fn comparison(rows: Vec<DiffRow>) -> glory::ui::View {
    let heading = |name: &'static str| {
        view()
            .role(Role::Group)
            .name(name)
            .class("tr-side")
            .fill(text().selectable(false).content(name))
    };
    // Both cells share a flex row so the longer wrapped value determines
    // the next line's position, including on narrow panels and missing sides.
    let rows = rows
        .into_iter()
        .map(|row| {
            view()
                .class("tr-pair")
                .fill((value_cell("Left", row.left), value_cell("Right", row.right)))
        })
        .collect::<Vec<_>>();
    view().class("tr-comparison").fill((
        view()
            .class("tr-sides")
            .fill((heading("Left"), heading("Right"))),
        view()
            .class("tr-pairs scroll")
            .role(Role::Group)
            .name("Test assertion diff")
            .fill(rows),
    ))
}

impl ResultsUi {
    pub fn widget(&self, bus: &Bus, icons: ProductIcons) -> impl Widget + use<> {
        let bus = bus.clone();
        self.body(icons, move |action| bus.send(action))
    }

    fn body(self, icons: ProductIcons, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let panel = self.panel;
        let choose = send.clone();
        // A new page should start at its first row. A status change within
        // the same page should leave a reader's scroll position intact.
        let page = panel.map(|p| {
            let first_case = p.rows.iter().find(|row| row.depth == 2);
            vec![
                first_case
                    .or_else(|| p.rows.first())
                    .map(|r| r.command.clone()),
            ]
        });
        let detail = panel.map(|p| {
            let selected = p
                .rows
                .iter()
                .find(|row| row.selected)
                .map(|r| r.command.clone());
            let message = p
                .tools
                .iter()
                .find(|tool| tool.command.starts_with("testing.results.peek:"))
                .map(|tool| tool.command.clone());
            vec![(selected, p.title.clone(), message, p.inspection.clone())]
        });
        view().class("test-results-body").fill((
            view().class("tr-history").fill((
                bar(panel, icons, false, send.clone()),
                each(page).key(Clone::clone).seed(move |_| {
                    let choose = choose.clone();
                    view()
                        .class("tr-list scroll")
                        .role(Role::Group)
                        .name("Test result history")
                        .fill(
                            each(
                                panel.map(|p| {
                                    p.rows.iter().cloned().enumerate().collect::<Vec<_>>()
                                }),
                            )
                            .key(Clone::clone)
                            .seed(move |(_, row)| result_row(row, choose.clone())),
                        )
                }),
            )),
            view().class("tr-detail").fill((
                bar(panel, icons, true, send.clone()),
                each(detail)
                    .key(Clone::clone)
                    .seed(move |(_, _, _, inspection)| {
                        match inspection {
                            Some(InspectionView::Stack(frames)) => {
                                let rows = frames
                                    .into_iter()
                                    .map(|frame| frame_row(frame, icons, send.clone()))
                                    .collect::<Vec<_>>();
                                return view()
                                    .class("tr-frames scroll")
                                    .role(Role::Group)
                                    .name("Test call stack")
                                    .fill(rows);
                            }
                            Some(InspectionView::Diff(rows)) => return comparison(rows),
                            None => {}
                        }
                        // Repeated diagnostics and blank lines are distinct entries.
                        view()
                            .class("tr-lines scroll")
                            .role(Role::Group)
                            .name("Test result output")
                            .fill(
                                each(panel.map(|p| {
                                    p.lines.iter().cloned().enumerate().collect::<Vec<_>>()
                                }))
                                .key(Clone::clone)
                                .seed(|(_, l)| line(l)),
                            )
                    }),
            )),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, NodeId, Query, QueryValue, Rect};

    const HISTORY: &str = "Test result history";
    const OUTPUT: &str = "Test result output";
    const STACK: &str = "Test call stack";
    const COMPARISON: &str = "Test assertion diff";

    fn sample(id: usize) -> Panel {
        let button = |label: &str, icon: &'static str| Tool {
            label: label.into(),
            icon,
            command: format!("testing.results.view:{id}:{icon}"),
        };
        let debug = |label: &str, icon: &'static str, target: &str| Tool {
            label: label.into(),
            icon,
            command: format!("testing.results.debug:{id}:{target}"),
        };
        let coverage = |label: &str, icon: &'static str, action: &str, scope: &str| Tool {
            label: label.into(),
            icon,
            command: format!("testing.{action}:{id}:{scope}"),
        };
        let row = |label: &str, depth, style: &'static str| Row {
            label: label.into(),
            coverage: Some(100),
            depth,
            style,
            selected: depth == 2,
            command: format!("testing.results.view:{id}:row:{depth}"),
        };
        Panel {
            inspection: None,
            heading: "Runs · 298 failed · 481 passed · 4 skipped".into(),
            actions: vec![
                button("Filter failed tests", "testing-filter"),
                button("List runs", "list-flat"),
                button("Rerun last run", "testing-rerun-icon"),
                debug("Debug Test Run", "testing-debug-all-icon", "all"),
                button("Rerun failed tests", "testing-failed-icon"),
                debug("Debug Failed Tests", "testing-debug-icon", "failed"),
                button("Clear Test Results", "clear-all"),
                coverage(
                    "View Test Coverage",
                    "testing-coverage",
                    "coverage.select",
                    "all",
                ),
                coverage(
                    "Rerun Test Run with Coverage",
                    "testing-coverage-all-icon",
                    "results.coverageRun",
                    "all",
                ),
                coverage(
                    "Rerun Failed Tests with Coverage",
                    "testing-coverage-icon",
                    "results.coverageRun",
                    "failed",
                ),
            ],
            rows: vec![
                row("Run · Failed", 0, "failed"),
                row("crate · lib", 1, "failed"),
                row(
                    "Failed · tests::checks_a_very_long_result_name",
                    2,
                    "failed",
                ),
            ],
            title: "src/lib.rs — tests::checks_a_very_long_result_name".into(),
            tools: vec![
                button("Go to test", "go-to-file"),
                button("Show failure", "error"),
                button("Rerun test", "testing-run-icon"),
                debug("Debug Test", "testing-debug-icon", "case:2"),
                button("Previous output", "chevron-left"),
                button("Next output", "chevron-right"),
                coverage("Close Test Coverage", "close", "coverage.close", "case:2"),
                coverage(
                    "Rerun Test with Coverage",
                    "testing-coverage-icon",
                    "results.coverageRun",
                    "case:2",
                ),
                button("Previous Test Message", "chevron-up"),
                button("Next Test Message", "chevron-down"),
                button("Previous Message Page", "chevron-left"),
                button("Next Message Page", "chevron-right"),
                Tool {
                    label: "Peek Test Message".into(),
                    icon: "eye",
                    command: format!("testing.results.peek:{id}:2:1:3"),
                },
            ],
            lines: [
                "message", "left", "right", "stderr", "stderr", "", "passed", "running", "skipped",
            ]
            .into_iter()
            .map(|style| Line {
                text: style.into(),
                style,
            })
            .collect(),
        }
    }

    fn lookup(app: &glory::App, name: &str) -> Option<NodeId> {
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

    fn named(app: &glory::App, name: &str) -> NodeId {
        lookup(app, name).unwrap_or_else(|| panic!("Missing {name}"))
    }

    fn inspected(diff: bool, page: usize) -> Panel {
        let mut p = sample(4);
        p.lines.clear();
        let tool = |label: &str, icon: &'static str, op: &str| Tool {
            label: label.to_owned(),
            icon,
            command: format!("testing.results.inspect:4:0:2:{op}"),
        };
        let navigation_tool = |label: &str, icon: &'static str, op: &str| Tool {
            label: label.to_owned(),
            icon,
            command: format!(
                "testing.results.view:4:message:0:2:0:{}:{}:{op}",
                if diff { "diff" } else { "stack" },
                page - 1,
            ),
        };
        p.tools.truncate(8);
        p.tools
            .push(navigation_tool("Show Test Message", "comment", "text"));
        if !diff {
            p.title = format!("Call Stack {page}/2");
            p.tools.push(navigation_tool(
                "Next Stack Page",
                "chevron-right",
                "page:1",
            ));
            let mut frames = vec![FrameRow {
                label: "math::check".into(),
                detail: "src/数学.rs:21:7".into(),
                preview: Some(format!("testing.results.inspect:4:0:2:preview:{page}")),
                open: Some(format!("testing.results.inspect:4:0:2:frame:{page}")),
            }];
            frames.extend((0..18).map(|i| FrameRow {
                label: format!("external::{i}"),
                detail: String::new(),
                preview: None,
                open: None,
            }));
            p.inspection = Some(InspectionView::Stack(frames));
        } else {
            p.title = format!("Left ↔ Right {page}/3");
            p.tools.extend([
                navigation_tool("Previous Diff Page", "chevron-left", "page:0"),
                navigation_tool("Next Diff Page", "chevron-right", "page:2"),
                tool("Copy Left Value", "copy", "copyLeft"),
                tool("Copy Right Value", "copy", "copyRight"),
                tool("Open Left Value", "arrow-left", "left"),
                tool("Open Right Value", "arrow-right", "right"),
                navigation_tool("Show Test Call Stack", "callstack", "stack"),
            ]);
            p.inspection = Some(InspectionView::Diff(vec![
                DiffRow {
                    left: Some(DiffCell {
                        number: 1,
                        text: "x中y".into(),
                        changed: Some(1..4),
                    }),
                    right: Some(DiffCell {
                        number: 1,
                        text: "xy".into(),
                        changed: Some(1..1),
                    }),
                },
                DiffRow {
                    left: None,
                    right: Some(DiffCell {
                        number: 2,
                        text: "abc".into(),
                        changed: Some(0..3),
                    }),
                },
                DiffRow {
                    left: Some(DiffCell {
                        number: 2,
                        text: "long string".repeat(45),
                        changed: None,
                    }),
                    right: Some(DiffCell {
                        number: 3,
                        text: "short".into(),
                        changed: None,
                    }),
                },
                DiffRow {
                    left: Some(DiffCell {
                        number: 3,
                        text: String::new(),
                        changed: None,
                    }),
                    right: Some(DiffCell {
                        number: 4,
                        text: String::new(),
                        changed: None,
                    }),
                },
            ]));
        }
        p
    }

    #[test]
    fn frame_actions_expire_and_diff_fragments_stay_selectable_without_the_gutter() {
        let app = glory::App::memory();
        let ui = ResultsUi {
            panel: app.scope().cage(inspected(false, 1)),
        };
        let icons = app.scope().cage(product::Style::default());
        let events = app.scope().cage(Vec::new());
        app.mount(ui.body(icons, move |action| events.revise(|v| v.push(action))))
            .unwrap();
        let press = |id| app.dispatch(id, Event::Activate).unwrap();
        let history = named(&app, HISTORY);
        let stack = named(&app, STACK);
        let preview = named(&app, "Preview Frame · math::check");
        let open = named(&app, "Open Frame · math::check");
        assert!(lookup(&app, "Open Frame · external::0").is_none());
        assert!(lookup(&app, "Preview Frame · external::0").is_none());
        assert!(lookup(&app, OUTPUT).is_none());
        assert!(press(preview) && press(open));
        set(ui.panel, inspected(false, 2));
        app.flush().unwrap();
        assert_ne!(named(&app, STACK), stack);
        assert!(!press(preview) && !press(open));
        assert!(press(named(&app, "Open Frame · math::check")));
        set(ui.panel, inspected(true, 2));
        app.flush().unwrap();
        let pairs = named(&app, COMPARISON);
        assert!(lookup(&app, STACK).is_none());
        let copy = named(&app, "Copy Right Value");
        assert!(press(copy));
        let next = named(&app, "Next Diff Page");
        assert!(press(next));
        assert!(
            events.get_untracked()
                == [
                    "testing.results.inspect:4:0:2:preview:1",
                    "testing.results.inspect:4:0:2:frame:1",
                    "testing.results.inspect:4:0:2:frame:2",
                    "testing.results.inspect:4:0:2:copyRight",
                    "testing.results.view:4:message:0:2:0:diff:1:page:2",
                ]
                .map(|s| Action::Cmd(s.into()))
        );
        {
            let tree = app.tree();
            let mut nodes = vec![pairs];
            let mut changes = Vec::new();
            let mut boundaries = 0;
            let mut gaps = 0;
            let mut numbers = 0;
            while let Some(id) = nodes.pop() {
                let node = tree.node(id).unwrap();
                nodes.extend(node.children.iter().rev().copied());
                let desc = node.descriptor.view();
                let has = |class: &str| desc.classes.iter().any(|s| s == class);
                boundaries += usize::from(has("tr-boundary"));
                gaps += usize::from(has("tr-gap"));
                if let glory::render::Props::Text(t) = desc.props {
                    if has("tr-number") {
                        assert!(!t.selectable);
                        numbers += 1;
                    } else if has("tr-part") {
                        assert!(t.selectable);
                        if has("tr-change") {
                            changes.push(t.content.to_string());
                        }
                    }
                }
            }
            assert_eq!((numbers, boundaries, gaps), (7, 1, 1));
            assert_eq!(changes, ["中", "abc"]);
        }
        set(ui.panel, inspected(true, 3));
        app.flush().unwrap();
        assert_ne!(named(&app, COMPARISON), pairs);
        assert!(!press(next));
        // Changing the view or the inspection page leaves the same run tree
        // mounted. A different run must replace that tree and its callbacks.
        assert_eq!(named(&app, HISTORY), history);
        set(ui.panel, sample(9));
        app.flush().unwrap();
        assert!(!press(copy));
        assert_ne!(named(&app, HISTORY), history);
        assert!(lookup(&app, OUTPUT).is_some());
    }

    #[test]
    fn displayed_commands_bind_the_run_and_duplicate_lines_remain_distinct() {
        let app = glory::App::memory();
        let first = sample(8);
        let ui = ResultsUi {
            panel: app.scope().cage(first.clone()),
        };
        let icons = app.scope().cage(product::Style::default());
        let events = app.scope().cage(Vec::new());
        app.mount(ui.body(icons, move |action| events.revise(|v| v.push(action))))
            .unwrap();
        let row = named(&app, &first.rows[2].label);
        let run = named(&app, "Rerun test");
        let debug = named(&app, "Debug Test");
        let history = named(&app, HISTORY);
        let output = named(&app, OUTPUT);
        let press_item = |id| app.dispatch(id, Event::Activate).unwrap();
        assert!(press_item(row));
        assert!(press_item(run));
        assert!(press_item(named(&app, "Rerun failed tests")));
        assert!(press_item(debug));
        assert!(press_item(named(&app, "Debug Test Run")));
        assert!(press_item(named(&app, "Debug Failed Tests")));
        let mut update = first.clone();
        update.lines.push(Line {
            text: "new diagnostic".into(),
            style: "stderr",
        });
        set(ui.panel, update);
        app.flush().unwrap();
        assert_eq!(named(&app, HISTORY), history);
        assert_eq!(named(&app, OUTPUT), output);
        assert_eq!(named(&app, "Rerun test"), run);
        {
            let tree = app.tree();
            let mut ids = vec![output];
            let mut count = 0;
            while let Some(id) = ids.pop() {
                let node = tree.node(id).unwrap();
                if node
                    .descriptor
                    .view()
                    .classes
                    .iter()
                    .any(|c| c == "tr-line")
                {
                    count += 1;
                }
                ids.extend_from_slice(&node.children);
            }
            assert_eq!(count, first.lines.len() + 1);
        }

        let mut page = first.clone();
        page.title.push_str(" · Output 2/3");
        set(ui.panel, page);
        app.flush().unwrap();
        assert_eq!(named(&app, HISTORY), history);
        assert_ne!(named(&app, OUTPUT), output);
        assert_eq!(named(&app, "Rerun test"), run);

        // Identical labels for a different run must replace the callbacks.
        let next = sample(9);
        set(ui.panel, next.clone());
        app.flush().unwrap();
        assert!(!press_item(row) && !press_item(run) && !press_item(debug));
        assert!(press_item(named(&app, "Rerun test")));
        let new_debug = named(&app, "Debug Test");
        assert!(press_item(new_debug));
        let mut target = next.clone();
        target.tools = vec![Tool {
            label: "Debug Target".into(),
            icon: "testing-debug-all-icon",
            command: "testing.results.debug:9:step:1".into(),
        }];
        target.title = "crate · lib · Output".into();
        set(ui.panel, target);
        app.flush().unwrap();
        assert!(!press_item(new_debug));
        assert!(press_item(named(&app, "Debug Target")));
        let expected = [
            first.rows[2].command.clone(),
            first.tools[2].command.clone(),
            first.actions[4].command.clone(),
            "testing.results.debug:8:case:2".into(),
            "testing.results.debug:8:all".into(),
            "testing.results.debug:8:failed".into(),
            next.tools[2].command.clone(),
            "testing.results.debug:9:case:2".into(),
            "testing.results.debug:9:step:1".into(),
        ];
        assert!(events.get_untracked() == expected.map(Action::Cmd));
        set(ui.panel, Panel::default());
        app.flush().unwrap();
        assert_ne!(named(&app, OUTPUT), output);
    }

    #[test]
    fn report_selection_does_not_rerun_and_old_controls_never_rebind() {
        let app = glory::App::memory();
        let ui = ResultsUi {
            panel: app.scope().cage(sample(21)),
        };
        let events = app.scope().cage(Vec::new());
        let icons = app.scope().cage(product::Style::default());
        app.mount(ui.body(icons, move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let press_item = |id| app.dispatch(id, Event::Activate).unwrap();
        let close_report = named(&app, "Close Test Coverage");
        let view_run = named(&app, "View Test Coverage");
        let rerun = named(&app, "Rerun Test with Coverage");
        assert!(press_item(close_report));
        let mut closed = sample(21);
        let toggle = closed
            .tools
            .iter_mut()
            .find(|b| b.label == "Close Test Coverage")
            .unwrap();
        *toggle = Tool {
            label: "View Test Case Coverage".into(),
            icon: "testing-coverage",
            command: "testing.coverage.select:21:case:2".into(),
        };
        set(ui.panel, closed);
        app.flush().unwrap();
        assert!(!press_item(close_report));
        let view_case = named(&app, "View Test Case Coverage");
        assert!(press_item(view_case));
        assert!(press_item(view_run));
        assert!(press_item(rerun));
        assert!(press_item(named(&app, "Rerun Failed Tests with Coverage")));
        set(ui.panel, sample(22));
        app.flush().unwrap();
        assert!(!press_item(view_case) && !press_item(view_run) && !press_item(rerun));
        assert!(press_item(named(&app, "Rerun Test Run with Coverage")));
        let expected = [
            "testing.coverage.close:21:case:2",
            "testing.coverage.select:21:case:2",
            "testing.coverage.select:21:all",
            "testing.results.coverageRun:21:case:2",
            "testing.results.coverageRun:21:failed",
            "testing.results.coverageRun:22:all",
        ];
        assert!(events.get_untracked() == expected.map(|cmd| Action::Cmd(cmd.into())));
    }

    #[test]
    fn message_buttons_capture_the_original_indices_and_reset_only_the_detail_scroll() {
        let app = glory::App::memory();
        let mut panel = sample(19);
        let configure = |p: &mut Panel, page: usize| {
            for tool in &mut p.tools {
                tool.command = match tool.label.as_str() {
                    "Peek Test Message" => format!("testing.results.peek:19:2:1:{page}"),
                    "Next Test Message" => {
                        format!("testing.results.view:19:message:2:1:{page}:2:0")
                    }
                    "Next Message Page" => {
                        format!("testing.results.view:19:message:2:1:{page}:1:{}", page + 1)
                    }
                    _ => continue,
                };
            }
        };
        configure(&mut panel, 3);
        let ui = ResultsUi {
            panel: app.scope().cage(panel.clone()),
        };
        let icons = app.scope().cage(product::Style::default());
        let events = app.scope().cage(Vec::new());
        app.mount(ui.body(icons, move |a| events.revise(|v| v.push(a))))
            .unwrap();
        let old = [
            "Peek Test Message",
            "Next Test Message",
            "Next Message Page",
        ]
        .map(|name| named(&app, name));
        let history = named(&app, HISTORY);
        let output = named(&app, OUTPUT);
        let dispatch_button = |node| app.dispatch(node, Event::Activate).unwrap();
        assert!(old.into_iter().all(dispatch_button));
        configure(&mut panel, 4);
        set(ui.panel, panel);
        app.flush().unwrap();
        assert_eq!(named(&app, HISTORY), history);
        assert_ne!(named(&app, OUTPUT), output);
        assert!(!old.into_iter().any(dispatch_button));
        assert!(dispatch_button(named(&app, "Peek Test Message")));
        assert!(
            events.get_untracked()
                == [
                    "testing.results.peek:19:2:1:3",
                    "testing.results.view:19:message:2:1:3:2:0",
                    "testing.results.view:19:message:2:1:3:1:4",
                    "testing.results.peek:19:2:1:4",
                ]
                .map(|cmd| Action::Cmd(cmd.into()))
        );
    }

    #[test]
    fn narrow_native_panel_keeps_both_toolbars_and_scroll_regions_accessible() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(390, 660, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/test_results.css"),
        ));
        let app = win.app();
        let icons = app.scope().cage(product::Style::default());
        let mut p = sample(3);
        for i in 0..40 {
            p.rows.push(Row {
                label: format!("Passed · sibling {i}"),
                coverage: Some(100),
                command: format!("testing.results.view:3:test:{i}"),
                style: "passed",
                depth: 2,
                selected: false,
            });
            p.lines.push(Line {
                text: "assertion failed: ".repeat(8),
                style: "stderr",
            });
        }
        let ui = ResultsUi {
            panel: app.scope().cage(p.clone()),
        };
        win.mount(
            view()
                .class("workbench")
                .fill(view().class("bottom-panel test-results").fill((
                    view().class("panel-tabs"),
                    ui.widget(&Bus::for_ui_tests(), icons),
                ))),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let node_bounds = |id: NodeId| -> Rect {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(id), move |answer| {
                    if let Ok(QueryValue::Bounds(r)) = answer {
                        tx.send(r).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let bounds = |name: &str| node_bounds(named(app, name));
        let check_scroll = |name: &str| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::ScrollMetrics(named(app, name)), move |answer| {
                    if let Ok(QueryValue::ScrollMetrics(metrics)) = answer {
                        tx.send((metrics.content_height, metrics.viewport_height))
                            .unwrap();
                    }
                })
                .unwrap();
            settle();
            let (content, viewport) = rx.try_recv().unwrap();
            assert!(
                content > viewport && viewport > 40.,
                "{name}: {content} / {viewport}"
            );
        };
        let history = bounds(HISTORY);
        let output = bounds(OUTPUT);
        assert!(history.width >= 130. && output.x >= history.x + history.width - 1.);
        assert!(output.width >= 160. && output.x + output.width <= 391.);
        for (name, area, buttons) in [(HISTORY, history, &p.actions), (OUTPUT, output, &p.tools)] {
            let mut last = area.x;
            let mut bottom = 0.;
            for item in buttons {
                let r = bounds(&item.label);
                if r.y >= bottom - 1. {
                    last = area.x;
                }
                assert!(
                    r.width >= 20. && r.height >= 20. && r.x >= last - 1.,
                    "{} {r:?}",
                    item.label
                );
                last = r.x + r.width;
                bottom = r.y + r.height;
                assert!(last <= area.x + area.width + 1. && bottom <= area.y + 1.);
            }
            check_scroll(name);
        }
        let mut y = history.y;
        for row in &p.rows[..3] {
            let r = bounds(&row.label);
            assert!(r.y >= y - 1. && r.height >= 22. && r.x + r.width <= output.x + 1.);
            let child = |class: &str| {
                let mut pending = vec![named(app, &row.label)];
                let tree = app.tree();
                while let Some(id) = pending.pop() {
                    let node = tree.node(id).unwrap();
                    if node.descriptor.view().classes.iter().any(|s| s == class) {
                        return id;
                    }
                    pending.extend_from_slice(&node.children);
                }
                panic!("Missing {class}")
            };
            let title = node_bounds(child("tr-label"));
            let badge = node_bounds(child("tr-coverage-value"));
            assert!(title.width > 10. && title.x + title.width <= badge.x + 1.);
            assert!(badge.width >= 30. && badge.x + badge.width <= r.x + r.width + 1.);
            y = r.y + r.height;
        }
        set(ui.panel, inspected(false, 1));
        settle();
        check_scroll(STACK);
        let stack = bounds(STACK);
        let preview = bounds("Preview Frame · math::check");
        let open = bounds("Open Frame · math::check");
        assert!(preview.x >= stack.x && preview.width >= 20.);
        assert!(preview.x + preview.width <= open.x + 1.);
        assert!(open.width >= 20. && open.x + open.width <= stack.x + stack.width + 1.);
        let diff = inspected(true, 2);
        set(ui.panel, diff.clone());
        settle();
        check_scroll(COMPARISON);
        let area = bounds(COMPARISON);
        for item in &diff.tools {
            let r = bounds(&item.label);
            assert!(r.width >= 20. && r.height >= 20. && r.x >= area.x - 1.);
            assert!(r.x + r.width <= area.x + area.width + 1. && r.y + r.height <= area.y);
        }
        let left = bounds("Left");
        let right = bounds("Right");
        assert!(left.x >= area.x - 1. && left.width > 60. && left.x + left.width <= right.x + 1.);
        assert!(right.width > 60. && right.x + right.width <= area.x + area.width + 1.);
        for (l, r) in [(1, 1), (2, 3), (3, 4)] {
            let a = bounds(&format!("Left line {l}"));
            let b = bounds(&format!("Right line {r}"));
            assert!((a.y - b.y).abs() < 1., "{a:?} {b:?}");
            assert!(a.width > 60. && a.x + a.width <= b.x + 1.);
            assert!(b.width > 60. && b.x + b.width <= area.x + area.width + 1.);
        }
        let long = bounds("Left line 2");
        assert!(long.height > 40. && bounds("Right line 4").y >= long.y + long.height - 1.);
    }
}
