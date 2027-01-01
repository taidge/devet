use super::tests::{fixture, inspect_fixture};
use super::*;

fn policy(muted: bool, enable_all: Option<bool>, saved: bool) -> Control {
    let mut points = Points::new();
    let mut functions = Vec::new();
    if saved {
        points.insert("main.rs".into(), vec![7]);
        functions.push(FunctionPoint {
            name: "entry".into(),
            ..Default::default()
        });
    }
    Control::BreakpointPolicy {
        muted,
        enable_all,
        points,
        settings: PointSettings::new(),
        functions,
    }
}

fn ack(s: &mut Session, command: &str, values: Value, id: i64) {
    let request = s.take(command);
    assert_eq!(request["arguments"]["breakpoints"], values);
    let reply = if id == 0 {
        json!([])
    } else {
        json!([{"id":id,"verified":true}])
    };
    s.reply(request, json!({"breakpoints":reply}));
}

#[test]
fn configuration_waits_for_the_latest_policy_and_retains_exception_preferences() {
    let mut s = fixture();
    s.control(policy(true, None, true));
    s.initialize();
    s.answer(
        "initialize",
        json!({
            "supportsConfigurationDoneRequest":true,
            "supportsFunctionBreakpoints":true,
            "exceptionBreakpointFilters":[{"filter":"caught","default":true},{"filter":"other"}]
        }),
    );
    s.answer("launch", json!({}));
    s.event("initialized", &json!({}));
    let old_filter = s.take("setExceptionBreakpoints");
    let old_source = s.take("setBreakpoints");
    assert_eq!(old_filter["arguments"]["filters"], json!([]));
    assert_eq!(old_source["arguments"]["breakpoints"], json!([]));
    assert!(s.state.exception_filters[0].enabled && !s.state.exception_filters[0].verified);
    s.control(policy(false, None, true));
    s.reply(old_source, json!({}));
    ack(
        &mut s,
        "setFunctionBreakpoints",
        json!([{"name":"entry"}]),
        1,
    );
    ack(&mut s, "setBreakpoints", json!([{"line":7}]), 2);
    assert!(s.outbox.is_empty());
    s.reply(old_filter, json!({}));
    let current = s.take("setExceptionBreakpoints");
    assert_eq!(current["arguments"]["filters"], json!(["caught"]));
    assert!(s.outbox.is_empty());
    s.reply(current, json!({}));
    s.answer("configurationDone", json!({}));
    assert!(s.state.exception_filters[0].verified);
    assert_eq!(s.state.verified_functions, ["entry"]);
    s.control(policy(true, None, true));
    s.control(policy(true, None, true));
    let clear = s.take("setExceptionBreakpoints");
    assert_eq!(clear["arguments"]["filters"], json!([]));
    s.reply(clear, json!({}));
    ack(&mut s, "setFunctionBreakpoints", json!([]), 0);
    ack(&mut s, "setBreakpoints", json!([]), 0);
    assert!(s.state.verified_functions.is_empty() && s.state.verified.is_empty());
    assert!(s.state.exception_filters[0].enabled && !s.state.exception_filters[0].verified);
    s.control(Control::SetException {
        token: s.state.exception_filters[1].token,
        enabled: true,
        condition: String::new(),
    });
    assert!(s.outbox.is_empty());
    s.control(policy(false, Some(false), false));
    let filters = s.take("setExceptionBreakpoints");
    assert_eq!(filters["arguments"]["filters"], json!(["caught", "other"]));
    s.reply(filters, json!({}));
    assert!(
        s.state
            .exception_filters
            .iter()
            .all(|f| f.enabled && f.verified)
    );
    assert!(s.outbox.is_empty());
}

fn add_pair(s: &mut Session, target: u64, data_id: &str, address: &str) {
    s.control(Control::DataInfo(target));
    s.answer("dataBreakpointInfo", json!({"dataId":data_id}));
    s.control(Control::AddData {
        token: s.state.data_info.as_ref().unwrap().token,
        access_type: "write".into(),
    });
    s.control(Control::ToggleInstruction {
        stop_id: s.state.stop_id,
        frame: s.state.frame.unwrap(),
        address: address.into(),
    });
}

#[test]
fn filtered_data_and_instruction_rows_use_projected_indices_and_drop_late_ids() {
    let (mut s, first) = inspect_fixture();
    let second = s.state.variables[2].target;
    s.event(
        "capabilities",
        &json!({"capabilities":{"supportsInstructionBreakpoints":true}}),
    );
    ack(&mut s, "setInstructionBreakpoints", json!([]), 0);
    s.control(Control::Disassemble {
        stop_id: s.state.stop_id,
        frame: 7,
        offset: 0,
    });
    s.answer(
        "disassemble",
        json!({"instructions":[
            {"address":"0x10","instruction":"nop"}, {"address":"0x20","instruction":"nop"}
        ]}),
    );
    add_pair(&mut s, first, "one", "0x10");
    let stale_data = s.take("setDataBreakpoints");
    let stale_code = s.take("setInstructionBreakpoints");
    s.control(policy(false, Some(false), false));
    s.reply(
        stale_data,
        json!({"breakpoints":[{"id":1,"verified":true}]}),
    );
    s.reply(
        stale_code,
        json!({"breakpoints":[{"id":2,"verified":true}]}),
    );
    ack(&mut s, "setDataBreakpoints", json!([]), 0);
    ack(&mut s, "setInstructionBreakpoints", json!([]), 0);
    assert!(s.state.data_breakpoints[0].disabled && !s.state.data_breakpoints[0].verified);
    assert!(
        s.state.instruction_breakpoints[0].disabled && !s.state.instruction_breakpoints[0].verified
    );
    add_pair(&mut s, second, "two", "0x20");
    ack(
        &mut s,
        "setDataBreakpoints",
        json!([{"dataId":"two","accessType":"write"}]),
        11,
    );
    ack(
        &mut s,
        "setInstructionBreakpoints",
        json!([{"instructionReference":"0x20"}]),
        12,
    );
    assert!(!s.state.data_breakpoints[0].verified && s.state.data_breakpoints[1].verified);
    assert!(
        !s.state.instruction_breakpoints[0].verified && s.state.instruction_breakpoints[1].verified
    );
    s.control(policy(true, None, false));
    for id in [1, 2, 11, 12] {
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":id,"verified":true}}),
        );
    }
    assert!(s.state.data_breakpoints.iter().all(|r| !r.verified));
    assert!(s.state.instruction_breakpoints.iter().all(|r| !r.verified));
    ack(&mut s, "setDataBreakpoints", json!([]), 0);
    ack(&mut s, "setInstructionBreakpoints", json!([]), 0);
    s.control(policy(true, Some(true), false));
    assert!(s.outbox.is_empty());
    s.control(policy(false, None, false));
    for cmd in ["setDataBreakpoints", "setInstructionBreakpoints"] {
        let req = s.take(cmd);
        assert_eq!(req["arguments"]["breakpoints"].as_array().unwrap().len(), 2);
        s.reply(
            req,
            json!({"breakpoints":[{"verified":true},{"verified":true}]}),
        );
    }
    assert!(
        s.state
            .data_breakpoints
            .iter()
            .all(|r| !r.disabled && r.verified)
    );
    assert!(
        s.state
            .instruction_breakpoints
            .iter()
            .all(|r| !r.disabled && r.verified)
    );
    assert!(s.outbox.is_empty());
}

#[test]
fn rejected_data_clear_keeps_the_muted_row_and_retries_on_the_next_policy() {
    let (mut s, target) = inspect_fixture();
    s.control(Control::DataInfo(target));
    s.answer("dataBreakpointInfo", json!({"dataId":"one"}));
    let token = s.state.data_info.as_ref().unwrap().token;
    s.control(Control::AddData {
        token,
        access_type: "write".into(),
    });
    ack(
        &mut s,
        "setDataBreakpoints",
        json!([{"dataId":"one","accessType":"write"}]),
        8,
    );
    s.control(policy(true, None, false));
    let clear = s.take("setDataBreakpoints");
    s.receive(
        json!({"type":"response","request_seq":clear["seq"],"command":clear["command"],
        "success":false,"message":"busy"}),
    )
    .unwrap();
    assert!(s.outbox.is_empty());
    assert!(s.state.info.contains("busy"));
    assert_eq!(s.state.data_breakpoints[0].token, token);
    assert!(!s.state.data_breakpoints[0].verified);
    s.control(policy(true, None, false));
    ack(&mut s, "setDataBreakpoints", json!([]), 0);
    s.control(policy(false, None, false));
    ack(
        &mut s,
        "setDataBreakpoints",
        json!([{"dataId":"one","accessType":"write"}]),
        9,
    );
    assert!(s.state.data_breakpoints[0].verified);
}

#[test]
fn restart_accepts_a_policy_change_and_does_not_rearm_muted_functions() {
    let mut s = fixture();
    s.control(policy(false, None, true));
    s.initialize();
    s.answer(
        "initialize",
        json!({"supportsFunctionBreakpoints":true,"supportsRestartRequest":true}),
    );
    s.answer("launch", json!({}));
    s.event("initialized", &json!({}));
    ack(
        &mut s,
        "setFunctionBreakpoints",
        json!([{"name":"entry"}]),
        10,
    );
    ack(&mut s, "setBreakpoints", json!([{"line":7}]), 11);
    s.control(Control::Restart);
    let restart = s.take("restart");
    s.control(policy(true, None, true));
    assert!(s.state.breakpoints_muted && s.outbox.is_empty());
    s.reply(restart, json!({}));
    ack(&mut s, "setFunctionBreakpoints", json!([]), 0);
    ack(&mut s, "setBreakpoints", json!([]), 0);
    assert!(s.state.breakpoints_muted && s.state.verified_functions.is_empty());
    s.control(policy(false, None, true));
    ack(
        &mut s,
        "setFunctionBreakpoints",
        json!([{"name":"entry"}]),
        20,
    );
    ack(&mut s, "setBreakpoints", json!([{"line":7}]), 21);
    assert!(s.outbox.is_empty());
}
