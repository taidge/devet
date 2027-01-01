use super::*;
use crate::app::Action;
use glory::apace::{Raster, shell::WindowApp};
use glory::render::{Event, Props, Query, QueryValue};
use std::sync::mpsc;

fn signature() -> Vec<SignatureLine> {
    vec![
        SignatureLine {
            before: "fn read(".into(),
            active: "value: u32".into(),
            after: ",".into(),
        },
        SignatureLine {
            before: "    名称: &str)".into(),
            active: String::new(),
            after: String::new(),
        },
    ]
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

#[test]
fn overload_controls_follow_the_token_and_leave_keyboard_focus_in_the_editor() {
    let app = glory::App::memory();
    let ui = HoverUi::new(app.scope());
    let events = app.scope().cage(Vec::new());
    app.mount(view().fill(ui.widget_with(move |action| events.revise(|v| v.push(action)))))
        .unwrap();
    let area = Rect {
        x: 8.,
        y: 8.,
        width: 300.,
        height: 112.,
    };
    let show = |token| {
        ui.show_signature(area, "Signature · 1/2".into(), signature(), vec![], token);
        app.flush().unwrap();
    };
    set(ui.problem, Some(5));
    ui.show(area, "Warning".into(), vec![]);
    app.flush().unwrap();
    let problem = named(&app, "View Problem");
    show(Some(71));
    assert!(!app.dispatch(problem, Event::Activate).unwrap());
    let prev = named(&app, "Previous Signature");
    let next = named(&app, "Next Signature");
    for id in [prev, next] {
        assert_eq!(
            app.tree().node(id).unwrap().descriptor.view().focus,
            FocusMode::Programmatic
        );
        assert!(app.dispatch(id, Event::Activate).unwrap());
    }
    show(Some(72));
    assert!(!app.dispatch(prev, Event::Activate).unwrap());
    assert!(!app.dispatch(next, Event::Activate).unwrap());
    let replacement = named(&app, "Next Signature");
    assert!(app.dispatch(replacement, Event::Activate).unwrap());
    assert!(
        events.get_untracked()
            == [
                Action::SignatureCycle(71, false),
                Action::SignatureCycle(71, true),
                Action::SignatureCycle(72, true),
            ]
    );
    show(None);
    assert!(!app.dispatch(replacement, Event::Activate).unwrap());
    assert!(find(&app, "Previous Signature").is_none());
    assert!(find(&app, "fn read(value: u32,").is_some());
    show(Some(73));
    ui.show(
        area,
        "Hover".into(),
        vec![(0, "hover-doc", "Documentation".into())],
    );
    app.flush().unwrap();
    assert!(find(&app, "Next Signature").is_none());
    assert!(find(&app, "fn read(value: u32,").is_none());
    assert!(find(&app, "Editor Hover").is_some());
    show(Some(74));
    ui.clear();
    app.flush().unwrap();
    for label in [
        "Editor Hover",
        "Previous Signature",
        "Next Signature",
        "fn read(value: u32,",
    ] {
        assert!(find(&app, label).is_none());
    }
}

#[test]
fn signature_text_uses_the_highlight_colour_and_scrolls_under_a_fixed_header() {
    let win = WindowApp::new();
    win.renderer().set_viewport(420, 240, 1.).unwrap();
    let css = concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/hover.css")
    );
    win.renderer().set_css(&css.replace(
        "var(--dv-editorHoverWidget-highlightForeground,#75beff)",
        "#00ff00",
    ));
    let app = win.app();
    let ui = HoverUi::new(app.scope());
    let area = Rect {
        x: 16.,
        y: 18.,
        width: 320.,
        height: 132.,
    };
    ui.show_signature(
        area,
        "Signature · 1/2".into(),
        signature(),
        (0..20)
            .map(|i| (i, "hover-doc", format!("Explanation {i}")))
            .collect(),
        Some(88),
    );
    win.mount(view().class("workbench").fill(ui.widget_with(|_| {})))
        .unwrap();
    let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let bounds = |id| {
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
    settle();
    let row = named(app, "fn read(value: u32,");
    let second = named(app, "    名称: &str)");
    let parameter = {
        let tree = app.tree();
        *tree
            .node(row)
            .unwrap()
            .children
            .iter()
            .find(|id| {
                let desc = tree.node(**id).unwrap().descriptor.view();
                desc.classes.iter().any(|c| c == "parameter")
                    && matches!(desc.props, Props::Text(t) if t.content == "value: u32")
            })
            .unwrap()
    };
    let first = bounds(row);
    let active = bounds(parameter);
    assert!((first.height - 20.).abs() <= 1.);
    assert!((bounds(second).y - first.y - 20.).abs() <= 1.);
    assert!(active.width > 20. && active.x > first.x);
    let mut raster = Raster::new();
    raster.draw(win.renderer()).unwrap();
    let green = (active.y as usize..(active.y + active.height) as usize).any(|y| {
        (active.x as usize..(active.x + active.width) as usize).any(|x| {
            let i = (y * 420 + x) * 4;
            let rgb = &raster.pixels()[i..i + 3];
            rgb[1] > 160 && rgb[0] < 90 && rgb[2] < 90
        })
    });
    assert!(green, "missing active parameter foreground in {active:?}");
    let button = named(app, "Next Signature");
    let button_rect = bounds(button);
    let body = ui.body.get_untracked().unwrap();
    let _ = app.scope().action(glory::render::Action::ScrollTo {
        node: body,
        x: 0.,
        y: 120.,
    });
    settle();
    assert_eq!(bounds(button), button_rect);
    let (tx, rx) = mpsc::channel();
    app.scope()
        .request(Query::ScrollMetrics(body), move |answer| {
            if let Ok(QueryValue::ScrollMetrics(m)) = answer {
                tx.send(m.y).unwrap();
            }
        })
        .unwrap();
    settle();
    assert!(rx.try_recv().unwrap() > 0.);
    ui.show_signature(
        Rect {
            width: 132.,
            ..area
        },
        "Signature · 2/2".into(),
        signature(),
        vec![],
        Some(89),
    );
    settle();
    let prev = bounds(named(app, "Previous Signature"));
    let next = bounds(named(app, "Next Signature"));
    assert!(prev.width >= 20. && next.width >= 20.);
    assert!(prev.x + prev.width <= next.x && next.x + next.width <= area.x + 132.);
    let restored = bounds(row);
    assert!(
        next.y + next.height <= restored.y,
        "header {next:?} overlaps first row {restored:?}"
    );
    assert!(
        (restored.y - first.y).abs() <= 1.,
        "retained scroll offset after switching overloads"
    );
}
