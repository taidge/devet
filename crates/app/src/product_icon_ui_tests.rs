use super::*;
use crate::file_icon_ui::{Provider, resource_limits};
use devet_config::theme::extensions::{
    Catalog,
    product::{Glyph, ProductTheme, registered},
};
use glory::{
    apace::{Config, Raster, shell::WindowApp},
    render::{Query, QueryValue},
};
use std::sync::{Arc, mpsc};

fn mount(win: &WindowApp, height: u32) -> Ui {
    win.renderer().set_viewport(360, height, 1.).unwrap();
    win.renderer().set_css(include_str!("../ui/workbench.css"));
    let ui = Ui::new(win.app().scope());
    set(ui.layout, "workbench explorer".into());
    let bus = Bus::for_ui_tests();
    let tool = toolbar(ui.product_icons);
    win.mount(view().class(ui.layout).fill(view().class("body").fill((
        activity_bar(ui, &bus),
        view().class("top").fill((
            tool(&bus, "search", "Find a Test", "testsFilter"),
            match_options(ui, &bus, false),
        )),
    ))))
    .unwrap();
    ui
}

fn nodes(win: &WindowApp, class: &str) -> Vec<NodeId> {
    let tree = win.app().tree();
    let mut pending = tree.roots().to_vec();
    let mut found = vec![];
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().classes.iter().any(|c| c == class) {
            found.push(id);
        }
        pending.extend_from_slice(&node.children);
    }
    found
}

fn render(win: &WindowApp) -> Vec<u8> {
    for _ in 0..4 {
        win.app().pump().unwrap();
    }
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = Raster::new();
    raster.draw(win.renderer()).unwrap();
    raster.pixels().to_vec()
}

#[test]
fn short_activity_bar_scrolls_and_preserves_names_and_buttons_when_fonts_are_missing() {
    let win = WindowApp::with_config(Config::default());
    let ui = mount(&win, 205);
    render(&win);
    let rail = nodes(&win, "rail")[0];
    let button = nodes(&win, "i-extensions")[0];
    assert_eq!(
        win.app()
            .tree()
            .node(button)
            .unwrap()
            .descriptor
            .view()
            .name
            .as_deref(),
        Some("Extensions (Ctrl+Shift+X)")
    );
    let (tx, rx) = mpsc::channel();
    win.app()
        .scope()
        .request(Query::ScrollMetrics(rail), move |reply| {
            if let Ok(QueryValue::ScrollMetrics(metrics)) = reply {
                tx.send((metrics.content_height, metrics.viewport_height))
                    .unwrap();
            }
        })
        .unwrap();
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let (height, viewport) = rx.try_recv().unwrap();
    assert!(height > viewport && viewport > 0.);
    let mut missing = ProductTheme::default();
    missing.definitions.insert(
        "extensions".into(),
        Glyph {
            font: 0,
            character: 'A',
        },
    );
    set(
        ui.product_icons,
        product::Style {
            theme: Some(Arc::new(missing)),
            ..Default::default()
        },
    );
    render(&win);
    assert!(nodes(&win, "product-icon").is_empty());
    assert_eq!(nodes(&win, "i-extensions"), [button]);
    win.app().dispatch(button, Event::Activate).unwrap();
    for command in [
        "explorer",
        "search",
        "scm",
        "debug",
        "workbench.view.extensions",
        "testsView",
        "problems",
        "terminal",
        "commands",
    ] {
        assert!(registered(product::tool_id("", command, true)), "{command}");
    }
}

fn fixture() -> Option<ProductTheme> {
    if let Some(path) = std::env::var_os("DEVET_TEST_PRODUCT_ICONS") {
        let catalog = Catalog::scan(&[PathBuf::from(path)]);
        return Some(ProductTheme::load(&catalog, "fixture-icons").unwrap());
    }
    let path = std::env::var_os("DEVET_TEST_ICON_WOFF2")?;
    let mut theme = ProductTheme::default();
    theme
        .fonts
        .push(vec![Arc::from(std::fs::read(path).unwrap())]);
    for (name, character) in [
        ("explorer-view-icon", '\u{eaa4}'),
        ("source-control", '\u{eaf2}'),
        ("search", '\u{eb59}'),
        ("extensions", '\u{ea79}'),
    ] {
        theme
            .definitions
            .insert(name.into(), Glyph { font: 0, character });
    }
    Some(theme)
}

#[test]
fn product_font_repaints_native_activity_and_shared_buttons_without_losing_targets() {
    let Some(theme) = fixture() else { return };
    let win = WindowApp::with_config(Config {
        provider: Some(Arc::new(Provider)),
        resources: resource_limits(),
        ..Default::default()
    });
    let ui = mount(&win, 585);
    let original = render(&win);
    let buttons = nodes(&win, "tool");
    let extensions = nodes(&win, "i-extensions")[0];
    let style = product::Style {
        theme: Some(Arc::new(theme)),
        activity: [255, 9, 16, 255],
        inactive: [5, 242, 15, 255],
        foreground: [9, 34, 255, 255],
        ..Default::default()
    };
    set(ui.product_icons, style);
    let themed = render(&win);
    for class in [
        "pi-explorer-view-icon",
        "pi-extensions-view-icon",
        "pi-source-control-view-icon",
        "pi-search",
    ] {
        assert_eq!(nodes(&win, class).len(), 1, "{class}");
    }
    // The fixture's search glyph overrides a toolbar action. The search
    // view refers to search-large, not search, and keeps its default.
    assert!(nodes(&win, "pi-search-view-icon").is_empty());
    let pixels = |rgba: &[u8], area: std::ops::Range<usize>, channel: usize| {
        rgba.chunks_exact(4)
            .enumerate()
            .filter(|(n, p)| {
                area.contains(&(n / 360))
                    && (*n % 360 < 52) == (channel != 2)
                    && p[channel] > 110
                    && (0..3).all(|i| i == channel || p[i] < 90)
            })
            .count()
    };
    assert_eq!(pixels(&original, 5..52, 0), 0);
    assert!(pixels(&themed, 5..52, 0) > 0, "active explorer");
    assert!(pixels(&themed, 99..146, 1) > 0, "inactive SCM");
    assert!(pixels(&themed, 0..46, 2) > 0, "toolbar search");
    assert_eq!(nodes(&win, "tool"), buttons);
    win.app().dispatch(extensions, Event::Activate).unwrap();

    set(ui.layout, "workbench scm".into());
    let active = render(&win);
    assert!(pixels(&active, 5..52, 1) > 0, "inactive explorer");
    assert!(pixels(&active, 99..146, 0) > 0, "active SCM");
    set(ui.product_icons, product::Style::default());
    render(&win);
    assert!(nodes(&win, "product-icon").is_empty());
    assert_eq!(nodes(&win, "tool"), buttons);
    win.app().dispatch(extensions, Event::Activate).unwrap();
}

#[test]
fn live_activity_badges_repaint_with_theme_and_leave_button_targets_mounted() {
    let win = WindowApp::with_config(Config {
        provider: Some(Arc::new(Provider)),
        resources: resource_limits(),
        ..Default::default()
    });
    let ui = mount(&win, 585);
    let empty = render(&win);
    let buttons = nodes(&win, "tool");
    assert!(nodes(&win, "activity-badge").is_empty());
    set(
        ui.product_icons,
        product::Style {
            badge: [254, 229, 20, 255],
            ..Default::default()
        },
    );
    set(ui.activity.changes, 1001);
    set(ui.activity.debugging, true);
    set(ui.activity.tests, TestBadge::Running);
    set(
        ui.tabs,
        vec![Tab {
            id: 1,
            title: "unsaved".into(),
            path: None,
            language: String::new(),
            active: true,
            dirty: true,
        }],
    );
    let running = render(&win);
    assert_eq!(nodes(&win, "activity-badge").len(), 4);
    let blue = |p: &[u8]| p[0] < 20 && p[1] > 90 && p[1] < 145 && p[2] > 195;
    for top in [5, 99, 146, 240] {
        let count = running
            .chunks_exact(4)
            .enumerate()
            .filter(|(i, p)| (top + 22..top + 44).contains(&(*i / 360)) && *i % 360 < 52 && blue(p))
            .count();
        assert!(count > 35, "missing activity background at {top}: {count}");
    }
    let due = crate::spinning_icon::deadline().unwrap();
    assert!(crate::spinning_icon::tick(
        due + std::time::Duration::from_millis(350)
    ));
    let next = render(&win);
    assert!(
        running[240 * 360 * 4..287 * 360 * 4] != next[240 * 360 * 4..287 * 360 * 4],
        "rotation must change visible pixels"
    );
    let ink = |p: &[u8]| p[0] > 170 && p[1] > 160 && p[2] < 85;
    assert!(next.chunks_exact(4).any(ink));
    set(
        ui.product_icons,
        product::Style {
            badge: [255, 10, 20, 255],
            ..Default::default()
        },
    );
    let red = render(&win);
    assert!(!red.chunks_exact(4).any(ink));
    assert!(
        red.chunks_exact(4)
            .any(|p| p[0] > 170 && p[1] < 70 && p[2] < 85)
    );
    set(ui.activity.tests, TestBadge::Count(1, "failed tests"));
    render(&win);
    assert_eq!(nodes(&win, "activity-badge").len(), 4);
    assert!(crate::spinning_icon::deadline().is_none());
    set(ui.activity.changes, 0);
    set(ui.activity.debugging, false);
    set(ui.activity.tests, TestBadge::None);
    set(ui.tabs, vec![]);
    let cleared = render(&win);
    assert!(nodes(&win, "activity-badge").is_empty());
    assert_eq!(nodes(&win, "tool"), buttons);
    assert!(
        cleared == empty,
        "removing badges must restore the original activity bar"
    );
    win.app()
        .dispatch(nodes(&win, "i-testing")[0], Event::Activate)
        .unwrap();
}
