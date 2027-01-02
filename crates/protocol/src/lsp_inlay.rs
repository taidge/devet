//! Debounce hint pages independently. The same document can be visible at
//! two different locations, so a new range must not supersede another range.
use super::*;

pub(super) const METHOD: &str = "textDocument/inlayHint";
pub(super) const RESOLVE: &str = "inlayHint/resolve";
const MAX_CONCURRENT: usize = 4;
const MAX_HINTS: usize = 2048;
const MAX_PAGE: usize = 2 * 1024 * 1024;
const MAX_HINT: usize = 64 * 1024;
const MAX_LABEL: usize = 4096;
const MAX_PARTS: usize = 128;
const MAX_TOOLTIP: usize = 32 * 1024;
const MAX_EDITS: usize = 128;

pub(super) struct Request {
    pub(super) path: PathBuf,
    range: Value,
    due: Instant,
}

impl Request {
    pub(super) fn new(path: PathBuf, range: Value) -> Self {
        Self {
            path,
            range,
            due: Instant::now() + Duration::from_millis(130),
        }
    }
}

#[cfg(test)]
pub(super) fn decode(result: Value) -> Option<Vec<Value>> {
    decode_for(result, UriFlavor::Host)
}

pub(super) fn decode_for(result: Value, flavor: UriFlavor) -> Option<Vec<Value>> {
    match result {
        Value::Array(mut hints) => {
            // Keep complete provider items in the original order. Avoid
            // retaining the backing allocation of an oversized response.
            hints.truncate(MAX_HINTS);
            let mut remaining = MAX_PAGE - 1; // one byte per item below includes its separator
            hints.retain(|item| {
                if let Some(bytes) = json_size(item, MAX_HINT.min(remaining.saturating_sub(1)))
                    && validate_hint(item, flavor).is_ok()
                {
                    remaining -= bytes + 1;
                    true
                } else {
                    false
                }
            });
            hints.shrink_to_fit();
            Some(hints)
        }
        Value::Null => Some(Vec::new()),
        _ => None,
    }
}

fn tooltip(value: &Value) -> Result<(), String> {
    let text = match value {
        Value::Null => return Ok(()),
        Value::String(s) => s.as_str(),
        Value::Object(_) if matches!(value["kind"].as_str(), Some("markdown" | "plaintext")) => {
            value["value"]
                .as_str()
                .ok_or("Invalid inlay tooltip content")?
        }
        _ => return Err("Invalid inlay tooltip".into()),
    };
    if text.len() > MAX_TOOLTIP || text.contains('\0') {
        return Err("Invalid or oversized inlay tooltip".into());
    }
    Ok(())
}

// Commands remain inert data. Only the workbench can choose to handle a
// known local action, after validating its command-specific arguments.
fn command(value: &Value) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    let title = value["title"]
        .as_str()
        .ok_or("Missing inlay command title")?;
    let id = value["command"]
        .as_str()
        .ok_or("Missing inlay command name")?;
    if title.len() > 1024
        || title.chars().any(char::is_control)
        || id.len() > 256
        || id.trim().is_empty()
        || id.chars().any(char::is_control)
    {
        return Err("Invalid inlay command".into());
    }
    if let Some(args) = value.get("arguments")
        && (args.as_array().is_none_or(|a| a.len() > 64) || json_size(args, 16 * 1024).is_none())
    {
        return Err("Invalid or oversized inlay command arguments".into());
    }
    Ok(())
}

fn label_text(label: &Value, flavor: UriFlavor) -> Result<String, String> {
    let mut text = String::new();
    match label {
        Value::String(s) => text.push_str(s),
        Value::Array(parts) if parts.len() <= MAX_PARTS => {
            for part in parts {
                let value = part["value"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("Invalid inlay label part")?;
                text.push_str(value);
                tooltip(&part["tooltip"])?;
                command(&part["command"])?;
                let location = &part["location"];
                if !location.is_null() {
                    location["uri"]
                        .as_str()
                        .and_then(|uri| flavor.decode_uri(uri))
                        .ok_or("Expected a local inlay location")?;
                    navigation::Range::parse(&location["range"])
                        .ok_or("Invalid inlay location range")?;
                }
            }
        }
        _ => return Err("Invalid inlay label".into()),
    }
    if text.trim().is_empty() || text.len() > MAX_LABEL || text.contains('\0') {
        return Err("Invalid or oversized inlay label".into());
    }
    Ok(text)
}

fn validate_fields(value: &Value) -> Result<(), String> {
    if !value["kind"].is_null() && !matches!(value["kind"].as_u64(), Some(1 | 2)) {
        return Err("Invalid inlay hint kind".into());
    }
    for key in ["paddingLeft", "paddingRight"] {
        if !value[key].is_null() && !value[key].is_boolean() {
            return Err("Invalid inlay hint padding".into());
        }
    }
    tooltip(&value["tooltip"])?;
    if !value["textEdits"].is_null() {
        let edits = value["textEdits"]
            .as_array()
            .filter(|e| e.len() <= MAX_EDITS)
            .ok_or("Invalid inlay text edits")?;
        for edit in edits {
            navigation::Range::parse(&edit["range"]).ok_or("Invalid inlay edit range")?;
            edit["newText"]
                .as_str()
                .filter(|s| !s.contains('\0'))
                .ok_or("Invalid inlay edit text")?;
        }
    }
    Ok(())
}

fn bounded(value: &Value) -> Result<(), String> {
    if !value.is_object() || json_size(value, MAX_HINT).is_none() {
        return Err("Invalid or oversized inlay hint".into());
    }
    Ok(())
}

fn validate_hint(value: &Value, flavor: UriFlavor) -> Result<String, String> {
    navigation::point(&value["position"]).ok_or("Missing or invalid inlay position")?;
    validate_fields(value)?;
    label_text(&value["label"], flavor)
}

#[cfg(test)]
pub(super) fn validate_request(value: &Value) -> Result<(), String> {
    validate_request_for(value, UriFlavor::Host)
}

pub(super) fn validate_request_for(value: &Value, flavor: UriFlavor) -> Result<(), String> {
    bounded(value)?;
    validate_hint(value, flavor).map(|_| ())
}

pub(super) fn bounded_reply(value: Value) -> Result<Value, String> {
    bounded(&value)?;
    Ok(value)
}

/// Merge a partial resolve result without replacing provider data, position,
/// padding, kind or label text. The caller checks document revision, UTF-16
/// boundaries and edit conflicts against the requesting snapshot.
pub fn resolved(original: &Value, result: &Value) -> Result<Value, String> {
    resolved_for(original, result, UriFlavor::Host)
}

/// Merge a partial `inlayHint/resolve` result using `flavor` for part locations.
pub fn resolved_for(original: &Value, result: &Value, flavor: UriFlavor) -> Result<Value, String> {
    bounded(original)?;
    let original_text = validate_hint(original, flavor)?;
    bounded(result)?;
    validate_fields(result)?;
    if let Some(position) = result.get("position")
        && navigation::point(position) != navigation::point(&original["position"])
    {
        return Err("Resolved inlay position changed".into());
    }
    let mut merged = original.clone();
    for key in ["tooltip", "textEdits"] {
        if !result[key].is_null() {
            merged[key] = result[key].clone();
        }
    }
    if let Some(label) = result.get("label") {
        if label_text(label, flavor)? != original_text {
            return Err("Resolved inlay label changed".into());
        }
        if let Some(parts) = label.as_array() {
            // Keep any existing part metadata only if the part boundaries
            // still match. Providers may split a flat label during resolve.
            let same_parts = original["label"].as_array().is_some_and(|old| {
                old.iter()
                    .map(|p| &p["value"])
                    .eq(parts.iter().map(|p| &p["value"]))
            });
            if !same_parts {
                merged["label"] =
                    Value::Array(parts.iter().map(|p| json!({"value":p["value"]})).collect());
            }
            for (index, part) in parts.iter().enumerate() {
                for key in ["tooltip", "location", "command"] {
                    if !part[key].is_null() {
                        merged["label"][index][key] = part[key].clone();
                    }
                }
            }
        }
    }
    bounded(&merged)?;
    Ok(merged)
}

impl Session<'_> {
    fn inlay_slots(&self) -> usize {
        if self.sync.is_none() || self.inlays.is_empty() {
            return 0;
        }
        MAX_CONCURRENT.saturating_sub(
            self.pending
                .values()
                .filter(|p| p.packet["method"] == METHOD)
                .count(),
        )
    }

    pub(super) fn inlay_wait(&self, default: Duration) -> Duration {
        if self.inlay_slots() == 0 {
            return default;
        }
        self.inlays
            .values()
            .map(|r| r.due)
            .min()
            .map_or(default, |due| {
                default.min(due.saturating_duration_since(Instant::now()))
            })
    }

    pub(super) fn dispatch_inlays(&mut self, now: Instant) -> Result<(), String> {
        for _ in 0..self.inlay_slots() {
            let Some((&token, _)) = self
                .inlays
                .iter()
                .filter(|(_, r)| r.due <= now)
                .min_by_key(|(_, r)| r.due)
            else {
                break;
            };
            let req = self.inlays.remove(&token).unwrap();
            let Ok(uri) = self.encode_uri(&req.path) else {
                (self.notify)(Event::InlayHints { token, data: None });
                continue;
            };
            self.work(Op::Request(
                token,
                METHOD.into(),
                json!({
                    "textDocument":{"uri":uri},"range":req.range
                }),
            ))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn hint() -> Value {
        json!({"label":": 🦀","kind":1,"position":{"line":2,"character":8},
            "paddingLeft":true,"data":{"file":7,"provider":[1,2,null]},"extension":"opaque"})
    }

    fn edit() -> Value {
        let point = json!({"line":2,"character":8});
        json!({"range":{"start":point,"end":point},"newText":": 🦀"})
    }

    #[test]
    fn hint_pages_cancel_independently_and_refresh_is_acknowledged() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |e| events.borrow_mut().push(e);
        let mut session = Session::new(tx, &notify, Value::Null);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("example.rs");
        let range = |start: usize| json!({"start":{"line":start,"character":0},"end":{"line":start+128,"character":0}});
        let before = Instant::now();
        for (token, line) in [(3, 0), (4, 128), (5, 512)] {
            session
                .work(Op::Inlay(token, path.clone(), range(line)))
                .unwrap();
        }
        session.work(Op::Cancel(4)).unwrap();
        session.receive(json!({"id":INIT,"result":{"capabilities":{"inlayHintProvider":{"resolveProvider":true}}}})).unwrap();
        assert!(matches!(
            events.borrow()[0],
            Event::Features { inlay: true, .. }
        ));
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        session.dispatch_inlays(before).unwrap();
        assert!(rx.try_recv().is_err());
        session
            .dispatch_inlays(Instant::now() + Duration::from_secs(1))
            .unwrap();
        let mut requests = [rx.try_recv().unwrap(), rx.try_recv().unwrap()];
        requests.sort_by_key(|request| request["params"]["range"]["start"]["line"].as_u64());
        for (request, line) in requests.iter().zip([0, 512]) {
            assert_eq!(request["method"], METHOD);
            assert_eq!(request["params"]["range"], range(line));
            assert_eq!(
                request["params"]["textDocument"]["uri"],
                file_uri(&path).unwrap()
            );
        }
        assert!(rx.try_recv().is_err());
        session.work(Op::Cancel(3)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "$/cancelRequest");
        for request in requests {
            session
                .receive(json!({"id":request["id"],"result":[hint()]}))
                .unwrap();
        }
        assert!(
            matches!(events.borrow().last(),Some(Event::InlayHints{token:5,data:Some(items)}) if items.len()==1)
        );
        assert!(
            !events
                .borrow()
                .iter()
                .any(|e| matches!(e, Event::InlayHints { token: 3, .. }))
        );
        session
            .receive(json!({"id":33,"method":"workspace/inlayHint/refresh"}))
            .unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            json!({"id":33,"jsonrpc":"2.0","result":null})
        );
        assert!(matches!(
            events.borrow().last(),
            Some(Event::RefreshInlayHints)
        ));
    }

    #[test]
    fn hints_require_an_advertised_provider_and_limit_large_responses() {
        for value in [json!(true), json!({}), json!(false), Value::Null] {
            let sync = SyncOptions::from_server(&json!({"inlayHintProvider":value})).unwrap();
            assert_eq!(
                sync.unsupported(METHOD).is_none(),
                value == true || value.is_object()
            );
            assert!(sync.unsupported(RESOLVE).is_some());
        }
        assert!(decode(json!({})).is_none());
        assert_eq!(decode(Value::Null).unwrap().len(), 0);
        assert_eq!(
            decode(Value::Array(vec![hint(); 3000])).unwrap().len(),
            2048
        );
    }

    #[test]
    fn resolve_advertises_only_supported_fields_and_round_trips_opaque_data() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |e| events.borrow_mut().push(e);
        let mut session = Session::new(tx, &notify, Value::Null);
        session.initialize(false).unwrap();
        let init = rx.try_recv().unwrap();
        assert_eq!(
            init["params"]["capabilities"]["textDocument"]["inlayHint"]["resolveSupport"]["properties"],
            json!([
                "tooltip",
                "textEdits",
                "label.tooltip",
                "label.location",
                "label.command"
            ])
        );
        let request = |token| Op::Request(token, RESOLVE.into(), hint());
        session.work(request(1)).unwrap();
        session.work(Op::Cancel(1)).unwrap();
        session
            .receive(json!({"id":INIT,"result":{"capabilities":{
                "inlayHintProvider":{"resolveProvider":true}
            }}}))
            .unwrap();
        assert!(matches!(
            events.borrow()[0],
            Event::Features {
                inlay: true,
                inlay_resolve: true,
                ..
            }
        ));
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        assert!(rx.try_recv().is_err());
        events.borrow_mut().clear();
        session.work(request(2)).unwrap();
        let pending = rx.try_recv().unwrap();
        assert_eq!(pending["method"], RESOLVE);
        assert_eq!(pending["params"], hint());
        session.work(Op::Cancel(2)).unwrap();
        let cancel = rx.try_recv().unwrap();
        assert_eq!(cancel["method"], "$/cancelRequest");
        assert_eq!(cancel["params"]["id"], pending["id"]);
        session
            .receive(json!({"id":pending["id"],"result":{"tooltip":"late"}}))
            .unwrap();
        assert!(events.borrow().is_empty());

        session.work(request(3)).unwrap();
        let sent = rx.try_recv().unwrap();
        let result = json!({"tooltip":"current","textEdits":[edit()]});
        session
            .receive(json!({"id":sent["id"],"result":result}))
            .unwrap();
        assert!(
            matches!(events.borrow_mut().pop(),Some(Event::Reply{token:3,result:Ok(raw)}) if raw==result)
        );
    }

    #[test]
    fn resolve_rejects_disabled_provider_invalid_input_and_large_reply() {
        let (tx, rx) = mpsc::sync_channel(8);
        let events = RefCell::new(Vec::new());
        let notify = |e| events.borrow_mut().push(e);
        let mut session = Session::new(tx, &notify, Value::Null);
        session.sync = Some(SyncOptions::from_server(&json!({"inlayHintProvider":true})).unwrap());
        session
            .work(Op::Request(1, RESOLVE.into(), hint()))
            .unwrap();
        assert!(
            matches!(events.borrow_mut().pop(),Some(Event::Reply{token:1,result:Err(msg)}) if msg.contains("does not support"))
        );
        session.sync = Some(
            SyncOptions::from_server(&json!({"inlayHintProvider":{"resolveProvider":true}}))
                .unwrap(),
        );
        session
            .work(Op::Request(
                2,
                RESOLVE.into(),
                json!({"label":"missing position"}),
            ))
            .unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 2,
                result: Err(_)
            })
        ));
        assert!(rx.try_recv().is_err());
        session
            .work(Op::Request(3, RESOLVE.into(), hint()))
            .unwrap();
        let packet = rx.try_recv().unwrap();
        session
            .receive(json!({"id":packet["id"],"result":{"opaque":"x".repeat(MAX_HINT)}}))
            .unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 3,
                result: Err(_)
            })
        ));
        assert!(session.pending.is_empty());
    }

    #[test]
    fn partial_resolve_adds_label_links_and_edits_without_changing_identity() {
        let location = json!({"uri":file_uri(&Path::new(env!("CARGO_MANIFEST_DIR")).join("type.rs")).unwrap(),
            "range":edit()["range"]});
        let cmd = json!({"title":"Inspect","command":"provider.inspect","arguments":[{"id":2}]});
        let update = json!({"tooltip":{"kind":"markdown","value":"**type**"},
            "label":[{"value":": "},{"value":"🦀","tooltip":"detail","location":location,"command":cmd}],
            "textEdits":[edit()],"kind":2,"paddingLeft":false,"data":"changed","extension":false
        });
        let original = hint();
        let merged = resolved(&original, &update).unwrap();
        for key in ["kind", "position", "paddingLeft", "data", "extension"] {
            assert_eq!(merged[key], original[key]);
        }
        for key in ["tooltip", "textEdits", "label"] {
            assert_eq!(merged[key], update[key]);
        }
        let partial =
            json!({"label":[{"value":": ","tooltip":"prefix"},{"value":"🦀"}],"tooltip":null});
        let more = resolved(&merged, &partial).unwrap();
        assert_eq!(more["tooltip"], update["tooltip"]);
        assert_eq!(more["label"][0]["tooltip"], "prefix");
        assert_eq!(more["label"][1], merged["label"][1]);
        assert_eq!(resolved(&more, &original).unwrap(), more);
        assert_eq!(resolved(&original, &json!({})).unwrap(), original);
    }

    #[test]
    fn reject_mismatched_identity_and_malformed_details_atomically() {
        let original = hint();
        for bad in [
            Value::Null,
            json!({"position":{"line":2,"character":9}}),
            json!({"position":{"line":2,"character":-1}}),
            json!({"label":": 🦀!"}),
            json!({"label":[{"value":": "},{"value":"other"}]}),
            json!({"label":[{"value":": 🦀","location":{"uri":"file://host/share","range":edit()["range"]}}]}),
            json!({"tooltip":{"kind":"html","value":"<span/>"}}),
            json!({"tooltip":"x".repeat(MAX_TOOLTIP+1)}),
            json!({"textEdits":vec![edit();MAX_EDITS+1]}),
            json!({"textEdits":[edit(),{"range":edit()["range"],"newText":4}]}),
            json!({"textEdits":[{"range":{"start":{"line":3,"character":4},"end":{"line":3,"character":2}},"newText":"bad"}]}),
            json!({"paddingLeft":"yes"}),
            json!({"kind":false}),
        ] {
            assert!(resolved(&original, &bad).is_err());
        }
        for invalid in [
            json!({"title":42,"command":"x"}),
            json!({"title":"Test","command":""}),
            json!({"title":"Test","command":"x","arguments":{}}),
            json!({"title":"Test","command":"x","arguments":vec![1;65]}),
            json!({"title":"Test","command":"x","arguments":["z".repeat(16*1024)]}),
        ] {
            let mut hint = original.clone();
            hint["label"] = json!([{"value":": 🦀","command":invalid}]);
            assert!(resolved(&original, &hint).is_err());
            assert!(validate_request(&hint).is_err());
            assert!(decode(json!([hint])).unwrap().is_empty());
        }
    }

    #[test]
    fn hint_budgets_skip_oversize_items_and_limit_merged_results() {
        let mut huge = hint();
        huge["data"] = json!("x".repeat(MAX_HINT));
        let mut big = hint();
        big["data"] = json!("x".repeat(50_000));
        let mut items = vec![huge, Value::Null, hint()];
        items.extend(vec![big.clone(); 50]);
        let page = decode(Value::Array(items)).unwrap();
        assert_eq!(page[0], hint());
        assert!(page.len() > 2 && page.len() < 51);
        assert!(page.iter().skip(1).all(|item| item == &big));
        assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_PAGE);
        let update = json!({"tooltip":"y".repeat(20_000)});
        assert!(resolved(&big, &update).is_err());
        assert!(resolved(&hint(), &update).is_ok());
    }
}
