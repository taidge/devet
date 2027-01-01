use super::*;
use crate::file_icon_ui::{Mode, Provider, Style as Icons, resource_limits};
use devet_config::theme::{Preset, extensions::icons::IconEntry};
use glory::apace::{Config, Raster, shell::WindowApp};
use std::{fs, path::Path, sync::Arc};

fn theme(dir: &Path, fill: &str, hide_arrows: bool) -> Icons {
    let entry = IconEntry {
        id: "samples".into(),
        label: "Samples".into(),
        description: String::new(),
        extension: "local.samples".into(),
        root: dir.to_owned(),
        path: dir.join("icons.json"),
    };
    let svg = |color: &str| {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="{color}"/></svg>"#
        )
    };
    fs::write(dir.join("file.svg"), svg(fill)).unwrap();
    fs::write(dir.join("dir.svg"), svg("#c63efd")).unwrap();
    fs::write(dir.join("root.svg"), svg("#f07525")).unwrap();
    let json = serde_json::json!({
        "iconDefinitions": {
            "file": {"iconPath":"file.svg"},
            "dir": {"iconPath":"dir.svg"},
            "project": {"iconPath":"root.svg"}
        },
        "languageIds":{"rust":"file"},
        "folderExpanded":"dir",
        "rootFolder":"file",
        "rootFolderExpanded":"project",
        "hidesExplorerArrows":hide_arrows,
    });
    fs::write(&entry.path, json.to_string()).unwrap();
    Icons {
        mode: Mode::Theme(Arc::new(entry.compile().unwrap())),
        preset: Preset::Dark,
        foreground: [240, 240, 240, 255],
    }
}

fn nodes(win: &WindowApp, class: &str) -> Vec<NodeId> {
    let tree = win.app().tree();
    let mut pending = tree.roots().to_vec();
    let mut found = Vec::new();
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if node
            .descriptor
            .view()
            .classes
            .iter()
            .any(|name| name == class)
        {
            found.push(id);
        }
        pending.extend_from_slice(&node.children);
    }
    found
}

fn render(win: &WindowApp) -> Vec<u8> {
    // Image request, resource completion and the corresponding native layout.
    for _ in 0..4 {
        win.app().pump().unwrap();
    }
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = Raster::new();
    raster.draw(win.renderer()).unwrap();
    raster.pixels().to_vec()
}

#[test]
fn native_tree_tabs_and_root_repaint_real_svg_icons_without_replacing_buttons() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let win = WindowApp::with_config(Config {
        provider: Some(Arc::new(Provider)),
        resources: resource_limits(),
        ..Default::default()
    });
    win.renderer().set_viewport(480, 210, 1.).unwrap();
    win.renderer().set_css(include_str!("../ui/workbench.css"));
    let ui = Ui::new(win.app().scope());
    let bus = Bus::for_ui_tests();
    let path = root.join("main.rs");
    set(ui.tree_root, root.clone());
    set(
        ui.tabs,
        vec![Tab {
            id: 1,
            path: Some(path.clone()),
            title: "main.rs (missing)".into(),
            language: "rust".into(),
            active: true,
            dirty: false,
        }],
    );
    set(
        ui.tree,
        vec![
            Item {
                label: "src".into(),
                detail: String::new(),
                icon: "expanded".into(),
                action: Action::Toggle(root.join("src")),
                depth: 0,
                active: false,
            },
            Item {
                label: "main.rs".into(),
                detail: String::new(),
                icon: "rust".into(),
                action: Action::Open(path, None),
                depth: 0,
                active: true,
            },
        ],
    );
    win.mount(
        view().class("workbench").fill((
            view()
                .class("strip")
                .fill(view().class("tabs").fill(tabs(ui, &bus))),
            sapid::button()
                .unstyled()
                .class("project")
                .name("Toggle project")
                .fill((
                    file_icon_ui::root(ui.file_icons, ui.tree_root, ui.layout),
                    text().content("Sample"),
                )),
            explorer_tree(ui, &bus),
        )),
    )
    .unwrap();
    render(&win);
    let buttons = nodes(&win, "item");
    assert_eq!(buttons.len(), 2);
    assert_eq!(nodes(&win, "glyph").len(), 4);
    let colors =
        |pixels: &[u8], color: [u8; 4]| pixels.chunks_exact(4).filter(|p| *p == color).count();
    let red = [231, 28, 79, 255];
    set(ui.file_icons, theme(&root, "#e71c4f", false));
    let pixels = render(&win);
    assert_eq!(nodes(&win, "file-icon").len(), 4);
    assert_eq!(nodes(&win, "file-twistie").len(), 2);
    assert!(
        colors(&pixels, red) > 300,
        "file and tab should both render"
    );
    assert!(
        colors(&pixels, [198, 62, 253, 255]) > 120,
        "expanded folder"
    );
    assert!(colors(&pixels, [240, 117, 37, 255]) > 120, "workspace root");
    // An expanded project uses rootFolderExpanded, falling back to
    // folderExpanded before considering the collapsed rootFolder.
    set(ui.layout, "folded".to_owned());
    let collapsed = render(&win);
    assert_eq!(colors(&collapsed, [240, 117, 37, 255]), 0);
    assert!(colors(&collapsed, red) > colors(&pixels, red) + 120);
    set(ui.layout, String::new());
    set(ui.file_icons, theme(&root, "#21d5be", true));
    let pixels = render(&win);
    assert_eq!(colors(&pixels, red), 0);
    assert!(colors(&pixels, [33, 213, 190, 255]) > 300);
    assert!(nodes(&win, "file-twistie").is_empty());
    set(
        ui.file_icons,
        Icons {
            mode: Mode::None,
            ..Icons::default()
        },
    );
    render(&win);
    assert!(nodes(&win, "file-icon").is_empty());
    assert_eq!(nodes(&win, "file-twistie").len(), 2);
    set(ui.file_icons, Icons::default());
    render(&win);
    assert_eq!(nodes(&win, "glyph").len(), 4);
    assert_eq!(nodes(&win, "item"), buttons);
    win.app().dispatch(buttons[0], Event::Activate).unwrap();
}
