use super::{tests::fixture, *};

fn running() -> (Session, PathBuf) {
    let mut s = fixture();
    let path = s.launch.root.join("inline.rs");
    s.initialize();
    s.answer(
        "initialize",
        json!({
            "supportsRestartRequest": true, "supportsBreakpointLocationsRequest":true,
            "supportsConditionalBreakpoints":true, "supportsLogPoints":true
        }),
    );
    s.answer("launch", json!({}));
    s.event("initialized", &json!({}));
    assert_eq!(s.state.phase, Phase::Running);
    (s, path)
}

fn settings(path: &Path) -> PointSettings {
    let mut settings = PointSettings::new();
    settings.inline.insert(
        path.to_owned(),
        BTreeMap::from([
            ((4, 1), PointOptions::default()),
            (
                (4, 18),
                PointOptions {
                    condition: "ok".into(),
                    ..Default::default()
                },
            ),
        ]),
    );
    settings
}

#[test]
fn line_and_two_inline_positions_verify_by_request_index() {
    let (mut s, path) = running();
    let lines = Points::from([(path.clone(), vec![4, 4])]);
    s.control(Control::ConfigurePoints(lines.clone(), settings(&path)));
    let set = s.take("setBreakpoints");
    assert_eq!(
        set["arguments"]["breakpoints"],
        json!([
            {"line":4},{"line":4,"column":1},{"line":4,"column":18,"condition":"ok"}
        ])
    );
    s.reply(
        set,
        json!({"breakpoints":[
            {"id":70,"verified":true},
            {"verified":false},
            {"id":72,"line":5,"column":7,"verified":true}
        ]}),
    );
    assert_eq!(s.state.verified[&path], [4]);
    assert_eq!(s.state.verified_inline[&path], [(4, 18)]);
    s.event(
        "breakpoint",
        &json!({"reason":"changed","breakpoint":{
            "source":{"path":path},"line":4,"verified":true
        }}),
    );
    assert_eq!(s.state.verified_inline[&path], [(4, 18)]);
    s.event(
        "breakpoint",
        &json!({"reason":"changed","breakpoint":{
            "source":{"path":path},"line":4,"column":1,"verified":true
        }}),
    );
    assert_eq!(s.state.verified_inline[&path], [(4, 1), (4, 18)]);
    s.event(
        "breakpoint",
        &json!({"reason":"removed","breakpoint":{"id":72}}),
    );
    assert_eq!(s.state.verified_inline[&path], [(4, 1)]);
    assert_eq!(s.state.verified[&path], [4]);
}

#[test]
fn inline_only_mute_delete_restart_and_ignore_old_bindings() {
    let (mut s, path) = running();
    let mut settings = settings(&path);
    settings
        .inline
        .get_mut(&path)
        .unwrap()
        .get_mut(&(4, 1))
        .unwrap()
        .disabled = true;
    let policy = |muted| Control::BreakpointPolicy {
        muted,
        enable_all: None,
        points: Points::new(),
        settings: settings.clone(),
        functions: vec![],
    };
    s.control(policy(false));
    let first = s.take("setBreakpoints");
    assert_eq!(
        first["arguments"]["breakpoints"],
        json!([{"line":4,"column":18,"condition":"ok"}])
    );
    s.control(policy(true));
    let clear = s.take("setBreakpoints");
    assert_eq!(clear["arguments"]["breakpoints"], json!([]));
    s.reply(clear, json!({"breakpoints":[]}));
    s.reply(first, json!({"breakpoints":[{"verified":true}]}));
    assert!(s.state.verified_inline.is_empty());
    s.control(policy(false));
    s.answer(
        "setBreakpoints",
        json!({"breakpoints":[{"verified":true,"id":5}]}),
    );
    assert_eq!(s.state.verified_inline[&path], [(4, 18)]);
    assert!(s.state.verified.is_empty());
    s.control(Control::Restart);
    assert!(s.state.verified_inline.is_empty());
    s.answer("restart", json!({}));
    s.answer(
        "setBreakpoints",
        json!({"breakpoints":[{"verified":true,"id":6}]}),
    );
    s.event(
        "breakpoint",
        &json!({"reason":"removed","breakpoint":{"id":5}}),
    );
    assert_eq!(s.state.verified_inline[&path], [(4, 18)]);
    s.control(Control::ConfigurePoints(
        Points::new(),
        PointSettings::new(),
    ));
    assert_eq!(
        s.take("setBreakpoints")["arguments"]["breakpoints"],
        json!([])
    );
    assert!(s.state.verified_inline.is_empty());
}

#[test]
fn cursor_target_does_not_overwrite_another_column_or_resume_on_its_ack() {
    let (mut s, path) = running();
    s.control(Control::ConfigurePoints(Points::new(), settings(&path)));
    s.answer(
        "setBreakpoints",
        json!({"breakpoints":[{"verified":true},{"verified":true}]}),
    );
    s.stopped(3);
    s.answer("stackTrace", json!({"stackFrames":[]}));
    let target = |column| RunTarget {
        path: path.clone(),
        line: 4,
        column: Some(column),
    };
    let at = s.state.paused_at();
    s.run_to(at, target(18));
    assert!(s.outbox.is_empty() && s.state.run_target.is_none());
    s.run_to(at, target(9));
    let set = s.take("setBreakpoints");
    assert_eq!(
        set["arguments"]["breakpoints"],
        json!([
            {"line":4,"column":1},{"line":4,"column":9},{"line":4,"column":18,"condition":"ok"}
        ])
    );
    s.reply(
        set,
        json!({"breakpoints":[
            {"verified":true,"id":1},{"verified":false,"id":2},{"verified":true,"id":3}
        ]}),
    );
    assert!(s.outbox.is_empty());
    s.event(
        "breakpoint",
        &json!({"reason":"changed","breakpoint":{"id":2,"verified":true}}),
    );
    assert_eq!(s.state.verified_inline[&path], [(4, 1), (4, 18)]);
    s.answer("continue", json!({}));
    s.event(
        "stopped",
        &json!({"threadId":3,"reason":"breakpoint","hitBreakpointIds":[2]}),
    );
    assert_eq!(
        s.take("setBreakpoints")["arguments"]["breakpoints"],
        json!([
            {"line":4,"column":1},{"line":4,"column":18,"condition":"ok"}
        ])
    );
}

#[test]
fn inline_trigger_fallback_distinguishes_resolved_columns_on_the_same_line() {
    let (mut s, path) = running();
    let point = |point_id, triggered_by| PointOptions {
        point_id,
        triggered_by,
        ..Default::default()
    };
    let mut config = PointSettings::new();
    config.inline.insert(
        path.clone(),
        BTreeMap::from([
            ((4, 1), point(10, None)),
            ((4, 4), point(20, None)),
            ((4, 6), point(30, Some(10))),
            ((4, 8), point(40, Some(20))),
        ]),
    );
    s.control(Control::ConfigurePoints(Points::new(), config));
    s.answer(
        "setBreakpoints",
        json!({"breakpoints":[
            {"id":1,"verified":true,"column":2},{"id":2,"verified":true,"column":5}
        ]}),
    );
    s.stopped(3);
    s.answer(
        "stackTrace",
        json!({"stackFrames":[
            {"id":1,"source":{"path":path},"line":4,"column":5}
        ]}),
    );
    s.take("scopes");
    let set = s.take("setBreakpoints");
    assert_eq!(s.state.triggered, BTreeMap::from([(40, 20)]));
    assert_eq!(
        set["arguments"]["breakpoints"],
        json!([
            {"line":4,"column":1},{"line":4,"column":4},{"line":4,"column":8}
        ])
    );
    s.control(Control::Continue);
    assert!(s.outbox.is_empty());
    s.reply(set,json!({"breakpoints":[{"id":3,"verified":true},{"id":4,"verified":true},{"id":5,"verified":true}]}));
    s.answer("continue", json!({}));
    s.event(
        "stopped",
        &json!({"reason":"breakpoint","threadId":3,"hitBreakpointIds":[3]}),
    );
    assert_eq!(s.state.triggered, BTreeMap::from([(30, 10), (40, 20)]));
}

#[test]
fn same_location_request_replaces_old_sequence_and_validates_candidates() {
    let (mut s, path) = running();
    assert!(s.state.supports_breakpoint_locations);
    let ask = Control::BreakpointLocations(Points::from([(path.clone(), vec![0, 4, 4, 9])]));
    s.control(ask.clone());
    let old = s.take("breakpointLocations");
    s.control(ask.clone());
    let first = s.take("breakpointLocations");
    let last = s.take("breakpointLocations");
    assert_eq!(first["arguments"]["line"], 4);
    assert_eq!(last["arguments"]["line"], 9);
    assert!(s.outbox.is_empty());
    s.reply(old, json!({"breakpoints":[{"line":4,"column":100}]}));
    s.reply(last, json!({"breakpoints":[{"line":9}]}));
    s.reply(
        first,
        json!({"breakpoints":[
            {"line":4,"column":18},{"line":4,"column":0},{"line":4,"column":18},
            {"line":4,"column":2},{"line":4,"column":-1},{"line":9,"column":8}
        ]}),
    );
    assert_eq!(
        s.state.breakpoint_locations[&path],
        [(4, 2), (4, 18), (9, 1)]
    );
    s.control(ask.clone());
    let stale = s.take("breakpointLocations");
    s.control(Control::BreakpointLocations(Points::new()));
    s.reply(stale, json!({"breakpoints":[{"line":4,"column":3}]}));
    assert!(s.state.breakpoint_locations.is_empty() && s.outbox.is_empty());
    s.event(
        "capabilities",
        &json!({"capabilities":{"supportsBreakpointLocationsRequest":false}}),
    );
    s.control(ask);
    assert!(!s.state.supports_breakpoint_locations && s.outbox.is_empty());
}

#[test]
fn location_requests_are_windowed_and_stop_change_invalidates_old_replies() {
    let (mut s, path) = running();
    s.control(Control::BreakpointLocations(Points::from([(
        path.clone(),
        (1..100).collect(),
    )])));
    assert_eq!(s.outbox.len(), 8);
    let first = s.take("breakpointLocations");
    let positions: Vec<_> = (1..100).map(|c| json!({"line":1,"column":c})).collect();
    s.reply(first, json!({"breakpoints":positions}));
    assert_eq!(s.outbox.len(), 8);
    assert_eq!(s.state.breakpoint_locations[&path].len(), 64);
    let stale = s.take("breakpointLocations");
    s.stopped(3);
    s.reply(stale, json!({"breakpoints":[{"line":2,"column":9}]}));
    assert!(s.state.breakpoint_locations.is_empty());
    s.take("stackTrace");
    assert!(s.outbox.is_empty());
}
