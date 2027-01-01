use super::*;
use HistoryCommand::{Delete, Switch};

fn graph(window: &WindowApp, root: &Path) -> App {
    let mut app = create(window, root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    app
}

// Resolve indices using full ref names from the graph snapshot, never the
// order of display badges (which may also include a synthetic HEAD label).
fn action(
    app: &App,
    reference: &str,
    command: fn(usize) -> HistoryCommand,
    offered: bool,
) -> Action {
    let h = app.scm.history.as_ref().unwrap();
    let (index, slot) = h
        .commits
        .iter()
        .enumerate()
        .find_map(|(i, c)| {
            c.references
                .iter()
                .position(|r| r.id == reference)
                .map(|j| (i, j))
        })
        .unwrap_or_else(|| panic!("reference not in graph: {reference}"));
    let cmd = command(slot);
    let menus = app.ui.scm.history_branch_menus.get_untracked();
    assert_eq!(menus.len(), h.commits.len());
    assert_eq!(
        menus[index].iter().any(|(_, op)| *op == cmd),
        offered,
        "{reference}: {cmd:?} in {:?}",
        menus[index]
    );
    Action::HistoryMenu(Git::HistoryEntry(h.view_id, index), cmd)
}

fn cancel(app: &mut App, branch: &str) {
    settle(app);
    assert_eq!(app.ui.palette.get_untracked(), "review");
    assert!(app.ui.review.get_untracked().contains(branch));
    app.act(Action::Review(app.review_id, false)).unwrap();
    settle(app);
    assert!(app.review.is_none());
}

#[test]
fn branch_commands_on_one_commit_ignore_tags_and_require_explicit_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, _) = divergence_tests::pair(tmp.path());
    git(&root, &["branch", "local/topic"]);
    git(&root, &["branch", "release"]);
    git(&root, &["tag", "release"]);
    git(
        &root,
        &["push", "-q", "origin", "HEAD:refs/heads/remote-topic"],
    );
    git(&root, &["fetch", "-q", "origin"]);
    let oid = git(&root, &["rev-parse", "HEAD"]);
    let win = WindowApp::new();
    let mut app = graph(&win, &root);
    assert_eq!(app.scm.history.as_ref().unwrap().commits.len(), 1);
    for name in ["refs/heads/main", "refs/tags/release"] {
        assert!(app.act(action(&app, name, Switch, false)).is_err());
        assert!(app.act(action(&app, name, Delete, false)).is_err());
    }
    let remote = "refs/remotes/origin/remote-topic";
    assert!(app.act(action(&app, remote, Delete, false)).is_err());
    assert!(app.review.is_none() && !app.scm.busy);

    let switch = action(&app, "refs/heads/local/topic", Switch, true);
    app.act(switch.clone()).unwrap();
    cancel(&mut app, "local/topic");
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    app.act(switch.clone()).unwrap();
    approve(&mut app, &root);
    assert_eq!(git(&root, &["branch", "--show-current"]), "local/topic");
    assert!(app.act(switch).is_err());

    let delete = action(&app, "refs/heads/release", Delete, true);
    app.act(delete.clone()).unwrap();
    cancel(&mut app, "release");
    assert_eq!(git(&root, &["rev-parse", "refs/heads/release"]), oid);
    app.act(delete).unwrap();
    approve(&mut app, &root);
    assert!(git(&root, &["branch", "--list", "release"]).is_empty());
    assert_eq!(git(&root, &["rev-parse", "refs/tags/release"]), oid);
    assert_eq!(git(&root, &["branch", "--show-current"]), "local/topic");

    app.act(action(&app, remote, Switch, true)).unwrap();
    approve(&mut app, &root);
    assert_eq!(app.repository().unwrap().branch, "remote-topic");
    assert_eq!(app.repository().unwrap().upstream, "origin/remote-topic");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), oid);
}

#[test]
fn unmerged_or_moved_refs_are_rejected_before_and_after_review() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "base");
    let base = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["branch", "merged"]);
    git(&root, &["checkout", "-qb", "unmerged"]);
    git(&root, &["commit", "--allow-empty", "-qm", "only in topic"]);
    let topic = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "-q", "main"]);
    git(&root, &["commit", "--allow-empty", "-qm", "only in main"]);
    let head = git(&root, &["rev-parse", "HEAD"]);
    let win = WindowApp::new();
    let mut app = graph(&win, &root);
    app.act(action(&app, "refs/heads/unmerged", Delete, true))
        .unwrap();
    assert!(app.scm.busy);
    settle(&mut app);
    assert!(app.review.is_none());
    assert_eq!(git(&root, &["rev-parse", "refs/heads/unmerged"]), topic);

    // Move an otherwise valid branch after the graph has been read.
    let stale = action(&app, "refs/heads/merged", Switch, true);
    git(&root, &["branch", "-f", "merged", &head]);
    app.act(stale).unwrap();
    assert!(app.scm.busy);
    settle(&mut app);
    assert!(app.review.is_none());
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    app.act(action(&app, "refs/heads/merged", Delete, true))
        .unwrap();
    settle(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "review");
    assert!(app.ui.review.get_untracked().contains("merged"));
    assert!(app.ui.review.get_untracked().contains(&head[..8]));
    // Even a move to another merged commit invalidates the reviewed plan.
    git(&root, &["branch", "-f", "merged", &base]);
    app.act(Action::Review(app.review_id, true)).unwrap();
    settle(&mut app);
    assert!(app.review.is_none());
    assert_eq!(git(&root, &["rev-parse", "refs/heads/merged"]), base);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
}

#[test]
fn replaced_graph_and_repository_discard_old_actions_and_pending_review() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = dunce::canonicalize(tmp.path()).unwrap();
    let first = init(&workspace.join("a"), "common");
    git(&first, &["branch", "topic"]);
    git(&workspace, &["clone", "-q", "--no-hardlinks", "a", "b"]);
    let second = workspace.join("b");
    git(&second, &["branch", "topic", "HEAD"]);
    let win = WindowApp::new();
    let mut app = graph(&win, &workspace);
    assert_eq!(app.repository().unwrap().root, first);
    let old = action(&app, "refs/heads/topic", Switch, true);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    assert!(app.act(old).is_err());
    let switch = action(&app, "refs/heads/topic", Switch, true);
    let delete = action(&app, "refs/heads/topic", Delete, true);
    app.act(switch.clone()).unwrap();
    // Switch before the event loop accepts the old repository's plan.
    choose(&mut app, &second);
    assert!(app.review.is_none() && app.ui.palette.get_untracked().is_empty());
    assert!(app.act(switch).is_err());
    assert!(app.act(delete).is_err());
    app.act(action(&app, "refs/heads/topic", Switch, true))
        .unwrap();
    approve(&mut app, &second);
    assert_eq!(git(&first, &["branch", "--show-current"]), "main");
    assert_eq!(git(&second, &["branch", "--show-current"]), "topic");
}
