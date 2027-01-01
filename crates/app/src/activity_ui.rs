//! A badge is a passive overlay on a stable activity button. Neither its
//! lifetime nor the update rate of a running test changes the button's target.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub(crate) enum TestBadge {
    #[default]
    None,
    Running,
    Watching,
    Count(usize, &'static str),
}

#[derive(Clone, Copy)]
pub(crate) struct Activity {
    tabs: Cage<Vec<Tab>>,
    pub changes: Cage<usize>,
    pub debugging: Cage<bool>,
    pub tests: Cage<TestBadge>,
}

impl Activity {
    pub(super) fn new(s: &Scope, tabs: Cage<Vec<Tab>>) -> Self {
        Self {
            tabs,
            changes: s.cage(0),
            debugging: s.cage(false),
            tests: s.cage(TestBadge::None),
        }
    }
}

fn compact(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else if n.is_multiple_of(1000) {
        format!("{}K", n / 1000)
    } else {
        format!("{}K+", n / 1000)
    }
}

fn count(n: usize, label: &'static str) -> Vec<(usize, &'static str)> {
    if n == 0 { vec![] } else { vec![(n, label)] }
}

fn number((n, label): (usize, &'static str)) -> impl Widget {
    let label = if n == 1 {
        label.trim_end_matches('s')
    } else {
        label
    };
    view()
        .class("activity-badge")
        .name(format!("{n} {label}"))
        .fill(text().selectable(false).content(compact(n)))
}

pub(super) fn badge(state: Activity, icons: ProductIcons, cmd: &str) -> Option<Box<dyn Widget>> {
    match cmd {
        "explorer" => Some(Box::new(
            each(state.tabs.map(|tabs| {
                // A document shared between panes occurs once in the tab model.
                count(tabs.iter().filter(|tab| tab.dirty).count(), "unsaved files")
            }))
            .key(Clone::clone)
            .seed(number),
        )),
        "scm" => Some(Box::new(
            each(state.changes.map(|&n| count(n, "pending changes")))
                .key(Clone::clone)
                .seed(number),
        )),
        "debug" => Some(Box::new(
            each(
                state
                    .debugging
                    .map(|&active| count(usize::from(active), "active sessions")),
            )
            .key(Clone::clone)
            .seed(number),
        )),
        "testsView" => Some(Box::new(
            each(state.tests.map(move |test| match *test {
                TestBadge::None | TestBadge::Count(0, _) => vec![],
                TestBadge::Count(..) | TestBadge::Watching => vec![(*test, [0; 4])],
                TestBadge::Running => vec![(*test, icons.with(|s| s.badge))],
            }))
            .key(Clone::clone)
            .seed(move |(test, ink)| -> Box<dyn Widget> {
                match test {
                    TestBadge::Count(n, label) => Box::new(number((n, label))),
                    TestBadge::Running => Box::new(
                        view()
                            .class("activity-badge spinning")
                            .name("Tests are running")
                            .fill(crate::spinning_icon::spin(icons, "loading~spin", 13., ink)),
                    ),
                    TestBadge::Watching => Box::new(
                        view()
                            .class("activity-badge watching")
                            .name("Continuous Run is active")
                            .fill(product::picture(
                                icons,
                                "eye",
                                14.,
                                |style| style.badge,
                                || text().selectable(false).content("ON"),
                            )),
                    ),
                    TestBadge::None => unreachable!(),
                }
            }),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_badge_uses_integer_thousands_and_hides_zero() {
        assert!(count(0, "changes").is_empty());
        for (n, expected) in [
            (1, "1"),
            (999, "999"),
            (1_000, "1K"),
            (1_001, "1K+"),
            (2_999, "2K+"),
            (51_000, "51K"),
        ] {
            assert_eq!(compact(n), expected);
        }
    }
}
