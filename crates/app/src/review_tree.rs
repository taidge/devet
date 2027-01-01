//! Navigation changes the review generation, never the set of approved edits.
use super::*;
#[path = "review_hunks.rs"]
mod hunks;
#[path = "review_tabs.rs"]
mod tabs;
use wingy::keyboard::{Key, NamedKey as K};

#[derive(Default)]
pub(in crate::app) struct RefactorView {
    by_type: Option<bool>,
    tabs: Vec<tabs::Entry>,
    pub(super) detail: Option<ReturnToTree>,
}

pub(super) struct ReturnToTree {
    diff: tabs::Document,
    confirm: String,
    body: String,
    choice: usize,
}

// Both previews expose the same visible tree but validate and commit different
// kinds of edits. Keep their dispatch here, separate from ticket navigation.
impl Review {
    fn has_tree(&self) -> bool {
        matches!(self, Self::Refactor(_) | Self::Resources(_))
    }

    pub(super) fn can_confirm(&self) -> bool {
        match self {
            Self::Refactor(plan) => plan.can_apply(),
            Self::Resources(plan) => plan.can_apply(),
            _ => true,
        }
    }

    pub(super) fn edit_rows(&self, ui: Ui, id: u64) -> Option<Vec<Item>> {
        let (mut rows, tree) = match self {
            Self::Refactor(plan) => (plan.rows(id), plan.tree()),
            Self::Resources(plan) => (plan.rows(id), plan.tree()),
            _ => return None,
        };
        set(ui.review_tree, tree);
        if let Some(by_type) = self.grouping() {
            rows.push(Item {
                label: if by_type {
                    "Group Changes By File"
                } else {
                    "Group Changes By Type"
                }
                .into(),
                action: Action::ReviewGroup(id, !by_type),
                icon: "folder".into(),
                detail: "G".into(),
                active: false,
                depth: 0,
            });
        }
        Some(rows)
    }

    fn grouping(&self) -> Option<bool> {
        match self {
            Self::Refactor(plan) => plan.grouping(),
            Self::Resources(plan) => plan.grouping(),
            _ => None,
        }
    }

    fn set_grouping(&mut self, by_type: bool) {
        match self {
            Self::Refactor(plan) => plan.set_grouping(by_type),
            Self::Resources(plan) => plan.set_grouping(by_type),
            _ => {}
        }
    }

    fn fold(&mut self, key: usize, expanded: bool) {
        match self {
            Self::Refactor(plan) => plan.fold(key, expanded),
            Self::Resources(plan) => plan.fold(key, expanded),
            _ => {}
        }
    }

    fn diff_target(&self, key: usize) -> Option<(usize, Option<usize>)> {
        match self {
            Self::Refactor(plan) => plan.target(key),
            Self::Resources(plan) => plan.target(key),
            _ => None,
        }
    }
}

impl App {
    pub(super) fn init_refactor_tree(&mut self) {
        self.refactor_view.detail = None;
        self.refactor_view.tabs.clear();
        self.publish_review_tabs();
        set(self.ui.review_tree, Default::default());
        if let Some(plan) = self.review.as_mut().filter(|review| review.has_tree()) {
            let by_type = *self.refactor_view.by_type.get_or_insert_with(|| {
                self.store
                    .as_ref()
                    .is_some_and(devet_storage::Store::refactor_by_type)
            });
            plan.set_grouping(by_type);
        }
    }

    pub(super) fn refactor_key(&self, key: &Key) -> Option<Action> {
        let plan = self.review.as_ref().filter(|review| review.has_tree())?;
        let id = self.review_id;
        if let Some(detail) = &self.refactor_view.detail {
            if let Some(action) = self.diff_key(key, detail.diff.file) {
                return Some(action);
            }
            return matches!(
                key,
                Key::Named(K::Enter | K::Escape | K::Backspace | K::ArrowLeft)
            )
            .then_some(Action::ReviewBack(id));
        }
        if matches!(key,Key::Character(c) if c.eq_ignore_ascii_case("g")) {
            return plan
                .grouping()
                .map(|current| Action::ReviewGroup(id, !current));
        }
        let action = self
            .ui
            .choices
            .with_untracked(|rows| rows.get(self.choice).map(|row| row.action.clone()))?;
        if matches!(action, Action::ReviewGroup(..))
            && (*key == K::Enter || matches!(key,Key::Character(c) if c.as_str()==" "))
        {
            return Some(action);
        }
        let Action::ReviewEdit(_, node) = action else {
            return None;
        };
        let (expanded, can_open) = self
            .ui
            .review_tree
            .with_untracked(|tree| tree.get(&node).copied())?;
        match key {
            Key::Character(c) if can_open && c.eq_ignore_ascii_case("d") => {
                Some(Action::ReviewDiff(id, node))
            }
            Key::Named(K::ArrowLeft) if expanded == Some(true) => {
                Some(Action::ReviewFold(id, node, false))
            }
            Key::Named(K::ArrowRight) if expanded == Some(false) => {
                Some(Action::ReviewFold(id, node, true))
            }
            _ => None,
        }
    }

    pub(in crate::app) fn refactor_action(&mut self, action: Action) -> Result<(), String> {
        let id = match action {
            Action::ReviewBack(id)
            | Action::ReviewTab(id, ..)
            | Action::ReviewHunk(id, _)
            | Action::ReviewGroup(id, _)
            | Action::ReviewFold(id, ..)
            | Action::ReviewDiff(id, _) => id,
            _ => return Ok(()),
        };
        if id != self.review_id
            || self.ui.palette.get_untracked() != "review"
            || !self.review.as_ref().is_some_and(Review::has_tree)
        {
            return Ok(());
        }
        match action {
            Action::ReviewBack(_) => {
                self.back_to_tree();
                return Ok(());
            }
            Action::ReviewTab(_, file, close) => return self.review_tab(file, close),
            Action::ReviewHunk(_, step) => {
                self.step_diff(step);
                return Ok(());
            }
            _ => {}
        }
        if self.refactor_view.detail.is_some() {
            return Ok(());
        }
        let Some(confirm) = self.ui.choices.with_untracked(|rows| {
            rows.get(1)
                .filter(|r| r.action == Action::Review(id, true))
                .map(|r| r.label.clone())
        }) else {
            return Ok(());
        };
        let index = |key| {
            self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .position(|r| r.action == Action::ReviewEdit(id, key))
            })
        };
        let Some(plan) = &mut self.review else {
            return Ok(());
        };
        let choice =
            match action {
                Action::ReviewGroup(_, by_type) if plan.grouping() == Some(!by_type) => {
                    plan.set_grouping(by_type);
                    self.refactor_view.by_type = Some(by_type);
                    if let Some(store) = &self.store
                        && let Err(err) = store.save_refactor_grouping(by_type)
                    {
                        self.status(format!("Grouping changed for this window only · {err}"));
                    }
                    2
                }
                Action::ReviewFold(_, key, expand) => {
                    let Some(index) = index(key) else {
                        return Ok(());
                    };
                    if self
                        .ui
                        .review_tree
                        .with_untracked(|tree| tree.get(&key).and_then(|node| node.0))
                        != Some(!expand)
                    {
                        return Ok(());
                    }
                    plan.fold(key, expand);
                    index
                }
                Action::ReviewDiff(_, key) => {
                    let Some(choice) = index(key) else {
                        return Ok(());
                    };
                    if !self.ui.review_tree.with_untracked(|tree| {
                        tree.get(&key).is_some_and(|(_, can_open)| *can_open)
                    }) {
                        return Ok(());
                    }
                    let Some(plan) = &self.review else {
                        return Ok(());
                    };
                    if let Some((file, edit)) = plan.diff_target(key) {
                        self.open_review_tab(file, edit, None, Some((confirm, choice)))?;
                    }
                    return Ok(());
                }
                _ => return Ok(()),
            };
        self.review_id += 1;
        self.choice = choice;
        self.show_review_rows(&confirm, self.ui.review.get_untracked());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn start(app: &mut App) {
        let uri = url::Url::from_file_path(app.root.join("main.rs")).unwrap();
        let action = json!({"title":"Change references","edit":{
            "changeAnnotations":{"usage":{"label":"Calls","needsConfirmation":true}},
            "documentChanges":[{"textDocument":{"uri":uri.as_str()},
                "edits":[
                    {"range":{"start":{"line":1,"character":0},"end":{"line":1,"character":3}},"newText":"second","annotationId":"usage"},
                    {"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":3}},"newText":"first"}
                ]
            }]
        }});
        let (plan, body) = services::RefactorPreview::for_test(app, action).unwrap();
        app.review(Review::Refactor(Box::new(plan)), "Apply Rename", body);
    }

    fn row(app: &App, name: &str) -> usize {
        app.ui
            .choices
            .with_untracked(|rows| rows.iter().position(|row| row.label == name).unwrap())
    }

    fn workspace_review(app: &mut App) -> PathBuf {
        let source = app.root.join("source.txt");
        std::fs::write(&source, "before\n").unwrap();
        app.open(source, None).unwrap();
        let target = app.root.join("generated.txt");
        let uri = url::Url::from_file_path(&target).unwrap().to_string();
        let start = json!({"line": 0, "character": 0});
        let edit = json!({
            "changeAnnotations": {
                "file": {"label": "Add file"},
                "content": {"label": "Add contents"}
            },
            "documentChanges": [
                {"kind":"create", "uri":uri, "annotationId":"file"},
                {"textDocument":{"uri":uri,"version":null},"edits":[{
                    "range":{"start":start,"end":start},
                    "newText":"Generated contents\n",
                    "annotationId":"content"
                }]}
            ]
        });
        services::ResourceReview::present_for_test(app, edit).unwrap();
        target
    }

    #[test]
    fn workspace_preview_shares_navigation_but_keeps_file_confirmation_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &dunce::canonicalize(dir.path()).unwrap());
        let target = workspace_review(&mut app);
        let initial = app.review_id;
        let body = app.ui.review.get_untracked();
        assert!(body.contains("file operations on disk") && body.contains("Generated contents"));
        assert_eq!(row(&app, "Apply Workspace Changes"), 1);
        assert_eq!(row(&app, "All edits"), 2);
        app.review_key(&Key::Character("g".into()), false);
        assert!(row(&app, "Group Changes By File") > 2);
        app.choice = row(&app, "Add contents");
        app.review_key(&Key::Named(K::ArrowLeft), false);
        assert!(
            app.ui
                .choices
                .with_untracked(|rows| { !rows.iter().any(|item| item.label == "Ln 1, Col 1") })
        );
        app.review_key(&Key::Named(K::ArrowRight), false);
        assert!(row(&app, "Ln 1, Col 1") > 2);
        app.review_key(&Key::Character("g".into()), false);
        let file = row(&app, "generated.txt");
        app.choice = file;
        app.review_key(&Key::Character("d".into()), false);
        let detail = app.review_id;
        assert_eq!(row(&app, "Back to Refactor Preview"), 0);
        assert_eq!(app.ui.choices.with_untracked(Vec::len), 1);
        assert!(app.ui.review.get_untracked().contains("Generated contents"));
        app.act(Action::Review(detail, true)).unwrap();
        app.act(Action::Review(initial, true)).unwrap();
        app.review_key(&Key::Named(K::Escape), false);
        assert_eq!(app.choice, file);
        assert_eq!(app.ui.review.get_untracked(), body);
        app.act(Action::ReviewEdit(app.review_id, 0)).unwrap();
        let empty = app.review_id;
        assert_eq!(
            app.ui.choices.get_untracked()[1].icon,
            "workspace-edit-disabled"
        );
        assert!(app.act(Action::Review(empty, true)).is_err());
        app.review_key(&Key::Character(" ".into()), false);
        assert_ne!(app.review_id, empty);
        assert_eq!(
            app.ui.choices.get_untracked()[1].detail,
            "Confirm file operations"
        );
        app.act(Action::Review(empty, true)).unwrap();
        app.review_key(&Key::Named(K::Escape), false);
        assert!(app.review.is_none());
        assert!(!target.exists());
    }

    #[test]
    fn resource_tab_is_independent_of_tree_keys_and_refuses_stale_disk_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &dunce::canonicalize(dir.path()).unwrap());
        let target = workspace_review(&mut app);
        app.choice = row(&app, "Ln 1, Col 1");
        app.review_key(&Key::Character("d".into()), false);
        let old = app.review_id;
        assert_eq!(app.ui.review_hunks.get_untracked(), Some((old, 1, 1)));
        app.review_key(&Key::Named(K::Escape), false);
        app.review_key(&Key::Character("g".into()), false);
        app.choice = row(&app, "Add contents");
        app.review_key(&Key::Named(K::ArrowLeft), false);
        let tab = app.ui.review_tabs.get_untracked().remove(0);
        assert_eq!(tab.label, "generated.txt");
        app.act(Action::ReviewTab(old, tab.file, true)).unwrap();
        assert_eq!(app.ui.review_tabs.get_untracked().len(), 1);
        app.act(Action::ReviewTab(tab.id, tab.file, false)).unwrap();
        assert!(
            app.ui
                .review
                .get_untracked()
                .contains("+Generated contents")
        );
        app.review_key(&Key::Named(K::Escape), false);
        let id = app.review_id;
        std::fs::write(&target, "external").unwrap();
        assert!(app.act(Action::ReviewTab(id, tab.file, false)).is_err());
        assert_eq!(app.review_id, id);
        assert!(app.refactor_view.detail.is_none());
        app.act(Action::ReviewTab(id, tab.file, true)).unwrap();
        assert!(app.ui.review_tabs.get_untracked().is_empty());
        app.act(Action::Review(id, false)).unwrap();
        assert_eq!(std::fs::read_to_string(target).unwrap(), "external");
    }

    #[test]
    fn rejected_workspace_toggle_restores_checks_and_invalidates_the_old_buttons() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &dunce::canonicalize(dir.path()).unwrap());
        let target = workspace_review(&mut app);
        let initial = app.review_id;
        let body = app.ui.review.get_untracked();
        let old = app.ui.choices.get_untracked();
        std::fs::write(&target, "external").unwrap();
        assert!(app.act(old[2].action.clone()).is_err());
        let current = app.review_id;
        assert_ne!(initial, current);
        let restored = app.ui.choices.get_untracked();
        assert_eq!(restored.len(), old.len());
        for (before, after) in old.iter().zip(&restored) {
            assert_eq!(before.icon, after.icon);
            assert_eq!(before.detail, after.detail);
            assert!(before.action != after.action);
        }
        assert!(restored[2].active);
        for row in old {
            app.act(row.action).unwrap();
        }
        assert_eq!(app.review_id, current);
        assert_eq!(app.ui.review.get_untracked(), body);
        app.act(Action::Review(current, false)).unwrap();
        assert!(app.review.is_none());
        assert_eq!(std::fs::read_to_string(target).unwrap(), "external");
    }

    #[test]
    fn tree_navigation_never_changes_or_confirms_a_selection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("main.rs");
        std::fs::write(&path, "old\nold\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.store = Some(devet_storage::Store::at(root.join("profile")));
        app.open(path.clone(), None).unwrap();
        start(&mut app);
        let initial = app.review_id;
        let overview = app.ui.review.get_untracked();
        let press = |app: &mut App, k: K| app.review_key(&Key::Named(k), false);
        app.review_key(&Key::Character("g".into()), false);
        assert!(app.store.as_ref().unwrap().refactor_by_type());
        assert_ne!(initial, app.review_id);
        app.choice = row(&app, "Calls");
        press(&mut app, K::ArrowLeft);
        assert!(
            app.ui
                .choices
                .with_untracked(|rows| rows.iter().all(|r| r.label != "Ln 2, Col 1"))
        );
        let folded = app.review_id;
        press(&mut app, K::ArrowRight);
        app.act(Action::ReviewEdit(folded, 0)).unwrap();
        assert_eq!(app.ui.review.get_untracked(), overview);
        app.choice = row(&app, "Ln 2, Col 1");
        let choice = app.choice;
        let before = app.review_id;
        app.review_key(&Key::Character("d".into()), false);
        let detail = app.review_id;
        assert_ne!(detail, before);
        assert!(app.ui.review.get_untracked().contains("Not selected"));
        assert_eq!(app.ui.choices.get_untracked().len(), 1);
        app.act(Action::Review(before, true)).unwrap();
        app.act(Action::Review(detail, true)).unwrap();
        app.act(Action::ReviewGroup(detail, false)).unwrap();
        assert_eq!(app.review_id, detail);
        assert!(!app.tabs.current().unwrap().dirty());
        press(&mut app, K::Escape);
        assert_eq!(app.choice, choice);
        assert_eq!(app.ui.review.get_untracked(), overview);
        app.act(Action::ReviewBack(detail)).unwrap();
        app.act(Action::Review(initial, true)).unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        press(&mut app, K::Escape);
        start(&mut app);
        assert!(row(&app, "Group Changes By File") > 2);
        app.act(Action::Review(app.review_id, true)).unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "first\nold\n");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "old\nold\n");
    }
    #[test]
    fn diff_tabs_keep_their_hunks_and_recompute_after_edits_without_opening_documents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("main.rs");
        let other = root.join("other.rs");
        std::fs::write(&path, "old\n1\n2\n3\n4\n5\n6\n7\n8\nold\n").unwrap();
        std::fs::write(&other, "old\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(path.clone(), None).unwrap();
        let edit = |line: usize, text: &str| json!({"range":{"start":{"line":line,"character":0},"end":{"line":line,"character":3}},"newText":text});
        let proposal = json!({"title":"Change markers","edit":{"documentChanges":[
            {"textDocument":{"uri":url::Url::from_file_path(&path).unwrap().as_str()},"edits":[edit(9,"last"),edit(0,"first")]},
            {"textDocument":{"uri":url::Url::from_file_path(&other).unwrap().as_str()},"edits":[edit(0,"other")]}
        ]}});
        let (plan, body) = services::RefactorPreview::for_test(&app, proposal).unwrap();
        app.review(Review::Refactor(Box::new(plan)), "Apply Rename", body);
        let open = |app: &mut App, name: &str| {
            app.choice = row(app, name);
            app.review_key(&Key::Character("d".into()), false);
        };
        let back = |app: &mut App| app.review_key(&Key::Named(K::Escape), false);
        open(&mut app, "Ln 10, Col 1");
        assert_eq!(
            app.ui.review_hunks.get_untracked(),
            Some((app.review_id, 2, 2))
        );
        assert!(!app.ui.review.get_untracked().contains("+first"));
        let old = app.review_id;
        app.review_key(&Key::Character("p".into()), false);
        assert!(app.ui.review.get_untracked().contains("+first"));
        app.act(Action::ReviewHunk(old, 0)).unwrap();
        assert!(!app.ui.review.get_untracked().contains("+last"));
        back(&mut app);
        open(&mut app, "other.rs");
        assert_eq!(app.ui.review_tabs.get_untracked().len(), 2);
        assert!(app.ui.review.get_untracked().contains("+other"));
        app.review_key(&Key::Named(K::Tab), false);
        assert_eq!(
            app.ui.review_hunks.get_untracked(),
            Some((app.review_id, 1, 2))
        );
        app.review_key(&Key::Character("a".into()), false);
        let all = app.ui.review.get_untracked();
        assert!(all.contains("+first") && all.contains("+last"));
        app.review_key(&Key::Character("n".into()), false);
        app.review_key(&Key::Character("w".into()), false);
        assert!(app.ui.review.get_untracked().contains("+other"));
        back(&mut app);
        open(&mut app, "other.rs");
        assert_eq!(app.ui.review_tabs.get_untracked().len(), 1);
        back(&mut app);
        app.choice = row(&app, "other.rs");
        app.review_key(&Key::Character(" ".into()), false);
        let tab = app.ui.review_tabs.get_untracked().remove(0);
        assert_eq!(tab.id, app.review_id);
        app.act(Action::ReviewTab(tab.id, tab.file, false)).unwrap();
        assert!(app.ui.review.get_untracked().contains("No edits selected"));
        assert!(app.ui.review_hunks.get_untracked().is_none());
        app.act(Action::ReviewTab(app.review_id, tab.file, true))
            .unwrap();
        assert!(app.ui.review_tabs.get_untracked().is_empty());
        open(&mut app, "main.rs");
        back(&mut app);
        let current = app.review_id;
        std::fs::write(&other, "external\n").unwrap();
        assert_eq!(app.tabs.docs.len(), 1);
        // Text-only comparisons are frozen snapshots. The final approval
        // rechecks even an externally changed, unchecked participant.
        app.act(Action::ReviewTab(current, 0, false)).unwrap();
        assert!(app.ui.review.get_untracked().contains("+first"));
        back(&mut app);
        assert!(app.act(Action::Review(app.review_id, true)).is_err());
        assert!(app.review.is_none());
        assert!(app.ui.review_tabs.get_untracked().is_empty());
        assert!(!app.tabs.current().unwrap().dirty());
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "external\n");
    }
}
