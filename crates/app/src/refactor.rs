//! User-initiated symbol navigation and rename. A WorkspaceEdit is a proposal:
//! validate every target against the request snapshot before touching any tab.
use super::*;
use crate::language::{Offsets, normalize};
use serde_json::Value;
use std::{ops::Range, time::SystemTime};
#[path = "participant_edits.rs"]
pub(super) mod participant_edits;
#[path = "resource_edit.rs"]
mod resource_edit;
pub(in crate::app) use resource_edit::ResourceReview;
#[path = "language_help.rs"]
mod help;
pub(super) use help::review_workspace_edit;
#[path = "refactor_preview.rs"]
mod refactor_preview;
pub(in crate::app) use refactor_preview::RefactorPreview;

#[derive(Default)]
pub(super) struct Symbols {
    prepared: Option<Prepared>,
    references: Vec<Location>,
    outline: Vec<language::Symbol>,
    help: help::Help,
}

struct Prepared {
    id: u64,
    revision: u64,
    head: usize,
    old: String,
}

pub(super) struct Snapshot {
    pub(super) name: String,
    // Keep the user's choice with the request, not the palette that made it.
    preview: bool,
    // workspace/applyEdit belongs to its sender, not to the focused tab.
    sender: Option<u64>,
    // Document id -> revision, path and version reported to this server.
    open: HashMap<u64, (u64, PathBuf, Option<i64>)>,
    requested: SystemTime,
}

#[derive(PartialEq, Eq)]
enum ReviewSource {
    Editor(u64, Option<u64>),
    Server(u64),
}

impl Snapshot {
    fn capture(app: &App, name: String) -> Self {
        Self::capture_for(app, name, None)
    }

    fn source(&self, app: &App) -> Option<ReviewSource> {
        if let Some(id) = self.sender {
            return app
                .current_edit_server(id)
                .then_some(ReviewSource::Server(id));
        }
        let doc = app.tabs.active?;
        Some(ReviewSource::Editor(
            doc,
            app.services.session(doc).map(|s| s.id),
        ))
    }

    fn recapture(&self, app: &App) -> Self {
        Self::capture_for(app, String::new(), self.sender)
    }

    fn capture_for(app: &App, name: String, sender: Option<u64>) -> Self {
        let svc = &app.services;
        let session =
            sender.or_else(|| app.tabs.active.and_then(|id| svc.session(id)).map(|s| s.id));
        let open = app
            .tabs
            .docs
            .iter()
            .filter_map(|doc| {
                let path = doc.path.clone()?;
                let owner = svc.session(doc.id).is_some_and(|s| Some(s.id) == session);
                let version = svc
                    .tracked
                    .get(&doc.id)
                    .filter(|t| owner && t.path == path && t.revision == doc.revision)
                    .map(|t| t.version);
                // A stale buffer owned by the sender must not pass as a
                // clean, unversioned file belonging to a different language.
                if sender.is_some() && owner && version.is_none() {
                    return None;
                }
                Some((doc.id, (doc.revision, path, version)))
            })
            .collect();
        Self {
            name,
            preview: false,
            sender,
            open,
            requested: SystemTime::now(),
        }
    }
}

fn symbol_at(value: &Value, doc: &Document, head: usize) -> Result<String, String> {
    let text = &doc.text;
    let span = if value["defaultBehavior"] == true {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let start = text[..head].trim_end_matches(word).len();
        let end = text.len() - text[head..].trim_start_matches(word).len();
        start..end
    } else {
        Offsets::new(text)
            .range(value.get("range").unwrap_or(value))
            .ok_or("Cannot rename the symbol here")?
    };
    if span.is_empty()
        || !span.contains(&head) && head != span.end
        || text[span.clone()].contains('\n')
    {
        return Err("Place the cursor on a symbol to rename it".into());
    }
    Ok(value["placeholder"]
        .as_str()
        .unwrap_or(&text[span])
        .to_string())
}

impl App {
    pub(crate) fn format_document(&mut self) -> Result<(), String> {
        self.send_request(Request::Formatting, false)
    }

    pub(crate) fn document_symbols(&mut self) -> Result<(), String> {
        self.send_request(Request::DocumentSymbols, false)
    }

    pub(crate) fn symbol_command(&mut self, cmd: &str) -> Result<(), String> {
        let request = self.symbol_request(cmd)?;
        self.send_request(request, false)
    }

    fn symbol_request(&mut self, cmd: &str) -> Result<Request, String> {
        let request = match cmd {
            "references" => Request::References,
            "rename" => {
                self.services.symbols.prepared = None;
                Request::PrepareRename
            }
            "applyRename" | "previewRename" => {
                let old = self
                    .services
                    .symbols
                    .prepared
                    .take()
                    .ok_or("No pending rename")?;
                let name = self.ui.filter.get_untracked().trim().to_owned();
                if name.is_empty() || name.chars().any(char::is_control) {
                    return Err("Enter a new symbol name".into());
                }
                if name == old.old {
                    return Err("Symbol name is unchanged".into());
                }
                if !self
                    .tabs
                    .current()
                    .is_some_and(|d| d.id == old.id && d.revision == old.revision)
                    || !self
                        .editors
                        .get(&old.id)
                        .is_some_and(|e| e.head == old.head)
                {
                    return Err("The symbol changed. Start Rename again.".into());
                }
                let mut snapshot = Snapshot::capture(self, name);
                snapshot.preview = cmd == "previewRename";
                Request::Rename(snapshot)
            }
            _ => return Err("Unknown symbol operation".into()),
        };
        Ok(request)
    }

    pub(super) fn symbol_reply(&mut self, request: Request, value: Value) -> Result<(), String> {
        let mode = match request {
            Request::Hover | Request::CodeActions(_) | Request::ResolveAction(..) => {
                let Some(mode) = help::receive(self, request, value)? else {
                    return Ok(());
                };
                mode
            }
            Request::Formatting => {
                let (doc, editor) = self.active().ok_or("Missing document")?;
                if format_edits(doc, editor, &value)? {
                    self.edited();
                    self.status("Document formatted · Unsaved");
                } else {
                    self.status("No formatting changes");
                }
                return Ok(());
            }
            Request::DocumentSymbols => {
                let doc = self.tabs.current().ok_or("Missing document")?;
                let outline = language::document_symbols(&value, doc);
                if outline.is_empty() {
                    return Err("No symbols found in this document".into());
                }
                self.status(format!("{} symbols in {}", outline.len(), doc.title));
                self.services.symbols.outline = outline;
                "symbols"
            }
            Request::PrepareRename => {
                let doc = self.tabs.current().ok_or("Missing document")?;
                let head = self.editors[&doc.id].head;
                let old = symbol_at(&value, doc, head)?;
                self.status(format!("Rename {old}"));
                self.services.symbols.prepared = Some(Prepared {
                    id: doc.id,
                    revision: doc.revision,
                    head,
                    old,
                });
                "rename"
            }
            Request::References => {
                let mut refs = language::definitions(&value);
                if refs.is_empty() {
                    return Err("No references found".into());
                }
                refs.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
                self.status(format!("{} references including declaration", refs.len()));
                self.services.symbols.references = refs;
                "references"
            }
            Request::Rename(snapshot) => return help::apply_rename(self, snapshot, value),
            _ => return Err("Unexpected symbol response".into()),
        };
        set(self.ui.palette, mode.to_string());
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.symbol_choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(crate) fn symbol_choices(&mut self) -> bool {
        let mode = self.ui.palette.get_untracked();
        if mode == "workspaceSymbols" {
            return self.workspace_symbol_choices();
        }
        let symbols = &self.services.symbols;
        let mut rows = match mode.as_str() {
            "hover" | "codeActions" => symbols.help.choices(&self.ui.filter.get_untracked()),
            "symbols" => {
                let filter = self.ui.filter.get_untracked().to_lowercase();
                let query = filter.trim().trim_start_matches('@').trim();
                let words: Vec<_> = query.split_whitespace().collect();
                let mut matches: Vec<_> = symbols
                    .outline
                    .iter()
                    .filter(|s| words.iter().all(|word| s.search.contains(*word)))
                    .collect();
                if !query.is_empty() {
                    // Prefer direct name matches over a hit in the container.
                    matches.sort_by_cached_key(|s| {
                        let name = s.name.to_lowercase();
                        (
                            name != query,
                            !name.starts_with(query),
                            !name.contains(query),
                        )
                    });
                }
                matches
                    .into_iter()
                    .map(|s| {
                        let container = if s.container.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", s.container)
                        };
                        Item {
                            label: s.name.clone(),
                            detail: format!("{} · Ln {}{container}", s.kind, s.location.line),
                            icon: "symbol".into(),
                            depth: if query.is_empty() { s.depth } else { 0 },
                            active: false,
                            action: Action::Navigate(s.location.clone()),
                        }
                    })
                    .collect()
            }
            "rename" => {
                let new = self.ui.filter.get_untracked();
                let old = symbols.prepared.as_ref().map_or("", |s| s.old.as_str());
                let label = if new.trim().is_empty() {
                    format!("Enter a new name for {old}")
                } else {
                    format!("{old}  →  {}", new.trim())
                };
                vec![Item {
                    label,
                    detail: "Enter to rename · Shift+Enter to preview".into(),
                    icon: "symbol".into(),
                    action: Action::Cmd("applyRename".into()),
                    depth: 0,
                    active: false,
                }]
            }
            "references" => {
                let query = self.ui.filter.get_untracked().to_lowercase();
                symbols
                    .references
                    .iter()
                    .filter_map(|loc| {
                        let detail = format!(
                            "{}:{}:{}",
                            relative(&self.root, &loc.path),
                            loc.line,
                            loc.column
                        );
                        if !detail.to_lowercase().contains(&query) {
                            return None;
                        }
                        Some(Item {
                            label: format!(
                                "{}  ·  Ln {}, Col {}",
                                name(&loc.path),
                                loc.line,
                                loc.column
                            ),
                            detail,
                            icon: ui::icon(&name(&loc.path)).into(),
                            depth: 0,
                            active: false,
                            action: Action::Navigate(loc.clone()),
                        })
                    })
                    .collect()
            }
            _ => return false,
        };
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        true
    }
}

// One patch per target keeps all replacements in its local undo history together.
struct Patch {
    range: Range<usize>,
    text: String,
    caret: usize,
    anchor: usize,
    count: usize,
}

impl Patch {
    fn check_size(&self, doc: &Document, disk_len: usize) -> Result<(), String> {
        // The model retains its existing line endings and inserts new ones
        // using the file preference. disk_len already includes any BOM.
        let replaced = &doc.text[self.range.clone()];
        let added_cr = if doc.line_ending() == "CRLF" {
            self.text
                .matches('\n')
                .count()
                .saturating_sub(replaced.matches('\n').count())
        } else {
            0
        };
        if disk_len - replaced.len() + self.text.len() + added_cr > workspace::MAX_BYTES as usize {
            return Err("The edit would exceed the 2 MiB file limit".into());
        }
        Ok(())
    }
}

enum Operation {
    Rename,
    Format { anchor: usize },
}

fn patch(doc: &Document, changes: &[Value], head: usize) -> Result<Patch, String> {
    text_patch(doc, changes, head, Operation::Rename)
}

// A formatter may replace the entire buffer. Anchor the selection to the
// surrounding non-whitespace characters rather than jumping to the end.
fn formatted_position(old: &str, new: &str, at: usize, upper: bool) -> usize {
    if old == new {
        return at;
    }
    let before = &old[..at];
    let count = before.chars().filter(|ch| !ch.is_whitespace()).count();
    let mut tokens = new.char_indices().filter(|(_, ch)| !ch.is_whitespace());
    if upper && count != 0 && !before.ends_with(char::is_whitespace) {
        tokens
            .nth(count - 1)
            .map_or(new.len(), |(i, ch)| i + ch.len_utf8())
    } else {
        tokens.nth(count).map_or(new.len(), |(i, _)| i)
    }
}

fn text_patch(
    doc: &Document,
    changes: &[Value],
    head: usize,
    op: Operation,
) -> Result<Patch, String> {
    let anchor = match op {
        Operation::Format { anchor } => anchor,
        Operation::Rename => head,
    };
    let mut map = Offsets::new(&doc.text);
    let mut edits = Vec::with_capacity(changes.len());
    for edit in changes {
        if !edit["annotationId"].is_null() || !edit["insertTextFormat"].is_null() {
            return Err("Only plain text edits are supported".into());
        }
        let range = map
            .range(&edit["range"])
            .ok_or("Invalid UTF-16 edit range")?;
        let text = edit["newText"].as_str().ok_or("Missing replacement text")?;
        if text.contains('\0') {
            return Err("Replacement text contains NUL".into());
        }
        edits.push((range, normalize(text)));
    }
    // LSP allows multiple inserts at the same position in response order.
    edits.sort_by_key(|(range, _)| range.start);
    let start = edits.first().ok_or("Empty edit list")?.0.start;
    let mut end = start;
    let mut text = String::new();
    let mut caret = head;
    let mut tail = anchor;
    let mut previous = None;
    for (range, replacement) in &edits {
        if range.start < end || matches!(op, Operation::Rename) && previous == Some(range.start) {
            return Err("Overlapping text edits".into());
        }
        previous = Some(range.start);
        text.push_str(&doc.text[end..range.start]);
        let base = start + text.len();
        text.push_str(replacement);
        end = range.end;
        for (original, mapped) in [(head, &mut caret), (anchor, &mut tail)] {
            if original < range.start {
                continue;
            }
            if matches!(op, Operation::Format { .. })
                && original == range.start
                && original > head.min(anchor)
            {
                // Keep whitespace inserted immediately after a selection out of it.
                continue;
            } else if matches!(op, Operation::Format { .. }) && original < end {
                *mapped = base
                    + formatted_position(
                        &doc.text[range.clone()],
                        replacement,
                        original - range.start,
                        original > head.min(anchor),
                    );
            } else {
                *mapped = start + text.len() + original.saturating_sub(end);
            }
        }
    }
    Ok(Patch {
        range: start..end,
        text,
        caret,
        anchor: tail,
        count: changes.len(),
    })
}

pub(super) fn format_edits(
    doc: &mut Document,
    editor: &mut Editor,
    value: &Value,
) -> Result<bool, String> {
    if value.is_null() {
        return Ok(false);
    }
    let edits = value.as_array().ok_or("Invalid formatting response")?;
    if edits.is_empty() {
        return Ok(false);
    }
    let patch = text_patch(
        doc,
        edits,
        editor.head,
        Operation::Format {
            anchor: editor.anchor,
        },
    )?;
    if &doc.text[patch.range.clone()] == patch.text.as_str() {
        return Ok(false);
    }
    patch.check_size(doc, doc.disk_text().len())?;
    editor.cancel_linked();
    editor.snippet_cancel();
    editor.replace_and_select(doc, patch.range, patch.text, patch.anchor..patch.caret);
    Ok(true)
}

struct Staged {
    path: PathBuf,
    // Loaded only when the document isn't already open.
    raw: Option<String>,
    patch: Patch,
}

fn target(root: &Path, uri: &str) -> Result<PathBuf, String> {
    let url = Url::parse(uri).map_err(|_| "Invalid workspace edit URI")?;
    if url.scheme() != "file"
        || url.host_str().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Workspace edits require local files".into());
    }
    let path = url
        .to_file_path()
        .map_err(|_| "Invalid workspace edit path")?;
    let canonical = dunce::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !canonical.starts_with(root) {
        return Err(format!(
            "Edit outside workspace refused: {}",
            path.display()
        ));
    }
    if canonical != path
        && !(cfg!(windows) && canonical.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
    {
        return Err(format!("Edit through an alias refused: {}", path.display()));
    }
    Ok(canonical)
}

fn stage(app: &App, snapshot: &Snapshot, value: &Value) -> Result<Vec<Staged>, String> {
    let mut targets = Vec::new();
    match (
        value.get("changes").filter(|v| !v.is_null()),
        value.get("documentChanges").filter(|v| !v.is_null()),
    ) {
        (Some(Value::Object(map)), None) => {
            for (uri, changes) in map {
                targets.push((uri.as_str(), None, changes));
            }
        }
        (None, Some(Value::Array(changes))) => {
            for change in changes {
                if change.get("kind").is_some() {
                    return Err("The edit requires unsupported file operations".into());
                }
                let document = &change["textDocument"];
                let uri = document["uri"].as_str().ok_or("Missing target URI")?;
                let version = if document["version"].is_null() {
                    None
                } else {
                    Some(
                        document["version"]
                            .as_i64()
                            .ok_or("Invalid document version")?,
                    )
                };
                targets.push((uri, version, &change["edits"]));
            }
        }
        _ => return Err("No supported workspace changes".into()),
    }
    let root = dunce::canonicalize(&app.root).map_err(|e| e.to_string())?;
    let mut staged = Vec::new();
    let mut seen = HashSet::new();
    for (uri, version, changes) in targets {
        let path = target(&root, uri)?;
        if !seen.insert(path.clone()) {
            return Err("Duplicate edit target".into());
        }
        let changes = changes.as_array().ok_or("Invalid workspace edit list")?;
        if changes.is_empty() {
            continue;
        }
        let raw = workspace::read(&path)?;
        let id = app.tabs.find_path(&path);
        let mut local = Tabs::default();
        let (doc, head) = if let Some(id) = id {
            let doc = app
                .tabs
                .docs
                .iter()
                .find(|d| d.id == id)
                .ok_or("Missing edit target")?;
            let (revision, original, expected) =
                snapshot.open.get(&id).ok_or("Newly opened edit target")?;
            if doc.path.as_ref() != Some(original)
                || doc.revision != *revision
                || version.is_some() && version != *expected
                || expected.is_none() && doc.dirty()
                || doc.original() != raw
            {
                return Err(format!("Edit target changed: {}", path.display()));
            }
            (doc, app.editors.get(&id).map_or(0, |ed| ed.head))
        } else {
            if version.is_some()
                || snapshot.open.values().any(|(_, p, _)| *p == path)
                || path
                    .metadata()
                    .and_then(|m| m.modified())
                    .map_err(|e| e.to_string())?
                    > snapshot.requested
            {
                return Err(format!("Stale edit target: {}", path.display()));
            }
            local.open(path.clone(), raw.clone());
            (local.current().unwrap(), 0)
        };
        let patch = patch(doc, changes, head)?;
        let replaced = &doc.text[patch.range.clone()];
        if replaced == patch.text.as_str() {
            continue;
        }
        // Account for the original BOM and line terminators, not just LF bytes.
        let disk_len = if doc.dirty() {
            doc.disk_text().len()
        } else {
            raw.len()
        };
        patch.check_size(doc, disk_len)?;
        staged.push(Staged {
            path,
            raw: id.is_none().then_some(raw),
            patch,
        });
    }
    if staged.is_empty() {
        return Err("No text changes".into());
    }
    Ok(staged)
}

fn apply(app: &mut App, files: Vec<Staged>) {
    let active = app.tabs.active;
    let mut changed = Vec::with_capacity(files.len());
    for Staged { path, raw, patch } in files {
        let id = match raw {
            Some(raw) => app.open_buffer(path, raw),
            None => app.tabs.find_path(&path).expect("validated open document"),
        };
        let doc = app.tabs.docs.iter_mut().find(|d| d.id == id).unwrap();
        let editor = app.editors.entry(id).or_default();
        // Never mirror a server edit into unrequested snippet or linked
        // ranges. This applies equally to direct edits and reviewed subsets.
        editor.cancel_linked();
        editor.snippet_cancel();
        let before = doc.revision;
        editor.replace_and_select(doc, patch.range, patch.text, patch.caret..patch.caret);
        if doc.revision != before {
            changed.push(id);
        }
    }
    app.group_workspace_changes(changed);
    if let Some(id) = active {
        app.tabs.select(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(from: usize, to: usize, name: &str) -> Value {
        json!({"range":{"start":{"line":0,"character":from},"end":{"line":0,"character":to}},"newText":name})
    }

    fn uri(path: &Path) -> String {
        Url::from_file_path(path).unwrap().to_string()
    }

    #[test]
    fn formatting_is_atomic_normalizes_endings_and_restores_backwards_selection() {
        let mut tabs = Tabs::default();
        tabs.open("foo.rs".into(), "\u{feff}🦀  foo=1\r\n".into());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        ed.set_head("🦀  foo".len(), false);
        ed.set_head("🦀  ".len(), true);
        let old = (ed.head, ed.anchor);
        for invalid in [
            json!([edit(2, 4, " "), edit(1, 2, "bad")]),
            json!([edit(2, 4, " "), edit(3, 4, "")]),
            json!([edit(0, 1, "bad")]),
            json!([edit(0, 0, "\0")]),
        ] {
            assert!(format_edits(doc, &mut ed, &invalid).is_err());
            assert_eq!(doc.revision, 0);
        }
        for unchanged in [Value::Null, json!([]), json!([edit(2, 4, "  ")])] {
            assert!(!format_edits(doc, &mut ed, &unchanged).unwrap());
            assert_eq!(doc.revision, 0);
        }
        let edits = json!([
            edit(7, 7, " "),
            edit(8, 8, " "),
            edit(2, 4, " "),
            edit(9, 9, ";\r\n")
        ]);
        assert!(format_edits(doc, &mut ed, &edits).unwrap());
        assert_eq!(doc.disk_text(), "\u{feff}🦀 foo = 1;\r\n\r\n");
        assert_eq!(ed.selected(doc), "foo");
        assert!(ed.head < ed.anchor);
        ed.undo(doc);
        assert_eq!((ed.head, ed.anchor), old);
        assert!(!doc.dirty());
        ed.redo(doc);
        assert_eq!(ed.selected(doc), "foo");
    }

    #[test]
    fn full_file_formatting_tracks_the_selected_identifier() {
        let mut tabs = Tabs::default();
        tabs.open("foo.rs".into(), "fn  main(){}".into());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        ed.set_head(4, false);
        ed.set_head(8, true);
        let edits = json!([edit(0, 12, "fn main() {}\n")]);
        assert!(format_edits(doc, &mut ed, &edits).unwrap());
        assert_eq!(ed.selected(doc), "main");
        assert_eq!(ed.head, 7);
        ed.undo(doc);
        assert_eq!(ed.selected(doc), "main");
        assert_eq!(ed.head, 8);
    }

    #[test]
    fn symbol_picker_filters_and_navigates_to_utf16_start() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("symbols.rs");
        std::fs::write(&path, "🦀 first second").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(path.clone(), Some((1, 1))).unwrap();
        app.symbol_reply(
            Request::DocumentSymbols,
            json!([{
                "name":"first", "kind":2, "selectionRange":edit(3,8,"")["range"],
                "children":[{"name":"second","kind":12,"selectionRange":edit(9,15,"")["range"]}]
            }]),
        )
        .unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "symbols");
        assert_eq!(app.ui.choices.get_untracked()[1].depth, 1);
        app.act(Action::Filter("FIRST Sec".into())).unwrap();
        assert_eq!(app.ui.choices.with_untracked(Vec::len), 1);
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(
            app.location().unwrap(),
            Location {
                path,
                line: 1,
                column: 10
            }
        );
        app.back();
        assert_eq!(app.location().unwrap().column, 1);
    }

    #[test]
    fn prepare_and_edit_use_utf16_and_keep_selections_undoable() {
        let mut tabs = Tabs::default();
        tabs.open("foo.rs".into(), "🦀 old + old".into());
        let doc = &mut tabs.docs[0];
        let head = "🦀 ol".len();
        assert_eq!(
            symbol_at(&json!({"defaultBehavior":true}), doc, head).unwrap(),
            "old"
        );
        let range = edit(3, 6, "")["range"].clone();
        assert_eq!(
            symbol_at(&json!({"range":range,"placeholder":"val"}), doc, head).unwrap(),
            "val"
        );
        assert!(symbol_at(&Value::Null, doc, head).is_err());
        assert!(patch(doc, &[edit(1, 3, "bad")], head).is_err());
        assert!(patch(doc, &[edit(3, 6, "a"), edit(4, 5, "b")], head).is_err());
        let p = patch(doc, &[edit(9, 12, "长名"), edit(3, 6, "长名")], head).unwrap();
        let mut ed = Editor::default();
        ed.set_head(head, false);
        ed.replace_and_select(doc, p.range, p.text, p.caret..p.caret);
        assert_eq!(doc.text, "🦀 长名 + 长名");
        assert_eq!(ed.cursor(doc), (1, 6));
        ed.undo(doc);
        assert_eq!(ed.head, head);
        assert!(!doc.dirty());
    }

    #[test]
    fn applying_one_server_edit_does_not_mirror_other_occurrences() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("lib.rs");
        std::fs::write(&path, "").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(path.clone(), Some((1, 1))).unwrap();
        for snippet in [true, false] {
            let (doc, ed) = app.active().unwrap();
            if snippet {
                ed.insert_snippet(doc, "${1:old} $1").unwrap();
                assert!(ed.snippet_active(doc));
            } else {
                ed.set_head(1, false);
                ed.begin_linked(doc, vec![0..3, 4..7], None).unwrap();
            }
            assert_eq!(doc.text, "old old");
            let file = Staged {
                path: path.clone(),
                raw: None,
                patch: patch(doc, &[edit(0, 3, "new")], ed.head).unwrap(),
            };
            apply(&mut app, vec![file]);
            let (doc, ed) = app.active().unwrap();
            assert_eq!(doc.text, "new old");
            assert!(ed.linked_ranges(doc).is_empty());
            assert!(!ed.snippet_active(doc));
            ed.undo(doc);
            assert_eq!(doc.text, "old old");
        }
    }

    #[test]
    fn preview_rename_keeps_the_requested_name_and_never_applies_on_cancel() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("lib.rs");
        std::fs::write(&path, "old\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(path.clone(), Some((1, 1))).unwrap();
        app.symbol_reply(Request::PrepareRename, json!({"defaultBehavior":true}))
            .unwrap();
        assert!(app.ui.choices.with_untracked(|rows| {
            rows[0].detail.contains("Shift+Enter")
                && rows[0].action == Action::Cmd("applyRename".into())
        }));
        set(app.ui.filter, "名字".into());
        let request = app.symbol_request("previewRename").unwrap();
        assert!(app.symbol_request("applyRename").is_err());
        // The palette can change before the server's reply arrives.
        set(app.ui.filter, "other".into());
        let changes = json!({"changes":{(uri(&path)):[edit(0,3,"名字")]}});
        app.symbol_reply(request, changes).unwrap();
        let body = app.ui.review.get_untracked();
        assert!(body.contains("Rename to 名字") && body.contains("+名字"));
        assert_eq!(app.ui.palette.get_untracked(), "review");
        assert_eq!(app.choice, 0);
        assert_eq!(app.tabs.current().unwrap().text, "old\n");
        let id = app.review_id;
        app.act(Action::Review(id, false)).unwrap();
        app.act(Action::Review(id, true)).unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        assert_eq!(workspace::read(&path).unwrap(), "old\n");
    }

    #[test]
    fn required_rename_notes_survive_partial_review_and_optional_notes_allow_direct_rename() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("lib.rs");
        std::fs::write(&path, "old + old\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(path.clone(), Some((1, 1))).unwrap();
        let mut first = edit(0, 3, "new");
        first["annotationId"] = json!("usage");
        let mut second = edit(6, 9, "new");
        second["annotationId"] = json!("usage");
        let mut changes = json!({"documentChanges":[{
            "textDocument":{"uri":uri(&path),"version":null},
            "edits":[first, second]
        }]});
        let request = |app: &App| Request::Rename(Snapshot::capture(app, "new".into()));
        assert!(app.symbol_reply(request(&app), changes.clone()).is_err());
        assert!(!app.tabs.current().unwrap().dirty());
        changes["changeAnnotations"] = json!({
            "usage":{"label":"External usage","description":"Review these names","needsConfirmation":true}
        });
        app.symbol_reply(request(&app), changes.clone()).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "review");
        let check = |body: String| {
            assert_eq!(
                body.matches("Confirmation required · External usage")
                    .count(),
                1
            );
            assert!(body.contains("Review these names") && body.contains("Rename to new"));
        };
        check(app.ui.review.get_untracked());
        assert!(app.ui.review.get_untracked().contains("No edits selected"));
        app.act(Action::ReviewEdit(app.review_id, 3)).unwrap();
        check(app.ui.review.get_untracked());
        assert!(app.ui.review.get_untracked().contains("+old + new"));
        assert!(!app.tabs.current().unwrap().dirty());
        app.act(Action::Review(app.review_id, true)).unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "old + new\n");
        app.cmd("undo").unwrap();
        assert!(!app.tabs.current().unwrap().dirty());

        changes["changeAnnotations"]["usage"]["needsConfirmation"] = json!(false);
        app.symbol_reply(request(&app), changes).unwrap();
        assert!(app.review.is_none());
        assert_eq!(app.tabs.current().unwrap().text, "new + new\n");
        assert_eq!(workspace::read(&path).unwrap(), "old + old\n");
    }

    #[test]
    fn rename_stages_closed_files_and_undo_without_disk_writes() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "old").unwrap();
        std::fs::write(&b, "\u{feff}old\r\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(a.clone(), Some((1, 1))).unwrap();
        let active = app.tabs.active;
        let snapshot = Snapshot::capture(&app, "new".into());
        let changes = json!({"changes":{(uri(&a)):[edit(0,3,"new")],(uri(&b)):[edit(0,3,"new")]}});
        let files = stage(&app, &snapshot, &changes).unwrap();
        assert_eq!(app.tabs.docs.len(), 1);
        apply(&mut app, files);
        assert_eq!(app.tabs.active, active);
        assert_eq!(app.tabs.docs.len(), 2);
        assert!(app.tabs.docs.iter().all(Document::dirty));
        assert_eq!(app.tabs.docs[1].disk_text(), "\u{feff}new\r\n");
        assert_eq!(workspace::read(&b).unwrap(), "\u{feff}old\r\n");
        assert_eq!(workspace::read(&a).unwrap(), "old");
        for d in &mut app.tabs.docs {
            app.editors.get_mut(&d.id).unwrap().undo(d);
            assert!(!d.dirty());
        }
    }

    #[test]
    fn a_single_bad_target_rejects_the_entire_workspace_edit() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let root = base.join("project");
        std::fs::create_dir(&root).unwrap();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        let outside = base.join("outside.rs");
        for path in [&a, &b, &outside] {
            std::fs::write(path, "old").unwrap();
        }
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(a.clone(), Some((1, 1))).unwrap();
        let mut snapshot = Snapshot::capture(&app, "new".into());
        snapshot.open.get_mut(&app.tabs.active.unwrap()).unwrap().2 = Some(4);
        let first = json!({"textDocument":{"uri":uri(&a),"version":4},"edits":[edit(0,3,"new")]});
        let first_only = json!({"documentChanges":[first]});
        assert!(stage(&app, &snapshot, &first_only).is_ok());
        for bad in [
            json!({"textDocument":{"uri":uri(&b),"version":3},"edits":[edit(0,3,"new")]}),
            json!({"textDocument":{"uri":uri(&b),"version":null},"edits":[edit(0,4,"new")]}),
            json!({"textDocument":{"uri":uri(&outside)},"edits":[edit(0,3,"new")]}),
            json!({"textDocument":{"uri":"https://example.org/file.rs"},"edits":[edit(0,3,"new")]}),
            json!({"kind":"delete","uri":uri(&b)}),
            first.clone(),
        ] {
            assert!(stage(&app, &snapshot, &json!({"documentChanges":[first,bad]})).is_err());
            assert_eq!(app.tabs.docs.len(), 1);
            assert_eq!(app.tabs.current().unwrap().text, "old");
        }
        let stale = json!({"documentChanges":[{"textDocument":{"uri":uri(&a),"version":3},"edits":[edit(0,3,"new")]}]});
        assert!(stage(&app, &snapshot, &stale).is_err());
        std::fs::write(&a, "external").unwrap();
        assert!(stage(&app, &snapshot, &first_only).is_err());
        assert!(!app.tabs.current().unwrap().dirty());
    }
}
