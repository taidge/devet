//! Per-provider workspace pulls. A workspace response can be incremental:
//! only a full report for a URI replaces it, never omission from a chunk.
use super::*;
use crate::lsp::workspace_diagnostics;

const MAX_FILES: usize = 4096;
const MAX_ITEMS: usize = 32_768;
const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct Saved {
    pub(super) batch: Batch,
    result_id: Option<String>,
    token: u64,
    bytes: usize,
}

pub(super) struct Pending {
    pub(super) token: u64,
    root: PathBuf,
    // The exact IDs offered to this provider, never document result IDs.
    pub(super) previous: BTreeMap<PathBuf, String>,
    documents: HashMap<PathBuf, (u64, u64, Option<i64>)>,
}

impl Source {
    fn empty(&self) -> bool {
        self.pull.is_none() && self.push.is_none() && self.workspace.is_none()
    }
}

impl Reports {
    fn cancel_workspace(&mut self, server: &Session) -> bool {
        if let Some(request) = self.workspaces.remove(&server.id) {
            server.client.cancel(request.token);
            return true;
        }
        false
    }

    pub(in crate::app::services) fn defer_workspace(&mut self, server: &Session) {
        if self.cancel_workspace(server) || server.inter_file {
            self.deferred.insert(server.id);
        }
    }

    pub(in crate::app::services) fn invalidate_workspace_path(&mut self, path: &Path) -> bool {
        let Some(sources) = self.sources.get_mut(path) else {
            return false;
        };
        let mut dirty = false;
        sources.retain(|_, source| {
            dirty |= source.workspace.take().is_some();
            !source.empty()
        });
        if sources.is_empty() {
            self.sources.remove(path);
        }
        dirty
    }

    fn forget_workspace(&mut self, session: u64, path: &Path) -> bool {
        let Some(owners) = self.sources.get_mut(path) else {
            return false;
        };
        let Some(source) = owners.get_mut(&session) else {
            return false;
        };
        let removed = source.workspace.take().is_some();
        if source.empty() {
            owners.remove(&session);
        }
        if owners.is_empty() {
            self.sources.remove(path);
        }
        removed
    }

    fn cached(&self, session: u64) -> impl Iterator<Item = (&PathBuf, &Saved)> {
        self.sources.iter().filter_map(move |(path, sources)| {
            Some((path, sources.get(&session)?.workspace.as_ref()?))
        })
    }

    fn previous(&self, session: u64) -> BTreeMap<PathBuf, String> {
        let mut previous = BTreeMap::new();
        // Leave room for the provider identifier and protocol envelope. Fall
        // back to one full request if JSON escaping would exhaust the limit.
        let mut bytes = 64 * 1024;
        for (path, saved) in self.cached(session) {
            let Some(id) = &saved.result_id else { continue };
            let Ok(uri) = Url::from_file_path(path) else {
                continue;
            };
            bytes += 64 + uri.as_str().len() + 6 * id.len();
            if bytes > MAX_BYTES || previous.len() == MAX_FILES {
                return BTreeMap::new();
            }
            previous.insert(path.clone(), id.clone());
        }
        previous
    }

    // Partial responses over time must not make the cache unbounded. Drop
    // least recently confirmed files together with their previous IDs.
    fn bound_workspace(&mut self, session: u64) -> bool {
        let mut count = 0;
        let mut bytes = 0;
        let mut order = Vec::new();
        for (path, entry) in self.cached(session) {
            let items = entry.batch.entries.len();
            bytes += entry.bytes;
            count += items;
            order.push((entry.token, path, items, entry.bytes));
        }
        if order.len() <= MAX_FILES && count <= MAX_ITEMS && bytes <= MAX_BYTES {
            return false;
        }
        order.sort_unstable();
        let mut files = order.len();
        let mut remove: Vec<PathBuf> = Vec::new();
        for (_, path, n, size) in order {
            if files <= MAX_FILES && count <= MAX_ITEMS && bytes <= MAX_BYTES {
                break;
            }
            remove.push(path.clone());
            files -= 1;
            count -= n;
            bytes -= size;
        }
        for path in remove {
            self.forget_workspace(session, &path);
        }
        true
    }
}

#[cfg(test)]
#[test]
fn evicting_old_workspace_ids_preserves_push_and_other_providers() {
    let path = PathBuf::from("first.rs");
    let saved = |token: u64| Saved {
        batch: Batch::new(json!([]), None),
        result_id: Some(token.to_string()),
        token,
        bytes: MAX_BYTES / 2 + 1,
    };
    let mut reports = Reports::default();
    let sources = reports.sources.entry(path.clone()).or_default();
    let first = sources.entry(11).or_default();
    first.workspace = Some(saved(1));
    first.push = Some(Batch::new(json!([]), None));
    sources.entry(12).or_default().workspace = Some(saved(2));
    reports
        .sources
        .entry("last.rs".into())
        .or_default()
        .entry(11)
        .or_default()
        .workspace = Some(saved(3));
    assert!(reports.bound_workspace(11));
    assert!(!reports.bound_workspace(11));
    assert!(reports.sources[&path][&11].workspace.is_none());
    assert!(reports.sources[&path][&11].push.is_some());
    assert!(reports.sources[&path][&12].workspace.is_some());
    assert_eq!(reports.cached(11).next().unwrap().1.token, 3);
}

impl App {
    pub(in crate::app::services) fn pull_workspaces(
        &mut self,
        only: Option<u64>,
        force: bool,
    ) -> usize {
        let s = &mut self.services;
        let mut sent = 0;
        let mut changed = false;
        for server in s.servers.values() {
            let id = server.id;
            if only.is_some_and(|sid| sid != id) {
                continue;
            }
            s.reports.cancel_workspace(server);
            s.reports.deferred.remove(&id);
            if !server.workspace_diagnostics || server.state != "Ready" {
                let paths: Vec<_> = s.reports.cached(id).map(|(p, _)| p.clone()).collect();
                for path in paths {
                    changed |= s.reports.forget_workspace(id, &path);
                }
                continue;
            }
            let previous = if force {
                BTreeMap::new()
            } else {
                s.reports.previous(id)
            };
            // If a tab opened before its old preview was released, the
            // published tab takes precedence for this path.
            let drafts = Services::drafts(s.references.as_ref(), s.hierarchy.as_ref());
            let documents = drafts
                .into_iter()
                .rev()
                .flatten()
                .chain(self.tabs.docs.iter())
                .filter_map(|doc| {
                    let path = doc.path.as_ref()?;
                    let version = s
                        .tracked
                        .get(&doc.id)
                        .filter(|f| f.path == *path && f.revision == doc.revision)
                        .filter(|f| s.servers.get(&f.language).is_some_and(|it| it.id == id))
                        .map(|f| f.version);
                    Some((path.clone(), (doc.id, doc.revision, version)))
                })
                .collect();
            let token = background_token();
            server.client.workspace_diagnostics(
                token,
                previous
                    .iter()
                    .map(|(path, value)| (path.clone(), value.clone()))
                    .collect(),
            );
            s.reports.workspaces.insert(
                id,
                Pending {
                    token,
                    previous,
                    documents,
                    root: self.root.clone(),
                },
            );
            sent += 1;
        }
        if changed {
            self.rebuild_reports();
        }
        sent
    }

    /// Some(None) is a current disk report, None means the owner, version
    /// or buffer changed while the query was in flight.
    fn workspace_version(
        &self,
        request: &Pending,
        path: &Path,
        version: Option<i64>,
    ) -> Option<Option<(u64, i64)>> {
        let Some(doc) = self.report_document(path) else {
            return (version.is_none() && !request.documents.contains_key(path)).then_some(None);
        };
        let id = doc.id;
        let &(original, revision, sent) = request.documents.get(path)?;
        if id != original
            || revision != doc.revision
            || doc.search_config().is_some()
            || version.is_some() && version != sent
            || version.is_none() && doc.dirty()
        {
            return None;
        }
        if let Some(v) = sent {
            let f = self.services.tracked.get(&id)?;
            if f.version != v || f.path != path || f.revision != revision {
                return None;
            }
        }
        Some(sent.map(|v| (id, v)))
    }

    pub(super) fn workspace_report_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        let reports = &mut self.services.reports;
        if reports
            .workspaces
            .get(&session)
            .is_none_or(|p| p.token != token)
        {
            return false;
        }
        let request = reports.workspaces.remove(&session).unwrap();
        if request.root != self.root
            || !self
                .services
                .servers
                .values()
                .any(|s| s.id == session && s.state == "Ready" && s.workspace_diagnostics)
        {
            return true;
        }
        let entries = match result
            .as_ref()
            .map_err(Clone::clone)
            .and_then(workspace_diagnostics::decode)
        {
            Ok(entries) => entries,
            Err(error) => {
                if self.ui.tools.panel_kind.get_untracked() == "problems" {
                    self.status(format!("Could not refresh workspace diagnostics · {error}"));
                }
                return true;
            }
        };
        let Ok(root) = dunce::canonicalize(&self.root) else {
            return true;
        };
        let mut refresh = false;
        let mut changed = false;
        for entry in entries {
            let Some(path) = self.report_path(entry.path) else {
                continue;
            };
            let Some(document) = self.workspace_version(&request, &path, entry.version) else {
                continue;
            };
            if !path.is_absolute()
                || !dunce::canonicalize(&path).is_ok_and(|p| p.starts_with(&root) && p.is_file())
            {
                changed |= self.services.reports.forget_workspace(session, &path);
                continue;
            }
            let r = &mut self.services.reports;
            let report = entry.report;
            if let Some(items) = report.items {
                if items.as_array().is_some_and(Vec::is_empty) && report.result_id.is_none() {
                    changed |= r.forget_workspace(session, &path);
                    continue;
                }
                let bytes = serde_json::to_vec(&items).map_or(MAX_BYTES, |v| v.len())
                    + path.as_os_str().len()
                    + report.result_id.as_ref().map_or(0, String::len);
                let source = r
                    .sources
                    .entry(path)
                    .or_default()
                    .entry(session)
                    .or_default();
                source.workspace = Some(Saved {
                    batch: Batch::new(items, document),
                    result_id: report.result_id,
                    token,
                    bytes,
                });
                changed = true;
            } else if let Some(saved) = r
                .sources
                .get_mut(&path)
                .and_then(|m| m.get_mut(&session))
                .and_then(|s| s.workspace.as_mut())
                && saved.result_id.is_some()
                && saved.result_id.as_ref() == request.previous.get(&path)
            {
                saved.bytes -= saved.result_id.as_ref().map_or(0, String::len);
                saved.bytes += report.result_id.as_ref().map_or(0, String::len);
                saved.result_id = report.result_id;
                saved.token = token;
                changed |= saved.batch.document != document;
                saved.batch.document = document;
            } else {
                // Do not fabricate diagnostics for an unknown unchanged ID.
                // Retry without IDs at most once, never on an empty baseline.
                refresh |= !request.previous.is_empty();
            }
        }
        changed |= self.services.reports.bound_workspace(session);
        if refresh {
            self.pull_workspaces(Some(session), true);
        }
        if changed {
            self.rebuild_reports();
            self.render(false);
        }
        true
    }
}
