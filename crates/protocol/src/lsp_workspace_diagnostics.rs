//! Workspace pull reports share the document diagnostics decoder.
#[cfg(test)]
use super::file_uri;
use super::{
    Event, Op, Session, UriFlavor,
    diagnostics::{self, Report},
    json_size,
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(test)]
#[path = "lsp_workspace_diagnostics_tests.rs"]
mod tests;

pub(super) const METHOD: &str = "workspace/diagnostic";
const PREFIX: &str = "devet-workspace-diagnostics-";
const MAX_FILES: usize = 4096;
const MAX_ISSUES: usize = 32768;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const DELAY: Duration = Duration::from_millis(450);
const LIMIT: &str = "Workspace diagnostic report is too large";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub version: Option<i64>,
    pub report: Report,
}

fn key(path: &Path, flavor: UriFlavor) -> PathBuf {
    if cfg!(windows) && flavor == UriFlavor::Host {
        // The URI decoder already requires Unicode and a local drive.
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_owned()
    }
}

fn path(item: &Value, flavor: UriFlavor) -> Result<PathBuf, String> {
    item["uri"]
        .as_str()
        .and_then(|uri| flavor.decode_uri(uri))
        .ok_or_else(|| "Workspace diagnostics require local document URIs".into())
}

fn params(previous: Vec<(PathBuf, String)>, flavor: UriFlavor) -> Result<Value, String> {
    let mut remaining = MAX_BYTES;
    let mut entries = Vec::new();
    for (file, value) in previous {
        let uri = flavor.encode_path(&file)?;
        remaining = remaining
            .checked_sub(uri.len() + value.len())
            .ok_or(LIMIT)?;
        entries.push(json!({ "uri":uri, "value":value }));
    }
    let mut params = json!({});
    params["previousResultIds"] = Value::Array(entries);
    Ok(params)
}

#[cfg(test)]
pub(super) fn validate_request(params: &Value) -> Result<(), String> {
    validate_request_for(params, UriFlavor::Host)
}

pub(super) fn validate_request_for(params: &Value, flavor: UriFlavor) -> Result<(), String> {
    let entries = params["previousResultIds"]
        .as_array()
        .filter(|v| v.len() <= MAX_FILES)
        .ok_or("Invalid previous workspace diagnostic results")?;
    json_size(params, MAX_BYTES).ok_or(LIMIT)?;
    diagnostics::id(&params["identifier"])?;
    let mut seen = HashSet::new();
    for item in entries {
        diagnostics::id(&item["value"])?.ok_or("Missing previous diagnostic result ID")?;
        if !seen.insert(key(&path(item, flavor)?, flavor)) {
            return Err("Duplicate previous workspace diagnostic result".into());
        }
    }
    Ok(())
}

pub(super) fn fits(params: &Value) -> bool {
    json_size(params, MAX_BYTES).is_some()
}

#[derive(Default)]
struct Budget {
    bytes: usize,
    issues: usize,
    paths: HashSet<PathBuf>,
}

impl Budget {
    // Validate borrowed JSON in the dispatcher. Only the consumer decoding
    // the completed batch needs a copy of the opaque diagnostic payload.
    fn visit(
        &mut self,
        value: &Value,
        flavor: UriFlavor,
        mut emit: impl FnMut(PathBuf, Option<i64>, Option<&str>, Option<&Value>),
    ) -> Result<(), String> {
        let entries = value["items"]
            .as_array()
            .ok_or("Expected workspace diagnostic items")?;
        if entries.len() > MAX_FILES - self.paths.len() {
            return Err(LIMIT.into());
        }
        self.bytes += json_size(value, MAX_BYTES - self.bytes).ok_or(LIMIT)?;
        for item in entries {
            let file = path(item, flavor)?;
            if !self.paths.insert(key(&file, flavor)) {
                return Err("Duplicate document in workspace diagnostics".into());
            }
            let version = if item["version"].is_null() {
                None
            } else {
                Some(
                    item["version"]
                        .as_i64()
                        .filter(|&n| i32::try_from(n).is_ok())
                        .ok_or("Invalid workspace diagnostic document version")?,
                )
            };
            let (id, items) = diagnostics::workspace_body(item)?;
            if let Some(values) = items.and_then(Value::as_array) {
                self.issues += values.len();
                if self.issues > MAX_ISSUES {
                    return Err(LIMIT.into());
                }
            }
            emit(file, version, id, items);
        }
        Ok(())
    }
}

/// Decode all or nothing. The application checks the workspace root, live
/// versions and the cache corresponding to each "unchanged" result.
pub fn decode(value: &Value) -> Result<Vec<Entry>, String> {
    decode_for(value, UriFlavor::Host)
}

/// Decode workspace diagnostic entries using `flavor` for document URIs.
pub fn decode_for(value: &Value, flavor: UriFlavor) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    Budget::default().visit(value, flavor, |path, version, id, items| {
        entries.push(Entry {
            path,
            version,
            report: Report {
                result_id: id.map(str::to_owned),
                items: items.cloned(),
                related: Vec::new(),
            },
        });
    })?;
    Ok(entries)
}

/// The lifetime of a batch is exactly one wire request, not its user token.
#[derive(Default)]
pub(super) struct Batch {
    budget: Budget,
    flavor: UriFlavor,
    items: Vec<Value>,
    chunks: usize,
}

impl Batch {
    pub(super) fn start(packet: &mut Value, id: u64, flavor: UriFlavor) -> Box<Self> {
        packet["params"]["partialResultToken"] = Value::String(format!("{PREFIX}{id}"));
        Box::new(Self {
            flavor,
            ..Self::default()
        })
    }

    fn append(&mut self, mut value: Value) -> Result<(), String> {
        self.chunks += 1;
        // Allow one progress message per file plus a final result, even if
        // empty chunks are sent repeatedly.
        if self.chunks > MAX_FILES + 1 {
            return Err(LIMIT.into());
        }
        self.budget.visit(&value, self.flavor, |_, _, _, _| {})?;
        if let Value::Array(mut items) = value["items"].take() {
            self.items.append(&mut items);
        }
        Ok(())
    }

    pub(super) fn finish(mut self: Box<Self>, value: Value) -> Result<Value, String> {
        self.append(value)?;
        let mut result = json!({});
        result["items"] = Value::Array(self.items);
        Ok(result)
    }
}

pub(super) struct Scheduled {
    pub(super) token: u64,
    due: Instant,
    previous: Vec<(PathBuf, String)>,
}

impl Session<'_> {
    pub(super) fn cancel_workspace(&mut self) -> Result<(), String> {
        self.workspace = None;
        self.queue
            .retain(|op| !matches!(op, Op::Request(_, method, _) if method == METHOD));
        if let Some((&id, _)) = self.pending.iter().find(|(_, p)| p.workspace.is_some()) {
            self.pending.remove(&id);
            self.notice("$/cancelRequest", json!({"id":id}))?;
        }
        Ok(())
    }

    pub(super) fn schedule_workspace(
        &mut self,
        token: u64,
        previous: Vec<(PathBuf, String)>,
    ) -> Result<(), String> {
        self.cancel_workspace()?;
        let mut remaining = MAX_BYTES;
        if previous.len() > MAX_FILES
            || previous.iter().any(|(file, id)| {
                let n = file.as_os_str().len();
                if n > 16384 || id.len() > diagnostics::MAX_ID || n + id.len() > remaining {
                    return true;
                }
                remaining -= n + id.len();
                false
            })
        {
            (self.notify)(Event::Reply {
                token,
                result: Err(LIMIT.into()),
            });
        } else {
            self.workspace = Some(Scheduled {
                token,
                previous,
                due: Instant::now() + DELAY,
            });
        }
        Ok(())
    }

    pub(super) fn workspace_wait(&self, wait: Duration) -> Duration {
        if self.sync.is_some()
            && let Some(job) = &self.workspace
        {
            wait.min(job.due.saturating_duration_since(Instant::now()))
        } else {
            wait
        }
    }

    pub(super) fn dispatch_workspace(&mut self, now: Instant) -> Result<(), String> {
        if self.sync.is_some()
            && let Some(job) = self.workspace.take_if(|job| job.due <= now)
        {
            match params(job.previous, self.uri_flavor) {
                Ok(params) => self.work(Op::Request(job.token, METHOD.to_owned(), params))?,
                Err(error) => (self.notify)(Event::Reply {
                    token: job.token,
                    result: Err(error),
                }),
            }
        }
        Ok(())
    }

    pub(super) fn workspace_progress(&mut self, params: &mut Value) -> Result<(), String> {
        let Some(id) = params["token"]
            .as_str()
            .and_then(|s| s.strip_prefix(PREFIX))
            .and_then(|s| s.parse::<u64>().ok())
        else {
            return Ok(());
        };
        let Some(pending) = self.pending.get_mut(&id) else {
            return Ok(());
        };
        if pending.retry_at.is_some()
            || pending.packet["params"]["partialResultToken"] != params["token"]
        {
            return Ok(());
        }
        let Some(batch) = &mut pending.workspace else {
            return Ok(());
        };
        if matches!(
            params["value"]["kind"].as_str(),
            Some("begin" | "report" | "end")
        ) {
            // A workDone progress stream is independent of partial results.
            return Ok(());
        }
        if let Err(error) = batch.append(params["value"].take()) {
            let failed = self.pending.remove(&id).unwrap();
            self.notice("$/cancelRequest", json!({"id":id}))?;
            self.publish(failed, Err(error));
        }
        Ok(())
    }
}
