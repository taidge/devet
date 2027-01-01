//! Document links carry provider-specific data and may be resolved on demand.
//! Preserve target spelling, including relative paths. Target interpretation
//! and permission to open a link belong to the workbench.
use super::{
    list::{Schema, bounded},
    navigation::Range,
};
use serde_json::Value;

pub(super) const METHOD: &str = "textDocument/documentLink";
pub(super) const RESOLVE: &str = "documentLink/resolve";
pub(super) const LIST: Schema = Schema {
    method: METHOD,
    check: item,
};

const MAX_TARGET: usize = 16 * 1024;
const MAX_TOOLTIP: usize = 4096;

fn details(value: &Value) -> Result<(), String> {
    if !value["target"].is_null() {
        let target = value["target"]
            .as_str()
            .ok_or("Expected a document link target string")?;
        if target.is_empty()
            || target.len() > MAX_TARGET
            || target.trim() != target
            || target
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err("Invalid document link target".into());
        }
    }
    if !value["tooltip"].is_null() {
        let text = value["tooltip"]
            .as_str()
            .ok_or("Expected a document link tooltip string")?;
        if text.len() > MAX_TOOLTIP
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err("Invalid document link tooltip".into());
        }
    }
    Ok(())
}

fn item(value: &Value) -> Result<Range, String> {
    let range = Range::parse(&value["range"])
        .filter(|r| r.start < r.end)
        .ok_or("Expected a nonempty document link range")?;
    details(value)?;
    Ok(range)
}

/// Skip malformed items independently without discarding valid siblings.
/// Missing or null targets indicate unresolved links.
pub fn decode(value: &Value) -> Result<Vec<Value>, String> {
    LIST.decode(value)
}

/// Merge a partial reply without relocating the link or overwriting its
/// opaque data. Actual document boundaries require the caller's snapshot.
pub fn resolved(original: &Value, result: &Value) -> Result<Value, String> {
    bounded(original)?;
    let range = item(original)?;
    bounded(result)?;
    if let Some(updated) = result.get("range")
        && Range::parse(updated) != Some(range)
    {
        return Err("Resolved document link range changed".into());
    }
    details(result)?;
    let mut merged = original.clone();
    for key in ["target", "tooltip"] {
        if !result[key].is_null() {
            merged[key] = result[key].clone();
        }
    }
    if merged["target"].is_null() {
        return Err("Resolved document link has no target".into());
    }
    bounded(&merged)?;
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::{
        Event, INIT, Op, Session, SyncOptions, file_uri, lens,
        list::{MAX_ITEM_BYTES, MAX_ITEMS, MAX_TOTAL_BYTES},
    };
    use serde_json::json;
    use std::{
        cell::RefCell,
        path::Path,
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn link() -> Value {
        json!({
            "range":{"start":{"line":3,"character":2},"end":{"line":3,"character":12}},
            "tooltip":"Open documentation",
            "data":{"version":9,"id":[42,null,"📄"]},"extension":"preserve"
        })
    }

    #[test]
    fn unresolved_and_relative_targets_preserve_order_and_original_data() {
        let pending = link();
        let mut relative = link();
        relative["target"] = json!("../文档/quick start.md#L18");
        let mut multiline = link();
        multiline["range"]["end"] = json!({"line":4,"character":0});
        multiline["target"] = Value::Null;
        let list = json!([pending, {}, relative, null, multiline]);
        let good = decode(&list).unwrap();
        assert_eq!(good, [pending, relative, multiline]);
        assert_eq!(LIST.bounded_list(list).unwrap(), Value::Array(good));
        assert!(decode(&Value::Null).unwrap().is_empty());
        assert!(decode(&json!({"links":[]})).is_err());
    }

    #[test]
    fn resolve_merges_only_details_and_checks_the_entire_range() {
        let original = link();
        let update = json!({"target":"./src/lib.rs","extension":false,"data":1});
        let mut expected = link();
        expected["target"] = update["target"].clone();
        assert_eq!(resolved(&original, &update).unwrap(), expected);
        expected["tooltip"] = json!("打开\n源码");
        assert_eq!(resolved(&original, &expected).unwrap(), expected);
        for end in ["start", "end"] {
            let mut moved = expected.clone();
            moved["range"][end]["character"] = json!(7);
            assert!(resolved(&original, &moved).is_err());
        }
        for bad in [
            Value::Null,
            json!({}),
            json!({"target":null}),
            json!({"target":"a","range":null}),
        ] {
            assert!(resolved(&original, &bad).is_err());
        }
    }

    #[test]
    fn reject_invalid_coordinates_and_strings_without_dropping_other_links() {
        for (key, value) in [
            (
                "range",
                json!({"start":{"line":3,"character":4},"end":{"line":3,"character":4}}),
            ),
            (
                "range",
                json!({"start":{"line":3,"character":4},"end":{"line":2,"character":6}}),
            ),
            (
                "range",
                json!({"start":{"line":0,"character":-1},"end":{"line":2,"character":2}}),
            ),
            (
                "range",
                json!({"start":{"line":0,"character":0},"end":{"line":2147483648u64,"character":2}}),
            ),
            ("target", json!(123)),
            ("target", json!("")),
            ("target", json!(" \nfoo")),
            ("target", json!("foo\0.md")),
            ("target", json!("x".repeat(MAX_TARGET + 1))),
            ("tooltip", json!({"kind":"markdown","value":"invalid"})),
            ("tooltip", json!("x".repeat(MAX_TOOLTIP + 1))),
        ] {
            let mut bad = link();
            bad["target"] = json!("a");
            bad[key] = value;
            assert!(LIST.validate_request(RESOLVE, &bad).is_err());
            assert_eq!(decode(&json!([bad, link()])).unwrap(), [link()]);
            assert!(resolved(&link(), &bad).is_err());
        }
    }

    #[test]
    fn limits_apply_to_complete_items_and_after_merge() {
        let mut huge = link();
        huge["data"] = json!("a".repeat(MAX_ITEM_BYTES));
        let mut large = link();
        large["data"] = json!("b".repeat(60_000));
        let mut many = vec![huge];
        many.extend(vec![large.clone(); 50]);
        let list = LIST.bounded_list(Value::Array(many)).unwrap();
        assert!(serde_json::to_vec(&list).unwrap().len() <= MAX_TOTAL_BYTES);
        let items = decode(&list).unwrap();
        assert!(items.len() > 1 && items.len() < 50);
        assert!(items.iter().all(|l| l == &large));
        assert_eq!(
            decode(&Value::Array(vec![link(); MAX_ITEMS + 1]))
                .unwrap()
                .len(),
            MAX_ITEMS
        );
        let update = json!({"target":"x".repeat(10_000)});
        assert!(resolved(&link(), &update).is_ok());
        assert!(resolved(&large, &update).is_err());
    }

    #[test]
    fn list_and_resolve_are_negotiated_separately_and_keep_the_original_token() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |e| events.borrow_mut().push(e);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.initialize(false).unwrap();
        let init = rx.try_recv().unwrap();
        let cap = &init["params"]["capabilities"]["textDocument"]["documentLink"];
        assert_eq!(cap["dynamicRegistration"], false);
        assert_eq!(cap["tooltipSupport"], true);
        s.receive(json!({"id":INIT,"result":{"capabilities":{"documentLinkProvider":{"resolveProvider":true}}}})).unwrap();
        assert!(matches!(
            events.borrow()[0],
            Event::Features {
                links: true,
                link_resolve: true,
                ..
            }
        ));
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        events.borrow_mut().clear();
        for token in [1, 2] {
            s.work(Op::Request(token, RESOLVE.into(), link())).unwrap();
            let packet = rx.try_recv().unwrap();
            assert_eq!(packet["method"], RESOLVE);
            assert_eq!(packet["params"], link());
            if token == 1 {
                s.work(Op::Cancel(token)).unwrap();
                assert_eq!(rx.try_recv().unwrap()["params"]["id"], packet["id"]);
            }
            s.receive(json!({"id":packet["id"],"result":{"target":"relative.md"}}))
                .unwrap();
        }
        assert!(
            matches!(events.borrow_mut().pop(),Some(Event::Reply{token:2,result:Ok(result)}) if result["target"]=="relative.md")
        );
        assert!(events.borrow().is_empty());
        for provider in [json!(true), json!({}), json!({"resolveProvider":false})] {
            let caps = SyncOptions::from_server(&json!({"documentLinkProvider":provider})).unwrap();
            assert!(caps.unsupported(METHOD).is_none());
            assert!(caps.unsupported(RESOLVE).is_some());
        }
        let absent = SyncOptions::from_server(&json!({})).unwrap();
        assert!(absent.unsupported(METHOD).is_some());
        assert!(absent.unsupported(RESOLVE).is_some());
    }

    #[test]
    fn debounce_isolated_from_lenses_and_other_documents_including_before_initialize() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |e| events.borrow_mut().push(e);
        let mut s = Session::new(tx, &notify, Value::Null);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let file = dir.join("文档.md");
        let other = dir.join("related.md");
        let request = |token| Op::DocumentList(token, file.clone(), METHOD, None);
        s.work(request(1)).unwrap();
        s.work(Op::DocumentList(2, file.clone(), lens::METHOD, None))
            .unwrap();
        s.work(request(3)).unwrap();
        assert_eq!(s.queue.len(), 2);
        s.work(Op::Cancel(3)).unwrap();
        s.receive(json!({"id":INIT,"result":{"capabilities":{
            "documentLinkProvider":{},"codeLensProvider":{}
        }}}))
        .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        events.borrow_mut().clear();
        assert_eq!(s.documents.len(), 1);
        let before = Instant::now();
        s.work(request(4)).unwrap();
        s.work(request(5)).unwrap();
        s.work(Op::DocumentList(6, other.clone(), METHOD, None))
            .unwrap();
        assert_eq!(s.documents.len(), 3);
        assert!(s.documents[&(METHOD, file.clone())].due >= before + Duration::from_millis(160));
        s.work(Op::Cancel(2)).unwrap();
        s.dispatch_documents(before).unwrap();
        assert!(rx.try_recv().is_err());
        s.dispatch_documents(Instant::now() + Duration::from_secs(1))
            .unwrap();
        let packets: Vec<_> = rx.try_iter().collect();
        assert_eq!(packets.len(), 2);
        assert!(packets.iter().all(|p| p["method"] == METHOD));
        let find = |path: &Path| {
            let uri = file_uri(path).unwrap();
            packets
                .iter()
                .find(|p| p["params"]["textDocument"]["uri"] == uri)
                .unwrap()["id"]
                .clone()
        };
        let stale = find(&file);
        let live = find(&other);
        s.work(Op::Change(file.clone(), 2, "new".into())).unwrap();
        let cancel = rx.try_recv().unwrap();
        assert_eq!(cancel["method"], "$/cancelRequest");
        assert_eq!(cancel["params"]["id"], stale);
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 5,
                result: Err(_)
            })
        ));
        s.receive(json!({"id":stale,"result":[link()]})).unwrap();
        s.receive(json!({"id":live,"result":[null,link()]}))
            .unwrap();
        assert!(
            matches!(events.borrow_mut().pop(),Some(Event::Reply{token:6,result:Ok(items)}) if items==json!([link()]))
        );
        s.work(request(7)).unwrap();
        s.work(Op::Close(file.clone())).unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 7,
                result: Err(_)
            })
        ));
        s.dispatch_documents(Instant::now() + Duration::from_secs(1))
            .unwrap();
        assert!(rx.try_recv().is_err());
        assert!(events.borrow().is_empty());
    }
}
