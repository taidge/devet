use super::*;
use crate::viewport;
use glory::apace::shell::WindowApp;
use glory::render::{Event, NodeId, Props, Query, QueryValue, Rect};
use std::sync::mpsc;

enum Match<'a> {
    Name(&'a str),
    Text(&'a str),
    Editor,
}

fn lookup(app: &glory::App, target: Match<'_>) -> Option<NodeId> {
    let tree = app.tree();
    let mut pending = tree.roots().to_vec();
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        let descriptor = node.descriptor.view();
        let found = match &target {
            Match::Name(name) => descriptor.name.as_deref() == Some(*name),
            Match::Text(label) => matches!(descriptor.props, Props::Text(t) if t.content == *label),
            Match::Editor => descriptor
                .classes
                .iter()
                .any(|class| class == "dv-viewport"),
        };
        if found {
            return Some(id);
        }
        pending.extend_from_slice(&node.children);
    }
    None
}

fn named(app: &glory::App, name: &str) -> NodeId {
    lookup(app, Match::Name(name)).unwrap_or_else(|| panic!("Missing {name}"))
}

fn grid_content(app: &glory::App) -> Option<NodeId> {
    lookup(app, Match::Editor)
}

fn shows(app: &glory::App, text: &str) -> bool {
    lookup(app, Match::Text(text)).is_some()
}

#[test]
fn focus_action_tracks_editor_and_is_unavailable_during_loading_or_errors() {
    let app = glory::App::memory();
    let peek = PeekUi::new(app.scope());
    let actions = app.scope().cage(Vec::new());
    app.mount(
        view().fill(peek.focus_button(move |action| actions.revise(|list| list.push(action)))),
    )
    .unwrap();
    let id = named(&app, "Toggle Hierarchy Focus");
    let click = || {
        app.flush().unwrap();
        assert_eq!(named(&app, "Toggle Hierarchy Focus"), id);
        app.dispatch(id, Event::Activate).unwrap();
    };
    click();
    set(peek.message, "Reading source…".into());
    set(peek.ready, true);
    click();
    assert!(actions.get_untracked().is_empty());
    let button = |label: &str, enabled: bool| matches!(app.tree().node(id).unwrap().descriptor.view().props, Props::Button(b) if b.label==label && b.enabled==enabled);
    assert!(button("Editor", false));
    set(peek.message, String::new());
    click();
    set(peek.editing, true);
    click();
    assert!(button("Tree", true));
    set(peek.editing, false);
    set(peek.message, "Source unavailable".into());
    click();
    assert!(actions.get_untracked() == vec![Action::Cmd("hierarchyFocus".into()); 2]);
}

fn settle(app: &glory::App) {
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
}

fn rect(app: &glory::App, id: NodeId) -> Rect {
    let (tx, rx) = mpsc::channel();
    app.scope()
        .request(Query::Bounds(id), move |result| {
            if let Ok(QueryValue::Bounds(bounds)) = result {
                tx.send(bounds).unwrap();
            }
        })
        .unwrap();
    settle(app);
    rx.try_recv().unwrap()
}

fn sample(epoch: u64) -> HierarchyRow {
    HierarchyRow {
        epoch,
        id: 1,
        name: "caller".into(),
        detail: "src/lib.rs:2:4".into(),
        depth: 1,
        active: true,
        expanded: false,
        busy: false,
        leaf: false,
        deprecated: false,
        error: false,
    }
}

#[test]
fn native_grid_is_exactly_the_editor_area_and_stays_measurable_while_loading() {
    for width in [480, 1000] {
        let win = WindowApp::new();
        win.renderer().set_viewport(width, 720, 1.).unwrap();
        win.renderer().set_css(&format!(
            "{}\n{}\n{}\n{}",
            include_str!("../ui/workbench.css"),
            viewport::CSS,
            include_str!("../ui/hover.css"),
            include_str!("../ui/hierarchy.css"),
        ));
        let app = win.app();
        let peek = PeekUi::new(app.scope());
        let icons = app.scope().cage(product::Style::default());
        let kind = app.scope().cage(String::from("hierarchy"));
        set(peek.title, "Call Hierarchy".into());
        set(peek.summary, "Incoming calls".into());
        set(
            peek.location,
            "very/long/example/目录/src/lib.rs:2:4".into(),
        );
        set(peek.switch, "Outgoing".into());
        set(peek.multiple, true);
        set(peek.sites, "1 / 2".into());
        set(peek.message, "Reading source…".into());
        set(peek.ready, true);
        set(peek.rows, vec![sample(1)]);
        win.mount(
            view()
                .class("workbench")
                .fill(peek.widget(&Bus::for_ui_tests(), kind, icons)),
        )
        .unwrap();
        settle(app);
        let node = peek.grid.get_untracked().unwrap();
        assert_eq!(node, named(app, "Hierarchy Preview"));
        let tree = peek.tree.get_untracked().unwrap();
        assert_eq!(tree, named(app, "Hierarchy Results"));
        let grid = rect(app, node);
        let results = rect(app, tree);
        let toggle = rect(app, named(app, "Toggle Hierarchy Focus"));
        assert!(grid.width > 200. && grid.height > 120.);
        assert!((grid.y - results.y - 27.).abs() <= 1.);
        assert!((grid.y + grid.height - results.y - results.height).abs() <= 1.);
        assert!(grid.x + grid.width <= results.x + 1.);
        assert!(toggle.width >= 48. && toggle.height >= 20.);
        assert!(toggle.x + toggle.width <= results.x && toggle.y + toggle.height <= grid.y);
        assert_eq!(grid_content(app), None);
        assert!(shows(app, "Reading source…"));
        for name in [
            "Switch direction (Tab)",
            "Show hierarchy for selected symbol (Shift+Enter)",
            "Open definition (F12)",
            "Open preview location (Enter)",
            "Close hierarchy (Esc)",
            "Previous call site (Shift+F4)",
            "Next call site (F4)",
            "Toggle caller",
        ] {
            named(app, name);
        }
        let old_row = named(app, "Preview caller");
        let mut tabs = crate::model::Tabs::default();
        tabs.open(
            "lib.rs".into(),
            "fn target() {}\nfn caller() { target() }\n".into(),
        );
        let doc = tabs.current().unwrap();
        let mut edit = crate::kernel::Editor::default();
        edit.jump(doc, 2, 4, false);
        peek.editor
            .render(doc, &mut edit, grid.width, grid.height, true, true, false);
        set(peek.message, String::new());
        set(peek.editing, true);
        settle(app);
        let inner = grid_content(app).unwrap();
        assert_eq!(rect(app, inner), grid);
        assert!(shows(app, "target") && !shows(app, "Reading source…"));
        assert_eq!(
            peek.editor.caret(),
            Some((viewport::x(3), viewport::TOP + viewport::LINE))
        );
        assert_eq!(named(app, "Preview caller"), old_row);

        let hover = peek.editor.hover;
        assert!(lookup(app, Match::Name("Editor Hover")).is_none());
        let area = Rect {
            x: 16.,
            y: 54.,
            width: 204.,
            height: 92.,
        };
        hover.show(
            area,
            "Rust".into(),
            vec![
                (0, "hover-code", "fn caller()".into()),
                (1, "", "Calls target.".into()),
            ],
        );
        settle(app);
        let overlay = named(app, "Editor Hover");
        assert_eq!(hover.node.get_untracked(), Some(overlay));
        assert!(shows(app, "fn caller()") && shows(app, "Calls target."));
        let shown = rect(app, overlay);
        assert!((shown.x - grid.x - area.x).abs() <= 1.);
        assert!((shown.y - grid.y - area.y).abs() <= 1.);
        assert!((shown.width - area.width).abs() <= 1.);
        assert!((shown.height - area.height).abs() <= 1.);
        assert!(shown.x + shown.width <= results.x);
        assert_eq!(rect(app, inner), grid);
        hover.clear();
        settle(app);
        assert!(lookup(app, Match::Name("Editor Hover")).is_none());
        assert!(!shows(app, "Calls target."));
        assert_eq!(rect(app, inner), grid);

        let local = Rect {
            x: 0.,
            y: 0.,
            width: grid.width,
            height: grid.height,
        };
        peek.popup
            .place(local, 100., grid.height - viewport::LINE, 1);
        set(
            peek.popup.rows,
            vec![Item {
                label: "hierarchy_suggestion".into(),
                detail: "fn()".into(),
                icon: "symbol".into(),
                action: Action::Pick(88, 4),
                depth: 0,
                active: true,
            }],
        );
        settle(app);
        let popup = rect(app, named(app, "Embedded Suggestions"));
        let hit = peek.popup.bounds.get_untracked();
        assert!((popup.y - grid.y - hit.y).abs() <= 1.);
        assert!((popup.x - grid.x - hit.x).abs() <= 1.);
        assert!(popup.y + popup.height <= grid.y + grid.height - viewport::LINE);
        assert!(popup.x + popup.width <= results.x);
        assert_eq!(rect(app, node), grid);
        let candidate = named(app, "hierarchy_suggestion");
        set(peek.popup.rows, vec![]);
        settle(app);
        assert!(!app.dispatch(candidate, Event::Activate).unwrap());
        set(peek.rows, vec![sample(2)]);
        set(peek.multiple, false);
        set(peek.editing, false);
        peek.editor
            .render(doc, &mut edit, grid.width, grid.height, false, false, false);
        settle(app);
        assert!(!app.dispatch(old_row, Event::Activate).unwrap());
        assert_eq!(grid_content(app), Some(inner));
        assert_eq!(peek.editor.caret(), None);
        set(peek.message, "Cannot open this source.".into());
        settle(app);
        assert!(shows(app, "Cannot open this source.") && !shows(app, "target"));
        assert_eq!(grid_content(app), None);
        assert_eq!(peek.grid.get_untracked(), Some(node));
        assert_eq!(rect(app, node), grid);
    }
}
