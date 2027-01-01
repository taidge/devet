//! Workbench remote edits use real Git repositories. All endpoints, including
//! the peer that advances the published branch, are private to each test.
use super::remote_sync_tests::{bare, connect, open, pick, tip};
use super::repository_tests::{approve, choose, git, init, settle};
use super::*;
use std::fs;

fn remote(app: &App, name: &str) -> Action {
    app.ui
        .choices
        .get_untracked()
        .iter()
        .find(|row| row.label == name && matches!(&row.action, Action::GitRemoteEdit(..)))
        .unwrap_or_else(|| {
            panic!(
                "missing remote {name} in {}",
                app.ui.palette.get_untracked()
            )
        })
        .action
        .clone()
}

fn enter(app: &mut App, mode: &str, text: &str) {
    assert_eq!(app.ui.palette.get_untracked(), mode);
    app.act(Action::Filter(text.into())).unwrap();
    assert!(matches!(
        &app.ui.choices.get_untracked()[app.choice].action,
        Action::GitRemoteEdit(..)
    ));
    app.act(Action::Cmd("choose".into())).unwrap();
    settle(app);
}

fn review(app: &App, title: &str) {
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
}

fn cancel(app: &mut App) {
    let old = app.review_id;
    app.cmd("choose").unwrap();
    app.act(Action::Review(old, true)).unwrap();
    settle(app);
    assert!(app.ui.review.get_untracked().is_empty());
}

fn remove(app: &mut App, name: &str) {
    open(app, "gitRemoveRemote");
    app.act(remote(app, name)).unwrap();
    settle(app);
    review(app, "Remove Remote");
}

#[test]
fn published_upstream_and_history_follow_rename_until_remote_is_removed() {
    let temp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(temp.path()).unwrap();
    let repo = init(&dir.join("work"), "base");
    let endpoint = bare(&dir, "team archive.git");
    let base = tip(&repo, "HEAD");
    let win = WindowApp::new();
    win.renderer().set_viewport(1130, 780, 1.).unwrap();
    let mut app = create(&win, &repo);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitRefs").unwrap();
    settle(&mut app);

    let add = |app: &mut App| {
        open(app, "gitAddRemote");
        enter(app, "gitAddRemote", "origin");
        enter(app, "gitAddRemoteUrl", endpoint.to_str().unwrap());
        review(app, "Add Remote");
        assert!(git(&repo, &["remote"]).is_empty());
    };
    add(&mut app);
    cancel(&mut app);
    assert!(git(&repo, &["remote"]).is_empty());
    add(&mut app);
    approve(&mut app, &repo);
    assert_eq!(git(&repo, &["remote"]), "origin");
    assert_eq!(
        dunce::canonicalize(git(&repo, &["remote", "get-url", "origin"])).unwrap(),
        endpoint
    );
    assert!(app.repository().unwrap().upstream.is_empty());

    open(&mut app, "gitPublish");
    pick(&mut app, "origin");
    pick(&mut app, "main");
    assert!(git(&endpoint, &["branch", "--list"]).is_empty());
    approve(&mut app, &repo);
    assert_eq!(tip(&endpoint, "refs/heads/main"), base);
    assert_eq!(app.repository().unwrap().upstream, "origin/main");

    let old = "refs/remotes/origin/main";
    let new = "refs/remotes/team/main";
    app.scm.filter = Filter::Selected(vec![old.into()]);
    app.scm.refs.trees.get_mut(&repo).unwrap().reveal_ref(old);
    assert_eq!(app.scm.refs.trees[&repo].selected().unwrap().id, old);
    open(&mut app, "gitRenameRemote");
    app.act(remote(&app, "origin")).unwrap();
    enter(&mut app, "gitRenameRemoteName", "team");
    review(&app, "Rename Remote");
    assert_eq!(git(&repo, &["remote"]), "origin");
    assert_eq!(git(&repo, &["config", "branch.main.remote"]), "origin");
    assert_eq!(app.scm.filter, Filter::Selected(vec![old.into()]));
    approve(&mut app, &repo);
    assert_eq!(git(&repo, &["remote"]), "team");
    assert_eq!(git(&repo, &["config", "branch.main.remote"]), "team");
    assert_eq!(app.repository().unwrap().upstream, "team/main");
    assert_eq!(app.scm.filter, Filter::Selected(vec![new.into()]));
    let refs = &app.scm.refs.trees[&repo];
    assert!(refs.artifact(old).is_none());
    assert_eq!(refs.artifact(new).unwrap().reference.oid, base);
    assert_eq!(refs.selected().unwrap().id, new);

    // Default sync must use the renamed upstream, including in the absence
    // of an "origin" fallback. Fetch alone leaves the editor untouched.
    git(&dir, &["clone", "-q", "team archive.git", "peer"]);
    let peer = dir.join("peer");
    fs::write(peer.join("same.txt"), "from peer\n").unwrap();
    git(&peer, &["commit", "-qam", "advance"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    let incoming = tip(&peer, "HEAD");
    app.open(repo.join("same.txt"), None).unwrap();
    app.cmd("gitFetch").unwrap();
    settle(&mut app);
    assert_eq!(tip(&repo, new), base);
    approve(&mut app, &repo);
    assert_eq!(tip(&repo, new), incoming);
    assert_eq!(app.repository().unwrap().behind, 1);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");
    app.cmd("gitPull").unwrap();
    approve(&mut app, &repo);
    assert_eq!(tip(&repo, "HEAD"), incoming);
    assert_eq!(app.tabs.current().unwrap().text, "from peer\n");

    remove(&mut app, "team");
    cancel(&mut app);
    assert_eq!(tip(&repo, new), incoming);
    assert_eq!(git(&repo, &["config", "branch.main.remote"]), "team");
    assert_eq!(app.scm.filter, Filter::Selected(vec![new.into()]));
    remove(&mut app, "team");
    assert_eq!(git(&repo, &["remote"]), "team");
    approve(&mut app, &repo);
    assert!(git(&repo, &["remote"]).is_empty());
    assert!(
        git(
            &repo,
            &["for-each-ref", "--format=%(refname)", "refs/remotes/"]
        )
        .is_empty()
    );
    assert_eq!(app.scm.filter, Filter::Current);
    assert!(app.scm.refs.trees[&repo].artifact(new).is_none());
    let status = app.repository().unwrap();
    assert!(status.upstream.is_empty());
    assert_eq!((status.ahead, status.behind), (0, 0));
    assert_eq!(tip(&repo, "HEAD"), incoming);
    assert_eq!(tip(&endpoint, "refs/heads/main"), incoming);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
}

#[test]
fn remote_edits_reject_changed_filters_repositories_and_reviewed_urls() {
    let temp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(temp.path()).unwrap();
    let work = dir.join("workspace");
    let a = init(&work.join("a"), "first");
    let b = init(&work.join("b"), "second");
    let first = bare(&dir, "first.git");
    let second = bare(&dir, "second.git");
    connect(&a, "origin", &first);
    connect(&a, "backup", &second);
    connect(&b, "origin", &second);
    let win = WindowApp::new();
    let mut app = create(&win, &work);
    app.cmd("scm").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, a);
    // Cancel before the event loop has handled either background reply.
    app.cmd("gitRenameRemote").unwrap();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    settle(&mut app);
    assert!(app.ui.palette.get_untracked().is_empty());
    open(&mut app, "gitRemoveRemote");
    app.act(remote(&app, "origin")).unwrap();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    settle(&mut app);
    assert!(app.ui.palette.get_untracked().is_empty());
    assert!(app.ui.review.get_untracked().is_empty());

    open(&mut app, "gitRemoveRemote");
    let original = remote(&app, "origin");
    app.act(Action::Filter("backup".into())).unwrap();
    assert!(app.act(original).is_err());
    app.act(Action::Filter(String::new())).unwrap();
    let from_a = remote(&app, "origin");
    choose(&mut app, &b);
    open(&mut app, "gitRemoveRemote");
    assert!(app.act(from_a).is_err());
    app.act(remote(&app, "origin")).unwrap();
    settle(&mut app);
    review(&app, "Remove Remote");
    assert!(app.ui.review.get_untracked().contains(b.to_str().unwrap()));
    assert_eq!(git(&b, &["remote"]), "origin");
    git(
        &b,
        &["remote", "set-url", "origin", first.to_str().unwrap()],
    );
    app.act(Action::Review(app.review_id, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert_eq!(git(&b, &["remote"]), "origin");
    assert_eq!(
        dunce::canonicalize(git(&b, &["remote", "get-url", "origin"])).unwrap(),
        first
    );

    // A freshly reviewed operation affects only b, even with the same name
    // and matching URL in both repositories.
    remove(&mut app, "origin");
    approve(&mut app, &b);
    assert!(git(&b, &["remote"]).is_empty());
    assert_eq!(
        git(&a, &["remote"]).lines().collect::<Vec<_>>(),
        ["backup", "origin"]
    );
    assert_eq!(
        dunce::canonicalize(git(&a, &["remote", "get-url", "origin"])).unwrap(),
        first
    );
    assert_eq!(
        dunce::canonicalize(git(&a, &["remote", "get-url", "backup"])).unwrap(),
        second
    );
}
