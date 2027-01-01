use super::*;
use devet_search_document::Config;
use glory::render::{Event, NodeId};
use wingy::keyboard::ModifiersState as M;

fn key(code: KeyCode, logical: Key) -> KeyEvent {
    KeyEvent {
        physical_key: PhysicalKey::Code(code),
        key_without_modifiers: logical.clone(),
        logical_key: logical,
        text: None,
        text_with_all_modifiers: None,
        location: wingy::keyboard::KeyLocation::Standard,
        state: ElementState::Pressed,
        repeat: false,
    }
}

#[test]
fn search_shortcuts_are_scoped_to_the_visible_input_or_result() {
    let enter = key(KeyCode::Enter, Key::Named(K::Enter));
    let open = |mods, focus| search_editor_shortcut(&enter, mods, focus);
    assert_eq!(
        open(M::CONTROL | M::SHIFT, Focus::Search),
        Some("search.action.openInEditor")
    );
    assert_eq!(
        open(M::ALT, Focus::Include),
        Some("search.action.openInEditor")
    );
    assert_eq!(open(M::default(), Focus::SearchReplace), None);
    assert_eq!(
        open(M::default(), Focus::EditorQuery),
        Some("rerunSearchEditorSearch")
    );
    assert_eq!(open(M::CONTROL, Focus::EditorQuery), None);
    assert_eq!(open(M::SHIFT, Focus::EditorQuery), None);
    assert_eq!(open(M::default(), Focus::Code), Some("searchEditor.open"));
    assert_eq!(open(M::META, Focus::Code), Some("searchEditor.openSide"));
    for other in [Focus::Find, Focus::Outline, Focus::Terminal, Focus::Commit] {
        assert_eq!(open(M::default(), other), None);
    }
    let up = key(KeyCode::ArrowUp, Key::Named(K::ArrowUp));
    assert_eq!(
        search_editor_shortcut(&up, M::default(), Focus::EditorExclude),
        Some("searchEditor.historyPrevious")
    );
    assert_eq!(
        search_editor_shortcut(&up, M::default(), Focus::EditorContext),
        Some("searchEditor.moreContext")
    );
    assert_eq!(search_editor_shortcut(&up, M::default(), Focus::Code), None);
    let next = key(KeyCode::F4, Key::Named(K::F4));
    assert_eq!(
        search_editor_shortcut(&next, M::SHIFT, Focus::Code),
        Some("searchEditor.previous")
    );
    let delete = key(KeyCode::Backspace, Key::Named(K::Backspace));
    assert_eq!(
        search_editor_shortcut(&delete, M::SHIFT | M::CONTROL, Focus::Code),
        Some("search.searchEditor.action.deleteFileResults")
    );
    assert_eq!(
        search_editor_tab(Focus::EditorContext, false, false),
        Focus::Code
    );
    assert_eq!(
        search_editor_tab(Focus::EditorContext, true, false),
        Focus::EditorInclude
    );
    assert_eq!(
        search_editor_tab(Focus::EditorExclude, true, true),
        Focus::EditorInclude
    );
}

fn named(app: &glory::App, name: &str) -> NodeId {
    let tree = app.tree();
    let mut nodes = tree.roots().to_vec();
    while let Some(id) = nodes.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().name.as_deref() == Some(name) {
            return id;
        }
        nodes.extend_from_slice(&node.children);
    }
    panic!("Missing {name}");
}

fn bounds(app: &glory::App, node: NodeId) -> Rect {
    let (tx, rx) = mpsc::channel();
    app.scope()
        .request(Query::Bounds(node), move |reply| {
            if let Ok(QueryValue::Bounds(rect)) = reply {
                tx.send(rect).unwrap();
            }
        })
        .unwrap();
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    rx.try_recv().unwrap()
}

#[test]
fn narrow_editor_and_sidebar_mount_distinct_inputs_and_dispatch_actions() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(740, 640, 1.).unwrap();
    let mut host = WindowHost::new(create(&win, dir.path()));
    let cfg = Config {
        details: true,
        context: 3,
        include: "src/**".into(),
        ..Config::default()
    };
    host.app.panel = "searching".into();
    host.app.tabs.new_search(cfg.clone(), "");
    host.app.show(None);
    let ui = host.app.ui;
    let bar = ui.search_editor;
    win.mount(ui::workbench(ui, host.app.bus.clone())).unwrap();
    let app = win.app();
    let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    assert_eq!(bar.config(), cfg);
    let code = bounds(app, ui.code.get_untracked().unwrap());
    for (focus, name) in [
        (Focus::EditorQuery, "Search Editor Query"),
        (Focus::EditorInclude, "Search Editor Include"),
        (Focus::EditorExclude, "Search Editor Exclude"),
        (Focus::EditorContext, "Search Editor Context Lines"),
    ] {
        let id = bar.node(focus).get_untracked().unwrap();
        assert_eq!(id, named(app, name));
        let r = bounds(app, id);
        assert!(
            r.x >= code.x - 1. && r.x + r.width <= 741. && r.width >= 30.,
            "{r:?}"
        );
        assert!(
            r.height >= 20. && r.y + r.height <= code.y + 1.,
            "{r:?} {code:?}"
        );
    }
    let tab = key(KeyCode::Tab, Key::Named(K::Tab));
    host.app.focus(Focus::EditorQuery);
    for focus in [
        Focus::EditorContext,
        Focus::EditorInclude,
        Focus::EditorExclude,
        Focus::Code,
    ] {
        assert!(host.key(&tab));
        assert_eq!(host.app.focus, focus);
    }
    host.app.focus(Focus::EditorQuery);
    host.mods = M::CONTROL;
    assert!(!host.key(&key(KeyCode::Enter, Key::Named(K::Enter))));
    host.mods = M::default();
    assert!(host.key(&key(KeyCode::Escape, Key::Named(K::Escape))));
    assert_eq!(host.app.focus, Focus::Code);

    for (label, cmd) in [
        (
            "Open in Search Editor (Ctrl+Shift+Enter)",
            "search.action.openInEditor",
        ),
        (
            "New Search Editor from View",
            "search.action.openNewEditorFromView",
        ),
        ("Toggle Search Details", "searchEditor.details"),
        ("Run Search", "rerunSearchEditorSearch"),
        ("Next Search Result (F4)", "searchEditor.next"),
        ("Cancel Search", "searchEditor.cancel"),
    ] {
        if cmd == "searchEditor.cancel" {
            bar.show(Some(&cfg), "Searching…", true);
            settle();
        }
        app.dispatch(named(app, label), Event::Activate).unwrap();
        settle();
        assert!(
            host.app
                .rx
                .try_iter()
                .any(|msg| matches!(msg, Message::Action(Action::Cmd(id)) if id == cmd))
        );
    }
}

#[test]
fn double_click_requires_same_document_and_no_drag() {
    use wingy::event::ButtonSource;
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let path = root.join("example.txt");
    std::fs::write(&path, "abc\n").unwrap();
    let win = WindowApp::new();
    let mut host = WindowHost::new(create(&win, &root));
    host.app.bounds = Rect {
        x: 20.,
        y: 45.,
        width: 500.,
        height: 320.,
    };
    host.app
        .tabs
        .new_search(Config::default(), "example.txt:\n  1: abc\n");
    host.app.show(None);
    let x = host.app.bounds.x + viewport::x(5) + 1.;
    let y = host.app.bounds.y + viewport::TOP + 1.5 * viewport::LINE;
    let pointer = |state, x: f64| WindowEvent::PointerButton {
        device_id: None,
        primary: true,
        state,
        position: (x, y).into(),
        button: ButtonSource::Mouse(MouseButton::Left),
        is_macos_activation_click: false,
    };
    let down = pointer(ElementState::Pressed, x);
    let up = pointer(ElementState::Released, x);
    assert!(host.intercept(&down, 1.));
    assert!(host.intercept(&up, 1.));
    assert!(host.intercept(&down, 1.));
    assert!(host.intercept(&pointer(ElementState::Released, x + 40.), 1.));
    assert!(host.app.is_search_editor());
    host.clicks.last = None;
    for _ in 0..2 {
        assert!(host.intercept(&down, 1.));
        assert!(host.intercept(&up, 1.));
    }
    assert_eq!(host.app.tabs.current().unwrap().path.as_ref(), Some(&path));
}
