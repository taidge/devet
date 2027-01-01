//! Document code lenses. Provider data is opaque and must survive a round trip.
//! Commands remain inert until the workbench recognizes a local operation and
//! checks its arguments against the requesting document.
use super::{
    list::{Schema, bounded},
    navigation,
};
use serde_json::Value;

pub(super) const METHOD: &str = "textDocument/codeLens";
pub(super) const RESOLVE: &str = "codeLens/resolve";

pub(super) const LIST: Schema = Schema {
    method: METHOD,
    check: item,
};

fn command(value: &Value) -> Result<(), String> {
    let title = value["title"].as_str().ok_or("Missing code lens title")?;
    let id = value["command"]
        .as_str()
        .ok_or("Missing code lens command")?;
    // Providers use an empty command ID for a non-clickable count.
    if title.len() > 1024
        || title.trim().is_empty()
        || title.chars().any(char::is_control)
        || id.len() > 256
        || id.trim() != id
        || id.chars().any(char::is_control)
    {
        return Err("Invalid code lens command or title".into());
    }
    if let Some(arguments) = value.get("arguments")
        && arguments.as_array().is_none_or(|args| args.len() > 64)
    {
        return Err("Invalid code lens arguments".into());
    }
    Ok(())
}

fn item(value: &Value) -> Result<navigation::Range, String> {
    let range = navigation::Range::parse(&value["range"])
        .filter(|r| r.start.0 == r.end.0)
        .ok_or("Invalid code lens range")?;
    if !value["command"].is_null() {
        command(&value["command"])?;
    }
    Ok(range)
}

/// Preserve provider order, including multiple commands at one position.
/// An invalid item does not hide unrelated lenses on the same page.
pub fn decode(value: &Value) -> Result<Vec<Value>, String> {
    LIST.decode(value)
}

/// Providers may respond with a command alone. If present, the range must
/// match both UTF-16 endpoints. Only the command is resolvable.
pub fn resolved(original: &Value, result: &Value) -> Result<Value, String> {
    bounded(original)?;
    let range = item(original)?;
    bounded(result)?;
    if let Some(updated) = result.get("range")
        && navigation::Range::parse(updated) != Some(range)
    {
        return Err("Resolved code lens range changed".into());
    }
    command(&result["command"])?;
    let mut merged = original.clone();
    merged["command"] = result["command"].clone();
    bounded(&merged)?;
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::list::{MAX_ITEM_BYTES, MAX_ITEMS, MAX_TOTAL_BYTES};
    use crate::lsp::{
        Event, INIT, OUTLINE, Op, Session, SyncOptions, configuration, file_uri, semantic,
    };
    use serde_json::json;
    use std::{
        cell::RefCell,
        path::Path,
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn raw() -> Value {
        json!({
            "range":{"start":{"line":2,"character":3},"end":{"line":2,"character":9}},
            "data":{"version":7,"private":[true,42,null,"🙂"]},
            "extension":"opaque"
        })
    }

    fn count() -> Value {
        json!({"title":"0 references","command":""})
    }

    #[test]
    fn incomplete_and_actionable_lenses_keep_provider_order_and_opaque_data() {
        let first = raw();
        let mut second = raw();
        second["command"] = count();
        let mut third = raw();
        third["command"] = json!({"title":"▶ Run Test","command":"rust-analyzer.runSingle",
            "arguments":[{"kind":"cargo","args":{"cargoArgs":["test"]}}]});
        let mut point = raw();
        point["range"]["end"]["character"] = json!(3);
        let items = json!([first, null, second, {}, third, point]);
        let good = decode(&items).unwrap();
        assert_eq!(good, [first, second, third, point]);
        assert_eq!(LIST.bounded_list(items).unwrap(), Value::Array(good));
        assert!(decode(&Value::Null).unwrap().is_empty());
        assert!(decode(&json!({"result":[]})).is_err());
    }

    #[test]
    fn invalid_ranges_and_commands_cannot_be_resolved_or_cached() {
        for (field, value) in [
            (
                "range",
                json!({"start":{"line":2,"character":3},"end":{"line":3,"character":1}}),
            ),
            (
                "range",
                json!({"start":{"line":2,"character":3},"end":{"line":2,"character":2}}),
            ),
            (
                "range",
                json!({"start":{"line":2,"character":-1},"end":{"line":2,"character":2}}),
            ),
            (
                "range",
                json!({"start":{"line":2,"character":0},"end":{"line":2,"character":2147483648u64}}),
            ),
            ("command", json!({"title":"missing id"})),
            ("command", json!({"title":"   ","command":""})),
            ("command", json!({"title":"two\nlines","command":"a"})),
            ("command", json!({"title":"count","command":3})),
            (
                "command",
                json!({"title":"count","command":"a","arguments":{}}),
            ),
            (
                "command",
                json!({"title":"count","command":"a","arguments":vec![1;65]}),
            ),
        ] {
            let mut item = raw();
            item[field] = value;
            assert!(LIST.validate_request(RESOLVE, &item).is_err());
            assert!(decode(&json!([item])).unwrap().is_empty());
            assert!(resolved(&raw(), &item).is_err());
        }
    }

    #[test]
    fn resolve_merges_only_the_command_and_requires_both_range_endpoints() {
        let original = raw();
        let reply = json!({"command":count(),"data":{"version":10},"extension":"other"});
        let mut expected = raw();
        expected["command"] = count();
        assert_eq!(resolved(&original, &reply).unwrap(), expected);
        assert_eq!(resolved(&original, &expected).unwrap(), expected);
        for key in ["start", "end"] {
            let mut shifted = expected.clone();
            shifted["range"][key]["character"] = json!(6);
            assert!(resolved(&original, &shifted).is_err());
        }
        assert!(resolved(&original, &Value::Null).is_err());
        assert!(resolved(&original, &json!({"command":null})).is_err());
        assert!(resolved(&original, &json!({"range":null,"command":count()})).is_err());
    }

    #[test]
    fn cache_limits_skip_whole_oversized_lenses() {
        let mut huge = raw();
        huge["data"] = json!("a".repeat(MAX_ITEM_BYTES));
        let mut large = raw();
        large["data"] = json!("x".repeat(50_000));
        let mut input = vec![huge];
        input.extend(vec![large.clone(); 60]);
        let list = LIST.bounded_list(Value::Array(input)).unwrap();
        assert!(serde_json::to_vec(&list).unwrap().len() <= MAX_TOTAL_BYTES);
        let items = decode(&list).unwrap();
        assert!(items.len() > 1 && items.len() < 60);
        assert!(items.iter().all(|v| v == &large));
        assert_eq!(
            decode(&Value::Array(vec![raw(); MAX_ITEMS + 2]))
                .unwrap()
                .len(),
            MAX_ITEMS
        );
        let reply =
            json!({"command":{"title":"Run","command":"run","arguments":["y".repeat(20_000)]}});
        assert!(resolved(&raw(), &reply).is_ok());
        assert!(resolved(&large, &reply).is_err());
    }

    #[test]
    fn negotiate_refresh_and_restrict_experimental_commands_to_rust() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.initialize(false).unwrap();
        let init = rx.try_recv().unwrap();
        let caps = &init["params"]["capabilities"];
        assert_eq!(caps["workspace"]["codeLens"]["refreshSupport"], true);
        assert_eq!(
            caps["textDocument"]["codeLens"]["dynamicRegistration"],
            false
        );
        assert!(caps["experimental"].is_null());
        s.initialize(true).unwrap();
        let init = rx.try_recv().unwrap();
        let params = &init["params"];
        let settings = &params["initializationOptions"]["lens"];
        assert_eq!(
            settings,
            &configuration(&json!({"section":"rust-analyzer.lens"}))
        );
        assert_eq!(settings["run"]["enable"], true);
        assert_eq!(settings["references"]["method"]["enable"], true);
        assert_eq!(settings["debug"]["enable"], true);
        assert_eq!(
            params["capabilities"]["experimental"]["commands"]["commands"],
            json!([
                "rust-analyzer.runSingle",
                "rust-analyzer.debugSingle",
                "rust-analyzer.showReferences"
            ])
        );
        s.receive(json!({"id":INIT,"result":{"capabilities":{"codeLensProvider":{"resolveProvider":true}}}})).unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        assert!(matches!(
            events.borrow()[0],
            Event::Features {
                lenses: true,
                lens_resolve: true,
                ..
            }
        ));
        s.receive(json!({"id":"refresh","method":"workspace/codeLens/refresh"}))
            .unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            json!({"jsonrpc":"2.0","id":"refresh","result":null})
        );
        assert!(matches!(
            events.borrow().last(),
            Some(Event::RefreshCodeLens)
        ));
        let absent = SyncOptions::from_server(&json!({})).unwrap();
        assert!(absent.unsupported(METHOD).is_some());
        for cap in [json!(true), json!({}), json!({"resolveProvider":false})] {
            let sync = SyncOptions::from_server(&json!({"codeLensProvider":cap})).unwrap();
            assert!(sync.unsupported(METHOD).is_none());
            assert!(sync.unsupported(RESOLVE).is_some());
        }
    }

    #[test]
    fn independent_document_timers_cancel_without_affecting_other_methods() {
        let (tx, rx) = mpsc::sync_channel(20);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("lens.rs");
        let request = |token| Op::DocumentList(token, path.clone(), METHOD, None);
        s.work(request(1)).unwrap();
        s.work(Op::Cancel(1)).unwrap();
        s.receive(json!({"id":INIT,"result":{"capabilities":{
            "codeLensProvider":{"resolveProvider":true},"documentSymbolProvider":true,
            "semanticTokensProvider":{"full":true}
        }}}))
        .unwrap();
        rx.try_recv().unwrap();
        assert!(s.documents.is_empty());
        events.borrow_mut().clear();
        let before = Instant::now();
        s.work(request(2)).unwrap();
        s.work(request(3)).unwrap();
        s.work(Op::Outline(4, path.clone(), Duration::from_millis(190)))
            .unwrap();
        s.work(Op::Semantic(5, path.clone())).unwrap();
        assert_eq!(s.documents.len(), 3);
        let due = s.documents[&(METHOD, path.clone())].due;
        assert!(due >= before + Duration::from_millis(160));
        s.dispatch_documents(before).unwrap();
        assert!(rx.try_recv().is_err());
        s.dispatch_documents(Instant::now() + Duration::from_secs(2))
            .unwrap();
        let packets: Vec<_> = rx.try_iter().collect();
        assert_eq!(packets.len(), 3);
        assert!(packets.iter().any(|p| p["method"] == OUTLINE));
        assert!(packets.iter().any(|p| p["method"] == semantic::METHOD));
        let list = packets.iter().find(|p| p["method"] == METHOD).unwrap();
        assert_eq!(
            list["params"],
            json!({"textDocument":{"uri":file_uri(&path).unwrap()}})
        );
        s.work(Op::Change(path.clone(), 2, "text".into())).unwrap();
        let cancel = rx.try_recv().unwrap();
        assert_eq!(cancel["method"], "$/cancelRequest");
        assert_eq!(cancel["params"]["id"], list["id"]);
        s.receive(json!({"id":list["id"],"result":[raw()]}))
            .unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 3,
                result: Err(_)
            })
        ));
        assert_eq!(s.pending.len(), 2);
        s.work(request(6)).unwrap();
        s.work(Op::Cancel(6)).unwrap();
        s.work(request(7)).unwrap();
        s.work(Op::Close(path.clone())).unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 7,
                result: Err(_)
            })
        ));
        s.dispatch_documents(Instant::now() + Duration::from_secs(2))
            .unwrap();
        assert!(rx.try_recv().is_err());
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn direct_requests_preserve_data_reject_remote_files_and_discard_late_resolves() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.sync = Some(
            SyncOptions::from_server(&json!({"codeLensProvider":{"resolveProvider":true}}))
                .unwrap(),
        );
        s.work(Op::Request(
            1,
            METHOD.into(),
            json!({"textDocument":{"uri":"https://example.org/doc"}}),
        ))
        .unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 1,
                result: Err(_)
            })
        ));
        assert!(rx.try_recv().is_err());
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("module.rs");
        s.work(Op::Request(
            2,
            METHOD.into(),
            json!({"textDocument":{"uri":file_uri(&path).unwrap()}}),
        ))
        .unwrap();
        let list = rx.try_recv().unwrap();
        s.receive(json!({"id":list["id"],"result":[raw(),null]}))
            .unwrap();
        assert!(
            matches!(events.borrow_mut().pop(),Some(Event::Reply{token:2,result:Ok(items)}) if items==json!([raw()]))
        );
        for token in [3, 4] {
            s.work(Op::Request(token, RESOLVE.into(), raw())).unwrap();
            let sent = rx.try_recv().unwrap();
            assert_eq!(sent["params"], raw());
            if token == 3 {
                s.work(Op::Cancel(token)).unwrap();
                assert_eq!(rx.try_recv().unwrap()["params"]["id"], sent["id"]);
            }
            s.receive(json!({"id":sent["id"],"result":{"command":count()}}))
                .unwrap();
        }
        assert!(
            matches!(events.borrow_mut().pop(),Some(Event::Reply{token:4,result:Ok(value)}) if value==json!({"command":count()}))
        );
        assert!(events.borrow().is_empty());
    }
}
