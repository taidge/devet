//! Native test explorer and output for reviewed background jobs.
use super::*;
use devet_testing::continuous::Coverage;

#[cfg(test)]
#[path = "jobs_ui_tests.rs"]
mod tests;

const START: &str = "testing.startContinuousRun";
const STOP: &str = "testing.stopContinuousRun";

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TestRow {
    pub title: String,
    pub detail: String,
    pub mark: String,
    pub style: String,
    pub revealed: bool,
    pub open: Action,
    pub run: String,
    pub debug: Option<String>,
    pub coverage: Option<String>,
    pub failure: Option<Action>,
    pub peek: Option<String>,
    pub watch: Option<(String, Coverage)>,
}

#[derive(Clone, Copy)]
pub struct JobUi {
    pub results: test_results_ui::ResultsUi,
    pub has_results: Cage<bool>,
    pub coverage: Cage<CoveragePanel>,
    pub summary: Cage<String>,
    pub profile: Cage<String>,
    pub continuous: Cage<String>,
    pub tests: Cage<Vec<TestRow>>,
    pub reveal: Node,
    pub status: Cage<String>,
    pub running: Cage<bool>,
    pub log: Cage<Vec<(u64, String, String)>>,
    pub log_node: Node,
    pub page: Cage<String>,
}

fn run_controls(send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    let command = |label: &'static str, name: &'static str, class: &'static str| {
        let send = send.clone();
        sapid::button()
            .unstyled()
            .name(label)
            .class(class)
            .label(label)
            .on_press(move || send(Action::Cmd(name.into())))
    };
    view().class("test-buttons test-run-controls").fill((
        command("Run All", "testsRun", "test-all"),
        command("Debug All", "testing.debugAll", "test-debug-all"),
        command("Run Failed", "testsFailed", "test-failed"),
    ))
}

fn watch_button(
    icons: ProductIcons,
    title: String,
    command: String,
    coverage: Coverage,
    send: impl Fn(Action) + 'static,
) -> impl Widget {
    // Bind to the versioned command that discovered this row, not its visual
    // index. A delayed release must never toggle a newly discovered test.
    let (name, class, fallback) = match coverage {
        Coverage::Off => ("Start Continuous Run for", "test-watch", "○"),
        Coverage::Direct => ("Stop Continuous Run for", "test-watch direct", "◉"),
        Coverage::Partial => ("Watch all tests in", "test-watch partial", "◐"),
        Coverage::Inherited => ("Continuous Run inherited by", "test-watch inherited", "↳"),
    };
    let enabled = coverage != Coverage::Inherited;
    let watching = matches!(coverage, Coverage::Direct | Coverage::Inherited);
    let icon = match coverage {
        Coverage::Off => "eye",
        _ => "testing-continuous-is-on",
    };
    sapid::button()
        .unstyled()
        .name(format!("{name} {title}"))
        .class(class)
        .pressed(watching)
        .enabled(enabled)
        .fill(product::picture(
            icons,
            icon,
            15.,
            move |style| {
                let mut ink = style.foreground;
                if !enabled {
                    ink[3] /= 2;
                }
                ink
            },
            move || text().selectable(false).content(fallback),
        ))
        .on_press(move || {
            if enabled {
                send(Action::Cmd(command.clone()));
            }
        })
}

fn row(
    r: TestRow,
    icons: ProductIcons,
    send: impl Fn(Action) + Clone + 'static,
) -> glory::ui::View {
    let open = send.clone();
    let run = send.clone();
    let text = r.title.clone();
    let detail = match r.watch.as_ref().map(|(_, coverage)| *coverage) {
        Some(Coverage::Inherited) => format!("Watched by parent · {}", r.detail),
        Some(Coverage::Partial) => format!("Partially watched · {}", r.detail),
        _ => r.detail,
    };
    let selected = if r.revealed { " revealed" } else { "" };
    let mut widget = view().class(format!("test-row {}{selected}", r.style));
    let mut peek = r.peek;
    let group = r.style.split_whitespace().any(|c| c == "test-group");
    // Make the failure mark actionable without adding a sixth toolbar button.
    // A group keeps its disclosure chevron for expanding a collapsed file.
    if !group && let Some(command) = peek.take() {
        let dispatch = send.clone();
        widget = widget.fill(
            sapid::button()
                .unstyled()
                .class("test-mark test-peek-mark")
                .name(format!("Peek Test Error · {text}"))
                .label(r.mark)
                .on_press(move || dispatch(Action::Cmd(command.clone()))),
        );
    } else {
        widget = widget.fill(text_widget("test-mark", r.mark));
    }
    widget = widget.fill(
        sapid::button()
            .unstyled()
            .class("test-entry")
            .name(text.clone())
            .fill((
                text_widget("test-title", r.title),
                text_widget("test-detail", detail),
            ))
            .on_press(move || open(r.open.clone())),
    );
    if let Some(command) = peek {
        let dispatch = send.clone();
        widget = widget.fill(
            sapid::button()
                .unstyled()
                .class("test-jump")
                .name(format!("Peek First Failure · {text}"))
                .label("×")
                .on_press(move || dispatch(Action::Cmd(command.clone()))),
        );
    }
    if let Some(action) = r.failure {
        let jump = send.clone();
        widget = widget.fill(
            sapid::button()
                .unstyled()
                .class("test-jump")
                .name("Go to failure")
                .label("↗")
                .on_press(move || jump(action.clone())),
        );
    }
    widget = widget.fill(
        sapid::button()
            .unstyled()
            .name(format!("Run {text}"))
            .class("test-play")
            .label("▶")
            .on_press(move || run(Action::Cmd(r.run.clone()))),
    );
    if let Some(command) = r.debug {
        let debug = send.clone();
        let icon = if group {
            "testing-debug-all-icon"
        } else {
            "testing-debug-icon"
        };
        widget = widget.fill(
            sapid::button()
                .unstyled()
                .name(format!("Debug {text}"))
                .class("test-debug")
                .fill(product::symbol(icons, icon, "D"))
                .on_press(move || debug(Action::Cmd(command.clone()))),
        );
    }
    if let Some(command) = r.coverage {
        let on_press = send.clone();
        widget = widget.fill(
            sapid::button()
                .unstyled()
                .name(format!("Run with Coverage {text}"))
                .class("test-play test-cover")
                .label("◴")
                .on_press(move || on_press(Action::Cmd(command.clone()))),
        );
    }
    if let Some((command, coverage)) = r.watch {
        widget = widget.fill(watch_button(icons, text, command, coverage, send));
    }
    widget
}

fn text_widget(class: &'static str, value: String) -> impl Widget {
    text().class(class).content(value)
}

impl JobUi {
    pub fn new(s: &Scope) -> Self {
        Self {
            results: test_results_ui::ResultsUi {
                panel: s.cage(Default::default()),
            },
            has_results: s.cage(false),
            coverage: s.cage(Default::default()),
            summary: s.cage("Refresh to discover Rust tests".into()),
            profile: s.cage("Default".into()),
            continuous: s.cage(String::new()),
            tests: s.cage(vec![]),
            reveal: {
                let node: Node = s.cage(None);
                let scope = s.downgrade();
                s.owner().effect(move || {
                    if let Some(node) = node.get()
                        && let Some(scope) = scope.upgrade()
                    {
                        let _ = scope.action(glory::render::Action::ScrollIntoView(node));
                    }
                });
                node
            },
            status: s.cage("No tasks run yet".into()),
            running: s.cage(false),
            log: s.cage(vec![]),
            log_node: s.cage(None),
            page: s.cage(String::new()),
        }
    }

    fn profile_controls(
        self,
        icons: ProductIcons,
        send: impl Fn(Action) + Clone + 'static,
    ) -> impl Widget {
        let discover = send.clone();
        // Refresh only scans sources. Keep compilation explicit and separate
        // from both Refresh and the run buttons.
        view().class("test-buttons test-config").fill((
            sapid::button()
                .unstyled()
                .name("Discover Compiled Tests")
                .class("test-discover")
                .fill((
                    product::symbol(icons, "package", "▣"),
                    text()
                        .class("test-config-label")
                        .selectable(false)
                        .content("Build & List"),
                ))
                .on_press(move || discover(Action::Cmd("testing.discoverCompiled".into()))),
            sapid::button()
                .unstyled()
                .name("Choose Test Profile")
                .class("test-profile")
                .fill((
                    product::symbol(icons, "testing-update-profiles", "⚙"),
                    text()
                        .class("test-config-label")
                        .selectable(false)
                        .content(self.profile),
                    product::symbol(icons, "chevron-down", "⌄"),
                ))
                .on_press(move || send(Action::Cmd("testing.selectProfile".into()))),
        ))
    }

    fn continuous_controls(
        self,
        icons: ProductIcons,
        send: impl Fn(Action) + Clone + 'static,
    ) -> impl Widget {
        // Stopping the subscription and killing the current task are distinct.
        // Keep the two buttons mounted when the status or the icon theme changes.
        let button =
            |cmd: &'static str, name: &'static str, label: &'static str, fallback: &'static str| {
                let send = send.clone();
                let icon = product::tool_id("", cmd, false);
                sapid::button()
                    .unstyled()
                    .name(name)
                    .class("test-watch-command")
                    .fill((
                        product::symbol(icons, icon, fallback),
                        text()
                            .class("test-watch-label")
                            .selectable(false)
                            .content(label),
                    ))
                    .on_press(move || send(Action::Cmd(cmd.into())))
            };
        view().class("test-continuous").fill((
            view().class("test-buttons").fill((
                button(START, "Start Continuous Run", "Watch All", "◉"),
                button(STOP, "Stop Continuous Run", "Stop Watching", "○")
                    .enabled(self.continuous.map(|status| !status.is_empty())),
            )),
            text()
                .class(self.continuous.map(|status| {
                    if status.is_empty() {
                        "hidden"
                    } else {
                        "test-watch-summary"
                    }
                    .to_owned()
                }))
                .content(self.continuous),
        ))
    }

    pub(super) fn sidebar(self, bus: &Bus, icons: ProductIcons) -> impl Widget {
        let tool = toolbar(icons);
        let list = bus.clone();
        let profile = bus.clone();
        let watch = bus.clone();
        let run = bus.clone();
        let cov = bus.clone();
        let tests = view()
            .class(self.coverage.map(|p| {
                if p.visible {
                    "hidden".to_owned()
                } else {
                    "test-stack".to_owned()
                }
            }))
            .fill((
                view().class("sidehead").fill((
                    text().class("heading").content("Testing"),
                    tool(bus, "testing", "Show Test Results", "testing.results"),
                    tool(bus, "search", "Find a Test", "testsFilter"),
                    tool(bus, "refresh", "Refresh Tests", "testsRefresh"),
                    tool(bus, "stop", "Stop Running Task", "taskStop"),
                )),
                self.profile_controls(icons, move |a| profile.send(a)),
                run_controls(move |a| run.send(a)),
                coverage_ui::controls(self.coverage, move |a| cov.send(a)),
                self.continuous_controls(icons, move |a| watch.send(a)),
                text().class("test-summary").content(self.summary),
                view()
                    .class("test-list scroll")
                    .fill(each(self.tests).key(Clone::clone).seed(move |r| {
                        let bus = list.clone();
                        let reveal = r.revealed;
                        let widget = row(r, icons, move |a| bus.send(a));
                        if reveal {
                            widget.node_ref(self.reveal)
                        } else {
                            widget
                        }
                    })),
            ));
        let bus = bus.clone();
        view().class("test-pane").fill((
            tests,
            coverage_ui::panel(self.coverage, move |a| bus.send(a)),
        ))
    }
    pub(super) fn output(self, bus: &Bus, icons: ProductIcons) -> impl Widget {
        let tool = toolbar(icons);
        view().class("tasks-body").fill((
            view().class("job-head").fill((
                tool(bus, "debug", "Run Task", "taskRun"),
                tool(bus, "refresh", "Rerun Last Task", "taskRepeat"),
                view()
                    .class(
                        self.running
                            .map(|r| if *r { "job-stop" } else { "hidden" }.to_string()),
                    )
                    .fill(tool(bus, "stop", "Terminate Task", "taskStop")),
                text().class("job-status").content(self.status),
                text().class("job-page").content(self.page),
                tool(bus, "prev", "Previous Output", "taskPrev"),
                tool(bus, "next", "Next Output", "taskNext"),
                tool(bus, "down", "Follow Output", "taskLatest"),
                tool(bus, "clear", "Clear Output", "taskClear"),
            )),
            view().class("job-log scroll").node_ref(self.log_node).fill(
                each(self.log).key(Clone::clone).seed(|(_, style, line)| {
                    text().class(format!("job-line {style}")).content(line)
                }),
            ),
        ))
    }
}
