//! Exercise the workbench reviews against a local bare remote. The checked-out
//! branch intentionally differs from its configured upstream's branch name.
use super::integration_tests::{resolve_incoming, review};
use super::remote_sync_tests::{bare, connect, tip};
use super::repository_tests::{approve, choose, git, init, settle};
use super::*;
use git::integration::Kind;
use std::fs;

const TRACKING: &str = "refs/remotes/origin/integration";
const PUSH: &str = "Push Synced Branch";

struct Repos {
    root: PathBuf,
    peer: PathBuf,
    remote: PathBuf,
    base: String,
}

impl Repos {
    fn new(dir: &Path) -> Self {
        let dir = dunce::canonicalize(dir).unwrap();
        let root = init(&dir.join("work/a"), "shared base");
        git(&root, &["config", "user.name", "Devet"]);
        git(&root, &["config", "user.email", "test@example.invalid"]);
        git(&root, &["config", "core.autocrlf", "false"]);
        let base = tip(&root, "HEAD");
        let remote = bare(&dir, "origin.git");
        connect(&root, "origin", &remote);
        git(&root, &["push", "-qu", "origin", "main:integration"]);
        git(
            &dir,
            &["clone", "-q", "-b", "integration", "origin.git", "peer"],
        );
        Self {
            root,
            peer: dir.join("peer"),
            remote,
            base,
        }
    }

    fn upstream(&self) -> String {
        tip(&self.remote, "refs/heads/integration")
    }

    fn advance(&self, text: &str) -> String {
        fs::write(self.peer.join("same.txt"), text).unwrap();
        git(&self.peer, &["commit", "-qam", "peer update"]);
        git(&self.peer, &["push", "-q", "origin", "integration"]);
        self.upstream()
    }

    fn local_commit(&self, file: &str) -> String {
        fs::write(self.root.join(file), "local change\n").unwrap();
        git(&self.root, &["add", file]);
        git(&self.root, &["commit", "-qm", "local update"]);
        tip(&self.root, "HEAD")
    }

    fn open(&self, win: &WindowApp) -> App {
        let mut app = create(win, self.root.parent().unwrap());
        app.cmd("scm").unwrap();
        settle(&mut app);
        let status = app.repository().unwrap();
        assert_eq!(status.root, self.root);
        assert_eq!(status.upstream, "origin/integration");
        app.open(self.root.join("same.txt"), None).unwrap();
        app
    }

    fn fetch(&self, app: &mut App, cmd: &str) {
        app.cmd(cmd).unwrap();
        review(app, "Fetch Upstream");
        let text = app.ui.review.get_untracked();
        assert!(
            text.contains("refs/heads/integration") && text.contains(TRACKING),
            "{text}"
        );
        approve(app, &self.root);
    }

    fn synced(&self, app: &App, oid: &str) {
        assert!(app.review.is_none());
        let status = app.repository().unwrap();
        assert_eq!(status.branch, "main");
        assert_eq!(status.upstream, "origin/integration");
        assert_eq!((status.ahead, status.behind), (0, 0));
        assert_eq!(status.head, oid);
        assert_eq!(tip(&self.root, "HEAD"), oid);
        assert_eq!(tip(&self.root, TRACKING), oid);
        assert_eq!(self.upstream(), oid);
        assert!(git(&self.remote, &["branch", "--list", "main"]).is_empty());
    }
}

fn cancel(app: &mut App, title: &str) {
    let id = review(app, title);
    app.cmd("choose").unwrap(); // Cancel is selected on every new review.
    app.act(Action::Review(id, true)).unwrap();
    settle(app);
    assert!(app.review.is_none());
}

#[test]
fn cancelled_upstream_check_and_moved_tracking_cannot_resume_synchronization() {
    let temp = tempfile::tempdir().unwrap();
    let repos = Repos::new(temp.path());
    let incoming = repos.advance("changed upstream\n");
    let win = WindowApp::new();
    let mut app = repos.open(&win);
    app.cmd("gitSync").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "gitSyncCheck");
    app.act(Action::Cmd("dismiss".into())).unwrap();
    settle(&mut app);
    assert!(app.review.is_none());
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(tip(&repos.root, TRACKING), repos.base);

    repos.fetch(&mut app, "gitSync");
    let id = review(&mut app, "Merge Branch");
    git(
        &repos.root,
        &["update-ref", TRACKING, &repos.base, &incoming],
    );
    app.act(Action::Review(id, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert!(app.review.is_none());
    assert_eq!(tip(&repos.root, "HEAD"), repos.base);
    assert_eq!(tip(&repos.root, TRACKING), repos.base);
    assert_eq!(repos.upstream(), incoming);
}

#[test]
fn pull_fast_forward_requires_fetch_and_rebase_approval_and_reloads_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let repos = Repos::new(temp.path());
    let incoming = repos.advance("from peer\n");
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 780, 1.).unwrap();
    let mut app = repos.open(&win);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitPullRebase").unwrap();
    cancel(&mut app, "Fetch Upstream");
    assert_eq!(tip(&repos.root, TRACKING), repos.base);
    repos.fetch(&mut app, "gitPullRebase");
    cancel(&mut app, "Rebase Branch");
    assert_eq!(tip(&repos.root, TRACKING), incoming);
    assert_eq!(tip(&repos.root, "HEAD"), repos.base);
    assert_eq!(app.repository().unwrap().behind, 1);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");

    repos.fetch(&mut app, "gitPullRebase");
    review(&mut app, "Rebase Branch");
    approve(&mut app, &repos.root);
    repos.synced(&app, &incoming);
    assert_eq!(app.tabs.current().unwrap().text, "from peer\n");
    assert!(!app.tabs.current().unwrap().dirty());
    repos.fetch(&mut app, "gitSync");
    repos.synced(&app, &incoming);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
}

#[test]
fn sync_merges_both_parents_then_requires_a_separate_push_even_if_already_ahead() {
    let temp = tempfile::tempdir().unwrap();
    let repos = Repos::new(temp.path());
    let local = repos.local_commit("local.txt");
    let incoming = repos.advance("upstream change\n");
    let win = WindowApp::new();
    let mut app = repos.open(&win);
    repos.fetch(&mut app, "gitSync");
    review(&mut app, "Merge Branch");
    assert_eq!(tip(&repos.root, "HEAD"), local);
    approve(&mut app, &repos.root);
    cancel(&mut app, PUSH);
    let merged = tip(&repos.root, "HEAD");
    assert_eq!(
        git(&repos.root, &["log", "-1", "--format=%P"]),
        format!("{local} {incoming}")
    );
    assert_eq!(repos.upstream(), incoming);
    assert_eq!(app.repository().unwrap().ahead, 2);
    assert_eq!(app.tabs.current().unwrap().text, "upstream change\n");
    repos.fetch(&mut app, "gitSync");
    review(&mut app, PUSH);
    assert_eq!(repos.upstream(), incoming);
    approve(&mut app, &repos.root);
    repos.synced(&app, &merged);
}

#[test]
fn pull_rebase_keeps_local_commits_private_and_sync_rebase_pushes_only_after_review() {
    let temp = tempfile::tempdir().unwrap();
    let repos = Repos::new(temp.path());
    let local = repos.local_commit("local.txt");
    let first = repos.advance("first upstream change\n");
    let win = WindowApp::new();
    let mut app = repos.open(&win);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    repos.fetch(&mut app, "gitPullRebase");
    review(&mut app, "Rebase Branch");
    approve(&mut app, &repos.root);
    assert!(app.review.is_none());
    let private = tip(&repos.root, "HEAD");
    assert_ne!(private, local);
    assert_eq!(tip(&repos.root, "HEAD^"), first);
    assert_eq!(repos.upstream(), first);
    assert_eq!(app.repository().unwrap().ahead, 1);

    let second = repos.advance("second upstream change\n");
    repos.fetch(&mut app, "gitSyncRebase");
    review(&mut app, "Rebase Branch");
    approve(&mut app, &repos.root);
    review(&mut app, PUSH);
    let rewritten = tip(&repos.root, "HEAD");
    let body = app.ui.review.get_untracked();
    assert!(
        body.contains(&rewritten) && body.contains("local update"),
        "{body}"
    );
    assert!(!body.contains(&private));
    assert_ne!(rewritten, private);
    assert_eq!(git(&repos.root, &["log", "-1", "--format=%P"]), second);
    assert_eq!(
        git(&repos.root, &["show", "HEAD:local.txt"]),
        "local change"
    );
    assert_eq!(repos.upstream(), second);
    approve(&mut app, &repos.root);
    repos.synced(&app, &rewritten);
    assert_eq!(app.scm.history.as_ref().unwrap().head, rewritten);
    assert_eq!(app.tabs.current().unwrap().text, "second upstream change\n");
}

#[test]
fn a_push_review_is_invalid_after_switching_repositories_or_moving_the_remote() {
    let temp = tempfile::tempdir().unwrap();
    let repos = Repos::new(temp.path());
    let other = init(&repos.root.with_file_name("b"), "separate repository");
    let other_head = tip(&other, "HEAD");
    let local = repos.local_commit("local.txt");
    let win = WindowApp::new();
    let mut app = repos.open(&win);
    repos.fetch(&mut app, "gitSyncRebase");
    let stale = review(&mut app, PUSH);
    // The modal blocks clicks. Also exercise an external change of the
    // active worktree between review and approval, bypassing the modal.
    app.act(Action::Repository(app.scm.epoch, other.clone()))
        .unwrap();
    assert_eq!(app.repository().unwrap().root, repos.root);
    app.activate_repository(app.scm.epoch, &other).unwrap();
    assert!(app.act(Action::Review(stale, true)).is_err());
    choose(&mut app, &other);
    app.act(Action::Review(stale, true)).unwrap();
    settle(&mut app);
    assert_eq!(tip(&other, "HEAD"), other_head);
    assert_eq!(repos.upstream(), repos.base);

    choose(&mut app, &repos.root);
    repos.fetch(&mut app, "gitSync");
    let id = review(&mut app, PUSH);
    let moved = repos.advance("arrived during review\n");
    app.act(Action::Review(id, true)).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.error.get_untracked().is_empty());
    assert!(app.review.is_none());
    assert_eq!(repos.upstream(), moved);
    assert_eq!(tip(&repos.root, "HEAD"), local);
    assert_eq!(app.tabs.current().unwrap().text, "shared\n");
}

#[test]
fn dirty_edits_block_integration_and_resolving_a_conflict_does_not_resume_sync() {
    let temp = tempfile::tempdir().unwrap();
    let repos = Repos::new(temp.path());
    let original = repos.local_commit("same.txt");
    let upstream = repos.advance("peer change\n");
    let win = WindowApp::new();
    let mut app = repos.open(&win);
    repos.fetch(&mut app, "gitSyncRebase");
    let id = review(&mut app, "Rebase Branch");
    let (doc, editor) = app.active().unwrap();
    editor.insert(doc, "unsaved ");
    let error = app.act(Action::Review(id, true)).unwrap_err();
    assert!(error.contains("Save or close same.txt"), "{error}");
    assert_eq!(tip(&repos.root, "HEAD"), original);
    assert!(app.tabs.current().unwrap().text.contains("unsaved "));
    let (doc, editor) = app.active().unwrap();
    editor.undo(doc);
    assert!(!doc.dirty());

    repos.fetch(&mut app, "gitSyncRebase");
    let id = review(&mut app, "Rebase Branch");
    app.act(Action::Review(id, true)).unwrap();
    settle(&mut app);
    let error = app.ui.scm.error.get_untracked();
    assert!(error.to_lowercase().contains("conflict"), "{error}");
    assert!(app.review.is_none());
    assert_eq!(app.repository().unwrap().operation, Some(Kind::Rebase));
    assert_eq!(app.ui.scm.conflicts.get_untracked(), 1);
    assert_eq!(repos.upstream(), upstream);
    resolve_incoming(&mut app, "peer change\n", "local change\n");
    app.cmd("gitRebaseContinue").unwrap();
    review(&mut app, "Continue Rebase");
    approve(&mut app, &repos.root);
    assert!(app.review.is_none());
    assert_eq!(app.repository().unwrap().operation, None);
    assert_eq!(app.repository().unwrap().ahead, 1);
    assert_eq!(tip(&repos.root, "HEAD^"), upstream);
    assert_eq!(repos.upstream(), upstream);
}
