//! Local-only fixtures. No network server or user repository is involved.
use super::super::{
    git,
    tests::{commit, fixture},
};
use super::*;

fn run(root: &Path, args: &[&str]) -> String {
    git(root, args).unwrap().trim().to_owned()
}

fn tip(root: &Path, reference: &str) -> String {
    run(root, &["rev-parse", "--verify", reference])
}

fn absent(root: &Path, reference: &str) {
    assert!(run(root, &["for-each-ref", "--format=%(refname)", reference]).is_empty());
}

#[test]
fn exact_single_branch_mapping_restores_missing_tracking_and_pushes_only_that_branch() {
    let (temp, one, two) = fixture();
    let root = &dunce::canonicalize(one).unwrap();
    let bare = temp.path().join("shared.git");
    let original = tip(root, "HEAD");
    let source = "refs/heads/topic/ui";
    let track = "refs/remotes/origin/topic/ui";
    commit(&two, "incoming");
    let incoming = tip(&two, "HEAD");
    run(&two, &["tag", "--no-sign", "incoming-tag"]);
    run(
        &two,
        &[
            "push",
            "origin",
            "HEAD:refs/heads/topic/ui",
            "HEAD:refs/heads/other",
            "refs/tags/incoming-tag",
        ],
    );
    run(root, &["config", "branch.main.merge", source]);
    run(
        root,
        &[
            "config",
            "remote.origin.fetch",
            &format!("+{source}:{track}"),
        ],
    );
    run(root, &["config", "remote.origin.prune", "true"]);
    run(root, &["config", "remote.origin.tagOpt", "--tags"]);
    run(root, &["config", "push.followTags", "true"]);
    run(root, &["config", "push.autoSetupRemote", "true"]);
    run(
        root,
        &[
            "config",
            "remote.origin.push",
            "+refs/heads/main:refs/heads/other",
        ],
    );
    let ready = Upstream::inspect(root, "main", true).unwrap();
    assert!(ready.describe().contains(source));
    assert_eq!(ready.oid(), None);
    assert_eq!(ready.tracking(), track);
    absent(root, track);
    let fetched = ready.fetch(root).unwrap();
    assert!(ready.same_config(&fetched));
    assert_eq!(fetched.oid(), Some(incoming.as_str()));
    assert_eq!(tip(root, "HEAD"), original);
    assert_eq!(tip(root, "refs/remotes/origin/main"), original);
    absent(root, "refs/remotes/origin/other");
    absent(root, "refs/tags/incoming-tag");
    assert!(ready.fetch(root).is_err());
    run(root, &["merge", "--ff-only", track]);
    commit(root, "outgoing");
    let outgoing = tip(root, "HEAD");
    run(
        root,
        &[
            "tag",
            "--no-sign",
            "-a",
            "outgoing-tag",
            "-m",
            "never auto-push",
        ],
    );
    fetched.push(root, &outgoing).unwrap();
    assert_eq!(tip(&bare, source), outgoing);
    assert_eq!(tip(root, track), outgoing);
    assert_eq!(tip(&bare, "refs/heads/main"), original);
    assert_eq!(tip(&bare, "refs/heads/other"), incoming);
    assert_eq!(run(root, &["config", "branch.main.merge"]), source);
    absent(&bare, "refs/tags/outgoing-tag");
}

#[test]
fn push_rejects_local_or_remote_movement_even_if_it_would_still_fast_forward() {
    let (temp, one, two) = fixture();
    let root = &dunce::canonicalize(one).unwrap();
    let bare = temp.path().join("shared.git");
    let original = tip(root, "HEAD");
    commit(root, "middle");
    let middle = tip(root, "HEAD");
    run(root, &["push", "origin", "HEAD:refs/heads/preview"]);
    commit(root, "local");
    let local = tip(root, "HEAD");
    let ready = Upstream::inspect(root, "main", true).unwrap();
    assert!(ready.push(root, &middle).is_err());
    assert!(
        ready
            .push(&dunce::canonicalize(two).unwrap(), &local)
            .is_err()
    );
    run(root, &["update-ref", ready.tracking(), &middle, &original]);
    assert!(ready.push(root, &local).is_err());
    assert_eq!(tip(&bare, "refs/heads/main"), original);
    run(root, &["update-ref", ready.tracking(), &original, &middle]);
    run(
        &bare,
        &["update-ref", "refs/heads/main", &middle, &original],
    );
    assert_eq!(ready.push(root, &local).unwrap_err(), MOVED);
    assert_eq!(tip(&bare, "refs/heads/main"), middle);
    assert_eq!(tip(root, ready.tracking()), original);
}

#[test]
fn read_only_and_diverged_branches_cannot_push() {
    let (temp, one, two) = fixture();
    let root = &dunce::canonicalize(one).unwrap();
    commit(root, "local");
    let local = tip(root, "HEAD");
    let pull = Upstream::inspect(root, "main", false).unwrap();
    assert!(pull.push(root, &local).is_err());
    commit(&two, "remote");
    run(&two, &["push", "origin", "main"]);
    let remote = tip(&two, "HEAD");
    let updated = Upstream::inspect(root, "main", true)
        .unwrap()
        .fetch(root)
        .unwrap();
    assert_eq!(updated.oid(), Some(remote.as_str()));
    assert!(
        updated
            .push(root, &local)
            .unwrap_err()
            .contains("fast-forward")
    );
    assert_eq!(
        tip(&temp.path().join("shared.git"), "refs/heads/main"),
        remote
    );
    assert_eq!(tip(root, "HEAD"), local);
}

#[test]
fn refuses_symbolic_tracking_foreign_namespaces_wrong_push_remote_and_multiple_urls() {
    let (_temp, one, _) = fixture();
    let root = &dunce::canonicalize(one).unwrap();
    let tracking = "refs/remotes/origin/main";
    run(root, &["symbolic-ref", tracking, "refs/heads/main"]);
    assert!(Upstream::inspect(root, "main", true).is_err());
    run(root, &["symbolic-ref", "--delete", tracking]);
    run(
        root,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/heads/*",
        ],
    );
    assert!(Upstream::inspect(root, "main", false).is_err());
    run(
        root,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    run(root, &["config", "branch.main.pushRemote", "different"]);
    assert!(Upstream::inspect(root, "main", false).is_ok());
    assert!(Upstream::inspect(root, "main", true).is_err());
    run(root, &["config", "--unset", "branch.main.pushRemote"]);
    run(root, &["config", "remote.origin.mirror", "true"]);
    assert!(Upstream::inspect(root, "main", false).is_err());
    run(root, &["config", "remote.origin.mirror", "false"]);
    run(root, &["config", "remote.origin.pushurl", "../another.git"]);
    assert!(Upstream::inspect(root, "main", true).is_err());
    run(
        root,
        &["config", "--add", "remote.origin.url", "../second.git"],
    );
    assert!(Upstream::inspect(root, "main", false).is_err());
}

#[test]
fn inspect_is_local_and_redacts_credentials_while_noticing_same_display_changes() {
    let (_temp, one, _) = fixture();
    let root = &dunce::canonicalize(one).unwrap();
    run(
        root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://someone:secret@example.invalid/project?token=token1",
        ],
    );
    let old = Upstream::inspect(root, "main", true).unwrap();
    let description = old.describe();
    assert!(description.contains("https://example.invalid/project"));
    assert!(
        !description.contains("secret")
            && !description.contains("someone")
            && !description.contains("token1")
    );
    run(
        root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://someone:changed@example.invalid/project?token=token2",
        ],
    );
    let new = Upstream::inspect(root, "main", true).unwrap();
    assert_eq!(new.describe(), description);
    assert!(!new.same_config(&old));
    run(root, &["remote", "set-url", "origin", "../missing.git"]);
    assert!(old.fetch(root).is_err());
    let missing = Upstream::inspect(root, "main", true).unwrap();
    let error = missing.fetch(root).err().unwrap();
    assert!(!error.contains("missing.git"));
}
