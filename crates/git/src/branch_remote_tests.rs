use super::{
    tests::{commit, fixture, plan},
    *,
};
use std::path::PathBuf;
use tempfile::TempDir;

fn pair() -> (TempDir, PathBuf, PathBuf) {
    let (temp, one, two) = fixture();
    git(
        temp.path(),
        &[
            "-c",
            "core.hooksPath=disabled",
            "init",
            "--bare",
            "--initial-branch=main",
            "backup.git",
        ],
    )
    .unwrap();
    git(
        &temp.path().join("backup.git"),
        &["config", "--local", "core.hooksPath", "disabled"],
    )
    .unwrap();
    for repo in [&one, &two] {
        git(repo, &["remote", "add", "backup", "../backup.git"]).unwrap();
    }
    (
        temp,
        dunce::canonicalize(one).unwrap(),
        dunce::canonicalize(two).unwrap(),
    )
}

fn selected(root: &Path, op: RemoteOp, name: &str, branch: &str) -> Request {
    let row = remotes(root, op)
        .unwrap()
        .into_iter()
        .find(|r| r.name == name)
        .unwrap();
    assert!(row.problem.is_empty(), "{}", row.problem);
    Request::Remote(RemoteSpec {
        op,
        remote: row.name,
        url: row.url,
        branch: branch.to_owned(),
        tracked_oid: row
            .branches
            .iter()
            .find(|b| b.name == branch)
            .map(|b| b.oid.clone()),
    })
}

fn run(root: &Path, op: RemoteOp, branch: &str) -> Status {
    let ready = plan(root, selected(root, op, "backup", branch)).unwrap();
    apply(root, &ready).unwrap()
}

#[test]
fn explicit_push_fetch_fast_forward_and_publish_preserve_or_set_tracking() {
    let (temp, a, b) = pair();
    let original = status(&a).unwrap();
    let push = plan(&a, selected(&a, RemoteOp::Push, "backup", "main")).unwrap();
    assert!(!push.writing());
    assert!(push.describe(&a).contains("backup/main"));
    assert!(push.describe(&a).contains("Upstream unchanged"));
    assert_eq!(apply(&a, &push).unwrap().upstream, original.upstream);
    commit(&b, "fast-forward on backup");
    let newer = run(&b, RemoteOp::Push, "main");
    assert_eq!(newer.upstream, "origin/main");
    let fetched = run(&a, RemoteOp::Fetch, "");
    assert_eq!(fetched.head, original.head);
    let pull = plan(&a, selected(&a, RemoteOp::Pull, "backup", "main")).unwrap();
    assert!(pull.writing());
    let pulled = apply(&a, &pull).unwrap();
    assert_eq!(pulled.head, newer.head);
    assert_eq!(pulled.upstream, original.upstream);
    let original_tip = git(
        &temp.path().join("shared.git"),
        &["rev-parse", "refs/heads/main"],
    )
    .unwrap();
    assert_eq!(original_tip.trim(), original.head);
    assert!(plan(&a, selected(&a, RemoteOp::Publish, "backup", "feature/ui")).is_err());
    git(&a, &["checkout", "--no-track", "-b", "local-ui"]).unwrap();
    git(&a, &["config", "push.autoSetupRemote", "true"]).unwrap();
    assert!(run(&a, RemoteOp::Push, "feature/ui").upstream.is_empty());
    let publish = plan(&a, selected(&a, RemoteOp::Publish, "backup", "feature/ui")).unwrap();
    assert!(
        publish
            .describe(&a)
            .contains("set backup/feature/ui as upstream")
    );
    assert_eq!(apply(&a, &publish).unwrap().upstream, "backup/feature/ui");
    commit(&a, "ahead");
    commit(&b, "diverged");
    run(&b, RemoteOp::Push, "feature/ui");
    for op in [RemoteOp::Pull, RemoteOp::Push] {
        let ready = plan(&a, selected(&a, op, "backup", "feature/ui")).unwrap();
        assert!(apply(&a, &ready).is_err());
    }
}

#[test]
fn reviews_pin_repository_upstream_head_and_existing_or_missing_tracking_refs() {
    let (_temp, a, b) = pair();
    let request = selected(&a, RemoteOp::Pull, "backup", "new");
    let absent = plan(&a, request.clone()).unwrap();
    assert!(absent.describe(&a).contains("not tracked locally"));
    assert!(apply(&b, &absent).is_err());
    git(&a, &["update-ref", "refs/remotes/backup/new", "HEAD"]).unwrap();
    assert!(plan(&a, request).is_err());
    assert!(apply(&a, &absent).is_err());
    let existing = plan(&a, selected(&a, RemoteOp::Push, "backup", "new")).unwrap();
    let fetch = plan(&a, selected(&a, RemoteOp::Fetch, "backup", "")).unwrap();
    git(&a, &["update-ref", "-d", "refs/remotes/backup/new"]).unwrap();
    assert!(apply(&a, &existing).is_err());
    assert!(apply(&a, &fetch).is_err());
    let fresh = plan(&a, selected(&a, RemoteOp::Push, "backup", "new")).unwrap();
    git(&a, &["config", "branch.main.merge", "refs/heads/different"]).unwrap();
    assert!(apply(&a, &fresh).is_err());
    git(&a, &["config", "branch.main.merge", "refs/heads/main"]).unwrap();
    commit(&a, "changed head");
    assert!(apply(&a, &fresh).is_err());
    assert!(remotes(&a.join(".git"), RemoteOp::Pull).is_err());
}

#[test]
fn longest_remote_prefix_owns_only_direct_tracking_refs_and_parent_fetch_excludes_nested_namespace()
{
    let (_temp, a, _) = pair();
    // Recent Git versions reject newly added overlapping names. Older
    // repositories can still contain both entries in their local config.
    git(
        &a,
        &[
            "config",
            "--local",
            "remote.origin/team.url",
            "../backup.git",
        ],
    )
    .unwrap();
    git(
        &a,
        &[
            "config",
            "--local",
            "remote.origin/team.fetch",
            "+refs/heads/*:refs/remotes/origin/team/*",
        ],
    )
    .unwrap();
    git(
        &a,
        &["update-ref", "refs/remotes/origin/team/topic/ui", "HEAD"],
    )
    .unwrap();
    git(&a, &["branch", "--no-track", "origin/team/topic/ui"]).unwrap();
    git(
        &a,
        &[
            "symbolic-ref",
            "refs/remotes/origin/team/alias",
            "refs/remotes/origin/team/topic/ui",
        ],
    )
    .unwrap();
    git(
        &a,
        &[
            "symbolic-ref",
            "refs/remotes/origin/team/HEAD",
            "refs/remotes/origin/team/topic/ui",
        ],
    )
    .unwrap();
    let before = status(&a).unwrap().head;
    let list = remotes(&a, RemoteOp::Fetch).unwrap();
    let child = list.iter().find(|r| r.name == "origin/team").unwrap();
    assert_eq!(child.branches.len(), 1);
    assert_eq!(child.branches[0].name, "topic/ui");
    assert!(child.branches[0].remote);
    assert_eq!(child.branches[0].oid, before);
    assert!(
        list.iter()
            .find(|r| r.name == "origin")
            .unwrap()
            .branches
            .iter()
            .all(|b| !b.name.starts_with("team/"))
    );
    assert!(plan(&a, selected(&a, RemoteOp::Push, "origin", "team/topic/ui")).is_err());
    assert!(plan(&a, selected(&a, RemoteOp::Pull, "origin/team", "alias")).is_err());
    commit(&a, "new remote update");
    // Push via a path so Git cannot opportunistically update origin's refs.
    git(
        &a,
        &[
            "push",
            "../shared.git",
            "HEAD:refs/heads/team/topic/ui",
            "HEAD:refs/heads/test-branch",
        ],
    )
    .unwrap();
    let fetch = plan(&a, selected(&a, RemoteOp::Fetch, "origin", "")).unwrap();
    apply(&a, &fetch).unwrap();
    assert_eq!(
        git(&a, &["rev-parse", "refs/remotes/origin/team/topic/ui"])
            .unwrap()
            .trim(),
        before
    );
    assert_eq!(
        git(&a, &["rev-parse", "refs/remotes/origin/test-branch"])
            .unwrap()
            .trim(),
        status(&a).unwrap().head
    );
}

#[test]
fn picker_is_local_directional_and_credentials_are_private_even_on_errors() {
    let (_temp, a, _) = pair();
    let fetch_url = "https://user:fetch_secret@fetch.invalid/x?token=query_secret";
    let push_url = "https://user:push_secret@push.invalid/y#fragment_secret";
    git(&a, &["remote", "set-url", "backup", fetch_url]).unwrap();
    git(&a, &["remote", "set-url", "--push", "backup", push_url]).unwrap();
    for (op, url) in [
        (RemoteOp::Pull, "https://fetch.invalid/x"),
        (RemoteOp::Push, "https://push.invalid/y"),
    ] {
        let picker = remotes(&a, op).unwrap();
        assert!(!format!("{picker:?}").contains("_secret"));
        let row = picker.iter().find(|r| r.name == "backup").unwrap();
        assert_eq!(row.url, url);
        let ready = plan(&a, selected(&a, op, "backup", "main")).unwrap();
        let detail = ready.describe(&a);
        assert!(detail.contains(url) && !detail.contains("_secret"));
        assert!(!remote::failure(&ready, push_url).contains("_secret"));
    }
    let ready = plan(&a, selected(&a, RemoteOp::Push, "backup", "main")).unwrap();
    git(
        &a,
        &[
            "remote",
            "set-url",
            "--push",
            "backup",
            "https://user:other_secret@push.invalid/y",
        ],
    )
    .unwrap();
    // Check the private re-review directly. No test contacts a network URL.
    let again = plan(&a, ready.request.clone()).unwrap();
    assert!(ready != again);
    git(
        &a,
        &["remote", "set-url", "--add", "--push", "backup", push_url],
    )
    .unwrap();
    let rejected = remotes(&a, RemoteOp::Push)
        .unwrap()
        .into_iter()
        .find(|r| r.name == "backup")
        .unwrap();
    assert!(rejected.url.is_empty() && !rejected.problem.is_empty());
    assert!(!rejected.problem.contains("_secret"));
    assert!(plan(&a, ready.request).is_err());
    git(&a, &["config", "remote.backup.mirror", "true"]).unwrap();
    assert!(
        !remotes(&a, RemoteOp::Fetch)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "backup")
            .unwrap()
            .problem
            .is_empty()
    );
}
