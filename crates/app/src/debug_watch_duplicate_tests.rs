//! End-to-end checks for row identity across the native app and DAP worker.
use super::*;

fn row(app: &App, i: usize, op: &'static str) -> Action {
    let s = &app.debug.state;
    Action::WatchAction(
        app.debug.serial,
        s.watch_version,
        s.watches[i].id.clone(),
        op,
    )
}

#[test]
fn repeated_add_and_toggle_act_on_one_row_and_reject_malformed_identity() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    app.tabs.open(dir.path().join("probe.rs"), "record".into());
    app.show(Some((1, 2)));
    add(&mut app, "record");
    add(&mut app, "record");
    let pair = app.debug.state.watches.clone();
    assert_ne!(pair[0].id, pair[1].id);
    assert_eq!(app.debug_watches_text().unwrap(), "record: \nrecord: ");
    assert!(
        app.set_watches(vec![pair[0].clone(), pair[0].clone()])
            .is_err()
    );
    assert_eq!(app.debug.state.watches, pair);
    let old = row(&app, 1, "remove");
    app.cmd("debugWatch").unwrap();
    assert!(app.act(old).is_err());
    assert_eq!(app.debug.state.watches, &pair[1..]);
    add(&mut app, "record");
    let last = app.debug.state.watches[1].clone();
    app.debug_control(Control::RemoveWatch("record".into()))
        .unwrap();
    assert_eq!(app.debug.state.watches, [last]);
}

#[test]
#[ignore = "compiles a standalone DAP adapter and delivers duplicate evaluations in reverse order"]
fn reverse_duplicate_replies_follow_ids_across_moves_renames_and_frames() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let adapter = super::super::variables_tests::compile(
        &root,
        "duplicates",
        include_str!("../tests/fixtures/watch_duplicates.rs"),
    );
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    add(&mut app, "record");
    add(&mut app, "record");
    let original = app.saved_watch_entries();
    app.launch_debugger(dap::Launch {
        root: root.clone(),
        adapter,
        args: vec!["--hold".into()],
        adapter_id: "duplicate-test".into(),
        arguments: json!({}),
        points: Default::default(),
    })
    .unwrap();
    wait(&mut app, "second result arrives before first", |s| {
        s.watches[1].value.as_deref() == Some("sample-2")
    });
    assert!(app.debug.state.watches[0].value.is_none());
    assert_eq!(app.saved_watch_entries(), original);
    let previous = app.debug.state.watches[1].node.clone();
    let stale = tree_action(&app, &previous, Op::Toggle);
    app.act(row(&app, 1, "up")).unwrap();
    assert!(app.act(stale).is_err());
    wait(&mut app, "reordered inspection keys", |s| {
        s.watches[0].node.key != previous.key && s.watches[0].node.allows(Op::Toggle)
    });
    let reordered = vec![original[1].clone(), original[0].clone()];
    assert_eq!(app.saved_watch_entries(), reordered);
    app.act(tree_action(
        &app,
        &app.debug.state.watches[0].node,
        Op::Toggle,
    ))
    .unwrap();
    wait(&mut app, "first result arrives after moving second", |s| {
        s.watches[1].value.is_some() && !s.watches[0].children.is_empty()
    });
    assert_eq!(
        app.debug_watches_text().unwrap(),
        "record: sample-2\nrecord: sample-1"
    );
    assert_eq!(app.debug.state.watches[0].children[0].value, "child-2");
    assert!(app.debug.state.watches[1].children.is_empty());
    let stale = row(&app, 0, "remove");
    app.cmd("debugStackNext").unwrap();
    wait(
        &mut app,
        "only the previously expanded entry reopens",
        |s| {
            s.frame == Some(43) && s.watches[1].value.is_some() && !s.watches[0].children.is_empty()
        },
    );
    assert_eq!(app.saved_watch_entries(), reordered);
    assert_eq!(app.debug.state.watches[0].children[0].value, "child-3");
    assert_eq!(
        app.debug.state.watches[1].value.as_deref(),
        Some("sample-4")
    );
    assert!(!app.debug.state.watches[1].node.expanded);
    app.act(row(&app, 1, "rename")).unwrap();
    submit(&mut app, "waiting").unwrap();
    wait(&mut app, "adapter holds the old evaluation", |s| {
        s.output.iter().any(|v| v.contains("holding old name"))
    });
    app.act(row(&app, 1, "rename")).unwrap();
    submit(&mut app, "updated").unwrap();
    wait(&mut app, "renamed row and old reply delivered", |s| {
        s.output.iter().any(|v| v.contains("sent old value"))
    });
    assert_eq!(app.debug.state.watches[1].id, original[0].id);
    assert_eq!(
        app.debug_watches_text().unwrap(),
        "record: sample-3\nupdated: sample-5"
    );
    assert!(app.act(stale).is_err());
    app.act(row(&app, 1, "remove")).unwrap();
    assert_eq!(app.saved_watch_entries(), [original[1].clone()]);
    app.cmd("debugStop").unwrap();
    wait(&mut app, "stop duplicate adapter", |s| {
        s.phase == Phase::Ended
    });
    assert_eq!(
        app.debug.state.watches,
        [Watch::from_entry(original[1].clone())]
    );
    eprintln!(
        "Duplicate watches: reverse replies, move, frame restoration, late rename and independent removal verified"
    );
}
