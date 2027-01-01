//! OSC 99 text is plain, untrusted terminal output. Only controller-issued
//! tokens and the original button numbers cross the action boundary.
use super::*;
use crate::terminal::osc99::{Priority, Shown};
use std::rc::Rc;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoticeOp {
    Button(usize),
    Close,
    Dismiss,
    Disable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Notice {
    pub token: u64,
    pub session: u64,
    pub source: String,
    pub shown: Shown,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Page {
    // New silent entries must not change the message being read. A new
    // ordinary notification can reopen a minimized card.
    latest: Option<u64>,
    selected: Option<u64>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Area {
    fn style(self) -> Style {
        Style::new()
            .position(Position::Absolute)
            .left(Length::Px(self.x as f64))
            .top(Length::Px(self.y as f64))
            .width(Length::Px(self.w as f64))
            .height(Length::Px(self.h as f64))
    }

    fn contains(self, (x, y): (f64, f64)) -> bool {
        (self.x as f64..(self.x + self.w) as f64).contains(&x)
            && (self.y as f64..(self.y + self.h) as f64).contains(&y)
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Card {
    area: Area,
    minimized: bool,
    token: u64,
    latest: Option<u64>,
    previous: u64,
    next: u64,
    number: usize,
    total: usize,
    warning: bool,
    level: &'static str,
    source: String,
    message: String,
    buttons: Vec<(usize, String)>,
    actions_height: usize,
}

impl Card {
    fn project(rows: &[Notice], page: Page, (width, height): (usize, usize)) -> Option<Self> {
        let total = rows.len();
        if total == 0 || width < 120 || height < 90 {
            return None;
        }
        let latest = rows
            .iter()
            .rposition(|r| r.shown.priority != Some(Priority::Silent));
        let latest_token = latest.map(|i| rows[i].token);
        let selected = if page.latest != latest_token {
            latest
        } else if let Some(token) = page.selected {
            rows.iter().position(|r| r.token == token).or(latest)
        } else {
            None
        };
        let index = selected.or(latest).unwrap_or(total - 1);
        let item = &rows[index];
        let shown = &item.shown;
        let minimized = selected.is_none();
        let w = (width - 24).min(if minimized { 190 } else { 392 });
        let mut buttons = Vec::new();
        let mut actions_height = 0;
        let tall = w < 284;
        let available = height - 46;
        let h = if minimized {
            28
        } else {
            // Empty labels still occupy their OSC reply index.
            buttons.extend(
                shown
                    .buttons
                    .iter()
                    .take(8)
                    .enumerate()
                    .filter(|(_, label)| !label.trim().is_empty())
                    .map(|(i, name)| (i + 1, name.clone())),
            );
            let header_footer = if tall { 98 } else { 76 };
            let cols = (w.saturating_sub(38) / 8).max(1);
            let lines = shown
                .message
                .lines()
                .map(|s| s.width().div_ceil(cols).max(1))
                .sum::<usize>()
                .clamp(1, 6);
            let body = 36 + lines * 19;
            let preferred = buttons.len().min(4) * 32;
            let h = (header_footer + body + preferred).min(310).min(available);
            actions_height = preferred.min(h.saturating_sub(header_footer + 55));
            h
        };
        let level = match (shown.warning, shown.priority) {
            (true, Some(Priority::Urgent)) => "Warning · Urgent",
            (true, Some(Priority::Silent)) => "Warning · Silent",
            (true, _) => "Warning",
            (_, Some(Priority::Urgent)) => "Info · Urgent",
            (_, Some(Priority::Silent)) => "Info · Silent",
            _ => "Info",
        };
        Some(Self {
            area: Area {
                x: width - 12 - w,
                y: height - 38 - h,
                w,
                h,
            },
            minimized,
            token: item.token,
            latest: latest_token,
            previous: rows[(index + total - 1) % total].token,
            next: rows[(index + 1) % total].token,
            number: index + 1,
            total,
            warning: shown.warning,
            level,
            source: if minimized {
                String::new()
            } else {
                item.source.clone()
            },
            message: if minimized {
                String::new()
            } else {
                shown.message.clone()
            },
            buttons,
            actions_height,
        })
    }
}

type Cards = Bond<Vec<Rc<Card>>>;

#[derive(Clone, Copy)]
pub(crate) struct NoticeUi {
    pub rows: Cage<Vec<Notice>>,
    viewport: Cage<(usize, usize)>,
    page: Cage<Page>,
    current: Cage<Option<Cards>>,
}

impl NoticeUi {
    pub(crate) fn new(s: &Scope) -> Self {
        Self {
            rows: s.cage(Vec::new()),
            viewport: s.cage((0, 0)),
            page: s.cage(Page::default()),
            current: s.cage(None),
        }
    }

    fn showing(self, test: impl FnOnce(&Card) -> bool) -> bool {
        self.current.get_untracked().is_some_and(|cards| {
            cards
                .try_with_untracked(|v| v.first().is_some_and(|c| test(c)))
                .unwrap_or(false)
        })
    }

    pub(crate) fn contains(self, point: (f64, f64)) -> bool {
        self.showing(|c| c.area.contains(point))
    }

    pub(crate) fn widget(self, ui: Ui, bus: &Bus) -> impl Widget {
        let bus = bus.clone();
        self.panel(ui, move |action| bus.send(action))
    }

    fn panel(self, ui: Ui, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let cards = self.rows.map(move |rows| {
            if rows.is_empty()
                || !ui.palette.with(String::is_empty)
                || ui.processes.visible()
                || ui.gutter.with(Option::is_some)
                || ui.tools.menu.with(Option::is_some)
                || ui.term_suggest.with(Option::is_some)
                || ui.scm.history_menu.get().is_some()
            {
                return Vec::new();
            }
            Card::project(rows, self.page.get(), self.viewport.get())
                .map(Rc::new)
                .into_iter()
                .collect()
        });
        self.current.revise(|c| *c = Some(cards));
        // The measuring layer is a sibling, never an input-catching backdrop.
        glory::ui::fragment((
            view().class("tn-measure").on(resize, move |event| {
                if let Event::Resize { size, .. } = event {
                    set(self.viewport, (size.width as usize, size.height as usize));
                }
            }),
            each(cards)
                .key(Clone::clone)
                .seed(move |card| self.card(card, send.clone())),
        ))
    }

    fn card(self, card: Rc<Card>, send: impl Fn(Action) + Clone + 'static) -> Box<dyn Widget> {
        let token = card.token;
        let latest = card.latest;
        let select_notice = move |selected| {
            move || {
                if self.showing(|current| current.token == token && current.latest == latest) {
                    set(self.page, Page { latest, selected });
                }
            }
        };
        if card.minimized {
            return Box::new(
                sapid::button()
                    .unstyled()
                    .class("tn-badge")
                    .style(card.area.style())
                    .name("Show Terminal Notifications")
                    .label(format!("Terminal notifications · {}", card.total))
                    .on_press(select_notice(Some(token))),
            );
        }
        let reply = move |op| {
            let send = send.clone();
            move || {
                if self.showing(|current| !current.minimized && current.token == token) {
                    send(Action::TerminalNotice(token, op));
                }
            }
        };
        let mut header = view()
            .class(if card.area.w < 220 {
                "tn-header tight"
            } else {
                "tn-header"
            })
            .fill(text().class("tn-level").content(card.level));
        if card.total > 1 {
            header = header.fill((
                sapid::button()
                    .unstyled()
                    .class("tn-icon")
                    .name("Previous Notification")
                    .label("‹")
                    .on_press(select_notice(Some(card.previous))),
                text()
                    .class("tn-count")
                    .content(format!("{}/{}", card.number, card.total)),
                sapid::button()
                    .unstyled()
                    .class("tn-icon")
                    .name("Next Notification")
                    .label("›")
                    .on_press(select_notice(Some(card.next))),
            ));
        }
        header = header.fill((
            sapid::button()
                .unstyled()
                .class("tn-icon")
                .name("Minimize Notifications")
                .label("−")
                .on_press(select_notice(None)),
            sapid::button()
                .unstyled()
                .class("tn-icon")
                .name("Close Notification")
                .label("×")
                .on_press(reply(NoticeOp::Close)),
        ));
        let content = view().class("tn-copy").fill((
            text().class("tn-source").content(card.source.clone()),
            text().class("tn-message").content(card.message.clone()),
        ));
        let mut actions = view().class("tn-action-list");
        for (index, label) in &card.buttons {
            actions = actions.fill(
                sapid::button()
                    .unstyled()
                    .class("tn-action")
                    .name(label.clone())
                    .fill(text().class("tn-action-text").content(label.clone()))
                    .on_press(reply(NoticeOp::Button(*index))),
            );
        }
        let narrow = card.area.w < 284;
        let minimum = if narrow { 153 } else { 131 };
        let small = card.area.h < minimum || !card.buttons.is_empty() && card.actions_height < 32;
        let footer = view()
            .class(if narrow {
                "tn-footer stacked"
            } else {
                "tn-footer"
            })
            .fill((
                sapid::button()
                    .unstyled()
                    .class("tn-dismiss")
                    .name("Dismiss")
                    .label("Dismiss")
                    .on_press(reply(NoticeOp::Dismiss)),
                sapid::button()
                    .unstyled()
                    .class("tn-disable")
                    .name("Disable Terminal Notifications")
                    .label(if card.area.w < 144 {
                        "Disable"
                    } else if card.area.w < 202 {
                        "Disable notifications"
                    } else {
                        "Disable Terminal Notifications"
                    })
                    .on_press(reply(NoticeOp::Disable)),
            ));
        let panel = view()
            .class(if card.warning {
                "tn-card warning"
            } else {
                "tn-card"
            })
            .style(card.area.style())
            .name(format!("{} from {}", card.level, card.source));
        if small {
            // Even a very short workbench can scroll through every action.
            return Box::new(
                panel.fill(
                    view().class("tn-short scroll").fill(
                        view()
                            .class("tn-stack")
                            .fill((header, content, actions, footer)),
                    ),
                ),
            );
        }
        let body = view().class("tn-body scroll").fill(content);
        let mut panel = panel.fill((header, body));
        if !card.buttons.is_empty() {
            panel = panel.fill(
                view()
                    .class("tn-actions scroll")
                    .style(Style::new().height(Length::Px(card.actions_height as f64)))
                    .fill(actions),
            );
        }
        Box::new(panel.fill(footer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::apace::shell::WindowApp;
    use glory::render::{Query, QueryValue, Rect};

    fn notice(token: u64, priority: Priority) -> Notice {
        Notice {
            session: 4,
            token,
            source: "Terminal 2 · bash".into(),
            shown: Shown {
                key: 22,
                id: Some("job".into()),
                warning: priority == Priority::Urgent,
                priority: Some(priority),
                message: "Build finished".into(),
                buttons: vec![format!("Inspect {token}"), String::new(), "Later".into()],
                auto_close_ms: None,
            },
        }
    }

    fn find(app: &glory::App, name_or_class: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut pending = tree.roots().to_vec();
        while let Some(id) = pending.pop() {
            let node = tree.node(id).unwrap();
            let d = node.descriptor.view();
            if d.name.as_deref() == Some(name_or_class)
                || d.classes.iter().any(|c| c == name_or_class)
            {
                return Some(id);
            }
            pending.extend_from_slice(&node.children);
        }
        None
    }

    fn bounds(app: &glory::App, label: &str) -> Rect {
        let id = find(app, label).unwrap_or_else(|| panic!("missing notification element {label}"));
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(id), move |reply| {
                if let Ok(QueryValue::Bounds(r)) = reply {
                    tx.send(r).unwrap();
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    }

    #[test]
    fn silent_entries_do_not_interrupt_and_controls_use_their_displayed_token() {
        let app = glory::App::memory();
        let ui = Ui::new(app.scope());
        let n = ui.notices;
        let sent = app.scope().cage(Vec::new());
        set(n.viewport, (510, 420));
        app.mount(n.panel(ui, move |a| {
            if let Action::TerminalNotice(token, op) = a {
                sent.revise(|actions| actions.push((token, op)));
            }
        }))
        .unwrap();
        let settle = || {
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        };
        let click = |name: &str| {
            app.dispatch(
                find(&app, name).unwrap_or_else(|| panic!("missing {name}")),
                Event::Activate,
            )
            .unwrap();
            settle();
        };
        let quiet = notice(7, Priority::Silent);
        let urgent = notice(8, Priority::Urgent);
        set(n.rows, vec![quiet.clone()]);
        settle();
        assert!(find(&app, "Inspect 7").is_none());
        assert!(n.contains((486., 374.)) && !n.contains((300., 300.)));
        click("Show Terminal Notifications");
        assert!(find(&app, "Inspect 7").is_some());
        click("Minimize Notifications");
        set(n.rows, vec![quiet.clone(), urgent.clone()]);
        settle();
        assert!(find(&app, "Inspect 8").is_some());
        set(n.rows, vec![quiet, urgent, notice(9, Priority::Silent)]);
        settle();
        assert!(find(&app, "Inspect 8").is_some());
        assert!(find(&app, "Inspect 9").is_none());
        click("Next Notification");
        click("Inspect 9");
        click("Previous Notification");
        click("Later");
        click("Dismiss");
        click("Disable Terminal Notifications");
        click("Close Notification");
        assert_eq!(
            sent.get_untracked(),
            [
                (9, NoticeOp::Button(1)),
                (8, NoticeOp::Button(3)),
                (8, NoticeOp::Dismiss),
                (8, NoticeOp::Disable),
                (8, NoticeOp::Close),
            ]
        );
        set(n.rows, vec![notice(10, Priority::Default)]);
        settle();
        assert!(find(&app, "Inspect 8").is_none());
        click("Inspect 10");
        assert_eq!(
            sent.get_untracked().last(),
            Some(&(10, NoticeOp::Button(1)))
        );
        for mode in ["review", "commands"] {
            set(ui.palette, mode.to_owned());
            settle();
            assert!(find(&app, "tn-card").is_none());
            assert!(!n.contains((486., 374.)));
        }
        set(ui.palette, String::new());
        settle();
        assert!(n.contains((486., 374.)));
        set(n.rows, vec![]);
        settle();
        assert!(!n.contains((486., 374.)));
    }

    #[test]
    fn narrow_window_bounds_match_hit_region_and_eighth_button_is_available() {
        let win = WindowApp::new();
        win.renderer().set_viewport(296, 366, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let ui = Ui::new(app.scope());
        let n = ui.notices;
        let sent = app.scope().cage(None);
        let mut warning = notice(41, Priority::Urgent);
        warning.shown.message = "x终端".repeat(500);
        warning.shown.buttons = (1..=8).map(|i| format!("Choice {i}")).collect();
        set(n.rows, vec![warning]);
        win.mount(view().class("workbench").fill(n.panel(ui, move |a| {
            if let Action::TerminalNotice(token, op) = a {
                set(sent, Some((token, op)));
            }
        })))
        .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let card = bounds(app, "tn-card");
        assert_eq!(card.width, 272.);
        assert_eq!(card.x + card.width, 284.);
        assert_eq!(card.y + card.height, 328.);
        assert!(n.contains((card.x, card.y)));
        assert!(!n.contains((card.x - 1., card.y + 10.)));
        assert!(!n.contains((card.x + card.width, card.y)));
        assert!(!n.contains((card.x, card.y + card.height)));
        for region in [
            "tn-header",
            "tn-body",
            "tn-actions",
            "Dismiss",
            "Disable Terminal Notifications",
        ] {
            let r = bounds(app, region);
            assert!(
                r.x >= card.x && r.x + r.width <= card.x + card.width + 1.,
                "{region}: {r:?}"
            );
            assert!(
                r.height >= 18. && r.y >= card.y && r.y + r.height <= card.y + card.height + 1.,
                "{region}: {r:?}"
            );
            assert!(n.contains((r.x + r.width * 0.5, r.y + r.height * 0.5)));
        }
        assert!(bounds(app, "tn-action-list").height > bounds(app, "tn-actions").height);
        app.dispatch(find(app, "Choice 8").unwrap(), Event::Activate)
            .unwrap();
        assert_eq!(sent.get_untracked(), Some((41, NoticeOp::Button(8))));
        win.renderer().set_viewport(730, 480, 1.).unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let wide = bounds(app, "tn-card");
        assert_eq!(wide.width, 392.);
        assert!(n.contains((wide.x + 2., wide.y + 10.)));
        assert!(!n.contains((card.x + 2., card.y + 10.)));
    }
}
