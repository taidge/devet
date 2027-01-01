//! Workspace edits with resource changes always require explicit review.
use super::*;
use crate::app::resource_buffers::{BufferEdit, BufferGroup};
use workspace::ops::{Kind, Operation as FileOp};

#[path = "resource_plan.rs"]
mod plan;
#[path = "resource_selection.rs"]
mod selection;
use selection::Selection;

#[derive(Debug, PartialEq, Eq)]
struct Plan {
    ops: Vec<FileOp>,
    buffers: BufferGroup,
    body: String,
    inputs: Vec<(PathBuf, String)>,
}

// Keep a single copy of the common fully selected case. The full
// proposal remains the authorization boundary even after filtering.
enum Chosen {
    Empty,
    All,
    Part(Box<Plan>),
}

impl Plan {
    fn same_changes(&self, other: &Self) -> bool {
        // Hunk placement can differ when the diff algorithm reaches its time budget.
        self.ops == other.ops && self.buffers == other.buffers && self.inputs == other.inputs
    }
}

pub(in crate::app) struct ResourceReview {
    root: PathBuf,
    source: ReviewSource,
    snapshot: Snapshot,
    edit: Value,
    plan: Plan,
    selection: Selection,
    chosen: Chosen,
    title: String,
    notes: String,
}

const STALE: &str = "Workspace changed since the file review. Request the edit again.";

// The actual roots and targets are checked against disk during staging.
// Reject ambiguous operations before exposing an action in the menu.
pub(super) fn supported_operation(item: &Value) -> bool {
    let Some(kind) = item["kind"].as_str() else {
        return false;
    };
    let valid = |key: &str| {
        item[key]
            .as_str()
            .and_then(crate::lsp::navigation::local_path)
            .is_some()
    };
    if item.get("edits").is_some() || item.get("textDocument").is_some() {
        return false;
    }
    match kind {
        "create" | "delete"
            if valid("uri") && item.get("oldUri").is_none() && item.get("newUri").is_none() => {}
        "rename" if valid("oldUri") && valid("newUri") && item.get("uri").is_none() => {}
        _ => return false,
    }
    if item["options"].is_null() {
        return true;
    }
    item["options"].as_object().is_some_and(|opts| {
        opts.iter().all(|(key, v)| match (kind, key.as_str()) {
            ("delete", "ignoreIfNotExists") | ("create" | "rename", "ignoreIfExists") => {
                v.is_boolean()
            }
            ("delete", "recursive") | ("create" | "rename", "overwrite") => v == false,
            _ => false,
        })
    })
}

impl ResourceReview {
    pub(super) fn present(
        app: &mut App,
        snapshot: Snapshot,
        mut edit: Value,
        title: &str,
        notes: String,
    ) -> Result<(), String> {
        if title.len() > 1024 || title.trim().is_empty() {
            return Err("Invalid file edit title".into());
        }
        let source = snapshot.source(app).ok_or(STALE)?;
        let selection = Selection::new(&app.root, &edit)?;
        let files = edit
            .get_mut("documentChanges")
            .and_then(Value::as_array_mut)
            .ok_or("Missing file operations")?;
        for file in files {
            if file.get("kind").is_some() {
                file.as_object_mut()
                    .ok_or("Invalid file operation")?
                    .remove("annotationId");
            } else {
                for entry in file["edits"].as_array_mut().ok_or("Missing text edits")? {
                    entry
                        .as_object_mut()
                        .ok_or("Invalid text edit")?
                        .remove("annotationId");
                }
            }
        }
        edit.as_object_mut()
            .ok_or("Invalid workspace edit")?
            .remove("changeAnnotations");
        let plan = plan::stage_resources(app, &snapshot, &edit)?;
        let mut review = Self {
            root: app.root.clone(),
            source,
            snapshot,
            edit,
            plan,
            selection,
            chosen: Chosen::Empty,
            title: refactor_preview::visible(title),
            notes,
        };
        review.validate_source(app)?;
        review.chosen = review.project(app, &review.selection)?;
        let body = review.body();
        app.review(
            Review::Resources(Box::new(review)),
            "Apply Workspace Changes",
            body,
        );
        Ok(())
    }

    fn validate_source(&self, app: &App) -> Result<(), String> {
        if app.root != self.root || self.snapshot.source(app).as_ref() != Some(&self.source) {
            return Err(STALE.into());
        }
        if let ReviewSource::Editor(doc, _) = &self.source {
            let current = self.snapshot.recapture(app);
            if !self.snapshot.open.contains_key(doc)
                || current.open.get(doc) != self.snapshot.open.get(doc)
            {
                return Err(STALE.into());
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::app) fn present_for_test(app: &mut App, edit: Value) -> Result<(), String> {
        let request = Request::Rename(Snapshot::capture(app, "updated".into()));
        app.symbol_reply(request, edit)
    }

    fn validate_originals(&self, app: &App) -> Result<Plan, String> {
        self.validate_source(app)?;
        plan::recheck(app, &self.snapshot, &self.edit, &self.plan)
    }

    fn project(&self, app: &App, selection: &Selection) -> Result<Chosen, String> {
        if selection.all() {
            return Ok(Chosen::All);
        }
        let Some(filtered) = selection.filtered(&self.edit, None) else {
            return Ok(Chosen::Empty);
        };
        Ok(
            match plan::stage_selected(app, &self.snapshot, &filtered)? {
                Some(plan) => Chosen::Part(Box::new(plan)),
                None => Chosen::Empty,
            },
        )
    }

    fn selected(&self) -> Option<&Plan> {
        match &self.chosen {
            Chosen::Empty => None,
            Chosen::All => Some(&self.plan),
            Chosen::Part(plan) => Some(plan),
        }
    }

    fn body(&self) -> String {
        let Some(plan) = self.selected() else {
            return format!(
                "{}\nNo effective changes selected.\n\n{}",
                self.title, self.notes
            );
        };
        let instructions = if plan.ops.is_empty() {
            "Text changes only. Undo from a changed editor."
        } else if plan.ops.iter().any(|op| op.target.is_some()) || !plan.buffers.0.is_empty() {
            "Files change on disk. Undo from an affected editor or use Explorer Undo File Operation."
        } else {
            "Files change on disk. Use Explorer Undo File Operation to reverse the group."
        };
        format!(
            "{}\n{} final file operations on disk · {} unsaved documents\n{instructions}\n\n{}{}",
            self.title,
            plan.ops.len(),
            plan.buffers.0.len(),
            self.notes,
            plan.body
        )
    }

    pub(in crate::app) fn rows(&self, id: u64) -> Vec<Item> {
        self.selection.rows(id)
    }
    pub(in crate::app) fn tree(&self) -> std::collections::BTreeMap<usize, (Option<bool>, bool)> {
        self.selection.tree()
    }
    pub(in crate::app) fn grouping(&self) -> Option<bool> {
        self.selection.grouping()
    }
    pub(in crate::app) fn set_grouping(&mut self, by_type: bool) {
        self.selection.set_grouping(by_type)
    }
    pub(in crate::app) fn fold(&mut self, key: usize, expanded: bool) {
        self.selection.fold(key, expanded)
    }
    pub(in crate::app) fn target(&self, key: usize) -> Option<(usize, Option<usize>)> {
        self.selection.target(key)
    }
    pub(in crate::app) fn tab_info(
        &self,
        file: usize,
        edit: Option<usize>,
    ) -> Result<(String, Option<usize>), String> {
        self.selection.tab_info(file, edit)
    }
    pub(in crate::app) fn can_apply(&self) -> bool {
        self.selected().is_some()
    }

    pub(in crate::app) fn all_selected(&self) -> bool {
        self.selection.all()
    }

    pub(in crate::app) fn toggle(&mut self, app: &App, key: usize) -> Result<String, String> {
        let mut candidate = self.selection.clone();
        candidate.toggle(key)?;
        self.validate_originals(app)?;
        let chosen = self.project(app, &candidate)?;
        self.selection = candidate;
        self.chosen = chosen;
        Ok(self.body())
    }

    pub(in crate::app) fn file_diff(
        &self,
        app: &App,
        file: usize,
        edit: Option<usize>,
    ) -> Result<String, String> {
        let mut body = self.selection.description(file, edit)?;
        self.validate_originals(app)?;
        body.push_str("\n\n");
        if let Some(filtered) = self.selection.filtered(&self.edit, Some(file))
            && let Some(plan) = plan::stage_selected(app, &self.snapshot, &filtered)?
        {
            body.push_str(&plan.body);
        } else {
            body.push_str("No effective changes selected for this file.");
        }
        Ok(body)
    }

    pub(in crate::app) fn commit(self, app: &mut App) -> Result<(), String> {
        let original = self.validate_originals(app)?;
        let next = match &self.chosen {
            Chosen::All => original,
            Chosen::Empty => return Err("No changes selected".into()),
            Chosen::Part(approved) => {
                drop(original);
                let filtered = self.selection.filtered(&self.edit, None).ok_or(STALE)?;
                plan::recheck(app, &self.snapshot, &filtered, approved)?
            }
        };
        if next.ops.is_empty() {
            if next.buffers.0.is_empty() {
                return Err("No workspace changes".into());
            }
            next.buffers.validate(app, false)?;
            next.buffers.apply(app, false);
            let changed = next
                .buffers
                .0
                .iter()
                .filter(|e| e.old != e.new)
                .map(|e| app.tabs.find_path(&e.after).expect("applied buffer"))
                .collect();
            app.group_workspace_changes(changed);
            app.edited();
            app.status("Only text changes applied · Unsaved");
            return Ok(());
        }
        if matches!(self.source, ReviewSource::Server(_)) {
            // Server-initiated edits answer the original request immediately.
            app.apply_resource_group(next.ops, next.buffers)
        } else {
            app.request_file_participants(next.ops, Some(next.buffers), false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn uri(p: &Path) -> String {
        Url::from_file_path(p).unwrap().to_string()
    }
    fn fixture(check: impl FnOnce(&mut App, &Path, &Path, &Path, Value)) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let source = root.join("source.rs");
        let dest = root.join("moved.rs");
        let added = root.join("new.rs");
        fs::write(&source, "old\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(source.clone(), Some((1, 1))).unwrap();
        let change = |path: &Path, end: usize, name: &str| {
            json!({
                "textDocument":{"uri":uri(path),"version":null},
                "edits":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":end}},"newText":name}]
            })
        };
        let value = json!({"changeAnnotations":{"move":{"label":"Check module rename","needsConfirmation":true}},
        "documentChanges":[
            {"kind":"rename","oldUri":uri(&source),"newUri":uri(&dest),"annotationId":"move"},
            change(&dest,3,"moved"),
            {"kind":"create","uri":uri(&added)},change(&added,0,"added")
        ]});
        check(&mut app, &source, &dest, &added, value);
    }
    fn present(app: &mut App, edit: Value) -> Result<(), String> {
        let request = Request::Rename(Snapshot::capture(app, "moved".into()));
        app.symbol_reply(request, edit)
    }

    #[test]
    fn resource_tabs_keep_source_names_and_unfiltered_leaf_indices() {
        fixture(|app, _, _, _, edit| {
            present(app, edit).unwrap();
            let Some(Review::Resources(review)) = &app.review else {
                panic!()
            };
            for (file, name) in [(0, "source.rs"), (1, "new.rs")] {
                assert_eq!(
                    review.tab_info(file, None).unwrap(),
                    (name.to_owned(), None)
                );
                assert_eq!(
                    review.tab_info(file, Some(0)).unwrap(),
                    (name.to_owned(), None)
                );
                assert_eq!(
                    review.tab_info(file, Some(1)).unwrap(),
                    (name.to_owned(), Some(1))
                );
                assert!(review.tab_info(file, Some(2)).is_err());
            }
            assert!(review.tab_info(2, None).is_err());
        });
    }

    #[test]
    fn file_rename_and_create_require_explicit_review_and_one_history_entry() {
        fixture(|app, source, dest, added, edit| {
            present(app, edit.clone()).unwrap();
            assert_eq!(app.choice, 0);
            let body = app.ui.review.get_untracked();
            assert!(
                body.contains("Check module rename")
                    && body.contains("added")
                    && !body.contains("moved.rs")
            );
            let old = app.review_id;
            app.finish_review(old, false).unwrap();
            present(app, edit).unwrap();
            app.act(Action::Review(old, true)).unwrap();
            assert!(source.exists() && !dest.exists() && !added.exists());
            app.act(Action::ReviewEdit(app.review_id, 0)).unwrap();
            assert!(app.ui.review.get_untracked().contains("moved.rs"));
            let id = app.tabs.active;
            app.finish_review(app.review_id, true).unwrap();
            assert!(!source.exists());
            assert_eq!(fs::read_to_string(dest).unwrap(), "old\n");
            assert_eq!(fs::read_to_string(added).unwrap(), "");
            assert_eq!(app.tabs.active, id);
            assert_eq!(app.tabs.current().unwrap().text, "moved\n");
            assert!(app.tabs.docs.iter().any(|d| d.text == "added" && d.dirty()));
            for redo in [false, true, false] {
                app.explorer_history(redo).unwrap();
                if app.review.is_some() {
                    app.finish_review(app.review_id, true).unwrap();
                }
                assert_eq!(app.tabs.active, id);
                assert_eq!(dest.exists(), redo);
                assert_eq!(added.exists(), redo);
                assert_eq!(source.exists(), !redo);
                assert_eq!(
                    app.tabs.current().unwrap().text,
                    if redo { "moved\n" } else { "old\n" }
                );
                assert_eq!(app.tabs.docs.len(), if redo { 2 } else { 1 });
            }
        });
    }

    fn toggle(app: &mut App, label: &str) {
        let action = app.ui.choices.with_untracked(|rows| {
            rows.iter()
                .find(|r| r.label == label && r.icon == "ref-on")
                .or_else(|| rows.iter().find(|r| r.label == label))
                .unwrap()
                .action
                .clone()
        });
        app.act(action).unwrap();
    }

    #[test]
    fn partial_confirmation_applies_the_file_and_text_subset_as_one_history_step() {
        fixture(|app, source, dest, added, edit| {
            present(app, edit).unwrap();
            let before = app.review_id;
            // The unconfirmed rename and its dependent text are both excluded.
            toggle(app, "Ln 1, Col 1");
            assert!(!app.ui.review.get_untracked().contains("+added"));
            app.act(Action::Review(before, true)).unwrap();
            assert!(!added.exists());
            app.finish_review(app.review_id, true).unwrap();
            assert!(source.exists() && !dest.exists());
            assert_eq!(fs::read_to_string(added).unwrap(), "");
            assert_eq!(app.tabs.docs.len(), 1);
            assert!(!app.tabs.current().unwrap().dirty());
            app.explorer_history(false).unwrap();
            if app.review.is_some() {
                app.finish_review(app.review_id, true).unwrap();
            }
            assert!(!added.exists());
        });
    }

    #[test]
    fn text_only_subset_of_a_file_operation_uses_one_workspace_history() {
        fixture(|app, source, _, added, edit| {
            let other = app.root.join("extra.rs");
            std::fs::write(&other, "old\n").unwrap();
            let change = |p: &Path| {
                let mut text = edit["documentChanges"][1].clone();
                text["textDocument"]["uri"] = json!(uri(p));
                text
            };
            let edit = json!({"documentChanges":[edit["documentChanges"][2],change(source),change(&other)]});
            present(app, edit).unwrap();
            toggle(app, "new.rs");
            app.finish_review(app.review_id, true).unwrap();
            assert!(!added.exists());
            assert_eq!(app.tabs.docs.len(), 2);
            for (cmd, target) in [("undo", "old\n"), ("redo", "moved\n")] {
                app.cmd(cmd).unwrap();
                assert!(matches!(&app.review, Some(Review::TextHistory(_))));
                app.finish_review(app.review_id, true).unwrap();
                assert!(app.tabs.docs.iter().all(|d| d.text == target));
            }
            assert_eq!(std::fs::read_to_string(other).unwrap(), "old\n");
        });
    }

    #[test]
    fn text_only_subset_uses_local_undo_and_keeps_files_untouched() {
        fixture(|app, source, _, added, edit| {
            let mut text = edit["documentChanges"][1].clone();
            text["textDocument"]["uri"] = json!(uri(source));
            let edit = json!({"documentChanges":[edit["documentChanges"][2],text]});
            present(app, edit).unwrap();
            toggle(app, "new.rs");
            let body = app.ui.review.get_untracked();
            assert!(body.contains("Text changes only") && !body.contains("Create empty"));
            app.finish_review(app.review_id, true).unwrap();
            assert!(!added.exists());
            assert_eq!(app.tabs.current().unwrap().text, "moved\n");
            assert!(app.explorer_history(false).is_err());
            app.cmd("undo").unwrap();
            assert_eq!(app.tabs.current().unwrap().text, "old\n");
            assert!(!app.tabs.current().unwrap().dirty());
        });
    }

    #[test]
    fn an_unchecked_or_intermediate_target_changed_after_preview_blocks_the_batch() {
        fixture(|app, source, dest, added, mut edit| {
            let middle = app.root.join("intermediate.rs");
            let changes = edit["documentChanges"].as_array_mut().unwrap();
            changes[0]["newUri"] = json!(uri(&middle));
            changes.insert(
                1,
                json!({"kind":"rename","oldUri":uri(&middle),"newUri":uri(dest)}),
            );
            present(app, edit).unwrap();
            assert!(!app.ui.review.get_untracked().contains("intermediate.rs"));
            fs::write(&middle, "occupied").unwrap();
            assert!(app.finish_review(app.review_id, true).is_err());
            assert!(source.exists() && !dest.exists() && !added.exists());
            assert_eq!(fs::read_to_string(middle).unwrap(), "occupied");
        });
    }

    #[test]
    fn rename_chain_collapses_to_one_reversible_operation_and_has_no_intermediate_tab() {
        fixture(|app, source, dest, added, mut edit| {
            let middle = app.root.join("middle.rs");
            let changes = edit["documentChanges"].as_array_mut().unwrap();
            changes[0]["newUri"] = json!(uri(&middle));
            changes.insert(
                1,
                json!({"kind":"rename","oldUri":uri(&middle),"newUri":uri(dest)}),
            );
            present(app, edit).unwrap();
            toggle(app, "source.rs");
            toggle(app, "new.rs");
            assert!(app.ui.review.get_untracked().contains("+moved"));
            let active = app.tabs.active;
            app.finish_review(app.review_id, true).unwrap();
            for redo in [false, true, false] {
                assert_eq!(app.tabs.find_path(if redo { source } else { dest }), active);
                assert_eq!(
                    app.tabs.current().unwrap().text,
                    if redo { "old\n" } else { "moved\n" }
                );
                assert!(
                    !middle.exists() && !added.exists() && app.tabs.find_path(&middle).is_none()
                );
                app.explorer_history(redo).unwrap();
                if app.review.is_some() {
                    app.finish_review(app.review_id, true).unwrap();
                }
            }
            assert!(source.exists() && !dest.exists());
        });
    }

    #[test]
    fn selecting_a_rename_prefix_retargets_the_journal_and_excludes_later_text() {
        fixture(|app, source, dest, added, mut edit| {
            let middle = app.root.join("prefix.rs");
            let changes = edit["documentChanges"].as_array_mut().unwrap();
            changes[0]["newUri"] = json!(uri(&middle));
            changes.insert(
                1,
                json!({"kind":"rename","oldUri":uri(&middle),"newUri":uri(dest)}),
            );
            present(app, edit).unwrap();
            toggle(app, "source.rs");
            toggle(app, "new.rs");
            let leaf = app.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .rev()
                    .find(|row| row.label == "Rename file")
                    .unwrap()
                    .action
                    .clone()
            });
            app.act(leaf).unwrap();
            let body = app.ui.review.get_untracked();
            assert!(
                body.contains("prefix.rs")
                    && !body.contains("moved.rs")
                    && !body.contains("+moved")
            );
            app.finish_review(app.review_id, true).unwrap();
            assert_eq!(fs::read_to_string(&middle).unwrap(), "old\n");
            assert!(!dest.exists() && !added.exists() && !source.exists());
            assert!(!app.tabs.current().unwrap().dirty());
            app.explorer_history(false).unwrap();
            if app.review.is_some() {
                app.finish_review(app.review_id, true).unwrap();
            }
            assert!(source.exists() && !middle.exists());
        });
    }

    #[test]
    fn changed_source_or_occupied_destination_never_applies_any_file() {
        fixture(|app, source, dest, added, edit| {
            present(app, edit.clone()).unwrap();
            fs::write(added, "external").unwrap();
            assert!(app.finish_review(app.review_id, true).is_err());
            assert_eq!(fs::read_to_string(added).unwrap(), "external");
            assert!(source.exists() && !dest.exists());
            let mut rename = edit;
            rename["documentChanges"]
                .as_array_mut()
                .unwrap()
                .truncate(2);
            present(app, rename).unwrap();
            app.act(Action::ReviewEdit(app.review_id, 0)).unwrap();
            let (doc, editor) = app.active().unwrap();
            editor.insert(doc, "changed");
            assert!(app.finish_review(app.review_id, true).is_err());
            assert!(source.exists() && !dest.exists());
        });
    }

    #[test]
    fn invalid_annotations_and_external_file_targets_are_refused_before_review() {
        fixture(|app, source, dest, added, mut edit| {
            edit["changeAnnotations"]["move"]["needsConfirmation"] = json!("invalid");
            assert!(present(app, edit).is_err());
            let outside = tempfile::tempdir().unwrap();
            let path = outside.path().join("outside.rs");
            let target = uri(&path);
            assert!(
                present(
                    app,
                    json!({"documentChanges":[{"kind":"create","uri":target}]})
                )
                .is_err()
            );
            assert!(
                app.review.is_none()
                    && !path.exists()
                    && source.exists()
                    && !dest.exists()
                    && !added.exists()
            );
        });
    }

    #[test]
    fn deletion_is_reviewed_and_cancelling_preserves_the_original() {
        fixture(|app, source, _, _, _| {
            present(
                app,
                json!({"documentChanges":[{"kind":"delete","uri":uri(source)}]}),
            )
            .unwrap();
            assert!(app.ui.review.get_untracked().contains("source.rs"));
            app.finish_review(app.review_id, false).unwrap();
            assert_eq!(fs::read_to_string(source).unwrap(), "old\n");
        });
    }
}
