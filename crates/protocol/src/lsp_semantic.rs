//! Full-document requests share a dispatcher timer and a
//! concurrency limit. Their debounce keys include both the method and path.
use super::*;
use std::sync::Arc;
#[path = "lsp_semantic_delta.rs"]
mod delta;

pub(super) const METHOD: &str = "textDocument/semanticTokens/full";
pub(super) const DELTA: &str = "textDocument/semanticTokens/full/delta";
const MAX_CONCURRENT: usize = 4;
const MAX_TOKENS: usize = 300_000;
const MAX_RESULT_ID: usize = 4096;

pub(super) struct Scheduled {
    pub(super) due: Instant,
    pub(super) token: u64,
    pub(super) previous: Option<String>,
    incremental: Option<Incremental>,
}

impl Scheduled {
    pub(super) fn new(token: u64, delay: Duration) -> Self {
        Self {
            due: Instant::now() + delay,
            token,
            previous: None,
            incremental: None,
        }
    }
}

pub(super) fn capabilities() -> Value {
    json!({
        "dynamicRegistration":false,
        "requests":{"full":{"delta":true},"range":false},
        "formats":["relative"],
        "multilineTokenSupport":false,"overlappingTokenSupport":false,
        "augmentsSyntaxTokens":true,
        "tokenTypes":[
            "namespace","type","class","enum","interface","struct","typeParameter",
            "parameter","variable","property","enumMember","event","function","method",
            "macro","keyword","modifier","comment","string","number","regexp","operator",
            "decorator","label","attribute","builtinType","constParameter","derive",
            "escapeSequence","formatSpecifier","lifetime","selfKeyword","selfTypeKeyword",
            "typeAlias","union","unresolvedReference"
        ],
        "tokenModifiers":["declaration","definition","readonly","static","deprecated",
            "abstract","async","modification","documentation","defaultLibrary","constant",
            "mutable","injected","associated","attribute","macro"]
    })
}

#[derive(Debug)]
pub struct SemanticLegend {
    pub types: Vec<String>,
    pub modifiers: Vec<String>,
}

impl SemanticLegend {
    pub(super) fn parse(value: &Value) -> Option<Self> {
        let names = |field: &str, limit: usize| {
            let entries = value[field].as_array()?;
            if entries.len() > limit {
                return None;
            }
            // Never filter an invalid entry: doing so renumbers later tokens.
            entries
                .iter()
                .map(|v| {
                    v.as_str()
                        .filter(|s| s.len() <= 128 && !s.is_empty())
                        .map(str::to_owned)
                })
                .collect::<Option<Vec<_>>>()
        };
        let types = names("tokenTypes", 65536)?;
        if types.is_empty() {
            return None;
        }
        let modifiers = names("tokenModifiers", 128)?;
        Some(Self { types, modifiers })
    }
}

/// A candidate baseline. The application validates coordinates against the
/// exact document revision before lending it to a subsequent delta request.
#[derive(Clone, Debug)]
pub struct SemanticSnapshot {
    pub result_id: Option<String>,
    pub data: Arc<Vec<[u32; 5]>>,
}

pub(super) enum Incremental {
    Delta(SemanticSnapshot),
    Recovery,
}

pub(super) fn snapshot(
    body: &Value,
    previous: Option<&SemanticSnapshot>,
    incremental: bool,
) -> Option<SemanticSnapshot> {
    // A successful null response clears tokens and the old resultId.
    if body.is_null() {
        return Some(SemanticSnapshot {
            result_id: None,
            data: Arc::default(),
        });
    }
    let result_id = match body.get("resultId") {
        Some(id) if incremental => Some(id.as_str()?)
            .filter(|id| !id.is_empty() && id.len() <= MAX_RESULT_ID)
            .map(str::to_owned),
        _ => None,
    };
    let data = match (body.get("data"), body.get("edits")) {
        (Some(_), None) => Arc::new(decode(body)?),
        (None, Some(edits)) if incremental => delta::apply(&previous?.data, edits.as_array()?)?,
        _ => return None,
    };
    Some(SemanticSnapshot { result_id, data })
}

// Compact the possibly large JSON array on the dispatcher thread before it
// reaches the UI, including all error paths and malformed numeric values.
pub(super) fn decode(body: &Value) -> Option<Vec<[u32; 5]>> {
    let data = body["data"].as_array()?;
    if !data.len().is_multiple_of(5) || data.len() / 5 > MAX_TOKENS {
        return None;
    }
    let mut result = Vec::with_capacity(data.len() / 5);
    for group in data.chunks_exact(5) {
        let mut item = [0u32; 5];
        for (n, src) in item.iter_mut().zip(group) {
            *n = u32::try_from(src.as_u64()?).ok()?;
        }
        result.push(item);
    }
    Some(result)
}

impl Session<'_> {
    pub(super) fn schedule_semantic(
        &mut self,
        token: u64,
        path: PathBuf,
        incremental: Option<Incremental>,
    ) {
        // Full and incremental drafts supersede each other, not diagnostics.
        let mut job = Scheduled::new(token, Duration::from_millis(160));
        job.incremental = incremental;
        self.documents.insert((METHOD, path), job);
    }

    fn document_slots(&self) -> usize {
        MAX_CONCURRENT.saturating_sub(
            self.pending
                .values()
                .filter(|p| {
                    matches!(
                        p.packet["method"].as_str(),
                        Some(
                            METHOD
                                | DELTA
                                | OUTLINE
                                | lens::METHOD
                                | links::METHOD
                                | diagnostics::METHOD
                        )
                    )
                })
                .count(),
        )
    }

    pub(super) fn document_wait(&self, default: Duration) -> Duration {
        if self.sync.is_none() || self.documents.is_empty() || self.document_slots() == 0 {
            return default;
        }
        self.documents
            .values()
            .map(|job| job.due)
            .min()
            .map_or(default, |next| {
                default.min(next.saturating_duration_since(Instant::now()))
            })
    }

    pub(super) fn dispatch_documents(&mut self, now: Instant) -> Result<(), String> {
        if self.sync.is_none() || self.documents.is_empty() {
            return Ok(());
        }
        let slots = self.document_slots();
        for _ in 0..slots {
            let Some(key) = self
                .documents
                .iter()
                .filter(|(_, job)| job.due <= now)
                .min_by_key(|(_, job)| job.due)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            let Scheduled {
                token,
                previous,
                incremental,
                ..
            } = self.documents.remove(&key).unwrap();
            let (method, path) = key;
            let uri = match self.encode_uri(&path) {
                Ok(uri) => uri,
                Err(e) => {
                    (self.notify)(if method == METHOD {
                        Event::SemanticTokens { token, data: None }
                    } else {
                        Event::Reply {
                            token,
                            result: Err(e),
                        }
                    });
                    continue;
                }
            };
            let mut params = json!({"textDocument":{"uri":uri}});
            if let Some(Incremental::Delta(base)) = incremental.as_ref()
                && self.sync.as_ref().is_some_and(|sync| sync.semantic_delta)
                && let Some(id) = base.result_id.as_deref()
                && !id.is_empty()
                && id.len() <= MAX_RESULT_ID
            {
                params["previousResultId"] = Value::String(id.to_owned());
                self.send_request(token, DELTA, params, incremental)?;
                continue;
            }
            if matches!(incremental, Some(Incremental::Recovery))
                && self.sync.as_ref().is_some_and(|sync| sync.semantic)
            {
                self.send_request(token, METHOD, params, incremental)?;
                continue;
            }
            if let Some(id) = previous {
                params["previousResultId"] = Value::String(id);
            }
            self.work(Op::Request(token, method.into(), params))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn automatic_outline_is_debounced_separately_from_tokens_and_manual_requests() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(Vec::new());
        let notify = |e| events.borrow_mut().push(e);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.receive(json!({"id":INIT,"result":{"capabilities":{
            "documentSymbolProvider":true,
            "semanticTokensProvider":{"full":true,"legend":{"tokenTypes":["function"],"tokenModifiers":[]}}
        }}})).unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        assert!(matches!(
            events.borrow()[0],
            Event::Features { outline: true, .. }
        ));
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("outline.rs");
        let before = Instant::now();
        s.work(Op::Outline(10, path.clone(), Duration::from_millis(190)))
            .unwrap();
        s.work(Op::Semantic(11, path.clone())).unwrap();
        s.work(Op::Outline(12, path.clone(), Duration::from_millis(190)))
            .unwrap();
        s.dispatch_documents(before).unwrap();
        assert!(rx.try_recv().is_err());
        s.work(Op::Request(20, OUTLINE.into(), json!({"manual":true})))
            .unwrap();
        let manual = rx.try_recv().unwrap();
        assert_eq!(manual["params"]["manual"], true);
        s.dispatch_documents(Instant::now() + Duration::from_secs(1))
            .unwrap();
        let semantic = rx.try_recv().unwrap();
        let auto = rx.try_recv().unwrap();
        assert_eq!(semantic["method"], METHOD);
        assert_eq!(auto["method"], OUTLINE);
        assert_eq!(
            auto["params"],
            json!({"textDocument":{"uri":file_uri(&path).unwrap()}})
        );
        assert!(rx.try_recv().is_err());
        s.work(Op::Cancel(12)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], auto["id"]);
        s.work(Op::Outline(13, path, Duration::from_millis(2200)))
            .unwrap();
        s.dispatch_documents(Instant::now() + Duration::from_secs(1))
            .unwrap();
        s.work(Op::Cancel(13)).unwrap();
        s.dispatch_documents(Instant::now() + Duration::from_secs(3))
            .unwrap();
        assert!(rx.try_recv().is_err());
        for packet in [auto, manual] {
            s.receive(json!({"id":packet["id"],"result":[]})).unwrap();
        }
        assert!(matches!(
            events.borrow().last(),
            Some(Event::Reply {
                token: 20,
                result: Ok(_)
            })
        ));
        assert!(
            !events
                .borrow()
                .iter()
                .any(|e| matches!(e, Event::Reply { token: 10 | 12, .. }))
        );
    }

    #[test]
    fn semantic_capabilities_retain_the_server_legend_and_refresh_all_documents() {
        let (tx, rx) = mpsc::sync_channel(12);
        let events = RefCell::new(Vec::new());
        let notify = |e| events.borrow_mut().push(e);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.initialize(false).unwrap();
        let init = rx.try_recv().unwrap();
        let capabilities = &init["params"]["capabilities"];
        assert_eq!(
            capabilities["textDocument"]["semanticTokens"]["requests"]["full"]["delta"],
            true
        );
        assert_eq!(
            capabilities["workspace"]["semanticTokens"]["refreshSupport"],
            true
        );
        s.receive(json!({"id":INIT,"result":{"capabilities":{"semanticTokensProvider":{
            "legend":{"tokenTypes":["method","parameter"],"tokenModifiers":["static","readonly"]},
            "full":{"delta":true}
        }}}})).unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        assert!(
            matches!(&events.borrow()[0],Event::Features{semantic:Some(legend),..}
            if legend.types==["method","parameter"] && legend.modifiers==["static","readonly"])
        );
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("example.rs");
        s.work(Op::Semantic(90, path.clone())).unwrap();
        s.work(Op::Cancel(90)).unwrap();
        let future = Instant::now() + Duration::from_secs(2);
        s.dispatch_documents(future).unwrap();
        assert!(rx.try_recv().is_err());
        s.work(Op::Semantic(91, path.clone())).unwrap();
        s.dispatch_documents(future).unwrap();
        let first = rx.try_recv().unwrap();
        assert_eq!(first["method"], METHOD);
        assert_eq!(
            first["params"],
            json!({"textDocument":{"uri":file_uri(&path).unwrap()}})
        );
        s.work(Op::Cancel(91)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "$/cancelRequest");
        s.receive(json!({"id":first["id"],"result":{"data":[0,0,4,0,0]}}))
            .unwrap();
        assert!(
            !events
                .borrow()
                .iter()
                .any(|e| matches!(e, Event::SemanticTokens { .. }))
        );
        s.receive(json!({"method":"workspace/semanticTokens/refresh","id":"refresh"}))
            .unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            json!({"jsonrpc":"2.0","id":"refresh","result":null})
        );
        assert!(matches!(
            events.borrow().last(),
            Some(Event::RefreshSemanticTokens)
        ));
        s.work(Op::Semantic(92, path)).unwrap();
        s.dispatch_documents(future).unwrap();
        let next = rx.try_recv().unwrap();
        s.receive(json!({"id":next["id"],"result":{"data":[1,0,1,0,2]}}))
            .unwrap();
        assert!(
            matches!(events.borrow().last(),Some(Event::SemanticTokens{token:92,data:Some(rows)}) if rows.data.as_slice()==[[1,0,1,0,2]])
        );
    }

    #[test]
    fn invalid_semantic_streams_and_range_only_providers_are_rejected() {
        assert!(decode(&json!({"data":[1,0]})).is_none());
        assert!(decode(&json!({"data":[1,2,3,-1,0]})).is_none());
        assert!(decode(&json!({"data":[0,0,0,0,4294967296u64]})).is_none());
        assert!(
            SemanticLegend::parse(&json!({"tokenTypes":[null,"class"],"tokenModifiers":[]}))
                .is_none()
        );
        let options =
            SyncOptions::from_server(&json!({"semanticTokensProvider":{"range":true}})).unwrap();
        assert!(options.unsupported(METHOD).is_some());
    }
}
