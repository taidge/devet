use super::*;
use std::time::{Duration, Instant};

#[path = "debug_assignment_tests.rs"]
mod assignment_tests;
#[path = "breakpoint_inline_tests.rs"]
mod inline_tests;
#[path = "debug_lazy_tests.rs"]
mod lazy_tests;
#[path = "debug_scripts_tests.rs"]
mod scripts_tests;
#[path = "debug_stack_tests.rs"]
mod stack_tests;
#[path = "breakpoint_trigger_tests.rs"]
mod trigger_tests;
#[path = "debug_variables_tests.rs"]
mod variables_tests;
#[path = "debug_watch_tests.rs"]
mod watch_tests;

fn enter(app: &mut App, command: &str, value: &str) -> Result<(), String> {
    app.cmd(command)?;
    assert_eq!(app.ui.palette.get_untracked(), command);
    app.act(Action::Filter(value.into()))?;
    app.cmd("choose")
}

fn edit_function(app: &mut App, command: &str, mode: &str, value: &str) -> Result<(), String> {
    app.cmd(command)?;
    assert_eq!(app.ui.palette.get_untracked(), mode);
    app.act(Action::Filter(value.into()))?;
    app.cmd("choose")
}

#[test]
fn inspection_mounts_and_filters_visible_variables_and_reported_access_types() {
    let root = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    window.renderer().set_viewport(1160, 780, 1.).unwrap();
    let mut app = create(&window, root.path());
    app.cmd("debug").unwrap();
    assert!(app.cmd("debugMemory").unwrap_err().contains("Pause"));
    app.debug.state = dap::Snapshot {
        phase: Phase::Paused,
        frame: Some(4),
        stop_id: 13,
        frames: vec![dap::Frame {
            id: 4,
            name: "main".into(),
            has_instructions: true,
            ..Default::default()
        }],
        variables: vec![
            dap::Variable {
                name: "Locals".into(),
                ..Default::default()
            },
            dap::Variable {
                name: "counter".into(),
                target: 11,
                depth: 1,
                has_memory: true,
                ..Default::default()
            },
            dap::Variable {
                name: "flag".into(),
                target: 23,
                depth: 1,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    for cmd in ["debugMemory", "debugDisassemble", "debugDataBreak"] {
        assert!(app.cmd(cmd).unwrap_err().contains("does not support"));
    }
    app.debug.state.supports_memory = true;
    app.debug.state.supports_data = true;
    app.debug.state.supports_disassembly = true;
    assert!(
        app.cmd("debugMemory:23")
            .unwrap_err()
            .contains("No memory reference")
    );
    assert!(app.cmd("debugMemory:0x1000").is_err());
    app.cmd("debugMemory").unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "counter");
    app.cmd("debugDataBreak").unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 2);
    app.act(Action::Filter("FLAG".into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked()[0].label, "flag");
    app.debug.state.data_info = Some(dap::DataInfo {
        target: 11,
        token: 91,
        name: "counter".into(),
        description: "Number of calls".into(),
        access_types: vec!["read".into(), "readWrite".into()],
    });
    app.debug_prompt("debugDataAccess", String::new(), Prompt::Inspect(11));
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 2);
    assert!(matches!(&rows[0].action,Action::Cmd(cmd) if cmd=="debugAddData:91:read"));
    assert!(matches!(&rows[1].action,Action::Cmd(cmd) if cmd=="debugAddData:91:readWrite"));
    assert!(
        app.cmd("debugAddData:91:write")
            .unwrap_err()
            .contains("Unsupported")
    );
    assert!(
        app.cmd("debugAddData:90:read")
            .unwrap_err()
            .contains("expired")
    );
    app.act(Action::Cmd("dismiss".into())).unwrap();

    app.debug.state.data_breakpoints = vec![
        dap::DataBreakpoint {
            token: 91,
            disabled: false,
            name: "counter".into(),
            access_type: "read".into(),
            verified: true,
            ..Default::default()
        },
        dap::DataBreakpoint {
            token: 92,
            disabled: false,
            name: "flag".into(),
            access_type: "write".into(),
            message: "No watchpoint slots".into(),
            ..Default::default()
        },
    ];
    app.debug.state.memory = Some(dap::MemoryPage {
        target: 11,
        address: "0x1234".into(),
        name: "counter".into(),
        bytes: vec![0; 60],
        unreadable: 4,
        ..Default::default()
    });
    app.debug.inspection = Some(Control::ReadMemory {
        target: 11,
        offset: 0,
    });
    app.debug_sidebar();
    app.open_inspector();
    window
        .mount(ui::workbench(app.ui, app.bus.clone()))
        .unwrap();
    let settle = || {
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap()
    };
    settle();
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "inspect");
    app.cmd("showProblems").unwrap();
    settle();
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "problems");
    app.cmd("debugInspectShow").unwrap();
    settle();
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "inspect");
    assert_eq!(app.debug.state.memory.as_ref().unwrap().target, 11);
    app.debug.state.disassembly = Some(dap::DisassemblyPage {
        offset: 0,
        instructions: vec![
            dap::Instruction {
                address: "0x321".into(),
                text: "ret".into(),
                symbol: "main".into(),
                bytes: "C3".into()
            };
            dap::INSTRUCTION_PAGE
        ],
    });
    app.debug.inspection = Some(Control::Disassemble {
        stop_id: 13,
        frame: 4,
        offset: 0,
    });
    app.debug_sidebar();
    settle();
    app.cmd("debugInspectClose").unwrap();
    settle();
    assert!(app.debug.inspection.is_none());
    assert!(app.ui.tools.panel_kind.get_untracked().is_empty());
}

#[test]
fn attachment_rejects_invalid_or_self_pid_and_detach_never_stops_a_launch() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, dir.path());
    for value in ["", "0", "-1", "+12", "4.2", "4294967296", "2\na"] {
        assert!(enter(&mut app, "debugAttach", value).is_err());
    }
    assert!(enter(&mut app, "debugAttach", &std::process::id().to_string()).is_err());
    assert!(app.cmd("debugDetach").is_err());
    assert!(app.review.is_none());
    assert!(app.debug.client.is_none());
}

#[test]
fn function_breakpoints_edit_toggle_filter_restore_and_remove() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let store = devet_storage::Store::at(root.join("state"));
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.store = Some(store.clone());
    assert!(enter(&mut app, "debugAddFunction", "  ").is_err());
    enter(&mut app, "debugAddFunction", "sample::add").unwrap();
    assert!(enter(&mut app, "debugAddFunction", "sample::add").is_err());
    edit_function(
        &mut app,
        "debugFunctionCondition:sample::add",
        "debugCondition",
        "x > 3",
    )
    .unwrap();
    assert!(
        edit_function(
            &mut app,
            "debugFunctionHit:sample::add",
            "debugHitCount",
            "0"
        )
        .is_err()
    );
    edit_function(
        &mut app,
        "debugFunctionHit:sample::add",
        "debugHitCount",
        "2",
    )
    .unwrap();
    edit_function(
        &mut app,
        "debugFunctionName:sample::add",
        "debugFunctionName",
        "sample::sum",
    )
    .unwrap();
    assert_eq!(
        functions::enabled(&app.debug.functions),
        [dap::FunctionPoint {
            name: "sample::sum".into(),
            condition: "x > 3".into(),
            hit_condition: "2".into(),
        }]
    );
    app.cmd("debugFunctionToggle:sample::sum").unwrap();
    assert!(functions::enabled(&app.debug.functions).is_empty());
    enter(&mut app, "debugAddFunction", "main").unwrap();
    app.cmd("debugFunctions").unwrap();
    app.act(Action::Filter("sUm".into())).unwrap();
    app.cmd("choose").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugFunctionActions");
    assert_eq!(app.ui.choices.with_untracked(Vec::len), 5);
    app.remember();
    let win2 = WindowApp::new();
    let mut restored = create(&win2, &root);
    restored.store = Some(store);
    restored.restore(false);
    assert_eq!(restored.debug.functions, app.debug.functions);
    assert_eq!(functions::enabled(&restored.debug.functions).len(), 1);
    assert!(restored.debug.client.is_none());
    assert!(restored.debug.attached_pid.is_none());
    restored.cmd("debugFunctionRemove:sample::sum").unwrap();
    assert_eq!(restored.debug.functions[0].name, "main");
    restored.cmd("debugClear").unwrap();
    assert!(restored.debug.functions.is_empty());
}

#[test]
fn points_follow_insert_undo_and_saved_path_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("sum.rs");
    let window = WindowApp::new();
    let mut app = create(&window, root);
    app.tabs
        .open(file.clone(), "fn demo() {\n    run();\n}\n".to_owned());
    app.show(Some((2, 1)));
    app.cmd("debugBreak").unwrap();
    enter(&mut app, "debugCondition", "i > 1").unwrap();
    enter(&mut app, "debugHitCount", "2").unwrap();
    enter(&mut app, "debugLogPoint", "i = {i}").unwrap();
    assert!(enter(&mut app, "debugHitCount", "0").is_err());
    let menu = app.open_gutter(false, 2, 16., 60.).unwrap();
    app.act(Action::Gutter(menu, GutterAction::Disable))
        .unwrap();
    let expected = PointOptions {
        condition: "i > 1".into(),
        hit_condition: "2".into(),
        log_message: "i = {i}".into(),
        disabled: true,
        ..Default::default()
    };
    assert_eq!(app.debug.options(&file, 2), expected);
    assert_eq!(app.debug.points[&file], [2]);
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "    // 注释\n");
    app.edited();
    assert_eq!(app.debug.points[&file], [3]);
    assert_eq!(app.debug.options(&file, 3), expected);
    app.cmd("undo").unwrap();
    assert_eq!(app.debug.points[&file], [2]);
    assert_eq!(app.debug.options(&file, 2), expected);
    enter(&mut app, "debugCondition", "").unwrap();
    let expected = PointOptions {
        condition: String::new(),
        ..expected
    };
    app.move_points(&file, &root.join("renamed.rs"));
    assert!(!app.debug.points.contains_key(&file));
    assert_eq!(app.debug.options(&root.join("renamed.rs"), 2), expected);
    app.cmd("debugClear").unwrap();
    assert!(app.debug.points.is_empty());
    assert!(app.debug.settings.is_empty());
}

#[test]
fn breakpoint_settings_survive_session_restore_and_directory_moves() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let old = root.join("src");
    let new = root.join("code");
    std::fs::create_dir(&old).unwrap();
    let source = old.join("main.rs");
    std::fs::write(&source, "fn main() {}").unwrap();
    let store = devet_storage::Store::at(root.join("state"));
    {
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.store = Some(store.clone());
        app.open(source.clone(), Some((1, 1))).unwrap();
        enter(&mut app, "debugLogPoint", "trace {x}").unwrap();
        enter(&mut app, "debugHitCount", "3").unwrap();
        let menu = app.open_gutter(false, 1, 16., 35.).unwrap();
        app.act(Action::Gutter(menu, GutterAction::Disable))
            .unwrap();
        app.remember();
    }
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.store = Some(store);
    app.restore(false);
    assert_eq!(app.debug.options(&source, 1).hit_condition, "3");
    assert!(app.debug.options(&source, 1).disabled);
    app.relocate_points(&old, Some(&new));
    assert!(app.debug.options(&new.join("main.rs"), 1).disabled);
    assert_eq!(
        app.debug.options(&new.join("main.rs"), 1).log_message,
        "trace {x}"
    );
    assert!(!app.debug.settings.lines.contains_key(&source));
    app.relocate_points(&new, None);
    assert!(app.debug.points.is_empty() && app.debug.settings.is_empty());
}

#[test]
fn stale_states_do_not_reopen_a_closed_debugger() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, root.path());
    app.reset_debugger();
    app.debug_event(
        0,
        dap::Snapshot {
            phase: Phase::Paused,
            ..Default::default()
        },
    );
    assert_eq!(app.debug.state.phase, Phase::Idle);
    assert!(app.debug_cmd("debugNext").is_err());
    assert!(app.debug_cmd("debugConsole").is_err());
}

#[test]
fn watch_commands_use_selection_or_word_and_work_without_active_session() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, dir.path());
    app.tabs
        .open(dir.path().join("sample.rs"), "总数_2 + amount".to_owned());
    app.show(Some((1, 2)));
    app.cmd("debugWatch").unwrap();
    assert_eq!(app.debug.state.watches[0].expression, "总数_2");
    assert!(app.debug.state.watches[0].value.is_none());
    let (doc, ed) = app.active().unwrap();
    ed.select_all(doc);
    app.cmd("debugWatch").unwrap();
    assert_eq!(app.debug.state.watches[1].expression, "总数_2 + amount");
    app.debug_control(Control::RemoveWatch("总数_2".into()))
        .unwrap();
    assert_eq!(app.debug.state.watches.len(), 1);
    app.cmd("debugWatch").unwrap();
    assert!(app.debug.state.watches.is_empty());
    app.cmd("debugWatch").unwrap();
    app.cmd("debugClearWatch").unwrap();
    assert!(app.debug.state.watches.is_empty());
}

#[test]
fn inline_values_follow_each_view_and_are_not_editable_text() {
    let root = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, root.path());
    let path = root.path().join("scope.rs");
    let text = "fn a() {\n    x;\n}\nfn b() {\n    x + y;\n    x;\n    x;\n}\n";
    app.tabs.open(path.clone(), text.into());
    app.show(Some((6, 5)));
    app.debug.state = dap::Snapshot {
        phase: Phase::Paused,
        thread: Some(7),
        frame: Some(9),
        stop_id: 1,
        frames: vec![dap::Frame {
            id: 9,
            path: Some(path),
            line: 6,
            ..Default::default()
        }],
        variables: vec![
            dap::Variable {
                name: "Locals".into(),
                ..Default::default()
            },
            dap::Variable {
                target: 4,
                depth: 1,
                name: "x".into(),
                value: "雪".into(),
                ..Default::default()
            },
            dap::Variable {
                target: 5,
                depth: 2,
                name: "x".into(),
                value: "child".into(),
                ..Default::default()
            },
            dap::Variable {
                target: 7,
                depth: 1,
                name: "y".into(),
                value: "2".into(),
                ..Default::default()
            },
            dap::Variable {
                name: "Registers".into(),
                ..Default::default()
            },
            dap::Variable {
                target: 6,
                depth: 1,
                name: "x".into(),
                value: "register".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    app.cmd("split").unwrap();
    app.bounds = Rect {
        x: 0.,
        y: 0.,
        width: 520.,
        height: 360.,
    };
    app.panes.bounds = Rect {
        x: 520.,
        ..app.bounds
    };
    app.render(false);
    for view in [app.ui.viewport, app.ui.peer] {
        assert!(view.painted_value(2).is_none());
        assert!(view.painted_value(7).is_none());
        for line in [5, 6] {
            let (text, point) = view.painted_value(line).expect("inline");
            if line == 5 {
                assert_eq!(text, "x = 雪, y = 2");
                let y = (point.0 + viewport::x(8) - viewport::x(0), point.1);
                assert_eq!(view.inline_at(y), Some((line, 7)));
            } else {
                assert_eq!(text, "x = 雪");
            }
            assert_eq!(view.inline_at(point), Some((line, 4)));
        }
    }
    let (_, p) = app.ui.peer.painted_value(5).unwrap();
    app.hover_move(true, (app.panes.bounds.x + p.0, p.1));
    app.hover_alt(true);
    assert!(app.ui.peer.hover.visible());
    assert!(!app.ui.viewport.hover.visible());
    app.cmd("debugToggleInline").unwrap();
    assert!(!app.ui.peer.hover.visible());
    assert!(app.ui.viewport.painted_value(6).is_none());
    app.cmd("debugToggleInline").unwrap();
    assert!(app.ui.peer.painted_value(6).is_some());
    app.debug.state.motion_pending = true;
    app.render(false);
    assert!(app.ui.peer.painted_value(6).is_none());
    assert!(app.ui.viewport.painted_value(6).is_none());
    assert_eq!(app.active().unwrap().0.text, text);
}

fn wait(app: &mut App, label: &str, ready: impl Fn(&dap::Snapshot) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        let state = &app.debug.state;
        if ready(state) {
            return;
        }
        assert!(
            state.phase != Phase::Ended && start.elapsed() < Duration::from_secs(45),
            "Waiting for {label}: {:?} {}, frames {:?}, variables {:?}, watches {:?}, output {:?}",
            state.phase,
            state.info,
            state.frames.iter().take(5).collect::<Vec<_>>(),
            state.variables.iter().take(10).collect::<Vec<_>>(),
            state.watches,
            state.output.iter().rev().take(6).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
#[ignore = "launches lldb-dap on a temporary Rust program with two calls on one line"]
fn real_lldb_step_into_target() {
    let (adapter, args) = adapter().expect("install lldb-dap or set DEVET_DAP_ADAPTER");
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let source = root.join("step_probe.rs");
    let program = root.join(format!("step_probe{}", env::consts::EXE_SUFFIX));
    // Give both calls stable symbols even on platforms without Rust demangling.
    // Choosing the second one distinguishes targetId from an ordinary stepIn.
    let code = r#"#[inline(never)]
#[unsafe(no_mangle)]
pub fn devet_step_first(x: i32) -> i32 {
    x + 1
}
#[inline(never)]
#[unsafe(no_mangle)]
pub fn devet_step_second(x: i32) -> i32 {
    x * 2
}
fn main() {
    let result = devet_step_first(1) + devet_step_second(20);
    println!("{result}");
}
"#;
    let line = code
        .lines()
        .position(|s| s.contains("let result ="))
        .unwrap()
        + 1;
    std::fs::write(&source, code).unwrap();
    let built = std::process::Command::new("rustc")
        .current_dir(&root)
        .args(["-g", "-C", "opt-level=0", "-C", "overflow-checks=no"])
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
    eprintln!("Testing LLDB Step Into Target with {}", adapter.display());
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.open(source.clone(), Some((line, 1))).unwrap();
    app.cmd("debugBreak").unwrap();
    app.cmd("debug").unwrap();
    app.debug.program = Some(program.clone());
    app.launch_debugger(dap::Launch {
        adapter, args, root: root.clone(), adapter_id: "lldb".into(),
        arguments: json!({"program":program,"cwd":root,"stopOnEntry":false,"console":"internalConsole","args":[]}),
        points: app.debug.points.clone(),
    }).unwrap();
    wait(&mut app, "the two-call source line", |s| {
        selected(s).is_some()
    });
    let caller = selected(&app.debug.state).unwrap();
    assert_eq!(caller.line, line, "{caller:?}");
    let at = app.debug.state.paused_at().unwrap();
    // Some versions bind the breakpoint to multiple columns on this line.
    app.cmd("debugClear").unwrap();
    wait(&mut app, "remove the caller breakpoint", |s| {
        locate(&s.verified, &source).is_empty()
    });
    let request = app.cmd("debugStepIntoTarget");
    if !app.debug.state.supports_step_targets {
        let error = request.unwrap_err();
        assert!(error.contains("support"), "{error}");
        eprintln!("LLDB supportsStepInTargetsRequest=false · {error}");
    } else {
        request.unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "debugStepIntoTarget");
        wait(&mut app, "stepInTargets reply", |s| {
            s.step_targets.is_some()
        });
        let targets = app.debug.state.step_targets.clone().unwrap();
        assert_eq!(targets.at, at);
        eprintln!("LLDB supportsStepInTargetsRequest=true · {targets:?}");
        assert!(targets.error.is_none(), "{targets:?}");
        if targets.items.is_empty() {
            eprintln!("LLDB returned no targets on the two-call source line");
            assert!(
                !app.ui
                    .choices
                    .get_untracked()
                    .iter()
                    .any(|row| matches!(row.action, Action::DebugStepTarget(..)))
            );
            if app.ui.palette.get_untracked() == "debugStepIntoTarget" {
                app.act(Action::Cmd("dismiss".into())).unwrap();
            }
        } else {
            let (name, target) = ["devet_step_second", "devet_step_first"]
                .into_iter()
                .find_map(|name| {
                    targets
                        .items
                        .iter()
                        .find(|item| item.label.contains(name))
                        .map(|item| (name, item))
                })
                .unwrap_or_else(|| panic!("Missing fixture function in {targets:?}"));
            let expected = Action::DebugStepTarget(app.debug.serial, at, targets.token, target.id);
            let action = app
                .ui
                .choices
                .get_untracked()
                .into_iter()
                .find(|row| row.action == expected)
                .expect("target appears in the workbench picker")
                .action;
            app.act(action).unwrap();
            wait(&mut app, "stepIn with the selected targetId", |s| {
                s.stop_id > at.stop_id && selected(s).is_some()
            });
            let callee = selected(&app.debug.state).unwrap();
            assert!(
                callee.name.contains(name),
                "Selected {target:?}, stopped in {callee:?}"
            );
            assert!(app.debug.state.step_targets.is_none());
            eprintln!(
                "LLDB selected target {} · stopped in {} at line {}",
                target.id, callee.name, callee.line
            );
        }
    }
    app.cmd("debugStart").unwrap();
    wait(&mut app, "step target probe exit", |s| {
        s.phase == Phase::Ended
    });
    assert!(app.debug.client.is_none());
}

#[test]
#[ignore = "launches lldb-dap with a local Rust program compiled with debug symbols"]
fn real_lldb_break_stack_variables_step_and_continue() {
    let (adapter, args) = adapter().expect("install lldb-dap or set DEVET_DAP_ADAPTER");
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let source = root.join("probe.rs");
    let program = root.join(format!("probe{}", env::consts::EXE_SUFFIX));
    std::fs::write(
        &source,
        concat!(
            "#[inline(never)] #[allow(unused_mut)]\n",
            "fn adjust(input: i32) -> i32 {\n",
            "    let mut subtotal = input + 4;\n",
            "    let answer = subtotal * 2;\n",
            "    answer + 1\n",
            "}\n",
            "fn main() { println!(\"probe \\x1b[1;32mready\\x1b[0m!\");\n",
            "    let value = adjust(1) + adjust(17);\n",
            "    let value = std::hint::black_box(value);\n",
            "    println!(\"value = {}\", value);\n",
            "    inspect_watch();\n",
            "}\n",
            "#[repr(C)] struct Coordinates { x: i32, y: i32 }\n",
            "#[repr(C)] struct Record { count: i32, position: Coordinates }\n",
            "#[inline(never)]\n",
            "fn inspect_watch() {\n",
            "    let record = Record { count: 73, position: Coordinates { x: 31, y: 42 } };\n",
            "    std::hint::black_box(&record);\n",
            "}\n",
        ),
    )
    .unwrap();
    let built = std::process::Command::new("rustc")
        .current_dir(&root)
        .args(["-g", "-C", "opt-level=0"])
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
    eprintln!("Testing DAP {}", adapter.display());
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.open(source.clone(), Some((3, 1))).unwrap();
    enter(&mut app, "debugLogPoint", "probe input {input}").unwrap();
    enter(&mut app, "debugHitCount", "2").unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 4, 1, false);
    enter(&mut app, "debugCondition", "subtotal == 21").unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 4, 20, false);
    app.cmd("debugWatch").unwrap();
    assert_eq!(app.debug.state.watches[0].expression, "subtotal");
    app.cmd("debug").unwrap();
    window.renderer().set_viewport(1280, 720, 1.).unwrap();
    window
        .mount(ui::workbench(app.ui, app.bus.clone()))
        .unwrap();
    app.debug.program = Some(program.clone());
    app.launch_debugger(dap::Launch{
        adapter,args,root:root.clone(),adapter_id:"lldb".to_owned(),
        arguments:json!({"program":program,"cwd":root,"stopOnEntry":false,"console":"internalConsole","args":[]}),
        points:app.debug.points.clone(),
    }).unwrap();
    wait(&mut app, "a breakpoint in adjust", |s| {
        s.phase == Phase::Paused && s.frames.len() >= 2
    });
    assert!(app.ui.activity.debugging.get_untracked());
    let first = selected(&app.debug.state).unwrap().clone();
    assert_eq!(first.line, 4, "{first:?}");
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(doc).0, 4);
    assert_eq!(locate(&app.debug.state.verified, &source), [3, 4]);
    wait(&mut app, "subtotal = 21", |s| {
        s.variables
            .iter()
            .any(|v| v.name.contains("subtotal") && v.value.contains("21"))
    });
    for _ in 0..4 {
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        app.poll();
    }
    app.render(false);
    let view = app.ui.viewport;
    let (label, point) = view.painted_value(4).expect("paused inline subtotal");
    assert!(label.contains("subtotal = 21"), "{label}");
    let target = app
        .debug
        .state
        .variables
        .iter()
        .find(|v| v.name == "subtotal")
        .unwrap()
        .target;
    let point = (
        point.0 + viewport::x(label.find("subtotal = 21").unwrap()) - viewport::x(0),
        point.1,
    );
    assert_eq!(view.inline_at(point), Some((4, target)), "{label}");
    eprintln!("LLDB line 4: {label} at {point:?}");
    let before = app.active().unwrap().1.head;
    app.hover_move(false, (app.bounds.x + point.0, app.bounds.y + point.1));
    wait(&mut app, "inline debug hover", |s| {
        s.hover.as_ref().is_some_and(|h| {
            h.rows
                .first()
                .is_some_and(|v| v.name == "subtotal" && v.value.contains("21"))
        })
    });
    assert!(view.values.visible());
    let old = app.debug.state.hover.as_ref().unwrap().clone();
    window
        .app()
        .settle(glory::App::DEFAULT_SETTLE_PASSES)
        .unwrap();
    let (tx, rx) = mpsc::channel();
    app.scope
        .request(
            Query::Bounds(view.values.node.get_untracked().unwrap()),
            move |r| {
                if let Ok(QueryValue::Bounds(rect)) = r {
                    tx.send(rect).unwrap();
                }
            },
        )
        .unwrap();
    window
        .app()
        .settle(glory::App::DEFAULT_SETTLE_PASSES)
        .unwrap();
    let rect = rx.try_recv().unwrap();
    assert!(
        rect.width >= 166. && rect.height >= 64. && app.over_hover((rect.x + 8., rect.y + 8.)),
        "{rect:?} {:?}",
        app.bounds
    );
    app.hover_alt(true);
    assert!(!view.values.visible());
    assert!(view.hover.visible());
    app.hover_alt(false);
    wait(&mut app, "restored hover", |s| {
        s.hover
            .as_ref()
            .is_some_and(|h| h.token != old.token && !h.rows.is_empty())
    });
    app.act(Action::DebugHover(old.token, 0, "close")).unwrap();
    assert!(view.values.visible());
    assert_eq!(app.active().unwrap().1.head, before);
    app.dismiss_hover();
    wait(&mut app, "dismissed hover", |s| s.hover.is_none());
    eprintln!("LLDB inline {label}, pointer hover and Alt restore verified");
    let watch_has_subtotal = |s: &dap::Snapshot| {
        s.watches.iter().any(|watch| {
            watch.expression == "subtotal"
                && !watch.error
                && watch
                    .value
                    .as_deref()
                    .is_some_and(|value| value.contains("21"))
        })
    };
    wait(&mut app, "watch subtotal = 21", watch_has_subtotal);
    wait(&mut app, "second-hit logpoint", |s| {
        s.output.iter().any(|o| o.contains("probe input 17"))
    });
    // This test owns the launched probe. Only use references supplied for
    // its selected frame, and remove any watchpoint before resuming.
    let local = app
        .debug
        .state
        .variables
        .iter()
        .find(|v| v.name.contains("subtotal") && v.target != 0)
        .unwrap()
        .clone();
    eprintln!(
        "LLDB capabilities: readMemory={}, subtotal reference={}, disassemble={}, frame instruction reference={}, data breakpoints={}",
        app.debug.state.supports_memory,
        local.has_memory,
        app.debug.state.supports_disassembly,
        first.has_instructions,
        app.debug.state.supports_data,
    );
    if app.debug.state.supports_memory && local.has_memory {
        app.cmd(&format!("debugMemory:{}", local.target)).unwrap();
        wait(&mut app, "read local variable memory", |s| {
            s.memory.is_some() || s.info.starts_with("readMemory:")
        });
        eprintln!("LLDB readMemory: {}", app.debug.state.info);
        let page = app
            .debug
            .state
            .memory
            .as_ref()
            .expect("readMemory for subtotal");
        assert_eq!(page.target, local.target);
        assert!(page.bytes.len() + page.unreadable <= dap::MEMORY_PAGE);
        assert!(!page.bytes.is_empty() || page.unreadable > 0);
        eprintln!(
            "LLDB subtotal: {} bytes, {} unreadable",
            page.bytes.len(),
            page.unreadable
        );
        app.cmd("debugInspectClose").unwrap();
    }
    if app.debug.state.supports_disassembly && first.has_instructions {
        app.cmd("debugDisassemble").unwrap();
        wait(&mut app, "disassemble current frame", |s| {
            s.disassembly.is_some() || s.info.starts_with("disassemble:")
        });
        eprintln!("LLDB disassemble: {}", app.debug.state.info);
        let page = app
            .debug
            .state
            .disassembly
            .as_ref()
            .expect("disassemble adjust");
        assert!(!page.instructions.is_empty());
        assert!(page.instructions.len() <= dap::INSTRUCTION_PAGE);
        eprintln!("LLDB adjust: {} instructions", page.instructions.len());
        app.cmd("debugInspectClose").unwrap();
    }
    if app.debug.state.supports_data {
        app.cmd(&format!("debugDataBreak:{}", local.target))
            .unwrap();
        wait(&mut app, "query local data breakpoint", |s| {
            s.data_info.is_some() || s.info.starts_with("dataBreakpointInfo:")
        });
        if let Some(info) = app.debug.state.data_info.clone() {
            assert_eq!(info.target, local.target);
            app.cmd("choose").unwrap();
            wait(&mut app, "set local data breakpoint", |s| {
                s.data_breakpoints
                    .iter()
                    .any(|p| p.token == info.token && (p.verified || p.message != "Pending"))
                    || s.info.starts_with("setDataBreakpoints:")
            });
            if let Some(point) = app.debug.state.data_breakpoints.first() {
                eprintln!(
                    "LLDB subtotal data breakpoint: access={}, verified={}, message={}",
                    point.access_type, point.verified, point.message
                );
                assert!(info.access_types.contains(&point.access_type));
                assert!(point.verified || !point.message.is_empty());
                app.cmd(&format!("debugDataRemove:{}", info.token)).unwrap();
                wait(&mut app, "remove local data breakpoint", |s| {
                    s.data_breakpoints.is_empty() && s.info == "0 data breakpoints"
                });
                eprintln!("LLDB subtotal data breakpoint removed");
            } else {
                eprintln!("LLDB declined data breakpoint: {}", app.debug.state.info);
            }
        } else {
            eprintln!(
                "LLDB subtotal data breakpoint unavailable: {}",
                app.debug.state.info
            );
            app.act(Action::Cmd("dismiss".into())).unwrap();
        }
    } else {
        eprintln!("LLDB data breakpoints unsupported");
    }
    assert_eq!(
        app.debug
            .state
            .output
            .iter()
            .filter(|o| o.contains("probe input"))
            .count(),
        1
    );
    enter(&mut app, "debugConsole", "subtotal").unwrap();
    wait(&mut app, "REPL subtotal = 21", |s| {
        s.output
            .windows(2)
            .any(|rows| rows[0] == "> subtotal" && rows[1].contains("21"))
    });
    app.cmd("debugConsole").unwrap();
    app.cmd("choose").unwrap();
    assert_eq!(app.ui.filter.get_untracked(), "subtotal");
    app.act(Action::Cmd("dismiss".into())).unwrap();
    app.act(Action::Cmd("debugConsoleShow".into())).unwrap();
    let console = app.ui.debug.console;
    assert!(
        app.debug
            .state
            .console
            .iter()
            .any(|r| r.kind == dap::ConsoleKind::Input && r.text == "subtotal")
    );
    assert!(
        app.debug
            .state
            .console
            .iter()
            .any(|r| r.kind == dap::ConsoleKind::Result && r.text.contains("21"))
    );
    let settle_console = |app: &mut App| {
        for _ in 0..3 {
            window
                .app()
                .settle(glory::App::DEFAULT_SETTLE_PASSES)
                .unwrap();
            app.poll();
        }
    };
    settle_console(&mut app);
    wait(&mut app, "colored probe stdout", |s| {
        s.console.iter().any(|row| row.text == "probe ready!")
    });
    let line = app
        .debug
        .state
        .console
        .iter()
        .find(|row| row.text == "probe ready!")
        .unwrap();
    assert_eq!(line.spans.len(), 1, "{line:?}");
    assert_eq!(line.spans[0].range, 6..11);
    assert!(line.spans[0].style.bold);
    assert_eq!(
        line.spans[0].style.foreground,
        Some(dap::ConsoleColor::Indexed(2))
    );
    assert_eq!(
        app.console_copy_text(Some(line.id)).unwrap(),
        "probe ready!"
    );
    eprintln!("LLDB captured bold green ready at 6..11 and copied plain probe ready!");
    let node = console.input.get_untracked().unwrap();
    let previous_transcript = app.debug.state.console.clone();
    set(console.expression, "subt".into());
    settle_console(&mut app);
    app.scope
        .set_input_selection(
            node,
            glory::render::TextSelection {
                start: 4,
                end: 4,
                ..Default::default()
            },
        )
        .unwrap();
    settle_console(&mut app);
    app.request_console_suggestions(true);
    settle_console(&mut app);
    if app.debug.state.supports_completions {
        wait(&mut app, "console completion reply", |s| {
            s.completions.is_some()
        });
        let reply = app.debug.state.completions.as_ref().unwrap();
        assert_eq!(Some(reply.at), app.debug.state.paused_at());
        eprintln!(
            "LLDB console completions for subt: {} targets, error={:?}",
            reply.items.len(),
            reply.error
        );
    }
    let suggestion = console
        .suggestions
        .get_untracked()
        .into_iter()
        .find(|r| r.label.starts_with("subtotal"))
        .expect("adapter or history subtotal");
    app.act(Action::ConsoleSuggest(suggestion.epoch, suggestion.index))
        .unwrap();
    settle_console(&mut app);
    assert_eq!(console.expression.get_untracked(), "subtotal");
    assert_eq!(previous_transcript, app.debug.state.console);
    eprintln!(
        "LLDB console accepted subtotal from {}, transcript unchanged",
        if suggestion.history {
            "history"
        } else {
            "adapter"
        }
    );
    set(console.expression, "input".into());
    app.act(Action::FieldChanged(Focus::Console)).unwrap();
    assert!(app.console_key(
        &wingy::keyboard::Key::Named(wingy::keyboard::NamedKey::Enter),
        Default::default(),
        false
    ));
    wait(&mut app, "panel evaluation of input = 17", |s| {
        s.console.windows(2).any(|rows| {
            rows[0].kind == dap::ConsoleKind::Input
                && rows[0].text == "input"
                && rows[1].kind == dap::ConsoleKind::Result
                && rows[1].text.contains("17")
        })
    });
    assert!(console.expression.get_untracked().is_empty());
    app.cmd("debugConsoleFind").unwrap();
    set(console.query, "subtotal".into());
    app.act(Action::FieldChanged(Focus::ConsoleFind)).unwrap();
    app.cmd("debugConsoleFilter").unwrap();
    set(console.filter_text, "!*".into());
    app.act(Action::FieldChanged(Focus::ConsoleFilter)).unwrap();
    assert!(app.console_key(
        &wingy::keyboard::Key::Named(wingy::keyboard::NamedKey::Enter),
        Default::default(),
        false
    ));
    app.cmd("debugConsoleFuzzy").unwrap();
    set(console.query, "sbtl".into());
    app.act(Action::FieldChanged(Focus::ConsoleFind)).unwrap();
    let filtered = app.console_copy_text(None).unwrap();
    assert!(
        filtered.contains("> subtotal")
            && filtered.contains("21")
            && filtered.contains("> input")
            && !filtered.contains("probe input")
    );
    assert_eq!(app.saved_console_filter().history, ["!*"]);
    eprintln!("LLDB console filter excluded runtime log and kept both REPL evaluations");
    window
        .app()
        .settle(glory::App::DEFAULT_SETTLE_PASSES)
        .unwrap();
    let through = app.debug.state.console.last().unwrap().id;
    app.cmd("debugConsoleClear").unwrap();
    wait(&mut app, "debug console clear acknowledgement", |s| {
        s.console_cleared >= through
    });
    assert!(app.debug.state.console.iter().all(|r| r.id > through));
    assert_eq!(app.debug.history[0], "input");
    eprintln!(
        "LLDB console verified subtotal = 21, input = 17, clear through {through} and retained history"
    );
    app.cmd("hidePanel").unwrap();
    window
        .app()
        .settle(glory::App::DEFAULT_SETTLE_PASSES)
        .unwrap();
    eprintln!(
        "DAP paused at line 4 with subtotal=21 and {} stack frames",
        app.debug.state.frames.len()
    );
    let caller = app
        .debug
        .state
        .frames
        .iter()
        .find(|f| f.line == 8 && f.id != first.id)
        .expect("caller frame")
        .id;
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 4, 20, false);
    app.poll();
    app.cmd("debugShowValue").unwrap();
    wait(&mut app, "value at cursor", |s| {
        s.hover
            .as_ref()
            .is_some_and(|h| h.expression == "subtotal" && !h.rows.is_empty())
    });
    let card = app.debug.state.hover.as_ref().unwrap().clone();
    let previous_watch = app.debug.state.watches[0].entry();
    app.act(Action::DebugHover(card.token, card.rows[0].target, "watch"))
        .unwrap();
    let pair = app.saved_watch_entries();
    assert_eq!(pair.len(), 2);
    assert_eq!(pair[0], previous_watch);
    assert_eq!(pair[1].name, previous_watch.name);
    assert_ne!(pair[1].id, previous_watch.id);
    wait(&mut app, "duplicate from hover", |s| {
        s.watches
            .iter()
            .all(|w| w.value.as_deref().is_some_and(|v| v.contains("21")))
    });
    app.cmd("debugShowValue").unwrap();
    wait(&mut app, "hover before frame switch", |s| {
        s.hover
            .as_ref()
            .is_some_and(|h| h.token != card.token && !h.rows.is_empty())
    });
    app.debug_control(Control::Frame(caller)).unwrap();
    wait(&mut app, "caller evaluated watch", |s| {
        s.frame == Some(caller) && s.watches.iter().all(|w| w.value.is_some())
    });
    assert!(!watch_has_subtotal(&app.debug.state));
    assert!(app.debug.state.hover.is_none());
    assert!(!view.values.visible());
    assert!(view.painted_value(4).is_none());
    assert_eq!(
        app.ui.cursor.get_untracked().split(',').next(),
        Some("Ln 8")
    );
    app.debug_control(Control::Frame(first.id)).unwrap();
    wait(&mut app, "callee refreshed watch", |s| {
        s.frame == Some(first.id)
            && s.watches
                .iter()
                .all(|w| w.value.as_deref().is_some_and(|v| v.contains("21")))
    });
    assert_eq!(app.saved_watch_entries(), pair);
    if let Some(filter) = app.debug.state.exception_filters.first().cloned() {
        app.cmd("debugExceptions").unwrap();
        assert!(!app.ui.choices.get_untracked().is_empty());
        app.act(Action::Cmd("dismiss".into())).unwrap();
        for enabled in [!filter.enabled, filter.enabled] {
            app.cmd(&format!("debugExceptionToggle:{}", filter.token))
                .unwrap();
            wait(&mut app, "exception filter response", |s| {
                s.info.starts_with("setExceptionBreakpoints:")
                    || (s.info.starts_with("Exception filters ·")
                        && s.exception_filters
                            .iter()
                            .any(|r| r.token == filter.token && r.enabled == enabled))
            });
            eprintln!(
                "LLDB {} enabled={enabled}: {}",
                filter.id, app.debug.state.info
            );
            if app.debug.state.info.starts_with("setExceptionBreakpoints:") {
                break;
            }
        }
    } else {
        eprintln!("LLDB no exception filters");
    }
    if app.debug.state.supports_instructions
        && app.debug.state.supports_disassembly
        && first.has_instructions
    {
        app.cmd("debugDisassemble").unwrap();
        wait(&mut app, "instruction selection", |s| {
            s.disassembly.is_some()
        });
        let page = app.debug.state.disassembly.as_ref().unwrap();
        let address = page.instructions[1].address.clone();
        let stop = app.debug.state.stop_id;
        let toggle = format!(
            "debugInstructionToggle:{}:{stop}:{}:{}:{address}",
            app.debug.serial, first.id, page.offset
        );
        app.cmd(&toggle).unwrap();
        wait(&mut app, "instruction breakpoint response", |s| {
            s.info.starts_with("setInstructionBreakpoints:")
                || s.instruction_breakpoints
                    .iter()
                    .any(|r| r.address == address && (r.verified || r.message != "Pending"))
        });
        eprintln!("LLDB instruction {address}: {}", app.debug.state.info);
        if let Some(point) = app.debug.state.instruction_breakpoints.first().cloned() {
            if point.verified {
                app.cmd("debugStart").unwrap();
                wait(&mut app, "instruction breakpoint hit", |s| {
                    s.stop_id > stop && s.phase == Phase::Paused && selected(s).is_some()
                });
                app.cmd("debugDisassemble").unwrap();
                wait(&mut app, "disassembly after instruction stop", |s| {
                    s.disassembly.is_some()
                });
                assert_eq!(
                    app.debug.state.disassembly.as_ref().unwrap().instructions[0].address,
                    address
                );
                assert!(app.cmd(&toggle).is_err());
                eprintln!("LLDB stopped on {address}, old instruction action rejected");
            }
            app.cmd(&format!("debugInstructionRemove:{}", point.token))
                .unwrap();
            wait(&mut app, "clear instruction breakpoint", |s| {
                s.instruction_breakpoints.is_empty()
                    && s.info.starts_with("Instruction breakpoints · 0/0")
            });
        }
        app.cmd("debugInspectClose").unwrap();
    } else {
        eprintln!("LLDB instruction breakpoints unavailable");
    }
    let stop = app.debug.state.stop_id;
    app.cmd("debugNext").unwrap();
    wait(&mut app, "step over", |s| {
        s.stop_id > stop && selected(s).is_some_and(|f| f.line != 4)
    });
    app.cmd("debugStart").unwrap();
    wait(&mut app, "program exit", |s| s.phase == Phase::Ended);
    assert!(app.debug.state.watches[0].value.is_none());
    assert!(
        !app.debug
            .state
            .output
            .iter()
            .any(|s| s.contains("threads: notStopped"))
    );
    assert!(app.debug.client.is_none());
    assert!(!app.ui.activity.debugging.get_untracked());
    eprintln!("DAP switched frames, stepped and exited");
    verify_real_cursor(&mut app, &source);
    trigger_tests::verify_real_trigger(&mut app, &source);
    inline_tests::verify_real_inline(&mut app, &source);
    assignment_tests::verify_real_assignment(&mut app, &source);
    watch_tests::verify_real_watch(&mut app, &source);
}

// Reuse the program and debug info above. The first two targets are executed
// again on the second call, when only the original condition should stop us.
fn verify_real_cursor(app: &mut App, source: &Path) {
    app.cmd("debugClear").unwrap();
    app.cmd("debugClearWatch").unwrap();
    app.open(source.to_owned(), Some((4, 1))).unwrap();
    enter(app, "debugCondition", "subtotal == 21").unwrap();
    // The caller runs before either cursor target. An accidentally enabled
    // breakpoint here would stop the program before it entered adjust().
    for action in [GutterAction::Add, GutterAction::Disable] {
        let menu = app.open_gutter(false, 8, 15., 210.).unwrap();
        app.act(Action::Gutter(menu, action)).unwrap();
    }
    assert!(app.debug.options(source, 8).disabled);
    let settings = app.debug.settings.clone();
    let points = app.debug.points.clone();
    assert_eq!(locate(&points, source), [4, 8]);
    assert!(
        app.cmd("debugRunToCursor")
            .unwrap_err()
            .contains("conflicts")
    );
    // An ordinary stop at the start of main would intercept the launch if
    // the user policy were applied only after the adapter had started.
    let menu = app.open_gutter(false, 7, 15., 186.).unwrap();
    app.act(Action::Gutter(menu, GutterAction::Add)).unwrap();
    app.cmd("debugMute").unwrap();
    assert!(app.debug.muted);
    assert_eq!(locate(&app.debug.points, source), [4, 7, 8]);
    app.show(Some((3, 1)));
    let old = app.debug.serial;
    app.cmd("debugRunToCursor").unwrap();
    assert!(app.debug.serial > old);
    assert_eq!(app.debug.state.run_target.as_ref().unwrap().line, 3);
    wait(app, "launch to first cursor", |s| {
        s.phase == Phase::Paused && selected(s).is_some()
    });
    assert_eq!(selected(&app.debug.state).unwrap().line, 3);
    let first = app.debug.state.paused_at().unwrap();
    assert!(app.debug.state.run_target.is_none());
    let serial = app.debug.serial;
    assert!(app.debug.muted && app.debug.state.breakpoints_muted);
    assert!(locate(&app.debug.state.verified, source).is_empty());
    app.act(Action::SourcePoint(
        serial,
        source.to_owned(),
        7,
        PointOptions::default(),
        None,
    ))
    .unwrap();
    assert!(app.debug.muted);
    app.cmd("debugMute").unwrap();
    wait(app, "reactivate conditional breakpoint while paused", |s| {
        !s.breakpoints_muted && locate(&s.verified, source) == [4]
    });
    assert!(!app.debug.muted);
    assert_eq!(app.debug.state.paused_at(), Some(first));
    assert_eq!(app.debug.points, points);
    assert_eq!(app.debug.settings, settings);
    eprintln!("LLDB muted startup reached cursor 3 · reactivated 4 · kept 8 disabled");
    assert!(
        app.act(Action::DebugMotion(old, Some(first), "debugNext"))
            .is_err()
    );
    eprintln!(
        "LLDB launched to line 3 · supportsStepBack={} supportsRestartFrame={} canRestart={:?}",
        app.debug.state.supports_step_back,
        app.debug.state.supports_restart_frame,
        selected(&app.debug.state).unwrap().can_restart
    );
    if !app.debug.state.supports_step_back {
        assert!(app.cmd("debugStepBack").unwrap_err().contains("reverse"));
        assert!(app.cmd("debugReverseContinue").is_err());
    }
    if !app.debug.state.can_restart_frame() {
        assert!(app.cmd("debugRestartFrame").is_err());
    }
    app.show(Some((5, 1)));
    app.act(Action::DebugMotion(serial, Some(first), "debugRunToCursor"))
        .unwrap();
    wait(app, "second cursor", |s| {
        s.stop_id > first.stop_id && selected(s).is_some()
    });
    assert_eq!(selected(&app.debug.state).unwrap().line, 5);
    assert!(app.debug.state.run_target.is_none());
    assert!(
        app.act(Action::DebugMotion(serial, Some(first), "debugStart"))
            .is_err()
    );
    assert_eq!(app.debug.points, points);
    assert_eq!(app.debug.settings, settings);
    let second = app.debug.state.stop_id;
    app.cmd("debugStart").unwrap();
    wait(app, "original conditional stop", |s| {
        s.stop_id > second && selected(s).is_some()
    });
    assert_eq!(selected(&app.debug.state).unwrap().line, 4);
    wait(app, "preserved conditional value", |s| {
        s.variables
            .iter()
            .any(|v| v.name == "subtotal" && v.value.contains("21"))
    });
    assert_eq!(locate(&app.debug.state.verified, source), [4]);
    let third = app.debug.state.stop_id;
    // Keep the caret on the conditional breakpoint. A cursor-based dispatch
    // would conflict with that point instead of running to the caller.
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(doc).0, 4);
    let menu = app.open_gutter(false, 9, 15., 236.).unwrap();
    app.act(Action::Gutter(menu, GutterAction::Run)).unwrap();
    assert!(app.ui.gutter.get_untracked().is_none());
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(doc).0, 4);
    wait(
        app,
        "gutter target in caller and temporary point removal",
        |s| {
            s.stop_id > third
                && selected(s).is_some()
                && s.run_target.is_none()
                && locate(&s.verified, source) == [4]
        },
    );
    assert_eq!(selected(&app.debug.state).unwrap().line, 9);
    assert_eq!(app.debug.points, points);
    assert_eq!(app.debug.settings, settings);
    let fourth = app.debug.state.stop_id;
    app.cmd("debugStart").unwrap();
    wait(app, "no remaining temporary breakpoints", |s| {
        s.phase == Phase::Ended || s.stop_id > fourth
    });
    assert_eq!(app.debug.state.phase, Phase::Ended);
    assert!(app.debug.state.run_target.is_none());
    assert_eq!(app.debug.points, points);
    assert_eq!(app.debug.settings, settings);
    eprintln!(
        "Verified LLDB Run to Cursor · startup 3 → paused 5 → condition 4 → gutter 9 → exit · skipped disabled 8"
    );
}

#[test]
#[ignore = "compiles and attaches lldb-dap exclusively to a child created by this test"]
fn real_lldb_function_breakpoint_and_guarded_detach() {
    use std::process::{Child, Command, Stdio};

    struct Probe(Child);
    impl Drop for Probe {
        fn drop(&mut self) {
            // Always reap our own child, including on assertion failures.
            if !matches!(self.0.try_wait(), Ok(Some(_))) {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }
    struct SessionGuard<'a>(&'a mut App);
    impl Drop for SessionGuard<'_> {
        fn drop(&mut self) {
            self.0.shutdown_debugger();
        }
    }

    let (adapter_path, args) = adapter().expect("install lldb-dap or set DEVET_DAP_ADAPTER");
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let source = root.join("attach_sample.rs");
    let program = root.join(format!("attach_sample{}", env::consts::EXE_SUFFIX));
    std::fs::write(
        &source,
        r#"
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn devet_attach_probe(x: u64) -> u64 {
    // Keep the first instruction in this function's own source line.
    // With MSVC debug info LLDB expands inlined std helpers above it.
    x + 1
}
fn main() {
    // Under Linux Yama, allow only the test parent and its debugger children
    // to trace this disposable sample. No system settings are changed.
    #[cfg(target_os="linux")]
    unsafe {
        unsafe extern "C" { fn getppid() -> i32; fn prctl(option:i32, ...) -> i32; }
        let _ = prctl(0x59616d61, getppid() as usize, 0usize, 0usize, 0usize);
    }
    let mut n = 0;
    loop {
        n = devet_attach_probe(n);
        std::fs::write("pulse",n.to_string()).unwrap();
        if n>450 { break; }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}
"#,
    )
    .unwrap();
    let built = Command::new("rustc")
        .current_dir(&root)
        .args(["-g", "-C", "opt-level=0"])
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
    // Function breakpoints must also work independently of attach support.
    {
        let win = WindowApp::new();
        let mut editor = create(&win, &root);
        let guard = SessionGuard(&mut editor);
        let app = &mut *guard.0;
        enter(app, "debugAddFunction", "devet_attach_probe").unwrap();
        app.launch_debugger(dap::Launch {
            adapter: adapter_path.clone(),
            args,
            root: root.clone(),
            adapter_id: "lldb".into(),
            arguments: json!({"program":program,"cwd":root,"stopOnEntry":false,"args":[]}),
            points: Default::default(),
        })
        .unwrap();
        wait(app, "function breakpoint in launched program", |s| {
            s.phase == Phase::Paused && !s.frames.is_empty()
        });
        assert!(
            app.debug.state.supports_functions
                && app
                    .debug
                    .state
                    .frames
                    .iter()
                    .any(|f| f.name.contains("devet_attach_probe"))
        );
        app.cmd("debugStop").unwrap();
        wait(app, "stop launched program", |s| s.phase == Phase::Ended);
        eprintln!("LLDB hit devet_attach_probe in launch mode");
    }
    let mut target = Probe(
        Command::new(&program)
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = target.0.id();
    let pulse = || {
        std::fs::read_to_string(root.join("pulse"))
            .ok()?
            .parse::<u64>()
            .ok()
    };
    let await_pulse = |target: &mut Probe, previous: u64| {
        let start = Instant::now();
        loop {
            assert!(target.0.try_wait().unwrap().is_none(), "Test child exited");
            if let Some(n) = pulse()
                && n > previous
            {
                return n;
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "Test child did not advance after pulse {previous}"
            );
            std::thread::sleep(Duration::from_millis(40));
        }
    };
    await_pulse(&mut target, 0);
    let win = WindowApp::new();
    let mut editor = create(&win, &root);
    let guard = SessionGuard(&mut editor);
    let app = &mut *guard.0;
    app.open(source.clone(), Some((4, 1))).unwrap();
    enter(app, "debugAddFunction", "devet_attach_probe").unwrap();
    enter(app, "debugAttach", &pid.to_string()).unwrap();
    assert!(app.debug.client.is_none());
    assert!(
        matches!(app.review.as_ref(),Some(Review::Attach{pid:chosen,adapter,expected:None}) if *chosen==pid && adapter==&adapter_path)
    );
    assert_eq!(app.choice, 0);
    app.finish_review(app.review_id, false).unwrap();
    assert!(app.debug.client.is_none());
    // The real session uses the sampled identity of this test's own child.
    processes::pick_child(app, pid);
    assert!(
        matches!(&app.review,Some(Review::Attach{pid:chosen,expected:Some(id),..}) if *chosen==pid && id.pid==pid && id.started!=0)
    );
    assert_eq!(app.choice, 0);
    assert!(target.0.try_wait().unwrap().is_none());
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(app.debug.attached_pid, Some(pid));
    #[cfg(windows)]
    {
        wait(app, "Windows detach check", |s| s.phase != Phase::Starting);
        if app.debug.state.phase == Phase::Ended {
            let result = &app.debug.state.info;
            assert!(
                result.starts_with("Attach blocked · Adapter failed to preserve the test process")
                    || result
                        .starts_with("Attach blocked · Adapter did not exit cleanly after detach"),
                "{result}"
            );
            assert_eq!(app.debug.state.stop_id, 0);
            assert!(app.debug.client.is_none() && app.debug.attached_pid.is_none());
            let after = await_pulse(&mut target, pulse().unwrap_or_default());
            await_pulse(&mut target, after);
            eprintln!("Windows detach check: {result} Target still responding.");
            return;
        }
    }
    // Some adapters initially suspend on attach before the first breakpoint.
    let mut previous = 0;
    for _ in 0..3 {
        wait(app, "function breakpoint", |s| {
            s.stop_id > previous && s.phase == Phase::Paused && !s.frames.is_empty()
        });
        let state = &app.debug.state;
        if state
            .frames
            .iter()
            .any(|f| f.name.contains("devet_attach_probe"))
        {
            break;
        }
        previous = state.stop_id;
        app.cmd("debugStart").unwrap();
    }
    let state = &app.debug.state;
    assert!(state.attached && state.supports_functions);
    assert!(
        state
            .frames
            .iter()
            .any(|f| f.name.contains("devet_attach_probe")
                && f.path
                    .as_ref()
                    .is_some_and(|p| dunce::canonicalize(p).is_ok_and(|path| path == source))),
        "Expected devet_attach_probe in the test source, got {:?} · {}",
        state.frames,
        state.info
    );
    eprintln!("Attached to child {pid} and stopped in devet_attach_probe");
    app.cmd("debugFunctionToggle:devet_attach_probe").unwrap();
    app.cmd("debugStart").unwrap();
    wait(app, "continue after function breakpoint", |s| {
        s.phase == Phase::Running
    });
    let before = pulse().unwrap_or_default();
    await_pulse(&mut target, before);
    app.cmd("debugPause").unwrap();
    wait(app, "pause attached child", |s| s.phase == Phase::Paused);
    let stopped = pulse().unwrap_or_default();
    app.cmd("debugDetach").unwrap();
    wait(app, "detach", |s| s.phase == Phase::Ended);
    assert!(app.debug.client.is_none() && app.debug.attached_pid.is_none());
    let after = await_pulse(&mut target, stopped);
    await_pulse(&mut target, after);
    eprintln!("Detached from child {pid}; heartbeat continued");
}
