//! Drive the actual picker and review actions. All remote endpoints and peer
//! clones live under a per-test temp directory, outside the opened workspace.
use super::repository_tests::{approve, choose, git, init, settle};
use super::*;
use std::fs;

pub(super) fn bare(dir: &Path, name: &str) -> PathBuf {
    git(dir, &["init", "--bare", "-q", "-b", "main", name]);
    dir.join(name)
}

pub(super) fn connect(repo: &Path, name: &str, path: &Path) {
    git(repo, &["remote", "add", name, path.to_str().unwrap()]);
}

pub(super) fn tip(repo: &Path, reference: &str) -> String {
    git(repo, &["rev-parse", "--verify", reference])
}

pub(super) fn open(app: &mut App, cmd: &str) {
    app.cmd(cmd).unwrap();
    settle(app);
    assert_eq!(
        app.ui.palette.get_untracked(),
        cmd,
        "{} · {}",
        app.ui.status.get_untracked(),
        app.ui.scm.error.get_untracked()
    );
}

fn item(app: &App, label: &str) -> Action {
    let rows = app.ui.choices.get_untracked();
    rows.iter()
        .find(|row| row.label == label && matches!(&row.action, Action::GitRemote(..)))
        .unwrap_or_else(|| {
            panic!(
                "missing {label} in {:?}",
                rows.iter().map(|r| &r.label).collect::<Vec<_>>()
            )
        })
        .action
        .clone()
}

pub(super) fn pick(app: &mut App, label: &str) {
    app.act(Action::Filter(label.to_owned())).unwrap();
    let expected = item(app, label);
    assert!(app.ui.choices.get_untracked()[app.choice].action == expected);
    app.act(Action::Cmd("choose".into())).unwrap();
    settle(app);
}

fn review(app: &App, destination: &str) {
    assert_eq!(
        app.ui.palette.get_untracked(),
        "review",
        "{} · {}",
        app.ui.status.get_untracked(),
        app.ui.scm.error.get_untracked()
    );
    let body = app.ui.review.get_untracked();
    assert!(body.contains(destination), "{destination} not in {body}");
    let rows = app.ui.choices.get_untracked();
    assert!(rows[0].active && rows[0].action == Action::Review(app.review_id, false));
}

fn plan(app: &mut App, cmd: &str, remote: &str, branch: &str) {
    open(app, cmd);
    pick(app, remote);
    let mode = match cmd {
        "gitPushTo" => "gitPushTarget",
        "gitPublish" => "gitPublishTarget",
        "gitPullFrom" => "gitPullSource",
        _ => panic!("expected an operation with a branch"),
    };
    assert_eq!(app.ui.palette.get_untracked(), mode);
    pick(app, branch);
    review(app, &format!("{remote}/{branch}"));
}

#[test]
fn publish_push_fetch_and_pull_track_only_the_selected_remote_with_matching_branch_names() {
    let temp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(temp.path()).unwrap();
    let repo = init(&dir.join("work"), "base");
    let origin = bare(&dir, "origin.git");
    let backup = bare(&dir, "backup.git");
    connect(&repo, "origin", &origin);
    connect(&repo, "backup", &backup);
    let base = tip(&repo, "HEAD");
    let win = WindowApp::new();
    win.renderer().set_viewport(1130, 780, 1.).unwrap();
    let mut app = create(&win, &repo);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitRefs").unwrap();
    settle(&mut app);
    open(&mut app, "gitRemotes");
    let ops = app.ui.choices.get_untracked();
    for cmd in ["gitFetchFrom", "gitPushTo", "gitPublish", "gitPullFrom"] {
        assert!(
            ops.iter().any(|row| row.action == Action::Cmd(cmd.into())),
            "missing {cmd}"
        );
    }
    let publish = ops
        .iter()
        .find(|row| row.action == Action::Cmd("gitPublish".into()))
        .unwrap();
    app.act(publish.action.clone()).unwrap();
    settle(&mut app);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    assert_eq!(app.ui.choices.get_untracked()[0].label, "origin");
    pick(&mut app, "backup");
    assert_eq!(app.ui.palette.get_untracked(), "gitPublishTarget");
    pick(&mut app, "main");
    review(&app, "backup/main");
    let cancelled = app.review_id;
    app.cmd("choose").unwrap(); // Cancel is the default.
    app.act(Action::Review(cancelled, true)).unwrap();
    settle(&mut app);
    assert!(git(&backup, &["branch", "--list"]).is_empty());
    assert!(app.repository().unwrap().upstream.is_empty());

    plan(&mut app, "gitPublish", "origin", "main");
    approve(&mut app, &repo);
    assert_eq!(tip(&origin, "refs/heads/main"), base);
    assert_eq!(app.repository().unwrap().upstream, "origin/main");
    assert!(app.cmd("gitPublish").is_err());
    plan(&mut app, "gitPushTo", "backup", "main");
    approve(&mut app, &repo);
    assert_eq!(tip(&backup, "refs/heads/main"), base);
    assert_eq!(app.repository().unwrap().upstream, "origin/main");
    assert_eq!(git(&repo, &["config", "branch.main.remote"]), "origin");

    git(&dir, &["clone", "-q", "backup.git", "peer"]);
    let peer = dir.join("peer");
    fs::write(peer.join("same.txt"), "backup change\n").unwrap();
    git(&peer, &["commit", "-qam", "advance only the backup"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    let incoming = tip(&peer, "HEAD");
    app.open(repo.join("same.txt"), None).unwrap();
    open(&mut app, "gitFetchFrom");
    pick(&mut app, "backup");
    review(&app, "backup");
    approve(&mut app, &repo);
    assert_eq!(tip(&repo, "refs/remotes/backup/main"), incoming);
    assert_eq!(tip(&repo, "refs/remotes/origin/main"), base);
    assert_eq!(tip(&repo, "HEAD"), base);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");
    assert_eq!(app.repository().unwrap().behind, 0);
    assert_eq!(
        app.scm.refs.trees[&repo]
            .artifact("refs/remotes/backup/main")
            .unwrap()
            .reference
            .oid,
        incoming
    );
    plan(&mut app, "gitPullFrom", "backup", "main");
    approve(&mut app, &repo);
    assert_eq!(tip(&repo, "HEAD"), incoming);
    assert_eq!(app.tabs.current().unwrap().text, "backup change\n");
    assert_eq!(app.repository().unwrap().upstream, "origin/main");
    assert_eq!(app.repository().unwrap().ahead, 1);
    assert_eq!(tip(&origin, "refs/heads/main"), base);
    // Default Push must still target the original upstream.
    app.cmd("gitPush").unwrap();
    approve(&mut app, &repo);
    assert_eq!(tip(&origin, "refs/heads/main"), incoming);
    assert_eq!(app.repository().unwrap().ahead, 0);
}

#[test]
fn remote_picker_rejects_old_rows_across_queries_repositories_and_url_changes() {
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
    // Dismiss without polling first. Neither a late remote inventory nor a
    // prepared target may revive a picker or leave a confirmation behind.
    app.cmd("gitPushTo").unwrap();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    settle(&mut app);
    assert!(app.ui.palette.get_untracked().is_empty());
    open(&mut app, "gitPushTo");
    pick(&mut app, "origin");
    app.act(item(&app, "main")).unwrap();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    settle(&mut app);
    assert!(app.ui.palette.get_untracked().is_empty());
    assert!(app.ui.review.get_untracked().is_empty());
    open(&mut app, "gitPushTo");
    let stale = item(&app, "origin");
    app.act(Action::Filter("backup".into())).unwrap();
    assert!(app.act(stale).is_err());
    app.act(item(&app, "backup")).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "gitPushTarget");
    let old_branch = item(&app, "main");
    app.act(item(&app, "Back to Remotes")).unwrap();
    assert!(app.act(old_branch).is_err());
    pick(&mut app, "origin");
    let first_branch = item(&app, "main");
    choose(&mut app, &b);
    open(&mut app, "gitPushTo");
    pick(&mut app, "origin");
    assert!(app.act(first_branch).is_err());
    pick(&mut app, "preview/build");
    review(&app, "origin/preview/build");
    assert!(app.ui.review.get_untracked().contains(b.to_str().unwrap()));

    // The URL changed after review. Applying this snapshot must push nowhere.
    git(
        &b,
        &["remote", "set-url", "origin", first.to_str().unwrap()],
    );
    app.act(Action::Review(app.review_id, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert!(git(&first, &["branch", "--list"]).is_empty());
    assert!(git(&second, &["branch", "--list"]).is_empty());
    assert!(app.repository().unwrap().upstream.is_empty());
    git(
        &b,
        &["remote", "set-url", "origin", second.to_str().unwrap()],
    );
    app.cmd("gitRefresh").unwrap();
    settle(&mut app);
    plan(&mut app, "gitPublish", "origin", "preview/build");
    approve(&mut app, &b);
    assert_eq!(tip(&second, "refs/heads/preview/build"), tip(&b, "HEAD"));
    assert_eq!(app.repository().unwrap().branch, "main");
    assert_eq!(app.repository().unwrap().upstream, "origin/preview/build");
    assert!(git(&first, &["branch", "--list"]).is_empty());
    choose(&mut app, &a);
    assert!(app.repository().unwrap().upstream.is_empty());
}

#[test]
fn pull_from_refuses_divergence_without_merging_or_replacing_the_open_document() {
    let temp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(temp.path()).unwrap();
    let repo = init(&dir.join("local"), "shared base");
    let bare_repo = bare(&dir, "peer.git");
    connect(&repo, "origin", &bare_repo);
    git(&repo, &["push", "-qu", "origin", "main"]);
    git(&dir, &["clone", "-q", "peer.git", "peer"]);
    let peer = dir.join("peer");
    fs::write(repo.join("same.txt"), "local side\n").unwrap();
    git(&repo, &["commit", "-qam", "local change"]);
    // A merge could succeed cleanly here. Only a fast-forward is permitted.
    fs::write(peer.join("peer.txt"), "remote side\n").unwrap();
    git(&peer, &["add", "peer.txt"]);
    git(&peer, &["commit", "-qm", "remote change"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    let before = tip(&repo, "HEAD");
    let win = WindowApp::new();
    let mut app = create(&win, &repo);
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(repo.join("same.txt"), None).unwrap();
    open(&mut app, "gitFetchFrom");
    pick(&mut app, "origin");
    approve(&mut app, &repo);
    assert_eq!(app.repository().unwrap().ahead, 1);
    assert_eq!(app.repository().unwrap().behind, 1);
    plan(&mut app, "gitPullFrom", "origin", "main");
    app.act(Action::Review(app.review_id, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert_eq!(tip(&repo, "HEAD"), before);
    assert_eq!(app.tabs.current().unwrap().text, "local side\n");
    assert_eq!(
        fs::read_to_string(repo.join("same.txt")).unwrap(),
        "local side\n"
    );
    assert!(!repo.join("peer.txt").exists());
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());
}

#[test]
fn unsaved_edits_block_pull_from_even_if_the_index_and_disk_are_clean() {
    let temp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(temp.path()).unwrap();
    let repo = init(&dir.join("work"), "base");
    let remote = bare(&dir, "shared.git");
    connect(&repo, "shared", &remote);
    git(&repo, &["push", "-q", "shared", "main"]);
    let win = WindowApp::new();
    let mut app = create(&win, &repo);
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.open(repo.join("same.txt"), None).unwrap();
    let (doc, editor) = app.active().unwrap();
    editor.insert(doc, "unsaved ");
    assert!(doc.dirty());
    open(&mut app, "gitPullFrom");
    pick(&mut app, "shared");
    pick(&mut app, "main");
    assert!(
        app.ui
            .scm
            .error
            .get_untracked()
            .contains("Save or close same.txt")
    );
    assert!(app.ui.review.get_untracked().is_empty());
    assert!(app.tabs.current().unwrap().text.contains("unsaved "));
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());
    // Fetch can still refresh the remote-tracking namespace.
    open(&mut app, "gitFetchFrom");
    pick(&mut app, "shared");
    review(&app, "shared");
    app.cmd("choose").unwrap();
}

#[test]
fn detached_head_allows_fetch_and_remote_management_but_disables_branch_sync() {
    let temp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(temp.path()).unwrap();
    let repo = init(&dir.join("work"), "base");
    git(&repo, &["checkout", "--detach", "-q"]);
    let win = WindowApp::new();
    let mut app = create(&win, &repo);
    app.cmd("scm").unwrap();
    settle(&mut app);
    for cmd in ["gitPushTo", "gitPublish", "gitPullFrom"] {
        assert!(app.cmd(cmd).is_err());
        assert!(!app.scm.busy);
    }
    open(&mut app, "gitRemotes");
    let rows = app.ui.choices.get_untracked();
    assert!(rows[0].action == Action::Cmd("gitFetchFrom".into()));
    assert!(
        rows[1..4]
            .iter()
            .all(|r| r.action == Action::GitRemoteNotice)
    );
    assert_eq!(rows.len(), 10);
    for (row, cmd) in rows[4..].iter().zip([
        "gitAddRemote",
        "gitRenameRemote",
        "gitRemoveRemote",
        "gitFetchAll",
        "gitFetchPrune",
        "gitFetchRef",
    ]) {
        assert!(row.action == Action::Cmd(cmd.into()), "missing {cmd}");
    }
    app.act(Action::Cmd("choose".into())).unwrap();
    settle(&mut app);
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].action == Action::GitRemoteNotice);
    assert!(rows[0].label.contains("No configured Git remotes"));
}
