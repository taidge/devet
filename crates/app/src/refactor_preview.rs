//! A review authorizes one text-only WorkspaceEdit against the exact inputs
//! shown in the diff. No new tab is published until all checks have passed.
use super::*;
#[path = "refactor_file_diff.rs"]
mod file_diff;
#[path = "refactor_tree.rs"]
pub(super) mod tree;
use std::time::{Duration, Instant};

pub(super) const MAX_FILES: usize = 32;
const MAX_EDITS: usize = 4096;
pub(super) const INPUT_BYTES: usize = 16 * 1024 * 1024;
pub(super) const REVIEW_BYTES: usize = 128 * 1024;
pub(super) const REVIEW_LINES: usize = 2000;
pub(super) const TOO_LARGE: &str =
    "Refactor is too large to preview in full. Request a smaller change.";
const STALE: &str = "Refactor inputs changed since preview. Request a new preview.";

#[derive(PartialEq, Eq)]
pub(super) struct Original {
    path: PathBuf,
    disk: String,
    // Preserve unsaved content and its actual line endings as well.
    open: Option<(u64, String)>,
    changed: bool,
}

pub(in crate::app) struct RefactorPreview {
    root: PathBuf,
    source: ReviewSource,
    title: String,
    snapshot: Snapshot,
    edit: Value,
    originals: Vec<Original>,
    notes: String,
    title_first: bool,
    selected: Vec<Vec<bool>>,
    // One entry for each annotated edit, keyed by file and provider index.
    annotations: HashMap<(usize, usize), (String, bool)>,
    effective: bool,
    by_type: bool,
    collapsed: HashSet<usize>,
    structure: tree::Structure,
}

// Bound work before stage loads any file. Unlike a normal rename we keep the
// originals for the duration of a modal review.
fn targets(app: &App, edit: &Value) -> Result<Vec<PathBuf>, String> {
    let root = dunce::canonicalize(&app.root).map_err(|e| e.to_string())?;
    let mut paths = Vec::new();
    let mut remaining = INPUT_BYTES;
    let mut edits = MAX_EDITS;
    // Offsets scans from the start of the line for each distinct column.
    // Bound that work even for thousands of edits on one minified line.
    let mut columns = INPUT_BYTES as u64;
    let mut add = |uri: &str, list: &Value| -> Result<(), String> {
        if uri.len() > 16 * 1024 {
            return Err(TOO_LARGE.into());
        }
        let list = list.as_array().ok_or("Invalid workspace edit list")?;
        edits = edits.checked_sub(list.len()).ok_or(TOO_LARGE)?;
        for change in list {
            let text = change["newText"]
                .as_str()
                .ok_or("Missing replacement text")?;
            remaining = remaining.checked_sub(text.len()).ok_or(TOO_LARGE)?;
            for key in ["start", "end"] {
                let col = change["range"][key]["character"]
                    .as_u64()
                    .ok_or("Invalid UTF-16 column")?;
                columns = columns.checked_sub(col).ok_or(TOO_LARGE)?;
            }
        }
        let path = target(&root, uri)?;
        let meta = path.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > workspace::MAX_BYTES {
            return Err(format!("Not an editable text file: {}", path.display()));
        }
        remaining = remaining
            .checked_sub(meta.len() as usize)
            .ok_or(TOO_LARGE)?;
        if let Some(id) = app.tabs.find_path(&path) {
            let doc = app.tabs.docs.iter().find(|d| d.id == id).ok_or(STALE)?;
            remaining = remaining.checked_sub(doc.text.len()).ok_or(TOO_LARGE)?;
        }
        if !list.is_empty() {
            paths.push(path);
        }
        Ok(())
    };
    if let Some(changes) = edit["changes"].as_object() {
        if changes.len() > MAX_FILES {
            return Err(TOO_LARGE.into());
        }
        for (uri, list) in changes {
            add(uri, list)?;
        }
    } else if let Some(changes) = edit["documentChanges"].as_array() {
        if changes.len() > MAX_FILES {
            return Err(TOO_LARGE.into());
        }
        for change in changes {
            let uri = change["textDocument"]["uri"]
                .as_str()
                .ok_or("Missing target URI")?;
            add(uri, &change["edits"])?;
        }
    }
    Ok(paths)
}

pub(super) fn checked(
    app: &App,
    snapshot: &Snapshot,
    edit: &Value,
) -> Result<(Vec<Staged>, Vec<Original>), String> {
    let paths = targets(app, edit)?;
    // stage checks versions supplied by the server. Also check the current
    // client version, including for edits with an omitted or null version.
    let now = snapshot.recapture(app);
    for id in app
        .tabs
        .active
        .filter(|_| snapshot.sender.is_none())
        .into_iter()
        .chain(paths.iter().filter_map(|p| app.tabs.find_path(p)))
    {
        if !snapshot.open.contains_key(&id) || now.open.get(&id) != snapshot.open.get(&id) {
            return Err(STALE.into());
        }
    }
    let files = stage(app, snapshot, edit)?;
    let mut originals = Vec::with_capacity(paths.len());
    for path in paths {
        let file = files.iter().find(|f| f.path == path);
        let (disk, open) = if let Some(id) = app.tabs.find_path(&path) {
            let doc = app.tabs.docs.iter().find(|d| d.id == id).ok_or(STALE)?;
            // stage already checked original() against the bytes on disk.
            (doc.original(), Some((id, doc.disk_text())))
        } else {
            let raw = match file.and_then(|f| f.raw.as_ref()) {
                Some(raw) => raw.clone(),
                // stage omits unchanged files. They are still inputs.
                None => workspace::read(&path)?,
            };
            (raw, None)
        };
        originals.push(Original {
            path,
            disk,
            open,
            changed: file.is_some(),
        });
    }
    Ok((files, originals))
}

// Keep filenames and source text from injecting headers or reversing diff
// markers. Escape hidden controls explicitly rather than dropping characters.
pub(super) fn visible(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c == '\t' {
            out.push_str("\\t");
        } else if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) fn diff(app: &App, files: &[Staged], title: &str) -> Result<String, String> {
    let edits = files.iter().map(|f| f.patch.count).sum::<usize>();
    let edit_unit = if edits == 1 { "edit" } else { "edits" };
    let file_unit = if files.len() == 1 { "file" } else { "files" };
    let mut body = format!(
        "{title}\n{edits} {edit_unit} in {} {file_unit} · Changes will remain unsaved.\n",
        files.len()
    );
    let mut lines = 2;
    let started = Instant::now();
    for file in files {
        let mut local = Tabs::default();
        let doc = if let Some(raw) = &file.raw {
            local.open(file.path.clone(), raw.clone());
            local.current().ok_or(STALE)?
        } else {
            let id = app.tabs.find_path(&file.path).ok_or(STALE)?;
            app.tabs.docs.iter().find(|d| d.id == id).ok_or(STALE)?
        };
        let mut after = doc.text.clone();
        after.replace_range(file.patch.range.clone(), &file.patch.text);
        if doc.text.lines().chain(after.lines()).take(200_001).count() > 200_000 {
            return Err(TOO_LARGE.into());
        }
        let path = visible(
            &file
                .path
                .strip_prefix(&app.root)
                .unwrap_or(&file.path)
                .to_string_lossy(),
        );
        let remaining = Duration::from_millis(750)
            .checked_sub(started.elapsed())
            .ok_or(TOO_LARGE)?;
        let patch = similar::TextDiff::configure()
            .timeout(remaining.min(Duration::from_millis(100)))
            .diff_lines(doc.text.as_str(), after.as_str())
            .unified_diff()
            .context_radius(2)
            .to_string();
        if patch.is_empty() || patch.len() > REVIEW_BYTES || path.len() > 8192 {
            return Err(TOO_LARGE.into());
        }
        body.push_str(&format!("\n--- {path}\n+++ {path}\n"));
        lines += 3;
        for row in patch.lines() {
            lines += 1;
            if lines > REVIEW_LINES || row.len() > 8192 {
                return Err(TOO_LARGE.into());
            }
            // Disambiguate a literal "\t" (or "\u{...}") from the escaped
            // characters. Leave the unified diff's own EOF marker intact.
            if row.starts_with(['+', '-', ' ']) && row.contains('\\') {
                body.push_str(&visible(&row.replace('\\', "\\\\")));
            } else {
                body.push_str(&visible(row));
            }
            body.push('\n');
            if body.len() > REVIEW_BYTES {
                return Err(TOO_LARGE.into());
            }
        }
    }
    Ok(body)
}

// The URI and version stay in the original edit for the final full check.
// Keep precisely the same file order as targets(), including unchanged inputs
// but skipping empty arrays. Within a file the server's order is the row ID,
// independent of the source order used by patch().
fn groups(edit: &Value) -> impl Iterator<Item = &[Value]> {
    let changes = edit["changes"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.values());
    let documents = edit["documentChanges"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|change| &change["edits"]);
    changes
        .chain(documents)
        .filter_map(Value::as_array)
        .filter(|edits| !edits.is_empty())
        .map(Vec::as_slice)
}

pub(super) fn summary(change: &Value) -> (String, String) {
    let point = |p: &Value| {
        let line = p["line"].as_u64().unwrap_or(0).saturating_add(1);
        let col = p["character"].as_u64().unwrap_or(0).saturating_add(1);
        (line, col)
    };
    let (line, col) = point(&change["range"]["start"]);
    let (to, end) = point(&change["range"]["end"]);
    let label = format!("Ln {line}, Col {col}");
    let new = change["newText"].as_str().unwrap_or_default();
    let insert = (line, col) == (to, end);
    if new.is_empty() {
        let detail = if insert {
            "No change".into()
        } else {
            format!("Delete to {to}:{end}")
        };
        return (label, detail);
    }
    // Bound the input before escaping. Keep whitespace and invisible
    // characters distinguishable from a literal escape sequence.
    let head = &new[..new.floor_char_boundary(96)];
    let text = visible(&head.replace('\\', "\\\\").replace('"', "\\\""));
    let more = if head.len() < new.len() { "…" } else { "" };
    let verb = if insert { "Insert" } else { "Replace with" };
    (label, format!("{verb} \"{text}{more}\""))
}

impl RefactorPreview {
    #[cfg(test)]
    pub(in crate::app) fn for_test(app: &App, action: Value) -> Result<(Self, String), String> {
        Self::prepare_action(app, Snapshot::capture(app, String::new()), action)
    }

    pub(super) fn with_notes(mut self, notes: String) -> Self {
        self.notes = notes;
        self
    }

    pub(super) fn server_summary(&mut self, body: String) -> String {
        // Keep the origin above server-provided annotations, including
        // after the user changes the checked subset.
        self.title_first = true;
        self.summary_body(body)
    }

    fn summary_body(&self, mut body: String) -> String {
        if self.notes.is_empty() {
            return body;
        }
        if self.title_first
            && let Some(end) = body.find('\n')
        {
            body.insert_str(end + 1, &self.notes);
            body
        } else {
            format!("{}\n{body}", self.notes)
        }
    }

    fn update_selection(&mut self, app: &App, next: Vec<Vec<bool>>) -> Result<String, String> {
        let files = self.selected_files(app, &next)?;
        let body = if files.is_empty() {
            let reason = if next.iter().flatten().any(|&on| on) {
                "Selected edits make no text changes."
            } else {
                "No edits selected."
            };
            format!("{}\n{reason}\n", self.title)
        } else {
            diff(app, &files, &self.title)?
        };
        self.selected = next;
        self.effective = !files.is_empty();
        Ok(self.summary_body(body))
    }

    pub(in crate::app) fn can_apply(&self) -> bool {
        self.effective
    }

    pub(in crate::app) fn all_selected(&self) -> bool {
        self.selected.iter().flatten().all(|&on| on)
    }

    #[cfg(test)]
    fn prepare_action(
        app: &App,
        snapshot: Snapshot,
        mut action: Value,
    ) -> Result<(Self, String), String> {
        if !help::eligible(&action, false) {
            return Err("Expected an enabled, text-only code action".into());
        }
        let edit = action["edit"].take();
        Self::prepare(app, snapshot, action["title"].as_str().unwrap(), edit)
    }
    pub(super) fn prepare(
        app: &App,
        snapshot: Snapshot,
        name: &str,
        mut edit: Value,
    ) -> Result<(Self, String), String> {
        if name.trim().is_empty() || name.len() > 1024 {
            return Err("Invalid refactor title".into());
        }
        let title = visible(name);
        let source = snapshot.source(app).ok_or(STALE)?;

        // Annotation metadata was validated by language_help. Keep it out of
        // text_patch, but bind the user's choice to the original edit index.
        let mut annotations = HashMap::new();
        let notes = edit
            .get_mut("changeAnnotations")
            .map(Value::take)
            .unwrap_or_default();
        if let Some(files) = edit
            .get_mut("documentChanges")
            .and_then(Value::as_array_mut)
        {
            for (file, edits) in files
                .iter_mut()
                .filter_map(|file| file.get_mut("edits")?.as_array_mut())
                .filter(|list| !list.is_empty())
                .enumerate()
            {
                for (index, change) in edits.iter_mut().enumerate() {
                    if let Some(id) = change
                        .as_object_mut()
                        .and_then(|map| map.remove("annotationId"))
                    {
                        if annotations.len() >= MAX_EDITS {
                            return Err(TOO_LARGE.into());
                        }
                        let note = &notes[id.as_str().ok_or("Invalid annotation id")?];
                        let label =
                            visible(note["label"].as_str().ok_or("Invalid annotation label")?);
                        annotations
                            .insert((file, index), (label, note["needsConfirmation"] == true));
                    }
                }
            }
        }
        let (files, originals) = checked(app, &snapshot, &edit)?;
        let selected = groups(&edit).map(|file| vec![true; file.len()]).collect();
        let structure = tree::Structure::build(&edit, &originals, &annotations);
        let mut review = Self {
            root: app.root.clone(),
            source,
            title,
            snapshot,
            edit,
            originals,
            notes: String::new(),
            title_first: false,
            selected,
            annotations,
            effective: true,
            by_type: false,
            collapsed: HashSet::new(),
            structure,
        };
        // Match RSCode: confirmation-required edits start unchecked.
        let body = if review.annotations.values().any(|(_, required)| *required) {
            let mut initial = review.selected.clone();
            for (&(file, index), (_, required)) in &review.annotations {
                initial[file][index] = !*required;
            }
            review.update_selection(app, initial)?
        } else {
            diff(app, &files, &review.title)?
        };
        Ok((review, body))
    }

    fn check_context(&self, app: &App) -> Result<(), String> {
        if app.root != self.root || self.snapshot.source(app).as_ref() != Some(&self.source) {
            return Err(STALE.into());
        }
        Ok(())
    }

    // Rebuild patches from the reviewed inputs without reading the disk a
    // second time after validation. Toggling a checkbox performs no I/O.
    fn selected_files(&self, app: &App, selection: &[Vec<bool>]) -> Result<Vec<Staged>, String> {
        let mut files = Vec::new();
        for ((original, flags), edits) in
            self.originals.iter().zip(selection).zip(groups(&self.edit))
        {
            if !flags.iter().any(|&on| on) {
                continue;
            }
            let mut local = Tabs::default();
            let (doc, head, bytes) = if let Some((id, text)) = &original.open {
                let doc = app.tabs.docs.iter().find(|d| d.id == *id).ok_or(STALE)?;
                let (revision, path, _) = self.snapshot.open.get(id).ok_or(STALE)?;
                if doc.revision != *revision
                    || doc.path.as_ref() != Some(path)
                    || doc.disk_text() != *text
                {
                    return Err(STALE.into());
                }
                (doc, app.editors.get(id).map_or(0, |ed| ed.head), text.len())
            } else {
                local.open(original.path.clone(), original.disk.clone());
                (local.current().ok_or(STALE)?, 0, original.disk.len())
            };
            let patch = if flags.iter().all(|&on| on) {
                patch(doc, edits, head)?
            } else {
                let selected = edits
                    .iter()
                    .zip(flags)
                    .filter(|(_, on)| **on)
                    .map(|(change, _)| change.clone())
                    .collect::<Vec<_>>();
                patch(doc, &selected, head)?
            };
            if &doc.text[patch.range.clone()] == patch.text.as_str() {
                continue;
            }
            patch.check_size(doc, bytes)?;
            files.push(Staged {
                path: original.path.clone(),
                raw: original.open.is_none().then(|| original.disk.clone()),
                patch,
            });
        }
        Ok(files)
    }

    pub(in crate::app) fn commit(self, app: &mut App) -> Result<(), String> {
        self.check_context(app)?;
        if !self.can_apply() {
            return Err("Select an edit that changes text".into());
        }
        // Always validate the *entire* proposal, even unchecked documents
        // and unchanged inputs. A stale participant invalidates the review.
        let (files, originals) = checked(app, &self.snapshot, &self.edit)?;
        if originals != self.originals {
            return Err(STALE.into());
        }
        let files = if self.all_selected() {
            files
        } else {
            drop(files);
            drop(originals);
            self.selected_files(app, &self.selected)?
        };
        if files.is_empty() {
            return Err(STALE.into());
        }
        let count = files.len();
        apply(app, files);
        app.edited();
        app.status(format!("{} · {count} files · Unsaved", self.title));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(test: impl FnOnce(&mut App, &Path, &Path)) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let a = root.join("active.rs");
        let b = root.join("文件.rs");
        std::fs::write(
            &a,
            "header\n🦀old\none\ntwo\nthree\nfour\nfive\nsix\nold\nfooter\n",
        )
        .unwrap();
        std::fs::write(&b, "\u{feff}old\r\nsecond\r\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(a.clone(), Some((2, 3))).unwrap();
        test(&mut app, &a, &b);
    }

    fn edit(line: usize, character: usize, text: &str) -> Value {
        json!({"range":{
            "start":{"line":line,"character":character},
            "end":{"line":line,"character":character+3}
        },"newText":text})
    }

    fn action(a: &Path, b: &Path) -> Value {
        json!({"title":"Fix both","edit":{"documentChanges":[
            {"textDocument":{"uri":Url::from_file_path(a).unwrap().as_str(),"version":null},
             "edits":[edit(8,0,"new"),edit(1,2,"名字")]},
            {"textDocument":{"uri":Url::from_file_path(b).unwrap().as_str()},
             "edits":[edit(0,0,"new\r\nextra")]}
        ]}})
    }

    fn prepare(app: &App, action: Value) -> Result<(RefactorPreview, String), String> {
        RefactorPreview::for_test(app, action)
    }

    fn key(row: &Item) -> usize {
        let Action::ReviewEdit(_, key) = row.action else {
            panic!("unexpected review action")
        };
        key
    }

    fn categorized(a: &Path, b: &Path) -> Value {
        let mut proposal = action(a, b);
        proposal["edit"]["changeAnnotations"] = json!({
            "first":{"label":"Usages","needsConfirmation":true},
            "second":{"label":"Usages"}
        });
        let files = &mut proposal["edit"]["documentChanges"];
        files[0]["edits"][1]["annotationId"] = json!("first");
        files[1]["edits"][0]["annotationId"] = json!("second");
        proposal
    }

    #[test]
    fn category_and_file_subsets_share_the_original_selection() {
        fixture(|app, a, b| {
            let (mut review, _) = prepare(app, categorized(a, b)).unwrap();
            assert_eq!(review.grouping(), Some(false));
            review.set_grouping(true);
            assert_eq!(review.grouping(), Some(true));
            let rows = review.rows(9);
            assert_eq!(
                rows.iter().map(|r| r.depth).collect::<Vec<_>>(),
                [0, 1, 2, 3, 2, 3, 1, 2, 3]
            );
            assert_eq!(rows[0].label, "All edits");
            assert_eq!(rows[1].label, "Usages");
            assert_eq!(rows[1].icon, "ref-mixed");
            assert_eq!(rows[6].label, "Other");
            assert_eq!(rows[2].label, rows[7].label);
            let category = key(&rows[1]);
            let file = key(&rows[2]);
            let other = key(&rows[7]);
            assert_ne!(file, other);
            assert_eq!([key(&rows[3]), key(&rows[5]), key(&rows[8])], [3, 5, 2]);
            let tree = review.tree();
            assert_eq!(tree.len(), rows.len());
            assert_eq!(tree[&0], (None, false));
            assert_eq!(tree[&category], (Some(true), false));
            assert_eq!(tree[&file], (Some(true), true));
            assert_eq!(tree[&3], (None, true));
            assert_eq!(review.target(category), None);
            assert_eq!(review.target(file), Some((0, None)));
            assert_eq!(review.target(other), Some((0, None)));
            assert_eq!(review.target(3), Some((0, Some(1))));
            assert_eq!(review.target(5), Some((1, Some(0))));

            // Selecting a category includes both files, but the second
            // appearance of active.rs toggles only its unannotated change.
            assert!(
                review
                    .toggle(app, category)
                    .unwrap()
                    .contains("3 edits in 2 files")
            );
            let body = review.toggle(app, other).unwrap();
            assert!(body.contains("2 edits in 2 files"));
            assert!(!body.contains("+new\n footer"));
            assert_eq!(review.rows(9)[2].icon, "ref-on");
            assert_eq!(review.rows(9)[7].icon, "ref-off");
            review.set_grouping(false);
            assert_eq!(review.rows(10)[1].icon, "ref-mixed");
            assert!(review.toggle(app, other).is_err());
            review.toggle(app, 1).unwrap();
            review.set_grouping(true);
            assert_eq!(review.rows(11)[7].icon, "ref-on");
            review.toggle(app, category).unwrap();
            review.commit(app).unwrap();
            assert_eq!(app.tabs.docs.len(), 1);
            let text = &app.tabs.current().unwrap().text;
            assert!(text.contains("🦀old\n"));
            assert!(text.ends_with("new\nfooter\n"));
        });
    }

    #[test]
    fn folding_keeps_nested_expansion_and_toggles_hidden_descendants() {
        fixture(|app, a, b| {
            let (mut review, _) = prepare(app, categorized(a, b)).unwrap();
            review.fold(1, false);
            review.set_grouping(true);
            let rows = review.rows(1);
            let category = key(&rows[1]);
            let child = key(&rows[2]);
            review.fold(child, false);
            review.fold(category, false);
            assert_eq!(review.tree()[&category], (Some(false), false));
            assert!(!review.tree().contains_key(&child));
            assert_eq!(review.target(3), None);
            assert!(review.toggle(app, 3).is_err());
            assert!(review.toggle(app, child).is_err());
            review.fold(child, true);
            review.fold(0, false);
            assert_eq!(review.rows(1).len(), 5);
            review.toggle(app, category).unwrap();
            review.fold(category, true);
            assert_eq!(review.tree()[&child], (Some(false), true));
            assert_eq!(review.rows(2)[2].icon, "ref-on");
            review.toggle(app, 0).unwrap();
            assert!(!review.can_apply());
            review.fold(child, true);
            assert!(review.rows(2).iter().all(|r| r.icon == "ref-off"));
            review.set_grouping(false);
            assert_eq!(review.tree()[&1], (Some(false), true));
            assert_eq!(review.rows(3).len(), 4);
            review.fold(1, true);
            assert_eq!(review.target(3), Some((0, Some(1))));
        });
    }

    #[test]
    fn one_category_disables_grouping_and_path_sort_keeps_file_indices() {
        fixture(|app, a, b| {
            let mut proposal = categorized(a, b);
            let changes = proposal["edit"]["documentChanges"].as_array_mut().unwrap();
            changes[0]["edits"][0]["annotationId"] = json!("second");
            changes.reverse();
            let (mut review, _) = prepare(app, proposal).unwrap();
            review.set_grouping(true);
            assert_eq!(review.grouping(), None);
            let rows = review.rows(12);
            assert_eq!(rows[1].label, "active.rs");
            assert_eq!(review.target(key(&rows[1])), Some((1, None)));
            assert_eq!(review.target(key(&rows[2])), Some((1, Some(1))));
            assert_eq!(review.target(key(&rows[4])), Some((0, None)));
            assert_eq!(review.target(usize::MAX), None);
        });
    }

    #[test]
    fn same_line_order_uses_columns_and_an_explicit_other_is_not_the_fallback() {
        fixture(|app, a, b| {
            let mut proposal = action(a, b);
            proposal["edit"]["changeAnnotations"] = json!({"named":{"label":"Other"}});
            let file = &mut proposal["edit"]["documentChanges"][0];
            file["edits"] = json!([edit(0, 3, "end"), edit(0, 0, "top")]);
            file["edits"][0]["annotationId"] = json!("named");
            let (mut review, _) = prepare(app, proposal).unwrap();
            let rows = review.rows(1);
            assert_eq!(rows[2].label, "Ln 1, Col 1");
            assert_eq!(rows[3].label, "Ln 1, Col 4");
            assert_eq!(key(&rows[2]), 3);
            review.set_grouping(true);
            let rows = review.rows(2);
            let categories = rows.iter().filter(|row| row.depth == 1).collect::<Vec<_>>();
            assert_eq!(categories.len(), 2);
            let named = categories
                .iter()
                .find(|row| row.detail == "1/1 selected")
                .unwrap();
            review.toggle(app, key(named)).unwrap();
            assert_eq!(review.selected, [vec![false, true], vec![true]]);
        });
    }

    #[test]
    fn annotation_defaults_follow_provider_indices_even_after_empty_groups() {
        fixture(|app, a, b| {
            let mut proposal = action(a, b);
            let edit = &mut proposal["edit"];
            edit["changeAnnotations"] = json!({
                "critical":{"label":"Review call","needsConfirmation":true},
                "ordinary":{"label":"Update docs"}
            });
            let files = edit["documentChanges"].as_array_mut().unwrap();
            files[0]["edits"][1]["annotationId"] = json!("critical");
            files[1]["edits"][0]["annotationId"] = json!("ordinary");
            let extra = app.root.join("empty.rs");
            std::fs::write(&extra, "").unwrap();
            files.insert(0,json!({"textDocument":{"uri":Url::from_file_path(extra).unwrap().as_str()},"edits":[]}));
            let (mut review, body) = prepare(app, proposal).unwrap();
            let rows = review.rows(4);
            assert_eq!(rows[0].icon, "ref-mixed");
            assert_eq!(rows[2].icon, "ref-off");
            assert!(rows[2].detail.contains("Review call"));
            assert!(matches!(rows[2].action, Action::ReviewEdit(4, 3)));
            assert_eq!(rows[5].icon, "ref-on");
            assert!(rows[5].detail.contains("Update docs"));
            assert!(!body.contains("名字"));
            assert!(review.toggle(app, 3).unwrap().contains("名字"));
        });
    }

    #[test]
    fn source_order_preserves_provider_keys_and_partial_commit_is_undoable() {
        fixture(|app, a, b| {
            let (review, _) = prepare(app, action(a, b)).unwrap();
            let mut review = review.with_notes("Confirmation required · Test\n".into());
            let rows = review.rows(87);
            assert_eq!(rows.len(), 6);
            for (row, item) in rows.iter().enumerate() {
                let key = [0, 1, 3, 2, 4, 5][row];
                assert_eq!(item.depth, [0, 1, 2, 2, 1, 2][row]);
                assert_eq!(item.icon, "ref-on");
                assert!(!item.active);
                assert!(matches!(item.action, Action::ReviewEdit(87, k) if k == key));
            }
            assert_eq!(rows[1].label, "active.rs");
            assert_eq!(rows[2].label, "Ln 2, Col 3");
            assert_eq!(rows[3].label, "Ln 9, Col 1");
            assert_eq!(rows[4].label, "文件.rs");
            assert!(!rows[5].detail.contains(['\r', '\n']));
            let body = review.toggle(app, 2).unwrap();
            assert!(body.starts_with("Confirmation required · Test\n\nFix both\n"));
            assert!(body.contains("2 edits in 2 files"));
            let rows = review.rows(88);
            assert_eq!(rows[0].icon, "ref-mixed");
            assert_eq!(rows[1].icon, "ref-mixed");
            assert_eq!(rows[2].icon, "ref-on");
            assert_eq!(rows[3].icon, "ref-off");
            assert!(matches!(rows[3].action, Action::ReviewEdit(88, 2)));
            assert!(review.toggle(app, usize::MAX).is_err());
            assert!(rows == review.rows(88));
            let body = review.toggle(app, 4).unwrap();
            assert!(body.contains("1 edit in 1 file"));
            assert!(body.contains("+🦀名字"));
            assert!(!body.contains("--- 文件.rs"));
            assert!(review.can_apply());
            review.commit(app).unwrap();
            assert_eq!(app.tabs.docs.len(), 1);
            let (doc, editor) = app.active().unwrap();
            assert!(doc.text.contains("🦀名字\n"));
            assert!(doc.text.ends_with("old\nfooter\n"));
            editor.undo(doc);
            assert!(!doc.dirty());
            assert_eq!(doc.disk_text(), workspace::read(a).unwrap());
        });
    }

    #[test]
    fn changes_map_skips_empty_groups_and_selects_part_of_a_closed_file() {
        fixture(|app, a, b| {
            let action = json!({"title":"One file","edit":{"changes":{
                (Url::from_file_path(a).unwrap().to_string()):[],
                (Url::from_file_path(b).unwrap().to_string()):[
                    edit(1,0,"--"), edit(0,0,"new\r\nextra")
                ]
            }}});
            let (mut review, body) = prepare(app, action).unwrap();
            let rows = review.rows(1);
            assert_eq!(rows.len(), 4);
            assert_eq!(rows[1].label, "文件.rs");
            assert!(review.toggle(app, 0).unwrap().contains("No edits selected"));
            assert!(!review.can_apply());
            assert!(review.rows(1).iter().all(|row| row.icon == "ref-off"));
            review.toggle(app, 2).unwrap();
            assert_eq!(review.toggle(app, 1).unwrap(), body);
            review.toggle(app, 2).unwrap();
            assert_eq!(review.toggle(app, 0).unwrap(), body);
            let partial = review.toggle(app, 2).unwrap();
            assert!(!partial.contains("--ond"));
            assert!(partial.contains("+new\n+extra\n second"));
            let old = app.tabs.active;
            review.commit(app).unwrap();
            assert_eq!(app.tabs.active, old);
            assert!(!app.tabs.current().unwrap().dirty());
            assert_eq!(
                app.tabs.docs[1].disk_text(),
                "\u{feff}new\r\nextra\r\nsecond\r\n"
            );
            assert_eq!(
                std::fs::read_to_string(b).unwrap(),
                "\u{feff}old\r\nsecond\r\n"
            );
        });
    }

    #[test]
    fn unchecked_inputs_are_still_authorization_boundaries() {
        fixture(|app, a, b| {
            let mut snapshot = Snapshot::capture(app, String::new());
            snapshot.requested += Duration::from_secs(60);
            let (mut review, _) =
                RefactorPreview::prepare_action(app, snapshot, action(a, b)).unwrap();
            review.toggle(app, 4).unwrap();
            std::fs::write(b, "\u{feff}old\r\nmodified\r\n").unwrap();
            assert!(review.commit(app).is_err());
            assert_eq!(app.tabs.docs.len(), 1);
            assert!(!app.tabs.current().unwrap().dirty());
        });
    }

    #[test]
    fn empty_or_unchanged_subsets_never_open_tabs_or_create_undo_entries() {
        fixture(|app, a, b| {
            let mut proposal = action(a, b);
            proposal["edit"]["documentChanges"][1]["edits"][0]["newText"] = json!("old");
            for key in [0, 1] {
                let (mut review, _) = prepare(app, proposal.clone()).unwrap();
                review.toggle(app, key).unwrap();
                assert!(!review.can_apply());
                assert!(review.commit(app).is_err());
                assert_eq!(app.tabs.docs.len(), 1);
                assert!(!app.tabs.current().unwrap().dirty());
            }
        });
    }

    #[test]
    fn a_subset_that_would_exceed_the_diff_limit_preserves_the_last_valid_selection() {
        fixture(|app, a, b| {
            // Joining a long insert to an existing suffix overflows a single
            // preview row only when the suffix deletion is unchecked.
            let mut proposal = action(a, b);
            let insert = json!({"range":{
                "start":{"line":0,"character":0},"end":{"line":0,"character":0}
            },"newText":"x".repeat(8188)});
            proposal["edit"]["documentChanges"][0]["edits"] = json!([insert, edit(0, 3, "")]);
            let (mut review, _) = prepare(app, proposal).unwrap();
            let before = review.rows(1);
            assert_eq!(review.toggle(app, 3).unwrap_err(), TOO_LARGE);
            assert!(review.can_apply());
            assert!(before == review.rows(1));
            assert_eq!(app.tabs.docs.len(), 1);
        });
    }

    #[test]
    fn edit_summaries_escape_invisible_controls_and_bound_unicode() {
        let (_, detail) = summary(&edit(
            0,
            0,
            &format!("\"\t\u{202e}\\\n{}", "界".repeat(100)),
        ));
        assert!(detail.contains("\\u{202e}"));
        assert!(detail.contains("\\t"));
        assert!(detail.contains('…'));
        assert!(!detail.contains('\u{202e}'));
        assert!(!detail.chars().any(char::is_control));
        assert_eq!(summary(&edit(1, 0, "")).1, "Delete to 2:4");
    }

    #[test]
    fn complete_preview_is_read_only_until_confirmation_then_one_undo_per_file() {
        fixture(|app, a, b| {
            let active = app.tabs.active;
            let (review, body) = prepare(app, action(a, b)).unwrap();
            assert_eq!(app.tabs.docs.len(), 1);
            assert!(!app.tabs.current().unwrap().dirty());
            assert!(body.contains("3 edits in 2 files"));
            assert!(body.contains("--- active.rs\n+++ active.rs"));
            assert!(body.contains("--- 文件.rs\n+++ 文件.rs"));
            assert_eq!(body.matches("@@ -").count(), 3);
            assert!(body.contains(" header\n-🦀old\n+🦀名字\n one"));
            assert!(body.contains("+new\n+extra\n second"));
            assert!(!body.contains('\r'));
            review.commit(app).unwrap();
            assert_eq!(app.tabs.active, active);
            assert_eq!(app.tabs.docs.len(), 2);
            let current = app.tabs.current().unwrap();
            assert!(current.text.contains("🦀名字\n"));
            assert!(current.text.ends_with("new\nfooter\n"));
            assert_eq!(
                app.tabs.docs[1].disk_text(),
                "\u{feff}new\r\nextra\r\nsecond\r\n"
            );
            for doc in &mut app.tabs.docs {
                assert!(doc.dirty());
                let disk = std::fs::read_to_string(doc.path.as_ref().unwrap()).unwrap();
                assert_eq!(doc.original(), disk);
                app.editors.get_mut(&doc.id).unwrap().undo(doc);
                assert!(!doc.dirty());
                assert_eq!(doc.disk_text(), disk);
            }
        });
    }

    #[test]
    fn changing_only_context_in_a_closed_target_refuses_both_edits_even_with_old_mtime() {
        fixture(|app, a, b| {
            let mut snapshot = Snapshot::capture(app, String::new());
            // Ensure that comparing content, not stage's timestamp check,
            // is what rejects this still-valid second edit.
            snapshot.requested += Duration::from_secs(60);
            let (review, _) = RefactorPreview::prepare_action(app, snapshot, action(a, b)).unwrap();
            std::fs::write(b, "\u{feff}old\r\nedited\r\n").unwrap();
            assert!(review.commit(app).is_err());
            assert_eq!(app.tabs.docs.len(), 1);
            assert!(!app.tabs.current().unwrap().dirty());
            assert_eq!(
                app.tabs.current().unwrap().text,
                workspace::read(a).unwrap()
            );
        });
    }

    #[test]
    fn revision_version_or_changed_tab_ownership_invalidates_the_whole_review() {
        fixture(|app, a, b| {
            let (review, _) = prepare(app, action(a, b)).unwrap();
            let (doc, ed) = app.active().unwrap();
            ed.insert(doc, "X");
            ed.undo(doc);
            assert!(review.commit(app).is_err());
            assert_eq!(app.tabs.docs.len(), 1);
            let mut stale = Snapshot::capture(app, String::new());
            stale.open.get_mut(&app.tabs.active.unwrap()).unwrap().2 = Some(99);
            assert!(RefactorPreview::prepare_action(app, stale, action(a, b)).is_err());
            let (review, _) = prepare(app, action(a, b)).unwrap();
            let old = app.tabs.active.unwrap();
            app.open(b.to_owned(), None).unwrap();
            app.tabs.select(old);
            assert!(review.commit(app).is_err());
            assert!(app.tabs.docs.iter().all(|doc| !doc.dirty()));
        });
    }

    #[test]
    fn over_limit_or_invalid_unicode_ranges_never_produce_partial_approvals() {
        fixture(|app, a, b| {
            let uri = Url::from_file_path(a).unwrap().to_string();
            for bad in [
                edit(1, 1, "invalid"),
                edit(1, 2, &"x\n".repeat(REVIEW_LINES)),
                edit(1, 2, &"x".repeat(8193)),
            ] {
                assert!(
                    prepare(
                        app,
                        json!({"title":"Invalid","edit":{"changes":{
                            (uri.clone()):[bad]
                        }}})
                    )
                    .is_err()
                );
            }
            let mut command = action(a, b);
            command["command"] = json!({"command":"unsupported"});
            assert!(prepare(app, command).is_err());
            let good = json!({"title":"One","edit":{"changes":{(uri):[edit(1,2,"x\u{202e}")]}}});
            let (_, body) = prepare(app, good).unwrap();
            assert!(body.contains("+🦀x\\u{202e}"));
            assert!(!body.contains('\u{202e}'));
            assert_eq!(app.tabs.docs.len(), 1);
            assert!(!app.tabs.current().unwrap().dirty());
        });
    }
}
