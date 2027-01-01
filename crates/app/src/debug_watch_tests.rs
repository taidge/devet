use super::*;
use dap::{VariableAction as Op, WatchChild, WatchNode};

#[path = "debug_watch_duplicate_tests.rs"]
mod duplicate_tests;
#[path = "debug_watch_edit_tests.rs"]
mod edit_tests;
#[path = "debug_watch_input_tests.rs"]
mod input_tests;
#[path = "debug_watch_inspect_tests.rs"]
mod inspect_tests;
#[path = "debug_watch_tree_tests.rs"]
mod tree_tests;

fn tree_action(app: &App, node: &WatchNode, op: Op) -> Action {
    Action::WatchTree(
        app.debug.serial,
        app.debug.state.paused_at().unwrap(),
        app.debug.state.watch_version,
        node.target,
        node.key,
        op,
    )
}

fn action(app: &App, op: &'static str, expression: &str) -> Action {
    let id = if expression.is_empty() {
        String::new()
    } else {
        app.debug
            .state
            .watches
            .iter()
            .find(|w| w.expression == expression)
            .unwrap()
            .id
            .clone()
    };
    Action::WatchAction(app.debug.serial, app.debug.state.watch_version, id, op)
}

fn edit(app: &mut App, original: Option<&str>) {
    let (op, text) = original.map_or(("add", ""), |s| ("rename", s));
    app.act(action(app, op, text)).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugWatchEdit");
    assert_eq!(app.ui.filter.get_untracked(), text);
}

fn submit(app: &mut App, expression: &str) -> Result<(), String> {
    app.act(Action::Filter(expression.into()))?;
    app.act(Action::Cmd("choose".into()))
}

fn add(app: &mut App, expression: &str) {
    edit(app, None);
    submit(app, expression).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
}

fn names(app: &App) -> Vec<&str> {
    app.debug
        .state
        .watches
        .iter()
        .map(|w| w.expression.as_str())
        .collect()
}

#[test]
fn watch_actions_keep_order_allow_duplicates_and_invalidate_old_rows_and_drafts() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    assert!(app.debug_watches_text().is_err());
    add(&mut app, "");
    assert!(names(&app).is_empty());
    add(&mut app, "record");
    let stale = action(&app, "remove", "record");
    add(&mut app, "总数 + 1");
    assert!(app.act(stale).is_err());
    edit(&mut app, Some("record"));
    let old_submit = app.ui.choices.get_untracked()[0].action.clone();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    edit(&mut app, Some("record"));
    assert!(app.act(old_submit).is_err());
    let first = app.debug.state.watches[0].id.clone();
    let second = app.debug.state.watches[1].id.clone();
    submit(&mut app, "总数 + 1").unwrap();
    assert_eq!(names(&app), ["总数 + 1", "总数 + 1"]);
    assert_ne!(first, second);
    assert_eq!(app.debug.state.watches[0].id, first);
    edit(&mut app, Some("总数 + 1"));
    submit(&mut app, "record.position").unwrap();
    assert_eq!(names(&app), ["record.position", "总数 + 1"]);
    assert!(app.act(action(&app, "up", "record.position")).is_err());
    app.act(action(&app, "down", "record.position")).unwrap();
    assert_eq!(names(&app), ["总数 + 1", "record.position"]);
    assert_eq!(app.debug.state.watches[0].id, second);
    assert_eq!(app.debug.state.watches[1].id, first);
    app.cmd("debugWatchUp").unwrap();
    submit(&mut app, "POSITION").unwrap();
    assert_eq!(names(&app), ["record.position", "总数 + 1"]);
    edit(&mut app, Some("总数 + 1"));
    submit(&mut app, "").unwrap();
    assert_eq!(names(&app), ["record.position"]);

    let old = action(&app, "clear", "");
    app.debug.serial += 1;
    app.debug.state.session_id = app.debug.serial;
    assert!(app.act(old).is_err());
    app.act(action(&app, "remove", "record.position")).unwrap();
    assert!(names(&app).is_empty());
    app.tabs
        .open(tmp.path().join("word.rs"), "subtotal + count".into());
    app.show(Some((1, 2)));
    app.act(action(&app, "toggle", "")).unwrap();
    assert_eq!(names(&app), ["subtotal"]);
    app.act(action(&app, "clear", "")).unwrap();
    assert!(names(&app).is_empty());
}

#[test]
fn watch_capacity_is_in_bytes_and_full_lists_can_still_rename() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    let limit = "🦀".repeat(1024);
    edit(&mut app, None);
    assert!(submit(&mut app, &format!("{limit}x")).is_err());
    assert!(app.debug.state.watches.is_empty());
    submit(&mut app, &limit).unwrap();
    assert_eq!(names(&app), [limit.as_str()]);
    app.set_watches((0..128).map(|n| Watch::new(format!("entry{n}"))).collect())
        .unwrap();
    let before = app.debug.state.watches.clone();
    assert!(app.act(action(&app, "add", "")).is_err());
    assert_eq!(app.debug.state.watches, before);
    edit(&mut app, Some("entry127"));
    submit(&mut app, "last").unwrap();
    assert_eq!(names(&app).len(), 128);
    assert_eq!(names(&app)[127], "last");
}

#[test]
fn copying_uses_only_root_values_and_workspace_storage_keeps_only_ids_and_expressions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = root.join("a");
    let b = root.join("b");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    let dir = root.join("state");
    let store = devet_storage::Store::at(dir.clone());
    let expected;
    {
        let win = WindowApp::new();
        let mut app = create(&win, &a);
        app.store = Some(store.clone());
        add(&mut app, "record");
        add(&mut app, "计数");
        add(&mut app, "record");
        expected = app.debug.state.watches.clone();
        assert_ne!(expected[0].id, expected[2].id);
        let item = &mut app.debug.state.watches[0];
        item.value = Some("transient-root".into());
        item.kind = "transient-type".into();
        item.node = WatchNode {
            target: 55,
            expanded: true,
            ..Default::default()
        };
        item.children.push(WatchChild {
            name: "member".into(),
            value: "transient-child".into(),
            depth: 1,
            node: WatchNode {
                target: 56,
                error: "transient-error".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(
            app.debug_watches_text().unwrap(),
            "record: transient-root\n计数: \nrecord: "
        );
        app.remember_checked().unwrap();
    }
    assert_eq!(
        store.load(&a).unwrap().watch_expressions,
        expected.iter().map(Watch::entry).collect::<Vec<_>>()
    );
    for entry in std::fs::read_dir(dir).unwrap() {
        let json = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!json.contains("transient-"));
    }
    {
        let win = WindowApp::new();
        let mut app = create(&win, &b);
        app.store = Some(store.clone());
        app.restore(false);
        assert!(app.debug.state.watches.is_empty());
        add(&mut app, "other");
        app.remember_checked().unwrap();
        let stale = action(&app, "clear", "");
        app.act(Action::Folder(a.clone())).unwrap();
        assert_eq!(app.debug.state.watches, expected);
        assert!(app.act(stale).is_err());
        assert_eq!(app.debug.state.watches, expected);
    }
    let win = WindowApp::new();
    let mut restored = create(&win, &a);
    restored.store = Some(store.clone());
    restored.restore(false);
    assert_eq!(restored.debug.state.watches, expected);
    assert_eq!(
        restored.debug_watches_text().unwrap(),
        "record: \n计数: \nrecord: "
    );
    restored.act(action(&restored, "clear", "")).unwrap();
    restored.remember_checked().unwrap();
    assert!(store.load(&a).unwrap().watch_expressions.is_empty());
    let other = store.load(&b).unwrap().watch_expressions;
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].name, "other");
}

/// The probe is local to the enclosing ignored test. Stop only after the
/// nested struct is initialized, then expand two levels via real DAP requests.
pub(super) fn verify_real_watch(app: &mut App, source: &Path) {
    app.cmd("debugClear").unwrap();
    app.cmd("debugClearWatch").unwrap();
    let line = std::fs::read_to_string(source)
        .unwrap()
        .lines()
        .position(|s| s.contains("black_box(&record)"))
        .unwrap()
        + 1;
    app.open(source.to_owned(), Some((line, 1))).unwrap();
    add(app, "record");
    let original = app.debug.state.watches[0].id.clone();
    app.cmd("debugRunToCursor").unwrap();
    wait(app, "evaluate record", |s| {
        s.phase == Phase::Paused
            && !s.motion_pending
            && selected(s).is_some()
            && s.watches.first().is_some_and(|w| w.value.is_some())
    });
    let state = &app.debug.state;
    assert_eq!(selected(state).unwrap().line, line);
    let record = &state.watches[0];
    assert!(!record.error && record.node.target != 0, "{record:?}");
    let at = state.paused_at().unwrap();
    let session = app.debug.serial;
    let version = state.watch_version;
    let expand = tree_action(app, &record.node, Op::Toggle);
    let stale = Action::WatchTree(
        session,
        dap::PausedAt {
            stop_id: at.stop_id + 1,
            ..at
        },
        version,
        record.node.target,
        record.node.key,
        Op::Toggle,
    );
    assert!(app.act(stale).is_err());
    app.act(expand.clone()).unwrap();
    wait(app, "record fields", |s| {
        let n = &s.watches[0].node;
        !n.loading && (n.expanded || !n.error.is_empty())
    });
    assert!(app.act(expand).is_err());
    let record = &app.debug.state.watches[0];
    assert!(
        record
            .children
            .iter()
            .any(|c| c.depth == 1 && c.name == "count" && c.value.contains("73")),
        "{record:?}"
    );
    let position = record
        .children
        .iter()
        .find(|c| c.depth == 1 && c.name == "position")
        .unwrap();
    assert_ne!(position.node.target, 0);
    let child = tree_action(app, &position.node, Op::Toggle);
    app.act(child.clone()).unwrap();
    wait(app, "nested watch coordinates", |s| {
        s.watches[0].children.iter().any(|c| {
            c.name == "position" && !c.node.loading && (c.node.expanded || !c.node.error.is_empty())
        })
    });
    let fields = &app.debug.state.watches[0].children;
    for (name, value) in [("x", "31"), ("y", "42")] {
        assert!(
            fields
                .iter()
                .any(|c| c.depth == 2 && c.name == name && c.value.contains(value)),
            "{fields:?}"
        );
    }
    eprintln!("LLDB expanded record.count=73 and record.position (x=31, y=42)");
    inspect_tests::verify_lldb_watch_inspection(app);
    edit_tests::verify_lldb_child(app);
    let collapse = tree_action(app, &app.debug.state.watches[0].node, Op::Toggle);
    app.act(collapse).unwrap();
    wait(app, "collapse record", |s| {
        !s.watches[0].node.expanded && s.watches[0].children.is_empty()
    });
    assert!(app.act(child).is_err());
    let previous = tree_action(app, &app.debug.state.watches[0].node, Op::Toggle);
    edit(app, Some("record"));
    submit(app, "record.count").unwrap();
    assert!(app.act(previous).is_err());
    wait(app, "reevaluate renamed watch", |s| {
        s.watches
            .first()
            .is_some_and(|w| w.expression == "record.count" && w.value.is_some())
    });
    let count = &app.debug.state.watches[0];
    assert!(
        !count.error && count.value.as_deref().unwrap().contains("73"),
        "{count:?}"
    );
    assert_eq!(count.id, original);
    let after_stop = count.cleared();
    add(app, "record.count");
    wait(app, "second independent LLDB result", |s| {
        s.watches.len() == 2 && s.watches.iter().all(|w| w.value.is_some())
    });
    let pair = &app.debug.state.watches;
    assert_ne!(pair[0].id, pair[1].id);
    assert_ne!(pair[0].node.key, pair[1].node.key);
    assert!(pair[1].value.as_deref().unwrap().contains("73"));
    let remove_second = Action::WatchAction(
        app.debug.serial,
        app.debug.state.watch_version,
        pair[1].id.clone(),
        "remove",
    );
    app.act(remove_second).unwrap();
    assert_eq!(app.debug.state.watches[0].id, original);
    eprintln!(
        "LLDB independently evaluated both record.count watches as 73 and removed the second"
    );
    app.cmd("debugStart").unwrap();
    wait(app, "watch test exit", |s| s.phase == Phase::Ended);
    assert!(app.debug.client.is_none());
    assert_eq!(app.debug.state.watches, [after_stop]);
    app.cmd("debugClearWatch").unwrap();
}

fn array_watch(state: &dap::Snapshot) -> &Watch {
    state
        .watches
        .iter()
        .find(|w| w.expression == "samples")
        .unwrap()
}

/// Share the LLDB Variables probe. The Watch window must request its own
/// pages of 64, independent of the 200-row Variables pages already loaded.
pub(super) fn load_array(app: &mut App) -> Action {
    add(app, "samples");
    wait(app, "evaluate the samples watch", |s| {
        let w = array_watch(s);
        w.value.is_some() && !w.node.loading
    });
    let initial = array_watch(&app.debug.state);
    assert!(
        !initial.error && initial.node.allows(Op::Toggle),
        "{initial:?}"
    );
    let target = initial.node.target;
    let mut counts = vec![];
    for count in [64, 128, 192, 256, 320, 384, 405] {
        let node = &array_watch(&app.debug.state).node;
        let op = if count == 64 { Op::Toggle } else { Op::More };
        assert!(node.allows(op), "{node:?}");
        let request = tree_action(app, node, op);
        let start = node.loaded;
        app.act(request.clone()).unwrap();
        wait(app, "append Watch array page", |s| {
            let n = &array_watch(s).node;
            !n.loading && (n.loaded > start || !n.error.is_empty())
        });
        let w = array_watch(&app.debug.state);
        assert!(w.node.error.is_empty(), "{:?}", w.node);
        assert_eq!(w.node.target, target);
        assert_eq!(w.node.loaded, count);
        assert_eq!(w.children.len(), count);
        assert_eq!(w.node.more, count < 405);
        counts.push(count);
        assert!(app.act(request).is_err());
    }
    eprintln!("LLDB Watch samples page totals {counts:?}");
    check_array(app, 82);
    tree_action(app, &array_watch(&app.debug.state).node, Op::Toggle)
}

pub(super) fn check_array(app: &mut App, marker: usize) {
    wait(app, "restore all Watch array pages for this frame", |s| {
        let w = array_watch(s);
        w.error || (!w.node.loading && (w.node.loaded == 405 || !w.node.error.is_empty()))
    });
    let w = array_watch(&app.debug.state);
    assert!(
        !w.error && w.node.error.is_empty(),
        "{:?} {:?}",
        w.value,
        w.node
    );
    assert_eq!(w.children.len(), 405);
    for (i, child) in w.children.iter().enumerate() {
        assert_eq!(child.depth, 1);
        let expected = (marker + i).to_string();
        assert_eq!(
            child.value.split_whitespace().next_back(),
            Some(expected.as_str()),
            "samples[{i}]"
        );
    }
}
