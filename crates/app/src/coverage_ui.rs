//! Native coverage view in the Testing sidebar. Commands carry the generation
//! of the rendered tree so stale button events cannot select a different row.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CoverageRow {
    pub label: String,
    pub title: String,
    pub depth: usize,
    pub expanded: Option<bool>,
    pub open: String,
    pub toggle: String,
    pub percent: u8,
    pub tone: &'static str,
}
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct CoveragePanel {
    pub visible: bool,
    pub available: bool,
    pub inline: bool,
    pub toolbar: bool,
    pub filtered: bool,
    pub by_test: bool,
    pub by_target: bool,
    pub run: u64,
    pub close: Option<String>,
    pub heading: String,
    pub detail: String,
    pub filter: String,
    pub rows: Vec<CoverageRow>,
    pub previous: Option<String>,
    pub next: Option<String>,
}

fn command(
    send: impl Fn(Action) + 'static,
    name: &'static str,
    label: &'static str,
    cmd: &'static str,
) -> sapid::Button {
    sapid::button()
        .unstyled()
        .name(name)
        .label(label)
        .on_press(move || send(Action::Cmd(cmd.into())))
}
pub(super) fn controls(
    data: Cage<CoveragePanel>,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    view().class("test-buttons test-run-controls").fill((
        command(
            send.clone(),
            "Run All with Coverage",
            "Coverage",
            "testing.coverageAll",
        ),
        command(
            send.clone(),
            "Open Test Coverage",
            "View",
            "testing.openCoverage",
        )
        .enabled(data.map(|p| p.available)),
        command(
            send,
            "Show Coverage History",
            "History",
            "testing.coverage.history",
        )
        .enabled(data.map(|p| p.available)),
    ))
}
fn row(item: CoverageRow, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    let mut r = view().class("cv-row").fill(
        view()
            .class("cv-indent")
            .style(Style::new().width(Length::Px((5 + item.depth.min(8) * 9) as f64))),
    );
    if let Some(expanded) = item.expanded {
        let toggle = send.clone();
        r = r.fill(
            sapid::button()
                .unstyled()
                .class("cv-caret")
                .name(format!(
                    "{} {}",
                    if expanded { "Collapse" } else { "Expand" },
                    item.title
                ))
                .label(if expanded { "▾" } else { "▸" })
                .on_press(move || toggle(Action::Cmd(item.toggle.clone()))),
        );
    } else {
        r = r.fill(view().class("cv-caret"));
    }
    r.fill(
        sapid::button()
            .unstyled()
            .name(item.title)
            .class("cv-entry")
            .fill((
                text()
                    .class("cv-name")
                    .selectable(false)
                    .content(item.label),
                text()
                    .class("cv-percent")
                    .selectable(false)
                    .content(format!("{}%", item.percent)),
            ))
            .on_press(move || send(Action::Cmd(item.open.clone()))),
    )
    .fill(
        view().class("cv-meter").fill(
            view()
                .class(format!("cv-fill {}", item.tone))
                .style(Style::new().width(Length::Percent(item.percent.into()))),
        ),
    )
}
pub(super) fn panel(
    data: Cage<CoveragePanel>,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    view()
        .class(data.map(|p| {
            if p.visible {
                "test-stack".to_owned()
            } else {
                "hidden".to_owned()
            }
        }))
        .fill((
            view().class("sidehead").fill((
                text()
                    .class("heading")
                    .content(data.map(|p| format!("Test Coverage #{}", p.run))),
                command(send.clone(), "Back to Tests", "Tests", "testsView").class("cv-action"),
                each(data.map(|p| p.close.clone().into_iter().collect::<Vec<_>>()))
                    .key(Clone::clone)
                    .seed({
                        let send = send.clone();
                        move |cmd| {
                            let send = send.clone();
                            sapid::button()
                                .unstyled()
                                .name("Close Coverage View")
                                .label("×")
                                .class("cv-action")
                                .on_press(move || send(Action::Cmd(cmd.clone())))
                        }
                    }),
            )),
            view().class("test-buttons test-run-controls").fill((
                command(
                    send.clone(),
                    "Coverage History",
                    "History",
                    "testing.coverage.history",
                ),
                command(
                    send.clone(),
                    "Select Coverage Target",
                    "Targets",
                    "testing.coverage.targets",
                )
                .enabled(data.map(|p| p.by_target)),
                command(
                    send.clone(),
                    "Clear Test Coverage",
                    "Clear All",
                    "testing.coverage.clear",
                ),
            )),
            view().class("cv-summary").fill((
                text()
                    .class("cv-heading")
                    .content(data.map(|p| p.heading.clone())),
                text()
                    .class("cv-detail")
                    .content(data.map(|p| p.detail.clone())),
                text()
                    .class("cv-filter")
                    .content(data.map(|p| p.filter.clone())),
            )),
            view().class("test-buttons test-run-controls").fill((
                command(
                    send.clone(),
                    "Sort Coverage",
                    "Sort",
                    "testing.coverageViewChangeSorting",
                ),
                command(
                    send.clone(),
                    "Collapse Coverage Tree",
                    "Collapse",
                    "testing.coverageViewCollapseAll",
                ),
                command(
                    send.clone(),
                    "Filter Coverage to Test",
                    "Filter",
                    "testing.coverageFilterToTest",
                )
                .enabled(data.map(|p| p.by_test))
                .pressed(data.map(|p| p.filtered)),
            )),
            view()
                .class(data.map(|p| {
                    if p.toolbar {
                        "test-buttons test-run-controls".to_owned()
                    } else {
                        "hidden".to_owned()
                    }
                }))
                .fill((
                    command(
                        send.clone(),
                        "Previous Missed Line",
                        "↑ Missed",
                        "testing.coverage.goToPreviousMissedLine",
                    ),
                    command(
                        send.clone(),
                        "Next Missed Line",
                        "↓ Missed",
                        "testing.coverage.goToNextMissedLine",
                    ),
                    command(
                        send.clone(),
                        "Toggle Inline Coverage",
                        "Inline",
                        "testing.toggleInlineCoverage",
                    )
                    .pressed(data.map(|p| p.inline)),
                )),
            view()
                .class(data.map(|p| {
                    if p.previous.is_some() || p.next.is_some() {
                        "test-buttons test-run-controls".to_owned()
                    } else {
                        "hidden".to_owned()
                    }
                }))
                .fill(
                    each(data.map(|p| {
                        [
                            (p.previous.clone(), "Previous page"),
                            (p.next.clone(), "Next page"),
                        ]
                        .into_iter()
                        .filter_map(|(cmd, label)| cmd.map(|s| (s, label)))
                        .collect::<Vec<_>>()
                    }))
                    .key(Clone::clone)
                    .seed({
                        let send = send.clone();
                        move |(cmd, label)| {
                            let send = send.clone();
                            sapid::button()
                                .unstyled()
                                .name(label)
                                .label(label)
                                .on_press(move || send(Action::Cmd(cmd.clone())))
                        }
                    }),
                ),
            view().class("cv-tree scroll").fill(
                each(data.map(|p| p.rows.clone())).key(Clone::clone).seed({
                    let send = send.clone();
                    move |item| row(item, send.clone())
                }),
            ),
            view().class("test-buttons test-run-controls").fill((
                command(
                    send.clone(),
                    "Run All with Coverage Again",
                    "Run All",
                    "testing.coverageAll",
                ),
                command(
                    send,
                    "Collect Coverage by Test",
                    "By Test",
                    "testing.coveragePerTest",
                ),
            )),
        ))
}
