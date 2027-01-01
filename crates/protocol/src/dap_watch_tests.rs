use super::super::tests::fixture;
use super::*;

#[path = "dap_watch_write_tests.rs"]
mod writes;

fn list(s: &mut Session, version: u64, expressions: &[&str]) {
    s.control(Control::Watches {
        version,
        expressions: expressions.iter().map(|s| s.to_string()).collect(),
    });
}
fn toggle(s: &mut Session, target: u64) {
    action(s, target, VariableAction::Toggle);
}
fn action(s: &mut Session, target: u64, action: VariableAction) {
    let key = s
        .state
        .watches
        .iter()
        .flat_map(nodes)
        .find(|n| n.target == target)
        .map_or(0, |n| n.key);
    s.control(Control::WatchTree {
        key,
        action,
        at: s.state.paused_at().unwrap(),
        version: s.state.watch_version,
        target,
    });
}
fn setup() -> Session {
    let mut s = fixture();
    list(&mut s, 1, &["get_value()"]);
    s.stopped(3);
    s.answer("stackTrace", json!({"stackFrames":[{"id":4},{"id":6}]}));
    s.answer("scopes", json!({"scopes":[]}));
    s.answer(
        "evaluate",
        json!({"result":"Book","variablesReference":100}),
    );
    assert!(s.outbox.is_empty());
    s
}
fn group(reference: i64) -> Value {
    json!({"variables":[
        {"name":"part","value":"first","variablesReference":reference},
        {"name":"part","value":"second","variablesReference":reference+1},
        {"name":"price","value":"10","type":"i32"}
    ]})
}
fn leaf() -> Value {
    json!({"variables":[{"name":"title","value":"Devet","type":"string"}]})
}
fn expand(s: &mut Session) -> u64 {
    let target = s.state.watches[0].node.target;
    assert_ne!(target, 0);
    toggle(s, target);
    assert!(s.state.watches[0].node.loading);
    let req = s.take("variables");
    assert_eq!(
        req["arguments"],
        json!({"variablesReference":100,"start":0,"count":64})
    );
    s.reply(req, group(200));
    s.state.watches[0].children[1].node.target
}

#[test]
fn nested_children_arrive_out_of_order_and_collapse_by_target() {
    let mut s = setup();
    let right = expand(&mut s);
    let left = s.state.watches[0].children[0].node.target;
    toggle(&mut s, left);
    toggle(&mut s, right);
    let a = s.take("variables");
    let b = s.take("variables");
    assert_eq!(b["arguments"]["variablesReference"], 201);
    s.reply(b, leaf());
    s.reply(a, group(300));
    let children = &s.state.watches[0].children;
    assert_eq!(
        children.iter().map(|v| v.depth).collect::<Vec<_>>(),
        [1, 2, 2, 2, 1, 2, 1]
    );
    assert_eq!(children[5].value, "Devet");
    let nested = children[1].node.target;
    toggle(&mut s, nested);
    let stale = s.take("variables");
    toggle(&mut s, left);
    s.reply(stale, leaf());
    toggle(&mut s, nested);
    let children = &s.state.watches[0].children;
    assert_eq!(children.len(), 4);
    assert_eq!(children[1].node.target, right);
    assert_eq!(children[2].name, "title");
    assert!(s.outbox.is_empty());
}

#[test]
fn collapse_loading_error_timeout_and_retry_are_local_to_one_node() {
    let mut s = setup();
    let t = s.state.watches[0].node.target;
    toggle(&mut s, t);
    let stale = s.take("variables");
    toggle(&mut s, t);
    s.reply(stale, group(200));
    assert!(s.state.watches[0].children.is_empty());
    toggle(&mut s, t);
    let req = s.take("variables");
    let info = s.state.info.clone();
    s.receive(json!({"type":"response","command":"variables","request_seq":req["seq"],"success":false,"message":"temporarily unavailable"})).unwrap();
    assert_eq!(s.state.info, info);
    let w = &s.state.watches[0];
    assert!(!w.error && !w.node.expanded && !w.node.loading);
    assert!(w.node.error.contains("temporarily unavailable"));
    action(&mut s, t, VariableAction::Retry);
    let late = s.take("variables");
    for pending in s.pending.values_mut() {
        if let Pending::WatchChildren(_, since) = pending {
            *since -= TIMEOUT;
        }
    }
    assert!(s.tick());
    assert!(s.state.watches[0].node.error.contains("timed out"));
    action(&mut s, t, VariableAction::Retry);
    s.reply(late, group(200));
    assert!(s.state.watches[0].node.loading);
    s.answer("variables", json!({"variables":[]}));
    assert_ne!(s.state.watches[0].node.key, 0);
    assert_eq!(s.state.watches[0].node.target, 0);
    assert!(s.state.watches[0].children.is_empty());
    assert!(s.outbox.is_empty());
}

#[test]
fn list_edits_do_not_evaluate_unchanged_expressions_and_cancel_old_children() {
    let mut s = setup();
    let target = expand(&mut s);
    let at = s.state.paused_at().unwrap();
    toggle(&mut s, target);
    let old = s.take("variables");
    list(&mut s, 2, &["get_value()", "new", "new", "bad\0", " "]);
    let fresh = s.take("evaluate");
    assert_eq!(fresh["arguments"]["expression"], "new");
    let removed_duplicate = s.take("evaluate");
    assert_eq!(removed_duplicate["arguments"]["expression"], "new");
    list(&mut s, 3, &["new", "get_value()"]);
    s.reply(old, leaf());
    s.reply(removed_duplicate, json!({"result":"discarded"}));
    assert!(s.state.watches[0].value.is_none());
    s.reply(fresh, json!({"result":"3"}));
    assert_eq!(s.state.watches[0].value.as_deref(), Some("3"));
    assert_eq!(s.state.watches[1].children.len(), 3);
    assert!(!s.state.watches[1].children[1].node.loading);
    s.control(Control::WatchTree {
        action: VariableAction::Toggle,
        key: s.state.watches[1].children[1].node.key,
        at,
        target,
        version: 1,
    });
    assert!(s.outbox.is_empty());
    toggle(&mut s, target);
    let removed = s.take("variables");
    list(&mut s, 4, &["new", "renamed"]);
    s.reply(removed, leaf());
    toggle(&mut s, target);
    assert_eq!(s.take("evaluate")["arguments"]["expression"], "renamed");
    assert!(s.state.watches[1].children.is_empty());
    assert!(s.outbox.is_empty());
}

#[test]
fn frame_and_stop_rebuild_expansion_using_new_references_only() {
    let mut s = setup();
    let child = expand(&mut s);
    let at = s.state.paused_at().unwrap();
    toggle(&mut s, child);
    let old = s.take("variables");
    s.control(Control::Frame(6));
    s.reply(old, leaf());
    assert!(s.state.watches[0].children.is_empty());
    s.answer("scopes", json!({"scopes":[]}));
    s.answer(
        "evaluate",
        json!({"result":"other","variablesReference":77}),
    );
    let root = s.take("variables");
    assert_eq!(root["arguments"]["variablesReference"], 77);
    s.reply(root, group(90));
    let fresh = s.take("variables");
    assert_eq!(fresh["arguments"]["variablesReference"], 91);
    let new_child = s.state.watches[0].children[1].node.target;
    assert_ne!(new_child, child);
    s.control(Control::WatchTree {
        action: VariableAction::Toggle,
        key: s.state.watches[0].children[1].node.key,
        at,
        version: 1,
        target: new_child,
    });
    toggle(&mut s, child);
    assert!(s.outbox.is_empty());
    s.event("continued", &json!({}));
    s.reply(fresh, leaf());
    assert!(s.state.watches[0].children.is_empty());
    assert_eq!(s.state.watches[0].node, WatchNode::default());
    assert!(s.watch_tree.bindings.is_empty());
}

#[test]
fn watch_assignment_reloads_open_nodes_without_reusing_handles() {
    let mut s = setup();
    let old = expand(&mut s);
    s.event(
        "capabilities",
        &json!({"capabilities":{"supportsSetExpression":true}}),
    );
    s.control(Control::SetValue {
        at: s.state.paused_at().unwrap(),
        token: 1,
        target: ValueTarget::Watch {
            version: 1,
            id: s.state.watches[0].id.clone(),
            expression: "get_value()".into(),
        },
        value: "book".into(),
    });
    s.answer("setExpression", json!({"value":"book"}));
    s.answer("scopes", json!({"scopes":[]}));
    s.answer(
        "evaluate",
        json!({"result":"modified","variablesReference":200}),
    );
    let fresh = s.take("variables");
    assert_eq!(fresh["arguments"]["variablesReference"], 200);
    s.reply(fresh, leaf());
    toggle(&mut s, old);
    assert_eq!(s.state.watches[0].children[0].name, "title");
    assert!(s.outbox.is_empty());
}

#[test]
fn depth_count_and_parallel_request_limits_are_enforced() {
    let mut s = setup();
    let mut target = s.state.watches[0].node.target;
    for depth in 1..=DEPTH {
        toggle(&mut s, target);
        s.answer(
            "variables",
            json!({"variables":[{"name":"self","value":"v","variablesReference":100}]}),
        );
        let row = &s.state.watches[0].children[depth - 1];
        assert_eq!(row.depth, depth);
        target = row.node.target;
    }
    assert_eq!(target, 0);
    let mut s = setup();
    let root = s.state.watches[0].node.target;
    toggle(&mut s, root);
    let many = vec![json!({"name":"item","value":"item","variablesReference":21}); 100];
    s.answer("variables", json!({"variables":many}));
    assert_eq!(s.state.watches[0].children.len(), CHILDREN);
    let targets: Vec<_> = s.state.watches[0]
        .children
        .iter()
        .take(LIMIT / CHILDREN)
        .map(|c| c.node.target)
        .collect();
    for t in targets {
        toggle(&mut s, t);
    }
    assert_eq!(s.outbox.len(), WINDOW);
    for _ in 1..=LIMIT / CHILDREN {
        assert!(s.outbox.len() <= WINDOW);
        s.answer("variables", json!({"variables":many}));
    }
    assert!(s.outbox.is_empty());
    assert!(
        s.state.watches[0]
            .children
            .iter()
            .any(|c| c.node.error.contains("Watch limit"))
    );
    assert_eq!(s.state.watches[0].children.len(), LIMIT);
}

#[test]
fn evaluation_window_pumps_after_timeout_and_ignores_late_result() {
    let mut s = setup();
    let expressions = (0..150).map(|n| format!("watch{n}")).collect();
    s.control(Control::Watches {
        version: 2,
        expressions,
    });
    assert_eq!(s.state.watches.len(), MAX_ROOTS);
    assert_eq!(s.outbox.len(), WINDOW);
    let stale = s.take("evaluate");
    for p in s.pending.values_mut() {
        if let Pending::Evaluate(_, start) = p {
            *start -= TIMEOUT;
        }
    }
    assert!(s.tick());
    s.reply(stale, json!({"result":"late","variablesReference":1}));
    assert!(s.state.watches[0].error && s.state.watches[0].node.target == 0);
    assert_eq!(
        s.pending
            .values()
            .filter(|p| matches!(p, Pending::Evaluate(..)))
            .count(),
        WINDOW
    );
}

fn page_rows(start: usize, end: usize, reference: usize) -> Value {
    let rows: Vec<_> = (start..end)
        .map(|i| {
            json!({
                "name":"same", "value":format!("#{i}"), "variablesReference":reference+i,
            })
        })
        .collect();
    json!({"variables":rows})
}

#[test]
fn lazy_watch_resolves_once_children_resolve_manually_and_keep_name() {
    let mut s = setup();
    list(&mut s, 2, &["lazyWatch"]);
    s.answer(
        "evaluate",
        json!({"result":"pending","variablesReference":11,
        "presentationHint":{"lazy":true,"attributes":["readOnly"]}}),
    );
    let target = s.state.watches[0].node.target;
    let root = s.take("variables");
    assert_eq!(root["arguments"], json!({"variablesReference":11}));
    s.reply(
        root,
        json!({"variables":[{"name":"alias","value":"resolved","type":"T","variablesReference":12,
        "namedVariables":1,"indexedVariables":1}]}),
    );
    let w = &s.state.watches[0];
    assert_eq!(w.expression, "lazyWatch");
    assert_eq!(w.value.as_deref(), Some("resolved"));
    assert_eq!(w.kind, "T");
    assert_eq!(w.node.target, target);
    assert_eq!(w.node.total, Some(2));
    assert!(w.read_only && !w.node.lazy && !w.node.expanded);
    assert!(s.outbox.is_empty());
    toggle(&mut s, target);
    s.answer(
        "variables",
        json!({"variables":[
            {"name":"part","value":"lazy","variablesReference":13,"presentationHint":{"lazy":true}},
            {"name":"part","value":"lazy","variablesReference":14,"presentationHint":{"lazy":true}}
        ]}),
    );
    let left = s.state.watches[0].children[0].node.target;
    toggle(&mut s, left);
    assert!(s.outbox.is_empty());
    action(&mut s, left, VariableAction::Evaluate);
    let req = s.take("variables");
    assert_eq!(req["arguments"], json!({"variablesReference":13}));
    s.reply(req, json!({"variables":[]}));
    assert!(
        s.state.watches[0].children[0]
            .node
            .allows(VariableAction::Retry)
    );
    action(&mut s, left, VariableAction::Retry);
    s.answer(
        "variables",
        json!({"variables":[{"name":"alias","value":"book","variablesReference":15}]}),
    );
    let sub = s.take("variables");
    assert_eq!(
        sub["arguments"],
        json!({"variablesReference":15,"start":0,"count":64})
    );
    s.reply(sub, leaf());
    let rows = &s.state.watches[0].children;
    assert_eq!(rows[0].name, "part");
    assert_eq!(rows[0].value, "book");
    assert_eq!(rows[0].node.target, left);
    assert_eq!(rows[1].depth, 2);
    assert_ne!(rows[1].node.key, 0);
    assert_eq!(rows[1].node.target, 0);
    assert!(rows[2].node.lazy && !rows[2].node.loading);
    assert!(s.outbox.is_empty());
}

#[test]
fn repeated_watch_page_preserves_descendants_and_retries_at_original_offset() {
    let mut s = setup();
    let root = s.state.watches[0].node.target;
    toggle(&mut s, root);
    s.answer("variables", page_rows(0, 64, 200));
    let old = s.state.watches[0].node.key;
    let first = s.state.watches[0].children[0].node.target;
    toggle(&mut s, first);
    s.answer("variables", leaf());
    action(&mut s, root, VariableAction::More);
    let page = s.take("variables");
    assert_eq!(page["arguments"]["start"], 64);
    s.reply(page, page_rows(0, 64, 200));
    let w = &s.state.watches[0];
    assert_eq!(w.children.len(), 65);
    assert_eq!(w.node.loaded, 64);
    assert!(w.node.expanded && w.node.allows(VariableAction::Retry));
    assert_ne!(w.node.key, old);
    s.control(Control::WatchTree {
        at: s.state.paused_at().unwrap(),
        version: 1,
        target: root,
        key: old,
        action: VariableAction::Toggle,
    });
    assert_eq!(s.state.watches[0].children.len(), 65);
    action(&mut s, root, VariableAction::Retry);
    let req = s.take("variables");
    assert_eq!(req["arguments"]["start"], 64);
    s.reply(req, page_rows(64, 70, 200));
    let w = &s.state.watches[0];
    assert_eq!(w.children.len(), 71);
    assert_eq!(w.node.loaded, 70);
    assert!(!w.node.more && w.node.error.is_empty());
    assert_eq!(w.children[1].name, "title");
    assert_eq!(w.children[70].value, "#69");
    assert!(s.outbox.is_empty());
}

#[test]
fn second_page_paths_restore_after_frame_change_even_when_adapter_ignores_paging() {
    let mut s = setup();
    let root = s.state.watches[0].node.target;
    toggle(&mut s, root);
    s.answer("variables", page_rows(0, 70, 200));
    assert_eq!(s.state.watches[0].node.total, Some(70));
    action(&mut s, root, VariableAction::More);
    let req = s.take("variables");
    assert_eq!(req["arguments"], json!({"variablesReference":100}));
    s.reply(req, page_rows(0, 70, 200));
    let last = s.state.watches[0].children[69].node.target;
    toggle(&mut s, last);
    s.answer("variables", leaf());
    s.control(Control::Frame(6));
    s.answer("scopes", json!({"scopes":[]}));
    s.answer(
        "evaluate",
        json!({"result":"new","variablesReference":500,"indexedVariables":70}),
    );
    s.answer("variables", page_rows(0, 64, 600));
    let more = s.take("variables");
    assert_eq!(
        more["arguments"],
        json!({"variablesReference":500,"start":64,"count":64})
    );
    s.reply(more, page_rows(64, 70, 600));
    let nested = s.take("variables");
    assert_eq!(nested["arguments"]["variablesReference"], 669);
    s.reply(nested, leaf());
    let w = &s.state.watches[0];
    assert_eq!(w.node.loaded, 70);
    assert_eq!(w.children[70].name, "title");
    assert_ne!(w.children[69].node.target, last);
    assert!(s.outbox.is_empty());
}

#[test]
fn malformed_or_still_lazy_root_requires_manual_retry_without_reevaluation() {
    let mut s = setup();
    list(&mut s, 2, &["lazy"]);
    s.answer(
        "evaluate",
        json!({"result":"?","variablesReference":11,"presentationHint":{"lazy":true}}),
    );
    s.answer("variables",json!({"variables":[{"name":"x","value":"?","variablesReference":11,"presentationHint":{"lazy":true}}]}));
    let w = &s.state.watches[0];
    assert!(w.node.lazy && w.node.allows(VariableAction::Retry));
    let target = w.node.target;
    assert!(s.outbox.is_empty());
    action(&mut s, target, VariableAction::Retry);
    s.answer("variables", leaf());
    let w = &s.state.watches[0];
    assert_eq!(w.value.as_deref(), Some("Devet"));
    assert!(!w.read_only && !w.node.lazy && !w.node.expanded);
    assert_ne!(w.node.key, 0);
    assert_eq!(w.node.target, 0);
    assert!(s.outbox.is_empty());
}

#[test]
fn adapter_rejecting_paging_retries_unpaged_and_checks_the_loaded_prefix() {
    let mut s = setup();
    let root = s.state.watches[0].node.target;
    toggle(&mut s, root);
    s.answer("variables", page_rows(0, 64, 200));
    action(&mut s, root, VariableAction::More);
    let req = s.take("variables");
    s.receive(
        json!({"type":"response","command":"variables","request_seq":req["seq"],
        "success":false,"message":"Paging is unsupported"}),
    )
    .unwrap();
    action(&mut s, root, VariableAction::Retry);
    let retry = s.take("variables");
    assert_eq!(retry["arguments"], json!({"variablesReference":100}));
    s.reply(retry, page_rows(0, 70, 300));
    let w = &s.state.watches[0];
    assert!(w.node.allows(VariableAction::Retry));
    assert_eq!(w.children.len(), 64);
    action(&mut s, root, VariableAction::Retry);
    s.answer("variables", page_rows(0, 70, 200));
    let w = &s.state.watches[0];
    assert_eq!(w.children.len(), 70);
    assert!(!w.node.more && w.node.error.is_empty());
    assert!(s.outbox.is_empty());
}
