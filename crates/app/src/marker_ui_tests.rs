use super::*;
use glory::render::{Event, NodeId, Props, Query, QueryValue};

fn sample(width: f64, height: f64) -> Marker {
    let mut card = Marker {
        token: 83,
        bounds: Rect::default(),
        offset: 0.,
        full_height: 0.,
        severity: 1,
        title: "Error · 1 of 3".into(),
        detail: "rustc · E0382 · src/示例.rs:14:5".into(),
        message: "use of moved value: data\nvalue used here after move".into(),
        related: vec![
            ("src/lib.rs:8:3".into(), "first moved here".into()),
            ("src/示例.rs:4:5".into(), "value declared here".into()),
        ],
        stale: false,
        can_fix: true,
    };
    size(&mut card, width, height);
    card
}

fn size(card: &mut Marker, width: f64, height: f64) {
    card.full_height = required_rows(width, height, card) as f64 * LINE;
    card.bounds = Rect {
        x: 0.,
        y: 32.,
        width,
        height: card.full_height,
    };
}

#[test]
fn zone_height_follows_message_width_breaks_related_items_and_source_space() {
    let mut card = sample(800., 900.);
    card.message = "unexpected value".into();
    card.related.clear();
    assert_eq!(required_rows(800., 900., &card), 4);
    assert_eq!(required_rows(800., 104., &card), 3);
    assert_eq!(required_rows(800., 103., &card), 0);
    assert_eq!(required_rows(119.9, 900., &card), 0);
    assert_eq!(required_rows(f64::INFINITY, 900., &card), 0);
    assert_eq!(required_rows(800., f64::NAN, &card), 0);
    card.message.push_str("\n");
    assert!(required_rows(800., 900., &card) > 4);
    card.message = "双".repeat(40);
    let narrow = required_rows(220., 900., &card);
    assert!(narrow > required_rows(800., 900., &card));
    card.related
        .push(("src/lib.rs:1:1".into(), "definition here".into()));
    assert!(required_rows(220., 900., &card) > narrow);
    card.message = "very long trace\n".repeat(100);
    card.related.clear();
    assert_eq!(required_rows(800., 900., &card), 20);
    assert_eq!(required_rows(120., 900., &card), 20);
    for h in [120., 209., 298., 440., 560.] {
        assert_eq!(required_rows(390., h, &card), rows(h) * 4 / 5);
    }
}

fn find(app: &glory::App, name: &str) -> Option<NodeId> {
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
    find(app, name).unwrap_or_else(|| panic!("Missing {name}"))
}

fn content(app: &glory::App) -> Vec<String> {
    let tree = app.tree();
    let mut pending = tree.roots().to_vec();
    let mut items = Vec::new();
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if let Props::Text(t) = node.descriptor.view().props {
            items.push(t.content.to_owned());
        }
        pending.extend_from_slice(&node.children);
    }
    items
}

#[test]
fn problem_actions_follow_the_token_and_stale_locations_are_disabled() {
    let app = glory::App::memory();
    let ui = MarkerUi::new(app.scope());
    let mut p = sample(620., 450.);
    let events = app.scope().cage(Vec::new());
    set(ui.data, Some(p.clone()));
    app.mount(view().fill(ui.body(move |action| events.revise(|v| v.push(action)))))
        .unwrap();
    let press = |id| app.dispatch(id, Event::Activate).unwrap();
    let actions = [
        ("Previous Problem", "prev"),
        ("Next Problem", "next"),
        ("Quick Fix", "fix"),
        ("Copy Problem Message", "copy"),
        ("Show in Problems", "panel"),
        ("Close Problem Preview", "close"),
        ("Go to Related Location · src/lib.rs:8:3", "related:0"),
        ("Go to Related Location · src/示例.rs:4:5", "related:1"),
    ];
    let ids = actions.map(|(name, _)| named(&app, name));
    assert!(ids.into_iter().all(press));
    assert!(
        events.get_untracked()
            == actions.map(|(_, op)| Action::Cmd(format!("problemPeek:83:{op}")))
    );
    let labels = content(&app);
    assert!(labels.contains(&p.title) && labels.contains(&p.detail) && labels.contains(&p.message));
    assert!(
        p.related
            .iter()
            .all(|(path, msg)| labels.contains(path) && labels.contains(msg))
    );

    p.bounds.y += 24.;
    set(ui.data, Some(p.clone()));
    app.flush().unwrap();
    assert_eq!(ids, actions.map(|(name, _)| named(&app, name)));
    p.token = 84;
    p.severity = 2;
    p.title = "Warning · 2 of 3".into();
    p.related.reverse();
    set(ui.data, Some(p.clone()));
    app.flush().unwrap();
    assert!(!ids.into_iter().any(press));
    let moved = named(&app, actions[6].0);
    assert!(press(moved));
    assert!(events.get_untracked().last() == Some(&Action::Cmd("problemPeek:84:related:1".into())));
    let old_fix = named(&app, "Quick Fix");
    p.stale = true;
    set(ui.data, Some(p.clone()));
    app.flush().unwrap();
    assert!(!press(old_fix) && !press(moved));
    assert!(content(&app).iter().any(|s| s == STALE));
    for i in [2, 6, 7] {
        assert!(!press(named(&app, actions[i].0)));
    }
    for i in [0, 1, 3, 4, 5] {
        assert!(press(named(&app, actions[i].0)));
    }
    p.stale = false;
    p.can_fix = false;
    set(ui.data, Some(p));
    app.flush().unwrap();
    assert!(!content(&app).iter().any(|s| s == STALE));
    assert!(!press(named(&app, "Quick Fix")));
    assert!(press(named(&app, actions[7].0)));
    let close = named(&app, "Close Problem Preview");
    set(ui.data, None);
    app.flush().unwrap();
    assert!(!press(close));
    assert!(find(&app, "Problem Preview").is_none());
}

#[test]
fn clipping_preserves_the_full_card_and_protects_sticky_lines_source_and_minimap() {
    use glory::apace::{Raster, shell::WindowApp};

    let win = WindowApp::new();
    win.renderer().set_viewport(640, 360, 1.).unwrap();
    win.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/marker.css"),
        "\n.code { background:#15536c; } .marker-preview { background:#25172b; }",
    ));
    let app = win.app();
    let ui = MarkerUi::new(app.scope());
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
    let mut card = sample(600., 360.);
    set(ui.data, Some(card.clone()));
    let full = paint();
    let details = named(app, "Problem Details");
    let button = named(app, "Previous Problem");
    // Crop both ends. The logical origin remains y=32 even though the
    // first 48px now lie behind sticky rows and only 72px are visible.
    card.offset = 48.;
    card.bounds.y += card.offset;
    card.bounds.height = 72.;
    set(ui.data, Some(card));
    let clipped = paint();
    assert_eq!(named(app, "Problem Details"), details);
    assert_eq!(named(app, "Previous Problem"), button);
    for y in 0..360 {
        let start = y * 640 * 4;
        let end = start + 600 * 4;
        let visible = (80..152).contains(&y);
        let expected = if visible { &full } else { &empty };
        assert!(
            clipped[start..end] == expected[start..end],
            "unexpected row {y}"
        );
        assert!(clipped[end..start + 640 * 4] == empty[end..start + 640 * 4]);
    }
    for y in [44, 104, 174] {
        let i = (y * 640 + 5) * 4;
        assert_ne!(full[i..i + 4], empty[i..i + 4]);
    }
}

#[test]
fn native_preview_keeps_controls_reachable_and_long_messages_scroll_inside_the_pane() {
    use glory::apace::shell::WindowApp;
    use std::sync::mpsc;

    for (w, h, severity) in [(760, 440, 1), (390, 300, 2), (186, 300, 3), (120, 120, 1)] {
        let win = WindowApp::new();
        win.renderer().set_viewport(w, h, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/marker.css"),
        ));
        let app = win.app();
        let ui = MarkerUi::new(app.scope());
        let mut p = sample(w as f64, h as f64);
        p.severity = severity;
        p.message
            .push_str(&"\nvery_long_identifier_测试".repeat(32));
        size(&mut p, w as f64, h as f64);
        let layout = Layout::new(&p);
        set(ui.data, Some(p));
        win.mount(
            view()
                .class("workbench")
                .fill(view().class("code").fill(ui.widget(&Bus::for_ui_tests()))),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let bounds = |name| {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |answer| {
                    if let Ok(QueryValue::Bounds(rect)) = answer {
                        tx.send(rect).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let panel = bounds("Problem Preview");
        assert!(panel.x.abs() < 1. && (panel.width - w as f64).abs() < 1.);
        assert!(panel.y >= 32. && panel.y + panel.height <= h as f64 + 1.);
        let mut edge = panel.y;
        for chunk in TOOLS.chunks(if layout.split { 3 } else { 6 }) {
            let mut x = panel.x;
            let mut bottom = edge;
            for &(_, name, _) in chunk {
                let b = bounds(name);
                assert!(b.width >= 19. && b.height >= 20., "{w} {name}: {b:?}");
                assert!(b.x >= x - 1. && b.y >= edge - 1., "{w} {name}: {b:?}");
                x = b.x + b.width;
                bottom = b.y + b.height;
                assert!(x <= panel.x + panel.width + 1.);
            }
            edge = bottom;
        }
        let details = bounds("Problem Details");
        assert!(details.y >= edge - 1.);
        let link = bounds("Go to Related Location · src/lib.rs:8:3");
        assert!(link.width >= 50. && link.height >= 20.);
        assert!(link.x >= panel.x && link.x + link.width <= panel.x + panel.width + 1.);
        let owner = "Problem Details";
        let (tx, rx) = mpsc::channel();
        app.scope()
            .request(Query::ScrollMetrics(named(app, owner)), move |answer| {
                if let Ok(QueryValue::ScrollMetrics(m)) = answer {
                    tx.send((m.content_height, m.viewport_height)).unwrap();
                }
            })
            .unwrap();
        settle();
        let (content, viewport) = rx.try_recv().unwrap();
        assert!(
            content > viewport && viewport >= 24.,
            "{w} {owner}: {content}/{viewport}"
        );
    }
}
