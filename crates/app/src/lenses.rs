//! A CodeLens belongs to a single synchronized document revision. Commands
//! are translated to native workbench actions, never arbitrary server commands.
use super::*;
use crate::{
    lsp::lens,
    viewport::{LensGroups, LensItem},
};
use semantic::background_token;
use serde_json::Value;

const RESOLVE_LIMIT: usize = 4;
const MAX_RESOLVED_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Cache {
    requested: bool,
    listing: Option<u64>,
    resolving: HashMap<u64, u64>,
    entries: HashMap<u64, Entry>,
    lines: Option<Arc<Vec<usize>>>,
    groups: Option<Arc<LensGroups>>,
    resolved_bytes: usize,
    failure: Option<String>,
}

struct Entry {
    line: usize,
    raw: Value,
    unresolved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    References,
    Test,
    DebugTest,
    Disabled,
}

fn command(raw: &Value) -> Command {
    let cmd = &raw["command"];
    match cmd["command"].as_str() {
        Some(id) if location_command(id) || id == "editor.action.goToReferences" => {
            Command::References
        }
        Some("rust-analyzer.runSingle") if test_name(raw).is_some() => Command::Test,
        Some("rust-analyzer.debugSingle") if test_name(raw).is_some() => Command::DebugTest,
        _ => Command::Disabled,
    }
}

// Only accept a libtest filter. Neither Cargo flags, environment variables,
// paths nor executable arguments supplied by an extension enter our runner.
fn test_name(raw: &Value) -> Option<&str> {
    let runnable = &raw["command"]["arguments"][0];
    let args = &runnable["args"];
    if runnable["kind"] != "cargo" || args["cargoArgs"][0] != "test" {
        return None;
    }
    let name = args["executableArgs"][0].as_str()?;
    (!name.is_empty() && !name.starts_with('-')).then_some(name)
}

fn item(id: u64, entry: &Entry) -> LensItem {
    let title = if entry.unresolved {
        "Loading…".into()
    } else {
        let label = entry.raw["command"]["title"].as_str().unwrap_or("").trim();
        if label.is_empty() {
            "Unavailable".into()
        } else {
            label
                .chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect()
        }
    };
    LensItem {
        id,
        title,
        enabled: command(&entry.raw) != Command::Disabled,
    }
}

impl Cache {
    pub(super) fn clear(&mut self, session: &Session) {
        for token in self
            .listing
            .into_iter()
            .chain(self.resolving.keys().copied())
        {
            session.client.cancel(token);
        }
        *self = Self::default();
    }

    fn install(&mut self, text: &str, values: Vec<Value>, can_resolve: bool) {
        let mut offsets = language::Offsets::new(text);
        let mut groups = LensGroups::new();
        for raw in values {
            let range = &raw["range"];
            let Some(line) = range["start"]["line"].as_u64() else {
                continue;
            };
            let unresolved = raw["command"].is_null();
            if (unresolved && !can_resolve) || offsets.range(range).is_none() {
                continue;
            }
            let line = line as usize;
            let id = background_token();
            let entry = Entry {
                line,
                raw,
                unresolved,
            };
            groups.entry(line).or_default().push(item(id, &entry));
            self.entries.insert(id, entry);
        }
        if !groups.is_empty() {
            self.lines = Some(Arc::new(groups.keys().copied().collect()));
            self.groups = Some(Arc::new(groups));
        }
    }

    fn resolve(&mut self, visible: &[usize], session: &Session) {
        let Some(groups) = &self.groups else { return };
        for line in visible {
            for button in groups.get(line).into_iter().flatten() {
                if self.resolving.len() >= RESOLVE_LIMIT {
                    return;
                }
                let entry = &self.entries[&button.id];
                if !entry.unresolved || self.resolving.values().any(|id| *id == button.id) {
                    continue;
                }
                let token = background_token();
                self.resolving.insert(token, button.id);
                session
                    .client
                    .request(token, "codeLens/resolve", entry.raw.clone());
            }
        }
    }

    fn finish(&mut self, id: u64, result: &Result<Value, String>) {
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        entry.unresolved = false;
        entry.raw = result
            .as_ref()
            .ok()
            .and_then(|v| lens::resolved(&entry.raw, v).ok())
            .filter(|v| {
                let n = v.to_string().len();
                if self.resolved_bytes + n > MAX_RESOLVED_BYTES {
                    return false;
                }
                self.resolved_bytes += n;
                true
            })
            .unwrap_or_default();
        if let Some(groups) = self.groups.as_mut()
            && let Some(row) = Arc::make_mut(groups).get_mut(&entry.line)
            && let Some(action) = row.iter_mut().find(|action| action.id == id)
        {
            *action = item(id, entry);
        }
    }
}

impl App {
    pub(in crate::app) fn sync_lenses(&mut self, peer: bool) {
        let doc_id = if peer {
            self.panes.other
        } else {
            self.tabs.active
        };
        let Some(id) = doc_id else { return };
        let mut lines = None;
        let mut groups = None;
        if !self.lenses_hidden
            && let Some(file) = self.services.tracked.get_mut(&id)
            && let Some(session) = self.services.servers.get(&file.language)
            && session.can_lens
            && session.state == "Ready"
            && self.tabs.docs.iter().any(|d| current(d, id, file))
        {
            let cache = &mut file.lenses;
            if !cache.requested {
                let token = background_token();
                cache.requested = true;
                cache.listing = Some(token);
                session.client.code_lens(token, &file.path);
            }
            lines = cache.lines.clone();
            groups = cache.groups.clone();
        }
        let view = if peer { self.ui.peer } else { self.ui.viewport };
        view.lenses(groups);
        let current = if peer {
            self.peer_editor()
        } else {
            self.active().map(|(d, e)| (&*d, e))
        };
        if let Some((doc, ed)) = current {
            ed.set_lens_lines(doc, lines)
        }
    }

    pub(in crate::app) fn resolve_lenses(&mut self, peer: bool) {
        if self.lenses_hidden {
            return;
        }
        let Some(id) = (if peer {
            self.panes.other
        } else {
            self.tabs.active
        }) else {
            return;
        };
        let Some(file) = self.services.tracked.get(&id) else {
            return;
        };
        if file.lenses.lines.is_none() || file.lenses.resolving.len() >= RESOLVE_LIMIT {
            return;
        }
        let height = if peer {
            self.panes.bounds.height
        } else {
            self.bounds.height
        };
        let Some(doc) = self.tabs.docs.iter().find(|d| current(d, id, file)) else {
            return;
        };
        let Some(ed) =
            (if peer { self.panes.mirror_view() } else { None }).or_else(|| self.editors.get(&id))
        else {
            return;
        };
        let view = if peer { self.ui.peer } else { self.ui.viewport };
        let visible = (0..viewport::rows(height))
            .filter(|&n| view.is_lens(viewport::TOP + viewport::LINE * n as f64 + 1.))
            .filter_map(|n| ed.lens_line(doc, ed.top + n))
            .collect::<Vec<_>>();
        if let Some(file) = self.services.tracked.get_mut(&id)
            && let Some(session) = self.services.servers.get(&file.language)
        {
            file.lenses.resolve(&visible, session);
        }
    }

    pub(in crate::app) fn refresh_lenses(&mut self, session_id: Option<u64>) {
        for file in self.services.tracked.values_mut() {
            if let Some(session) = self.services.servers.get(&file.language)
                && session_id.is_none_or(|id| session.id == id)
            {
                file.lenses.clear(session);
            }
        }
        self.render(false);
        self.lens_choices();
    }

    pub(super) fn lens_reply(
        &mut self,
        session_id: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        for (&id, file) in &mut self.services.tracked {
            let cache = &file.lenses;
            if cache.listing != Some(token) && !cache.resolving.contains_key(&token) {
                continue;
            }
            let Some(session) = self
                .services
                .servers
                .get(&file.language)
                .filter(|s| s.id == session_id)
            else {
                return false;
            };
            let Some(doc) = self.tabs.docs.iter().find(|d| current(d, id, file)) else {
                return true;
            };
            let cache = &mut file.lenses;
            if cache.listing.take_if(|v| *v == token).is_some() {
                match result.as_ref().map_err(Clone::clone).and_then(lens::decode) {
                    Ok(values) => cache.install(&doc.text, values, session.can_resolve_lens),
                    Err(err) => cache.failure = Some(err),
                }
            } else if let Some(id) = cache.resolving.remove(&token) {
                cache.finish(id, result);
            }
            if self.tabs.active == Some(id) || self.panes.other == Some(id) {
                self.render(false);
                self.lens_choices();
            }
            return true;
        }
        false
    }

    fn lens(&self, id: u64) -> Result<(&Document, &Entry), String> {
        let doc = self.tabs.current().ok_or("Open a file first")?;
        self.services
            .tracked
            .get(&doc.id)
            .filter(|f| !self.lenses_hidden && current(doc, doc.id, f))
            .and_then(|f| f.lenses.entries.get(&id))
            .map(|entry| (doc, entry))
            .ok_or_else(|| "CodeLens expired. Refresh CodeLens and try again".into())
    }

    pub(in crate::app) fn open_lenses(&mut self, id: Option<u64>) -> Result<(), String> {
        if self.lenses_hidden {
            return Err("CodeLens is disabled. Run Toggle CodeLens".into());
        }
        let doc = self.tabs.current().ok_or("Open a file first")?;
        let cache = &self
            .services
            .tracked
            .get(&doc.id)
            .filter(|file| current(doc, doc.id, file) && file.lenses.requested)
            .ok_or("This language server does not provide CodeLens")?
            .lenses;
        if let Some(err) = &cache.failure {
            return Err(format!("CodeLens failed · {err}"));
        }
        if cache.listing.is_some() {
            return Err("CodeLens is still loading".into());
        }
        let line = if let Some(id) = id {
            self.lens(id)?.1.line
        } else {
            let ed = &self.editors[&doc.id];
            let here = ed.cursor(doc).0 - 1;
            (ed.top..ed.top.saturating_add(viewport::rows(self.bounds.height)))
                .filter_map(|row| ed.lens_line(doc, row))
                .chain(
                    cache
                        .groups
                        .iter()
                        .filter_map(|g| g.contains_key(&here).then_some(here)),
                )
                .min_by_key(|line| line.abs_diff(here))
                .ok_or("No CodeLens in this view")?
        };
        self.services.lens_menu = Some((doc.id, line));
        set(self.ui.filter, String::new());
        set(self.ui.palette, "codeLens".into());
        self.choice = 0;
        self.lens_choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(in crate::app) fn lens_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != "codeLens" {
            return false;
        }
        let query = self.ui.filter.get_untracked().to_lowercase();
        let mut rows = Vec::new();
        if let Some((doc_id, line)) = self.services.lens_menu
            && let Some(file) = self.services.tracked.get_mut(&doc_id)
            && self
                .tabs
                .current()
                .is_some_and(|doc| current(doc, doc_id, file))
            && let Some(items) = file.lenses.groups.as_ref().and_then(|g| g.get(&line))
        {
            for button in items {
                if !button.title.to_lowercase().contains(&query) {
                    continue;
                }
                let entry = &file.lenses.entries[&button.id];
                let kind = match command(&entry.raw) {
                    Command::References => "Show references",
                    Command::Test => "Review Rust test",
                    Command::DebugTest => "Review Rust test in debugger",
                    Command::Disabled if entry.unresolved => "Resolving…",
                    Command::Disabled => "Read only",
                };
                rows.push(Item {
                    label: button.title.clone(),
                    detail: format!("Ln {}  ·  {kind}", line + 1),
                    action: Action::Lens(button.id),
                    depth: 0,
                    icon: "command".into(),
                    active: false,
                });
            }
            if let Some(session) = self.services.servers.get(&file.language) {
                file.lenses.resolve(&[line], session);
            }
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true
        }
        set(self.ui.choices, rows);
        true
    }

    pub(in crate::app) fn execute_lens(&mut self, id: u64) -> Result<(), String> {
        let (doc, entry) = self.lens(id)?;
        match command(&entry.raw) {
            Command::References => {
                let command = &entry.raw["command"];
                let name = match command["command"].as_str() {
                    Some("editor.action.goToReferences") => "editor.action.showReferences",
                    Some(name) => name,
                    None => return Err("Missing CodeLens action".into()),
                };
                let args = match command.get("arguments") {
                    None => &[][..],
                    Some(Value::Array(args)) => args.as_slice(),
                    _ => return Err("Invalid CodeLens arguments".into()),
                };
                if args.is_empty()
                    && matches!(
                        name,
                        "editor.action.showReferences"
                            | "rust-analyzer.showReferences"
                            | "editor.action.findReferences"
                    )
                {
                    // Count-only lenses may omit the location list. Re-query
                    // at the lens anchor, never at the user's current cursor.
                    let uri = Url::from_file_path(doc.path.as_ref().ok_or("Missing lens path")?)
                        .map_err(|_| "Invalid CodeLens path")?;
                    let args = [json!(uri.as_str()), entry.raw["range"]["start"].clone()];
                    return self.run_location_command("editor.action.findReferences", &args);
                }
                let (name, args) = (name.to_owned(), args.to_vec());
                self.run_location_command(&name, &args)
            }
            Command::Test | Command::DebugTest => {
                self.lens_test_target(id)?;
                self.review_lens_test(id)
            }
            Command::Disabled if entry.unresolved => Err("CodeLens is still resolving".into()),
            Command::Disabled => Err("This CodeLens is read only".into()),
        }
    }

    pub(in crate::app) fn lens_test_target(
        &self,
        id: u64,
    ) -> Result<(PathBuf, usize, String, bool), String> {
        let (doc, entry) = self.lens(id)?;
        if doc.dirty() {
            return Err("Save this file before running tests".into());
        }
        let kind = command(&entry.raw);
        if !matches!(kind, Command::Test | Command::DebugTest) {
            return Err("Expected a Rust test".into());
        }
        Ok((
            doc.path.clone().ok_or("No test path")?,
            entry.line + 1,
            test_name(&entry.raw).ok_or("No test name")?.to_owned(),
            kind == Command::DebugTest,
        ))
    }
}

fn current(doc: &Document, id: u64, file: &Synced) -> bool {
    doc.id == id && doc.path.as_ref() == Some(&file.path) && doc.revision == file.revision
}

#[cfg(test)]
#[path = "lens_tests.rs"]
mod tests;
#[cfg(test)]
pub(super) use tests::verify_rust_analyzer;
