//! Pull diagnostics are snapshots. Never associate a result ID with a
//! truncated set of items, as the next response may only say "unchanged".
use super::{UriFlavor, json_size, navigation};
use serde_json::Value;
use std::{collections::HashSet, path::PathBuf};

pub(super) const METHOD: &str = "textDocument/diagnostic";
pub(super) const MAX_ID: usize = 4096;
const MAX_REPORT_BYTES: usize = 4 * 1024 * 1024;
const MAX_ITEM_BYTES: usize = 128 * 1024;
const MAX_ITEMS: usize = 4096;
const MAX_RELATED: usize = 64;

pub(super) struct Provider {
    identifier: Option<String>,
    pub(super) inter_file: bool,
    pub(super) workspace: bool,
}

impl Provider {
    pub(super) fn parse(value: &Value) -> Option<Self> {
        if !value.is_object() && *value != true {
            return None;
        }
        Some(Self {
            identifier: id(&value["identifier"]).ok()?.map(str::to_owned),
            inter_file: value["interFileDependencies"] == true,
            workspace: value["workspaceDiagnostics"] == true,
        })
    }

    pub(super) fn configure(&self, params: &mut Value) {
        if let Some(identifier) = &self.identifier {
            params["identifier"] = Value::String(identifier.clone());
        }
    }
}

pub(super) fn id(value: &Value) -> Result<Option<&str>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(s) if s.len() <= MAX_ID => Ok(Some(s)),
        _ => Err("Invalid diagnostic identifier".into()),
    }
}

pub(super) fn validate_request_for(params: &Value, flavor: UriFlavor) -> Result<(), String> {
    params["textDocument"]["uri"]
        .as_str()
        .and_then(|uri| flavor.decode_uri(uri))
        .ok_or("Diagnostics require a local document URI")?;
    id(&params["previousResultId"])?;
    id(&params["identifier"])?;
    Ok(())
}

fn bounded(value: &Value) -> Result<(), String> {
    if !value.is_object() || json_size(value, MAX_REPORT_BYTES).is_none() {
        return Err("Invalid or oversized diagnostic report".into());
    }
    Ok(())
}

pub(super) fn bounded_reply(value: Value) -> Result<Value, String> {
    bounded(&value)?;
    Ok(value)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub result_id: Option<String>,
    /// A full report includes an array, even when all issues were cleared.
    /// An unchanged report has no items and must reuse the previous snapshot.
    pub items: Option<Value>,
    pub related: Vec<(PathBuf, Report)>,
}

fn validate_body<'a>(
    value: &'a Value,
    remaining: &mut usize,
) -> Result<(Option<&'a str>, Option<&'a Value>), String> {
    let result_id = id(&value["resultId"])?;
    let items = match value["kind"].as_str() {
        Some("full") => {
            let items = value["items"]
                .as_array()
                .ok_or("Expected diagnostic items")?;
            if items.len() > *remaining {
                return Err("Too many diagnostics in a report".into());
            }
            for item in items {
                if navigation::Range::parse(&item["range"]).is_none()
                    || !item["message"].is_string()
                    || json_size(item, MAX_ITEM_BYTES).is_none()
                {
                    return Err("Invalid or oversized diagnostic".into());
                }
            }
            *remaining -= items.len();
            // Code actions require the complete diagnostics, including
            // extension-specific properties and the opaque data field.
            Some(&value["items"])
        }
        Some("unchanged") if result_id.is_some() && value["items"].is_null() => None,
        _ => return Err("Expected a full or unchanged diagnostic report".into()),
    };
    Ok((result_id, items))
}

// Workspace reports have their own URI and version and cannot contain
// recursive related-document maps. Validate borrowed data on the dispatcher.
pub(super) fn workspace_body(value: &Value) -> Result<(Option<&str>, Option<&Value>), String> {
    bounded(value)?;
    if !value["relatedDocuments"].is_null() {
        return Err("Unexpected related documents in a workspace report".into());
    }
    let mut remaining = MAX_ITEMS;
    validate_body(value, &mut remaining)
}

fn body(value: &Value, remaining: &mut usize) -> Result<Report, String> {
    let (result_id, items) = validate_body(value, remaining)?;
    Ok(Report {
        result_id: result_id.map(str::to_owned),
        items: items.cloned(),
        related: Vec::new(),
    })
}

/// Related reports refer to other local documents, not recursive trees.
/// The caller checks the workspace, originating server and document versions.
pub fn decode(value: &Value) -> Result<Report, String> {
    decode_for(value, UriFlavor::Host)
}

/// Decode a pull-diagnostic report using the session's `UriFlavor` for `relatedDocuments`.
pub fn decode_for(value: &Value, flavor: UriFlavor) -> Result<Report, String> {
    bounded(value)?;
    let mut remaining = MAX_ITEMS;
    let mut root = body(value, &mut remaining)?;
    if value["relatedDocuments"].is_null() {
        return Ok(root);
    }
    let related = value["relatedDocuments"]
        .as_object()
        .filter(|entries| entries.len() <= MAX_RELATED)
        .ok_or("Invalid or oversized related document map")?;
    let mut seen = HashSet::new();
    for (uri, report) in related {
        let Some(path) = flavor.decode_uri(uri) else {
            continue;
        };
        if !report["relatedDocuments"].is_null() || !seen.insert(path.clone()) {
            continue;
        }
        if let Ok(report) = body(report, &mut remaining) {
            root.related.push((path, report));
        }
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::{Event, INIT, Op, Session, SyncOptions, file_uri};
    use serde_json::json;
    use std::{
        cell::RefCell,
        path::Path,
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn path(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
    }

    fn issue() -> Value {
        json!({
            "range":{"start":{"line":0,"character":2},"end":{"line":0,"character":4}},
            "message":"Unknown name 🦀","severity":1,"source":"sample","code":"E1",
            "data":{"fix":[null,true,4,"opaque"]},"extra":42
        })
    }

    #[test]
    fn full_empty_and_unchanged_reports_distinguish_clear_from_reuse() {
        let raw = json!([issue()]);
        let report = decode(&json!({"kind":"full","items":raw,"resultId":"ver/一:42"})).unwrap();
        assert_eq!(report.items, Some(raw));
        assert_eq!(report.result_id.as_deref(), Some("ver/一:42"));
        let empty = decode(&json!({"kind":"full","items":[]})).unwrap();
        assert_eq!(empty.items, Some(json!([])));
        assert!(empty.result_id.is_none());
        let same = decode(&json!({"kind":"unchanged","resultId":"ver/二:42"})).unwrap();
        assert_eq!(same.items, None);
        assert_eq!(same.result_id.as_deref(), Some("ver/二:42"));
        for bad in [
            Value::Null,
            json!([]),
            json!({"kind":"full"}),
            json!({"kind":"unknown","items":[]}),
            json!({"kind":"unchanged"}),
            json!({"kind":"unchanged","resultId":5}),
            json!({"kind":"unchanged","resultId":"id","items":[]}),
            json!({"kind":"full","items":[],"resultId":"x".repeat(MAX_ID+1)}),
            json!({"kind":"full","items":[],"relatedDocuments":[]}),
        ] {
            assert!(decode(&bad).is_err());
        }
    }

    #[test]
    fn related_document_paths_are_local_and_reports_are_independent() {
        let first = path("依赖 file.rs");
        let second = path("other.rs");
        let mut related = json!({
            "https://example.org/f.rs":{"kind":"full","items":[]},
            "file://host/share/a.rs":{"kind":"full","items":[]},
            "file:///C:/bad%00path.rs":{"kind":"full","items":[]}
        });
        related[file_uri(&first).unwrap()] =
            json!({"kind":"full","items":[issue()],"resultId":"other"});
        related[file_uri(&second).unwrap()] = json!({"kind":"unchanged","resultId":"same"});
        related[file_uri(&path("nested.rs")).unwrap()] =
            json!({"kind":"full","items":[],"relatedDocuments":{"bad":{}}});
        let top =
            decode(&json!({"kind":"unchanged","resultId":"current","relatedDocuments":related}))
                .unwrap();
        assert!(top.items.is_none());
        assert_eq!(top.related.len(), 2);
        let a = &top.related.iter().find(|(p, _)| p == &first).unwrap().1;
        assert_eq!(a.items, Some(json!([issue()])));
        assert_eq!(a.result_id.as_deref(), Some("other"));
        let b = &top.related.iter().find(|(p, _)| p == &second).unwrap().1;
        assert!(b.items.is_none());
        assert_eq!(b.result_id.as_deref(), Some("same"));
    }

    #[test]
    fn invalid_or_oversized_snapshots_are_never_cached_under_a_result_id() {
        let mut invalid = issue();
        invalid["range"]["end"]["character"] = json!(1);
        let mut large = issue();
        large["data"] = json!("x".repeat(MAX_ITEM_BYTES));
        for items in [
            json!([issue(), invalid]),
            json!([large]),
            json!([{"message":"no range"}]),
            Value::Array(vec![issue(); MAX_ITEMS + 1]),
        ] {
            assert!(decode(&json!({"kind":"full","resultId":"bad","items":items})).is_err());
        }
        let mut map = json!({});
        for i in 0..=MAX_RELATED {
            map[i.to_string()] = json!({"kind":"full","items":[]});
        }
        assert!(decode(&json!({"kind":"full","items":[],"relatedDocuments":map})).is_err());
        assert!(
            bounded_reply(json!({"kind":"full","items":[],"extra":"a".repeat(MAX_REPORT_BYTES)}))
                .is_err()
        );
    }

    #[test]
    fn negotiate_provider_and_refresh_without_disabling_publish_diagnostics() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.initialize(false).unwrap();
        let init = rx.try_recv().unwrap();
        let caps = &init["params"]["capabilities"];
        assert_eq!(
            caps["textDocument"]["diagnostic"]["relatedDocumentSupport"],
            true
        );
        assert_eq!(
            caps["textDocument"]["publishDiagnostics"]["versionSupport"],
            true
        );
        assert_eq!(caps["workspace"]["diagnostics"]["refreshSupport"], true);
        s.receive(
            json!({"id":INIT,"result":{"capabilities":{"diagnosticProvider":{
                "identifier":"checker","interFileDependencies":true,"workspaceDiagnostics":false
            }}}}),
        )
        .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        assert!(matches!(
            events.borrow()[0],
            Event::Features {
                pull_diagnostics: true,
                inter_file: true,
                ..
            }
        ));
        s.receive(json!({"id":"refresh","method":"workspace/diagnostic/refresh"}))
            .unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            json!({"jsonrpc":"2.0","id":"refresh","result":null})
        );
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::RefreshDiagnostics)
        ));
        let file = path("document.rs");
        let uri = file_uri(&file).unwrap();
        s.receive(json!({"method":"textDocument/publishDiagnostics","params":{
            "uri":uri,"version":5,"diagnostics":[issue()]
        }}))
        .unwrap();
        assert!(matches!(events.borrow_mut().pop(),
            Some(Event::Diagnostics{version:Some(5),items,..}) if items==json!([issue()])));
        s.work(Op::DocumentList(1, file.clone(), METHOD, None))
            .unwrap();
        s.dispatch_documents(Instant::now() + Duration::from_secs(1))
            .unwrap();
        let initial = rx.try_recv().unwrap();
        assert_eq!(
            initial["params"],
            json!({"textDocument":{"uri":uri},"identifier":"checker"})
        );
        let full = json!({"kind":"full","resultId":"opaque-1","items":[issue()]});
        s.receive(json!({"id":initial["id"],"result":full}))
            .unwrap();
        assert!(
            matches!(events.borrow_mut().pop(),Some(Event::Reply{token:1,result:Ok(v)}) if v==full)
        );
        s.work(Op::DocumentList(2, file, METHOD, Some("opaque-1".into())))
            .unwrap();
        s.dispatch_documents(Instant::now() + Duration::from_secs(1))
            .unwrap();
        let next = rx.try_recv().unwrap();
        assert_eq!(
            next["params"],
            json!({"textDocument":{"uri":uri},"identifier":"checker","previousResultId":"opaque-1"})
        );
        s.receive(json!({"id":next["id"],"result":{"kind":"unchanged","resultId":"opaque-2"}}))
            .unwrap();
        assert!(
            matches!(events.borrow_mut().pop(),Some(Event::Reply{token:2,result:Ok(v)}) if v["resultId"]=="opaque-2")
        );
    }

    #[test]
    fn document_changes_and_explicit_cancellation_drop_pending_replies() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        let file = path("document.rs");
        let request =
            |token| Op::DocumentList(token, file.clone(), METHOD, Some(format!("id{token}")));
        s.work(request(1)).unwrap();
        s.work(Op::Cancel(1)).unwrap();
        s.receive(json!({"id":INIT,"result":{"capabilities":{"diagnosticProvider":{}}}}))
            .unwrap();
        rx.try_recv().unwrap();
        events.borrow_mut().clear();
        assert!(s.documents.is_empty());
        let before = Instant::now();
        s.work(request(2)).unwrap();
        s.work(request(3)).unwrap();
        s.dispatch_documents(before).unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(s.documents.len(), 1);
        let future = || Instant::now() + Duration::from_secs(1);
        s.dispatch_documents(future()).unwrap();
        let packet = rx.try_recv().unwrap();
        assert_eq!(packet["method"], METHOD);
        assert_eq!(packet["params"]["previousResultId"], "id3");
        assert!(packet["params"].get("identifier").is_none());
        s.work(Op::Change(file.clone(), 3, "changed".into()))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], packet["id"]);
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 3,
                result: Err(_)
            })
        ));
        s.receive(json!({"id":packet["id"],"result":{"kind":"full","items":[]}}))
            .unwrap();
        s.work(request(4)).unwrap();
        s.work(Op::Cancel(4)).unwrap();
        s.dispatch_documents(future()).unwrap();
        assert!(rx.try_recv().is_err());
        s.work(request(5)).unwrap();
        s.dispatch_documents(future()).unwrap();
        let packet = rx.try_recv().unwrap();
        s.work(Op::Cancel(5)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], packet["id"]);
        s.receive(json!({"id":packet["id"],"result":{"kind":"full","items":[]}}))
            .unwrap();
        assert!(events.borrow().is_empty());
        s.work(request(6)).unwrap();
        s.work(Op::Close(file.clone())).unwrap();
        s.dispatch_documents(future()).unwrap();
        assert!(rx.try_recv().is_err());
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 6,
                result: Err(_)
            })
        ));
    }

    #[test]
    fn respect_server_cancellation_and_suppress_invalid_requests_locally() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        let params = json!({"textDocument":{"uri":file_uri(&path("a.rs")).unwrap()}});
        for cap in [json!(false), json!({"identifier":0}), Value::Null] {
            s.sync = Some(SyncOptions::from_server(&json!({"diagnosticProvider":cap})).unwrap());
            s.work(Op::Request(1, METHOD.into(), params.clone()))
                .unwrap();
            assert!(matches!(
                events.borrow_mut().pop(),
                Some(Event::Reply {
                    token: 1,
                    result: Err(_)
                })
            ));
        }
        s.sync = Some(SyncOptions::from_server(&json!({"diagnosticProvider":{}})).unwrap());
        for invalid in [
            json!({"textDocument":{"uri":"file://host/share/a.rs"}}),
            json!({"textDocument":params["textDocument"],"previousResultId":"a".repeat(MAX_ID+1)}),
        ] {
            s.work(Op::Request(2, METHOD.into(), invalid)).unwrap();
            assert!(matches!(
                events.borrow_mut().pop(),
                Some(Event::Reply {
                    token: 2,
                    result: Err(_)
                })
            ));
        }
        assert!(rx.try_recv().is_err());
        s.work(Op::Request(3, METHOD.into(), params.clone()))
            .unwrap();
        let first = rx.try_recv().unwrap();
        let cancelled = |packet: &Value, again: bool| {
            json!({"id":packet["id"],"error":{
                "code":-32802,"message":"cancelled","data":{"retriggerRequest":again}
            }})
        };
        s.receive(cancelled(&first, true)).unwrap();
        s.retry_due(Instant::now() + Duration::from_secs(2))
            .unwrap();
        let retried = rx.try_recv().unwrap();
        assert_ne!(first["id"], retried["id"]);
        assert_eq!(retried["params"], params);
        s.receive(cancelled(&retried, false)).unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 3,
                result: Err(_)
            })
        ));
        assert!(s.pending.is_empty());
    }
}
