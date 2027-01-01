//! Exercise the picker, tree and graph against real, temporary repositories.
use super::repository_tests::{approve, choose, git, init, settle};
use super::*;
use std::fs;

fn rev(root: &Path, reference: &str) -> String {
    git(root, &["rev-parse", "--verify", reference])
}

fn open_picker(app: &mut App, cmd: &str) {
    app.cmd(cmd).unwrap();
    settle(app);
    assert_eq!(
        app.ui.palette.get_untracked(),
        cmd,
        "{}",
        app.ui.scm.error.get_untracked()
    );
}

pub(super) fn source(app: &App, label: &str, full: &str) -> Action {
    let rows = app.ui.choices.get_untracked();
    rows.iter()
        .find(|row| {
            row.label == label
                && row.detail.contains(full)
                && matches!(&row.action, Action::GitRefEdit(..))
        })
        .unwrap_or_else(|| {
            panic!(
                "missing {label} ({full}) in {:?}",
                rows.iter()
                    .map(|row| (&row.label, &row.detail))
                    .collect::<Vec<_>>()
            )
        })
        .action
        .clone()
}

pub(super) fn submit(app: &mut App, mode: &str, value: &str) {
    assert_eq!(app.ui.palette.get_untracked(), mode);
    if !value.is_empty() {
        app.act(Action::Filter(value.to_owned())).unwrap();
    }
    app.act(Action::Cmd("choose".into())).unwrap();
    settle(app);
}

fn review(app: &App, expected: &str) {
    assert_eq!(
        app.ui.palette.get_untracked(),
        "review",
        "{}",
        app.ui.scm.error.get_untracked()
    );
    let body = app.ui.review.get_untracked();
    assert!(body.contains(expected), "missing {expected} in {body}");
    let rows = app.ui.choices.get_untracked();
    assert!(rows[0].active && rows[0].action == Action::Review(app.review_id, false));
}

#[test]
fn branch_from_same_named_tag_switches_and_reloads_open_file_then_deletes_only_the_tag() {
    let temp = tempfile::tempdir().unwrap();
    let root = init(temp.path(), "base");
    let base = rev(&root, "HEAD");
    git(&root, &["tag", "release"]);
    fs::write(root.join("same.txt"), "second\n").unwrap();
    git(&root, &["commit", "-qam", "tip"]);
    git(&root, &["branch", "release"]);
    let tip = rev(&root, "HEAD");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(root.join("same.txt"), None).unwrap();
    assert_eq!(app.tabs.current().unwrap().text, "second\n");
    open_picker(&mut app, "gitBranchFrom");
    let branch = source(&app, "release", "refs/heads/release");
    let tag = source(&app, "release", "refs/tags/release");
    assert!(branch != tag);
    app.act(tag).unwrap();
    submit(&mut app, "gitBranchFromName", "topic/from-tag");
    review(&app, "refs/tags/release");
    assert_eq!(rev(&root, "HEAD"), tip);
    approve(&mut app, &root);
    assert_eq!(app.repository().unwrap().branch, "topic/from-tag");
    assert_eq!(rev(&root, "HEAD"), base);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");

    open_picker(&mut app, "gitDeleteTag");
    app.act(source(&app, "release", "refs/tags/release"))
        .unwrap();
    settle(&mut app);
    review(&app, "refs/tags/release");
    let cancelled = app.review_id;
    app.cmd("choose").unwrap();
    settle(&mut app);
    assert!(app.review.is_none());
    assert_eq!(rev(&root, "refs/tags/release"), base);
    open_picker(&mut app, "gitDeleteTag");
    app.act(source(&app, "release", "refs/tags/release"))
        .unwrap();
    settle(&mut app);
    assert_ne!(app.review_id, cancelled);
    app.act(Action::Review(cancelled, true)).unwrap();
    review(&app, "refs/tags/release");
    approve(&mut app, &root);
    assert!(git(&root, &["tag", "--list", "release"]).is_empty());
    assert_eq!(rev(&root, "refs/heads/release"), tip);
    assert_eq!(rev(&root, "HEAD"), base);
}

#[test]
fn graph_commit_creates_annotated_tag_and_picker_head_creates_lightweight_tag() {
    let temp = tempfile::tempdir().unwrap();
    let root = init(temp.path(), "first");
    git(&root, &["config", "user.name", "Devet"]);
    git(&root, &["config", "user.email", "devet@example.invalid"]);
    let base = rev(&root, "HEAD");
    git(&root, &["commit", "--allow-empty", "-qm", "second"]);
    let tip = rev(&root, "HEAD");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    let graph = app.scm.history.as_ref().unwrap();
    let index = graph
        .commits
        .iter()
        .position(|commit| commit.oid == base)
        .unwrap();
    let entry = Git::HistoryEntry(graph.view_id, index);
    app.act(Action::HistoryMenu(
        entry.clone(),
        HistoryCommand::CreateTag,
    ))
    .unwrap();
    submit(&mut app, "gitCreateTagName", "archive/v1");
    submit(&mut app, "gitTagMessage", "First build · 版本一");
    review(&app, "archive/v1");
    approve(&mut app, &root);
    assert_eq!(
        git(&root, &["cat-file", "-t", "refs/tags/archive/v1"]),
        "tag"
    );
    assert_eq!(rev(&root, "refs/tags/archive/v1^{commit}"), base);
    assert_eq!(
        git(
            &root,
            &[
                "for-each-ref",
                "--format=%(contents:subject)",
                "refs/tags/archive/v1"
            ]
        ),
        "First build · 版本一"
    );
    assert!(
        app.act(Action::HistoryMenu(entry, HistoryCommand::BranchFrom))
            .is_err()
    );

    open_picker(&mut app, "gitCreateTag");
    app.act(source(&app, "HEAD", "")).unwrap();
    submit(&mut app, "gitCreateTagName", "snapshot");
    submit(&mut app, "gitTagMessage", "");
    review(&app, "snapshot");
    approve(&mut app, &root);
    assert_eq!(rev(&root, "refs/tags/snapshot"), tip);
    assert_eq!(
        git(&root, &["cat-file", "-t", "refs/tags/snapshot"]),
        "commit"
    );
    assert_eq!(rev(&root, "HEAD"), tip);
}

#[test]
fn tree_rename_preserves_upstream_and_picker_rejects_branch_in_another_worktree() {
    let temp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(temp.path()).unwrap();
    let root = init(&dir.join("work"), "base");
    git(&dir, &["init", "--bare", "-q", "-b", "main", "remote.git"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            dir.join("remote.git").to_str().unwrap(),
        ],
    );
    git(&root, &["push", "-qu", "origin", "main"]);
    let other = dir.join("linked");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "busy",
            other.to_str().unwrap(),
        ],
    );
    let tip = rev(&root, "HEAD");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitRefs").unwrap();
    settle(&mut app);
    let rename = Action::Artifact(
        app.ui.scm.artifacts.epoch.get_untracked(),
        "refs/heads/main".to_owned(),
        "gitRenameBranch",
    );
    app.act(rename.clone()).unwrap();
    submit(&mut app, "gitRenameBranchName", "topic/renamed");
    review(&app, "topic/renamed");
    approve(&mut app, &root);
    assert_eq!(app.repository().unwrap().branch, "topic/renamed");
    assert_eq!(app.repository().unwrap().upstream, "origin/main");
    assert_eq!(rev(&root, "refs/heads/topic/renamed"), tip);
    assert_eq!(rev(&root, "refs/remotes/origin/main"), tip);
    assert!(git(&root, &["branch", "--list", "main"]).is_empty());
    let tree = &app.scm.refs.trees[&root];
    assert!(tree.artifact("refs/heads/main").is_none());
    assert!(tree.artifact("refs/heads/topic/renamed").is_some());
    assert!(app.act(rename).is_err());
    app.cmd("gitRefsClose").unwrap();
    settle(&mut app);
    open_picker(&mut app, "gitRenameBranch");
    app.act(source(&app, "busy", "refs/heads/busy")).unwrap();
    submit(&mut app, "gitRenameBranchName", "not-allowed");
    assert!(app.review.is_none());
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert_eq!(git(&other, &["branch", "--show-current"]), "busy");
    assert!(git(&root, &["branch", "--list", "not-allowed"]).is_empty());
}

#[test]
fn stale_source_from_another_repository_and_moved_tag_cannot_be_applied() {
    let temp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(temp.path()).unwrap();
    let a = init(&dir.join("a"), "first");
    let b = init(&dir.join("b"), "second");
    for repo in [&a, &b] {
        git(repo, &["tag", "stable"]);
    }
    git(&b, &["commit", "--allow-empty", "-qm", "new tip"]);
    let win = WindowApp::new();
    let mut app = create(&win, &dir);
    app.cmd("scm").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, a);
    open_picker(&mut app, "gitDeleteTag");
    let stale = source(&app, "stable", "refs/tags/stable");
    choose(&mut app, &b);
    open_picker(&mut app, "gitDeleteTag");
    assert!(app.act(stale).is_err());
    app.act(source(&app, "stable", "refs/tags/stable")).unwrap();
    settle(&mut app);
    review(&app, "refs/tags/stable");
    git(&b, &["update-ref", "refs/tags/stable", "HEAD"]);
    app.act(Action::Review(app.review_id, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert_eq!(rev(&b, "refs/tags/stable"), rev(&b, "HEAD"));
    assert_eq!(rev(&a, "refs/tags/stable"), rev(&a, "HEAD"));
}

#[test]
fn branch_source_moved_while_entering_name_never_reaches_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let root = init(temp.path(), "base");
    git(&root, &["branch", "topic"]);
    git(&root, &["commit", "--allow-empty", "-qm", "tip"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    open_picker(&mut app, "gitBranchFrom");
    app.act(source(&app, "topic", "refs/heads/topic")).unwrap();
    git(&root, &["update-ref", "refs/heads/topic", "HEAD"]);
    submit(&mut app, "gitBranchFromName", "snapshot");
    assert!(app.review.is_none());
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert!(git(&root, &["branch", "--list", "snapshot"]).is_empty());
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
}
