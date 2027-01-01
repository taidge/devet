use super::*;
use glory::apace::shell::WindowApp;
use glory::render::{Event, Query, QueryValue};

fn examples() -> Vec<Candidate> {
    [
        (Kind::Inline, "cargo", "Inline suggestion · PATH"),
        (Kind::Command, "cargo-clippy", "Rust toolchain"),
        (Kind::History, "cargo test --workspace", "Command history"),
        (Kind::Folder, "cargo tools/", "Current directory"),
        (Kind::File, "Cargo.toml", "Workspace"),
        (Kind::Folder, "Cargo 示例/", "Current directory"),
    ]
    .into_iter()
    .map(|(kind, label, detail)| Candidate {
        label: label.into(),
        detail: detail.into(),
        insert: label.into(),
        kind,
        replace: 0..3,
    })
    .collect()
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn completion_popup_follows_spaced_cells_without_stretching_ui_text() {
    let items = examples();
    let grid = rect(32., 72., 750., 402.);
    let make = |metrics: Metrics, row| {
        TermSuggest::new(
            8,
            grid,
            metrics,
            (row, 55),
            46. * metrics.cw,
            &items,
            Some(2),
            false,
            false,
        )
        .unwrap()
    };
    let normal = make(Metrics::new(14.), 1);
    for letter_spacing in [-3., 3.] {
        let m = Metrics::with_spacing(
            14.,
            crate::terminal_metrics::Spacing {
                line_height: 1.5,
                letter_spacing,
            },
        );
        let below = make(m, 1);
        let above = make(m, 11);
        let x = grid.x + 14. + 9. * m.cw;
        assert!((below.bounds.x - x).abs() < 0.001);
        assert_eq!(above.bounds.x, below.bounds.x);
        assert_eq!(below.bounds.y, grid.y + 6. + 2. * m.rh + 2.);
        assert_eq!(
            above.bounds.y + above.bounds.height,
            grid.y + 6. + 11. * m.rh - 2.
        );
        assert_eq!(normal.row_height, below.row_height);
        assert_eq!(normal.bounds.width, below.bounds.width);
        assert_eq!(normal.bounds.height, below.bounds.height);
    }
}

#[test]
fn placement_keeps_the_active_candidate_in_the_visible_split() {
    let items = examples().into_iter().cycle().take(900).collect::<Vec<_>>();
    let grid = rect(398., 530., 249., 130.);
    for font in [6., 14., 35., 100.] {
        for index in [0, 39, 899] {
            let s = TermSuggest::new(
                5,
                grid,
                Metrics::new(font),
                (0, 89),
                0.,
                &items,
                Some(index),
                false,
                true,
            )
            .unwrap();
            assert!((1..=12).contains(&s.rows.len()));
            assert_eq!(s.rows[index - s.start], items[index]);
            assert_eq!(s.total, items.len());
            assert!(s.bounds.y >= 0. && s.bounds.y + s.bounds.height < grid.y + 6.);
            assert_eq!(s.bounds.x, grid.x);
            assert_eq!(s.bounds.width, grid.width);
            assert!(s.details);
        }
    }
    let grid = rect(18., 10., 618., 420.);
    let s = TermSuggest::new(
        3,
        grid,
        Metrics::new(14.),
        (1, 3),
        0.,
        &items,
        None,
        false,
        false,
    )
    .unwrap();
    assert_eq!(s.rows.len(), 12);
    assert_eq!(s.start, 0);
    assert!(s.bounds.y >= grid.y + 6. + 2. * 20.);
    assert!(s.bounds.x > grid.x && s.bounds.x + s.bounds.width < grid.x + grid.width);
    let scrolled = TermSuggest::new(
        3,
        grid,
        Metrics::new(14.),
        (1, 53),
        50. * Metrics::new(14.).cw,
        &items,
        None,
        false,
        false,
    )
    .unwrap();
    assert!((s.bounds.x - scrolled.bounds.x).abs() < 0.001);
    let tiny = rect(300., 0., 88., 39.);
    let s = TermSuggest::new(
        4,
        tiny,
        Metrics::new(100.),
        (0, 0),
        0.,
        &items,
        Some(44),
        true,
        true,
    )
    .unwrap();
    assert_eq!(s.start, 44);
    assert_eq!(s.rows.len(), 1);
    assert!(!s.details && !s.footer);
    assert!(s.bounds.y >= 0. && s.bounds.y + s.bounds.height <= 39.);
    assert!(
        TermSuggest::new(
            4,
            tiny,
            Metrics::default(),
            (0, 0),
            0.,
            &[],
            None,
            false,
            false
        )
        .is_none()
    );
    assert_eq!(line("中文\n\titem"), "中文  item");
    assert_eq!(line(&"字".repeat(640)).chars().count(), 513);
}

fn nodes(app: &glory::App, class: &str) -> Vec<NodeId> {
    let tree = app.tree();
    let mut pending = tree.roots().to_vec();
    let mut ids = vec![];
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().classes.iter().any(|c| c == class) {
            ids.push(id);
        }
        pending.extend_from_slice(&node.children);
    }
    ids
}

#[test]
fn activation_preserves_the_absolute_row_and_does_not_request_tab_focus() {
    let app = glory::App::memory();
    let state = app.scope().cage(None);
    let events = app.scope().cage(vec![]);
    app.mount(view().fill(overlay(state, move |action| {
        events.revise(|v| v.push(action))
    })))
    .unwrap();
    let items = examples().into_iter().cycle().take(48).collect::<Vec<_>>();
    let show = |serial, index, partial| {
        set(
            state,
            TermSuggest::new(
                serial,
                rect(20., 380., 205., 95.),
                Metrics::default(),
                (0, 1),
                0.,
                &items,
                Some(index),
                partial,
                false,
            ),
        );
        app.flush().unwrap();
    };
    show(19, 39, true);
    assert_eq!(nodes(&app, "ts-row").len(), 12);
    let target = nodes(&app, "partial")[0];
    assert_eq!(
        app.tree().node(target).unwrap().descriptor.view().focus,
        FocusMode::Programmatic
    );
    app.dispatch(target, Event::Activate).unwrap();
    show(19, 41, false);
    app.dispatch(nodes(&app, "selected")[0], Event::Activate)
        .unwrap();
    show(20, 41, false);
    app.dispatch(nodes(&app, "ts-toggle")[0], Event::Activate)
        .unwrap();
    assert!(
        events.get_untracked()
            == [
                Action::TermSuggest(19, 39),
                Action::TermSuggest(19, 41),
                Action::TermSuggestDetails(20),
            ]
    );
    set(state, None);
    app.flush().unwrap();
    assert!(nodes(&app, "term-suggest").is_empty());
}

fn bounds(app: &glory::App, id: NodeId) -> Rect {
    let (tx, rx) = std::sync::mpsc::channel();
    app.scope()
        .request(Query::Bounds(id), move |result| {
            if let Ok(QueryValue::Bounds(r)) = result {
                let _ = tx.send(r);
            }
        })
        .unwrap();
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    rx.try_recv().unwrap()
}

#[test]
fn narrow_footer_prioritizes_enter_action_and_never_offers_running_a_partial_choice() {
    let app = glory::App::memory();
    let state = app.scope().cage(None);
    app.mount(view().fill(overlay(state, |_| {}))).unwrap();
    for (run, partial, hint) in [
        (true, false, "Enter Run"),
        (false, false, "Enter Insert"),
        (true, true, "Tab Insert"),
    ] {
        let mut data = TermSuggest::new(
            7,
            rect(20., 400., 95., 95.),
            Metrics::default(),
            (0, 0),
            0.,
            &examples(),
            Some(1),
            partial,
            false,
        )
        .unwrap();
        assert!(data.footer && !data.run_on_enter);
        data.run_on_enter = run;
        set(state, Some(data));
        app.flush().unwrap();
        assert!(nodes(&app, "ts-toggle").is_empty());
        assert!(nodes(&app, "ts-position").is_empty());
        let footer = nodes(&app, "ts-footer")[0];
        assert_eq!(
            app.tree()
                .node(footer)
                .unwrap()
                .descriptor
                .view()
                .name
                .as_deref(),
            Some(hint)
        );
    }
}

#[test]
fn rendered_popup_matches_the_native_hit_box_and_repaints_selection() {
    let win = WindowApp::new();
    win.renderer().set_viewport(760, 480, 1.).unwrap();
    win.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/terminal.css")
    ));
    let app = win.app();
    let state = app.scope().cage(None);
    win.mount(
        view()
            .class("workbench")
            .fill(widget(state, Bus::for_ui_tests())),
    )
    .unwrap();
    let render = |index, grid, run| {
        let mut data = TermSuggest::new(
            8,
            grid,
            Metrics::new(14.),
            (8, 6),
            0.,
            &examples(),
            Some(index),
            false,
            true,
        )
        .unwrap();
        data.run_on_enter = run;
        let expected = data.bounds;
        set(state, Some(data));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let popup = bounds(app, nodes(app, "term-suggest")[0]);
        assert!((popup.x - expected.x).abs() <= 1. && (popup.y - expected.y).abs() <= 1.);
        assert!(
            (popup.width - expected.width).abs() <= 1.
                && (popup.height - expected.height).abs() <= 1.
        );
        for class in ["ts-row", "ts-details", "ts-toggle"] {
            let ids = nodes(app, class);
            assert!(!ids.is_empty());
            for id in ids {
                let r = bounds(app, id);
                assert!(r.width > 12. && r.height > 13., "{class} {r:?}");
                assert!(
                    r.x >= popup.x && r.x + r.width <= popup.x + popup.width + 1.,
                    "{class} {r:?}"
                );
                assert!(
                    r.y >= popup.y && r.y + r.height <= popup.y + popup.height + 1.,
                    "{class} {r:?}"
                );
            }
        }
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        raster.pixels().to_vec()
    };
    let grid = rect(102., 174., 585., 266.);
    let inline = render(0, grid, false);
    assert_eq!(nodes(app, "prediction").len(), 1);
    let pixels = render(2, grid, false);
    let row = bounds(app, nodes(app, "selected")[0]);
    let run = render(2, grid, true);
    let footer = bounds(app, nodes(app, "run")[0]);
    let hint = ((footer.y as usize + 9) * 760 + footer.x as usize + 3) * 4;
    assert_ne!(&pixels[hint..hint + 4], &run[hint..hint + 4]);
    let moved = render(3, grid, false);
    let p = ((row.y as usize + 7) * 760 + row.x as usize + 4) * 4;
    assert_ne!(&pixels[p..p + 4], &moved[p..p + 4]);
    assert_eq!(&pixels[0..4], &moved[0..4]);
    if let Some(dir) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        use std::io::Write;
        let dir = std::path::PathBuf::from(dir);
        for (name, raster) in [
            ("suggest.rgba", &pixels),
            ("suggest-inline.rgba", &inline),
            ("suggest-run.rgba", &run),
        ] {
            std::fs::File::create_new(dir.join(name))
                .unwrap()
                .write_all(raster)
                .unwrap();
        }
    }
    render(1, rect(550., 166., 170., 260.), true);
}
