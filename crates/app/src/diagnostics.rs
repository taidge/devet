//! Push and pull reports have separate lifetimes. An empty result clears
//! only its own channel. Keep opaque LSP data for version-matched quick fixes.
use super::*;
use crate::{
    lsp::diagnostics::{self, Report},
    problems::Issue,
};
use semantic::background_token;
use serde_json::Value;
#[path = "workspace_diagnostic_reports.rs"]
mod workspace_reports;

#[derive(Default)]
pub(super) struct Reports {
    sources: BTreeMap<PathBuf, BTreeMap<u64, Source>>,
    pending: HashMap<u64, Pending>,
    workspaces: HashMap<u64, workspace_reports::Pending>,
    deferred: HashSet<u64>,
    pub(super) rows: Vec<Issue>,
}
#[derive(Default)]
struct Source {
    push: Option<Batch>,
    pull: Option<Batch>,
    workspace: Option<workspace_reports::Saved>,
    result_id: Option<String>,
    received: u64,
}

struct Batch {
    document: Option<(u64, i64)>,
    entries: Vec<(Diagnostic, Value)>,
}

impl Batch {
    fn new(items: Value, document: Option<(u64, i64)>) -> Self {
        let mut entries = vec![];
        if let Value::Array(values) = items {
            for value in values.into_iter().take(4096) {
                if let Some(d) = language::diagnostic(&value) {
                    entries.push((d, value))
                }
            }
        }
        Self { document, entries }
    }
}
struct Pending {
    session: u64,
    token: u64,
    path: PathBuf,
    version: i64,
    previous: Option<String>,
}

impl Source {
    fn batches(&self) -> impl Iterator<Item = &Batch> {
        [
            self.pull.as_ref(),
            self.push.as_ref(),
            self.workspace.as_ref().map(|s| &s.batch),
        ]
        .into_iter()
        .flatten()
    }

    fn apply(
        &mut self,
        token: u64,
        report: Report,
        document: Option<(u64, i64)>,
        previous: Option<&str>,
    ) -> bool {
        if self.received > token {
            return false;
        }
        if let Some(items) = report.items {
            self.pull = Some(Batch::new(items, document));
        } else {
            if previous.is_none() || previous != self.result_id.as_deref() {
                return false;
            }
            let Some(batch) = &mut self.pull else {
                return false;
            };
            batch.document = document;
        }
        self.result_id = report.result_id;
        self.received = token;
        true
    }
}

impl Reports {
    pub(super) fn cancel(&mut self, s: &Session, id: u64) {
        if let Some(p) = self.pending.remove(&id) {
            s.client.cancel(p.token)
        }
    }
    pub(super) fn remove(&mut self, path: &Path) -> bool {
        self.sources.remove(path).is_some()
    }
    pub(super) fn schedule(&mut self, s: &Session, id: u64, file: &Synced, force: bool) {
        self.cancel(s, id);
        if !s.can_pull || s.state != "Ready" {
            return;
        }
        let previous = if force {
            None
        } else {
            self.sources
                .get(&file.path)
                .and_then(|m| m.get(&s.id))
                .and_then(|b| b.result_id.clone())
        };
        let token = background_token();
        s.client
            .pull_diagnostics(token, &file.path, previous.clone());
        self.pending.insert(
            id,
            Pending {
                token,
                session: s.id,
                path: file.path.clone(),
                version: file.version,
                previous,
            },
        );
    }
}

fn local(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

fn issue(path: &Path, d: &Diagnostic, raw: &Value, root: &Path) -> Issue {
    let source = d.source.clone();
    let code = match &raw["code"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let code = code.chars().filter(|c| !c.is_control()).take(128).collect();
    let related = raw["relatedInformation"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .filter_map(|r| {
            let at = language::definitions(&r["location"]).into_iter().next()?;
            if !local(&at.path, root) {
                return None;
            }
            Some((at, r["message"].as_str()?.to_owned()))
        })
        .collect();
    Issue {
        at: Location {
            path: path.to_owned(),
            line: d.line,
            column: d.column,
        },
        end: (d.end_line, d.end_column),
        severity: d.severity,
        message: d.message.clone(),
        source,
        code,
        related,
    }
}

impl App {
    pub(super) fn pull_one(&mut self, id: u64, force: bool) {
        let s = &mut self.services;
        if let Some(f) = s.tracked.get(&id)
            && let Some(session) = s.servers.get(&f.language)
        {
            s.reports.schedule(session, id, f, force);
        }
    }

    pub(in crate::app) fn pull_reports(&mut self, session: Option<u64>, force: bool) {
        let count = self.pull_documents(session, force);
        let workspaces = self.pull_workspaces(session, force);
        if force {
            self.status(if count == 0 && workspaces == 0 {
                "No pull diagnostics provider · Push and task results retained".into()
            } else if workspaces == 0 {
                format!("Requested diagnostics for {count} open documents")
            } else {
                format!("Requested diagnostics · {count} open documents · {workspaces} workspace providers")
            });
        }
    }

    pub(super) fn pull_documents(&mut self, session: Option<u64>, force: bool) -> usize {
        let s = &mut self.services;
        let mut count = 0;
        for (&id, file) in &s.tracked {
            if let Some(server) = s.servers.get(&file.language)
                && session.is_none_or(|sid| sid == server.id)
                && server.can_pull
                && server.state == "Ready"
            {
                s.reports.schedule(server, id, file, force);
                count += 1;
            }
        }
        count
    }

    pub(super) fn retire_reports(&mut self, session: u64) {
        let r = &mut self.services.reports;
        r.workspaces.remove(&session);
        r.deferred.remove(&session);
        r.pending.retain(|_, p| p.session != session);
        r.sources.retain(|_, m| {
            m.remove(&session);
            !m.is_empty()
        });
        self.rebuild_reports()
    }
    pub(super) fn forget_reports(&mut self, from: &Path) {
        let s = &mut self.services;
        s.reports.sources.retain(|p, _| !p.starts_with(from));
        for (&id, f) in &s.tracked {
            if f.path.starts_with(from)
                && let Some(server) = s.servers.get(&f.language)
            {
                s.reports.cancel(server, id)
            }
        }
        self.pull_workspaces(None, false);
        self.rebuild_reports()
    }

    fn report_document(&self, path: &Path) -> Option<&Document> {
        self.tabs
            .docs
            .iter()
            .chain(self.services.preview_documents())
            .find(|d| {
                d.path.as_deref().is_some_and(|p| {
                    p == path
                        || cfg!(windows) && p.as_os_str().eq_ignore_ascii_case(path.as_os_str())
                })
            })
    }

    fn report_path(&self, path: PathBuf) -> Option<PathBuf> {
        let path = self
            .report_document(&path)
            .and_then(|d| d.path.clone())
            .unwrap_or(path);
        local(&path, &self.root).then_some(path)
    }

    pub(super) fn pushed_report(
        &mut self,
        session: u64,
        path: PathBuf,
        version: Option<i64>,
        items: Value,
    ) {
        if !items.is_array()
            || !self
                .services
                .servers
                .values()
                .any(|s| s.id == session && s.state != "Stopped")
        {
            return;
        }
        let Some(path) = self.report_path(path) else {
            return;
        };
        let mut document = None;
        if let Some((&id, f)) = self.services.tracked.iter().find(|(_, f)| f.path == path) {
            if self.services.session(id).is_none_or(|s| s.id != session)
                || version.is_some_and(|v| v != f.version)
                || self
                    .language_document(id)
                    .is_none_or(|d| d.revision != f.revision || d.path.as_ref() != Some(&path))
            {
                return;
            }
            document = Some((id, f.version));
        } else if version.is_some() {
            // A versioned push for a tab that has already closed is stale.
            return;
        }
        let batch = Batch::new(items, document);
        let sources = self
            .services
            .reports
            .sources
            .entry(path.clone())
            .or_default();
        let source = sources.entry(session).or_default();
        source.push = (!batch.entries.is_empty()).then_some(batch);
        if source.push.is_none() && source.pull.is_none() && source.workspace.is_none() {
            sources.remove(&session);
        }
        if sources.is_empty() {
            self.services.reports.sources.remove(&path);
        }
        self.rebuild_reports();
        self.render(false);
    }

    pub(super) fn diagnostic_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        if self.workspace_report_reply(session, token, result) {
            return true;
        }
        let Some(id) = self
            .services
            .reports
            .pending
            .iter()
            .find(|(_, p)| p.session == session && p.token == token)
            .map(|(&id, _)| id)
        else {
            return false;
        };
        let p = self.services.reports.pending.remove(&id).unwrap();
        if self
            .services
            .session(id)
            .is_none_or(|s| s.id != session || s.state != "Ready")
            || self
                .services
                .tracked
                .get(&id)
                .is_none_or(|f| f.path != p.path || f.version != p.version)
            || self.language_document(id).is_none_or(|d| {
                d.path.as_ref() != Some(&p.path)
                    || d.revision != self.services.tracked[&id].revision
            })
        {
            return true;
        }
        // Inter-file changes wait for the first current, debounced document
        // pull instead of rebuilding thousands of previous IDs per keystroke.
        if self.services.reports.deferred.remove(&session) {
            self.pull_workspaces(Some(session), false);
        }
        let mut report = match result
            .as_ref()
            .map_err(Clone::clone)
            .and_then(diagnostics::decode)
        {
            Ok(report) => report,
            Err(error) => {
                if self.ui.tools.panel_kind.get_untracked() == "problems"
                    && self.tabs.active == Some(id)
                {
                    self.status(format!("Could not refresh diagnostics · {error}"))
                }
                return true;
            }
        };
        let related = std::mem::take(&mut report.related);
        let source = self
            .services
            .reports
            .sources
            .entry(p.path.clone())
            .or_default()
            .entry(session)
            .or_default();
        if !source.apply(token, report, Some((id, p.version)), p.previous.as_deref()) {
            // A late unchanged report cannot resurrect an evicted snapshot.
            if p.previous.is_some() && source.received <= token {
                self.pull_one(id, true)
            }
            return true;
        }
        for (path, r) in related {
            let Some(path) = self.report_path(path).filter(|path| path != &p.path) else {
                continue;
            };
            // Open documents get their own versioned requests. A related
            // snapshot cannot prove which revision of that buffer was used.
            if self.report_document(&path).is_some() {
                continue;
            }
            let source = self
                .services
                .reports
                .sources
                .entry(path)
                .or_default()
                .entry(session)
                .or_default();
            let previous = source.result_id.clone();
            source.apply(token, r, None, previous.as_deref());
        }
        self.rebuild_reports();
        self.render(false);
        true
    }

    pub(super) fn rebuild_reports(&mut self) {
        let s = &mut self.services;
        s.issues.clear();
        s.action_issues.clear();
        s.reports.rows.clear();
        for (path, owners) in &s.reports.sources {
            let mut list = Vec::new();
            let mut seen = HashSet::new();
            let mut fixes = HashSet::new();
            for (&session, source) in owners {
                for batch in source.batches() {
                    let valid = batch.document.filter(|&(id, v)| {
                        s.tracked.get(&id).is_some_and(|f| {
                            f.path == *path
                                && f.version == v
                                && s.servers
                                    .get(&f.language)
                                    .is_some_and(|server| server.id == session)
                        })
                    });
                    for (d, raw) in &batch.entries {
                        let key = (d, raw.get("code"));
                        if let Some((id, _)) = valid
                            && fixes.insert(key)
                        {
                            let array = s
                                .action_issues
                                .entry(id)
                                .or_insert_with(|| Value::Array(vec![]));
                            array.as_array_mut().unwrap().push(raw.clone());
                        }
                        if !seen.insert(key) {
                            continue;
                        }
                        list.push(d.clone());
                        s.reports.rows.push(issue(path, d, raw, &self.root))
                    }
                }
            }
            if !list.is_empty() {
                list.sort_by_key(|d| (d.line, d.column, d.severity));
                s.issues.insert(path.clone(), list);
            }
        }
        self.refresh_problems();
    }

    pub(in crate::app) fn reported_issues(&self) -> &[Issue] {
        &self.services.reports.rows
    }

    pub(in crate::app) fn mark_embedded(&self, view: viewport::Viewport, id: Option<u64>) {
        view.semantics(self.semantic_spans(id));
        let Some(doc) = id.and_then(|id| self.language_document(id)) else {
            view.mark(&[]);
            return;
        };
        let Some(path) = doc.path.as_deref() else {
            view.mark(&[]);
            return;
        };
        let issues = self.embedded_diagnostics(doc, path);
        self.mark_with_tasks(view, path, &issues);
    }

    // The Problems list retains the previous diagnostics until the provider
    // replaces them. A recycled embedded viewport must only project positions
    // known to be valid for this specific open buffer and version.
    fn embedded_diagnostics(
        &self,
        doc: &Document,
        path: &Path,
    ) -> std::borrow::Cow<'_, [Diagnostic]> {
        use std::borrow::Cow;
        let s = &self.services;
        let Some(file) = s
            .tracked
            .get(&doc.id)
            .filter(|f| s.enabled && f.revision == doc.revision && f.path == path)
        else {
            return Cow::Borrowed(&[]);
        };
        let Some(session) = s.session(doc.id).filter(|s| s.state == "Ready") else {
            return Cow::Borrowed(&[]);
        };
        let Some(owners) = s.reports.sources.get(path) else {
            return Cow::Borrowed(&[]);
        };
        let Some(source) = owners.get(&session.id) else {
            return Cow::Borrowed(&[]);
        };
        let identity = Some((doc.id, file.version));
        // In the usual case all channels are current. Reuse the sorted and
        // deduplicated list on every scroll, hover or cursor movement.
        if owners.len() == 1 && source.batches().all(|batch| batch.document == identity) {
            return Cow::Borrowed(s.issues.get(path).map(Vec::as_slice).unwrap_or_default());
        }
        let mut seen = HashSet::new();
        let mut issues = Vec::new();
        for batch in source.batches().filter(|batch| batch.document == identity) {
            for (d, raw) in &batch.entries {
                if seen.insert((d, raw.get("code"))) {
                    issues.push(d.clone());
                }
            }
        }
        issues.sort_by_key(|d| (d.line, d.column, d.severity));
        Cow::Owned(issues)
    }
}
#[cfg(test)]
#[path = "diagnostic_tests.rs"]
mod tests;
#[cfg(test)]
pub(super) use tests::verify_live;
