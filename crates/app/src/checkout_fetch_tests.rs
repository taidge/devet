//! Reference selection, review and editor refresh against local, temporary
//! worktrees. The only remote and the publishing peer are in the same tempdir.
use super::ref_edit_tests::{source, submit};
use super::remote_sync_tests::{bare, connect, open, pick, tip};
use super::repository_tests::{approve, git, init, settle};
use super::*;
use git::fetch::ResultKind;
use std::fs;

fn reviewed(app: &App, title: &str) -> u64 {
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

fn fetch_review(app: &mut App, name: &str) -> u64 {
    open(app, "gitFetchRef");
    pick(app, "origin");
    assert_eq!(app.ui.palette.get_untracked(), "gitFetchBranch");
    pick(app, name);
    let id = reviewed(app, "Fetch Branch");
    let body = app.ui.review.get_untracked();
    assert!(body.contains("origin") && body.contains(name), "{body}");
    id
}

fn fetch_result(app: &mut App, kind: ResultKind) {
    settle(app);
    assert_eq!(app.ui.palette.get_untracked(), "gitFetchResults");
    let entries = &app.scm.fetch_entries;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].kind, kind, "{entries:?}");
    if kind == ResultKind::Fetched {
        assert_eq!(entries[0].remote, "origin");
    }
    app.act(Action::Cmd("dismiss".into())).unwrap();
}

#[test]
fn fetch_existing_or_typed_branch_only_updates_the_reviewed_tracking_ref() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(tmp.path()).unwrap();
    let repo = init(&dir.join("repo"), "base");
    let base = tip(&repo, "HEAD");
    let remote = bare(&dir, "remote.git");
    connect(&repo, "origin", &remote);
    git(&repo, &["push", "-qu", "origin", "main"]);
    git(&repo, &["push", "-q", "origin", "HEAD:refs/heads/release"]);
    git(&dir, &["clone", "-q", "remote.git", "peer"]);
    let peer = dir.join("peer");
    fs::write(peer.join("same.txt"), "from peer\n").unwrap();
    git(&peer, &["commit", "-qam", "advance remote"]);
    git(
        &peer,
        &[
            "push",
            "-q",
            "origin",
            "main",
            "HEAD:refs/heads/release",
            "HEAD:refs/heads/topic/new",
        ],
    );
    let next = tip(&peer, "HEAD");
    let release = "refs/remotes/origin/release";
    let topic = "refs/remotes/origin/topic/new";
    let win = WindowApp::new();
    win.renderer().set_viewport(1130, 780, 1.).unwrap();
    let mut app = create(&win, &repo);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitRefs").unwrap();
    settle(&mut app);
    app.open(repo.join("same.txt"), None).unwrap();
    assert_eq!(
        app.scm.refs.trees[&repo]
            .artifact(release)
            .unwrap()
            .reference
            .oid,
        base
    );
    let id = fetch_review(&mut app, "release");
    assert_eq!(tip(&repo, release), base);
    app.act(Action::Review(id, true)).unwrap();
    fetch_result(&mut app, ResultKind::Fetched);
    assert_eq!(tip(&repo, release), next);
    assert_eq!(
        app.scm.refs.trees[&repo]
            .artifact(release)
            .unwrap()
            .reference
            .oid,
        next
    );
    assert_eq!(tip(&repo, "refs/remotes/origin/main"), base);
    assert!(git(&repo, &["for-each-ref", "--format=%(refname)", topic]).is_empty());

    // The new name is typed, not yet in the picker. A local ref appearing
    // after that review invalidates the proposal even on a fast-forward.
    let stale = fetch_review(&mut app, "topic/new");
    git(&repo, &["update-ref", topic, &base]);
    app.act(Action::Review(stale, true)).unwrap();
    fetch_result(&mut app, ResultKind::Failed);
    assert_eq!(tip(&repo, topic), base);
    git(&repo, &["update-ref", "-d", topic, &base]);
    let fresh = fetch_review(&mut app, "topic/new");
    app.act(Action::Review(fresh, true)).unwrap();
    fetch_result(&mut app, ResultKind::Fetched);
    assert_eq!(tip(&repo, topic), next);
    assert_eq!(tip(&repo, "refs/remotes/origin/main"), base);
    assert_eq!(tip(&repo, "HEAD"), base);
    assert_eq!(app.repository().unwrap().upstream, "origin/main");
    assert_eq!(app.repository().unwrap().behind, 0);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
}

fn two_revisions(dir: &Path) -> (PathBuf, String, String) {
    let repo = init(dir, "base");
    let base = tip(&repo, "HEAD");
    fs::write(repo.join("same.txt"), "main tip\n").unwrap();
    git(&repo, &["commit", "-qam", "newer"]);
    let current = tip(&repo, "HEAD");
    (repo, base, current)
}

fn checkout(app: &mut App, reference: &str) {
    open(app, "gitCheckoutDetached");
    app.act(source(app, "snapshot", reference)).unwrap();
    settle(app);
}

#[test]
fn detached_checkout_revalidates_its_source_reloads_the_buffer_and_returns_to_main() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, base, current) = two_revisions(tmp.path());
    git(&repo, &["branch", "snapshot", &base]);
    git(&repo, &["tag", "--no-sign", "snapshot", &base]);
    let win = WindowApp::new();
    let mut app = create(&win, &repo);
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(repo.join("same.txt"), None).unwrap();
    assert!(app.cmd("gitReturnBranch").is_err());

    checkout(&mut app, "refs/heads/snapshot");
    let stale = reviewed(&app, "Checkout Detached");
    git(
        &repo,
        &["update-ref", "refs/heads/snapshot", &current, &base],
    );
    app.act(Action::Review(stale, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    assert_eq!(app.tabs.current().unwrap().text, "main tip\n");

    checkout(&mut app, "refs/tags/snapshot");
    reviewed(&app, "Checkout Detached");
    assert!(app.ui.review.get_untracked().contains("refs/tags/snapshot"));
    assert_eq!(tip(&repo, "HEAD"), current);
    approve(&mut app, &repo);
    assert!(git(&repo, &["branch", "--show-current"]).is_empty());
    assert_eq!(tip(&repo, "HEAD"), base);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");
    assert_eq!(app.ui.scm.summary.get_untracked(), "Detached  ·  Clean");
    app.cmd("gitReturnBranch").unwrap();
    settle(&mut app);
    reviewed(&app, "Switch Branch");
    assert!(app.ui.review.get_untracked().contains("Detached HEAD:"));
    assert!(app.ui.review.get_untracked().contains("main"));
    approve(&mut app, &repo);
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    assert_eq!(tip(&repo, "HEAD"), current);
    assert_eq!(app.tabs.current().unwrap().text, "main tip\n");

    let path = repo.join("same.txt");
    let saved = fs::read(&path).unwrap();
    fs::write(&path, "uncommitted\n").unwrap();
    checkout(&mut app, "refs/tags/snapshot");
    assert!(app.review.is_none());
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "uncommitted\n");
    fs::write(&path, saved).unwrap();
    app.cmd("gitRefresh").unwrap();
    settle(&mut app);

    let (doc, editor) = app.active().unwrap();
    editor.insert(doc, "unsaved ");
    checkout(&mut app, "refs/tags/snapshot");
    assert!(app.review.is_none());
    assert!(
        app.ui
            .scm
            .error
            .get_untracked()
            .contains("Save or close same.txt")
    );
    assert!(app.tabs.current().unwrap().text.contains("unsaved "));
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());
}

#[test]
fn graph_checkout_protects_a_detached_commit_until_it_has_a_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, base, current) = two_revisions(tmp.path());
    let win = WindowApp::new();
    let mut app = create(&win, &repo);
    app.cmd("scm").unwrap();
    settle(&mut app);

    // Typing an object ID can be cancelled without moving HEAD. A queued
    // click from this confirmation cannot approve a later graph operation.
    open(&mut app, "gitCheckoutDetached");
    submit(&mut app, "gitCheckoutDetached", &base);
    let cancelled = reviewed(&app, "Checkout Detached");
    assert!(app.ui.review.get_untracked().contains(&base));
    app.cmd("choose").unwrap();
    settle(&mut app);
    assert_eq!(tip(&repo, "HEAD"), current);
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    let graph = app.scm.history.as_ref().unwrap();
    let index = graph.commits.iter().position(|c| c.oid == base).unwrap();
    let action = Action::HistoryMenu(
        Git::HistoryEntry(graph.view_id, index),
        HistoryCommand::CheckoutDetached,
    );
    app.act(action.clone()).unwrap();
    settle(&mut app);
    let fresh = reviewed(&app, "Checkout Detached");
    assert_ne!(fresh, cancelled);
    app.act(Action::Review(cancelled, true)).unwrap();
    assert_eq!(reviewed(&app, "Checkout Detached"), fresh);
    approve(&mut app, &repo);
    assert_eq!(tip(&repo, "HEAD"), base);
    assert!(git(&repo, &["branch", "--show-current"]).is_empty());
    assert!(app.act(action).is_err());

    git(&repo, &["commit", "--allow-empty", "-qm", "detached work"]);
    let detached = tip(&repo, "HEAD");
    app.cmd("gitRefresh").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().head, detached);
    app.cmd("gitReturnBranch").unwrap();
    settle(&mut app);
    assert!(app.review.is_none());
    assert!(app.ui.scm.error.get_untracked().contains("Create Branch"));
    assert_eq!(tip(&repo, "HEAD"), detached);
    open(&mut app, "gitBranches");
    submit(&mut app, "gitBranches", "main");
    assert!(app.review.is_none());
    assert!(app.ui.scm.error.get_untracked().contains("Create Branch"));
    assert_eq!(tip(&repo, "HEAD"), detached);

    open(&mut app, "gitCreate");
    submit(&mut app, "gitCreate", "keep/work");
    reviewed(&app, "Create and Switch Branch");
    approve(&mut app, &repo);
    assert_eq!(app.repository().unwrap().branch, "keep/work");
    assert_eq!(tip(&repo, "refs/heads/keep/work"), detached);
    assert!(app.cmd("gitReturnBranch").is_err());
    open(&mut app, "gitBranches");
    submit(&mut app, "gitBranches", "main");
    reviewed(&app, "Switch Branch");
    approve(&mut app, &repo);
    assert_eq!(tip(&repo, "HEAD"), current);
    assert_eq!(tip(&repo, "refs/heads/keep/work"), detached);
}
