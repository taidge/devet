//! The undo entries live in their own editors. This plan holds identities,
//! never copies of file contents, and checks every participant before replay.
use super::*;
use crate::kernel::UndoGroup;

#[derive(PartialEq, Eq)]
struct Member {
    id: Option<u64>,
    path: Option<PathBuf>,
    revision: u64,
    matches: bool,
}

pub(super) struct Plan {
    group: UndoGroup,
    origin: u64,
    active: Option<u64>,
    redo: bool,
    members: Vec<Option<Member>>,
    single: bool,
}

// Group keys survive a close/reopen cycle, whereas every new tab gets a
// fresh document ID. Never route delayed actions through a recycled tab ID.
fn member(app: &App, key: u64, group: &UndoGroup, redo: bool) -> Option<(Member, Option<String>)> {
    if let Some((doc, editor)) = app.tabs.docs.iter().find_map(|doc| {
        let editor = app.editors.get(&doc.id)?;
        (editor.history_id(doc.id) == key).then_some((doc, editor))
    }) {
        return Some((
            Member {
                id: Some(doc.id),
                path: doc.path.clone(),
                revision: doc.revision,
                matches: editor.history_group(redo).as_ref() == Some(group),
            },
            None,
        ));
    }
    if app.editor_options.no_restore_undo {
        return None;
    }
    let (path, raw) = app.closed_history.candidate(&app.root, key, group, redo)?;
    if app.tabs.find_path(&path).is_some() {
        return None;
    }
    Some((
        Member {
            id: None,
            path: Some(path),
            revision: 0,
            matches: true,
        },
        Some(raw),
    ))
}

impl Plan {
    fn verb(&self) -> &'static str {
        if self.redo { "Redo" } else { "Undo" }
    }
    pub(super) fn can_replay(&self) -> bool {
        self.single || self.available()
    }
    pub(super) fn available(&self) -> bool {
        self.members
            .iter()
            .all(|m| m.as_ref().is_some_and(|m| m.matches))
    }
    pub(super) fn single_button(&self, id: u64) -> Item {
        Item {
            label: format!("{} This File", self.verb()),
            detail: "Separate file histories".into(),
            action: Action::ReviewSingle(id),
            icon: "command".into(),
            active: false,
            depth: 0,
        }
    }
    fn description(&self, root: &Path) -> String {
        let mut lines = vec![format!("{} workspace edit", self.verb())];
        if !self.available() {
            lines.push(
                "Some documents are closed or have different history. Group replay is unavailable."
                    .into(),
            );
        }
        lines
            .push("Choosing This File separates this edit into independent file histories.".into());
        for entry in &self.members {
            let Some(m) = entry else {
                lines.push("· Closed document".into());
                continue;
            };
            let name = m
                .path
                .as_ref()
                .map(|p| format!("{:?}", p.strip_prefix(root).unwrap_or(p)))
                .unwrap_or_else(|| "Untitled".into());
            let origin = if m.id.is_none() {
                "Reopen · "
            } else if m.id == Some(self.origin) {
                "This file · "
            } else {
                ""
            };
            let state = if m.matches { "" } else { " · History differs" };
            lines.push(format!("{origin}{name}{state}"));
        }
        lines.join("\n")
    }

    pub(super) fn apply(self, app: &mut App) -> Result<(), String> {
        if app.tabs.active != self.active {
            return Err("Active editor changed. Try again.".into());
        }
        // Load and revalidate every closed participant before taking any
        // archive or changing an open document. Cancellation never opens tabs.
        let mut reopen = Vec::new();
        let mut replay = Vec::new();
        for (&key, before) in self.group.members().iter().zip(&self.members) {
            if self.single && before.as_ref().and_then(|m| m.id) != Some(self.origin) {
                continue;
            }
            let (now, raw) = member(app, key, &self.group, self.redo)
                .filter(|(now, _)| now.matches && Some(now) == before.as_ref())
                .ok_or("Workspace edit history changed. Try again.")?;
            if let Some(id) = now.id {
                replay.push(id);
            } else {
                let path = now.path.expect("checked closed path");
                if reopen.iter().any(|(_, other, _)| *other == path) {
                    return Err("Duplicate closed history participant".into());
                }
                reopen.push((key, path, raw.expect("checked closed document")));
            }
        }
        if !replay.contains(&self.origin) {
            return Err("History owner changed".into());
        }
        if self.single {
            self.group.split()
        }
        let restored = !reopen.is_empty();
        for (key, path, raw) in reopen {
            let history = app.closed_history.remove(key).expect("preflighted history");
            let id = app.tabs.open(path, raw);
            let doc = app.tabs.current().expect("restored document");
            app.editors.insert(id, history.restore(doc));
            replay.push(id);
        }
        if restored {
            if let Some(id) = self.active {
                app.tabs.select(id);
            }
            app.sync_disk_paths();
        }
        let count = replay.len();
        for id in replay {
            let doc = app
                .tabs
                .docs
                .iter_mut()
                .find(|d| d.id == id)
                .expect("validated document");
            let editor = app.editors.get_mut(&id).expect("validated history");
            if self.redo {
                editor.redo(doc)
            } else {
                editor.undo(doc)
            }
        }
        app.document_edited(self.origin, self.active == Some(self.origin));
        if restored {
            app.discover_editor_tests(false);
        }
        let verb = if self.redo { "Redid" } else { "Undid" };
        app.status(format!(
            "{verb} workspace edit in {count} {}",
            if count == 1 { "file" } else { "files" }
        ));
        Ok(())
    }
}

impl App {
    /// Only a verified, clean file can lend its history to a new document.
    pub(in crate::app) fn open_buffer(&mut self, path: PathBuf, raw: String) -> u64 {
        if let Some(id) = self.tabs.find_path(&path) {
            self.tabs.select(id);
            return id;
        }
        let history = if self.editor_options.no_restore_undo {
            None
        } else {
            self.closed_history.take(&self.root, &path, &raw)
        };
        let id = self.tabs.open(path.clone(), raw);
        if let Some(history) = history {
            self.editors
                .insert(id, history.restore(self.tabs.current().unwrap()));
        } else {
            self.attach_path_history(id, &path);
        }
        id
    }

    pub(super) fn remember_editor_history(&mut self, id: u64) {
        let Some(editor) = self.editors.remove(&id) else {
            return;
        };
        if self.editor_options.no_restore_undo || self.disk.missing(id) {
            return;
        }
        if let Some(doc) = self.tabs.docs.iter().find(|doc| doc.id == id) {
            self.closed_history.remember(&self.root, doc, editor);
        }
    }

    pub(in crate::app) fn group_workspace_changes(&mut self, ids: Vec<u64>) {
        if ids.len() < 2 {
            return;
        }
        let keys = ids
            .iter()
            .map(|&id| self.editors[&id].history_id(id))
            .collect();
        let group = UndoGroup::new(keys);
        for id in ids {
            self.editors
                .get_mut(&id)
                .expect("edited document")
                .tag_last_change(&group);
        }
    }

    pub(super) fn offer_workspace_history(
        &mut self,
        origin: Option<u64>,
        redo: bool,
    ) -> Result<bool, String> {
        let Some(origin) = origin else {
            return Ok(false);
        };
        if let Some(resource) = self.editors.get(&origin).and_then(|e| e.resource_id(redo)) {
            if self.review.is_none() {
                self.editor_resource_history(origin, redo, resource)?;
            }
            return Ok(true);
        }
        let Some(group) = self
            .editors
            .get(&origin)
            .and_then(|e| e.history_group(redo))
        else {
            return Ok(false);
        };
        if self.review.is_some() {
            return Ok(true);
        }
        let members = group
            .members()
            .iter()
            .map(|&id| member(self, id, &group, redo).map(|(m, _)| m))
            .collect();
        let plan = Plan {
            group,
            origin,
            active: self.tabs.active,
            redo,
            members,
            single: false,
        };
        let title = format!("{} in {} Files", plan.verb(), plan.members.len());
        let body = plan.description(&self.root);
        self.review(Review::TextHistory(plan), &title, body);
        Ok(true)
    }

    pub(super) fn review_single(&mut self, id: u64) -> Result<(), String> {
        if self.review_id == id
            && self.ui.palette.get_untracked() == "review"
            && let Some(Review::TextHistory(plan)) = &mut self.review
        {
            plan.single = true;
            return self.finish_review(id, true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture(run: impl FnOnce(&mut App, u64, u64)) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let a = root.join("a.rs");
        let b = root.join("文件.rs");
        std::fs::write(&a, "old\n").unwrap();
        std::fs::write(&b, "\u{feff}old\r\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(a.clone(), None).unwrap();
        let edit = |path: &Path| {
            json!({"textDocument":{"uri":url::Url::from_file_path(path).unwrap().as_str()},
            "edits":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":3}},"newText":"new"}]})
        };
        let action = json!({"title":"Rename both","edit":{"documentChanges":[edit(&a),edit(&b)]}});
        let (plan, _) = services::RefactorPreview::for_test(&app, action).unwrap();
        plan.commit(&mut app).unwrap();
        let left = app.tabs.find_path(&a).unwrap();
        let right = app.tabs.find_path(&b).unwrap();
        assert_eq!(app.tabs.active, Some(left));
        assert!(app.tabs.docs.iter().all(|d| d.text == "new\n"));
        run(&mut app, left, right);
        assert_eq!(std::fs::read_to_string(a).unwrap(), "old\n");
        assert_eq!(std::fs::read_to_string(b).unwrap(), "\u{feff}old\r\n");
    }
    fn insert(app: &mut App, id: u64) {
        let doc = app.tabs.docs.iter_mut().find(|d| d.id == id).unwrap();
        let ed = app.editors.get_mut(&id).unwrap();
        ed.set_head(0, false);
        ed.insert(doc, "later ");
    }

    #[test]
    fn workspace_undo_keeps_active_editor_and_replays_from_either_member() {
        fixture(|app, a, b| {
            app.tabs.select(b);
            app.cmd("undo").unwrap();
            let ticket = app.review_id;
            app.act(Action::Review(ticket, false)).unwrap();
            assert!(app.tabs.docs.iter().all(|d| d.dirty()));
            app.cmd("undo").unwrap();
            app.act(Action::ReviewSingle(ticket)).unwrap();
            assert!(app.review.is_some());
            app.act(Action::Review(app.review_id, true)).unwrap();
            assert_eq!(app.tabs.active, Some(b));
            assert!(app.tabs.docs.iter().all(|d| !d.dirty()));
            assert_eq!(app.tabs.current().unwrap().disk_text(), "\u{feff}old\r\n");
            app.tabs.select(a);
            app.cmd("redo").unwrap();
            assert_eq!(app.ui.choices.get_untracked()[1].label, "Redo in 2 Files");
            app.act(Action::Review(app.review_id, true)).unwrap();
            assert!(app.tabs.docs.iter().all(|d| d.text == "new\n"));
            assert_eq!(app.tabs.active, Some(a));
        });
    }
    #[test]
    fn workspace_undo_conflict_blocks_group_and_split_detaches_buried_entry() {
        fixture(|app, _, b| {
            insert(app, b);
            app.cmd("undo").unwrap();
            assert_eq!(app.ui.choices.get_untracked()[1].icon, "review-disabled");
            assert!(app.act(Action::Review(app.review_id, true)).is_err());
            assert_eq!(app.tabs.current().unwrap().text, "new\n");
            app.act(Action::ReviewSingle(app.review_id)).unwrap();
            assert_eq!(app.tabs.current().unwrap().text, "old\n");
            app.tabs.select(b);
            assert_eq!(app.tabs.current().unwrap().text, "later new\n");
            app.cmd("undo").unwrap();
            app.cmd("undo").unwrap();
            assert!(!app.tabs.current().unwrap().dirty() && app.review.is_none());
        });
    }
    #[test]
    fn workspace_undo_rechecks_every_stack_before_mutating_any() {
        fixture(|app, _, b| {
            app.cmd("undo").unwrap();
            insert(app, b);
            assert!(app.act(Action::Review(app.review_id, true)).is_err());
            assert_eq!(app.tabs.current().unwrap().text, "new\n");
            app.tabs.select(b);
            assert_eq!(app.tabs.current().unwrap().text, "later new\n");
            app.cmd("undo").unwrap();
            app.cmd("undo").unwrap();
            app.act(Action::Review(app.review_id, true)).unwrap();
            assert!(app.tabs.docs.iter().all(|d| !d.dirty()));
        });
    }
    #[test]
    fn workspace_undo_never_attaches_a_reopened_path_without_an_archive() {
        fixture(|app, a, b| {
            let path = app
                .tabs
                .docs
                .iter()
                .find(|d| d.id == b)
                .unwrap()
                .path
                .clone()
                .unwrap();
            app.tabs.close(b);
            app.editors.remove(&b);
            app.open(path, None).unwrap();
            app.tabs.select(a);
            app.cmd("undo").unwrap();
            assert!(app.ui.review.get_untracked().contains("Closed document"));
            assert!(app.act(Action::Review(app.review_id, true)).is_err());
            app.act(Action::ReviewSingle(app.review_id)).unwrap();
            assert!(app.tabs.docs.iter().all(|d| !d.dirty()));
        });
    }
    fn undo_then_close(app: &mut App, id: u64) -> PathBuf {
        app.cmd("undo").unwrap();
        app.finish_review(app.review_id, true).unwrap();
        let path = app
            .tabs
            .docs
            .iter()
            .find(|d| d.id == id)
            .unwrap()
            .path
            .clone()
            .unwrap();
        app.act(Action::Close(id)).unwrap();
        assert_eq!(app.tabs.docs.len(), 1);
        assert!(app.tabs.find_path(&path).is_none());
        path
    }

    #[test]
    fn closed_history_reopens_only_on_confirm_and_survives_new_tab_ids() {
        fixture(|app, a, b| {
            let path = undo_then_close(app, b);
            app.cmd("redo").unwrap();
            assert!(app.ui.review.get_untracked().contains("Reopen"));
            let old = app.review_id;
            app.finish_review(old, false).unwrap();
            assert_eq!(app.tabs.docs.len(), 1);
            app.cmd("redo").unwrap();
            app.finish_review(old, true).unwrap();
            assert_eq!(app.tabs.docs.len(), 1);
            app.finish_review(app.review_id, true).unwrap();
            let fresh = app.tabs.find_path(&path).unwrap();
            assert_ne!(fresh, b);
            assert_eq!(app.tabs.active, Some(a));
            assert!(app.tabs.docs.iter().all(|d| d.text == "new\n"));
            assert_eq!(app.editors[&fresh].history_id(fresh), b);
            let path = undo_then_close(app, fresh);
            app.open(path, None).unwrap();
            let reopened = app.tabs.active.unwrap();
            assert_ne!(reopened, fresh);
            app.cmd("redo").unwrap();
            assert!(!app.ui.review.get_untracked().contains("Reopen"));
            assert_eq!(app.ui.choices.get_untracked()[1].label, "Redo in 2 Files");
            app.finish_review(app.review_id, true).unwrap();
            assert!(app.tabs.docs.iter().all(|d| d.text == "new\n"));
            app.cmd("undo").unwrap();
            app.finish_review(app.review_id, true).unwrap();
            assert_eq!(app.tabs.current().unwrap().disk_text(), "\u{feff}old\r\n");
        })
    }

    #[test]
    fn closed_history_rechecks_disk_after_confirmation_and_never_installs_part_of_a_group() {
        fixture(|app, a, b| {
            let path = undo_then_close(app, b);
            app.cmd("redo").unwrap();
            assert!(app.ui.review.get_untracked().contains("Reopen"));
            std::fs::write(&path, "\u{feff}old\n").unwrap();
            assert!(app.finish_review(app.review_id, true).is_err());
            assert_eq!(app.tabs.docs.len(), 1);
            assert_eq!(app.tabs.active, Some(a));
            assert_eq!(app.tabs.current().unwrap().text, "old\n");
            app.open(path.clone(), None).unwrap();
            app.cmd("redo").unwrap();
            assert!(app.review.is_none());
            assert_eq!(app.tabs.current().unwrap().disk_text(), "\u{feff}old\n");
            std::fs::write(&path, "\u{feff}old\r\n").unwrap();
        })
    }

    #[test]
    fn closed_history_split_does_not_restore_peers_or_leave_a_dangling_group() {
        fixture(|app, _, b| {
            let path = undo_then_close(app, b);
            app.cmd("redo").unwrap();
            app.review_single(app.review_id).unwrap();
            assert_eq!(app.tabs.docs.len(), 1);
            assert_eq!(app.tabs.current().unwrap().text, "new\n");
            app.open(path, None).unwrap();
            app.cmd("redo").unwrap();
            assert!(app.review.is_none());
            assert_eq!(app.tabs.current().unwrap().text, "new\n");
        })
    }

    #[test]
    fn closed_history_reopens_saved_single_file_but_respects_opt_out() {
        for disabled in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dunce::canonicalize(dir.path()).unwrap();
            let path = root.join("a.rs");
            std::fs::write(&path, "old\n").unwrap();
            let win = WindowApp::new();
            let mut app = create(&win, &root);
            app.open(path.clone(), None).unwrap();
            let id = app.tabs.active.unwrap();
            insert(&mut app, id);
            assert!(app.save(id, false).unwrap());
            app.editor_options.no_restore_undo = disabled;
            app.act(Action::Close(id)).unwrap();
            app.open(path.clone(), None).unwrap();
            app.cmd("undo").unwrap();
            let current = app.tabs.current().unwrap();
            assert_eq!(current.text, if disabled { "later old\n" } else { "old\n" });
            assert_eq!(current.dirty(), !disabled);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "later old\n");
        }
    }
}
