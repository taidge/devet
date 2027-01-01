//! Simulate documentChanges in order. Each file has a single disk operation
//! from its original to its final path, even if it changes names in between.
use super::super::refactor_preview::visible;
use super::*;
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_BODY: usize = 128 * 1024;
const LIMIT: &str = "Workspace edit is too large to review in full";
const OVERLAP: &str = "Conflicting file operations in workspace edit";

struct File {
    before: Option<PathBuf>,
    path: PathBuf,
    // Index of this identity's create or move in the independent batch.
    operation: Option<usize>,
    disk: String,
    version: Option<i64>,
    dirty: bool,
    deleted: bool,
    // Only allocate an editor model if this file receives text edits.
    text: Option<(String, Document)>,
}

struct Staging<'a> {
    app: &'a App,
    snapshot: &'a Snapshot,
    now: Snapshot,
    root: PathBuf,
    files: Vec<File>,
    ops: Vec<FileOp>,
    resources: Vec<PathBuf>,
    body: String,
    remaining: usize,
    columns: u64,
    edits: usize,
    work: usize,
}

pub(super) fn stage_resources(
    app: &App,
    snapshot: &Snapshot,
    edit: &Value,
) -> Result<Plan, String> {
    let changes = edit["documentChanges"]
        .as_array()
        .ok_or("Expected documentChanges")?;
    if changes.len() > 128 {
        return Err(LIMIT.into());
    }
    if !changes.iter().any(|item| item.get("kind").is_some()) {
        return Err("Expected a workspace file operation".into());
    }
    stage_selected(app, snapshot, edit)?.ok_or_else(|| "No workspace changes".into())
}

// After filtering a reviewed proposal there may be only text edits, or no
// effective changes at all. Invalid or conflicting edits still return Err.
pub(super) fn stage_selected(
    app: &App,
    snapshot: &Snapshot,
    edit: &Value,
) -> Result<Option<Plan>, String> {
    stage(app, snapshot, edit, true)
}

// Recheck input bytes and exact outputs without running the line diff again.
// Only a byte-for-byte match with a previously rendered plan may be committed.
pub(super) fn recheck(
    app: &App,
    snapshot: &Snapshot,
    edit: &Value,
    approved: &Plan,
) -> Result<Plan, String> {
    let candidate = stage(app, snapshot, edit, false)?.ok_or(STALE)?;
    if !approved.same_changes(&candidate) {
        return Err(STALE.into());
    }
    Ok(candidate)
}

fn stage(
    app: &App,
    snapshot: &Snapshot,
    edit: &Value,
    render: bool,
) -> Result<Option<Plan>, String> {
    let changes = edit["documentChanges"]
        .as_array()
        .ok_or("Expected documentChanges")?;
    if changes.len() > 128 {
        return Err(LIMIT.into());
    }
    if !edit["changes"].is_null() {
        return Err("Cannot combine changes and documentChanges".into());
    }
    let mut stage = Staging {
        app,
        snapshot,
        now: snapshot.recapture(app),
        root: dunce::canonicalize(&app.root).map_err(|e| e.to_string())?,
        files: Vec::new(),
        ops: Vec::new(),
        resources: Vec::new(),
        body: String::new(),
        remaining: MAX_BYTES,
        columns: MAX_BYTES as u64,
        edits: 4096,
        work: MAX_BYTES * 2,
    };
    for item in changes {
        if item.get("kind").is_some() {
            stage.operation(item)?;
        } else {
            stage.text(item)?;
        }
    }
    stage.finish(render)
}

fn path_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    return PathBuf::from(path.to_string_lossy().to_lowercase());
    #[cfg(not(windows))]
    path.to_owned()
}

fn local(root: &Path, raw: &Value) -> Result<PathBuf, String> {
    let uri = raw.as_str().ok_or("Missing file URI")?;
    let path = crate::lsp::navigation::local_path(uri).ok_or("Expected a local file URI")?;
    // URL parsing normalizes dot segments. Never silently reinterpret a
    // relative traversal or translate a separator embedded in a filename.
    if uri.split('/').any(|part| {
        let part = part.replace("%2e", ".").replace("%2E", ".");
        matches!(part.as_str(), "." | "..")
    }) || devet_search_document::is_search(&path)
    {
        return Err("Unsupported workspace edit path".into());
    }
    workspace::ops::check_resource(root, &path)?;
    Ok(path)
}

fn relative_name<'a>(root: &Path, path: &'a Path) -> Result<&'a str, String> {
    path.strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(|| "Invalid workspace path".into())
}

impl Staging<'_> {
    fn finish(mut self, render: bool) -> Result<Option<Plan>, String> {
        let mut buffers = BufferGroup::default();
        let mut inputs = Vec::new();
        // Discovery order, rather than map iteration, is part of the
        // confirmation token. Read all original bytes exactly once.
        for file in self.files {
            if let Some(before) = &file.before {
                inputs.push((before.clone(), file.disk.clone()));
            }
            let Some((old, doc)) = file.text else {
                continue;
            };
            if old == doc.text {
                continue;
            }
            buffers.0.push(BufferEdit {
                before: file.before,
                after: file.path,
                disk: file.disk,
                old,
                new: doc.text,
            });
        }
        if self.ops.is_empty() && buffers.0.is_empty() {
            return Ok(None);
        }
        if !render {
            return Ok(Some(Plan {
                ops: self.ops,
                buffers,
                body: String::new(),
                inputs,
            }));
        }
        let start = Instant::now();
        for file in &buffers.0 {
            if file
                .old
                .lines()
                .chain(file.new.lines())
                .take(200_001)
                .count()
                > 200_000
            {
                return Err(LIMIT.into());
            }
            let remaining = Duration::from_millis(750)
                .checked_sub(start.elapsed())
                .ok_or(LIMIT)?;
            let patch = similar::TextDiff::configure()
                .timeout(remaining.min(Duration::from_millis(100)))
                .diff_lines(file.old.as_str(), file.new.as_str())
                .unified_diff()
                .context_radius(2)
                .to_string();
            if patch.is_empty() || patch.len() > MAX_BODY {
                return Err(LIMIT.into());
            }
            let before = match &file.before {
                Some(path) => visible(relative_name(&self.root, path)?),
                None => "/dev/null".to_owned(),
            };
            let after = visible(relative_name(&self.root, &file.after)?);
            self.body
                .push_str(&format!("\n--- {before}\n+++ {after}\n"));
            for line in patch.lines() {
                if line.len() > 8192 {
                    return Err(LIMIT.into());
                }
                if line.starts_with(['+', '-', ' ']) && line.contains('\\') {
                    self.body.push_str(&visible(&line.replace('\\', "\\\\")));
                } else {
                    self.body.push_str(&visible(line));
                }
                self.body.push('\n');
                if self.body.len() > MAX_BODY {
                    return Err(LIMIT.into());
                }
            }
        }
        if self.body.lines().count() > 2000 {
            return Err(LIMIT.into());
        }
        Ok(Some(Plan {
            ops: self.ops,
            buffers,
            body: self.body,
            inputs,
        }))
    }

    fn line(&mut self, line: String) -> Result<(), String> {
        if line.len() > 8192 || self.body.len() + line.len() + 1 > MAX_BODY {
            return Err(LIMIT.into());
        }
        self.body.push_str(&line);
        self.body.push('\n');
        Ok(())
    }

    // Match the journal's conflict rules before showing a confirmation.
    fn reserve(&mut self, path: &Path) -> Result<(), String> {
        let key = path_key(path);
        if self
            .resources
            .iter()
            .any(|p| p.starts_with(&key) || key.starts_with(p))
        {
            return Err(OVERLAP.into());
        }
        self.resources.push(key);
        Ok(())
    }

    fn existing(&mut self, path: &Path) -> Result<Option<usize>, String> {
        if let Some(i) = self.files.iter().position(|file| file.path == path) {
            return if self.files[i].deleted {
                Err(OVERLAP.into())
            } else {
                Ok(Some(i))
            };
        }
        // A retired path may be the original name (still on disk) or an
        // intermediate name (never created). Neither may be used again.
        if self.resources.contains(&path_key(path)) {
            return Err(OVERLAP.into());
        }
        let open = self.app.tabs.find_path(path);
        let previous = self.snapshot.open.values().any(|(_, p, _)| p == path);
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Err("Only regular files can participate in a workspace edit".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !previous && open.is_none() => {
                return Ok(None);
            }
            Err(_) => return Err(STALE.into()),
        };
        if meta.len() > workspace::MAX_BYTES || self.files.len() >= 64 {
            return Err(LIMIT.into());
        }
        let disk = workspace::read(path)?;
        self.remaining = self.remaining.checked_sub(disk.len()).ok_or(LIMIT)?;
        let (version, dirty) = if let Some(id) = open {
            let expected = self.snapshot.open.get(&id).ok_or(STALE)?;
            let doc = self
                .app
                .tabs
                .docs
                .iter()
                .find(|d| d.id == id)
                .ok_or(STALE)?;
            if self.now.open.get(&id) != Some(expected)
                || expected.1.as_path() != path
                || doc.original() != disk
                || (doc.dirty() && expected.2.is_none())
            {
                return Err(STALE.into());
            }
            if doc.dirty() {
                self.remaining = self.remaining.checked_sub(doc.text.len()).ok_or(LIMIT)?;
            }
            (expected.2, doc.dirty())
        } else {
            if previous || meta.modified().map_err(|e| e.to_string())? > self.snapshot.requested {
                return Err(STALE.into());
            }
            (None, false)
        };
        let index = self.files.len();
        self.files.push(File {
            before: Some(path.to_owned()),
            path: path.to_owned(),
            operation: None,
            disk,
            version,
            dirty,
            deleted: false,
            text: None,
        });
        Ok(Some(index))
    }

    fn operation(&mut self, change: &Value) -> Result<(), String> {
        if !supported_operation(change) || change.get("annotationId").is_some() {
            return Err("Unsupported workspace file operation or options".into());
        }
        let options = &change["options"];
        let root = self.root.as_path();
        let kind = change["kind"].as_str().ok_or("Invalid file operation")?;
        let path = local(
            root,
            if kind == "rename" {
                &change["oldUri"]
            } else {
                &change["uri"]
            },
        )?;
        let label = visible(relative_name(root, &path)?);
        let existing = self.existing(&path)?;
        let op = match kind {
            "create" => {
                if existing.is_some() {
                    if options["ignoreIfExists"] == true {
                        return self.line(format!("Skip create (exists) · {label}"));
                    }
                    return Err("Create target already exists".into());
                }
                if self.files.len() >= 64 {
                    return Err(LIMIT.into());
                }
                self.reserve(&path)?;
                let name = relative_name(&self.root, &path)?;
                let op = FileOp::prepare(&self.root, Kind::File, None, name)?;
                self.files.push(File {
                    before: None,
                    path,
                    operation: Some(self.ops.len()),
                    disk: String::new(),
                    version: None,
                    dirty: false,
                    deleted: false,
                    text: None,
                });
                self.line(format!("Create empty file · {label}"))?;
                op
            }
            "rename" => {
                let index = existing.ok_or("Missing rename source")?;
                let to = local(&self.root, &change["newUri"])?;
                if path_key(&to) == path_key(&path) {
                    return Err(OVERLAP.into());
                }
                let name = relative_name(&self.root, &to)?;
                let description = format!("{label} → {}", visible(name));
                if self.existing(&to)?.is_some() {
                    if options["ignoreIfExists"] == true {
                        return self.line(format!("Skip rename (target exists) · {description}"));
                    }
                    return Err("Rename target already exists".into());
                }
                if self.files[index].dirty {
                    return Err("Save the rename source before applying this change".into());
                }
                let previous = self.files[index].operation;
                if previous.is_none() {
                    self.reserve(&path)?;
                }
                self.reserve(&to)?;
                let source = self.files[index].before.as_deref();
                let kind = if source.is_some() {
                    Kind::Move
                } else {
                    Kind::File
                };
                let op = FileOp::prepare(&self.root, kind, source, name)?;
                if op.directory {
                    return Err(STALE.into());
                }
                self.files[index].path = to;
                self.line(format!("Rename · {description}"))?;
                if let Some(slot) = previous {
                    self.ops[slot] = op;
                    return Ok(());
                }
                self.files[index].operation = Some(self.ops.len());
                op
            }
            "delete" => {
                let Some(index) = existing else {
                    if options["ignoreIfNotExists"] == true {
                        return self.line(format!("Skip delete (missing) · {label}"));
                    }
                    return Err("Missing delete target".into());
                };
                self.reserve(&path)?;
                let file = &mut self.files[index];
                if file.dirty || file.text.is_some() {
                    return Err("Cannot delete a modified file in a workspace edit".into());
                }
                let op = FileOp::prepare(&self.root, Kind::Trash, Some(&path), "")?;
                file.deleted = true;
                self.line(format!("Move to Trash · {label}"))?;
                op
            }
            _ => return Err("Unknown workspace file operation".into()),
        };
        if op.directory || self.ops.len() >= 32 {
            return Err("Only batches of up to 32 regular files are supported".into());
        }
        self.ops.push(op);
        Ok(())
    }

    fn text(&mut self, change: &Value) -> Result<(), String> {
        let document = &change["textDocument"];
        let path = local(&self.root, &document["uri"])?;
        let index = self.existing(&path)?.ok_or("Missing text edit target")?;
        let file = &mut self.files[index];
        if !document["version"].is_null() {
            let version = document["version"]
                .as_i64()
                .ok_or("Invalid document version")?;
            if file.version != Some(version) {
                return Err(STALE.into());
            }
        }
        let edits = change["edits"]
            .as_array()
            .ok_or("Invalid workspace text edits")?;
        if edits.is_empty() {
            return Ok(());
        }
        self.edits = self.edits.checked_sub(edits.len()).ok_or(LIMIT)?;
        for edit in edits {
            if !edit["snippet"].is_null() || edit.get("annotationId").is_some() {
                return Err("Only plain text edits are supported".into());
            }
            let new = edit["newText"].as_str().ok_or("Missing replacement text")?;
            self.remaining = self.remaining.checked_sub(new.len()).ok_or(LIMIT)?;
            for end in ["start", "end"] {
                let column = edit["range"][end]["character"]
                    .as_u64()
                    .ok_or("Invalid UTF-16 column")?;
                self.columns = self.columns.checked_sub(column).ok_or(LIMIT)?;
            }
        }
        if file.text.is_none() {
            let raw = if file.dirty {
                self.app
                    .tabs
                    .docs
                    .iter()
                    .find(|d| d.path.as_ref() == Some(&path))
                    .ok_or(STALE)?
                    .disk_text()
            } else {
                file.disk.clone()
            };
            let doc = Tabs::default().preview(path.clone(), raw);
            file.text = Some((doc.text.clone(), doc));
        }
        let (_, doc) = file.text.as_mut().ok_or(STALE)?;
        self.work = self.work.checked_sub(doc.text.len()).ok_or(LIMIT)?;
        let patch = patch(doc, edits, 0)?;
        patch.check_size(doc, doc.disk_text().len())?;
        Editor::default().replace_and_select(doc, patch.range, patch.text, 0..0);
        if doc.disk_text().len() as u64 > workspace::MAX_BYTES {
            return Err(LIMIT.into());
        }
        self.line(format!(
            "Text edits ({}) · {}",
            edits.len(),
            visible(relative_name(&self.root, &path)?)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(test: impl FnOnce(&mut App, &Path)) {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let source = root.join("source.rs");
        fs::write(&source, "\u{feff}🦀old\r\nsecond\r\n").unwrap();
        fs::write(root.join("closed.rs"), "old\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(source, None).unwrap();
        test(&mut app, &root);
    }

    fn uri(path: &Path) -> String {
        Url::from_file_path(path).unwrap().to_string()
    }

    fn replace(path: &Path, start: usize, end: usize, new: &str) -> Value {
        json!({"textDocument":{"uri":uri(path),"version":null},"edits":[{
            "range":{"start":{"line":0,"character":start},"end":{"line":0,"character":end}},
            "newText":new
        }]})
    }

    fn rename(from: &Path, to: &Path) -> Value {
        json!({"kind":"rename","oldUri":uri(from),"newUri":uri(to)})
    }

    fn prepare(app: &App, changes: Vec<Value>) -> Result<Plan, String> {
        stage_resources(
            app,
            &Snapshot::capture(app, String::new()),
            &json!({"documentChanges":changes}),
        )
    }

    #[test]
    fn interleaved_chains_keep_original_inputs_and_only_emit_final_operations() {
        fixture(|app, root| {
            let source = root.join("source.rs");
            let middle = root.join("middle.rs");
            let dest = root.join("dest.rs");
            let first = root.join("created.rs");
            let last = root.join("final.rs");
            let changes = vec![
                replace(&source, 2, 5, "hello"),
                rename(&source, &middle),
                json!({"kind":"create","uri":uri(&first)}),
                replace(&first, 0, 0, "first\r\n"),
                replace(&middle, 2, 7, "值"),
                rename(&first, &last),
                rename(&middle, &dest),
                replace(&dest, 3, 3, "!"),
                replace(&last, 0, 5, "last"),
            ];
            let plan = prepare(app, changes.clone()).unwrap();
            assert_eq!(plan, prepare(app, changes.clone()).unwrap());
            assert_eq!(plan.ops.len(), 2);
            assert_eq!(plan.ops[0].kind, Kind::Move);
            assert_eq!(plan.ops[0].source.as_ref(), Some(&source));
            assert_eq!(plan.ops[0].target.as_ref(), Some(&dest));
            assert_eq!(plan.ops[1].kind, Kind::File);
            assert!(plan.ops[1].source.is_none());
            assert_eq!(plan.ops[1].target.as_ref(), Some(&last));
            assert_eq!(
                plan.inputs,
                [(source.clone(), "\u{feff}🦀old\r\nsecond\r\n".to_owned())]
            );
            let moved = &plan.buffers.0[0];
            assert_eq!(moved.before.as_ref(), Some(&source));
            assert_eq!(moved.after, dest);
            assert_eq!(moved.old, "🦀old\nsecond\n");
            assert_eq!(moved.new, "🦀值!\nsecond\n");
            let created = &plan.buffers.0[1];
            assert!(created.before.is_none());
            assert_eq!(created.after, last);
            assert_eq!(created.new, "last\n");
            assert!(plan.body.contains("Rename · middle.rs → dest.rs"));
            assert!(plan.body.contains("--- source.rs\n+++ dest.rs"));
            assert!(plan.body.contains("--- /dev/null\n+++ final.rs"));
            assert!(source.exists() && !middle.exists() && !first.exists());
            assert!(!dest.exists() && !last.exists());
            // An intermediate path is checked even though the final journal
            // will never write there.
            fs::write(&middle, "occupied").unwrap();
            assert!(prepare(app, changes).is_err());
        });
    }

    #[test]
    fn retired_names_cycles_and_conflicting_resources_are_rejected() {
        fixture(|app, root| {
            let a = root.join("source.rs");
            let b = root.join("middle.rs");
            let c = root.join("dest.rs");
            let existing = root.join("closed.rs");
            for extra in [
                rename(&c, &a),
                rename(&c, &b),
                rename(&c, &c),
                rename(&a, &root.join("other.rs")),
                rename(&existing, &b),
                replace(&a, 2, 5, "stale"),
                replace(&b, 2, 5, "stale"),
                json!({"kind":"create","uri":uri(&b),"options":{"ignoreIfExists":true}}),
                json!({"kind":"create","uri":uri(&b.join("child"))}),
                json!({"kind":"delete","uri":uri(&c)}),
                rename(&c, &root.parent().unwrap().join("outside.rs")),
            ] {
                assert!(prepare(app, vec![rename(&a, &b), rename(&b, &c), extra]).is_err());
            }
            assert!(
                prepare(
                    app,
                    vec![
                        json!({"kind":"create","uri":uri(&b)}),
                        rename(&b, &c),
                        rename(&c, &b),
                    ]
                )
                .is_err()
            );
        });
    }

    #[test]
    fn ignored_conflicts_do_not_rename_or_reassign_either_file() {
        fixture(|app, root| {
            let source = root.join("source.rs");
            let existing = root.join("closed.rs");
            let middle = root.join("middle.rs");
            let dest = root.join("dest.rs");
            let mut ignored = rename(&middle, &existing);
            ignored["options"] = json!({"ignoreIfExists":true});
            let plan = prepare(
                app,
                vec![
                    json!({"kind":"create","uri":uri(&source),"options":{"ignoreIfExists":true}}),
                    rename(&source, &middle),
                    ignored,
                    replace(&middle, 2, 5, "moved"),
                    replace(&existing, 0, 3, "unrelated"),
                    rename(&middle, &dest),
                ],
            )
            .unwrap();
            assert_eq!(plan.ops.len(), 1);
            assert_eq!(plan.ops[0].source.as_ref(), Some(&source));
            assert_eq!(plan.ops[0].target.as_ref(), Some(&dest));
            assert_eq!(plan.inputs.len(), 2);
            assert_eq!(plan.buffers.0[0].new, "🦀moved\nsecond\n");
            assert_eq!(plan.buffers.0[1].after, existing);
            assert_eq!(plan.buffers.0[1].new, "unrelated\n");
            assert!(plan.body.contains("Skip create") && plan.body.contains("Skip rename"));
        });
    }

    #[test]
    fn subsets_allow_only_text_or_no_effect_but_still_validate_edits() {
        fixture(|app, root| {
            let source = root.join("source.rs");
            let snapshot = Snapshot::capture(app, String::new());
            let selected = |changes: Vec<Value>| {
                stage_selected(app, &snapshot, &json!({"documentChanges":changes}))
            };
            let text = replace(&source, 2, 5, "only text");
            assert!(prepare(app, vec![text.clone()]).is_err());
            let plan = selected(vec![text]).unwrap().unwrap();
            assert!(plan.ops.is_empty());
            assert_eq!(plan.buffers.0[0].new, "🦀only text\nsecond\n");
            assert!(selected(vec![]).unwrap().is_none());
            assert!(
                selected(vec![replace(&source, 2, 5, "old")])
                    .unwrap()
                    .is_none()
            );
            let skipped =
                json!({"kind":"create","uri":uri(&source),"options":{"ignoreIfExists":true}});
            assert!(prepare(app, vec![skipped.clone()]).is_err());
            assert!(selected(vec![skipped]).unwrap().is_none());
            assert!(selected(vec![replace(&source, 1, 2, "invalid")]).is_err());
            assert!(selected(vec![replace(&root.join("absent.rs"), 0, 0, "invalid")]).is_err());
        });
    }

    #[test]
    fn ordered_text_edits_follow_rename_and_create_without_touching_disk_or_tabs() {
        fixture(|app, root| {
            let from = root.join("source.rs");
            let to = root.join("renamed.rs");
            let new = root.join("new file.rs");
            let remove = root.join("closed.rs");
            let changes = vec![
                replace(&from, 2, 5, "hello"),
                json!({"kind":"rename","oldUri":uri(&from),"newUri":uri(&to)}),
                replace(&to, 2, 7, "新名"),
                json!({"kind":"create","uri":uri(&new)}),
                replace(&new, 0, 0, "hello\r\nworld\n"),
                json!({"kind":"delete","uri":uri(&remove)}),
            ];
            let plan = prepare(app, changes.clone()).unwrap();
            assert_eq!(plan, prepare(app, changes).unwrap());
            assert_eq!(
                plan.ops.iter().map(|op| op.kind).collect::<Vec<_>>(),
                [Kind::Move, Kind::File, Kind::Trash]
            );
            assert_eq!(
                plan.inputs,
                [
                    (from.clone(), "\u{feff}🦀old\r\nsecond\r\n".to_owned()),
                    (remove.clone(), "old\n".to_owned()),
                ]
            );
            assert_eq!(plan.buffers.0.len(), 2);
            let moved = &plan.buffers.0[0];
            assert_eq!(moved.before.as_ref(), Some(&from));
            assert_eq!(moved.after, to);
            assert_eq!(moved.disk, "\u{feff}🦀old\r\nsecond\r\n");
            assert_eq!(moved.old, "🦀old\nsecond\n");
            assert_eq!(moved.new, "🦀新名\nsecond\n");
            let created = &plan.buffers.0[1];
            assert_eq!(created.before, None);
            assert_eq!(created.after, new);
            assert!(created.disk.is_empty() && created.old.is_empty());
            assert_eq!(created.new, "hello\nworld\n");
            assert!(plan.body.contains("--- source.rs\n+++ renamed.rs"));
            assert!(plan.body.contains("-🦀old\n+🦀新名"));
            assert!(plan.body.contains("Move to Trash · closed.rs"));
            assert!(plan.body.contains("+hello\n+world"));
            assert!(from.is_file() && remove.is_file() && !new.exists() && !to.exists());
            assert_eq!(app.tabs.docs.len(), 1);
            assert!(!app.tabs.current().unwrap().dirty());
        });
    }

    #[test]
    fn ignored_operations_leave_only_effective_existing_file_edits() {
        fixture(|app, root| {
            let source = root.join("source.rs");
            let closed = root.join("closed.rs");
            let missing = root.join("absent.rs");
            let ignore = json!({"ignoreIfExists":true});
            let mut changes = vec![
                json!({"kind":"rename","oldUri":uri(&source),"newUri":uri(&closed),"options":ignore}),
                json!({"kind":"delete","uri":uri(&missing),"options":{"ignoreIfNotExists":true}}),
            ];
            assert!(prepare(app, changes.clone()).is_err());
            changes.push(replace(&source, 2, 5, "old"));
            changes.push(replace(&closed, 0, 3, "fix\u{202e}"));
            let plan = prepare(app, changes).unwrap();
            assert!(plan.ops.is_empty());
            assert_eq!(plan.inputs.len(), 2);
            assert_eq!(plan.buffers.0.len(), 1);
            assert_eq!(plan.buffers.0[0].before.as_ref(), Some(&closed));
            assert!(plan.body.contains("Skip rename"));
            assert!(plan.body.contains("+fix\\u{202e}"));
            assert!(!plan.body.contains('\u{202e}'));
            let plan = prepare(
                app,
                vec![
                    json!({"kind":"create","uri":uri(&closed),"options":ignore}),
                    replace(&closed, 0, 3, "new"),
                ],
            )
            .unwrap();
            assert!(plan.ops.is_empty());
            assert_eq!(plan.buffers.0[0].old, "old\n");
        });
    }

    #[test]
    fn unsupported_or_order_dependent_file_batches_never_stage() {
        fixture(|app, root| {
            let a = root.join("source.rs");
            let b = root.join("closed.rs");
            let c = root.join("new.rs");
            let create = json!({"kind":"create","uri":uri(&c)});
            let rename = json!({"kind":"rename","oldUri":uri(&a),"newUri":uri(&c)});
            let delete = json!({"kind":"delete","uri":uri(&a)});
            let mut versioned = replace(&c, 0, 0, "hello");
            versioned["textDocument"]["version"] = json!(1);
            for changes in [
                vec![rename.clone(), replace(&a, 2, 5, "stale")],
                vec![delete.clone(), replace(&a, 2, 5, "stale")],
                vec![replace(&a, 2, 5, "lost"), delete],
                vec![create.clone(), rename],
                vec![
                    create.clone(),
                    json!({"kind":"create","uri":uri(&c.join("file"))}),
                ],
                vec![json!({"kind":"rename","oldUri":uri(&a),"newUri":uri(&b)})],
                vec![json!({"kind":"create","uri":uri(&c),"options":{"overwrite":true}})],
                vec![json!({"kind":"create","uri":uri(&c),"options":{"other":false}})],
                vec![json!({"kind":"delete","uri":uri(&a),"options":{"recursive":true}})],
                vec![create.clone(), replace(&a, 1, 2, "bad")],
                vec![create.clone(), versioned],
                vec![create.clone(), replace(&c, 0, 0, &"x".repeat(8193))],
            ] {
                assert!(prepare(app, changes).is_err());
            }
            assert!(!c.exists() && a.exists() && b.exists());
        });
    }

    #[test]
    fn refuses_paths_outside_regular_local_workspace_files() {
        fixture(|app, root| {
            let dir = root.join("dir");
            fs::create_dir(&dir).unwrap();
            let nested = root.join("nested");
            fs::create_dir_all(nested.join(".git")).unwrap();
            for path in [
                uri(&dir),
                uri(&root.join(".git/config")),
                uri(&nested.join("file")),
                uri(&root.join("saved.CODE-SEARCH")),
                uri(&root.parent().unwrap().join("outside")),
                format!("{}/%2e%2e/test", uri(&dir)),
                "file://server/share/x".into(),
                "https://example.invalid/file".into(),
            ] {
                assert!(
                    prepare(
                        app,
                        vec![json!({"kind":"create","uri":path,"options":{"ignoreIfExists":true}})]
                    )
                    .is_err()
                );
            }
            #[cfg(unix)]
            {
                let alias = root.join("alias");
                std::os::unix::fs::symlink(&dir, &alias).unwrap();
                assert!(
                    prepare(
                        app,
                        vec![json!({"kind":"create","uri":uri(&alias.join("x"))})]
                    )
                    .is_err()
                );
            }
        });
    }

    #[test]
    fn closed_file_bytes_and_open_file_revisions_are_part_of_the_review() {
        fixture(|app, root| {
            let source = root.join("source.rs");
            let closed = root.join("closed.rs");
            let mut snapshot = Snapshot::capture(app, String::new());
            snapshot.requested += Duration::from_secs(10);
            let proposal = json!({"documentChanges":[
                {"kind":"create","uri":uri(&root.join("new"))},
                replace(&source,2,5,"new"),replace(&closed,0,3,"new")
            ]});
            let first = stage_resources(app, &snapshot, &proposal).unwrap();
            fs::write(&closed, "old\nchanged\n").unwrap();
            let second = stage_resources(app, &snapshot, &proposal).unwrap();
            assert_ne!(first.inputs, second.inputs);
            let (doc, ed) = app.active().unwrap();
            ed.insert(doc, "x");
            ed.undo(doc);
            assert!(stage_resources(app, &snapshot, &proposal).is_err());
        });
    }
}
