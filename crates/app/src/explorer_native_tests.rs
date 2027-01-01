use super::*;
use glory::render::{ContextPoint, ContextSource, Event, FocusMode, NodeId, Query, QueryValue};
use wingy::event::ButtonSource;
use wingy::keyboard::ModifiersState as M;

fn press(code: KeyCode, logical: Key) -> KeyEvent {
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
fn focus_replay_never_inserts_text_or_runs_shortcuts() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let win = WindowApp::new();
    let mut host = WindowHost::new(create(&win, &root));
    host.app.tabs.open(root.join("held.txt"), "start".into());
    host.app.show(Some((1, 1)));
    let input = |code, logical, text: &str, is_synthetic| {
        let mut event = press(code, logical);
        event.text = Some(text.into());
        event.text_with_all_modifiers = event.text.clone();
        WindowEvent::KeyboardInput {
            device_id: None,
            event,
            is_synthetic,
        }
    };
    let initial = host.app.tabs.current().unwrap().revision;
    for (code, key, text) in [
        (KeyCode::Space, Key::Character(" ".into()), " "),
        (KeyCode::Enter, Key::Named(K::Enter), "\r"),
        (KeyCode::KeyO, Key::Character("o".into()), "o"),
    ] {
        assert!(host.intercept(&input(code, key, text, true), 1.));
    }
    let doc = host.app.tabs.current().unwrap();
    assert_eq!(doc.revision, initial);
    assert_eq!(doc.text, "start");
    assert!(host.intercept(
        &input(KeyCode::KeyO, Key::Character("o".into()), "o", false),
        1.
    ));
    assert_eq!(host.app.tabs.current().unwrap().text, "ostart");
    host.mods = M::CONTROL;
    for synthetic in [true, false] {
        assert!(host.intercept(
            &input(KeyCode::KeyZ, Key::Character("z".into()), "z", synthetic),
            1.
        ));
        assert_eq!(
            host.app.tabs.current().unwrap().text,
            if synthetic { "ostart" } else { "start" }
        );
    }
}

#[test]
fn explorer_shortcuts_preserve_global_bindings() {
    let letter = |code, text: &str| press(code, Key::Character(text.into()));
    let p = letter(KeyCode::KeyP, "p");
    assert_eq!(
        explorer_key(&letter(KeyCode::KeyF, "F"), M::SHIFT | M::ALT, false),
        Some("findInFolder")
    );
    for primary in [M::CONTROL, M::META] {
        assert_eq!(
            explorer_key(&letter(KeyCode::KeyZ, "z"), primary, false),
            Some("explorer.undo")
        );
        assert_eq!(
            explorer_key(&letter(KeyCode::KeyZ, "Z"), primary | M::SHIFT, false),
            Some("explorer.redo")
        );
        assert_eq!(
            explorer_key(&letter(KeyCode::KeyA, "a"), primary, false),
            Some("all")
        );
        assert_eq!(
            explorer_key(&letter(KeyCode::KeyK, "k"), primary, false),
            Some("prefix")
        );
        assert_eq!(
            explorer_key(&letter(KeyCode::KeyC, "c"), primary | M::ALT, false),
            Some("copy")
        );
        assert_eq!(explorer_key(&p, primary, false), None);
        assert_eq!(explorer_key(&p, primary | M::SHIFT, true), None);
        assert_eq!(
            explorer_key(&letter(KeyCode::Space, " "), primary, false),
            Some("space")
        );
    }
    assert_eq!(explorer_key(&p, M::default(), true), Some("relative"));
    assert_eq!(explorer_key(&p, M::default(), false), None);
    let left = press(KeyCode::ArrowLeft, Key::Named(K::ArrowLeft));
    assert_eq!(
        explorer_key(&letter(KeyCode::KeyY, "y"), M::CONTROL, false),
        Some("explorer.redo")
    );
    assert_eq!(
        explorer_key(&letter(KeyCode::KeyZ, "z"), M::CONTROL | M::ALT, false),
        None
    );
    assert_eq!(explorer_key(&left, M::ALT, false), None);
    let f10 = press(KeyCode::F10, Key::Named(K::F10));
    assert_eq!(explorer_key(&f10, M::default(), false), None);
    assert_eq!(explorer_key(&f10, M::CONTROL, false), None);
    assert_eq!(explorer_key(&f10, M::SHIFT, false), Some("menu"));
}

fn node(app: &glory::App, name: &str, class: &str) -> NodeId {
    let tree = app.tree();
    let mut stack = tree.roots().to_vec();
    while let Some(id) = stack.pop() {
        let row = tree.node(id).unwrap();
        let view = row.descriptor.view();
        if view.name.as_deref() == Some(name) && view.classes.iter().any(|c| c == class) {
            return id;
        }
        stack.extend_from_slice(&row.children);
    }
    panic!("Missing {name} with class {class}");
}

fn routed(app: &App) -> Vec<Action> {
    app.rx
        .try_iter()
        .filter_map(|message| match message {
            Message::Action(action @ (Action::File(_) | Action::Toggle(_) | Action::Open(..))) => {
                Some(action)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn tree_routes_one_gesture_and_follows_keyboard_focus() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(840, 405, 1.).unwrap();
    let mut host = WindowHost::new(create(&win, &root));
    let ui = host.app.ui;
    let first = root.join("folder");
    std::fs::create_dir(&first).unwrap();
    for index in 0..30 {
        std::fs::write(root.join(format!("file-{index:02}")), "").unwrap();
    }
    host.app.expanded.insert(root.clone());
    host.app.tree();
    host.app.layout();
    win.mount(ui::workbench(ui, host.app.bus.clone())).unwrap();
    let app = win.app();
    let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let tree = ui.tree_node.get_untracked().unwrap();
    assert_eq!(
        app.tree().node(tree).unwrap().descriptor.view().focus,
        FocusMode::TabStop
    );
    let mouse = |state| WindowEvent::PointerButton {
        device_id: None,
        primary: true,
        state,
        position: (118., 137.).into(),
        button: ButtonSource::Mouse(MouseButton::Left),
        is_macos_activation_click: false,
    };
    let select = |host: &mut WindowHost, name: &str, mods: M, toggle, range| {
        host.mods = mods;
        assert!(!host.intercept(&mouse(ElementState::Pressed), 1.));
        host.mods = M::default();
        assert!(!host.intercept(&mouse(ElementState::Released), 1.));
        app.dispatch(node(app, name, "item"), Event::Activate)
            .unwrap();
        settle();
        let events = routed(&host.app);
        assert!(
            events
                == [Action::File(FileAction::Click(
                    root.join(name),
                    toggle,
                    range
                ))]
        );
        host.app.act(events[0].clone()).unwrap();
        settle();
    };
    select(&mut host, "folder", M::CONTROL, true, false);
    assert!(!host.app.expanded.contains(&first));
    select(&mut host, "file-01", M::META | M::SHIFT, true, true);
    assert!(host.app.tabs.current().is_none());
    assert_eq!(host.app.focus, Focus::Explorer);
    node(app, "folder", "current");
    let target = node(app, "file-01", "tree-focus");
    let from = node(app, "file-01", "current");
    app.dispatch(
        target,
        Event::ContextMenu {
            from,
            source: ContextSource::Pointer,
            point: ContextPoint { x: 118., y: 137. },
        },
    )
    .unwrap();
    settle();
    assert!(routed(&host.app) == [Action::File(FileAction::Menu(root.join("file-01")))]);
    assert!(host.key(&press(KeyCode::End, Key::Named(K::End))));
    settle();
    assert_eq!(ui.tree_focus.get_untracked(), Some(root.join("file-29")));
    node(app, "file-29", "tree-focus");
    let (tx, rx) = mpsc::channel();
    app.scope()
        .request(Query::ScrollMetrics(tree), move |reply| {
            if let Ok(QueryValue::ScrollMetrics(metrics)) = reply {
                tx.send((metrics.y, metrics.viewport_height)).unwrap();
            }
        })
        .unwrap();
    settle();
    let (y, height) = rx.try_recv().unwrap();
    assert!(y > 0. && y + height >= 31. * 27. - 1., "{y}, {height}");
    assert!((ui.tree_offset.get_untracked() - y).abs() < 1.);
    host.mods = M::SHIFT;
    assert!(host.key(&press(KeyCode::F10, Key::Named(K::F10))));
    assert_eq!(ui.palette.get_untracked(), "fileActions");
    let focus = ui.tree_focus.get_untracked();
    host.mods = M::default();
    host.key(&press(KeyCode::ArrowUp, Key::Named(K::ArrowUp)));
    assert_eq!(ui.tree_focus.get_untracked(), focus);
}

#[test]
fn search_folder_key_and_history_keys_stay_in_the_active_input() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let folder = root.join("example");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("demo.txt"), "a").unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1000, 600, 1.).unwrap();
    let mut host = WindowHost::new(create(&win, &root));
    host.app.expanded.insert(root.clone());
    host.app.tree();
    host.app.layout();
    let ui = host.app.ui;
    win.mount(ui::workbench(ui, host.app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    host.app
        .act(Action::File(FileAction::Click(folder, true, false)))
        .unwrap();
    host.mods = M::SHIFT | M::ALT;
    assert!(host.key(&press(KeyCode::KeyF, Key::Character("F".into()))));
    host.mods = M::default();
    settle();
    assert_eq!(host.app.focus, Focus::Search);
    assert_eq!(ui.batch.include.get_untracked(), "./example");
    for query in ["first", "second"] {
        host.app.act(Action::Search(query.into())).unwrap();
        host.app.cmd("searchRefresh").unwrap();
    }
    let up = press(KeyCode::ArrowUp, Key::Named(K::ArrowUp));
    let down = press(KeyCode::ArrowDown, Key::Named(K::ArrowDown));
    assert!(host.key(&up));
    assert_eq!(ui.query.get_untracked(), "first");
    assert!(host.key(&down));
    assert_eq!(ui.query.get_untracked(), "second");
    assert!(host.key(&press(KeyCode::Tab, Key::Named(K::Tab))));
    assert_eq!(host.app.focus, Focus::Include);
    assert!(host.key(&down));
    assert_eq!(ui.batch.include.get_untracked(), "");
    assert_eq!(ui.query.get_untracked(), "second");
    assert!(host.key(&up));
    assert_eq!(ui.batch.include.get_untracked(), "./example");
    settle();
}

#[test]
fn explorer_multiselect_drag_tracks_copy_root_and_cancels_old_clicks() {
    use wingy::event::PointerSource;
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let folder = root.join("target-folder");
    std::fs::create_dir(&folder).unwrap();
    let files = [root.join("a.txt"), root.join("b.txt")];
    for file in &files {
        std::fs::write(file, "test").unwrap();
    }
    let win = WindowApp::new();
    win.renderer().set_viewport(980, 660, 1.).unwrap();
    let mut host = WindowHost::new(create(&win, &root));
    let ui = host.app.ui;
    host.app.expanded.insert(root.clone());
    host.app.tree();
    for file in &files {
        host.app
            .act(Action::File(FileAction::Click(file.clone(), true, false)))
            .unwrap();
    }
    win.mount(ui::workbench(ui, host.app.bus.clone())).unwrap();
    let app = win.app();
    let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    host.app.poll();
    settle();
    host.app.poll();
    let bounds = ui.tree_bounds.get_untracked().expect("mounted scrollport");
    let x = bounds.x + 60.;
    let y = bounds.y + 5. + 13.;
    let button = |state, y| WindowEvent::PointerButton {
        device_id: None,
        primary: true,
        state,
        position: (2. * x, 2. * y).into(),
        button: ButtonSource::Mouse(MouseButton::Left),
        is_macos_activation_click: false,
    };
    let motion = |y| WindowEvent::PointerMoved {
        device_id: None,
        primary: true,
        source: PointerSource::Mouse,
        position: (2. * x, 2. * y).into(),
    };
    let start = button(ElementState::Pressed, y + 27.);
    let end = button(ElementState::Released, y);
    assert!(!host.intercept(&start, 2.));
    host.intercept(&motion(y + 29.), 2.);
    assert!(!ui.tree_suppress.get_untracked());
    assert!(host.intercept(&motion(y), 2.));
    settle();
    assert_eq!(
        ui.tree_drop.get_untracked(),
        Some((Some(folder.clone()), false, 2))
    );
    node(app, "target-folder", "tree-move");
    host.mods = M::ALT;
    assert!(host.intercept(&motion(y + 1.), 2.));
    settle();
    node(app, "target-folder", "tree-copy");
    assert!(host.intercept(&motion(y + 100.), 2.));
    assert_eq!(ui.tree_drop.get_untracked(), Some((None, true, 2)));
    assert!(host.key(&press(KeyCode::Escape, Key::Named(K::Escape))));
    host.mods = M::default();
    assert!(!host.intercept(&end, 2.));
    app.dispatch(node(app, "a.txt", "item"), Event::Activate)
        .unwrap();
    settle();
    assert!(routed(&host.app).is_empty());
    assert_eq!(ui.tree_drop.get_untracked(), None);
    assert!(host.app.review.is_none());
    assert_eq!(host.app.drag_sources(&files[0]), files);

    // A changed tree between pointer-down and release invalidates this drag.
    assert!(!host.intercept(&start, 2.));
    assert!(host.intercept(&motion(y), 2.));
    host.app.index_version += 1;
    assert!(!host.intercept(&end, 2.));
    assert!(host.app.review.is_none());
    assert!(ui.tree_suppress.get_untracked());
    assert!(!host.intercept(&start, 2.));
    assert!(host.intercept(&motion(y), 2.));
    assert!(!host.intercept(&end, 2.));
    assert_eq!(ui.palette.get_untracked(), "review");
    assert!(ui.review.get_untracked().contains("2 item"));
    assert!(files.iter().all(|p| p.exists()));
}

#[test]
fn find_in_selection_button_and_shortcut_share_the_visible_editor_bar() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(940, 590, 1.).unwrap();
    let mut host = WindowHost::new(create(&win, &root));
    host.app
        .tabs
        .open(root.join("file.txt"), "find find".into());
    host.app.show(None);
    host.app.active().unwrap().1.set_head(4, true);
    host.app.cmd("find").unwrap();
    let ui = host.app.ui;
    win.mount(ui::workbench(ui, host.app.bus.clone())).unwrap();
    let app = win.app();
    let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let toggle = node(app, "Find in Selection (Alt+L)", "find-scope");
    host.mods = M::ALT;
    let key = press(KeyCode::KeyL, Key::Character("l".into()));
    assert!(host.key(&key));
    settle();
    assert!(ui.find_in_selection.get_untracked());
    node(app, "Find in Selection (Alt+L)", "enabled");
    app.dispatch(toggle, Event::Activate).unwrap();
    settle();
    assert!(host.app.rx.try_iter().any(
        |msg| matches!(msg, Message::Action(Action::Cmd(cmd)) if cmd == "toggleFindInSelection")
    ));
    host.app.focus = Focus::Include;
    host.key(&key);
    assert!(ui.find_in_selection.get_untracked());
    host.app.focus = Focus::Code;
    assert!(host.key(&key));
    assert!(!ui.find_in_selection.get_untracked());
}
