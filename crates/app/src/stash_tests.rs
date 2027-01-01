//! Drive the actual workbench and SCM worker against per-test repositories.
//! Read the stash reflog with Git so the assertions are independent of the picker.
use super::ref_edit_tests::submit;
use super::remote_sync_tests::open;
use super::repository_tests::{approve, choose, git, init, settle};
use super::*;
use std::fs;

fn repo(dir: &Path) -> PathBuf {
    let root = init(dir, "base");
    git(&root, &["config", "user.name", "Devet"]);
    git(&root, &["config", "user.email", "test@example.invalid"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    root
}

fn ids(root: &Path) -> Vec<String> {
    git(root, &["stash", "list", "--format=%H"])
        .lines()
        .map(str::to_owned)
        .collect()
}

fn external_save(root: &Path, text: &str) -> String {
    fs::write(root.join("same.txt"), text).unwrap();
    git(root, &["stash", "push", "-qm", "snapshot"]);
    git(root, &["rev-parse", "--verify", "refs/stash"])
}

fn review(app: &mut App, title: &str) -> u64 {
    settle(app);
    assert_eq!(
        app.ui.palette.get_untracked(),
        "review",
        "{} · {}",
        app.ui.status.get_untracked(),
        app.ui.scm.error.get_untracked()
    );
    let rows = app.ui.choices.get_untracked();
    assert!(rows[0].active && rows[0].action == Action::Review(app.review_id, false));
    assert_eq!(rows[1].label, title);
    assert!(rows[1].action == Action::Review(app.review_id, true));
    app.review_id
}

fn row(app: &App, index: usize) -> Action {
    let prefix = format!("stash@{{{index}}}");
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|r| r.label.starts_with(&prefix) && matches!(r.action, Action::GitStash(..)))
        .unwrap_or_else(|| panic!("missing {prefix} in {}", app.ui.palette.get_untracked()))
        .action
}

fn preview(app: &mut App, index: usize, oid: &str, text: &str) {
    open(app, "gitStashView");
    app.act(row(app, index)).unwrap();
    settle(app);
    assert!(app.diff_open(), "{}", app.ui.scm.error.get_untracked());
    let entry = app.scm.stash_preview.as_ref().unwrap();
    assert_eq!(entry.index, index);
    assert_eq!(entry.oid, oid);
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|line| line.text.contains(text)),
        "missing {text} in {:?}",
        app.scm.patch.lines
    );
    assert!(app.scm.patch.lines.iter().all(|line| line.hunk.is_none()));
}

#[test]
fn save_preview_and_apply_keep_untracked_and_tracked_snapshots_separate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = repo(tmp.path());
    let file = root.join("same.txt");
    let notes = root.join("notes.txt");
    fs::write(&file, "local draft\n").unwrap();
    fs::write(&notes, "untracked notes\n").unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1130, 780, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(file.clone(), None).unwrap();
    assert!(app.cmd("gitStashDropEditor").is_err());

    let tracked = |app: &mut App| {
        open(app, "gitStash");
        submit(app, "gitStash", "草稿 one");
        review(app, "Stash Changes")
    };
    let cancelled = tracked(&mut app);
    app.cmd("choose").unwrap();
    let fresh = tracked(&mut app);
    assert_ne!(cancelled, fresh);
    app.act(Action::Review(cancelled, true)).unwrap();
    assert_eq!(review(&mut app, "Stash Changes"), fresh);
    assert!(ids(&root).is_empty());
    assert_eq!(fs::read_to_string(&file).unwrap(), "local draft\n");
    approve(&mut app, &root);
    let first = ids(&root);
    assert_eq!(first.len(), 1);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "untracked notes\n");

    open(&mut app, "gitStashIncludeUntracked");
    submit(&mut app, "gitStashIncludeUntracked", "");
    review(&mut app, "Stash Including Untracked");
    approve(&mut app, &root);
    assert!(!notes.exists());
    let both = ids(&root);
    assert_eq!(both.len(), 2);
    assert_eq!(both[1], first[0]);
    preview(&mut app, 0, &both[0], "untracked notes");
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    app.cmd("gitStashDropEditor").unwrap();
    review(&mut app, "Drop Stash");
    assert_eq!(ids(&root), both);
    approve(&mut app, &root);
    assert_eq!(ids(&root), first);
    assert!(app.scm.stash_preview.is_none());
    assert!(app.cmd("gitStashDropEditor").is_err());

    preview(&mut app, 0, &first[0], "local draft");
    assert!(
        app.scm
            .stash_preview
            .as_ref()
            .unwrap()
            .message
            .contains("草稿 one")
    );
    app.cmd("gitStashApplyEditor").unwrap();
    review(&mut app, "Apply Stash");
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");
    approve(&mut app, &root);
    assert!(!app.diff_open());
    assert_eq!(app.tabs.current().unwrap().text, "local draft\n");
    assert!(!app.tabs.current().unwrap().dirty());
    assert_eq!(fs::read_to_string(&file).unwrap(), "local draft\n");
    assert_eq!(ids(&root), first);
}

#[test]
fn staged_only_keeps_unstaged_work_and_latest_pop_removes_the_record() {
    let tmp = tempfile::tempdir().unwrap();
    let root = repo(tmp.path());
    let staged = root.join("added.txt");
    let other = root.join("same.txt");
    fs::write(&staged, "index only\n").unwrap();
    git(&root, &["add", "added.txt"]);
    fs::write(&other, "keep me\n").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    open(&mut app, "gitStashStaged");
    submit(&mut app, "gitStashStaged", "staged");
    review(&mut app, "Stash Staged Changes");
    approve(&mut app, &root);
    assert!(!staged.exists());
    assert_eq!(fs::read_to_string(&other).unwrap(), "keep me\n");
    assert_eq!(git(&root, &["stash", "show", "--name-only"]), "added.txt");
    assert_eq!(ids(&root).len(), 1);

    // A cancelled Apply must not change what the next Pop will restore.
    fs::write(other, "shared\n").unwrap();
    app.cmd("gitRefresh").unwrap();
    settle(&mut app);
    app.cmd("gitStashApplyLatest").unwrap();
    review(&mut app, "Apply Stash");
    app.cmd("choose").unwrap();
    settle(&mut app);
    assert!(!staged.exists());
    app.cmd("gitStashPopLatest").unwrap();
    review(&mut app, "Pop Stash");
    approve(&mut app, &root);
    assert_eq!(fs::read_to_string(staged).unwrap(), "index only\n");
    assert!(ids(&root).is_empty());
}

#[test]
fn conflicting_preview_pop_retains_its_stash_and_reloads_the_merge_markers() {
    let tmp = tempfile::tempdir().unwrap();
    let root = repo(tmp.path());
    let oid = external_save(&root, "stashed version\n");
    let file = root.join("same.txt");
    fs::write(&file, "committed version\n").unwrap();
    git(&root, &["commit", "-qam", "diverge"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(file.clone(), None).unwrap();
    preview(&mut app, 0, &oid, "stashed version");
    app.cmd("gitStashPopEditor").unwrap();
    let id = review(&mut app, "Pop Stash");
    assert_eq!(fs::read_to_string(&file).unwrap(), "committed version\n");
    app.act(Action::Review(id, true)).unwrap();
    settle(&mut app);
    let warning = app.ui.scm.error.get_untracked();
    assert!(warning.to_lowercase().contains("conflict"), "{warning}");
    assert!(app.scm.stash_preview.is_none());
    assert_eq!(ids(&root), [oid]);
    assert!(!git(&root, &["ls-files", "--unmerged", "same.txt"]).is_empty());
    let doc = app.tabs.current().unwrap();
    assert_eq!(
        doc.text,
        fs::read_to_string(&file).unwrap().replace("\r\n", "\n")
    );
    for part in [
        "<<<<<<<",
        "committed version",
        "=======",
        "stashed version",
        ">>>>>>>",
    ] {
        assert!(doc.text.contains(part), "{part} missing in {}", doc.text);
    }
}

#[test]
fn old_stash_positions_and_cross_repository_actions_cannot_delete_a_different_record() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = dunce::canonicalize(tmp.path()).unwrap();
    let a = repo(&workspace.join("a"));
    let b = repo(&workspace.join("b"));
    let first = external_save(&a, "a\n");
    let second = external_save(&b, "b\n");
    let win = WindowApp::new();
    let mut app = create(&win, &workspace);
    app.cmd("scm").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, a);
    open(&mut app, "gitStashDrop");
    let from_a = row(&app, 0);
    choose(&mut app, &b);
    open(&mut app, "gitStashDrop");
    assert!(app.act(from_a).is_err());
    app.act(row(&app, 0)).unwrap();
    let old = review(&mut app, "Drop Stash");
    assert!(app.ui.review.get_untracked().contains(&second[..8]));
    // A second Git client prepends a stash with exactly the same message.
    // The original reviewed record has moved to stash@{1}.
    let latest = external_save(&b, "another b\n");
    app.act(Action::Review(old, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    let expected = [latest, second];
    assert_eq!(ids(&b), expected);
    open(&mut app, "gitStashApply");
    let before_filter = row(&app, 0);
    app.act(Action::Filter(expected[1].clone())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    assert!(app.act(before_filter).is_err());
    app.act(row(&app, 1)).unwrap();
    review(&mut app, "Apply Stash");
    assert!(app.ui.review.get_untracked().contains("stash@{1}"));
    app.cmd("choose").unwrap();
    settle(&mut app);
    assert_eq!(fs::read_to_string(b.join("same.txt")).unwrap(), "shared\n");
    assert_eq!(ids(&b), expected);

    app.cmd("gitStashDropAll").unwrap();
    review(&mut app, "Drop All Stashes");
    for oid in &expected {
        assert!(app.ui.review.get_untracked().contains(&oid[..8]));
    }
    approve(&mut app, &b);
    assert!(ids(&b).is_empty());
    assert_eq!(ids(&a), [first]);
    open(&mut app, "gitStashView");
    assert!(app.ui.choices.get_untracked()[0].action == Action::GitRefNotice);
}

#[test]
fn pop_rechecks_an_editor_that_was_clean_when_the_review_opened() {
    let tmp = tempfile::tempdir().unwrap();
    let root = repo(tmp.path());
    let oid = external_save(&root, "saved work\n");
    let file = root.join("same.txt");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(file.clone(), None).unwrap();
    open(&mut app, "gitStashPop");
    app.act(row(&app, 0)).unwrap();
    let id = review(&mut app, "Pop Stash");
    let (doc, editor) = app.active().unwrap();
    editor.insert(doc, "unsaved work");
    let reason = app.act(Action::Review(id, true)).unwrap_err();
    assert!(reason.contains("Save or close same.txt"), "{reason}");
    assert!(app.tabs.current().unwrap().text.contains("unsaved work"));
    assert_eq!(fs::read_to_string(file).unwrap(), "shared\n");
    assert_eq!(ids(&root), [oid]);
}
