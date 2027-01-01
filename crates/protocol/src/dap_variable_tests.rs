use super::super::tests::fixture;
use super::*;
use VariableAction::*;

fn paused() -> Session {
    let mut s = fixture();
    s.stopped(3);
    s.answer("stackTrace", json!({"stackFrames":[{"id":4},{"id":5}]}));
    s.answer(
        "scopes",
        json!({"scopes":[{"name":"Locals","variablesReference":10}]}),
    );
    s
}

fn action(s: &Session, i: usize, action: VariableAction) -> Control {
    Control::Variable {
        at: s.state.paused_at().unwrap(),
        key: s.state.variables[i].tree.key,
        action,
    }
}

fn run(s: &mut Session, i: usize, op: VariableAction) {
    s.control(action(s, i, op));
}

fn range(start: usize, n: usize) -> Vec<Value> {
    (start..start + n)
        .map(|i| json!({"name":format!("[{i}]"),"value":i.to_string()}))
        .collect()
}

fn variables(s: &mut Session, reference: i64, start: usize) -> Value {
    let req = s.take("variables");
    assert_eq!(
        req["arguments"],
        json!({"variablesReference":reference,"start":start,"count":200})
    );
    req
}

fn lazy() -> Value {
    json!({"name":"row","type":"Item","value":"…","presentationHint":{"lazy":true},
        "variablesReference":20,"memoryReference":"old","evaluateName":"obj.row"})
}

#[test]
fn lazy_adopts_real_value_and_children_but_keeps_original_identity_for_writes() {
    let mut s = paused();
    s.state.supports_set_variable = true;
    s.state.supports_memory = true;
    s.answer("variables", json!({"variables":[lazy(),lazy()]}));
    let row = &s.state.variables[1];
    let before = row.target;
    assert!(row.tree.lazy && !row.expandable && row.allows(Evaluate));
    assert!(!s.state.can_set_value(&ValueTarget::Variable(before)));
    s.control(Control::ReadMemory {
        target: before,
        offset: 0,
    });
    let memory = s.take("readMemory");
    let old = action(&s, 1, Evaluate);
    s.control(old.clone());
    let req = s.take("variables");
    assert_eq!(req["arguments"], json!({"variablesReference":20}));
    s.control(old.clone());
    assert!(s.outbox.is_empty());
    let full = "真实值\r\n".repeat(400);
    s.reply(req,json!({"variables":[{
        "name":"other","value":full,"type":"Alias","variablesReference":30,"memoryReference":"new",
        "namedVariables":1,"indexedVariables":2
    }]}));
    s.reply(memory, json!({"address":"0x123","data":"AQID"}));
    s.control(old);
    let request = variables(&mut s, 30, 0);
    let row = &s.state.variables[1];
    assert!(!row.tree.lazy && row.expanded && row.tree.loading && row.has_memory);
    assert_ne!(row.target, before);
    assert_eq!(row.name, "row");
    assert_eq!(row.kind, "Item");
    assert_eq!(row.tree.named, Some(1));
    assert_eq!(row.tree.indexed, Some(2));
    assert_eq!(row.tree.expression.as_deref(), Some("obj.row"));
    assert_eq!(row.tree.full_value.as_ref(), Some(&full));
    assert!(s.state.memory.is_none());
    let current = row.target;
    s.reply(request, json!({"variables":range(0,3)}));
    assert!(s.state.variables[5].tree.lazy);
    assert_eq!(s.state.variables[1].tree.loaded, 3);
    s.control(Control::SetValue {
        at: s.state.paused_at().unwrap(),
        token: 1,
        target: ValueTarget::Variable(current),
        value: "22".into(),
    });
    assert_eq!(
        s.take("setVariable")["arguments"],
        json!({"name":"row","variablesReference":10,"value":"22"})
    );
}

#[test]
fn scope_offset_excludes_nested_rows_and_append_keeps_child_keys() {
    let mut s = paused();
    let req = variables(&mut s, 10, 0);
    let mut first = range(0, PAGE);
    first[0]["variablesReference"] = json!(11);
    s.reply(req, json!({"variables":first}));
    assert_eq!(s.state.variables[0].target, 0);
    assert_ne!(s.state.variables[0].tree.key, 0);
    let more = action(&s, 0, More);
    s.toggle_variable(1);
    s.answer("variables", json!({"variables":range(0,4)}));
    let child = s.state.variables[3].clone();
    s.control(more.clone());
    s.control(more.clone());
    let page = variables(&mut s, 10, PAGE);
    assert!(s.outbox.is_empty());
    s.reply(page, json!({"variables":range(PAGE,3)}));
    s.control(more);
    assert!(s.outbox.is_empty());
    assert_eq!(s.state.variables[0].tree.loaded, 203);
    assert_eq!(s.state.variables[3], child);
    assert_eq!(s.state.variables[205].name, "[200]");
    assert!(!s.state.variables[0].tree.more);
    s.toggle_variable(0);
    assert_eq!(s.state.variables.len(), 1);
    assert_eq!(s.state.variables[0].tree.loaded, 0);
}

#[test]
fn unpaged_adapter_slices_full_arrays_and_repeated_short_pages_are_retryable() {
    let mut s = paused();
    let all = range(0, 405);
    s.answer("variables", json!({"variables":all}));
    for expected in [200, 400] {
        assert_eq!(s.state.variables[0].tree.loaded, expected);
        run(&mut s, 0, More);
        let req = s.take("variables");
        assert_eq!(req["arguments"], json!({"variablesReference":10}));
        s.reply(req, json!({"variables":all}));
    }
    assert_eq!(s.state.variables[405].value, "404");
    assert!(!s.state.variables[0].allows(More));
    let mut s = paused();
    s.answer("variables", json!({"variables":range(0,200)}));
    run(&mut s, 0, More);
    s.answer("variables", json!({"variables":range(0,200)}));
    assert!(s.state.variables[0].allows(Retry));
    assert_eq!(s.state.variables.len(), 201);
    run(&mut s, 0, Retry);
    let req = variables(&mut s, 10, 200);
    s.reply(req, json!({"variables":range(200,4)}));
    assert!(s.state.variables[0].tree.error.is_empty());
    assert_eq!(s.state.variables.len(), 205);
}

#[test]
fn failure_timeout_and_late_lazy_replies_preserve_row_and_expire_across_frames() {
    let mut s = paused();
    s.answer("variables", json!({"variables":[lazy()]}));
    let info = s.state.info.clone();
    let target = s.state.variables[1].target;
    run(&mut s, 1, Evaluate);
    s.answer("variables", json!({"variables":[]}));
    assert!(s.state.variables[1].allows(Retry));
    run(&mut s, 1, Retry);
    let old = s.take("variables");
    for p in s.pending.values_mut() {
        if let Pending::Variables(start) = p {
            *start -= TIMEOUT;
        }
    }
    assert!(s.tick());
    assert_eq!(s.state.info, info);
    assert!(s.state.variables[1].tree.error.contains("timed out"));
    run(&mut s, 1, Retry);
    let delayed = s.take("variables");
    s.reply(old, json!({"variables":range(0,1)}));
    assert!(s.state.variables[1].tree.loading);
    assert_eq!(s.state.variables[1].target, target);
    s.control(Control::Frame(5));
    s.answer(
        "scopes",
        json!({"scopes":[{"name":"Locals","variablesReference":10}]}),
    );
    s.answer("variables", json!({"variables":[lazy()]}));
    s.reply(delayed, json!({"variables":range(0,1)}));
    assert!(s.state.variables[1].tree.lazy);
    assert_ne!(s.state.variables[1].target, target);
}

#[test]
fn write_refresh_restores_page_and_expanded_child_at_second_page() {
    let mut s = paused();
    s.state.supports_set_variable = true;
    let mut second = range(200, 1);
    second[0]["variablesReference"] = json!(30);
    s.answer("variables", json!({"variables":range(0,PAGE)}));
    run(&mut s, 0, More);
    s.answer("variables", json!({"variables":second}));
    s.toggle_variable(201);
    s.answer("variables", json!({"variables":range(0,2)}));
    let old = s.state.variables[202].target;
    s.control(Control::SetValue {
        at: s.state.paused_at().unwrap(),
        token: 9,
        target: ValueTarget::Variable(old),
        value: "4".into(),
    });
    s.answer("setVariable", json!({"value":"4"}));
    s.answer(
        "scopes",
        json!({"scopes":[{"name":"Locals","variablesReference":11}]}),
    );
    s.answer("variables", json!({"variables":range(0,PAGE)}));
    let next = variables(&mut s, 11, PAGE);
    second[0]["variablesReference"] = json!(31);
    s.reply(next, json!({"variables":second}));
    let nested = variables(&mut s, 31, 0);
    s.reply(nested, json!({"variables":[{"name":"[0]","value":"4"}]}));
    assert_eq!(s.state.variables[202].value, "4");
    assert_ne!(s.state.variables[202].target, old);
}

#[test]
fn display_and_complete_values_have_independent_limits() {
    let mut s = paused();
    let exact = "名".repeat(1024);
    let long = "x".repeat(MAX_VALUE);
    let oversized = "x".repeat(MAX_VALUE + 1);
    s.answer(
        "variables",
        json!({"variables":[
            {"name":"exact","value":exact},
            {"name":"long","value":long,"evaluateName":long},
            {"name":"oversized","value":oversized,"evaluateName":oversized},
            {"name":"user_label()","value":"a\nb"}
        ]}),
    );
    let rows = &s.state.variables;
    assert_eq!(rows[1].value, exact);
    assert!(!rows[1].tree.value_truncated && rows[1].tree.full_value.is_none());
    assert_eq!(rows[2].tree.full_value.as_ref(), Some(&long));
    assert_eq!(rows[2].tree.expression.as_ref(), Some(&long));
    assert!(rows[3].tree.value_truncated && rows[3].tree.full_value.is_none());
    assert!(rows[3].tree.expression.is_none() && !rows[3].has_evaluate_name);
    assert!(rows[4].tree.expression.is_none());
    assert_eq!(rows[4].value, "a\nb");
}
