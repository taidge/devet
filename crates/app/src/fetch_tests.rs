//! End-to-end fetch workflows. Even the unreachable endpoint is a path in
//! the test's private directory. No operation needs an external Git server.
use super::remote_sync_tests::{bare, connect, open, pick, tip};
use super::repository_tests::{choose, git, init, settle};
use super::*;
use git::fetch::ResultKind;

fn review(app: &App, title: &str) -> u64 {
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

fn result(app: &App, remote: &str, kind: ResultKind) {
    let entries = &app.scm.fetch_entries;
    assert!(
        entries.iter().any(|e| e.remote == remote && e.kind == kind),
        "{entries:?}"
    );
}

fn absent(repo: &Path, reference: &str) {
    assert!(
        git(repo, &["for-each-ref", "--format=%(refname)", reference]).is_empty(),
        "{reference}"
    );
}

#[test]
fn fetch_all_reviews_current_repository_and_keeps_failures_and_skips_visible() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(tmp.path()).unwrap();
    let workspace = dir.join("work");
    let a = init(&workspace.join("a"), "first");
    let b = init(&workspace.join("b"), "second");
    git(&dir, &["clone", "--bare", "-q", "work/b", "origin.git"]);
    git(&dir, &["clone", "--bare", "-q", "work/a", "paused.git"]);
    let origin = dir.join("origin.git");
    connect(&a, "origin", &origin);
    connect(&a, "broken", &dir.join("nonexistent.git"));
    connect(&a, "paused", &dir.join("paused.git"));
    git(&a, &["config", "remote.paused.skipFetchAll", "true"]);
    connect(&b, "origin", &origin);
    let local = tip(&a, "HEAD");
    let incoming = tip(&origin, "HEAD");
    let win = WindowApp::new();
    win.renderer().set_viewport(1130, 780, 1.).unwrap();
    let mut app = create(&win, &workspace);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitRefs").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, a);

    open(&mut app, "gitRemotes");
    let fetch = app
        .ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|r| r.action == Action::Cmd("gitFetchAll".into()))
        .unwrap();
    app.act(fetch.action).unwrap();
    settle(&mut app);
    let id = review(&app, "Fetch All");
    assert!(app.ui.review.get_untracked().contains(a.to_str().unwrap()));
    absent(&a, "refs/remotes/");
    app.act(Action::Review(id, true)).unwrap();
    let stale_stop = app.ui.choices.get_untracked()[0].action.clone();
    assert!(stale_stop == Action::GitStopFetch(app.scm.id));
    settle(&mut app);
    assert!(app.act(stale_stop).is_err());
    assert_eq!(app.ui.palette.get_untracked(), "gitFetchResults");
    assert_eq!(app.scm.fetch_entries.len(), 3);
    result(&app, "origin", ResultKind::Fetched);
    result(&app, "broken", ResultKind::Failed);
    result(&app, "paused", ResultKind::Skipped);
    assert_eq!(tip(&a, "refs/remotes/origin/main"), incoming);
    assert_eq!(tip(&a, "HEAD"), local);
    absent(&a, "refs/remotes/paused/");
    absent(&b, "refs/remotes/");
    assert_eq!(
        app.scm.refs.trees[&a]
            .artifact("refs/remotes/origin/main")
            .unwrap()
            .reference
            .oid,
        incoming
    );
    app.act(Action::Filter("broken".into())).unwrap();
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "Failed · broken");
    assert!(!rows[0].detail.is_empty());

    choose(&mut app, &b);
    assert!(app.scm.fetch_entries.is_empty());
    assert_ne!(app.ui.palette.get_untracked(), "gitFetchResults");
    assert!(app.cmd("gitFetchResults").is_err());
    app.act(Action::Review(id, true)).unwrap();
    settle(&mut app);
    absent(&b, "refs/remotes/");
}

fn review_prune(app: &mut App) -> u64 {
    open(app, "gitFetchPrune");
    pick(app, "origin");
    let id = review(app, "Fetch and Prune");
    assert!(app.ui.review.get_untracked().contains("origin"));
    app.act(Action::Review(id, true)).unwrap();
    settle(app);
    let prune = review(app, "Prune Tracking Branches");
    assert_ne!(prune, id);
    assert!(app.ui.review.get_untracked().contains("obsolete"));
    prune
}

#[test]
fn prune_rechecks_restored_branches_and_needs_separate_approval_for_local_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(tmp.path()).unwrap();
    let repo = init(&dir.join("repo"), "base");
    let head = tip(&repo, "HEAD");
    let origin = bare(&dir, "origin.git");
    connect(&repo, "origin", &origin);
    git(
        &repo,
        &[
            "push",
            "-q",
            "origin",
            "HEAD:refs/heads/main",
            "HEAD:refs/heads/obsolete",
            "HEAD:refs/heads/reborn",
        ],
    );
    git(&dir, &["clone", "--bare", "-q", "origin.git", "mirror.git"]);
    connect(&repo, "mirror", &dir.join("mirror.git"));
    git(&repo, &["fetch", "-q", "mirror"]);
    // Both remotes have a stale branch with the same name. Only origin is
    // selected for cleanup, and the local branch keeps its configuration.
    git(&dir.join("mirror.git"), &["branch", "-D", "obsolete"]);
    git(&repo, &["branch", "--track", "obsolete", "origin/obsolete"]);
    git(&repo, &["tag", "--no-sign", "obsolete"]);
    git(&origin, &["branch", "-D", "obsolete", "reborn"]);
    git(&origin, &["branch", "fresh"]);
    // The first review only authorizes a fetch. The worktree's own default
    // must not silently remove either candidate before the second review.
    git(&repo, &["config", "fetch.prune", "true"]);
    let obsolete = "refs/remotes/origin/obsolete";
    let reborn = "refs/remotes/origin/reborn";
    assert_eq!(tip(&repo, obsolete), head);
    assert_eq!(tip(&repo, reborn), head);
    absent(&repo, "refs/remotes/origin/fresh");
    let win = WindowApp::new();
    let mut app = create(&win, &repo);
    app.cmd("scm").unwrap();
    settle(&mut app);

    let first = review_prune(&mut app);
    assert!(app.ui.review.get_untracked().contains("reborn"));
    assert_eq!(tip(&repo, "refs/remotes/origin/fresh"), head);
    assert_eq!(tip(&repo, obsolete), head);
    assert_eq!(tip(&repo, reborn), head);
    // Simulate another publisher restoring one candidate after the review
    // was constructed. The entire reviewed set must be rejected together.
    git(&origin, &["branch", "reborn"]);
    app.act(Action::Review(first, true)).unwrap();
    settle(&mut app);
    assert!(
        !app.ui.scm.error.get_untracked().is_empty()
            || app
                .scm
                .fetch_entries
                .iter()
                .any(|e| e.kind == ResultKind::Failed)
    );
    assert_eq!(tip(&repo, obsolete), head);
    assert_eq!(tip(&repo, reborn), head);
    if app.ui.palette.get_untracked() == "gitFetchResults" {
        app.act(Action::Cmd("dismiss".into())).unwrap();
    }

    app.cmd("gitRefs").unwrap();
    settle(&mut app);
    app.scm.filter = Filter::Selected(vec![obsolete.into()]);
    let cancelled = review_prune(&mut app);
    app.cmd("choose").unwrap(); // default cancel
    app.act(Action::Review(cancelled, true)).unwrap();
    settle(&mut app);
    assert_eq!(tip(&repo, obsolete), head);
    assert_eq!(app.scm.filter, Filter::Selected(vec![obsolete.into()]));
    if app.ui.palette.get_untracked() != "gitFetchResults" {
        open(&mut app, "gitFetchResults");
    }
    let choices = app.ui.choices.get_untracked();
    assert!(choices.iter().any(|r| r.label == "origin/obsolete"));
    assert!(!choices.iter().any(|r| r.label == "origin/reborn"));
    let retry = choices[0].action.clone();
    assert!(retry == Action::Cmd("gitReviewPrune".into()));
    app.act(retry).unwrap();
    settle(&mut app);
    let final_id = review(&app, "Prune Tracking Branches");
    assert_ne!(final_id, cancelled);
    app.act(Action::Review(cancelled, true)).unwrap();
    assert_eq!(review(&app, "Prune Tracking Branches"), final_id);
    assert_eq!(tip(&repo, obsolete), head);
    app.act(Action::Review(final_id, true)).unwrap();
    settle(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "gitFetchResults");
    result(&app, "origin", ResultKind::Pruned);
    assert!(
        !app.ui
            .choices
            .get_untracked()
            .iter()
            .any(|r| r.action == Action::Cmd("gitReviewPrune".into()))
    );
    absent(&repo, obsolete);
    assert_eq!(app.scm.filter, Filter::Current);
    assert!(app.scm.refs.trees[&repo].artifact(obsolete).is_none());
    assert_eq!(git(&repo, &["config", "branch.obsolete.remote"]), "origin");
    assert_eq!(
        git(&repo, &["config", "branch.obsolete.merge"]),
        "refs/heads/obsolete"
    );
    for name in [
        "HEAD",
        reborn,
        "refs/remotes/origin/main",
        "refs/remotes/origin/fresh",
        "refs/remotes/mirror/obsolete",
        "refs/heads/obsolete",
        "refs/tags/obsolete",
    ] {
        assert_eq!(tip(&repo, name), head, "{name}");
    }
    assert_eq!(tip(&origin, "refs/heads/reborn"), head);
}
