//! Workbench integration of Git merge and cherry-pick, including resolving
//! a real conflict through the merge editor before saving and staging.
use super::ref_edit_tests::source;
use super::remote_sync_tests::{open, tip};
use super::repository_tests::{approve, choose, git, init, settle};
use super::*;
use git::integration::Kind;
use std::{
    fs,
    time::{Duration, Instant},
};

// Both branches advance. A clean cherry-pick must therefore create a new
// commit on main, while a completed merge must retain both parents.
pub(super) fn fork(dir: &Path, conflict: bool) -> (PathBuf, String, String) {
    let root = init(dir, "base");
    git(&root, &["config", "user.name", "Devet"]);
    git(&root, &["config", "user.email", "test@example.invalid"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["checkout", "-qb", "topic"]);
    fs::write(root.join("same.txt"), "incoming version\n").unwrap();
    git(&root, &["commit", "-qam", "topic update"]);
    let topic = tip(&root, "HEAD");
    git(&root, &["checkout", "-q", "main"]);
    if conflict {
        fs::write(root.join("same.txt"), "current version\n").unwrap();
    } else {
        fs::write(root.join("main.txt"), "main only\n").unwrap();
        git(&root, &["add", "main.txt"]);
    }
    git(&root, &["commit", "-qam", "main update"]);
    let main = tip(&root, "HEAD");
    (root, main, topic)
}

pub(super) fn review(app: &mut App, title: &str) -> u64 {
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

pub(super) fn start(app: &mut App, kind: Kind) -> u64 {
    let (cmd, title) = match kind {
        Kind::Merge => ("gitMerge", "Merge Branch"),
        Kind::CherryPick => ("gitCherryPick", "Cherry-pick Commit"),
        Kind::Rebase => ("gitRebase", "Rebase Branch"),
    };
    open(app, cmd);
    app.act(source(app, "topic", "refs/heads/topic")).unwrap();
    review(app, title)
}

#[test]
fn history_pick_creates_one_commit_preserves_local_work_and_refreshes_the_editor() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, main, topic) = fork(tmp.path(), false);
    let win = WindowApp::new();
    win.renderer().set_viewport(1130, 780, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.open(root.join("same.txt"), None).unwrap();
    app.cmd("gitHistoryAll").unwrap();
    settle(&mut app);
    let graph = app.scm.history.as_ref().unwrap();
    let index = graph.commits.iter().position(|c| c.oid == topic).unwrap();
    let entry = Git::HistoryEntry(graph.view_id, index);
    app.act(Action::HistoryMenu(entry.clone(), HistoryCommand::Merge))
        .unwrap();
    let cancelled = review(&mut app, "Merge Branch");
    app.cmd("choose").unwrap();
    settle(&mut app);
    assert_eq!(tip(&root, "HEAD"), main);

    let pick = Action::HistoryMenu(entry, HistoryCommand::CherryPick);
    app.act(pick.clone()).unwrap();
    let id = review(&mut app, "Cherry-pick Commit");
    assert!(app.ui.review.get_untracked().contains(&topic[..8]));
    app.act(Action::Review(cancelled, true)).unwrap();
    assert_eq!(review(&mut app, "Cherry-pick Commit"), id);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");
    approve(&mut app, &root);
    let next = tip(&root, "HEAD");
    assert_ne!(next, topic);
    assert_eq!(git(&root, &["log", "-1", "--format=%P"]), main);
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "topic update");
    assert_eq!(
        fs::read_to_string(root.join("main.txt")).unwrap(),
        "main only\n"
    );
    assert_eq!(app.tabs.current().unwrap().text, "incoming version\n");
    assert!(!app.tabs.current().unwrap().dirty());
    assert_eq!(app.repository().unwrap().operation, None);
    assert_eq!(app.scm.history.as_ref().unwrap().head, next);
    assert!(app.act(pick).is_err());
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
}

fn wait_merge(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        if done(app) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "{}",
            app.ui.status.get_untracked()
        );
        std::thread::sleep(Duration::from_millis(8));
    }
}

pub(super) fn resolve_incoming(app: &mut App, current: &str, incoming: &str) {
    let change = app
        .repository()
        .unwrap()
        .changes
        .iter()
        .find(|c| c.kind == 'U')
        .unwrap()
        .clone();
    app.cmd("gitResolveConflict").unwrap();
    let loading = app.ui.merge.epoch.get_untracked();
    wait_merge(app, |a| a.ui.merge.epoch.get_untracked() != loading);
    assert!(app.merge_open(), "{}", app.ui.scm.error.get_untracked());
    for (cmd, text) in [
        ("mergeOpenCurrent", current),
        ("mergeOpenIncoming", incoming),
    ] {
        app.cmd(cmd).unwrap();
        app.snapshot_navigate("selectAll", true, false);
        assert_eq!(app.merge_selected(), Some(text));
    }
    app.cmd("mergeReturn").unwrap();
    app.cmd("mergeIncoming").unwrap();
    assert!(app.ui.merge.ready.get_untracked());
    app.cmd("mergeApply").unwrap();
    wait_merge(app, |a| !a.ui.merge.checking.get_untracked());
    assert!(!app.merge_open(), "{}", app.ui.status.get_untracked());
    assert_eq!(app.tabs.current().unwrap().text, incoming);
    assert!(app.tabs.current().unwrap().dirty());
    assert!(app.act(Action::Scm(Git::Toggle(change.clone()))).is_err());
    app.cmd("save").unwrap();
    settle(app);
    app.act(Action::Scm(Git::Toggle(change))).unwrap();
    settle(app);
    assert_eq!(app.repository().unwrap().staged().count(), 1);
}

fn conflict_workflow(kind: Kind) {
    let tmp = tempfile::tempdir().unwrap();
    let (root, main, topic) = fork(tmp.path(), true);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(root.join("same.txt"), None).unwrap();
    let (abort, abort_title, resume, resume_title) = match kind {
        Kind::CherryPick => (
            "gitCherryPickAbort",
            "Abort Cherry-pick",
            "gitCherryPickContinue",
            "Continue Cherry-pick",
        ),
        Kind::Merge => (
            "gitMergeAbort",
            "Abort Merge",
            "gitMergeContinue",
            "Continue Merge",
        ),
        Kind::Rebase => unreachable!("Rebase has its own multi-step workflow"),
    };
    let conflict = |app: &mut App| {
        let id = start(app, kind);
        app.act(Action::Review(id, true)).unwrap();
        settle(app);
        let error = app.ui.scm.error.get_untracked();
        assert!(error.to_lowercase().contains("conflict"), "{error}");
        assert_eq!(app.repository().unwrap().operation, Some(kind));
        assert_eq!(app.ui.scm.operation.get_untracked(), Some(kind));
        assert_eq!(app.ui.scm.conflicts.get_untracked(), 1);
        assert!(!app.ui.scm.can_commit.get_untracked());
        assert_eq!(tip(&root, "HEAD"), main);
        assert!(app.tabs.current().unwrap().text.contains("<<<<<<<"));
        assert!(!git(&root, &["ls-files", "-u"]).is_empty());
    };
    conflict(&mut app);
    assert!(app.cmd("gitMerge").is_err());
    assert!(app.cmd("gitCherryPick").is_err());
    app.cmd("gitAbortOperation").unwrap();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    settle(&mut app);
    assert!(app.review.is_none());
    assert_eq!(app.repository().unwrap().operation, Some(kind));
    app.cmd(resume).unwrap();
    settle(&mut app);
    assert!(app.review.is_none());
    assert_eq!(app.repository().unwrap().operation, Some(kind));
    app.cmd(abort).unwrap();
    review(&mut app, abort_title);
    approve(&mut app, &root);
    assert_eq!(app.repository().unwrap().operation, None);
    assert_eq!(tip(&root, "HEAD"), main);
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
    assert_eq!(app.tabs.current().unwrap().text, "current version\n");

    conflict(&mut app);
    resolve_incoming(&mut app, "current version\n", "incoming version\n");
    assert_eq!(app.repository().unwrap().operation, Some(kind));
    assert_eq!(app.ui.scm.conflicts.get_untracked(), 0);
    assert!(app.cmd("gitCommit").is_err());
    app.cmd("gitContinueOperation").unwrap();
    review(&mut app, resume_title);
    approve(&mut app, &root);
    assert_eq!(app.repository().unwrap().operation, None);
    let parents = match kind {
        Kind::Merge => format!("{main} {topic}"),
        Kind::CherryPick => main,
        Kind::Rebase => unreachable!(),
    };
    assert_eq!(git(&root, &["log", "-1", "--format=%P"]), parents);
    assert_eq!(git(&root, &["show", "HEAD:same.txt"]), "incoming version");
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
}

#[test]
fn cherry_pick_conflict_aborts_and_can_be_retried_and_continued() {
    conflict_workflow(Kind::CherryPick);
}

#[test]
fn merge_conflict_aborts_and_resolution_creates_a_two_parent_commit() {
    conflict_workflow(Kind::Merge);
}

#[test]
fn integration_rechecks_repository_source_and_unsaved_edits_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = dunce::canonicalize(tmp.path()).unwrap();
    let (a, first, _) = fork(&workspace.join("a"), false);
    let (b, second, reviewed_topic) = fork(&workspace.join("b"), false);
    let win = WindowApp::new();
    let mut app = create(&win, &workspace);
    app.cmd("scm").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, a);
    open(&mut app, "gitMerge");
    let stale = source(&app, "topic", "refs/heads/topic");
    choose(&mut app, &b);
    open(&mut app, "gitMerge");
    assert!(app.act(stale).is_err());
    app.act(source(&app, "topic", "refs/heads/topic")).unwrap();
    let moved = review(&mut app, "Merge Branch");
    assert!(app.ui.review.get_untracked().contains(b.to_str().unwrap()));
    git(
        &b,
        &["update-ref", "refs/heads/topic", &second, &reviewed_topic],
    );
    app.act(Action::Review(moved, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert_eq!(tip(&b, "HEAD"), second);
    assert!(git(&b, &["status", "--porcelain"]).is_empty());

    choose(&mut app, &a);
    app.open(a.join("same.txt"), None).unwrap();
    let id = start(&mut app, Kind::CherryPick);
    let (doc, editor) = app.active().unwrap();
    editor.insert(doc, "unsaved edit");
    let err = app.act(Action::Review(id, true)).unwrap_err();
    assert!(err.contains("Save or close same.txt"), "{err}");
    assert!(app.tabs.current().unwrap().text.contains("unsaved edit"));
    assert_eq!(tip(&a, "HEAD"), first);
    assert_eq!(fs::read_to_string(a.join("same.txt")).unwrap(), "shared\n");
    assert!(git(&a, &["status", "--porcelain"]).is_empty());
}
