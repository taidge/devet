use super::*;
use dap::StackAction;

#[test]
fn stack_picker_filters_loaded_frames_and_rejects_replaced_stacks() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, dir.path());
    let session = 17;
    app.debug.serial = session;
    app.debug.state = dap::Snapshot {
        session_id: session,
        phase: Phase::Paused,
        thread: Some(5),
        threads: vec![(5, "worker".into()), (7, "main".into())],
        stop_id: 9,
        frame: Some(101),
        frames: vec![
            dap::Frame {
                id: 101,
                name: "parse::load".into(),
                path: Some(dir.path().join("src").join("helpers.rs")),
                line: 14,
                ..Default::default()
            },
            dap::Frame {
                id: 102,
                name: "parse::load".into(),
                path: Some(dir.path().join("vendor").join("helpers.rs")),
                line: 22,
                ..Default::default()
            },
            dap::Frame {
                id: 103,
                name: "parse::外部".into(),
                source_name: "generated.js".into(),
                line: 8,
                ..Default::default()
            },
            dap::Frame {
                id: 104,
                name: "async boundary".into(),
                is_label: true,
                ..Default::default()
            },
        ],
        stack: dap::StackPage {
            epoch: 3,
            total: Some(24),
            more: true,
            ..Default::default()
        },
        ..Default::default()
    };
    app.debug_sidebar();
    let key = app.debug.state.stack_key().unwrap();
    app.cmd("debugStackPick").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugStackPick");
    let choices = app.ui.choices.get_untracked();
    let more = choices.last().unwrap().action.clone();
    assert!(more == Action::DebugStack(session, key, StackAction::More(4)));
    let frames = |app: &App| {
        app.ui
            .choices
            .get_untracked()
            .iter()
            .filter_map(|row| match &row.action {
                Action::DebugStack(_, _, StackAction::Frame(id)) => Some(*id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(frames(&app), [101, 102, 103]);
    app.act(Action::Filter("LoAd  VENDOR".into())).unwrap();
    assert_eq!(frames(&app), [102]);
    app.act(Action::Filter("GENERATED 外部".into())).unwrap();
    assert_eq!(frames(&app), [103]);
    let choice = app.ui.choices.get_untracked()[0].action.clone();
    assert!(choice == Action::DebugStack(session, key, StackAction::Frame(103)));
    // Refreshing the thread can replace all frame IDs without changing the stop.
    app.debug.state.stack.epoch += 1;
    for action in [
        choice,
        more,
        Action::DebugStack(session, key, StackAction::Thread(7)),
    ] {
        assert!(app.act(action).is_err());
    }
    assert_eq!(app.debug.state.paused_at(), Some(key.at));
    let fresh = app.debug.state.stack_key().unwrap();
    assert!(
        app.act(Action::DebugStack(
            session - 1,
            fresh,
            StackAction::Frame(102)
        ))
        .is_err()
    );
    for action in [
        StackAction::Frame(104),
        StackAction::Thread(99),
        StackAction::More(3),
    ] {
        assert!(app.act(Action::DebugStack(session, fresh, action)).is_err());
    }
    assert_eq!(app.debug.state.paused_at(), Some(key.at));
}

fn wait_depth(app: &mut App, depth: usize) {
    let value = depth.to_string();
    let matches = |text: &str| text.split_whitespace().next_back() == Some(value.as_str());
    wait(
        app,
        &format!("stack frame {depth} and its depth watch"),
        |s| {
            !s.stack.pending
                && s.frames
                    .get(depth)
                    .is_some_and(|frame| s.frame == Some(frame.id))
                && s.variables
                    .iter()
                    .any(|v| v.name == "depth" && matches(&v.value))
                && s.watches.iter().any(|w| {
                    w.expression == "depth" && !w.error && w.value.as_deref().is_some_and(matches)
                })
        },
    );
}

#[test]
#[ignore = "launches lldb-dap on a temporary recursive Rust program"]
fn real_lldb_paged_stack() {
    let (adapter, args) = adapter().expect("install lldb-dap or set DEVET_DAP_ADAPTER");
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let source = root.join("stack_probe.rs");
    let program = root.join(format!("stack_probe{}", env::consts::EXE_SUFFIX));
    // Keep each caller alive and the source breakpoint unique to depth zero.
    let code = r#"#[inline(never)]
fn descend(depth: i32) -> i32 {
    let marker = depth + 100;
    if depth == 0 {
        return marker + 1;
    }
    let rest = descend(depth - 1);
    rest + marker
}
fn main() { println!("{}", descend(47)); }
"#;
    let line = code
        .lines()
        .position(|s| s.contains("return marker"))
        .unwrap()
        + 1;
    std::fs::write(&source, code).unwrap();
    let built = std::process::Command::new("rustc")
        .current_dir(&root)
        .args(["-g", "-C", "opt-level=0", "-C", "force-frame-pointers=yes"])
        .arg(&source)
        .arg("-o")
        .arg(&program)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.open(source.clone(), Some((line, 1))).unwrap();
    app.cmd("debugBreak").unwrap();
    app.cmd("debug").unwrap();
    app.set_watches(vec![Watch::new("depth".into())]).unwrap();
    app.debug.program = Some(program.clone());
    app.launch_debugger(dap::Launch {
        adapter, args, root: root.clone(), adapter_id: "lldb".into(),
        arguments: json!({"program":program,"cwd":root,"stopOnEntry":false,"console":"internalConsole","args":[]}),
        points: app.debug.points.clone(),
    }).unwrap();
    wait_depth(&mut app, 0);
    let session = app.debug.serial;
    let key = app.debug.state.stack_key().unwrap();
    let first_page = app.debug.state.frames.clone();
    assert_eq!(first_page.len(), 20);
    assert!(app.debug.state.stack.more);
    let initial = app.debug_stack_text(session, key.at).unwrap();
    assert_eq!(initial.lines().count(), 20);
    app.act(Action::DebugStack(
        session,
        key,
        StackAction::Frame(first_page[19].id),
    ))
    .unwrap();
    wait_depth(&mut app, 19);
    assert!(app.debug_stack_text(session, key.at).is_err());
    app.cmd("debugStackNext").unwrap();
    wait_depth(&mut app, 20);
    let second_page = app.debug.state.frames.clone();
    assert_eq!(second_page.len(), 40);
    assert!(second_page.starts_with(&first_page));
    assert_eq!(app.debug.state.thread, Some(key.at.thread));
    assert_eq!(app.debug.state.stop_id, key.at.stop_id);
    app.cmd("debugStackPrevious").unwrap();
    wait_depth(&mut app, 19);

    // An explicit page request, unlike Next, must not select a different
    // frame or discard live variable handles and evaluated watch results.
    let before = app.debug.state.stack_key().unwrap();
    let locals = app.debug.state.variables.clone();
    let watches = app.debug.state.watches.clone();
    app.cmd("debugStackMore").unwrap();
    wait(&mut app, "third stack page", |s| {
        !s.stack.pending && (s.frames.len() > 40 || !s.stack.error.is_empty())
    });
    let state = &app.debug.state;
    assert!(state.stack.error.is_empty(), "{:?}", state.stack);
    assert!((48..=60).contains(&state.frames.len()));
    assert!(state.frames.starts_with(&second_page));
    assert_eq!(state.paused_at(), Some(before.at));
    assert_eq!(state.variables, locals);
    assert_eq!(state.watches, watches);
    let copied = app.debug_stack_text(session, before.at).unwrap();
    assert!(copied.starts_with(&initial));
    assert_eq!(copied.lines().count(), state.frames.len());
    let distant = state.frames[46].id;
    eprintln!(
        "LLDB stack pages 20 → 40 → {} (total {:?}), selected depth 19 preserved",
        state.frames.len(),
        state.stack.total
    );
    assert!(
        app.act(Action::DebugStack(session, before, StackAction::More(40)))
            .is_err()
    );
    app.cmd("debugStackPick").unwrap();
    app.act(Action::Filter("descend stack_probe.rs".into()))
        .unwrap();
    let target = app.ui.choices.get_untracked().iter().find(|row|
        matches!(&row.action, Action::DebugStack(_, _, StackAction::Frame(id)) if *id == distant)
    ).expect("loaded recursive frame in picker").action.clone();
    app.act(target.clone()).unwrap();
    wait_depth(&mut app, 46);
    app.cmd("debugStackTop").unwrap();
    wait_depth(&mut app, 0);
    assert!(app.act(target).is_err());
    app.cmd("debugClear").unwrap();
    wait(&mut app, "remove recursion breakpoint", |s| {
        locate(&s.verified, &source).is_empty()
    });
    app.cmd("debugStart").unwrap();
    wait(&mut app, "recursive program exit", |s| {
        s.phase == Phase::Ended
    });
    assert!(app.debug.client.is_none());
}
