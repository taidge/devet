//! Rebase changes the worktree and may replay several commits while HEAD
//! is detached. Verify branch identity with Git as well as the workbench.
use super::integration_tests::{fork, resolve_incoming, review, start};
use super::ref_edit_tests::source;
use super::remote_sync_tests::{open, tip};
use super::repository_tests::{approve, git, init, settle};
use super::*;
use git::integration::Kind;
use std::fs;

fn finished(app: &App, root: &Path, head: &str) {
    let status = app.repository().unwrap();
    assert_eq!(status.root, root);
    assert_eq!(status.operation, None);
    assert!(status.rebase.is_none());
    assert!(app.ui.scm.rebase.get_untracked().is_none());
    assert_eq!(status.branch, "main");
    assert_eq!(status.head, head);
    assert_eq!(git(root, &["branch", "--show-current"]), "main");
    assert_eq!(tip(root, "refs/heads/main"), head);
    assert!(git(root, &["status", "--porcelain"]).is_empty());
}

fn fast_forward_repo(root: &Path, text: &str) -> (PathBuf, String, String) {
    let root = init(root, "base");
    let original = tip(&root, "HEAD");
    git(&root, &["config", "user.name", "Devet"]);
    git(&root, &["config", "user.email", "test@example.invalid"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["checkout", "-qb", "topic"]);
    fs::write(root.join("same.txt"), text).unwrap();
    git(&root, &["commit", "-qam", "upstream"]);
    let topic = tip(&root, "HEAD");
    git(&root, &["checkout", "-q", "main"]);
    (root, original, topic)
}

#[test]
fn overview_rebases_only_the_clicked_worktree_and_fast_forwards_without_a_new_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let work = dunce::canonicalize(tmp.path()).unwrap();
    let (a, a_main, a_topic) = fast_forward_repo(&work.join("a"), "topic A\n");
    let (b, b_main, b_topic) = fast_forward_repo(&work.join("b"), "topic B\n");
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 780, 1.).unwrap();
    let mut app = create(&win, &work);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("scm").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, a);
    open(&mut app, "gitRebase");
    let stale = source(&app, "topic", "refs/heads/topic");
    app.act(stale.clone()).unwrap();
    let changed = review(&mut app, "Rebase Branch");
    git(&a, &["update-ref", "refs/heads/topic", &a_main, &a_topic]);
    app.act(Action::Review(changed, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    finished(&app, &a, &a_main);

    app.open(b.join("same.txt"), None).unwrap();
    app.cmd("gitOverviewAll").unwrap();
    settle(&mut app);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let overview = app.ui.scm.overview;
    let index = overview
        .rows
        .get_untracked()
        .iter()
        .position(|row| {
            row.root == b
                && matches!(
                    &row.entry,
                    git::overview::Entry::Repository { visible: true, .. }
                )
        })
        .unwrap();
    assert_eq!(app.repository().unwrap().root, a);
    app.act(Action::Overview(
        overview.epoch.get_untracked(),
        index,
        "rebase",
    ))
    .unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, b);
    assert_eq!(app.ui.palette.get_untracked(), "gitRebase");
    assert!(app.act(stale).is_err());
    app.act(source(&app, "topic", "refs/heads/topic")).unwrap();
    review(&mut app, "Rebase Branch");
    let body = app.ui.review.get_untracked();
    assert!(
        body.contains(b.to_str().unwrap()) && body.contains(&b_topic[..8]),
        "{body}"
    );
    assert!(body.to_lowercase().contains("fast-forward"), "{body}");
    assert_eq!(tip(&b, "HEAD"), b_main);
    approve(&mut app, &b);
    finished(&app, &b, &b_topic);
    assert_eq!(app.tabs.current().unwrap().text, "topic B\n");
    assert_eq!(tip(&a, "HEAD"), a_main);
    assert_eq!(fs::read_to_string(a.join("same.txt")).unwrap(), "shared\n");
}

#[test]
fn history_rebase_preserves_commit_order_and_rejects_a_cancelled_review() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, first, topic) = fork(tmp.path(), false);
    fs::write(root.join("main.txt"), "main only\nfollow-up\n").unwrap();
    git(&root, &["commit", "-qam", "second local commit"]);
    let original = tip(&root, "HEAD");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(root.join("same.txt"), None).unwrap();
    app.cmd("gitHistoryAll").unwrap();
    settle(&mut app);
    let graph = app.scm.history.as_ref().unwrap();
    let index = graph.commits.iter().position(|c| c.oid == topic).unwrap();
    let action = Action::HistoryMenu(
        Git::HistoryEntry(graph.view_id, index),
        HistoryCommand::Rebase,
    );
    app.act(action.clone()).unwrap();
    let cancelled = review(&mut app, "Rebase Branch");
    let body = app.ui.review.get_untracked();
    assert!(
        body.find("main update").unwrap() < body.find("second local commit").unwrap(),
        "{body}"
    );
    app.cmd("choose").unwrap();
    settle(&mut app);
    finished(&app, &root, &original);
    app.act(action.clone()).unwrap();
    let fresh = review(&mut app, "Rebase Branch");
    assert_ne!(fresh, cancelled);
    app.act(Action::Review(cancelled, true)).unwrap();
    assert_eq!(review(&mut app, "Rebase Branch"), fresh);
    assert_eq!(tip(&root, "HEAD"), original);
    approve(&mut app, &root);
    let rewritten = tip(&root, "HEAD");
    finished(&app, &root, &rewritten);
    assert_ne!(rewritten, original);
    assert_ne!(tip(&root, "HEAD^"), first);
    assert_eq!(tip(&root, "HEAD~2"), topic);
    assert_eq!(tip(&root, "refs/heads/topic"), topic);
    assert_eq!(
        git(&root, &["log", "--reverse", "--format=%s", "topic..main"])
            .lines()
            .collect::<Vec<_>>(),
        ["main update", "second local commit"]
    );
    assert_eq!(git(&root, &["show", "HEAD^:main.txt"]), "main only");
    assert_eq!(
        fs::read_to_string(root.join("main.txt")).unwrap(),
        "main only\nfollow-up\n"
    );
    assert_eq!(app.tabs.current().unwrap().text, "incoming version\n");
    assert_eq!(app.scm.history.as_ref().unwrap().head, rewritten);
    assert!(app.act(action).is_err());
}

fn stopped(app: &App, original: &str, onto: &str, current: &str, step: usize) {
    let error = app.ui.scm.error.get_untracked();
    assert!(error.to_lowercase().contains("conflict"), "{error}");
    let status = app.repository().unwrap();
    assert_eq!(status.operation, Some(Kind::Rebase));
    let progress = status.rebase.as_ref().unwrap();
    assert_eq!(progress.branch, "main");
    assert_eq!(progress.original, original);
    assert_eq!(progress.onto, onto);
    assert_eq!(progress.current, current);
    assert_eq!((progress.step, progress.total), (step, 2));
    assert_eq!(app.ui.scm.operation.get_untracked(), Some(Kind::Rebase));
    assert_eq!(app.ui.scm.rebase.get_untracked().as_ref(), Some(progress));
    assert_eq!(app.ui.scm.conflicts.get_untracked(), 1);
    assert!(!app.ui.scm.can_commit.get_untracked());
    assert_eq!(tip(&status.root, "refs/heads/main"), original);
    assert!(app.tabs.current().unwrap().text.contains("<<<<<<<"));
}

#[test]
fn abort_restores_original_branch_then_skip_advances_to_the_next_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, first, topic) = fork(tmp.path(), true);
    // Both commits modify the same line. Skipping the first leaves topic's
    // version in place and the second replay must resolve its own conflict.
    fs::write(root.join("same.txt"), "second local version\n").unwrap();
    git(&root, &["commit", "-qam", "second change"]);
    let original = tip(&root, "HEAD");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(root.join("same.txt"), None).unwrap();
    let begin = |app: &mut App| {
        let id = start(app, Kind::Rebase);
        app.act(Action::Review(id, true)).unwrap();
        settle(app);
        stopped(app, &original, &topic, &first, 1);
    };
    begin(&mut app);
    assert!(app.cmd("gitRebase").is_err());
    app.cmd("gitRebaseAbort").unwrap();
    review(&mut app, "Abort Rebase");
    approve(&mut app, &root);
    finished(&app, &root, &original);
    assert_eq!(app.tabs.current().unwrap().text, "second local version\n");

    begin(&mut app);
    app.cmd("gitRebaseSkip").unwrap();
    let skip = review(&mut app, "Skip Commit");
    app.act(Action::Review(skip, true)).unwrap();
    settle(&mut app);
    stopped(&app, &original, &topic, &original, 2);
    // Rebase reverses the roles of the two fixture branches. Current is
    // the destination (topic), Incoming is the local commit being replayed.
    resolve_incoming(&mut app, "incoming version\n", "second local version\n");
    assert_eq!(app.ui.scm.conflicts.get_untracked(), 0);
    assert_eq!(app.repository().unwrap().operation, Some(Kind::Rebase));
    app.cmd("gitRebaseContinue").unwrap();
    review(&mut app, "Continue Rebase");
    approve(&mut app, &root);
    finished(&app, &root, &tip(&root, "HEAD"));
    assert_eq!(tip(&root, "HEAD^"), topic);
    assert_eq!(
        git(&root, &["log", "--format=%s", "topic..main"]),
        "second change"
    );
    assert_eq!(
        git(&root, &["show", "HEAD:same.txt"]),
        "second local version"
    );
}
