//! SemanticTokensDelta edits address the flattened stream of u32 values.
use super::*;

struct Edit<'a> {
    start: usize,
    end: usize,
    data: &'a [Value],
}

fn offset(number: &Value) -> Option<usize> {
    Some(u32::try_from(number.as_u64()?).ok()? as usize)
}

/// Every offset refers to the original stream. Check all source ranges and
/// the final allocation first, then write once, even for thousands of edits
/// in the middle of individual tokens.
pub(super) fn apply(base: &Arc<Vec<[u32; 5]>>, edits: &[Value]) -> Option<Arc<Vec<[u32; 5]>>> {
    if base.len() > MAX_TOKENS || edits.len() > MAX_TOKENS {
        return None;
    }
    if edits.is_empty() {
        return Some(Arc::clone(base));
    }
    let old = base.as_flattened();
    let mut changes = Vec::with_capacity(edits.len());
    let mut kept = old.len();
    let mut inserted = 0usize;
    for edit in edits {
        let start = offset(&edit["start"])?;
        let delete = offset(&edit["deleteCount"])?;
        let end = start.checked_add(delete)?;
        if end > old.len() {
            return None;
        }
        let data = match edit.get("data") {
            Some(data) => data.as_array()?.as_slice(),
            None => &[],
        };
        kept = kept.checked_sub(delete)?;
        inserted = inserted.checked_add(data.len())?;
        changes.push(Edit { start, end, data });
    }
    let len = kept.checked_add(inserted)?;
    if len > MAX_TOKENS * 5 || !len.is_multiple_of(5) {
        return None;
    }
    changes.sort_unstable_by_key(|edit| edit.start);
    if changes
        .windows(2)
        .any(|pair| pair[0].end > pair[1].start || pair[0].start == pair[1].start)
    {
        // With identical starts even two insertions lack an unambiguous
        // order. Let the client ask for a complete snapshot instead.
        return None;
    }

    let mut rows = vec![[0; 5]; len / 5];
    let out = rows.as_flattened_mut();
    let mut read = 0;
    let mut written = 0;
    for edit in changes {
        let unchanged = &old[read..edit.start];
        out[written..written + unchanged.len()].copy_from_slice(unchanged);
        written += unchanged.len();
        for number in edit.data {
            out[written] = u32::try_from(number.as_u64()?).ok()?;
            written += 1;
        }
        read = edit.end;
    }
    out[written..].copy_from_slice(&old[read..]);
    Some(Arc::new(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn base() -> SemanticSnapshot {
        snapshot(
            &json!({"resultId":"rev-1","data":[0,0,2,0,0, 1,1,4,1,1]}),
            None,
            true,
        )
        .unwrap()
    }

    #[test]
    fn edits_use_original_integer_offsets_even_inside_tokens() {
        let old = base();
        let response = snapshot(
            &json!({"resultId":"rev-2","edits":[
                {"start":8,"deleteCount":2,"data":[0,0]},
                {"start":2,"deleteCount":3,"data":[1,1]},
                {"start":5,"deleteCount":1,"data":[1,2]}
            ]}),
            Some(&old),
            true,
        )
        .unwrap();
        assert_eq!(response.data.as_slice(), [[0, 0, 1, 1, 1], [2, 1, 4, 0, 0]]);
        assert_eq!(old.data[0], [0, 0, 2, 0, 0]);
        assert_eq!(response.result_id.as_deref(), Some("rev-2"));
        let same = snapshot(&json!({"edits":[]}), Some(&old), true).unwrap();
        assert!(Arc::ptr_eq(&old.data, &same.data));
        assert!(same.result_id.is_none());
        let cleared = snapshot(
            &json!({"edits":[{"start":0,"deleteCount":10}]}),
            Some(&old),
            true,
        )
        .unwrap();
        assert!(cleared.data.is_empty());
        let insert = snapshot(
            &json!({"edits":[{"start":0,"deleteCount":0,"data":[0,0,1,0,0]}]}),
            Some(&cleared),
            true,
        )
        .unwrap();
        assert_eq!(insert.data.as_slice(), [[0, 0, 1, 0, 0]]);
    }

    #[test]
    fn malformed_missing_or_ambiguous_edits_never_produce_a_baseline() {
        let old = base();
        for bad in [
            json!({"data":[],"edits":[]}),
            json!({"edits":null}),
            json!({"edits":[{"start":2}]}),
            json!({"edits":[{"start":0,"deleteCount":1}]}),
            json!({"edits":[{"start":11,"deleteCount":0}]}),
            json!({"edits":[{"start":9,"deleteCount":5}]}),
            json!({"edits":[{"start":3,"deleteCount":4294967295u32}]}),
            json!({"edits":[{"start":5,"deleteCount":0,"data":null}]}),
            json!({"edits":[{"start":5,"deleteCount":1,"data":[-1]}]}),
            json!({"edits":[{"start":5,"deleteCount":1,"data":[4294967296u64]}]}),
            json!({"edits":[{"start":0,"deleteCount":5},{"start":4,"deleteCount":5}]}),
            json!({"edits":[{"start":4,"deleteCount":0},{"start":4,"deleteCount":0}]}),
            json!({"resultId":123,"data":[]}),
        ] {
            assert!(snapshot(&bad, Some(&old), true).is_none(), "{bad:?}");
        }
        assert!(snapshot(&json!({"edits":[]}), None, true).is_none());
        assert!(snapshot(&json!({"edits":[]}), Some(&old), false).is_none());
        let max = Arc::new(vec![[0; 5]; MAX_TOKENS]);
        assert!(
            apply(
                &max,
                &[json!({"start":0,"deleteCount":0,"data":[0,0,1,0,0]})]
            )
            .is_none()
        );
        let long = json!({"resultId":"x".repeat(MAX_RESULT_ID + 1),"data":[0,0,1,0,0]});
        assert!(snapshot(&long, None, true).unwrap().result_id.is_none());
    }

    #[test]
    fn dispatcher_negotiates_delta_keeps_diagnostics_independent_and_drops_late_replies() {
        let (tx, rx) = mpsc::sync_channel(20);
        let events = RefCell::new(Vec::new());
        let notify = |ev| events.borrow_mut().push(ev);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.receive(json!({"id":INIT, "result":{"capabilities":{
            "semanticTokensProvider":{"full":{"delta":true},
                "legend":{"tokenTypes":["function","class"],"tokenModifiers":["readonly"]}},
            "diagnosticProvider":{"identifier":"lint"}
        }}}))
        .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("incremental.rs");
        let due = Instant::now() + Duration::from_secs(5);
        s.work(Op::Semantic(1, path.clone())).unwrap();
        s.work(Op::SemanticDelta(2, path.clone(), base())).unwrap();
        s.work(Op::DocumentList(
            3,
            path.clone(),
            diagnostics::METHOD,
            Some("report-1".into()),
        ))
        .unwrap();
        s.dispatch_documents(due).unwrap();
        let delta = rx.try_recv().unwrap();
        let diagnostic = rx.try_recv().unwrap();
        assert_eq!(delta["method"], DELTA);
        assert_eq!(delta["params"]["previousResultId"], "rev-1");
        assert_eq!(diagnostic["method"], diagnostics::METHOD);
        assert_eq!(diagnostic["params"]["previousResultId"], "report-1");
        assert_eq!(diagnostic["params"]["identifier"], "lint");
        assert!(rx.try_recv().is_err());
        s.receive(
            json!({"id":delta["id"], "result":{"resultId":"rev-2","edits":[
                {"start":2,"deleteCount":1,"data":[1]}
            ]}}),
        )
        .unwrap();
        let next = match events.borrow_mut().pop().unwrap() {
            Event::SemanticTokens {
                token: 2,
                data: Some(s),
            } => s,
            ev => panic!("expected a semantic token reply, got {ev:?}"),
        };
        assert_eq!(next.data[0], [0, 0, 1, 0, 0]);
        s.work(Op::SemanticDelta(4, path.clone(), next.clone()))
            .unwrap();
        s.dispatch_documents(due).unwrap();
        let stale = rx.try_recv().unwrap();
        assert_eq!(stale["params"]["previousResultId"], "rev-2");
        s.work(Op::Cancel(4)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], stale["id"]);
        s.receive(json!({"id":stale["id"],"result":{"resultId":"late","edits":[]}}))
            .unwrap();
        assert!(
            !events
                .borrow()
                .iter()
                .any(|e| matches!(e, Event::SemanticTokens { token: 4, .. }))
        );
        s.work(Op::SemanticDelta(5, path.clone(), next.clone()))
            .unwrap();
        s.dispatch_documents(due).unwrap();
        let rejected = rx.try_recv().unwrap();
        s.receive(json!({"id":rejected["id"], "error":{"code":-32601,"message":"unsupported"}}))
            .unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::SemanticTokens {
                token: 5,
                data: None
            })
        ));
        s.work(Op::SemanticDelta(6, path, next)).unwrap();
        s.dispatch_documents(due).unwrap();
        let accepted = rx.try_recv().unwrap();
        s.receive(json!({"id":accepted["id"], "result":{"resultId":"fresh","data":[1,0,1,0,0]}}))
            .unwrap();
        assert!(
            matches!(events.borrow_mut().pop(), Some(Event::SemanticTokens { token: 6, data: Some(v) })
            if v.data.as_slice() == [[1,0,1,0,0]] && v.result_id.as_deref()==Some("fresh"))
        );
    }

    #[test]
    fn full_only_server_never_receives_or_reuses_previous_result_id() {
        let (tx, rx) = mpsc::sync_channel(8);
        let events = RefCell::new(Vec::new());
        let notify = |ev| events.borrow_mut().push(ev);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.receive(
            json!({"id":INIT,"result":{"capabilities":{"semanticTokensProvider":{
                "full":true, "legend":{"tokenTypes":["class"],"tokenModifiers":[]}
            }}}}),
        )
        .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("legacy.rs");
        s.work(Op::SemanticDelta(7, path, base())).unwrap();
        s.dispatch_documents(Instant::now() + Duration::from_secs(2))
            .unwrap();
        let packet = rx.try_recv().unwrap();
        assert_eq!(packet["method"], METHOD);
        assert!(packet["params"].get("previousResultId").is_none());
        s.receive(json!({"id":packet["id"],"result":{"resultId":"unused","data":[]}}))
            .unwrap();
        assert!(
            matches!(events.borrow_mut().pop(), Some(Event::SemanticTokens { data: Some(v), .. })
            if v.result_id.is_none() && v.data.is_empty())
        );
    }
}
