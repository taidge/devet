//! Provider-order selection for resource and dependent text edits.
use super::super::refactor_preview::{
    summary,
    tree::{Structure, View},
    visible,
};
use super::*;
use std::{collections::BTreeMap, sync::Arc};

// A candidate selection is cloned before it is staged. Keep the immutable
// projections and strings shared, and never retain another copy of the edit.
#[derive(Clone)]
pub(super) struct Selection {
    model: Arc<Model>,
    checked: Vec<Vec<bool>>,
    by_type: bool,
    collapsed: HashSet<usize>,
}

struct Model {
    files: Vec<File>,
    steps: Vec<Option<Step>>,
    tree: Structure,
}

struct File {
    name: String,
    leaves: Vec<Leaf>,
}

impl File {
    fn destination(&self, flags: &[bool]) -> Option<&str> {
        self.leaves
            .iter()
            .zip(flags)
            .rev()
            .find_map(|(leaf, &on)| if on { leaf.renamed_to.as_deref() } else { None })
    }
}

struct Leaf {
    label: String,
    detail: String,
    required: bool,
    operation: bool,
    renamed_to: Option<String>,
    original_line: Option<usize>,
}

// The final diff is against the original input, whereas each TextDocumentEdit
// starts from the output of the preceding batches for this logical file.
type Point = (usize, usize);

fn point(raw: &Value) -> Option<Point> {
    Some((
        raw["line"].as_u64()?.try_into().ok()?,
        raw["character"].as_u64()?.try_into().ok()?,
    ))
}

struct Replacement {
    start: Point,
    before_end: Point,
    after_end: Point,
}

impl Replacement {
    fn parse(edit: &Value) -> Option<Self> {
        let start = point(&edit["range"]["start"])?;
        let before_end = point(&edit["range"]["end"])?;
        let mut after_end = start;
        let mut chars = edit["newText"].as_str()?.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\n' || ch == '\r' {
                if ch == '\r' {
                    let _ = chars.next_if_eq(&'\n');
                }
                after_end = (after_end.0.checked_add(1)?, 0);
            } else {
                after_end.1 = after_end.1.checked_add(ch.len_utf16())?;
            }
        }
        Some(Self {
            start,
            before_end,
            after_end,
        })
    }

    fn original(&self, pos: Point) -> Option<Point> {
        if pos < self.start {
            return Some(pos);
        }
        if pos < self.after_end {
            return Some(self.start);
        }
        let delta = pos.0 - self.after_end.0;
        let col = if delta == 0 {
            self.before_end.1.checked_add(pos.1 - self.after_end.1)?
        } else {
            pos.1
        };
        Some((self.before_end.0.checked_add(delta)?, col))
    }
}

#[derive(Default)]
struct LineMap<'a> {
    previous: Option<&'a [Value]>,
    undo: Vec<Replacement>,
}

impl<'a> LineMap<'a> {
    // Only scan replacement strings if another batch actually depends on them.
    fn begin(&mut self, batch: &'a [Value]) -> Result<(), String> {
        if let Some(previous) = self.previous.replace(batch) {
            let first = self.undo.len();
            for edit in previous {
                self.undo.push(Replacement::parse(edit).ok_or(STALE)?);
            }
            // Apply a batch from right to left, undo it from left to right.
            self.undo[first..].sort_by_key(|edit| std::cmp::Reverse(edit.start));
        }
        Ok(())
    }

    fn line(&self, edit: &Value) -> Option<usize> {
        let start = point(&edit["range"]["start"])?;
        let pos = self
            .undo
            .iter()
            .rev()
            .try_fold(start, |p, edit| edit.original(p))?;
        pos.0.checked_add(1)
    }
}

// Each TextDocumentEdit uses a single input version. Its sibling edits
// can be chosen independently, but later batches use its output.
struct Step {
    file: usize,
    range: Range<usize>,
    operation: bool,
    changes_path: bool,
}

impl Model {
    fn drop_dependents(&self, flags: &mut [Vec<bool>]) {
        let mut missing_path = vec![false; self.files.len()];
        let mut changed_input = vec![false; self.files.len()];
        for step in self.steps.iter().flatten() {
            let f = step.file;
            let batch = &mut flags[f][step.range.clone()];
            if missing_path[f] || (!step.operation && changed_input[f]) {
                batch.fill(false);
            }
            if !batch.iter().all(|&on| on) {
                missing_path[f] |= step.changes_path;
                changed_input[f] |= !step.operation;
            }
        }
    }

    // Reverse the data flow when adding a dependent leaf. An explicit
    // confirmation must be selected directly or via a parent that includes
    // it. Never check it silently while adding another category.
    fn include_requirements(&self, flags: &mut [Vec<bool>]) -> Result<(), String> {
        let mut need_path = vec![false; self.files.len()];
        let mut need_text = vec![false; self.files.len()];
        for step in self.steps.iter().rev().flatten() {
            let f = step.file;
            let batch = &mut flags[f][step.range.clone()];
            if (step.changes_path && need_path[f]) || (!step.operation && need_text[f]) {
                for (on, leaf) in batch
                    .iter_mut()
                    .zip(&self.files[f].leaves[step.range.clone()])
                {
                    if !*on && leaf.required {
                        return Err(format!(
                            "Select the required change first · {} · {}",
                            self.files[f].name, leaf.label
                        ));
                    }
                    *on = true;
                }
            }
            if batch.iter().any(|&on| on) {
                need_path[f] = true;
                need_text[f] |= !step.operation;
            }
        }
        Ok(())
    }
}

fn local(root: &Path, uri: &Value) -> Result<PathBuf, String> {
    let path = uri
        .as_str()
        .and_then(crate::lsp::navigation::local_path)
        .filter(|path| path.starts_with(root) && path.as_path() != root)
        .ok_or("Expected a local workspace file")?;
    Ok(path)
}

fn display(root: &Path, path: &Path) -> String {
    visible(&path.strip_prefix(root).unwrap_or(path).to_string_lossy())
}

fn occupied(root: &Path, path: &Path) -> Result<bool, String> {
    // Only ignoreIfExists requires knowing whether a rename actually
    // changes the identity. Validate the path before inspecting it.
    workspace::ops::check_resource(root, path)?;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err("Expected a regular file".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

fn annotation(edit: &Value, item: &Value) -> Result<Option<(String, bool)>, String> {
    let Some(id) = item.get("annotationId") else {
        return Ok(None);
    };
    let note = edit
        .get("changeAnnotations")
        .and_then(|notes| notes.get(id.as_str()?))
        .ok_or("Missing change annotation")?;
    let label = note["label"]
        .as_str()
        .filter(|s| s.len() <= 1024 && !s.trim().is_empty())
        .ok_or("Invalid change annotation")?;
    let required = match note.get("needsConfirmation") {
        Some(v) => v.as_bool().ok_or("Invalid confirmation flag")?,
        None => false,
    };
    Ok(Some((visible(label), required)))
}

impl Selection {
    pub(super) fn new(root: &Path, annotated: &Value) -> Result<Self, String> {
        let changes = annotated["documentChanges"]
            .as_array()
            .filter(|changes| changes.len() <= 128)
            .ok_or("Invalid resource changes")?;
        let mut paths = HashMap::<PathBuf, usize>::new();
        let mut retired = HashSet::new();
        let mut files = Vec::<File>::new();
        let mut steps = Vec::with_capacity(changes.len());
        let mut notes = HashMap::new();
        let mut lines = HashMap::<usize, LineMap<'_>>::new();
        let mut remaining = 4096usize;
        for change in changes {
            let op = change.get("kind").is_some();
            let items = if op {
                if !supported_operation(change) {
                    return Err("Unsupported file operation".into());
                }
                std::slice::from_ref(change)
            } else {
                let items = change["edits"].as_array().ok_or("Missing text edits")?;
                remaining = remaining
                    .checked_sub(items.len())
                    .ok_or("Too many text edits")?;
                if items.is_empty() {
                    steps.push(None);
                    continue;
                }
                items.as_slice()
            };
            let kind = change["kind"].as_str().unwrap_or_default();
            let path = local(
                root,
                match kind {
                    "rename" => &change["oldUri"],
                    "" => &change["textDocument"]["uri"],
                    _ => &change["uri"],
                },
            )?;
            if retired.contains(&path) {
                return Err("A workspace edit uses a retired path".into());
            }
            let name = display(root, &path);
            let file = *paths.entry(path.clone()).or_insert_with(|| {
                let index = files.len();
                files.push(File {
                    name: name.clone(),
                    leaves: Vec::new(),
                });
                index
            });
            let current = &mut files[file];
            let ignore = change["options"]["ignoreIfExists"] == true;
            let mut changes_path = op;
            let mut renamed_to = None;
            let operation = match kind {
                "rename" => {
                    let to = local(root, &change["newUri"])?;
                    let dest = display(root, &to);
                    if path == to || retired.contains(&to) {
                        return Err("Ambiguous rename target".into());
                    }
                    if ignore && occupied(root, &to)? {
                        changes_path = false;
                    } else {
                        // Dropping another file's create could turn an ignored
                        // rename into a real move. Never offer that projection.
                        if paths.contains_key(&to) {
                            return Err("Rename depends on another proposed file".into());
                        }
                        paths.remove(&path);
                        retired.insert(path.clone());
                        paths.insert(to, file);
                        renamed_to = Some(dest.clone());
                    }
                    Some(("Rename file", format!("{name} → {dest}")))
                }
                "create" => {
                    changes_path =
                        !(ignore && (!current.leaves.is_empty() || occupied(root, &path)?));
                    Some(("Create file", name))
                }
                "delete" => {
                    if change["options"]["ignoreIfNotExists"] == true && current.leaves.is_empty() {
                        changes_path = occupied(root, &path)?;
                    }
                    retired.insert(path);
                    Some(("Move to Trash", name))
                }
                _ => None,
            };
            let start = current.leaves.len();
            let map = lines.entry(file).or_default();
            if !op {
                map.begin(items)?;
            }
            for item in items {
                let (label, mut detail) = match &operation {
                    Some((label, name)) => ((*label).to_string(), name.clone()),
                    None => summary(item),
                };
                if op && !changes_path {
                    let reason = if kind == "delete" {
                        "missing"
                    } else {
                        "exists"
                    };
                    detail = format!("Skip ({reason}) · {detail}");
                }
                let mut required = false;
                if let Some(note) = annotation(annotated, item)? {
                    required = note.1;
                    let marker = if required { "Confirm · " } else { "" };
                    detail = format!("{marker}{} · {detail}", note.0);
                    notes.insert((file, current.leaves.len()), note);
                }
                current.leaves.push(Leaf {
                    label,
                    detail,
                    required,
                    operation: op,
                    renamed_to: renamed_to.take(),
                    original_line: if op {
                        None
                    } else {
                        Some(map.line(item).ok_or(STALE)?)
                    },
                });
            }
            steps.push(Some(Step {
                file,
                range: start..current.leaves.len(),
                operation: op,
                changes_path,
            }));
        }
        if files.is_empty() {
            return Err("No workspace changes".into());
        }
        let mut order: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(i, file)| (i, (0..file.leaves.len()).collect::<Vec<_>>()))
            .collect();
        order.sort_by(|a, b| files[a.0].name.cmp(&files[b.0].name));
        let tree = Structure::project(order, &notes);
        let mut checked: Vec<Vec<bool>> = files
            .iter()
            .map(|file| {
                let enabled = !file
                    .leaves
                    .iter()
                    .any(|leaf| leaf.operation && leaf.required);
                file.leaves
                    .iter()
                    .map(|leaf| enabled && !leaf.required)
                    .collect()
            })
            .collect();
        let model = Arc::new(Model { files, steps, tree });
        model.drop_dependents(&mut checked);
        Ok(Self {
            model,
            checked,
            by_type: false,
            collapsed: HashSet::new(),
        })
    }

    pub(super) fn all(&self) -> bool {
        self.checked.iter().flatten().all(|&on| on)
    }

    fn view(&self) -> View<'_> {
        self.model.tree.view(self.by_type, &self.collapsed)
    }

    pub(super) fn grouping(&self) -> Option<bool> {
        self.model.tree.grouped().then_some(self.by_type)
    }

    pub(super) fn set_grouping(&mut self, by_type: bool) {
        self.by_type = by_type && self.model.tree.grouped();
    }

    pub(super) fn tree(&self) -> BTreeMap<usize, (Option<bool>, bool)> {
        self.view().tree()
    }

    pub(super) fn fold(&mut self, key: usize, expanded: bool) {
        if self.view().branch(key) {
            if expanded {
                self.collapsed.remove(&key);
            } else {
                self.collapsed.insert(key);
            }
        }
    }

    pub(super) fn target(&self, key: usize) -> Option<(usize, Option<usize>)> {
        self.view().target(key)
    }

    pub(super) fn tab_info(
        &self,
        file: usize,
        edit: Option<usize>,
    ) -> Result<(String, Option<usize>), String> {
        let data = self.model.files.get(file).ok_or(STALE)?;
        let line = match edit {
            Some(index) => data.leaves.get(index).ok_or(STALE)?.original_line,
            None => None,
        };
        Ok((data.name.clone(), line))
    }

    pub(super) fn rows(&self, id: u64) -> Vec<Item> {
        self.view().rows(
            id,
            &self.checked,
            |index, mut count| {
                let file = &self.model.files[index];
                if let Some(dest) = file.destination(&self.checked[index]) {
                    count.push_str(" → ");
                    count.push_str(dest);
                }
                (file.name.clone(), count)
            },
            |file, index| {
                let leaf = &self.model.files[file].leaves[index];
                (leaf.label.clone(), leaf.detail.clone())
            },
        )
    }

    pub(super) fn description(&self, file: usize, edit: Option<usize>) -> Result<String, String> {
        let data = self.model.files.get(file).ok_or(STALE)?;
        if edit.is_some_and(|i| i >= data.leaves.len()) {
            return Err(STALE.into());
        }
        let flags = &self.checked[file];
        let mut text = format!(
            "{} · {}/{} selected",
            data.name,
            flags.iter().filter(|&&on| on).count(),
            flags.len()
        );
        if let Some(dest) = data.destination(flags) {
            text.push_str(" → ");
            text.push_str(dest);
        }
        for (i, leaf) in data.leaves.iter().enumerate() {
            let focused = edit == Some(i);
            if !leaf.operation && !focused {
                continue;
            }
            let mark = if focused { "→ " } else { "" };
            let state = if flags[i] { "Selected" } else { "Not selected" };
            text.push_str(&format!(
                "\n{mark}{state} · {} · {}",
                leaf.label, leaf.detail
            ));
            if text.len() > 128 * 1024 {
                return Err("Too many resource changes to describe".into());
            }
        }
        Ok(text)
    }

    pub(super) fn toggle(&mut self, key: usize) -> Result<(), String> {
        let members = self.view().members(key).ok_or(STALE)?;
        let select = !members.iter().all(|&(f, i)| self.checked[f][i]);
        let mut next = self.checked.clone();
        for &(file, index) in members {
            next[file][index] = select;
        }
        if select {
            self.model.include_requirements(&mut next)?;
        } else {
            self.model.drop_dependents(&mut next);
        }
        self.checked = next;
        Ok(())
    }

    pub(super) fn filtered(&self, plain: &Value, file: Option<usize>) -> Option<Value> {
        let items = plain["documentChanges"].as_array()?;
        if items.len() != self.model.steps.len() {
            return None;
        }
        let mut selected = Vec::new();
        for (item, step) in items.iter().zip(&self.model.steps) {
            let Some(step) = step else { continue };
            if file.is_some_and(|f| f != step.file) {
                continue;
            }
            let flags = &self.checked[step.file][step.range.clone()];
            if !flags.iter().any(|&flag| flag) {
                continue;
            }
            if step.operation != item.get("kind").is_some() {
                return None;
            }
            let mut change = item.clone();
            if !step.operation {
                let edits = change.get_mut("edits")?.as_array_mut()?;
                if flags.len() != edits.len() {
                    return None;
                }
                let mut enabled = flags.iter();
                edits.retain(|_| enabled.next() == Some(&true));
            }
            selected.push(change);
        }
        if selected.is_empty() {
            return None;
        }
        let mut result = json!({});
        result["documentChanges"] = Value::Array(selected);
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, [String; 3]) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let uris = ["a.rs", "b.rs", "c.rs"]
            .map(|name| Url::from_file_path(root.join(name)).unwrap().to_string());
        (dir, root, uris)
    }

    fn text(uri: &str, values: &[&str]) -> Value {
        let edits = values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                json!({"range":{"start":{"line":0,"character":i},
                            "end":{"line":0,"character":i+1}},
                   "newText":value})
            })
            .collect::<Vec<_>>();
        json!({"textDocument":{"uri":uri,"version":17},"edits":edits})
    }

    #[test]
    fn tab_info_maps_later_batches_back_through_edits_and_renames() {
        let (_dir, root, [_, b, c]) = fixture();
        let name = Path::new("src").join("原\u{202e}.rs");
        let a = Url::from_file_path(root.join(&name)).unwrap().to_string();
        let label = visible(&name.to_string_lossy());
        let edit = |start: Point, end: Point, value: &str| {
            json!({
                "range": {
                    "start":{"line":start.0,"character":start.1},
                    "end":{"line":end.0,"character":end.1}
                },
                "newText":value
            })
        };
        let modifications = json!({"documentChanges":[
            {"textDocument":{"uri":a,"version":null},"edits":[
                edit((4,0),(5,0),"🦀"),
                edit((0,0),(0,0),"first\r\nsecond\r")
            ]},
            {"kind":"rename","oldUri":a,"newUri":b},
            {"kind":"delete","uri":c},
            {"textDocument":{"uri":b,"version":null},"edits":[
                edit((6,2),(6,3),"changed"),
                edit((6,0),(6,2),"x\ny"),
                edit((1,0),(1,1),"s")
            ]},
            {"textDocument":{"uri":b,"version":null},"edits":[
                edit((8,0),(8,1),"last")
            ]}
        ]});
        let mut selection = Selection::new(&root, &modifications).unwrap();
        // Even an unchecked rename must not change tab identity or shift
        // the provider's subsequent text-edit indices.
        selection.toggle(4).unwrap();
        let original = [Some(5), Some(1), None, Some(6), Some(5), Some(1), Some(7)];
        for (index, line) in original.into_iter().enumerate() {
            assert_eq!(
                selection.tab_info(0, Some(index)).unwrap(),
                (label.clone(), line)
            );
        }
        assert_eq!(
            selection.tab_info(1, Some(0)).unwrap(),
            ("c.rs".into(), None)
        );
    }

    #[test]
    fn dependency_cannot_silently_confirm_a_rename_in_another_category() {
        let (_dir, root, [a, b, _]) = fixture();
        let plain = json!({"documentChanges":[
            {"kind":"rename","oldUri":a,"newUri":b}, text(&b,&["x"])
        ]});
        let mut annotated = plain.clone();
        annotated["changeAnnotations"] = json!({
            "move":{"label":"Files","needsConfirmation":true},
            "body":{"label":"Content"}
        });
        annotated["documentChanges"][0]["annotationId"] = json!("move");
        annotated["documentChanges"][1]["edits"][0]["annotationId"] = json!("body");
        let mut selection = Selection::new(&root, &annotated).unwrap();
        assert!(selection.filtered(&plain, None).is_none());
        assert_eq!(selection.grouping(), Some(false));
        assert_eq!(selection.target(3), Some((0, Some(1))));
        assert!(selection.toggle(3).is_err());
        selection.set_grouping(true);
        let category = selection
            .rows(42)
            .into_iter()
            .find(|row| row.label == "Content")
            .unwrap();
        let Action::ReviewEdit(42, key) = category.action else {
            panic!()
        };
        assert_eq!(selection.tree()[&key], (Some(true), false));
        assert!(selection.toggle(key).is_err());
        assert_eq!(selection.checked[0], [false, false]);
        selection.fold(key, false);
        assert_eq!(selection.target(3), None);
        assert!(selection.toggle(3).is_err());
        selection.fold(key, true);
        assert_eq!(selection.target(3), Some((0, Some(1))));
        selection.toggle(2).unwrap();
        selection.toggle(key).unwrap();
        assert!(selection.all());
        assert_eq!(selection.filtered(&plain, None), Some(plain.clone()));
        selection.toggle(2).unwrap();
        assert!(selection.filtered(&plain, None).is_none());
    }

    #[test]
    fn file_destination_and_description_follow_selected_chain() {
        let (_dir, root, [a, b, c]) = fixture();
        let plain = json!({"documentChanges":[
            {"kind":"create","uri":a},
            {"kind":"rename","oldUri":a,"newUri":b},
            {"kind":"rename","oldUri":b,"newUri":c},
            text(&c,&["new"])
        ]});
        let mut selection = Selection::new(&root, &plain).unwrap();
        assert_eq!(selection.grouping(), None);
        assert!(selection.rows(8)[1].detail.ends_with(" → c.rs"));
        selection.toggle(4).unwrap();
        let rows = selection.rows(8);
        assert_eq!(rows[1].label, "a.rs");
        assert!(rows[1].detail.ends_with(" → b.rs"));
        assert_eq!(rows[1].icon, "ref-mixed");
        let description = selection.description(0, Some(3)).unwrap();
        assert!(description.lines().next().unwrap().ends_with(" → b.rs"));
        assert!(description.contains("Not selected · Rename file · b.rs → c.rs"));
        assert!(description.contains("→ Not selected · Ln "));
        assert_eq!(
            selection.filtered(&plain, Some(0)).unwrap()["documentChanges"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        selection.toggle(2).unwrap();
        assert!(selection.filtered(&plain, None).is_none());
        assert!(!selection.rows(8)[1].detail.contains('→'));
        selection.toggle(5).unwrap();
        assert_eq!(selection.filtered(&plain, None), Some(plain));
    }

    #[test]
    fn siblings_are_independent_but_later_versions_depend_on_the_entire_batch() {
        let (_dir, root, [a, b, c]) = fixture();
        let plain = json!({"documentChanges":[
            text(&a,&["x","y"]), {"kind":"delete","uri":c},
            {"kind":"rename","oldUri":a,"newUri":b}, text(&b,&["z"])
        ]});
        let mut selection = Selection::new(&root, &plain).unwrap();
        selection.toggle(2).unwrap();
        assert_eq!(selection.checked[0], [false, true, true, false]);
        let projected = selection.filtered(&plain, None).unwrap();
        let changes = projected["documentChanges"].as_array().unwrap();
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[0]["textDocument"]["version"], 17);
        assert_eq!(
            changes[0]["edits"],
            json!([plain["documentChanges"][0]["edits"][1]])
        );
        assert_eq!(changes[1]["kind"], "delete");
        assert_eq!(changes[2]["kind"], "rename");
        assert_eq!(
            selection.filtered(&plain, Some(0)).unwrap()["documentChanges"],
            json!([changes[0], changes[2]])
        );
        assert_eq!(
            selection.filtered(&plain, Some(1)).unwrap()["documentChanges"],
            json!([changes[1]])
        );
        selection.toggle(5).unwrap();
        assert!(selection.all());

        let mut annotated = plain.clone();
        annotated["changeAnnotations"] =
            json!({"check":{"label":"Review","needsConfirmation":true}});
        annotated["documentChanges"][0]["edits"][0]["annotationId"] = json!("check");
        let mut selection = Selection::new(&root, &annotated).unwrap();
        assert_eq!(selection.checked[0], [false, true, true, false]);
        assert!(selection.toggle(5).is_err());
        assert_eq!(selection.filtered(&plain, None), Some(projected));
        selection.toggle(2).unwrap();
        selection.toggle(5).unwrap();
        assert!(selection.all());
    }

    #[test]
    fn ignored_rename_keeps_existing_identities_separate_and_rejects_virtual_targets() {
        let (_dir, root, [a, b, _]) = fixture();
        let ignored =
            json!({"kind":"rename","oldUri":a,"newUri":b,"options":{"ignoreIfExists":true}});
        let conflict = json!({"documentChanges":[{"kind":"create","uri":b},ignored]});
        assert!(Selection::new(&root, &conflict).is_err());
        std::fs::write(root.join("b.rs"), "already here").unwrap();
        let plain = json!({"documentChanges":[ignored,text(&a,&["x"]),text(&b,&["y"])]});
        let mut selection = Selection::new(&root, &plain).unwrap();
        assert_eq!(
            selection.filtered(&plain, Some(0)).unwrap()["documentChanges"],
            json!([ignored, text(&a, &["x"])])
        );
        selection.toggle(2).unwrap();
        assert_eq!(
            selection.filtered(&plain, Some(0)).unwrap()["documentChanges"],
            json!([text(&a, &["x"])])
        );
        assert_eq!(
            selection.filtered(&plain, Some(1)).unwrap()["documentChanges"],
            json!([text(&b, &["y"])])
        );
    }
}
