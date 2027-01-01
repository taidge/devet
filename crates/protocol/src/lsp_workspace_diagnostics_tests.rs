use super::*;
use crate::lsp::{INIT, SyncOptions};
use std::{
    cell::RefCell,
    sync::mpsc::{self, Receiver},
};

fn file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

fn uri(name: &str) -> String {
    file_uri(&file(name)).unwrap()
}

fn full(name: &str) -> Value {
    json!({
        "uri":uri(name), "kind":"full", "version":null, "resultId":"opaque",
        "items":[{
            "range":{"start":{"line":1,"character":2},"end":{"line":1,"character":4}},
            "message":"问题", "data":{"fix":["abc",false,1]}
        }]
    })
}

fn capabilities() -> Value {
    json!({"diagnosticProvider":{
        "identifier":"check:local", "workspaceDiagnostics":true, "interFileDependencies":true
    }})
}

fn session(notify: &dyn Fn(Event)) -> (Session<'_>, Receiver<Value>) {
    let (tx, rx) = mpsc::sync_channel(32);
    let mut s = Session::new(tx, notify, Value::Null);
    s.sync = Some(SyncOptions::from_server(&capabilities()).unwrap());
    (s, rx)
}

fn dispatch(s: &mut Session<'_>, rx: &Receiver<Value>, token: u64) -> Value {
    s.work(Op::WorkspaceDiagnostics(token, vec![])).unwrap();
    s.dispatch_workspace(Instant::now() + Duration::from_secs(1))
        .unwrap();
    let packet = rx.try_recv().unwrap();
    assert_eq!(packet["method"], METHOD);
    assert_eq!(packet["params"]["previousResultIds"], json!([]));
    packet
}

fn progress(s: &mut Session<'_>, packet: &Value, items: Value) {
    s.receive(json!({"method":"$/progress","params":{
        "token":packet["params"]["partialResultToken"],"value":{"items":items}
    }}))
    .unwrap();
}

#[test]
fn negotiate_and_debounce_without_sending_unsupported_requests() {
    let events = RefCell::new(Vec::new());
    let notify = |e| events.borrow_mut().push(e);
    let (tx, rx) = mpsc::sync_channel(16);
    let mut s = Session::new(tx, &notify, Value::Null);
    let request =
        |token| Op::WorkspaceDiagnostics(token, vec![(file("库 one.rs"), "前-id".into())]);
    s.work(request(1)).unwrap();
    s.dispatch_workspace(Instant::now() + Duration::from_secs(1))
        .unwrap();
    assert!(rx.try_recv().is_err());
    s.receive(json!({"id":INIT,"result":{"capabilities":capabilities()}}))
        .unwrap();
    assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
    assert!(matches!(
        events.borrow()[0],
        Event::Features {
            pull_diagnostics: true,
            workspace_diagnostics: true,
            inter_file: true,
            ..
        }
    ));
    let before = Instant::now();
    s.work(request(2)).unwrap();
    s.work(Op::Cancel(1)).unwrap();
    s.dispatch_workspace(before).unwrap();
    assert!(rx.try_recv().is_err());
    s.dispatch_workspace(Instant::now() + DELAY).unwrap();
    let request = rx.try_recv().unwrap();
    assert_eq!(request["params"]["identifier"], "check:local");
    assert_eq!(
        request["params"]["previousResultIds"],
        json!([
            {"uri":uri("库 one.rs"),"value":"前-id"}
        ])
    );
    assert!(request["params"]["partialResultToken"].is_string());
    s.receive(json!({"id":request["id"],"result":{"items":[]}}))
        .unwrap();
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(Event::Reply {
            token: 2,
            result: Ok(_)
        })
    ));
    for provider in [
        Value::Null,
        json!(true),
        json!({}),
        json!({"workspaceDiagnostics":false}),
    ] {
        s.sync = Some(SyncOptions::from_server(&json!({"diagnosticProvider":provider})).unwrap());
        s.work(Op::WorkspaceDiagnostics(3, vec![])).unwrap();
        s.dispatch_workspace(Instant::now() + DELAY).unwrap();
        assert!(rx.try_recv().is_err());
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 3,
                result: Err(_)
            })
        ));
    }
}

#[test]
fn combine_partial_and_final_reports_without_leaking_other_progress() {
    let events = RefCell::new(Vec::new());
    let notify = |e| events.borrow_mut().push(e);
    let (mut s, rx) = session(&notify);
    let packet = dispatch(&mut s, &rx, 5);
    for token in [
        json!("cargo check"),
        packet["id"].clone(),
        packet["params"]["partialResultToken"].clone(),
    ] {
        s.receive(json!({"method":"$/progress","params":{
            "token":token,"value":{"kind":"report","percentage":44}
        }}))
        .unwrap();
    }
    s.receive(json!({"method":"$/progress","params":{
        "token":"other","value":{"items":[full("unrelated.rs")]}
    }}))
    .unwrap();
    let a = full("库 a.rs");
    let b = json!({"uri":uri("b.rs"),"kind":"unchanged","resultId":"updated","version":7});
    let c = json!({"uri":uri("c.rs"),"kind":"full","items":[]});
    progress(&mut s, &packet, json!([a]));
    progress(&mut s, &packet, json!([b]));
    assert!(events.borrow().is_empty());
    s.receive(json!({"id":packet["id"],"result":{"items":[c]}}))
        .unwrap();
    let Some(Event::Reply {
        token: 5,
        result: Ok(value),
    }) = events.borrow_mut().pop()
    else {
        panic!("missing merged response");
    };
    assert_eq!(value["items"], json!([a, b, c]));
    let entries = decode(&value).unwrap();
    assert_eq!(entries[0].path, file("库 a.rs"));
    assert_eq!(entries[0].version, None);
    assert_eq!(entries[0].report.items.as_ref(), Some(&a["items"]));
    assert_eq!(entries[1].version, Some(7));
    assert!(entries[1].report.items.is_none());
    assert_eq!(entries[1].report.result_id.as_deref(), Some("updated"));
    assert_eq!(entries[2].report.items, Some(json!([])));
    progress(&mut s, &packet, json!([full("late.rs")]));
    assert!(events.borrow().is_empty());
}

#[test]
fn reject_bad_paths_versions_previous_ids_and_incomplete_reports_atomically() {
    let valid = full("file.rs");
    assert!(decode(&json!({"items":[]})).unwrap().is_empty());
    for (field, bad) in [
        ("uri", json!("https://example.invalid/file.rs")),
        ("uri", json!("file://server/share/file.rs")),
        ("uri", json!("file:///C:/bad%00path.rs")),
        ("version", json!("7")),
        ("version", json!(0.5)),
        ("version", json!(i32::MAX as i64 + 1)),
        ("version", json!(i32::MIN as i64 - 1)),
        ("items", json!([{"message":"no range"}])),
        ("kind", json!("unchanged")),
        ("resultId", json!(false)),
        ("relatedDocuments", json!({})),
    ] {
        let mut item = full("other.rs");
        item[field] = bad;
        assert!(decode(&json!({"items":[valid,item]})).is_err());
    }
    let mut alias = valid.clone();
    alias["uri"] = json!(uri("file.rs").replace("file.rs", "%66ile.rs"));
    for broken in [
        Value::Null,
        json!({}),
        json!({"items":[valid,alias]}),
        json!({"items":[{"kind":"unchanged","uri":uri("x.rs")}]}),
    ] {
        assert!(decode(&broken).is_err());
    }
    let previous = json!({"uri":uri("file.rs"),"value":"result"});
    for bad in [
        json!({}),
        json!({"previousResultIds":[previous,previous]}),
        json!({"previousResultIds":[{"uri":uri("file.rs") }]}),
        json!({"previousResultIds":[{"uri":uri("file.rs"),"value":"x".repeat(diagnostics::MAX_ID + 1)}]}),
    ] {
        assert!(validate_request(&bad).is_err());
    }
}

#[test]
fn cancelling_or_superseding_discards_only_the_matching_batch() {
    let events = RefCell::new(Vec::new());
    let notify = |e| events.borrow_mut().push(e);
    let (mut s, rx) = session(&notify);
    s.work(Op::WorkspaceDiagnostics(1, vec![])).unwrap();
    s.work(Op::Cancel(1)).unwrap();
    s.dispatch_workspace(Instant::now() + DELAY).unwrap();
    assert!(rx.try_recv().is_err());
    let old = dispatch(&mut s, &rx, 2);
    progress(&mut s, &old, json!([full("old.rs")]));
    s.work(Op::Request(
        3,
        diagnostics::METHOD.into(),
        json!({
            "textDocument":{"uri":uri("current.rs")}
        }),
    ))
    .unwrap();
    let doc = rx.try_recv().unwrap();
    s.work(Op::WorkspaceDiagnostics(4, vec![])).unwrap();
    let cancel = rx.try_recv().unwrap();
    assert_eq!(cancel["method"], "$/cancelRequest");
    assert_eq!(cancel["params"]["id"], old["id"]);
    s.dispatch_workspace(Instant::now() + DELAY).unwrap();
    let fresh = rx.try_recv().unwrap();
    progress(&mut s, &old, json!([full("late.rs")]));
    s.receive(json!({"id":old["id"],"result":{"items":[]}}))
        .unwrap();
    s.work(Op::Cancel(4)).unwrap();
    assert_eq!(rx.try_recv().unwrap()["params"]["id"], fresh["id"]);
    s.receive(json!({"id":fresh["id"],"result":{"items":[]}}))
        .unwrap();
    assert!(events.borrow().is_empty());
    s.receive(json!({"id":doc["id"],"result":{"kind":"full","items":[]}}))
        .unwrap();
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(Event::Reply {
            token: 3,
            result: Ok(_)
        })
    ));
}

#[test]
fn server_cancel_retrigger_restarts_with_new_token_and_no_old_results() {
    let events = RefCell::new(Vec::new());
    let notify = |e| events.borrow_mut().push(e);
    let (mut s, rx) = session(&notify);
    let packet = dispatch(&mut s, &rx, 55);
    let cancelled = |p: &Value, retry: bool| {
        json!({"id":p["id"], "error":{
            "code":-32802, "message":"Cancelled","data":{"retriggerRequest":retry}
        }})
    };
    progress(&mut s, &packet, json!([full("discarded.rs")]));
    s.receive(cancelled(&packet, true)).unwrap();
    progress(&mut s, &packet, json!([{}]));
    assert!(events.borrow().is_empty());
    s.retry_due(Instant::now() + Duration::from_secs(1))
        .unwrap();
    let retry = rx.try_recv().unwrap();
    assert_ne!(
        retry["params"]["partialResultToken"],
        packet["params"]["partialResultToken"]
    );
    progress(&mut s, &packet, json!([full("old.rs")]));
    progress(&mut s, &retry, json!([full("new.rs")]));
    s.receive(json!({"id":retry["id"],"result":{"items":[]}}))
        .unwrap();
    assert!(
        matches!(events.borrow_mut().pop(), Some(Event::Reply {token:55,result:Ok(v)})
        if v["items"] == json!([full("new.rs")]))
    );
    let packet = dispatch(&mut s, &rx, 56);
    s.receive(cancelled(&packet, false)).unwrap();
    assert!(s.pending.is_empty());
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(Event::Reply {
            token: 56,
            result: Err(_)
        })
    ));
}

#[test]
fn duplicate_partial_or_final_report_and_aggregate_limits_fail_closed() {
    let events = RefCell::new(Vec::new());
    let notify = |e| events.borrow_mut().push(e);
    let (mut s, rx) = session(&notify);
    for duplicate_in_progress in [true, false] {
        let packet = dispatch(&mut s, &rx, 42);
        progress(&mut s, &packet, json!([full("dup.rs")]));
        if duplicate_in_progress {
            progress(&mut s, &packet, json!([full("dup.rs")]));
            assert_eq!(rx.try_recv().unwrap()["params"]["id"], packet["id"]);
        }
        s.receive(json!({"id":packet["id"],"result":{"items":[full("dup.rs")]}}))
            .unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 42,
                result: Err(_)
            })
        ));
        assert!(events.borrow().is_empty());
        assert!(s.pending.is_empty());
    }
    let mut batch = Batch::default();
    batch.budget.bytes = MAX_BYTES - 1;
    assert!(batch.append(json!({"items":[]})).is_err());
    let mut batch = Batch::default();
    batch.budget.issues = MAX_ISSUES;
    assert!(batch.append(json!({"items":[full("one.rs")]})).is_err());
    let mut batch = Batch::default();
    batch.chunks = MAX_FILES + 1;
    assert!(batch.append(json!({"items":[]})).is_err());
    assert!(decode(&json!({"items":vec![Value::Null;MAX_FILES+1]})).is_err());
}

#[test]
fn old_attempts_cannot_restart_after_an_edit_or_complete_after_timeout() {
    let events = RefCell::new(Vec::new());
    let notify = |e| events.borrow_mut().push(e);
    let (mut s, rx) = session(&notify);
    let packet = dispatch(&mut s, &rx, 9);
    progress(&mut s, &packet, json!([full("old.rs")]));
    s.receive(json!({"id":packet["id"], "error":{
        "code":-32802, "message":"Cancelled","data":{"retriggerRequest":true}
    }}))
    .unwrap();
    s.work(Op::Change(file("old.rs"), 2, "new".into())).unwrap();
    s.retry_due(Instant::now() + Duration::from_secs(1))
        .unwrap();
    assert!(rx.try_recv().is_err());
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(Event::Reply {
            token: 9,
            result: Err(_)
        })
    ));
    let next = dispatch(&mut s, &rx, 10);
    let id = next["id"].as_u64().unwrap();
    s.pending.get_mut(&id).unwrap().started = Instant::now() - Duration::from_secs(31);
    s.expire().unwrap();
    assert_eq!(rx.try_recv().unwrap()["params"]["id"], id);
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(Event::Reply {
            token: 10,
            result: Err(_)
        })
    ));
    progress(&mut s, &next, json!([full("late.rs")]));
    s.receive(json!({"id":id,"result":{"items":[]}})).unwrap();
    assert!(events.borrow().is_empty());
    assert!(s.pending.is_empty());
}
