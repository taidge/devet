//! Mounted Watch interactions and DAP integration.
use super::*;

const SOURCE: &str = "计数 🦀 record + other\n";

fn mounted(win: &WindowApp, root: &Path, expressions: &[&str]) -> App {
    win.renderer().set_viewport(1160, 820, 1.).unwrap();
    let mut app = create(win, root);
    let path = root.join("sample.txt");
    std::fs::write(&path, SOURCE).unwrap();
    app.open(path, None).unwrap();
    let start = SOURCE.find("record").unwrap();
    let (_, editor) = app.active().unwrap();
    editor.set_head(start + "record".len(), false);
    editor.set_head(start, true);
    app.restore_watches(
        expressions
            .iter()
            .map(|s| dap::WatchEntry::new((*s).into()))
            .collect(),
    );
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    settle(win);
    app
}

fn settle(win: &WindowApp) {
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
}

fn rendered(win: &WindowApp, name: &str) -> bool {
    settle(win);
    let tree = win.app().tree();
    let mut pending = tree.roots().to_vec();
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().name.as_deref() == Some(name) {
            return true;
        }
        pending.extend_from_slice(&node.children);
    }
    false
}

fn selected_row(app: &App, root: usize, child: Option<usize>) {
    assert_eq!(app.focus, Focus::Watch);
    assert_eq!(app.ui.debug.watch_selected(), Some((root, child)));
}

fn escape_to_source(app: &mut App) {
    app.watch_input("escape").unwrap();
    assert_eq!(app.focus, Focus::Code);
    assert!(app.watch_input("remove").is_err());
    let (doc, editor) = app.active().unwrap();
    assert_eq!(doc.text, SOURCE);
    assert!(!doc.dirty());
    assert_eq!(editor.selected(doc), "record");
    assert!(editor.head < editor.anchor);
}

#[test]
fn focused_navigation_scrolls_and_edit_cancel_keeps_the_selected_duplicate() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = mounted(
        &win,
        temp.path(),
        &[
            "record", "record", "a", "b", "c", "d", "e", "f", "g", "h", "i", "tail",
        ],
    );
    let original = app.saved_watch_entries();
    assert!(app.watch_input("down").is_err());
    app.cmd("debugWatchFocus").unwrap();
    assert_eq!(app.panel, "debugging");
    selected_row(&app, 0, None);
    assert!(rendered(&win, "Watch expression #1 · record"));
    assert!(rendered(&win, "Watch expression #2 · record"));
    assert!(!rendered(&win, "Watch expression tail"));
    for (key, index) in [
        ("up", 0),
        ("down", 1),
        ("pageDown", 6),
        ("pageUp", 1),
        ("last", 11),
        ("down", 11),
    ] {
        app.watch_input(key).unwrap();
        selected_row(&app, index, None);
    }
    assert!(rendered(&win, "Watch expression tail"));
    assert!(!rendered(&win, "Watch expression #1 · record"));
    app.watch_input("first").unwrap();
    app.watch_input("down").unwrap();
    escape_to_source(&mut app);
    app.cmd("debugWatchFocus").unwrap();
    selected_row(&app, 1, None);
    app.watch_input("rename").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugWatchEdit");
    assert_eq!(app.ui.filter.get_untracked(), "record");
    app.act(Action::Filter("discard this draft".into()))
        .unwrap();
    let cancelled = app.ui.choices.get_untracked()[0].action.clone();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    assert_eq!(app.saved_watch_entries(), original);
    selected_row(&app, 1, None);
    app.watch_input("moveUp").unwrap();
    selected_row(&app, 0, None);
    assert_eq!(app.debug.state.watches[0].id, original[1].id);
    app.watch_input("moveDown").unwrap();
    selected_row(&app, 1, None);
    assert_eq!(app.saved_watch_entries(), original);
    app.watch_input("rename").unwrap();
    assert!(app.act(cancelled).is_err());
    submit(&mut app, "changed").unwrap();
    selected_row(&app, 1, None);
    assert_eq!(app.debug.state.watches[1].id, original[1].id);
    assert_eq!(app.debug.state.watches[1].expression, "changed");
    assert!(rendered(&win, "Watch expression record"));
    assert!(rendered(&win, "Watch expression changed"));
    app.watch_input("remove").unwrap();
    selected_row(&app, 1, None);
    assert_eq!(app.debug.state.watches[1].id, original[2].id);
    assert_eq!(app.debug.state.watches[0].id, original[0].id);
    escape_to_source(&mut app);
}

#[test]
fn empty_tree_accepts_add_and_drops_validate_both_ids_and_the_list_generation() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = mounted(&win, temp.path(), &[]);
    app.cmd("debugWatchFocus").unwrap();
    assert_eq!(app.focus, Focus::Watch);
    assert_eq!(app.ui.debug.watch_selected(), None);
    for (i, name) in ["record", "middle", "record", "last"].iter().enumerate() {
        app.watch_input("add").unwrap();
        submit(&mut app, name).unwrap();
        selected_row(&app, i, None);
    }
    let before = app.saved_watch_entries();
    let [a, b, c, d] = before.as_slice() else {
        unreachable!()
    };
    let serial = app.debug.serial;
    let version = app.debug.state.watch_version;
    let move_second = Action::WatchDrop(serial, version, c.id.clone(), a.id.clone(), false);
    for invalid in [
        Action::WatchDrop(serial + 1, version, c.id.clone(), a.id.clone(), false),
        Action::WatchDrop(serial, version, "record".into(), a.id.clone(), false),
        Action::WatchDrop(serial, version, c.id.clone(), "record".into(), false),
    ] {
        assert!(app.act(invalid).is_err());
        assert_eq!(app.saved_watch_entries(), before);
    }
    app.act(move_second.clone()).unwrap();
    assert_eq!(
        app.saved_watch_entries(),
        [c.clone(), a.clone(), b.clone(), d.clone()]
    );
    selected_row(&app, 0, None);
    assert!(app.act(move_second).is_err());
    app.act(Action::WatchDrop(
        serial,
        app.debug.state.watch_version,
        c.id.clone(),
        d.id.clone(),
        true,
    ))
    .unwrap();
    assert_eq!(
        app.saved_watch_entries(),
        [a.clone(), b.clone(), d.clone(), c.clone()]
    );
    selected_row(&app, 3, None);
    app.watch_input("menu").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugWatchMenu");
    let remove = app
        .ui
        .choices
        .get_untracked()
        .iter()
        .find(|row| row.label == "Remove Expression")
        .unwrap()
        .clone();
    assert_eq!(remove.detail, "#2 · record");
    app.act(Action::Cmd("dismiss".into())).unwrap();
    selected_row(&app, 3, None);
    app.watch_input("remove").unwrap();
    selected_row(&app, 2, None);
    assert!(app.act(remove.action).is_err());
    assert_eq!(app.saved_watch_entries(), [a.clone(), b.clone(), d.clone()]);
    escape_to_source(&mut app);
}

#[test]
#[ignore = "builds the temporary duplicate-watch adapter and starts the real DAP worker"]
fn watch_keys_expand_only_the_selected_duplicate_and_reject_old_frame_actions() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let adapter = super::super::variables_tests::compile(
        &root,
        "input_adapter",
        include_str!("../tests/fixtures/watch_duplicates.rs"),
    );
    let win = WindowApp::new();
    let mut app = mounted(&win, &root, &["record", "record"]);
    let original = app.saved_watch_entries();
    app.launch_debugger(dap::Launch {
        root,
        adapter,
        args: vec![],
        adapter_id: "watch-input".into(),
        arguments: json!({}),
        points: Default::default(),
    })
    .unwrap();
    wait(&mut app, "both watch roots in the inner frame", |s| {
        s.frame == Some(42)
            && s.watches.len() == 2
            && s.watches.iter().all(|w| w.node.allows(Op::Toggle))
    });
    app.cmd("debugWatchFocus").unwrap();
    app.watch_input("first").unwrap();
    app.watch_input("down").unwrap();
    selected_row(&app, 1, None);
    app.watch_input("right").unwrap();
    wait(&mut app, "right expands the second root", |s| {
        s.watches[1].children.len() == 1
    });
    assert!(app.debug.state.watches[0].children.is_empty());
    assert_eq!(app.debug.state.watches[1].children[0].value, "child-2");
    assert!(rendered(&win, "Watch child field"));
    app.watch_input("right").unwrap();
    selected_row(&app, 1, Some(0));
    for op in ["rename", "remove", "moveUp", "moveDown"] {
        assert!(app.watch_input(op).is_err(), "{op} accepted a child");
        assert_eq!(app.saved_watch_entries(), original);
        selected_row(&app, 1, Some(0));
    }
    app.watch_input("menu").unwrap();
    let actions = app.ui.choices.get_untracked();
    assert!(actions.iter().any(|row| row.label == "Copy Value"));
    assert!(!actions.iter().any(|row| matches!(
        row.label.as_str(),
        "Rename Expression" | "Remove Expression" | "Move Up" | "Move Down"
    )));
    app.act(Action::Cmd("dismiss".into())).unwrap();
    selected_row(&app, 1, Some(0));
    app.watch_input("left").unwrap();
    selected_row(&app, 1, None);
    app.watch_input("left").unwrap();
    wait(&mut app, "left collapses the current root", |s| {
        !s.watches[1].node.expanded && s.watches[1].children.is_empty()
    });
    assert!(!rendered(&win, "Watch child field"));
    app.watch_input("enter").unwrap();
    wait(&mut app, "enter restores the selected branch", |s| {
        s.watches[1].children.len() == 1
    });
    app.watch_input("last").unwrap();
    selected_row(&app, 1, Some(0));
    let s = &app.debug.state;
    let old_menu = Action::WatchMenu(
        app.debug.serial,
        s.paused_at(),
        s.watch_version,
        1,
        s.watches[1].children[0].node.key,
    );
    let old_toggle = tree_action(&app, &s.watches[1].node, Op::Toggle);
    app.cmd("debugStackNext").unwrap();
    wait(
        &mut app,
        "only the second root reopens in the caller",
        |s| {
            s.frame == Some(43)
                && s.watches[0].value.is_some()
                && s.watches[1]
                    .children
                    .first()
                    .is_some_and(|c| c.value == "child-4")
        },
    );
    assert!(app.act(old_menu).is_err());
    assert!(app.act(old_toggle).is_err());
    assert_eq!(app.saved_watch_entries(), original);
    assert!(app.debug.state.watches[0].children.is_empty());
    assert!(app.debug.state.watches[1].node.expanded);
    app.cmd("debugWatchFocus").unwrap();
    app.watch_input("last").unwrap();
    selected_row(&app, 1, Some(0));
    app.watch_input("up").unwrap();
    selected_row(&app, 1, None);
    app.cmd("debugStop").unwrap();
    wait(&mut app, "stop input adapter", |s| s.phase == Phase::Ended);
    assert!(app.debug.client.is_none());
}
