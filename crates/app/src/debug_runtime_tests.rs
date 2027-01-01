use super::*;

fn session() -> Debugger {
    Debugger {
        serial: 9,
        state: Snapshot {
            phase: Phase::Paused,
            frame: Some(4),
            stop_id: 8,
            frames: vec![dap::Frame {
                id: 4,
                name: "main".into(),
                has_instructions: true,
                ..Default::default()
            }],
            supports_instruction_conditions: true,
            supports_instruction_hits: true,
            supports_instructions: true,
            supports_disassembly: true,
            disassembly: Some(dap::DisassemblyPage {
                offset: 0,
                instructions: vec![
                    dap::Instruction {
                        address: "0x20".into(),
                        text: "nop".into(),
                        ..Default::default()
                    },
                    dap::Instruction {
                        address: "0x22".into(),
                        text: "<unavailable>".into(),
                        ..Default::default()
                    },
                ],
            }),
            instruction_breakpoints: vec![InstructionBreakpoint {
                token: 13,
                address: "0x20".into(),
                condition: "i > 5".into(),
                hit_condition: "3".into(),
                verified: true,
                ..Default::default()
            }],
            exception_filters: vec![
                ExceptionFilter {
                    token: 21,
                    id: "thrown".into(),
                    label: "Thrown".into(),
                    enabled: true,
                    supports_condition: true,
                    condition: "Type".into(),
                    ..Default::default()
                },
                ExceptionFilter {
                    token: 22,
                    id: "unhandled".into(),
                    label: "Unhandled".into(),
                    ..Default::default()
                },
            ],
            exception: Some(dap::ExceptionDetail {
                id: "ExampleError".into(),
                description: "probe".into(),
                break_mode: "always".into(),
                details: vec!["stack".into()],
            }),
            ..Default::default()
        },
        inspection: Some(Control::Disassemble {
            stop_id: 8,
            frame: 4,
            offset: 0,
        }),
        ..Default::default()
    }
}

#[test]
fn instruction_toggle_requires_the_original_live_page_and_available_instruction() {
    let mut d = session();
    let key = "9:8:4:0:0x20";
    assert_eq!(
        toggle(&d, key).unwrap(),
        Control::ToggleInstruction {
            stop_id: 8,
            frame: 4,
            address: "0x20".into()
        }
    );
    for stale in [
        "8:8:4:0:0x20",
        "9:7:4:0:0x20",
        "9:8:2:0:0x20",
        "9:8:4:16:0x20",
        "9:8:4:0:0x22",
        "9:8:4:0:0x99",
        "0x20",
    ] {
        assert!(toggle(&d, stale).is_err(), "{stale}");
    }
    d.state.disassembly.as_mut().unwrap().offset = dap::INSTRUCTION_PAGE;
    assert!(toggle(&d, key).is_err());
    d.state.disassembly.as_mut().unwrap().offset = 0;
    d.state.frame = Some(1);
    assert!(toggle(&d, key).is_err());
    d.state.frame = Some(4);
    d.state.stop_id += 1;
    assert!(toggle(&d, key).is_err());
    d.state.stop_id -= 1;
    d.state.supports_instructions = false;
    assert!(toggle(&d, key).is_err());
    d.state.supports_instructions = true;
    d.state.phase = Phase::Running;
    assert!(toggle(&d, key).is_err());
}

#[test]
fn condition_edit_rechecks_capabilities_and_preserves_the_other_fields() {
    let mut s = session().state;
    s.phase = Phase::Running;
    assert_eq!(
        update(&s, 13, Field::Hits, "3", ">= 7").unwrap(),
        Some(Control::EditInstruction {
            token: 13,
            condition: "i > 5".into(),
            hit_condition: ">= 7".into()
        })
    );
    assert_eq!(
        update(&s, 13, Field::Condition, "i > 5", "").unwrap(),
        Some(Control::EditInstruction {
            token: 13,
            condition: String::new(),
            hit_condition: "3".into()
        })
    );
    assert_eq!(
        update(&s, 21, Field::Exception, "Type", "Type").unwrap(),
        None
    );
    s.exception_filters[0].enabled = false;
    assert_eq!(
        update(&s, 21, Field::Exception, "Type", "Other").unwrap(),
        Some(Control::SetException {
            token: 21,
            enabled: false,
            condition: "Other".into()
        })
    );
    assert!(update(&s, 22, Field::Exception, "", "Other").is_err());
    assert!(update(&s, 23, Field::Exception, "", "Other").is_err());
    assert!(update(&s, 13, Field::Hits, "4", "2").is_err());
    assert!(update(&s, 13, Field::Hits, "3", "2\n3").is_err());
    assert!(update(&s, 13, Field::Hits, "3", &"字".repeat(1025)).is_err());
    s.supports_instruction_hits = false;
    assert!(update(&s, 13, Field::Hits, "3", "2").is_err());
    s.phase = Phase::Ended;
    assert!(update(&s, 13, Field::Condition, "i > 5", "other").is_err());
}

#[test]
fn mounted_runtime_picker_filters_commands_and_discards_stale_edit() {
    let root = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    window.renderer().set_viewport(1160, 780, 1.).unwrap();
    let mut app = create(&window, root.path());
    app.cmd("debug").unwrap();
    assert!(app.cmd("debugInstructions").is_err());
    assert!(app.cmd("debugExceptions").is_err());
    app.debug = session();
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
    app.cmd("debugInstructions").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugInstructions");
    app.cmd("choose").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugInstructionActions");
    assert_eq!(app.ui.choices.get_untracked().len(), 3);
    app.cmd("choose").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugCondition");
    assert_eq!(app.ui.filter.get_untracked(), "i > 5");
    app.act(Action::Filter("x".into())).unwrap();
    app.debug.serial += 1;
    assert!(app.cmd("choose").unwrap_err().contains("session changed"));
    app.cmd("debugExceptions").unwrap();
    app.act(Action::Filter("UNHANDLED".into())).unwrap();
    app.cmd("choose").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugExceptionActions");
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert!(matches!(&rows[0].action, Action::Cmd(cmd) if cmd=="debugExceptionToggle:22"));
    assert!(app.cmd("debugExceptionCondition:22").is_err());
    app.debug.state.exception_filters[0].supports_condition = false;
    app.cmd("debugExceptionActions:21").unwrap();
    assert!(
        matches!(&app.ui.choices.get_untracked()[0].action, Action::Cmd(cmd) if cmd=="debugExceptionReset:21")
    );
    app.debug.state.supports_instruction_conditions = false;
    app.debug.state.supports_instruction_hits = false;
    app.cmd("debugInstructionActions:13").unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 2);
    assert!(matches!(&rows[0].action, Action::Cmd(cmd) if cmd=="debugInstructionReset:13"));
    assert!(matches!(&rows[1].action, Action::Cmd(cmd) if cmd=="debugInstructionRemove:13"));
    app.act(Action::Cmd("debugExceptionInfo".into())).unwrap();
    assert_eq!(app.panel, "debugging");
    settle();
    app.debug.state.phase = Phase::Running;
    app.debug_sidebar();
    assert!(app.cmd("debugExceptionInfo").is_err());
    settle();
    app.debug.state.phase = Phase::Ended;
    app.debug_sidebar();
    assert!(app.cmd("debugInstructionRemove:13").is_err());
    settle();
}
