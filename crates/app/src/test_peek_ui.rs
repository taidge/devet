//! Test failure details attached to the active source viewport.
use super::peek_zone_ui::{Frame, clip};
use super::*;
use crate::viewport::{LINE, rows};
use devet_testing::results_view::Line;
use glory::render::{Rect, Role};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HistoryRow {
    pub label: String,
    pub detail: String,
    pub selected: bool,
    pub op: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Peek {
    pub token: u64,
    pub title: String,
    pub detail: String,
    pub lines: Vec<Line>,
    pub bounds: Rect,
    pub offset: f64,
    pub full_height: f64,
    pub multiple: bool,
    pub history: Option<Vec<HistoryRow>>,
    pub messages: bool,
    pub previous_page: bool,
    pub next_page: bool,
}

#[derive(Clone, Copy)]
pub struct TestPeekUi {
    pub data: Cage<Option<Peek>>,
    selected: Node,
}

fn geometry(p: &Peek) -> Frame {
    Frame {
        bounds: p.bounds,
        offset: p.offset,
        full_height: p.full_height,
    }
}

const MAX_ROWS: usize = 34;
const CHROME: usize = 6; // 2px title accent + 4px bottom grip

fn wrapped(s: &str, columns: usize) -> usize {
    s.split('\n')
        .take(MAX_ROWS * 2)
        .map(|line| {
            let tabs = line.bytes().filter(|&b| b == b'\t').count();
            (line.width() + 3 * tabs).div_ceil(columns).max(1)
        })
        .sum()
}

/// Estimate the whole view zone, never just the portion that happens to be
/// visible. A remembered drag size is independent of the current failure.
pub(crate) fn required_rows(width: f64, height: f64, p: &Peek, requested: Option<usize>) -> usize {
    if !width.is_finite() || !height.is_finite() || width < 120. {
        return 0;
    }
    let available = rows(height);
    if let Some(manual) = requested {
        let limit = available.saturating_mul(4) / 5;
        return if limit < 3 {
            0
        } else {
            manual.clamp(6, MAX_ROWS).min(limit)
        };
    }
    let limit = (available / 2).min(MAX_ROWS);
    if limit < 3 {
        return 0;
    }
    let layout = Layout::for_size(p, width, limit as f64 * LINE);
    let history_width = if layout.history && !layout.stacked {
        (width * 0.36).min(340.)
    } else {
        0.
    };
    let columns = (((width - history_width - 36.) / 8.) as usize).max(1);
    let mut body = 8;
    if layout.compact {
        body += 5 + 18 * (wrapped(&p.title, columns) + wrapped(&p.detail, columns));
    }
    for line in &p.lines {
        body += 19 * wrapped(&line.text, columns) + if line.style == "message" { 6 } else { 0 };
        if body >= limit * LINE as usize {
            return limit;
        }
    }
    if let Some(history) = &p.history {
        let height: usize = history
            .iter()
            .take(MAX_ROWS)
            .map(|row| if row.detail.is_empty() { 26 } else { 36 })
            .sum();
        body = if layout.stacked {
            // The history pane takes 46% below the message.
            (body * 100).div_ceil(54).max((height * 100).div_ceil(46))
        } else {
            body.max(height)
        };
    }
    (layout.header_height() + body + CHROME)
        .div_ceil(LINE as usize)
        .clamp(3, limit)
}

type Tool = (&'static str, &'static str, &'static str);
const TOOLS: [Tool; 7] = [
    ("prev", "Previous Failure", "↑"),
    ("next", "Next Failure", "↓"),
    ("run", "Rerun Test", "↻"),
    ("debug", "Debug Test", "▷"),
    ("results", "Show Test Results", "▤"),
    ("history", "Toggle Test Peek History", "☷"),
    ("close", "Close Test Peek", "×"),
];

#[derive(Clone, PartialEq, Eq, Hash)]
struct Layout {
    token: u64,
    tools: Vec<Tool>,
    columns: usize,
    compact: bool,
    history: bool,
    stacked: bool,
    flow: bool,
}

impl Layout {
    fn for_peek(p: &Peek) -> Self {
        Self::for_size(p, p.bounds.width, p.full_height)
    }

    fn for_size(p: &Peek, width: f64, height: f64) -> Self {
        let mut tools = Vec::with_capacity(11);
        if p.multiple {
            tools.extend_from_slice(&TOOLS[..2]);
        }
        if p.messages {
            tools.extend([
                ("prevMessage", "Previous Test Message", "‹"),
                ("nextMessage", "Next Test Message", "›"),
            ]);
        }
        if p.previous_page {
            tools.push(("prevPage", "Previous Test Message Page", "⇞"));
        }
        if p.next_page {
            tools.push(("nextPage", "Next Test Message Page", "⇟"));
        }
        tools.extend_from_slice(&TOOLS[2..]);
        let history = p.history.is_some();
        let stacked = history && width < 500.;
        let compact = width < 136. + 26. * tools.len() as f64 || height < 4. * LINE;
        // A compact row uses 20px buttons and 1px gaps. Reserve the panel
        // borders, padding and, on short surfaces, a vertical scrollbar.
        let columns = if compact {
            (((width - 21.) / 21.) as usize).clamp(1, tools.len())
        } else {
            tools.len()
        };
        let mut layout = Self {
            token: p.token,
            tools,
            columns,
            compact,
            history,
            stacked,
            flow: false,
        };
        let minimum = layout.header_height() + CHROME + if stacked { 74 } else { 30 };
        layout.flow = height < minimum as f64;
        layout
    }

    fn header_height(&self) -> usize {
        if self.compact {
            28 + 23 * (self.tools.len().div_ceil(self.columns) - 1)
        } else {
            46
        }
    }
}

fn history_entry(
    row: HistoryRow,
    token: u64,
    reveal: Option<Node>,
    send: impl Fn(Action) + 'static,
) -> impl Widget {
    let mut outer = view().class("tp-history-entry");
    if row.selected
        && let Some(node) = reveal
    {
        outer = outer.node_ref(node);
    }
    let command = format!("testing.peek.{}:{token}", row.op);
    let mut button = sapid::button()
        .unstyled()
        .class(if row.selected {
            "tp-item active"
        } else {
            "tp-item"
        })
        .name(row.label.clone())
        .pressed(row.selected)
        .enabled(!row.op.is_empty())
        .on_press(move || send(Action::Cmd(command.clone())));
    let label = text()
        .class("tp-item-title")
        .selectable(false)
        .content(row.label);
    button = if row.detail.is_empty() {
        button.fill(label)
    } else {
        button.fill((
            label,
            text()
                .class("tp-item-detail")
                .selectable(false)
                .content(row.detail),
        ))
    };
    outer.fill(button)
}

impl TestPeekUi {
    pub fn new(s: &Scope) -> Self {
        let selected: Node = s.cage(None);
        let scope = s.downgrade();
        s.owner().effect(move || {
            if let Some(node) = selected.get()
                && let Some(scope) = scope.upgrade()
            {
                let _ = scope.action(glory::render::Action::ScrollIntoView(node));
            }
        });
        Self {
            data: s.cage(None),
            selected,
        }
    }

    pub fn widget(self, bus: &Bus) -> impl Widget + use<> {
        let bus = bus.clone();
        self.body(move |action| bus.send(action))
    }

    fn body(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let data = self.data;
        // Bind the token to the actual buttons. Scrolling the editor only
        // moves the surface; a different failure gets fresh buttons and scroll.
        each(data.map(|item| item.iter().map(Layout::for_peek).collect::<Vec<_>>()))
            .key(Clone::clone)
            .seed(move |layout| {
                let token = layout.token;
                let mut tools = view().class("tp-tools");
                for chunk in layout.tools.chunks(layout.columns) {
                    let mut strip = view().class("tp-tool-row");
                    for &(op, label, icon) in chunk {
                        let send = send.clone();
                        let mut button = sapid::button()
                            .unstyled()
                            .name(label)
                            .class(if op == "history" && layout.history {
                                "tp-tool active"
                            } else {
                                "tp-tool"
                            })
                            .fill(text().selectable(false).content(icon))
                            .on_press(move || {
                                send(Action::Cmd(format!("testing.peek.{op}:{token}")))
                            });
                        if op == "history" {
                            button = button.pressed(layout.history);
                        }
                        strip = strip.fill(button);
                    }
                    tools = tools.fill(strip);
                }
                let labels = view().class("tp-labels").fill((
                    text().class("tp-title").content(
                        data.map(|p| p.as_ref().map(|p| p.title.clone()).unwrap_or_default()),
                    ),
                    text().class("tp-detail").content(
                        data.map(|p| p.as_ref().map(|p| p.detail.clone()).unwrap_or_default()),
                    ),
                ));
                let mut header = view().class("tp-header");
                let mut body = view()
                    .class("tp-body scroll")
                    .role(Role::Group)
                    .name("Test failure details");
                // Move labels into the scrolling text when the toolbar needs
                // the full width. Very short surfaces scroll as one document.
                if layout.compact {
                    body = body.fill(labels);
                } else {
                    header = header.fill(labels);
                }
                let lines = each(data.map(|p| {
                    p.iter()
                        .flat_map(|p| p.lines.iter().cloned())
                        .enumerate()
                        .collect::<Vec<_>>()
                }))
                .key(Clone::clone)
                .seed(|(_, line)| {
                    text()
                        .selectable(true)
                        .class(format!("tp-line {}", line.style))
                        .content(line.text)
                });
                let mut panes = view().class("tp-panes").fill(body.fill(lines));
                if layout.history {
                    let send = send.clone();
                    let reveal = (!layout.flow).then_some(self.selected);
                    let rows = each(data.map(|p| {
                        p.as_ref()
                            .and_then(|p| p.history.as_ref())
                            .into_iter()
                            .flatten()
                            .cloned()
                            .enumerate()
                            .collect::<Vec<_>>()
                    }))
                    .key(Clone::clone)
                    .seed(move |(_, row)| history_entry(row, token, reveal, send.clone()));
                    panes = panes.fill(
                        view()
                            .class("tp-history scroll")
                            .role(Role::Group)
                            .name("Test peek history")
                            .fill(rows),
                    );
                }
                let mut class = String::from("test-peek");
                if layout.compact {
                    class.push_str(" compact");
                }
                if layout.stacked {
                    class.push_str(" tp-stacked");
                }
                if layout.flow {
                    class.push_str(" tp-flow");
                }
                let content = view()
                    .class(class)
                    .style(
                        data.map(|p| p.as_ref().map(geometry).unwrap_or_default().content_style()),
                    )
                    .fill((
                        view()
                            .class("tp-content")
                            .role(Role::Group)
                            .name("Test peek content")
                            .fill((header.fill(tools), panes)),
                        view()
                            .class("tp-grip")
                            .role(Role::Group)
                            .name("Resize Test Peek"),
                    ));
                clip("Test failure peek", data, geometry, content)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, NodeId, Query, QueryValue};

    fn size(data: &mut Peek, width: f64, height: f64) {
        data.full_height = required_rows(width, height, data, None) as f64 * LINE;
        data.bounds = Rect {
            x: 0.,
            y: 32.,
            width,
            height: data.full_height,
        };
        data.offset = 0.;
    }

    fn sample(width: f64, height: f64) -> Peek {
        let mut data = Peek {
            token: 81,
            title: "assertion failed: ".repeat(6),
            detail: "src/lib.rs · tests::compares_the_expected_with_actual".into(),
            lines: [
                ("failed", "Panic at src/lib.rs:22:8"),
                ("left", "Left: 32"),
                ("right", "Right: 41"),
                ("", "repeated diagnostic"),
                ("", "repeated diagnostic"),
            ]
            .into_iter()
            .map(|(style, text)| Line {
                text: text.into(),
                style,
            })
            .collect(),
            bounds: Rect::default(),
            offset: 0.,
            full_height: 0.,
            multiple: true,
            history: None,
            messages: false,
            previous_page: false,
            next_page: false,
        };
        size(&mut data, width, height);
        data
    }

    fn history_sample(width: f64, height: f64) -> Peek {
        let mut data = sample(width, height);
        data.messages = true;
        data.previous_page = true;
        data.next_page = true;
        data.lines.extend((0..40).map(|n| Line {
            text: format!("Stack entry {n}"),
            style: "",
        }));
        data.history = Some(
            (0..24)
                .map(|i| match i {
                    0 => HistoryRow {
                        label: "Newer Test Messages".into(),
                        detail: String::new(),
                        selected: false,
                        op: "list.0".into(),
                    },
                    23 => HistoryRow {
                        label: "Older Test Messages".into(),
                        detail: String::new(),
                        selected: false,
                        op: "list.2".into(),
                    },
                    _ => HistoryRow {
                        label: format!("Run #{i} · checks_results"),
                        detail: "src/lib.rs:22 · 断言失败".into(),
                        selected: i == 15,
                        op: format!("pick.{i}.4"),
                    },
                })
                .collect(),
        );
        size(&mut data, width, height);
        data
    }

    fn find(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut nodes = tree.roots().to_vec();
        while let Some(id) = nodes.pop() {
            let node = tree.node(id).ok()?;
            if node.descriptor.view().name.as_deref() == Some(name) {
                return Some(id);
            }
            nodes.extend_from_slice(&node.children);
        }
        None
    }

    #[test]
    fn sizing_accounts_for_content_history_manual_limits_and_small_viewports() {
        let mut p = sample(900., 640.);
        let regular = required_rows(900., 640., &p, None);
        assert!(regular > 3 && regular < rows(640.) / 2);
        assert!(required_rows(180., 640., &p, None) > regular);
        p.lines[0].text = "失败详情".repeat(90);
        assert!(required_rows(900., 640., &p, None) > regular);
        let mut history = history_sample(900., 640.);
        history.lines.truncate(1);
        assert_eq!(required_rows(900., 640., &history, None), rows(640.) / 2);
        assert_eq!(required_rows(900., 2000., &history, None), 34);
        assert_eq!(required_rows(900., 640., &history, Some(1)), 6);
        assert_eq!(required_rows(900., 640., &history, Some(17)), 17);
        assert_eq!(
            required_rows(900., 640., &history, Some(34)),
            rows(640.) * 4 / 5
        );
        assert_eq!(required_rows(900., 2000., &p, Some(usize::MAX)), 34);
        for size in [None, Some(18)] {
            assert_eq!(required_rows(119., 640., &p, size), 0);
            assert_eq!(required_rows(f64::NAN, 640., &p, size), 0);
            assert_eq!(required_rows(120., f64::INFINITY, &p, size), 0);
            assert_eq!(required_rows(120., 90., &p, size), 0);
        }
        assert_eq!(required_rows(120., 152., &p, None), 3);
    }

    #[test]
    fn moving_preserves_nodes_but_replacing_or_closing_expires_their_commands() {
        let app = glory::App::memory();
        let mut data = sample(640., 480.);
        let peek = TestPeekUi::new(app.scope());
        set(peek.data, Some(data.clone()));
        let commands = app.scope().cage(Vec::<String>::new());
        app.mount(view().fill(peek.body(move |action| {
            let Action::Cmd(cmd) = action else {
                panic!("unexpected action")
            };
            commands.revise(|items| items.push(cmd));
        })))
        .unwrap();
        let press_control = |id| app.dispatch(id, Event::Activate).unwrap();
        let tools = TOOLS.map(|(_, label, _)| find(&app, label).unwrap());
        for id in tools {
            assert!(press_control(id));
        }
        assert_eq!(
            commands.get_untracked(),
            TOOLS.map(|(op, _, _)| format!("testing.peek.{op}:81"))
        );
        data.bounds.y += 24.;
        set(peek.data, Some(data.clone()));
        app.flush().unwrap();
        assert_eq!(find(&app, "Rerun Test"), Some(tools[2]));
        data.token = 82;
        set(peek.data, Some(data.clone()));
        app.flush().unwrap();
        assert!(tools.iter().all(|&id| !press_control(id)));
        let rerun = find(&app, "Rerun Test").unwrap();
        assert!(press_control(rerun));
        assert_eq!(
            commands.get_untracked().last().unwrap(),
            "testing.peek.run:82"
        );
        data.multiple = false;
        set(peek.data, Some(data));
        app.flush().unwrap();
        assert!(find(&app, "Previous Failure").is_none());
        assert!(find(&app, "Next Failure").is_none());
        let close = find(&app, "Close Test Peek").unwrap();
        set(peek.data, None);
        app.flush().unwrap();
        assert!(!press_control(close));
        assert!(find(&app, "Test failure peek").is_none());
    }

    #[test]
    fn messages_pages_and_history_use_the_original_operations_and_token() {
        let app = glory::App::memory();
        let peek = TestPeekUi::new(app.scope());
        let mut data = history_sample(390., 480.);
        set(peek.data, Some(data.clone()));
        let commands = app.scope().cage(Vec::<String>::new());
        app.mount(view().fill(peek.body(move |action| {
            let Action::Cmd(cmd) = action else {
                panic!("unexpected action")
            };
            commands.revise(|items| items.push(cmd));
        })))
        .unwrap();
        let press_control = |id| app.dispatch(id, Event::Activate).unwrap();
        let actions = [
            ("Toggle Test Peek History", "history"),
            ("Previous Test Message", "prevMessage"),
            ("Next Test Message", "nextMessage"),
            ("Previous Test Message Page", "prevPage"),
            ("Next Test Message Page", "nextPage"),
            ("Older Test Messages", "list.2"),
            ("Newer Test Messages", "list.0"),
            ("Run #15 · checks_results", "pick.15.4"),
        ];
        let ids = actions.map(|(name, _)| find(&app, name).unwrap());
        for id in ids {
            assert!(press_control(id));
        }
        assert_eq!(
            commands.get_untracked(),
            actions.map(|(_, op)| format!("testing.peek.{op}:81"))
        );
        for id in [ids[0], ids[7]] {
            assert!(
                app.tree()
                    .node(id)
                    .unwrap()
                    .descriptor
                    .view()
                    .classes
                    .iter()
                    .any(|c| c == "active")
            );
        }
        data.bounds.y += 12.;
        set(peek.data, Some(data.clone()));
        app.flush().unwrap();
        assert_eq!(find(&app, actions[7].0), Some(ids[7]));

        data.token += 1;
        set(peek.data, Some(data.clone()));
        app.flush().unwrap();
        assert!(ids.iter().all(|&id| !press_control(id)));
        assert!(press_control(find(&app, actions[7].0).unwrap()));
        assert_eq!(
            commands.get_untracked().last().unwrap(),
            "testing.peek.pick.15.4:82"
        );
        data.history = None;
        data.messages = false;
        data.previous_page = false;
        set(peek.data, Some(data));
        app.flush().unwrap();
        for name in [
            "Test peek history",
            actions[1].0,
            actions[2].0,
            actions[3].0,
            actions[7].0,
        ] {
            assert!(find(&app, name).is_none());
        }
        assert!(find(&app, actions[4].0).is_some());
        assert!(find(&app, "Next Failure").is_some());
    }

    #[test]
    fn scroll_clips_the_peek_and_its_grip_without_reflowing_the_message() {
        use glory::apace::{Raster, shell::WindowApp};

        let win = WindowApp::new();
        win.renderer().set_viewport(640, 440, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/test_peek.css"),
            "\n.code { background:#145291; } .test-peek { background:#172134; }",
            "\n.tp-grip { background:#eb852a; }",
        ));
        let app = win.app();
        let ui = TestPeekUi::new(app.scope());
        win.mount(
            view()
                .class("workbench")
                .fill(view().class("code").fill(ui.widget(&Bus::for_ui_tests()))),
        )
        .unwrap();
        let paint = || {
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let mut raster = Raster::new();
            raster.draw(win.renderer()).unwrap();
            raster.pixels().to_vec()
        };
        let empty = paint();
        let mut card = sample(600., 440.);
        set(ui.data, Some(card.clone()));
        let full = paint();
        let body = find(app, "Test failure details").unwrap();
        let button = find(app, "Previous Failure").unwrap();
        let grip = ((card.bounds.y + card.full_height - 2.) as usize * 640 + 250) * 4;
        assert_ne!(full[grip..grip + 4], empty[grip..grip + 4]);

        // The top is behind sticky lines and the bottom is below the viewport.
        card.offset = 48.;
        card.bounds.y += card.offset;
        card.bounds.height = 72.;
        set(ui.data, Some(card.clone()));
        let clipped = paint();
        assert_eq!(find(app, "Test failure details"), Some(body));
        assert_eq!(find(app, "Previous Failure"), Some(button));
        for y in 0..440 {
            let start = y * 640 * 4;
            let end = start + 600 * 4;
            let expected = if (80..152).contains(&y) {
                &full
            } else {
                &empty
            };
            assert!(
                clipped[start..end] == expected[start..end],
                "unexpected row {y}"
            );
            assert!(clipped[end..start + 640 * 4] == empty[end..start + 640 * 4]);
        }
        card.bounds.height = card.full_height - card.offset;
        set(ui.data, Some(card));
        let restored = paint();
        assert_eq!(restored[grip..grip + 4], full[grip..grip + 4]);
    }

    #[test]
    fn native_history_and_toolbar_fit_wide_narrow_and_minimum_width_peeks() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;

        for (w, h) in [(820, 520), (390, 440), (120, 360), (120, 152)] {
            let window = WindowApp::new();
            window.renderer().set_viewport(w, h, 1.).unwrap();
            window.renderer().set_css(concat!(
                include_str!("../ui/workbench.css"),
                "\n",
                include_str!("../ui/test_peek.css"),
            ));
            let app = window.app();
            let peek = TestPeekUi::new(app.scope());
            let data = history_sample(w as f64, h as f64);
            let layout = Layout::for_peek(&data);
            set(peek.data, Some(data));
            window
                .mount(
                    view()
                        .class("workbench")
                        .fill(view().class("code").fill(peek.widget(&Bus::for_ui_tests()))),
                )
                .unwrap();
            let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            settle();
            let bounds = |name| {
                let id = find(app, name).unwrap();
                let (tx, rx) = mpsc::channel();
                app.scope()
                    .request(Query::Bounds(id), move |answer| {
                        if let Ok(QueryValue::Bounds(rect)) = answer {
                            tx.send(rect).unwrap();
                        }
                    })
                    .unwrap();
                settle();
                rx.try_recv().unwrap()
            };
            let scrollable = |name| {
                let id = find(app, name).unwrap();
                let (tx, rx) = mpsc::channel();
                app.scope()
                    .request(Query::ScrollMetrics(id), move |answer| {
                        if let Ok(QueryValue::ScrollMetrics(metrics)) = answer {
                            tx.send((metrics.content_height, metrics.viewport_height))
                                .unwrap();
                        }
                    })
                    .unwrap();
                settle();
                let (content, viewport) = rx.try_recv().unwrap();
                assert!(
                    content > viewport && viewport >= 24.,
                    "{w} {name}: {content} / {viewport}"
                );
            };
            let rect = bounds("Test failure peek");
            let grip = bounds("Resize Test Peek");
            assert!((grip.height - 4.).abs() < 1.);
            assert!((grip.width - rect.width).abs() <= 1.);
            assert!((grip.y + 4. - rect.y - rect.height).abs() <= 1.);
            let content = bounds("Test peek content");
            assert!(content.y + content.height <= grip.y + 1.);
            let mut edge = rect.y;
            for chunk in layout.tools.chunks(layout.columns) {
                let mut x = rect.x;
                let mut bottom = edge;
                for &(_, label, _) in chunk {
                    let r = bounds(label);
                    assert!(r.width >= 19. && r.height >= 20., "{w} {label}: {r:?}");
                    assert!(r.x >= x - 1. && r.y >= edge - 1., "{w} {label}: {r:?}");
                    x = r.x + r.width;
                    bottom = r.y + r.height;
                    assert!(x <= rect.x + rect.width + 1., "{w} {label}: {r:?}");
                }
                edge = bottom;
            }
            if layout.flow {
                assert_eq!((w, h), (120, 152));
                scrollable("Test peek content");
                continue;
            }
            let details = bounds("Test failure details");
            let history = bounds("Test peek history");
            assert!(details.y >= edge - 1. && history.y >= edge - 1.);
            if w == 820 {
                assert!(history.x >= details.x + details.width - 1.);
            } else {
                assert!(history.y >= details.y + details.height - 1.);
            }
            assert!(history.x + history.width <= rect.x + rect.width + 1.);
            assert!(history.y + history.height <= grip.y + 1.);
            scrollable("Test failure details");
            scrollable("Test peek history");
            let selected = bounds("Run #15 · checks_results");
            assert!(selected.width >= 60. && selected.height >= 24.);
            assert!(
                selected.y < history.y + history.height && selected.y + selected.height > history.y,
                "{w}: selected {selected:?} outside {history:?}"
            );
        }
    }

    #[test]
    fn split_editor_keeps_actions_inside_the_peek_and_long_details_scroll() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;

        let window = WindowApp::new();
        window.renderer().set_viewport(186, 310, 1.).unwrap();
        window.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/test_peek.css"),
        ));
        let app = window.app();
        let mut data = sample(186., 310.);
        for i in 0..35 {
            data.lines.push(Line {
                style: "",
                text: format!("trace line {i}"),
            });
        }
        size(&mut data, 186., 310.);
        let peek = TestPeekUi::new(app.scope());
        set(peek.data, Some(data.clone()));
        window
            .mount(
                view()
                    .class("workbench")
                    .fill(view().class("code").fill(peek.widget(&Bus::for_ui_tests()))),
            )
            .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let bounds = |name| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(find(app, name).unwrap()), move |answer| {
                    if let Ok(QueryValue::Bounds(rect)) = answer {
                        tx.send(rect).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let rect = bounds("Test failure peek");
        assert!((rect.x - data.bounds.x).abs() <= 1. && (rect.y - data.bounds.y).abs() <= 1.);
        assert!(rect.width <= 186. && rect.height <= 156.);
        let details = bounds("Test failure details");
        let mut last = rect.x;
        for (_, name, _) in TOOLS {
            let button = bounds(name);
            assert!(button.x >= last - 1. && button.width >= 19. && button.height >= 20.);
            assert!(button.y >= rect.y && button.y + button.height <= details.y + 1.);
            last = button.x + button.width;
        }
        assert!(last <= rect.x + rect.width);
        let (tx, rx) = mpsc::channel();
        let body = find(app, "Test failure details").unwrap();
        app.scope()
            .request(Query::ScrollMetrics(body), move |answer| {
                if let Ok(QueryValue::ScrollMetrics(metrics)) = answer {
                    tx.send((metrics.content_height, metrics.viewport_height))
                        .unwrap();
                }
            })
            .unwrap();
        settle();
        let (content, viewport) = rx.try_recv().unwrap();
        assert!(content > viewport && viewport > 60.);
        let tree = app.tree();
        let mut nodes = vec![body];
        let mut styles = Vec::new();
        while let Some(id) = nodes.pop() {
            let node = tree.node(id).unwrap();
            if node
                .descriptor
                .view()
                .classes
                .iter()
                .any(|s| s == "tp-line")
            {
                styles.push(node.descriptor.view().classes.clone());
            }
            nodes.extend_from_slice(&node.children);
        }
        assert_eq!(styles.len(), data.lines.len());
        for kind in ["left", "right"] {
            assert!(
                styles
                    .iter()
                    .any(|classes| classes.iter().any(|s| s == kind))
            );
        }
    }
}
