use super::*;
use crate::lsp::{INIT, Op};

fn initialized(notify: &dyn Fn(Event)) -> (Session<'_>, Receiver<Value>, Receiver<Input>) {
    let (wire, packets) = mpsc::sync_channel(16);
    let (channel, inputs) = Channel::new();
    let mut session = Session::connected(wire, notify, Value::Null, channel);
    session
        .receive(json!({
            "id":INIT, "result":{"capabilities":{"textDocumentSync":1}}
        }))
        .unwrap();
    assert_eq!(packets.try_recv().unwrap()["method"], "initialized");
    (session, packets, inputs)
}

fn request(id: Value) -> Value {
    json!({"jsonrpc":"2.0", "id": id, "method":"workspace/applyEdit",
        "params":{"edit":{"changes":{}}}})
}

fn cancel(id: Value) -> Value {
    json!({"jsonrpc":"2.0", "method":"$/cancelRequest", "params":{"id":id}})
}

fn rejected(packet: Value, id: Value) {
    assert_eq!(packet["id"], id);
    assert_eq!(packet["result"]["applied"], false);
    assert!(
        !packet["result"]["failureReason"]
            .as_str()
            .unwrap()
            .is_empty()
    );
}

fn offer(events: &Receiver<Event>) -> ApplyReply {
    let Event::ApplyEdit { reply, .. } = events.try_recv().unwrap() else {
        panic!("expected workspace edit")
    };
    reply
}

fn deliver(session: &mut Session<'_>, inputs: &Receiver<Input>) {
    match inputs.try_recv().unwrap() {
        Input::ApplyResult(result) => session.apply_result(result).unwrap(),
        Input::Work(op) => session.work(op).unwrap(),
        _ => panic!("unexpected dispatcher input"),
    }
}

#[test]
fn review_keeps_dispatching_and_did_change_precedes_the_single_success_response() {
    let (events, received) = mpsc::channel();
    let notify = |e| events.send(e).unwrap();
    let (mut s, packets, inputs) = initialized(&notify);
    assert!(matches!(received.try_recv(), Ok(Event::Ready)));
    let edit = json!({"documentChanges":[{"kind":"create","uri":"file:///src/new.rs"}]});
    s.receive(json!({"method":"workspace/applyEdit","id":"1",
        "params":{"label":"Add 文档","edit":edit}}))
        .unwrap();
    let Event::ApplyEdit {
        label,
        edit: offered,
        reply,
    } = received.try_recv().unwrap()
    else {
        panic!("missing edit")
    };
    assert_eq!(label.as_deref(), Some("Add 文档"));
    assert_eq!(offered, edit);
    assert!(reply.is_pending());
    assert!(packets.try_recv().is_err());
    s.receive(json!({"id":-2,"method":"workspace/workspaceFolders"}))
        .unwrap();
    assert_eq!(packets.try_recv().unwrap()["id"], -2);
    s.receive(request(json!(1))).unwrap();
    rejected(packets.try_recv().unwrap(), json!(1));
    s.receive(cancel(json!(1))).unwrap();
    assert!(reply.try_claim());
    assert!(!reply.is_pending() && !reply.try_claim());
    s.receive(cancel(json!("1"))).unwrap();
    assert!(received.try_recv().is_err() && packets.try_recv().is_err());

    let channel = s.replies.clone();
    std::thread::spawn(move || {
        let path = std::env::current_dir().unwrap().join("new.rs");
        channel
            .send(Input::Work(Op::Change(path, 3, "new".into())))
            .unwrap();
        reply.finish(Ok(()));
    })
    .join()
    .unwrap();
    // A decision waiting in the input queue has not yet released the slot.
    s.receive(request(json!(3))).unwrap();
    rejected(packets.try_recv().unwrap(), json!(3));
    deliver(&mut s, &inputs);
    assert_eq!(
        packets.try_recv().unwrap()["method"],
        "textDocument/didChange"
    );
    deliver(&mut s, &inputs);
    assert_eq!(
        packets.try_recv().unwrap(),
        json!({
            "jsonrpc":"2.0", "id":"1", "result":{"applied":true}
        })
    );
    assert!(inputs.try_recv().is_err() && packets.try_recv().is_err());
    s.receive(request(json!(-3))).unwrap();
    offer(&received).finish(Err("Declined".into()));
    deliver(&mut s, &inputs);
    assert_eq!(
        packets.try_recv().unwrap(),
        json!({
            "jsonrpc":"2.0", "id":-3, "result":{"applied":false,"failureReason":"Declined"}
        })
    );
}

#[test]
fn cancellation_invalidates_only_the_matching_offer_even_if_an_id_is_reused() {
    let (events, received) = mpsc::channel();
    let notify = |e| events.send(e).unwrap();
    let (mut s, packets, inputs) = initialized(&notify);
    assert!(matches!(received.try_recv(), Ok(Event::Ready)));
    s.receive(request(json!(0))).unwrap();
    let stale = offer(&received);
    s.receive(cancel(json!("0"))).unwrap();
    assert!(stale.is_pending());
    s.receive(cancel(json!(0))).unwrap();
    assert!(matches!(received.try_recv(), Ok(Event::ApplyCancelled)));
    rejected(packets.try_recv().unwrap(), json!(0));
    s.receive(cancel(json!(0))).unwrap();
    s.receive(request(json!(0))).unwrap();
    let current = offer(&received);
    assert!(!stale.is_pending() && !stale.try_claim());
    stale.finish(Err("late".into()));
    assert!(current.is_pending());
    assert!(inputs.try_recv().is_err() && packets.try_recv().is_err());
    drop(current);
    s.receive(cancel(json!(0))).unwrap();
    deliver(&mut s, &inputs);
    rejected(packets.try_recv().unwrap(), json!(0));
    assert!(received.try_recv().is_err() && inputs.try_recv().is_err());
}

#[test]
fn simultaneous_claim_and_cancel_have_one_winner_and_one_response() {
    let (events, received) = mpsc::channel();
    let notify = |e| events.send(e).unwrap();
    let (mut s, packets, inputs) = initialized(&notify);
    assert!(matches!(received.try_recv(), Ok(Event::Ready)));
    s.receive(request(json!("race"))).unwrap();
    let reply = offer(&received);
    let start = Arc::new(std::sync::Barrier::new(2));
    let worker = start.clone();
    let claim = std::thread::spawn(move || {
        worker.wait();
        let won = reply.try_claim();
        if won {
            reply.finish(Ok(()));
        }
        won
    });
    start.wait();
    s.receive(cancel(json!("race"))).unwrap();
    if claim.join().unwrap() {
        deliver(&mut s, &inputs);
        let packet = packets.try_recv().unwrap();
        assert_eq!(packet["id"], "race");
        assert_eq!(packet["result"]["applied"], true);
    } else {
        assert!(matches!(received.try_recv(), Ok(Event::ApplyCancelled)));
        rejected(packets.try_recv().unwrap(), json!("race"));
    }
    assert!(inputs.try_recv().is_err() && packets.try_recv().is_err());
    assert!(received.try_recv().is_err() && s.applying.is_none());
}

#[test]
fn dropping_a_claimed_ticket_without_finishing_rejects_it_and_frees_the_slot() {
    let (events, received) = mpsc::channel();
    let notify = |e| events.send(e).unwrap();
    let (mut s, packets, inputs) = initialized(&notify);
    assert!(matches!(received.try_recv(), Ok(Event::Ready)));
    for id in [json!("request/one"), json!(8)] {
        s.receive(request(id.clone())).unwrap();
        let reply = offer(&received);
        assert!(reply.try_claim());
        drop(reply);
        deliver(&mut s, &inputs);
        rejected(packets.try_recv().unwrap(), id);
        assert!(inputs.try_recv().is_err() && packets.try_recv().is_err());
    }
}

#[test]
fn stop_transport_failure_and_session_drop_retire_unclaimed_tickets() {
    for signal in [Some(Input::Stop), Some(Input::Failed("EOF".into())), None] {
        let (events, received) = mpsc::channel();
        let notify = |e| events.send(e).unwrap();
        let (mut s, packets, inputs) = initialized(&notify);
        assert!(matches!(received.try_recv(), Ok(Event::Ready)));
        s.receive(request(json!(7))).unwrap();
        let reply = offer(&received);
        if let Some(signal) = signal {
            s.replies.send(signal).unwrap();
            // The dispatcher hasn't consumed the shutdown message yet.
            assert!(!reply.is_pending() && !reply.try_claim());
            assert!(matches!(
                inputs.try_recv(),
                Ok(Input::Failed(_) | Input::Stop)
            ));
        }
        drop(s);
        assert!(!reply.is_pending() && !reply.try_claim());
        drop(reply);
        assert!(inputs.try_recv().is_err() && packets.try_recv().is_err());
    }
}

#[test]
fn uninitialized_malformed_or_notification_edits_never_reach_the_editor() {
    let (wire, packets) = mpsc::sync_channel(8);
    let (events, received) = mpsc::channel();
    let notify = |e| events.send(e).unwrap();
    let mut s = Session::new(wire, &notify, Value::Null);
    s.receive(request(json!(4))).unwrap();
    rejected(packets.try_recv().unwrap(), json!(4));
    s.receive(json!({"id":INIT,"result":{"capabilities":{}}}))
        .unwrap();
    assert_eq!(packets.try_recv().unwrap()["method"], "initialized");
    assert!(matches!(received.try_recv(), Ok(Event::Ready)));
    s.receive(json!({"method":"workspace/applyEdit","params":{"edit":{}}}))
        .unwrap();
    assert!(packets.try_recv().is_err());
    for params in [
        Value::Null,
        json!({}),
        json!({"edit":[]}),
        json!({"edit":{},"label":42}),
    ] {
        s.receive(json!({"method":"workspace/applyEdit","id":5,"params":params}))
            .unwrap();
        rejected(packets.try_recv().unwrap(), json!(5));
    }
    s.receive(request(json!(false))).unwrap();
    assert_eq!(packets.try_recv().unwrap()["error"]["code"], -32600);
    assert!(received.try_recv().is_err());
}

#[test]
fn success_requires_a_claim() {
    let (events, received) = mpsc::channel();
    let notify = |e| events.send(e).unwrap();
    let (mut s, packets, inputs) = initialized(&notify);
    assert!(matches!(received.try_recv(), Ok(Event::Ready)));
    s.receive(request(json!("unclaimed"))).unwrap();
    offer(&received).finish(Ok(()));
    deliver(&mut s, &inputs);
    rejected(packets.try_recv().unwrap(), json!("unclaimed"));
}
