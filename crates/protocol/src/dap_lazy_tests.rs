use super::super::tests::fixture;
use super::*;
use VariableAction::*;

fn paused(auto: bool) -> Session {
    let mut s = fixture();
    s.state.auto_expand_lazy = auto;
    s.stopped(3);
    s.answer("stackTrace", json!({"stackFrames":[{"id":4},{"id":5}]}));
    locals(&mut s);
    s
}

fn locals(s: &mut Session) {
    s.answer(
        "scopes",
        json!({"scopes":[{"name":"Locals","variablesReference":10}]}),
    );
}

fn lazy_row(id: i64) -> Value {
    json!({"name":"same","value":"...","variablesReference":id,
        "presentationHint":{"lazy":true},"evaluateName":format!("arr[{id}]")})
}

fn resolved(value: &str, reference: i64) -> Value {
    json!({"variables":[{"name":"alias","value":value,"variablesReference":reference}]})
}

fn take(s: &mut Session, reference: i64) -> Value {
    let req = s.take("variables");
    assert_eq!(req["arguments"], json!({"variablesReference":reference}));
    req
}

fn variable(s: &Session, i: usize, action: VariableAction) -> Control {
    Control::Variable {
        at: s.state.paused_at().unwrap(),
        key: s.state.variables[i].tree.key,
        action,
    }
}

fn watch(s: &mut Session, i: usize, action: VariableAction) {
    let w = &s.state.watches[0];
    let n = if i == 0 {
        &w.node
    } else {
        &w.children[i - 1].node
    };
    s.control(Control::WatchTree {
        at: s.state.paused_at().unwrap(),
        version: s.state.watch_version,
        target: n.target,
        key: n.key,
        action,
    });
}

#[test]
fn live_toggle_bounds_background_work_and_preserves_dispatch_mode() {
    let mut s = paused(false);
    s.answer(
        "variables",
        json!({"variables":[lazy_row(20),lazy_row(21),lazy_row(22),lazy_row(23)]}),
    );
    let stale = variable(&s, 1, Evaluate);
    assert!(s.outbox.is_empty());
    s.control(Control::AutoExpandLazy(true));
    let first = take(&mut s, 20);
    let second = take(&mut s, 21);
    s.control(Control::AutoExpandLazy(true));
    s.control(stale);
    assert!(s.outbox.is_empty());
    // The foreground is still usable when both background slots are busy.
    s.control(variable(&s, 4, Evaluate));
    let manual = take(&mut s, 23);
    s.control(Control::AutoExpandLazy(false));
    s.reply(second, resolved("second", 31));
    s.reply(first, resolved("first", 30));
    let rows = &s.state.variables;
    assert_eq!(rows[1].name, "same");
    assert_eq!(rows[1].value, "first");
    assert_eq!(rows[2].value, "second");
    assert_eq!(rows[2].tree.expression.as_deref(), Some("arr[21]"));
    assert!(rows[1].expandable && !rows[1].expanded);
    assert!(rows[3].allows(Evaluate));
    assert!(s.outbox.is_empty());
    s.reply(manual, resolved("by hand", 33));
    assert_eq!(
        s.take("variables")["arguments"],
        json!({"variablesReference":33,"start":0,"count":200})
    );
    s.control(Control::AutoExpandLazy(true));
    let third = take(&mut s, 22);
    s.reply(third, resolved("third", 0));
    assert!(s.outbox.is_empty());
}

#[test]
fn scope_pages_resolve_only_loaded_rows_and_drop_pending_on_collapse() {
    let mut s = paused(true);
    let mut page: Vec<_> = (0..200)
        .map(|i| json!({"name":format!("row{i}"),"value":"ok"}))
        .collect();
    page[199] = lazy_row(20);
    s.answer("variables", json!({"variables":page}));
    let req = take(&mut s, 20);
    s.reply(req, resolved("visible", 30));
    assert!(s.outbox.is_empty());
    s.control(variable(&s, 0, More));
    assert_eq!(s.outbox[0]["arguments"]["start"], 200);
    s.answer(
        "variables",
        json!({"variables":[lazy_row(21),lazy_row(22),lazy_row(23)]}),
    );
    let left = take(&mut s, 21);
    let right = take(&mut s, 22);
    s.toggle_variable(0);
    s.reply(left, resolved("stale", 0));
    s.reply(right, resolved("stale", 0));
    assert_eq!(s.state.variables.len(), 1);
    assert!(s.outbox.is_empty());
}

#[test]
fn timeout_releases_slot_without_automatic_retries_or_reusing_an_old_key() {
    let mut s = paused(true);
    s.answer(
        "variables",
        json!({"variables":[lazy_row(20),lazy_row(21),lazy_row(22)]}),
    );
    let old = take(&mut s, 20);
    let second = take(&mut s, 21);
    let stale = variable(&s, 1, Retry);
    let Pending::Variables(since) = s.pending.get_mut(&old["seq"].as_u64().unwrap()).unwrap()
    else {
        panic!()
    };
    *since -= std::time::Duration::from_secs(6);
    assert!(s.tick());
    let third = take(&mut s, 22);
    s.reply(old, resolved("late", 0));
    s.reply(second, resolved("second", 0));
    s.reply(third, resolved("third", 0));
    s.control(stale);
    s.control(Control::AutoExpandLazy(true));
    assert!(s.outbox.is_empty());
    assert!(s.state.variables[1].allows(Retry));
    s.control(variable(&s, 1, Retry));
    let retry = take(&mut s, 20);
    s.reply(retry, resolved("ok", 44));
    assert_eq!(s.take("variables")["arguments"]["variablesReference"], 44);
}

#[test]
fn watch_root_is_independent_and_automatic_results_stay_collapsed() {
    let mut s = paused(false);
    s.answer("variables", json!({"variables":[]}));
    s.control(Control::Watches {
        version: 1,
        expressions: vec!["book".into()],
    });
    s.answer(
        "evaluate",
        json!({"result":"...","variablesReference":99,"presentationHint":{"lazy":true}}),
    );
    let root = take(&mut s, 99);
    s.reply(root, resolved("book", 100));
    watch(&mut s, 0, Toggle);
    let mut page: Vec<_> = (0..64)
        .map(|i| json!({"name":format!("row{i}"),"value":"ok"}))
        .collect();
    page[0] = lazy_row(101);
    page[1] = lazy_row(102);
    s.answer("variables", json!({"variables":page}));
    assert!(s.outbox.is_empty());
    s.control(Control::AutoExpandLazy(true));
    let first = take(&mut s, 101);
    let other = take(&mut s, 102);
    s.reply(other, resolved("second", 32));
    s.reply(first, json!({"variables":[]}));
    let items = &s.state.watches[0].children;
    assert!(items[0].node.allows(Retry));
    assert_eq!(items[1].name, "same");
    assert_eq!(items[1].value, "second");
    assert!(items[1].node.allows(Toggle) && !items[1].node.expanded);
    assert!(s.outbox.is_empty());
    watch(&mut s, 1, Retry);
    let retry = take(&mut s, 101);
    s.reply(retry, resolved("first", 31));
    assert_eq!(
        s.outbox[0]["arguments"],
        json!({"variablesReference":31,"start":0,"count":64})
    );
    s.answer("variables", resolved("grandchild", 0));
    watch(&mut s, 0, More);
    assert_eq!(s.outbox[0]["arguments"]["start"], 64);
    s.answer(
        "variables",
        json!({"variables":[lazy_row(103),lazy_row(104),lazy_row(105)]}),
    );
    let late = take(&mut s, 103);
    let late2 = take(&mut s, 104);
    watch(&mut s, 0, Toggle);
    s.reply(late, resolved("stale", 40));
    s.reply(late2, resolved("stale", 41));
    assert!(s.state.watches[0].children.is_empty());
    assert!(s.outbox.is_empty());
}

#[test]
fn independent_windows_and_watch_version_changes_do_not_replay_a_lazy_getter() {
    let mut s = paused(true);
    s.answer(
        "variables",
        json!({"variables":[lazy_row(20),lazy_row(21),lazy_row(22)]}),
    );
    let var1 = take(&mut s, 20);
    let var2 = take(&mut s, 21);
    s.control(Control::Watches {
        version: 1,
        expressions: vec!["book".into()],
    });
    s.answer(
        "evaluate",
        json!({"result":"Book","variablesReference":100}),
    );
    watch(&mut s, 0, Toggle);
    s.answer(
        "variables",
        json!({"variables":[lazy_row(101),lazy_row(102),lazy_row(103)]}),
    );
    let first = take(&mut s, 101);
    let second = take(&mut s, 102);
    assert!(s.outbox.is_empty());
    s.control(Control::Watches {
        version: 2,
        expressions: vec!["book".into(), "other".into()],
    });
    assert_eq!(s.take("evaluate")["arguments"]["expression"], "other");
    let third = take(&mut s, 103);
    s.reply(first, resolved("old", 0));
    s.reply(second, resolved("old", 0));
    s.reply(third, resolved("new", 0));
    let rows = &s.state.watches[0].children;
    assert!(rows[0].node.allows(Retry) && rows[1].node.allows(Retry));
    assert_eq!(rows[2].value, "new");
    s.control(Control::AutoExpandLazy(false));
    s.reply(var1, resolved("first", 0));
    s.reply(var2, resolved("second", 0));
    assert!(s.outbox.is_empty());
}

#[test]
fn write_refresh_reopens_manual_paths_without_reusing_background_requests() {
    let mut s = paused(false);
    s.state.supports_set_variable = true;
    let rows = json!({"variables":[{"name":"n","value":"1"},lazy_row(20),lazy_row(21)]});
    s.answer("variables", rows.clone());
    s.control(variable(&s, 2, Evaluate));
    s.answer("variables", resolved("expanded", 40));
    s.answer("variables", resolved("child", 0));
    s.control(Control::AutoExpandLazy(true));
    let old = take(&mut s, 21);
    s.control(Control::SetValue {
        at: s.state.paused_at().unwrap(),
        token: 1,
        target: ValueTarget::Variable(s.state.variables[1].target),
        value: "22".into(),
    });
    s.answer("setVariable", json!({"value":"22"}));
    locals(&mut s);
    s.answer("variables", rows);
    let restore = take(&mut s, 20);
    let fresh = take(&mut s, 21);
    s.reply(old, resolved("stale", 0));
    assert!(s.state.variables[3].tree.loading);
    s.reply(fresh, resolved("new", 42));
    s.reply(restore, resolved("restored", 41));
    assert_eq!(s.take("variables")["arguments"]["variablesReference"], 41);
    assert_eq!(s.state.variables[3].value, "new");
    assert!(!s.state.variables[3].expanded && s.state.variables[2].expanded);
    assert!(s.outbox.is_empty());
}

#[test]
fn frame_change_and_native_restart_discard_backlog_but_keep_preference() {
    let mut s = paused(true);
    s.state.supports_restart = true;
    let page = json!({"variables":[lazy_row(20),lazy_row(21),lazy_row(22)]});
    s.answer("variables", page.clone());
    let first = take(&mut s, 20);
    let second = take(&mut s, 21);
    s.control(Control::Frame(5));
    locals(&mut s);
    s.answer("variables", page);
    let current = take(&mut s, 20);
    let current2 = take(&mut s, 21);
    s.reply(first, resolved("old", 0));
    s.reply(second, resolved("old", 0));
    assert!(s.state.variables[1].tree.loading && s.outbox.is_empty());
    s.control(Control::Restart);
    let restart = s.take("restart");
    assert!(s.state.restart_pending && s.state.auto_expand_lazy);
    s.control(Control::AutoExpandLazy(false));
    assert!(!s.state.auto_expand_lazy);
    s.control(Control::AutoExpandLazy(true));
    s.reply(current, resolved("stale", 0));
    s.reply(current2, resolved("stale", 0));
    assert!(s.outbox.is_empty() && s.state.variables.is_empty());
    s.reply(restart, json!({}));
    assert!(s.state.auto_expand_lazy && !s.state.restart_pending);
}
