use super::super::tests::fixture;
use super::*;

fn paused() -> Session {
    let mut s = fixture();
    s.stopped(3);
    s.answer("stackTrace", json!({"stackFrames":[{"id":4},{"id":5}]}));
    s.answer("scopes", json!({"scopes":[]}));
    s
}

fn entries(s: &mut Session, version: u64, rows: &[(&str, &str)]) {
    s.control(Control::WatchEntries {
        version,
        entries: rows
            .iter()
            .map(|&(id, name)| WatchEntry {
                id: id.into(),
                name: name.into(),
            })
            .collect(),
    });
}

const PAIR: [(&str, &str); 2] = [("left", "item()"), ("right", "item()")];
const MOVED: [(&str, &str); 2] = [PAIR[1], PAIR[0]];

fn pair(s: &mut Session) -> (Value, Value) {
    entries(s, 1, &PAIR);
    let a = s.take("evaluate");
    let b = s.take("evaluate");
    assert_eq!(
        a["arguments"],
        json!({"expression":"item()","frameId":4,"context":"watch"})
    );
    assert_eq!(a["arguments"], b["arguments"]);
    assert_ne!(a["seq"], b["seq"]);
    (a, b)
}

fn toggle(s: &mut Session, index: usize) {
    let node = &s.state.watches[index].node;
    s.control(Control::WatchTree {
        at: s.state.paused_at().unwrap(),
        version: s.state.watch_version,
        target: node.target,
        key: node.key,
        action: VariableAction::Toggle,
    });
}

fn result(text: &str, reference: i64) -> Value {
    json!({"result":text,"variablesReference":reference})
}

fn child(value: &str) -> Value {
    json!({"variables":[{"name":"name","value":value}]})
}

#[test]
fn duplicate_evaluations_move_independently_and_renames_drop_old_replies() {
    let mut s = paused();
    let (left, right) = pair(&mut s);
    entries(&mut s, 2, &MOVED);
    entries(&mut s, 1, &[]);
    assert!(s.outbox.is_empty());
    s.reply(right, result("second", 20));
    assert_eq!(s.state.watches[0].id, "right");
    assert_eq!(s.state.watches[0].original_value(), Some("second"));
    assert!(s.state.watches[1].value.is_none());
    entries(&mut s, 3, &[("left", "other"), PAIR[1]]);
    let renamed = s.take("evaluate");
    assert_eq!(renamed["arguments"]["expression"], "other");
    // Changing back cannot revive the original request.
    entries(&mut s, 4, &PAIR);
    let newest = s.take("evaluate");
    s.reply(left, result("old", 40));
    s.reply(renamed, result("also old", 41));
    assert!(s.state.watches[0].value.is_none());
    s.reply(newest, result("first", 30));
    assert_eq!(s.state.watches[0].original_value(), Some("first"));
    assert_eq!(s.state.watches[1].original_value(), Some("second"));
    assert!(s.outbox.is_empty());
}

#[test]
fn moved_nodes_keep_in_flight_children_and_restore_only_the_expanded_id() {
    let mut s = paused();
    let (left, right) = pair(&mut s);
    s.reply(left, result("a", 10));
    s.reply(right, result("b", 11));
    toggle(&mut s, 0);
    let children = s.take("variables");
    let old = s.state.watches[0].node.clone();
    entries(&mut s, 2, &MOVED);
    let moved = &s.state.watches[1].node;
    assert_eq!(moved.target, old.target);
    assert_ne!(moved.key, old.key);
    assert!(moved.loading && s.outbox.is_empty());
    s.reply(children, child("a child"));
    assert!(s.state.watches[0].children.is_empty());
    assert_eq!(s.state.watches[1].children[0].value, "a child");
    s.control(Control::Frame(5));
    s.answer("scopes", json!({"scopes":[]}));
    s.answer("evaluate", result("new b", 111));
    assert_eq!(s.outbox.len(), 1);
    s.answer("evaluate", result("new a", 110));
    let request = s.take("variables");
    assert_eq!(request["arguments"]["variablesReference"], 110);
    assert!(s.outbox.is_empty());
    s.reply(request, child("after"));
    assert_eq!(s.state.watches[1].id, "left");
    assert_eq!(s.state.watches[1].children[0].value, "after");
    assert!(!s.state.watches[0].node.expanded);
}

#[test]
fn lazy_children_follow_their_ids_and_removed_nodes_cannot_receive_replies() {
    let mut s = paused();
    s.state.auto_expand_lazy = true;
    let (left, right) = pair(&mut s);
    s.reply(right, result("b", 11));
    s.reply(left, result("a", 10));
    toggle(&mut s, 0);
    toggle(&mut s, 1);
    for reference in [20, 21] {
        s.answer("variables",json!({"variables":[{"name":"same","value":"...","presentationHint":{"lazy":true},"variablesReference":reference}]}));
    }
    let a = s.take("variables");
    let b = s.take("variables");
    assert_eq!(a["arguments"], json!({"variablesReference":20}));
    assert_eq!(b["arguments"], json!({"variablesReference":21}));
    entries(&mut s, 2, &MOVED);
    entries(&mut s, 3, &[PAIR[1]]);
    s.reply(a, child("removed"));
    assert!(s.state.watches[0].children[0].node.loading);
    s.reply(b, child("kept"));
    let row = &s.state.watches[0];
    assert_eq!(row.id, "right");
    assert_eq!(row.children[0].value, "kept");
    assert!(s.outbox.is_empty());
}

#[test]
fn copies_and_writes_cannot_borrow_a_namesakes_value_or_permissions() {
    let mut s = paused();
    let (left, right) = pair(&mut s);
    s.state.supports_set_expression = true;
    s.reply(
        left,
        json!({"result":"protected","presentationHint":{"attributes":["readOnly"]}}),
    );
    s.reply(right, result("writable", 0));
    let at = s.state.paused_at().unwrap();
    let write = |id: &str, version: u64| ValueTarget::Watch {
        version,
        id: id.into(),
        expression: "item()".into(),
    };
    assert!(!s.state.can_set_value(&write("left", 1)));
    assert!(!s.state.can_set_value(&write("missing", 1)));
    assert!(s.state.can_set_value(&write("right", 1)));
    let copy = |s: &mut Session, index: usize, token: u64| {
        s.control(Control::CopyWatch {
            at,
            version: s.state.watch_version,
            key: s.state.watches[index].node.key,
            token,
        })
    };
    copy(&mut s, 1, 1);
    let copy_req = s.take("evaluate");
    s.reply(copy_req, json!({}));
    assert_eq!(
        s.state.copied_value.as_ref().unwrap().text.as_deref(),
        Some("writable")
    );
    copy(&mut s, 0, 2);
    let stale = s.take("evaluate");
    entries(&mut s, 2, &MOVED);
    s.reply(stale, result("stale", 0));
    assert!(s.state.copied_value.is_none());
    s.control(Control::SetValue {
        at,
        token: 3,
        target: write("right", 2),
        value: "17".into(),
    });
    let req = s.take("setExpression");
    assert_eq!(
        req["arguments"],
        json!({"expression":"item()","frameId":4,"value":"17"})
    );
    entries(&mut s, 3, &[PAIR[0]]);
    s.reply(req, json!({"value":"17"}));
    assert!(s.state.value_write.is_none());
    assert_eq!(s.state.watches[0].original_value(), Some("protected"));
    assert!(s.outbox.is_empty());
}

#[test]
fn legacy_occurrence_matching_and_remove_only_the_first() {
    let mut s = fixture();
    let legacy = |s: &mut Session, version, names: &[&str]| {
        s.control(Control::Watches {
            version,
            expressions: names.iter().map(|name| name.to_string()).collect(),
        })
    };
    legacy(&mut s, 1, &["a", "b", "a"]);
    let old: Vec<_> = s.state.watches.iter().map(Watch::entry).collect();
    assert_ne!(old[0].id, old[2].id);
    legacy(&mut s, 2, &["b", "a", "a", "a"]);
    for (i, index) in [1, 0, 2].into_iter().enumerate() {
        assert_eq!(s.state.watches[i].entry(), old[index]);
    }
    let new = s.state.watches[3].entry();
    assert!(WatchEntry::valid_id(&new.id));
    assert!(!old.contains(&new));
    s.control(Control::RemoveWatch("a".into()));
    let kept: Vec<_> = s.state.watches.iter().map(Watch::entry).collect();
    assert_eq!(kept, [old[1].clone(), old[2].clone(), new]);
    s.control(Control::RemoveWatch("missing".into()));
    assert_eq!(s.state.watch_version, 3);
}

#[test]
fn explicit_entries_filter_bad_ids_names_and_repeated_ids_only() {
    let mut s = fixture();
    entries(
        &mut s,
        1,
        &[
            ("", "x"),
            ("bad id", "x"),
            ("ok", "   "),
            ("ok", "多行\n表达式"),
            ("ok", "ignored"),
            ("two", "多行\n表达式"),
            ("other", "bad\0"),
        ],
    );
    assert_eq!(s.state.watches.len(), 2);
    assert_eq!(s.state.watches[0].id, "ok");
    assert_eq!(s.state.watches[1].id, "two");
    assert_eq!(s.state.watches[0].expression, s.state.watches[1].expression);
}

#[test]
fn restart_retains_ids_and_accepts_a_list_change_while_pending() {
    let mut s = paused();
    let (old_left, old_right) = pair(&mut s);
    s.state.supports_restart = true;
    s.control(Control::Restart);
    let restart = s.take("restart");
    entries(&mut s, 2, &MOVED);
    assert_eq!(s.state.watches[0].id, "right");
    s.reply(restart, json!({}));
    s.stopped(3);
    s.answer("stackTrace", json!({"stackFrames":[{"id":4}]}));
    s.answer("scopes", json!({"scopes":[]}));
    let right = s.take("evaluate");
    let left = s.take("evaluate");
    s.reply(old_left, result("stale", 0));
    s.reply(old_right, result("stale", 0));
    assert!(s.state.watches.iter().all(|w| w.value.is_none()));
    s.reply(left, result("left after restart", 0));
    s.reply(right, result("right after restart", 0));
    assert_eq!(s.state.watches[0].id, "right");
    assert_eq!(
        s.state.watches[0].original_value(),
        Some("right after restart")
    );
    assert_eq!(s.state.watches[1].id, "left");
    assert_eq!(
        s.state.watches[1].original_value(),
        Some("left after restart")
    );
}
