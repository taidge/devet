use super::*;

fn writable() -> Session {
    let mut s = setup();
    s.event(
        "capabilities",
        &json!({
            "capabilities":{"supportsSetExpression":true, "supportsSetVariable":true}
        }),
    );
    s
}

fn child_target(s: &Session, i: usize) -> ValueTarget {
    ValueTarget::WatchChild {
        version: s.state.watch_version,
        key: s.state.watches[0].children[i].node.key,
    }
}

fn write(s: &mut Session, token: u64, target: &ValueTarget) {
    s.control(Control::SetValue {
        at: s.state.paused_at().unwrap(),
        token,
        target: target.clone(),
        value: "37".into(),
    });
}

#[test]
fn child_write_uses_exact_adapter_expression_and_rebuilds_nested_rows() {
    let mut s = writable();
    let right = expand(&mut s);
    toggle(&mut s, right);
    let path = format!("table[4].{}", "字段".repeat(600));
    s.answer(
        "variables",
        json!({"variables":[
            {"name":"same","value":"1","evaluateName":"table[4].left"},
            {"name":"same","value":"2","evaluateName":path}
        ]}),
    );
    let target = child_target(&s, 3);
    assert!(s.state.can_set_value(&target));
    write(&mut s, 1, &target);
    let req = s.take("setExpression");
    assert_eq!(
        req["arguments"],
        json!({"expression":path,"frameId":4,"value":"37"})
    );
    write(&mut s, 2, &target);
    assert!(s.outbox.is_empty());
    s.reply(req, json!({"value":"37"}));
    assert!(!s.state.can_set_value(&target));
    s.answer("scopes", json!({"scopes":[]}));
    s.answer(
        "evaluate",
        json!({"result":"changed","variablesReference":600}),
    );
    s.answer("variables", group(700));
    let req = s.take("variables");
    assert_eq!(req["arguments"]["variablesReference"], 701);
    s.reply(
        req,
        json!({"variables":[
            {"name":"same","value":"1","evaluateName":"table[4].left"},
            {"name":"same","value":"37","evaluateName":path}
        ]}),
    );
    assert_ne!(child_target(&s, 3), target);
    assert_eq!(s.state.watches[0].children[3].original_value(), Some("37"));
    assert_eq!(s.state.value_write.as_ref().unwrap().result, Some(Ok(())));
    write(&mut s, 3, &target);
    assert!(s.outbox.is_empty());
}

#[test]
fn display_names_and_read_only_or_missing_expressions_never_become_commands() {
    let mut s = writable();
    let root = s.state.watches[0].node.target;
    toggle(&mut s, root);
    s.answer("variables",json!({"variables":[
        {"name":"run()","value":"1"},
        {"name":"nil","value":"2","evaluateName":" "},
        {"name":"wrong","value":"3","evaluateName":"a\0b"},
        {"name":"long","value":"4","evaluateName":"x".repeat(MAX_FIELD+1)},
        {"name":"ro","value":"5","evaluateName":"a","presentationHint":{"attributes":["readOnly"]}},
        {"name":"lazy","value":"6","evaluateName":"b","presentationHint":{"lazy":true},"variablesReference":21},
        {"name":"good","value":"7","evaluateName":"c"}
    ]}));
    for i in 0..6 {
        let target = child_target(&s, i);
        assert!(!s.state.can_set_value(&target));
        write(&mut s, i as u64 + 1, &target);
    }
    let target = child_target(&s, 6);
    assert!(s.state.can_set_value(&target));
    s.event(
        "capabilities",
        &json!({"capabilities":{"supportsSetExpression":false}}),
    );
    write(&mut s, 7, &target);
    assert!(!s.state.can_set_value(&target));
    assert!(s.outbox.is_empty());
}

#[test]
fn lazy_children_keep_adapter_identity_and_both_read_only_hints() {
    let mut s = writable();
    let root = s.state.watches[0].node.target;
    toggle(&mut s, root);
    s.answer("variables",json!({"variables":[
        {"name":"part","value":"?","evaluateName":"base.old","variablesReference":101,
         "presentationHint":{"lazy":true,"attributes":["readOnly"]}},
        {"name":"part","value":"?","variablesReference":102,"presentationHint":{"lazy":true}},
        {"name":"part","value":"?","evaluateName":"base.right","variablesReference":103,"presentationHint":{"lazy":true}},
        {"name":"part","value":"?","evaluateName":"x".repeat(MAX_FIELD+1),"variablesReference":104,"presentationHint":{"lazy":true}}
    ]}));
    let long = "内容\n".repeat(500);
    for i in 0..4 {
        let row = &s.state.watches[0].children[i];
        assert!(row.original_value().is_none());
        let target = row.node.target;
        action(&mut s, target, VariableAction::Evaluate);
        let hints = if i == 1 {
            json!({"attributes":["readOnly"]})
        } else {
            json!({})
        };
        s.answer(
            "variables",
            json!({"variables":[{"name":"alias","value":long,
            "evaluateName":"other","presentationHint":hints}]}),
        );
    }
    let rows = &s.state.watches[0].children;
    assert_eq!(rows[0].evaluate_name(), Some("base.old"));
    assert_eq!(rows[1].evaluate_name(), Some("other"));
    assert_eq!(rows[2].evaluate_name(), Some("base.right"));
    assert!(rows[3].evaluate_name().is_none());
    assert!(rows[0].read_only && rows[1].read_only && !rows[2].read_only);
    assert_eq!(rows[2].original_value(), Some(long.as_str()));
    assert_eq!(rows[2].value.chars().count(), 1024);
    let target = child_target(&s, 2);
    write(&mut s, 1, &target);
    assert_eq!(
        s.take("setExpression")["arguments"]["expression"],
        "base.right"
    );
}

#[test]
fn expanding_branch_changes_its_write_key_and_switching_frame_drops_old_reply() {
    let mut s = writable();
    let root = s.state.watches[0].node.target;
    toggle(&mut s, root);
    s.answer(
        "variables",
        json!({"variables":[
            {"name":"branch","value":"item","evaluateName":"obj.branch","variablesReference":123}
        ]}),
    );
    let stale = child_target(&s, 0);
    let branch = s.state.watches[0].children[0].node.target;
    toggle(&mut s, branch);
    let loading = child_target(&s, 0);
    assert!(!s.state.can_set_value(&loading));
    s.answer("variables", leaf());
    write(&mut s, 1, &stale);
    write(&mut s, 2, &loading);
    assert!(s.outbox.is_empty());
    let fresh = child_target(&s, 0);
    write(&mut s, 3, &fresh);
    let late = s.take("setExpression");
    s.control(Control::Frame(6));
    s.reply(late, json!({"value":"37"}));
    assert!(s.state.value_write.is_none());
    assert_eq!(s.take("scopes")["arguments"]["frameId"], 6);
    assert_eq!(s.take("evaluate")["arguments"]["frameId"], 6);
    assert!(s.outbox.is_empty());
}

#[test]
fn collapse_discards_failed_write_and_list_change_discards_late_reply() {
    let mut s = writable();
    let root = s.state.watches[0].node.target;
    let rows = json!({"variables":[{"name":"field","evaluateName":"obj.field","value":"10"}]});
    toggle(&mut s, root);
    s.answer("variables", rows.clone());
    let old = child_target(&s, 0);
    write(&mut s, 1, &old);
    let req = s.take("setExpression");
    s.receive(
        json!({"type":"response","command":"setExpression","request_seq":req["seq"],
        "success":false,"message":"cannot assign"}),
    )
    .unwrap();
    assert!(matches!(
        s.state.value_write.as_ref().unwrap().result,
        Some(Err(_))
    ));
    assert!(s.state.can_set_value(&old));
    toggle(&mut s, root);
    assert!(s.state.value_write.is_none());
    toggle(&mut s, root);
    s.answer("variables", rows);
    write(&mut s, 2, &old);
    assert!(s.outbox.is_empty());
    let fresh = child_target(&s, 0);
    write(&mut s, 3, &fresh);
    let late = s.take("setExpression");
    list(&mut s, 2, &["get_value()"]);
    s.reply(late, json!({"value":"37"}));
    assert!(s.state.value_write.is_none());
    assert_eq!(s.state.watches[0].children[0].original_value(), Some("10"));
    assert!(s.outbox.is_empty());
}

#[test]
fn bounded_full_text_round_trips_unicode_and_reclaims_collapsed_values() {
    let mut s = setup();
    list(&mut s, 2, &["new"]);
    let long = "測試\n".repeat(700);
    s.answer("evaluate", json!({"result":long,"variablesReference":300}));
    let w = &s.state.watches[0];
    assert_eq!(w.original_value(), Some(long.as_str()));
    assert_eq!(w.value.as_ref().unwrap().chars().count(), 1024);
    let root = w.node.target;
    toggle(&mut s, root);
    let exact = "a".repeat(MAX_FIELD);
    s.answer(
        "variables",
        json!({"variables":[
            {"name":"ok","value":exact,"evaluateName":"base.ok"},
            {"name":"huge","value":"x".repeat(MAX_FIELD+1)}
        ]}),
    );
    let children = &s.state.watches[0].children;
    assert_eq!(children[0].original_value(), Some(exact.as_str()));
    assert!(children[1].text.truncated && children[1].original_value().is_none());
    assert_eq!(
        remaining_text(&s.state.watches),
        EXTRA_BYTES - long.len() - MAX_FIELD - "base.ok".len()
    );
    toggle(&mut s, root);
    assert_eq!(remaining_text(&s.state.watches), EXTRA_BYTES - long.len());

    // Count retained bytes even for shared copies of the same long value.
    let mut synthetic = Watch::default();
    let mut child = WatchChild::default();
    child.text.full = Some(Arc::from(exact.as_str()));
    synthetic.children = vec![child; EXTRA_BYTES / MAX_FIELD];
    let mut budget = remaining_text(&[synthetic]);
    let mut text = WatchText::default();
    let preview = preview(&json!(long), &mut text, &mut budget);
    assert_eq!(preview.chars().count(), 1024);
    assert!(text.full.is_none() && text.truncated);
    assert!(adapter_expression(&json!({"evaluateName":"x"}), &mut budget).is_none());
}
