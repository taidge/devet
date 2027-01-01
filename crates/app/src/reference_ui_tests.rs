use super::*;
use glory::apace::{Raster, shell::WindowApp};
use glory::render::{Event, NodeId, Props, Query, QueryValue, Rect};
use std::sync::mpsc;

fn sample(width: f64, height: f64) -> Card {
    let mut rows = vec![Row {
        op: "group:0".into(),
        label: "示例.rs".into(),
        detail: "24".into(),
        group: true,
        expanded: true,
        selected: false,
        focused: false,
    }];
    rows.extend((1..=24).map(|i| Row {
        op: format!("select:{i}"),
        label: format!("{i}:5"),
        detail: "let value = use_value();".into(),
        group: false,
        expanded: false,
        selected: i == 20,
        focused: i == 20,
    }));
    Card {
        token: 12,
        frame: Frame {
            bounds: Rect {
                x: 0.,
                y: 32.,
                width,
                height,
            },
            offset: 0.,
            full_height: height,
        },
        ratio: 0.62,
        title: "References".into(),
        detail: "20 of 24".into(),
        location: "src/示例.rs:20:5".into(),
        editor_focus: false,
        message: String::new(),
        rows,
        tree_focus: true,
        previous_page: true,
        next_page: true,
    }
}

fn paint_source(ui: ReferenceUi, card: &Card) {
    let Some(r) = editor_rect(card) else { return };
    let mut tabs = crate::model::Tabs::default();
    tabs.open(
        "sample.rs".into(),
        "fn target_helper() {}\nfn main() {\n    caller_before();\n    caller_after();\n}\n".into(),
    );
    let mut editor = crate::kernel::Editor::default();
    let doc = tabs.current().unwrap();
    editor.jump(doc, 1, 4, false);
    ui.editor.render_scoped(
        doc,
        &mut editor,
        r.width,
        r.height,
        true,
        card.editor_focus,
        false,
        &[3..16],
        &[],
    );
}

fn editor_node(app: &glory::App) -> Option<NodeId> {
    let preview = named(app, "Reference Preview");
    let tree = app.tree();
    let mut pending = vec![preview];
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if node
            .descriptor
            .view()
            .classes
            .iter()
            .any(|c| c == "dv-viewport")
        {
            return Some(id);
        }
        pending.extend_from_slice(&node.children);
    }
    None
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

fn has_text(app: &glory::App, label: &str) -> bool {
    let tree = app.tree();
    let mut pending = tree.roots().to_vec();
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if let Props::Text(t) = node.descriptor.view().props
            && t.content == label
        {
            return true;
        }
        pending.extend_from_slice(&node.children);
    }
    false
}

#[test]
fn sash_preserves_both_minimum_widths_and_stacks_when_needed() {
    assert_eq!(split_width(303.99, 0.5), None);
    assert_eq!(split_width(f64::NAN, 0.5), None);
    assert_eq!(split_width(304., 0.9), Some(200.));
    assert_eq!(split_width(600., -1.), Some(200.));
    assert_eq!(split_width(600., 1.), Some(496.));
    assert_eq!(split_width(600., f64::NAN), Some(372.));
    assert_eq!(split_width(800., 0.625), Some(500.));
}

#[test]
fn editor_geometry_uses_unclipped_pane_origin_and_reserves_a_tree_row() {
    let mut card = sample(600., 240.);
    card.frame.bounds.x = 23.;
    card.frame.bounds.y = 14.;
    card.frame.bounds.height = 58.;
    card.frame.offset = 100.;
    assert_eq!(
        editor_rect(&card),
        Some(Rect {
            x: 23.,
            y: -22.,
            width: 372.,
            height: 172.,
        })
    );
    card.frame.bounds.width = 290.;
    assert_eq!(
        editor_rect(&card),
        Some(Rect {
            x: 23.,
            y: -10.,
            width: 290.,
            height: 75.,
        })
    );
    card.frame.bounds.width = 120.;
    card.frame.full_height = 162.;
    let r = editor_rect(&card).unwrap();
    assert_eq!(r.height, viewport::TOP + viewport::LINE);
    assert_eq!(r.y, 14.);
    card.frame.full_height -= 1.;
    assert_eq!(editor_rect(&card), None);
    card.frame.full_height = 240.;
    card.message = "Reading source…".into();
    assert_eq!(editor_rect(&card), None);
}

#[test]
fn nested_ime_tracks_the_editor_caret_and_not_the_outer_clip() {
    let app = glory::App::memory();
    let ui = ReferenceUi::new(app.scope());
    let parent = viewport::Viewport::new(app.scope());
    let mut card = sample(620., 280.);
    card.frame.bounds.x = 9.;
    card.frame.offset = 30.;
    card.frame.bounds.height -= 30.;
    card.tree_focus = false;
    card.editor_focus = true;
    paint_source(ui, &card);
    let r = editor_rect(&card).unwrap();
    assert_eq!(ui.editor.caret(), Some((viewport::x(3), viewport::TOP)));
    parent.mirror_ime(ui.editor, r.x, r.y);
    let expected = Style::new()
        .position(Position::Absolute)
        .left(Length::Px(r.x + viewport::x(3)))
        .top(Length::Px(r.y + viewport::TOP));
    assert!(parent.ime.get_untracked() == expected);
    card.editor_focus = false;
    paint_source(ui, &card);
    assert_eq!(ui.editor.caret(), None);
    parent.mirror_ime(ui.editor, 0., 0.);
    assert!(parent.ime.get_untracked() == expected);
}

#[test]
fn preview_virtualizes_source_and_tracks_focus_without_replacing_the_tree() {
    let app = glory::App::memory();
    let ui = ReferenceUi::new(app.scope());
    let mut card = sample(720., 216.);
    let r = editor_rect(&card).unwrap();
    let mut tabs = crate::model::Tabs::default();
    let body = format!("first_row\n{}last_row\n", "middle\n".repeat(100));
    tabs.open("source.txt".into(), body);
    let doc = tabs.current().unwrap();
    let mut editor = crate::kernel::Editor::default();
    ui.editor
        .render(doc, &mut editor, r.width, r.height, true, false, false);
    set(ui.data, Some(card.clone()));
    app.mount(view().fill(ui.widget(&Bus::for_ui_tests())))
        .unwrap();
    let grid = editor_node(&app).unwrap();
    let row = named(&app, "20:5");
    assert!(has_text(&app, "first_row") && !has_text(&app, "last_row"));
    assert_eq!(ui.editor.caret(), None);

    card.tree_focus = false;
    card.editor_focus = true;
    set(ui.data, Some(card));
    editor.jump(doc, 102, 4, false);
    ui.editor
        .render(doc, &mut editor, r.width, r.height, true, true, false);
    app.flush().unwrap();
    assert!(!has_text(&app, "first_row") && has_text(&app, "last_row"));
    let (cx, cy) = ui.editor.caret().unwrap();
    assert_eq!(cx, viewport::x(3));
    assert!(cy >= viewport::TOP && cy + viewport::LINE <= r.height);
    assert_eq!(editor_node(&app), Some(grid));
    assert_eq!(named(&app, "20:5"), row);
}

#[test]
fn reference_hover_forwards_the_current_problem_and_retires_old_buttons() {
    let app = glory::App::memory();
    let ui = ReferenceUi::new(app.scope());
    let events = app.scope().cage(Vec::new());
    let card = sample(600., 264.);
    paint_source(ui, &card);
    set(ui.data, Some(card));
    app.mount(view().fill(ui.body(move |a| events.revise(|v| v.push(a)))))
        .unwrap();
    let hover = ui.editor.hover;
    assert!(find(&app, "Editor Hover").is_none());
    set(hover.problem, Some(72));
    hover.show(
        Rect {
            x: 25.,
            y: 48.,
            width: 280.,
            height: 90.,
        },
        "Diagnostic".into(),
        vec![(0, "hover-error", "Type mismatch".into())],
    );
    app.flush().unwrap();
    assert!(has_text(&app, "Type mismatch"));
    let first = named(&app, "View Problem");
    assert!(app.dispatch(first, Event::Activate).unwrap());
    set(hover.problem, Some(75));
    app.flush().unwrap();
    assert!(!app.dispatch(first, Event::Activate).unwrap());
    let next = named(&app, "View Problem");
    assert!(app.dispatch(next, Event::Activate).unwrap());
    hover.clear();
    app.flush().unwrap();
    assert!(!app.dispatch(next, Event::Activate).unwrap());
    assert!(find(&app, "Editor Hover").is_none());
    assert!(!has_text(&app, "Type mismatch"));
    assert!(
        events.get_untracked()
            == [
                Action::Cmd("problemHover:72".into()),
                Action::Cmd("problemHover:75".into()),
            ]
    );
}

#[test]
fn toolbar_and_rows_keep_their_own_ops_and_expire_with_the_session() {
    let app = glory::App::memory();
    let ui = ReferenceUi::new(app.scope());
    let events = app.scope().cage(Vec::new());
    let mut card = sample(600., 216.);
    paint_source(ui, &card);
    set(ui.data, Some(card.clone()));
    app.mount(view().fill(ui.body(move |a| events.revise(|v| v.push(a)))))
        .unwrap();
    let press = |id| app.dispatch(id, Event::Activate).unwrap();
    let controls = TOOLS.map(|(_, name, _)| named(&app, name));
    let group = named(&app, &card.rows[0].label);
    let item = named(&app, &card.rows[20].label);
    assert!(controls.into_iter().all(press));
    assert!(press(group) && press(item));
    let expected: Vec<_> = TOOLS
        .iter()
        .map(|&(op, _, _)| op)
        .chain(["group:0", "select:20"])
        .map(|op| Action::Cmd(format!("referencePeek:12:{op}")))
        .collect();
    assert!(events.get_untracked() == expected);
    assert!(editor_node(&app).is_some());
    for s in [&card.title, &card.detail, &card.location] {
        assert!(has_text(&app, s));
    }
    for name in ["target_helper", "caller_before", "caller_after"] {
        assert!(has_text(&app, name), "{name}");
    }

    card.ratio = 0.45;
    card.tree_focus = false;
    card.frame.offset = 24.;
    card.frame.bounds.height -= 24.;
    card.message = "The source position is no longer available".into();
    set(ui.data, Some(card.clone()));
    app.flush().unwrap();
    assert!(editor_node(&app).is_none());
    assert!(has_text(&app, &card.message) && !has_text(&app, "target_helper"));
    assert_eq!(controls, TOOLS.map(|(_, name, _)| named(&app, name)));
    assert_eq!(named(&app, &card.rows[20].label), item);

    card.token += 1;
    card.previous_page = false;
    card.next_page = false;
    card.rows.truncate(1);
    card.rows[0].expanded = false;
    set(ui.data, Some(card.clone()));
    app.flush().unwrap();
    assert!(!press(group) && !press(item) && !controls.into_iter().any(press));
    assert!(find(&app, "Previous References Page").is_none());
    assert!(find(&app, "Next References Page").is_none());
    assert!(press(named(&app, &card.rows[0].label)));
    assert!(events.get_untracked().last() == Some(&Action::Cmd("referencePeek:13:group:0".into())));
    let close = named(&app, "Close References Peek");
    set(ui.data, None);
    app.flush().unwrap();
    assert!(!press(close) && find(&app, "References Peek").is_none());
}

fn mount(win: &WindowApp, width: u32) -> ReferenceUi {
    win.renderer().set_viewport(width, 400, 1.).unwrap();
    win.renderer().set_css(&format!(
        "{}\n{}\n{}\n{}\n{}",
        include_str!("../ui/workbench.css"),
        viewport::CSS,
        include_str!("../ui/hover.css"),
        include_str!("../ui/reference.css"),
        "\n.code {background:#15536c;} .rp-preview {background:#171a27;}",
    ));
    let ui = ReferenceUi::new(win.app().scope());
    win.mount(
        view()
            .class("workbench")
            .fill(view().class("code").fill(ui.widget(&Bus::for_ui_tests()))),
    )
    .unwrap();
    ui
}

fn settle(app: &glory::App) {
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
}

fn bounds(app: &glory::App, name: &str) -> Rect {
    node_bounds(app, named(app, name))
}

fn node_bounds(app: &glory::App, id: NodeId) -> Rect {
    let (tx, rx) = mpsc::channel();
    app.scope()
        .request(Query::Bounds(id), move |answer| {
            if let Ok(QueryValue::Bounds(rect)) = answer {
                tx.send(rect).unwrap();
            }
        })
        .unwrap();
    settle(app);
    rx.try_recv().unwrap()
}

fn verify_editor_bounds(app: &glory::App, card: &Card) {
    let expected = editor_rect(card).unwrap();
    let actual = node_bounds(app, editor_node(app).unwrap());
    assert!(
        (actual.x - expected.x).abs() <= 1.
            && (actual.y - expected.y).abs() <= 1.
            && (actual.width - expected.width).abs() <= 1.
            && (actual.height - expected.height).abs() <= 1.,
        "native {actual:?}, hit test {expected:?}"
    );
}

#[test]
fn native_split_stacking_and_scrolling_follow_full_zone_dimensions() {
    for (width, height) in [
        (820, 264.),
        (304, 216.),
        (290, 216.),
        (120, 240.),
        (120, 72.),
    ] {
        let win = WindowApp::new();
        let ui = mount(&win, width);
        let app = win.app();
        let w = width as f64;
        let mut card = sample(w, height);
        paint_source(ui, &card);
        set(ui.data, Some(card.clone()));
        settle(app);
        let zone = bounds(app, "References Peek");
        let grip = bounds(app, "Resize References Peek");
        assert!((grip.y + 4. - zone.y - height).abs() <= 1.);
        assert!((grip.height - 4.).abs() <= 1.);
        assert!((grip.width - w).abs() <= 1.);
        for (_, name, _) in TOOLS {
            let rect = bounds(app, name);
            assert!(
                rect.width >= 20. && rect.height >= 20.,
                "{w} {name}: {rect:?}"
            );
            assert!(rect.x >= zone.x - 1. && rect.x + rect.width <= zone.x + w + 1.);
        }
        if height == 72. {
            assert!(editor_node(app).is_none());
            assert!(has_text(
                app,
                "Increase the preview height to show the source."
            ));
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(
                    Query::ScrollMetrics(named(app, "References Peek Content")),
                    move |answer| {
                        if let Ok(QueryValue::ScrollMetrics(metrics)) = answer {
                            tx.send((metrics.content_height, metrics.viewport_height))
                                .unwrap();
                        }
                    },
                )
                .unwrap();
            settle(app);
            let (content, visible) = rx.try_recv().unwrap();
            assert!(content > visible && visible >= 60.);
            continue;
        }
        verify_editor_bounds(app, &card);
        let code = bounds(app, "Reference Preview");
        let results = bounds(app, "Reference Results");
        if let Some(left) = split_width(w, card.ratio) {
            let sash = bounds(app, "Resize Reference Preview");
            assert!((sash.x - zone.x - left).abs() <= 1.);
            assert!((sash.y - zone.y - header_height(w)).abs() <= 1.);
            assert!((sash.width - 4.).abs() <= 1.);
            assert!((sash.y + sash.height - grip.y).abs() <= 1.);
            assert!(code.x + code.width <= sash.x + 1. && results.x >= sash.x + 3.);
        } else {
            assert!(find(app, "Resize Reference Preview").is_none());
            assert!(code.y + code.height <= results.y + 1.);
        }
        assert!(code.height >= 24. && results.height >= 24.);
        assert!(results.y + results.height <= grip.y + 1.);
        let visible = |row: &Row| {
            let r = bounds(app, &row.label);
            assert!(
                r.y + r.height > results.y && r.y < results.y + results.height,
                "{w}: {r:?} outside {results:?}"
            );
        };
        visible(&card.rows[20]);
        card.rows[20].focused = false;
        card.rows[1].focused = true;
        set(ui.data, Some(card.clone()));
        settle(app);
        visible(&card.rows[1]);
        if width == 820 {
            let node = named(app, &card.rows[1].label);
            let inner = editor_node(app).unwrap();
            card.ratio = 0.4;
            paint_source(ui, &card);
            set(ui.data, Some(card.clone()));
            settle(app);
            verify_editor_bounds(app, &card);
            assert_eq!(editor_node(app), Some(inner));
            let sash = bounds(app, "Resize Reference Preview");
            assert!((sash.x - zone.x - 328.).abs() <= 1.);
            assert_eq!(named(app, &card.rows[1].label), node);
        }
    }
}

#[test]
fn hover_follows_the_full_reference_grid_origin_inside_a_partial_clip() {
    let win = WindowApp::new();
    let ui = mount(&win, 640);
    let app = win.app();
    let mut card = sample(600., 292.);
    card.frame.bounds.x = 14.;
    card.frame.offset = 80.;
    card.frame.bounds.height = 160.;
    paint_source(ui, &card);
    set(ui.data, Some(card.clone()));
    settle(app);
    let grid = editor_node(app).unwrap();
    let tree = bounds(app, "Reference Results");
    assert!(find(app, "Editor Hover").is_none());
    let hover = ui.editor.hover;
    let local = Rect {
        x: 32.,
        y: 42.,
        width: 260.,
        height: 90.,
    };
    hover.show(
        local,
        "Rust".into(),
        vec![(0, "hover-code", "fn target_helper()".into())],
    );
    settle(app);
    assert_eq!(hover.node.get_untracked(), Some(named(app, "Editor Hover")));
    assert!(has_text(app, "fn target_helper()"));
    for offset in [80., 94.] {
        card.frame.offset = offset;
        set(ui.data, Some(card.clone()));
        settle(app);
        let expected = editor_rect(&card).unwrap();
        let actual = bounds(app, "Editor Hover");
        assert!((actual.x - expected.x - local.x).abs() <= 1.);
        assert!((actual.y - expected.y - local.y).abs() <= 1.);
        assert!((actual.width - local.width).abs() <= 1.);
        assert!((actual.height - local.height).abs() <= 1.);
        assert!(actual.x + actual.width <= tree.x);
        assert!(actual.y >= card.frame.bounds.y);
        assert!(actual.y + actual.height <= card.frame.bounds.y + card.frame.bounds.height);
        assert_eq!(editor_node(app), Some(grid));
        let results = bounds(app, "Reference Results");
        assert_eq!(results.x, tree.x);
        assert_eq!(results.width, tree.width);
    }
    hover.clear();
    settle(app);
    assert!(find(app, "Editor Hover").is_none());
    assert!(!has_text(app, "fn target_helper()"));
    assert_eq!(editor_node(app), Some(grid));
}

#[test]
fn embedded_suggestions_use_grid_local_geometry_inside_a_clipped_reference() {
    let win = WindowApp::new();
    let ui = mount(&win, 640);
    let app = win.app();
    let mut card = sample(600., 292.);
    card.tree_focus = false;
    card.editor_focus = true;
    card.frame.bounds.x = 14.;
    card.frame.offset = 80.;
    card.frame.bounds.height = 160.;
    let grid = editor_rect(&card).unwrap();
    let clip = card.frame.bounds;
    let area = Rect {
        x: 0.,
        y: clip.y - grid.y,
        width: grid.width,
        height: clip.height,
    };
    paint_source(ui, &card);
    set(ui.data, Some(card.clone()));
    ui.popup.place(area, grid.width - 1., 32., 3);
    set(
        ui.popup.rows,
        (0..3)
            .map(|i| Item {
                label: format!("option_{i}"),
                detail: "fn()".into(),
                icon: "symbol".into(),
                action: Action::Pick(73, i + 5),
                depth: 0,
                active: i == 2,
            })
            .collect(),
    );
    settle(app);
    let popup = bounds(app, "Embedded Suggestions");
    let hit = ui.popup.bounds.get_untracked();
    assert!((popup.x - grid.x - hit.x).abs() <= 1.);
    assert!(
        (popup.y - grid.y - hit.y).abs() <= 1.,
        "popup {popup:?} grid {grid:?} hit {hit:?} actual grid {:?} zone {:?}",
        node_bounds(app, editor_node(app).unwrap()),
        bounds(app, "References Peek")
    );
    assert!((popup.width - hit.width).abs() <= 1.);
    assert!((popup.height - hit.height).abs() <= 1.);
    assert!(popup.y >= clip.y && popup.y + popup.height <= clip.y + clip.height);
    assert!(popup.x + popup.width <= bounds(app, "Resize Reference Preview").x);
    for i in 0..3 {
        let item = bounds(app, &format!("option_{i}"));
        assert!((item.y - popup.y - 5. - i as f64 * 28.).abs() <= 1.);
        assert!((item.height - 28.).abs() <= 1.);
    }
    let last = named(app, "option_2");
    card.message = "Reading source…".into();
    set(ui.data, Some(card));
    settle(app);
    assert!(!app.dispatch(last, Event::Activate).unwrap());
    assert!(find(app, "Embedded Suggestions").is_none());
}

#[test]
fn native_scroll_clips_the_sashes_and_panes_without_moving_their_contents() {
    let win = WindowApp::new();
    let ui = mount(&win, 640);
    let app = win.app();
    let paint = || {
        settle(app);
        let mut raster = Raster::new();
        raster.draw(win.renderer()).unwrap();
        raster.pixels().to_vec()
    };
    let empty = paint();
    let mut card = sample(600., 240.);
    card.rows.truncate(4);
    paint_source(ui, &card);
    set(ui.data, Some(card.clone()));
    let full = paint();
    verify_editor_bounds(app, &card);
    let grid = editor_node(app).unwrap();
    let open = named(app, "Open Reference");
    let item = named(app, &card.rows[1].label);
    card.frame.offset = 72.;
    card.frame.bounds.y += 72.;
    card.frame.bounds.height = 96.;
    set(ui.data, Some(card));
    let clipped = paint();
    assert_eq!(editor_node(app), Some(grid));
    assert_eq!(named(app, "Open Reference"), open);
    assert_eq!(named(app, "1:5"), item);
    for y in 0..400 {
        let start = y * 640 * 4;
        let end = start + 600 * 4;
        let expected = if (104..200).contains(&y) {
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
    for x in [5, 373, 580] {
        let i = (140 * 640 + x) * 4;
        assert_ne!(full[i..i + 4], empty[i..i + 4]);
    }
}
