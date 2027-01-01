//! Session-scoped DAP source handles. Keep the adapter's original Source
//! object (including adapterData) private. A positive reference is never
//! resolved from a local path, even if the adapter supplies one.
use super::*;
use std::collections::BTreeSet;
#[cfg(test)]
#[path = "dap_script_tests.rs"]
mod tests;

const TIMEOUT: Duration = Duration::from_secs(5);
const ITEM_LIMIT: usize = 4096;
const SOURCE_LIMIT: usize = 64 * 1024;
const METADATA_LIMIT: usize = 8 * 1024 * 1024;
const CONTENT_LIMIT: usize = 4 * 1024 * 1024;
const TRUNCATED: &str = "Loaded sources exceeded the list or metadata limit";
const INVALIDATED: &str = "Source changed or was removed. Select it again.";

pub(super) struct Read {
    token: u64,
    reference: i64,
    since: Instant,
}

#[derive(Clone, PartialEq, Eq)]
struct Entry {
    script: Script,
    raw: Arc<Value>,
    bytes: usize,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Id {
    Reference(i64),
    Local(PathBuf),
}

impl Id {
    fn for_script(script: &Script) -> Option<Self> {
        if script.reference > 0 {
            return Some(Self::Reference(script.reference));
        }
        let path = script.path.as_ref()?;
        #[cfg(windows)]
        let path = PathBuf::from(path.to_string_lossy().replace('/', "\\").to_lowercase());
        Some(Self::Local(path.clone()))
    }
}

#[derive(Default)]
struct Store {
    entries: BTreeMap<Id, Entry>,
    bytes: usize,
}

impl Store {
    fn remove(&mut self, id: &Id) {
        if let Some(old) = self.entries.remove(id) {
            self.bytes -= old.bytes;
        }
    }
    fn insert(&mut self, id: Id, entry: Entry) -> bool {
        let old = self.entries.get(&id);
        let size = self.bytes + entry.bytes - old.map_or(0, |o| o.bytes);
        if size > METADATA_LIMIT || (old.is_none() && self.entries.len() >= ITEM_LIMIT) {
            return false;
        }
        self.entries.insert(id, entry);
        self.bytes = size;
        true
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    list: Store,
    frames: Store,
    console: Store,
    // Events observed since the latest loadedSources request supersede
    // that snapshot, even for a source which was never in the old list.
    touched: BTreeSet<Id>,
    asked: bool,
}

fn local_path(root: &Path, path: &str) -> Option<PathBuf> {
    let path = if path
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
    {
        let url = url::Url::parse(path).ok()?;
        if url.host_str().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path().starts_with("//")
        {
            return None;
        }
        url.to_file_path().ok()?
    } else {
        if path.contains("://")
            || path.starts_with("//")
            || path.starts_with(r"\\") && !path.starts_with(r"\\?\")
        {
            return None;
        }
        if !path.starts_with(r"\\?\")
            && path
                .split_once(':')
                .is_some_and(|(prefix, _)| prefix.len() != 1)
        {
            return None;
        }
        root.join(path)
    };
    (!path.to_string_lossy().chars().any(char::is_control)).then_some(path)
}

pub(super) fn metadata(root: &Path, raw: &Value) -> Script {
    let reference = match &raw["sourceReference"] {
        Value::Null => 0,
        n => match n.as_i64() {
            Some(v) if v >= 0 => v,
            // Malformed adapter references must not become local paths.
            _ => return Script::default(),
        },
    };
    let path = raw["path"]
        .as_str()
        .filter(|s| s.len() <= 32768 && !s.trim().is_empty() && !s.contains('\0'))
        .and_then(|path| {
            if reference > 0 {
                Some(PathBuf::from(path))
            } else {
                local_path(root, path)
            }
        });
    Script {
        name: label(&raw["name"]),
        origin: label(&raw["origin"]),
        path,
        reference,
    }
}

fn entry(script: Script, raw: &Value) -> Option<Entry> {
    let bytes = serde_json::to_vec(raw).ok()?.len();
    (bytes <= SOURCE_LIMIT).then(|| Entry {
        script,
        raw: Arc::new(raw.clone()),
        bytes,
    })
}

impl Catalog {
    pub(super) fn console_source(&mut self, script: &Script, raw: &Value) -> bool {
        let id = Id::Reference(script.reference);
        if self
            .console
            .entries
            .get(&id)
            .is_some_and(|v| *v.raw == *raw)
        {
            return true;
        }
        entry(script.clone(), raw).is_some_and(|e| self.console.insert(id, e))
    }

    pub(super) fn clear_frames(&mut self) {
        self.frames = Store::default();
    }
    pub(super) fn frame(&mut self, f: &Frame, raw: &Value) {
        let key = Id::Reference(f.source_reference);
        if self.frames.entries.contains_key(&key) {
            return;
        }
        let script = Script {
            reference: f.source_reference,
            path: f.path.clone(),
            origin: f.origin.clone(),
            name: f.source_name.clone(),
        };
        if let Some(record) = entry(script, raw) {
            self.frames.insert(key, record);
        }
    }
}

impl Session {
    pub(super) fn reset_scripts(&mut self, restarting: bool) {
        let prior = std::mem::take(&mut self.state.scripts);
        self.state.scripts = Scripts {
            supported: prior.supported,
            revision: prior
                .revision
                .saturating_add(u64::from(restarting || !prior.items.is_empty())),
            ..Scripts::default()
        };
        self.cancel_source(Some("Debug session changed"));
        self.pending
            .retain(|_, p| !matches!(p, Pending::Scripts(_)));
        self.sources = Catalog::default();
    }

    pub(super) fn script_capabilities(&mut self, caps: &Value) {
        if let Some(enabled) = caps["supportsLoadedSourcesRequest"].as_bool()
            && self.state.scripts.supported != enabled
        {
            self.state.scripts.supported = enabled;
            self.sources.asked = false;
            if enabled {
                self.auto_scripts()
            } else {
                self.clear_list_query();
                self.state.scripts.error.clear();
            }
        }
    }

    pub(super) fn auto_scripts(&mut self) {
        if self.state.scripts.supported
            && !self.sources.asked
            && !self.ended
            && !self.state.restart_pending
            && matches!(self.state.phase, Phase::Running | Phase::Paused)
        {
            self.request_scripts();
        }
    }

    fn clear_list_query(&mut self) {
        self.sources.touched.clear();
        self.state.scripts.pending = false;
        self.pending
            .retain(|_, p| !matches!(p, Pending::Scripts(_)));
        self.outbox
            .retain(|m| m["type"] != "request" || m["command"] != "loadedSources");
    }

    pub(super) fn request_scripts(&mut self) {
        self.clear_list_query();
        let state = &mut self.state.scripts;
        if self.ended
            || self.state.restart_pending
            || !matches!(self.state.phase, Phase::Running | Phase::Paused)
        {
            state.error = "Wait for a running or paused debug session".into();
            return;
        }
        if !state.supported {
            state.error = "Adapter does not support loadedSources".into();
            return;
        }
        self.sources.asked = true;
        state.pending = true;
        state.error.clear();
        self.request("loadedSources", json!({}), Pending::Scripts(Instant::now()));
    }

    fn publish_scripts(&mut self) {
        let state = &mut self.state.scripts;
        if state
            .items
            .iter()
            .eq(self.sources.list.entries.values().map(|e| &e.script))
        {
            return;
        }
        state.items = Arc::new(
            self.sources
                .list
                .entries
                .values()
                .map(|e| e.script.clone())
                .collect(),
        );
        state.revision = state.revision.saturating_add(1);
    }

    pub(super) fn loaded_event(&mut self, body: &Value) {
        if self.ended || self.state.restart_pending {
            return;
        }
        let raw = &body["source"];
        let script = metadata(&self.launch.root, raw);
        let Some(key) = Id::for_script(&script) else {
            return;
        };
        let remove = match body["reason"].as_str() {
            Some("removed") => true,
            Some("new" | "changed") => false,
            _ => return,
        };
        if self.state.scripts.pending {
            self.sources.touched.insert(key.clone());
            if self.sources.touched.len() > ITEM_LIMIT {
                self.clear_list_query();
                self.state.scripts.error = TRUNCATED.into();
            }
        }
        let mut invalidate = remove || body["reason"] == "changed";
        if remove {
            self.sources.list.remove(&key);
        } else {
            let next = entry(script, raw);
            if next.is_some()
                && self.sources.list.entries.get(&key) == next.as_ref()
                && body["reason"] == "new"
            {
                return;
            }
            invalidate |= next.is_none()
                || self
                    .sources
                    .list
                    .entries
                    .get(&key)
                    .or_else(|| self.sources.frames.entries.get(&key))
                    .or_else(|| self.sources.console.entries.get(&key))
                    != next.as_ref();
            if !next.is_some_and(|next| self.sources.list.insert(key.clone(), next)) {
                self.sources.list.remove(&key);
                self.state.scripts.error = TRUNCATED.into();
            }
        }
        if invalidate && let Id::Reference(reference) = key {
            self.sources.frames.remove(&key);
            self.sources.console.remove(&key);
            if self.state.scripts.loading == Some(reference) {
                self.cancel_source(Some(INVALIDATED));
            }
        }
        self.publish_scripts();
    }

    pub(super) fn loaded_reply(&mut self, since: Instant, result: Result<&Value, &str>) {
        let touched = std::mem::take(&mut self.sources.touched);
        self.state.scripts.pending = false;
        let result = if since.elapsed() >= TIMEOUT {
            Err("Loading sources timed out")
        } else {
            result.and_then(|body| body["sources"].as_array().ok_or("Missing loaded sources"))
        };
        let rows = match result {
            Ok(rows) => rows,
            Err(e) => {
                self.state.scripts.error = e.chars().take(512).collect();
                return;
            }
        };
        let mut next = Store::default();
        for id in &touched {
            if let Some(e) = self.sources.list.entries.get(id) {
                next.insert(id.clone(), e.clone());
            }
        }
        let mut truncated = false;
        for raw in rows {
            let script = metadata(&self.launch.root, raw);
            let Some(id) = Id::for_script(&script) else {
                continue;
            };
            if touched.contains(&id) {
                continue;
            }
            if !entry(script, raw).is_some_and(|e| next.insert(id, e)) {
                truncated = true;
            }
            if next.entries.len() == ITEM_LIMIT && rows.len() > ITEM_LIMIT {
                truncated = true;
                break;
            }
        }
        let mut cancel = false;
        for (id, old) in &self.sources.list.entries {
            if let Id::Reference(reference) = id
                && next.entries.get(id) != Some(old)
            {
                self.sources.frames.remove(id);
                self.sources.console.remove(id);
                cancel |= self.state.scripts.loading == Some(*reference);
            }
        }
        if cancel {
            self.cancel_source(Some(INVALIDATED));
        }
        self.sources.list = next;
        self.state.scripts.error = if truncated {
            TRUNCATED.into()
        } else {
            String::new()
        };
        self.publish_scripts();
    }

    fn return_source(
        &mut self,
        token: u64,
        reference: i64,
        content: Result<String, String>,
        mime: String,
    ) {
        self.state.scripts.loading = None;
        self.state.scripts.reply = Some(Arc::new(ScriptReply {
            token,
            reference,
            content,
            mime,
        }));
    }

    fn cancel_source(&mut self, error: Option<&str>) {
        let mut cancelled = None;
        self.pending.retain(|_, p| match p {
            Pending::Source(req) => {
                cancelled = Some((req.token, req.reference));
                false
            }
            _ => true,
        });
        self.outbox
            .retain(|m| m["type"] != "request" || m["command"] != "source");
        self.state.scripts.loading = None;
        self.state.scripts.reply = None;
        if let Some((token, reference)) = cancelled
            && let Some(error) = error
        {
            self.return_source(token, reference, Err(error.into()), String::new());
        }
    }

    pub(super) fn request_source(&mut self, token: u64, script: Script) {
        self.cancel_source(None);
        let reference = script.reference;
        let id = Id::Reference(reference);
        let entry = [
            &self.sources.list,
            &self.sources.frames,
            &self.sources.console,
        ]
        .into_iter()
        .find_map(|store| store.entries.get(&id).filter(|item| item.script == script));
        let Some(entry) = entry.filter(|_| {
            reference > 0
                && !self.ended
                && !self.state.restart_pending
                && matches!(self.state.phase, Phase::Running | Phase::Paused)
        }) else {
            self.return_source(
                token,
                reference,
                Err("Source reference is unavailable or expired".into()),
                String::new(),
            );
            return;
        };
        let arguments = json!({"source":entry.raw.as_ref(),"sourceReference":reference});
        self.state.scripts.loading = Some(reference);
        self.request(
            "source",
            arguments,
            Pending::Source(Read {
                token,
                reference,
                since: Instant::now(),
            }),
        );
    }

    pub(super) fn source_reply(&mut self, query: Read, result: Result<&Value, &str>) {
        let mut mime = String::new();
        let result = if query.since.elapsed() >= TIMEOUT {
            Err("Loading source timed out")
        } else {
            result.and_then(|body| {
                let content = body["content"].as_str().ok_or("Missing source content")?;
                if content.len() > CONTENT_LIMIT {
                    return Err("Source exceeds the 4 MiB limit");
                }
                if content.contains('\0') {
                    return Err("Binary source cannot be displayed");
                }
                mime = label(&body["mimeType"]);
                Ok(content)
            })
        };
        self.return_source(
            query.token,
            query.reference,
            result
                .map(str::to_owned)
                .map_err(|s| s.chars().take(512).collect()),
            mime,
        );
    }

    pub(super) fn scripts_tick(&mut self) -> bool {
        if !self.state.scripts.pending && self.state.scripts.loading.is_none() {
            return false;
        }
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&seq, p)| match p {
                Pending::Scripts(t) | Pending::Source(Read { since: t, .. })
                    if t.elapsed() >= TIMEOUT =>
                {
                    Some(seq)
                }
                _ => None,
            })
            .collect();
        for seq in &expired {
            match self.pending.remove(seq) {
                Some(Pending::Scripts(t)) => self.loaded_reply(t, Err("Loading sources timed out")),
                Some(Pending::Source(r)) => self.source_reply(r, Err("Loading source timed out")),
                _ => {}
            }
        }
        !expired.is_empty()
    }
}
