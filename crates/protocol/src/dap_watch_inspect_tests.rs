use super::super::tests::inspect_fixture;
use super::*;

fn list(s: &mut Session, version: u64, expr: &[&str]) {
    s.control(Control::Watches {
        version,
        expressions: expr.iter().map(|e| e.to_string()).collect(),
    });
}
fn setup() -> (Session, u64) {
    let (mut s, variable) = inspect_fixture();
    list(&mut s, 1, &["record"]);
    s.answer(
        "evaluate",
        json!({"result":"record","variablesReference":20,
        "evaluateName":"ignored alias","memoryReference":"opaque.root"}),
    );
    (s, variable)
}
fn action(s: &mut Session, node: WatchNode, action: VariableAction) {
    s.control(Control::WatchTree {
        at: s.state.paused_at().unwrap(),
        version: s.state.watch_version,
        key: node.key,
        target: node.target,
        action,
    });
}
fn toggle_root(s: &mut Session) {
    let root = s.state.watches[0].node.clone();
    action(s, root, VariableAction::Toggle);
}
fn lookup(s: &mut Session, key: u64) -> (Value, Value) {
    s.control(Control::DataInfo(key));
    s.control(Control::ReadMemory {
        target: key,
        offset: MEMORY_PAGE,
    });
    (s.take("dataBreakpointInfo"), s.take("readMemory"))
}
fn reply(s: &mut Session, requests: (Value, Value)) {
    s.reply(
        requests.0,
        json!({"dataId":"opaque.data","accessTypes":["write"]}),
    );
    s.reply(requests.1, json!({"address":"0x40","data":"AQID"}));
}

#[test]
fn root_reads_by_expression_and_memory_reference_and_can_add_data_breakpoint() {
    let (mut s, variable) = setup();
    let node = &s.state.watches[0].node;
    assert!(node.inspectable(true) && node.inspectable(false));
    assert_ne!(node.key, variable);
    let (key, expand) = (node.key, node.target);
    let req = lookup(&mut s, key);
    assert_eq!(req.0["arguments"], json!({"name":"record","frameId":7}));
    assert_eq!(
        req.1["arguments"],
        json!({"memoryReference":"opaque.root","count":64,"offset":64})
    );
    reply(&mut s, req);
    // Neither an expansion target nor a stale row is an inspection key.
    s.control(Control::DataInfo(expand));
    s.control(Control::ReadMemory {
        target: expand,
        offset: 0,
    });
    assert!(s.outbox.is_empty());
    let page = s.state.memory.as_ref().unwrap();
    assert_eq!(page.name, "record");
    assert_eq!(page.bytes, [1, 2, 3]);
    let candidate = s.state.data_info.as_ref().unwrap();
    assert_eq!(candidate.target, key);
    assert_eq!(candidate.name, "record");
    s.control(Control::AddData {
        token: candidate.token,
        access_type: "write".to_owned(),
    });
    let sent = s.take("setDataBreakpoints");
    assert_eq!(
        sent["arguments"]["breakpoints"],
        json!([{"dataId":"opaque.data","accessType":"write"}])
    );
    s.reply(sent, json!({"breakpoints":[{"verified":true}]}));
    assert!(s.state.data_breakpoints[0].verified);
    toggle_root(&mut s);
    assert!(s.state.memory.is_none());
    s.answer("variables", json!({"variables":[]}));
    let root = &s.state.watches[0].node;
    assert_eq!(root.target, 0);
    assert_ne!(root.key, key);
    assert!(root.inspectable(true) && root.inspectable(false));
    assert_eq!(s.watch_tree.memory(root.key), Some("opaque.root"));
    assert!(s.state.data_breakpoints[0].verified);
}

#[test]
fn same_name_leaves_use_full_evaluate_name_or_original_parent_and_watches_do_not_displace_locals() {
    let (mut s, variable) = setup();
    toggle_root(&mut s);
    let long = "項目".repeat(700);
    let path = format!("record.{long}");
    s.answer(
        "variables",
        json!({"variables":[
            {"name":long,"value":"a","evaluateName":path,"memoryReference":"a"},
            {"name":long,"value":"b","memoryReference":"b"}
        ]}),
    );
    let rows = &s.state.watches[0].children;
    assert!(
        rows.iter()
            .all(|r| r.node.target == 0 && r.node.inspectable(false) && r.node.inspectable(true))
    );
    let (a, b) = (rows[0].node.key, rows[1].node.key);
    let req = lookup(&mut s, a);
    assert_eq!(req.0["arguments"], json!({"name":path,"frameId":7}));
    assert_eq!(req.1["arguments"]["memoryReference"], "a");
    reply(&mut s, req);
    let req = lookup(&mut s, b);
    assert_eq!(
        req.0["arguments"],
        json!({"name":long,"variablesReference":20,"frameId":7})
    );
    assert_eq!(req.1["arguments"]["memoryReference"], "b");
    reply(&mut s, req);
    let local = lookup(&mut s, variable);
    toggle_root(&mut s);
    assert_eq!(
        local.0["arguments"],
        json!({"name":"array","variablesReference":9,"frameId":7})
    );
    assert_eq!(local.1["arguments"]["memoryReference"], "variable:array");
    reply(&mut s, local);
    list(&mut s, 2, &[]);
    assert_eq!(s.state.memory.as_ref().unwrap().target, variable);
    assert_eq!(s.state.data_info.as_ref().unwrap().target, variable);
    assert_eq!(s.watch_tree.access.bytes, 0);
}

#[test]
fn lazy_resolution_keeps_parent_name_and_uses_the_resolved_memory_reference() {
    let (mut s, _) = setup();
    toggle_root(&mut s);
    s.answer("variables",json!({"variables":[
        {"name":"entry","value":"?","variablesReference":90,"presentationHint":{"lazy":true},"memoryReference":"placeholder"}
    ]}));
    let lazy = s.state.watches[0].children[0].node.clone();
    assert!(!lazy.inspectable(false) && !lazy.inspectable(true));
    s.control(Control::DataInfo(lazy.key));
    s.control(Control::ReadMemory {
        target: lazy.key,
        offset: 0,
    });
    assert!(s.outbox.is_empty());
    action(&mut s, lazy, VariableAction::Evaluate);
    s.answer(
        "variables",
        json!({"variables":[
            {"name":"alias","value":"ok","memoryReference":"resolved"}
        ]}),
    );
    let key = s.state.watches[0].children[0].node.key;
    let req = lookup(&mut s, key);
    assert_eq!(
        req.0["arguments"],
        json!({"name":"entry","variablesReference":20,"frameId":7})
    );
    assert_eq!(req.1["arguments"]["memoryReference"], "resolved");
    reply(&mut s, req);
    s.event("memory", &json!({"memoryReference":"placeholder"}));
    assert!(s.state.memory.is_some());
    s.event("memory", &json!({"memoryReference":"resolved"}));
    assert!(s.state.memory.is_none());
    let message = "Memory changed. Refresh to read this page again.";
    assert_eq!(
        s.state.memory_error,
        Some((key, MEMORY_PAGE, message.into()))
    );
    s.control(Control::ReadMemory {
        target: key,
        offset: 0,
    });
    let late = s.take("readMemory");
    assert!(s.state.memory_error.is_none());
    s.event("memory", &json!({"memoryReference":"resolved"}));
    s.reply(late, json!({"address":"late","data":"AA=="}));
    assert!(s.state.memory.is_none() && s.state.data_info.is_some());
    assert_eq!(s.state.memory_error, Some((key, 0, message.into())));
    toggle_root(&mut s);
    assert!(s.state.data_info.is_none() && s.state.memory_error.is_none());
}

#[test]
fn reordering_transfers_handles_but_drops_old_keys_candidates_pages_errors_and_replies() {
    let (mut s, _) = setup();
    toggle_root(&mut s);
    let rows = json!({"variables":[{"name":"x","value":"1","memoryReference":"x.ref"}]});
    s.answer("variables", rows.clone());
    let old = s.state.watches[0].children[0].node.key;
    let late = lookup(&mut s, old);
    list(&mut s, 2, &["other", "record"]);
    s.answer("evaluate", json!({"result":"other"}));
    reply(&mut s, late);
    assert!(s.state.memory.is_none() && s.state.data_info.is_none());
    let current = s.state.watches[1].children[0].node.key;
    assert_ne!(current, old);
    let req = lookup(&mut s, current);
    s.control(Control::DataInfo(old));
    s.control(Control::ReadMemory {
        target: old,
        offset: 0,
    });
    reply(&mut s, req);
    assert!(s.state.memory.is_some() && s.state.data_info.is_some());
    let token = s.state.data_info.as_ref().unwrap().token;
    list(&mut s, 3, &["record", "other"]);
    assert!(s.state.memory.is_none() && s.state.data_info.is_none());
    s.control(Control::AddData {
        token,
        access_type: "write".into(),
    });
    assert!(s.outbox.is_empty());
    let key = s.state.watches[0].children[0].node.key;
    let req = lookup(&mut s, key);
    s.reply(req.0, json!({"dataId":null}));
    s.reply(req.1, json!({"address":"x","data":"?"}));
    assert!(s.state.memory_error.is_some() && s.state.data_error.is_some());
    toggle_root(&mut s);
    assert!(s.state.memory_error.is_none() && s.state.data_error.is_none());
    toggle_root(&mut s);
    s.answer("variables", rows);
    let key = s.state.watches[0].children[0].node.key;
    let late = lookup(&mut s, key);
    toggle_root(&mut s);
    reply(&mut s, late);
    assert!(s.state.memory.is_none() && s.state.data_info.is_none());
    let key = s.state.watches[0].node.key;
    let late = lookup(&mut s, key);
    s.control(Control::Frame(8));
    reply(&mut s, late);
    assert!(s.state.memory.is_none() && s.state.data_info.is_none());
    assert_eq!(s.watch_tree.access.bytes, 0);
}

#[test]
fn lldb_uses_proven_containers_instead_of_interpreting_a_watch_name_as_an_address() {
    let (mut s, _) = inspect_fixture();
    s.launch.adapter = "lldb-dap.exe".into();
    list(&mut s, 1, &["array"]);
    s.answer(
        "evaluate",
        json!({"result":"Array", "variablesReference":20,
        "memoryReference":"variable:array"}),
    );
    let key = s.state.watches[0].node.key;
    s.control(Control::DataInfo(key));
    assert_eq!(
        s.take("dataBreakpointInfo")["arguments"],
        json!({"variablesReference":9,"name":"array","frameId":7})
    );
    s.handles[1].memory = Some("different".into());
    s.control(Control::DataInfo(key));
    assert!(s.outbox.is_empty() && s.state.data_error.is_some());
    toggle_root(&mut s);
    s.answer(
        "variables",
        json!({"variables":[
            {"name":"count","value":"2","evaluateName":"array.count"},
            {"name":"item","value":"3","evaluateName":"a"},
            {"name":"item","value":"4","evaluateName":"b"}
        ]}),
    );
    let children = &s.state.watches[0].children;
    let (count, ambiguous) = (children[0].node.key, children[1].node.key);
    s.control(Control::DataInfo(count));
    assert_eq!(
        s.take("dataBreakpointInfo")["arguments"],
        json!({"variablesReference":20,"name":"count","frameId":7})
    );
    s.control(Control::DataInfo(ambiguous));
    assert!(s.outbox.is_empty() && s.state.data_error.is_some());
}

#[test]
fn malformed_watch_handles_never_fall_back_to_preview_text() {
    let (mut s, _) = setup();
    toggle_root(&mut s);
    s.answer("variables",json!({"variables":[
        {"name":"bad\0name","value":"0x123","memoryReference":"opaque\0address"},
        {"name":" ","value":"0x234","memoryReference":25},
        {"name":"a".repeat(MAX_FIELD+1),"value":"0x345","memoryReference":"b".repeat(4097)},
        {"name":"lazy","value":"0x456","memoryReference":"address","presentationHint":{"lazy":true},"variablesReference":-1}
    ]}));
    for i in 0..4 {
        let node = &s.state.watches[0].children[i].node;
        assert!(!node.inspectable(true) && !node.inspectable(false));
        let target = node.key;
        s.control(Control::DataInfo(target));
        s.control(Control::ReadMemory { target, offset: 0 });
    }
    assert!(s.outbox.is_empty());
}
