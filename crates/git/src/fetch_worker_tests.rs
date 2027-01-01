//! Only private, temporary repositories are contacted by these tests.
use super::super::super::{
    git,
    tests::{commit, fixture},
};
use super::*;
use crate::RemoteSpec;
use std::sync::{Arc, Mutex};

fn plan(root: &Path, request: Request) -> Result<Plan, String> {
    let now = remote::status(root)?;
    prepare(root, &request, &now.branch, &now.head)
}

fn prune(root: &Path) -> Request {
    let origin = remote::list(root, RemoteOp::Fetch)
        .unwrap()
        .into_iter()
        .find(|r| r.name == "origin")
        .unwrap();
    Request::Prune(RemoteSpec {
        remote: origin.name,
        url: origin.url,
        op: RemoteOp::Fetch,
        tracked_oid: None,
        branch: String::new(),
    })
}

fn cleanup(root: &Path) -> Plan {
    let plan = plan(root, prune(root)).unwrap();
    assert_eq!(plan.title(), "Fetch and Prune");
    assert_eq!(plan.candidates().count(), 0);
    let (_, report) = execute(root, &plan, &Control::default()).unwrap();
    assert_eq!(
        report.entries[0].kind,
        ResultKind::Fetched,
        "{:?}",
        report.entries
    );
    report.prune.unwrap()
}

fn present(root: &Path, reference: &str) -> bool {
    git(root, &["show-ref", "--verify", "--quiet", reference]).is_ok()
}

fn single(root: &Path, branch: &str) -> RemoteSpec {
    let origin = remote::list(root, RemoteOp::Fetch)
        .unwrap()
        .into_iter()
        .find(|r| r.name == "origin")
        .unwrap();
    let tracked_oid = origin
        .branches
        .iter()
        .find(|row| row.name == branch)
        .map(|row| row.oid.clone());
    RemoteSpec {
        op: RemoteOp::Fetch,
        remote: origin.name,
        url: origin.url,
        branch: branch.into(),
        tracked_oid,
    }
}

fn one_result(root: &Path, ready: &Plan, control: &Control) -> Entry {
    let (_, mut report) = execute(root, ready, control).unwrap();
    assert!(report.prune.is_none() && report.removed.is_empty());
    assert_eq!(report.entries.len(), 1);
    let result = report.entries.pop().unwrap();
    assert_eq!(result.remote, "origin");
    result
}

#[test]
fn branch_fetch_is_exact_while_dirty_and_reports_created_unchanged_and_moved_tips() {
    let (_temp, one, two) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    let local = git(&a, &["rev-parse", "HEAD"]).unwrap();
    git(&a, &["branch", "--no-track", "topic/ui", "HEAD"]).unwrap();
    git(&a, &["update-ref", "refs/remotes/origin/stale", "HEAD"]).unwrap();
    git(&a, &["config", "fetch.prune", "true"]).unwrap();
    git(&a, &["config", "remote.origin.tagOpt", "--tags"]).unwrap();
    git(&a, &["config", "remote.origin.followRemoteHEAD", "always"]).unwrap();
    git(&a, &["config", "remote.origin.skipFetchAll", "true"]).unwrap();
    git(
        &a,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/stale",
        ],
    )
    .unwrap();
    std::fs::write(a.join("sample.txt"), "my edits").unwrap();
    commit(&two, "new tip");
    git(&two, &["tag", "--no-sign", "topic/ui"]).unwrap();
    git(
        &two,
        &[
            "push",
            "origin",
            "HEAD:refs/heads/topic/ui",
            "HEAD:refs/heads/other",
            "HEAD:refs/heads/main",
            "refs/tags/topic/ui",
        ],
    )
    .unwrap();
    let ready = plan(&a, Request::Branch(single(&a, "topic/ui"))).unwrap();
    assert_eq!(ready.title(), "Fetch Branch");
    let description = ready.describe();
    let tracking = "refs/remotes/origin/topic/ui";
    assert!(description.contains(tracking) && description.contains("refs/heads/topic/ui"));
    assert!(!present(&a, tracking));
    let first = one_result(&a, &ready, &Control::default());
    assert_eq!(first.kind, ResultKind::Fetched, "{first:?}");
    assert!(first.detail.contains("Created"));
    let old = git(&two, &["rev-parse", "HEAD"]).unwrap();
    assert_eq!(git(&a, &["rev-parse", tracking]).unwrap(), old);
    assert!(execute(&a, &ready, &Control::default()).is_err());
    let ready = plan(&a, Request::Branch(single(&a, "topic/ui"))).unwrap();
    assert!(ready.describe().contains(short(&old)));
    assert!(
        one_result(&a, &ready, &Control::default())
            .detail
            .contains("Unchanged")
    );
    commit(&two, "updated tip");
    git(&two, &["push", "origin", "HEAD:refs/heads/topic/ui"]).unwrap();
    let new = git(&two, &["rev-parse", "HEAD"]).unwrap();
    let updated = one_result(&a, &ready, &Control::default());
    assert_eq!(updated.kind, ResultKind::Fetched, "{updated:?}");
    assert!(updated.detail.contains(short(&old)) && updated.detail.contains(short(&new)));
    assert_eq!(git(&a, &["rev-parse", tracking]).unwrap(), new);
    assert!(!present(&a, "refs/remotes/origin/other"));
    assert!(!present(&a, "refs/tags/topic/ui"));
    for unchanged in [
        "HEAD",
        "refs/heads/topic/ui",
        "refs/remotes/origin/main",
        "refs/remotes/origin/stale",
    ] {
        assert_eq!(git(&a, &["rev-parse", unchanged]).unwrap(), local);
    }
    assert_eq!(
        git(&a, &["symbolic-ref", "refs/remotes/origin/HEAD"])
            .unwrap()
            .trim(),
        "refs/remotes/origin/stale"
    );
    assert_eq!(
        git(&a, &["config", "branch.main.merge"]).unwrap().trim(),
        "refs/heads/main"
    );
    assert_eq!(
        std::fs::read_to_string(a.join("sample.txt")).unwrap(),
        "my edits"
    );
}

#[test]
fn branch_selection_rejects_aliases_invalid_names_and_changed_metadata() {
    let (_temp, one, _) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    let mut spec = single(&a, "main");
    spec.tracked_oid = None;
    assert!(plan(&a, Request::Branch(spec.clone())).is_err());
    for name in [
        "",
        "HEAD",
        "refs/heads/other",
        "-q",
        "topic..name",
        "topic:bad",
        "topic/*",
        "main/new",
        "Main",
    ] {
        spec.branch = name.into();
        assert!(plan(&a, Request::Branch(spec.clone())).is_err(), "{name}");
    }
    git(
        &a,
        &[
            "symbolic-ref",
            "refs/remotes/origin/alias",
            "refs/heads/main",
        ],
    )
    .unwrap();
    git(
        &a,
        &[
            "symbolic-ref",
            "refs/remotes/origin/dangling",
            "refs/heads/missing",
        ],
    )
    .unwrap();
    for name in ["alias", "dangling"] {
        assert!(plan(&a, Request::Branch(single(&a, name))).is_err());
    }
    git(
        &a,
        &[
            "remote",
            "set-url",
            "origin",
            "https://name:pw@example.invalid/a?auth=secret",
        ],
    )
    .unwrap();
    let ready = plan(&a, Request::Branch(single(&a, "main"))).unwrap();
    assert!(!ready.describe().contains("name:pw") && !ready.describe().contains("secret"));
    git(&a, &["remote", "set-url", "origin", "../shared.git"]).unwrap();
    assert!(execute(&a, &ready, &Control::default()).is_err());
    git(
        &a,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/heads/*",
        ],
    )
    .unwrap();
    assert!(plan(&a, Request::Branch(single(&a, "main"))).is_err());
}

#[test]
fn branch_failure_and_interruption_keep_tracking_refs_intact() {
    let (temp, one, _) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    git(&a, &["update-ref", "refs/remotes/origin/old", "HEAD"]).unwrap();
    let ready = plan(&a, Request::Branch(single(&a, "old"))).unwrap();
    let missing = one_result(&a, &ready, &Control::default());
    assert_eq!(missing.kind, ResultKind::Failed);
    assert!(missing.detail.contains("not found"));
    assert!(present(&a, "refs/remotes/origin/old"));
    git(
        &temp.path().join("shared.git"),
        &["branch", "fresh", "main"],
    )
    .unwrap();
    let ready = plan(&a, Request::Branch(single(&a, "fresh"))).unwrap();
    let tracking = "refs/remotes/origin/fresh";
    let cancel = Control::default();
    cancel.cancel();
    assert_eq!(one_result(&a, &ready, &cancel).kind, ResultKind::Cancelled);
    assert!(!present(&a, tracking));
    // Replace the absent destination with a dangling symref while the
    // fetch is running. for-each-ref alone cannot see this change.
    let repo = a.clone();
    let control = Control::new(move |message| {
        if message.contains(tracking) {
            git(&repo, &["symbolic-ref", tracking, "refs/heads/unborn"]).unwrap();
        }
    });
    assert_eq!(one_result(&a, &ready, &control).kind, ResultKind::Failed);
    assert_eq!(
        git(&a, &["symbolic-ref", tracking]).unwrap().trim(),
        "refs/heads/unborn"
    );
    assert!(!present(&a, "refs/heads/unborn"));
    git(&a, &["remote", "set-url", "origin", "../missing.git"]).unwrap();
    let ready = plan(&a, Request::Branch(single(&a, "old"))).unwrap();
    let unavailable = one_result(&a, &ready, &Control::default());
    assert_eq!(unavailable.kind, ResultKind::Failed);
    assert!(!unavailable.detail.contains("missing.git"));
    assert!(present(&a, "refs/remotes/origin/old"));
}

#[test]
fn batch_continues_after_failure_and_excludes_tags_submodules_head_and_pruning() {
    let (_temp, one, two) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    let initial = git(&a, &["rev-parse", "HEAD"]).unwrap();
    git(&a, &["remote", "add", "bad", "../missing.git"]).unwrap();
    for (name, key) in [("later", "skipDefaultUpdate"), ("paused", "skipFetchAll")] {
        git(&a, &["remote", "add", name, "../shared.git"]).unwrap();
        git(&a, &["config", &format!("remote.{name}.{key}"), "true"]).unwrap();
    }
    git(&a, &["update-ref", "refs/remotes/origin/old", "HEAD"]).unwrap();
    git(
        &a,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/old",
        ],
    )
    .unwrap();
    git(&a, &["config", "remote.origin.followRemoteHEAD", "always"]).unwrap();
    for key in [
        "fetch.prune",
        "fetch.pruneTags",
        "remote.origin.prune",
        "remote.origin.pruneTags",
    ] {
        git(&a, &["config", key, "true"]).unwrap();
    }
    git(&a, &["config", "remote.origin.tagOpt", "--tags"]).unwrap();
    git(&a, &["tag", "--no-sign", "keep"]).unwrap();
    commit(&two, "new");
    git(&two, &["tag", "--no-sign", "foreign"]).unwrap();
    git(
        &two,
        &["push", "origin", "refs/heads/main", "refs/tags/foreign"],
    )
    .unwrap();
    let ready = plan(&a, Request::All).unwrap();
    assert_eq!(ready.title(), "Fetch All");
    assert_eq!(ready.root(), a.as_path());
    assert!(ready.describe().contains("skipDefaultUpdate"));
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sink = messages.clone();
    let control = Control::new(move |s| sink.lock().unwrap().push(s));
    let (_, report) = execute(&a, &ready, &control).unwrap();
    assert!(report.prune.is_none());
    assert_eq!(
        report
            .entries
            .iter()
            .map(|e| (e.remote.as_str(), e.kind))
            .collect::<Vec<_>>(),
        [
            ("bad", ResultKind::Failed),
            ("later", ResultKind::Skipped),
            ("origin", ResultKind::Fetched),
            ("paused", ResultKind::Skipped)
        ]
    );
    assert!(
        messages
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.contains("origin"))
    );
    assert_eq!(
        git(&a, &["rev-parse", "refs/remotes/origin/main"]).unwrap(),
        git(&two, &["rev-parse", "HEAD"]).unwrap()
    );
    assert_eq!(git(&a, &["rev-parse", "HEAD"]).unwrap(), initial);
    assert!(present(&a, "refs/remotes/origin/old"));
    assert_eq!(
        git(&a, &["symbolic-ref", "refs/remotes/origin/HEAD"])
            .unwrap()
            .trim(),
        "refs/remotes/origin/old"
    );
    assert!(present(&a, "refs/tags/keep"));
    assert!(!present(&a, "refs/tags/foreign"));
    assert!(!present(&a, "refs/remotes/later/main"));
    assert!(!present(&a, "refs/remotes/paused/main"));
}

#[test]
fn all_skipped_credentials_and_changed_config() {
    let (_temp, one, _) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    git(&a, &["config", "remote.origin.skipFetchAll", "on"]).unwrap();
    git(
        &a,
        &[
            "remote",
            "set-url",
            "origin",
            "https://joe:secret@example.invalid/project?token=hidden",
        ],
    )
    .unwrap();
    let ready = plan(&a, Request::All).unwrap();
    let text = ready.describe();
    assert!(text.contains("Nothing will be fetched"));
    assert!(!text.contains("secret") && !text.contains("hidden"));
    let (_, report) = execute(&a, &ready, &Control::default()).unwrap();
    assert_eq!(report.entries[0].kind, ResultKind::Skipped);
    git(
        &a,
        &[
            "remote",
            "set-url",
            "origin",
            "https://joe:changed@example.invalid/project",
        ],
    )
    .unwrap();
    assert!(execute(&a, &ready, &Control::default()).is_err());
}

#[test]
fn clean_only_reviewed_direct_refs_and_preserve_local_upstreams() {
    let (temp, one, _) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    git(
        temp.path(),
        &[
            "-c",
            "core.hooksPath=disabled",
            "init",
            "--bare",
            "--initial-branch=main",
            "second.git",
        ],
    )
    .unwrap();
    git(&a, &["remote", "add", "second", "../second.git"]).unwrap();
    git(&a, &["config", "fetch.prune", "true"]).unwrap();
    for reference in [
        "refs/remotes/origin/old",
        "refs/remotes/second/old",
        "refs/remotes/origin/alias-target",
        "refs/tags/old",
    ] {
        git(&a, &["update-ref", reference, "HEAD"]).unwrap();
    }
    git(
        &a,
        &[
            "symbolic-ref",
            "refs/remotes/origin/alias",
            "refs/remotes/origin/alias-target",
        ],
    )
    .unwrap();
    git(
        &a,
        &["branch", "--track", "side", "refs/remotes/origin/old"],
    )
    .unwrap();
    let ready = cleanup(&a);
    assert_eq!(ready.title(), "Prune Tracking Branches");
    assert_eq!(
        ready.candidates().collect::<Vec<_>>(),
        ["refs/remotes/origin/old"]
    );
    assert!(ready.describe().contains("Upstream for side"));
    assert!(ready.describe().contains("remove 1 stale tracking branch."));
    let old = "refs/remotes/origin/old";
    let control = Control::default();
    control.cancel();
    let (_, report) = execute(&a, &ready, &control).unwrap();
    assert_eq!(report.entries[0].kind, ResultKind::Cancelled);
    assert!(present(&a, old));
    let (_, report) = execute(&a, &ready, &Control::default()).unwrap();
    assert_eq!(report.entries[0].kind, ResultKind::Pruned);
    assert_eq!(report.entries[0].detail, "Removed 1 stale tracking branch.");
    assert_eq!(report.removed, [old]);
    assert!(!present(&a, old));
    for reference in [
        "refs/remotes/origin/main",
        "refs/remotes/second/old",
        "refs/remotes/origin/alias",
        "refs/remotes/origin/alias-target",
        "refs/tags/old",
        "refs/heads/side",
    ] {
        assert!(present(&a, reference), "{reference}");
    }
    assert_eq!(
        git(&a, &["config", "branch.side.merge"]).unwrap().trim(),
        "refs/heads/old"
    );
    assert!(execute(&a, &ready, &Control::default()).is_err());
}

#[test]
fn changes_to_either_side_abort_the_whole_review() {
    let (temp, one, two) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    let bare = temp.path().join("shared.git");
    let first = "refs/remotes/origin/first";
    let second = "refs/remotes/origin/second";
    for reference in [first, second] {
        git(&a, &["update-ref", reference, "HEAD"]).unwrap();
    }
    let ready = cleanup(&a);
    assert_eq!(ready.candidates().count(), 2);
    assert!(
        execute(
            &dunce::canonicalize(two).unwrap(),
            &ready,
            &Control::default()
        )
        .is_err()
    );
    git(&bare, &["branch", "second", "main"]).unwrap();
    assert!(execute(&a, &ready, &Control::default()).is_err());
    assert!(present(&a, first) && present(&a, second));
    git(&bare, &["branch", "-D", "second"]).unwrap();
    git(&a, &["symbolic-ref", second, "refs/heads/main"]).unwrap();
    assert!(execute(&a, &ready, &Control::default()).is_err());
    assert!(present(&a, first) && present(&a, "refs/heads/main"));
    git(&a, &["update-ref", "--no-deref", second, "HEAD"]).unwrap();
    git(&a, &["switch", "-c", "changed-head"]).unwrap();
    assert!(execute(&a, &ready, &Control::default()).is_err());
    assert!(present(&a, first) && present(&a, second));
}

#[test]
fn changed_batch_keeps_completed_outcomes_and_stops_before_the_next_fetch() {
    let (_temp, one, _) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    for name in ["a", "b", "c"] {
        git(&a, &["remote", "add", name, "../shared.git"]).unwrap();
    }
    let ready = plan(&a, Request::All).unwrap();
    let repo = a.clone();
    let control = Control::new(move |text| {
        if text.starts_with("Fetching b ") {
            git(&repo, &["config", "remote.c.skipFetchAll", "true"]).unwrap();
        }
    });
    let (_, report) = execute(&a, &ready, &control).unwrap();
    assert_eq!(
        report.entries.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [
            ResultKind::Fetched,
            ResultKind::Failed,
            ResultKind::Skipped,
            ResultKind::Skipped
        ]
    );
    assert!(present(&a, "refs/remotes/a/main"));
    assert!(!present(&a, "refs/remotes/b/main"));
    assert!(!present(&a, "refs/remotes/c/main"));
}

#[test]
fn no_writes_on_cancellation_and_no_pruning_nonstandard_or_shared_mappings() {
    let (_temp, one, _) = fixture();
    let a = dunce::canonicalize(one).unwrap();
    git(&a, &["remote", "add", "backup", "../shared.git"]).unwrap();
    let control = Control::default();
    control.cancel();
    let (_, report) = execute(&a, &plan(&a, Request::All).unwrap(), &control).unwrap();
    assert!(
        report
            .entries
            .iter()
            .all(|e| e.kind == ResultKind::Cancelled)
    );
    assert!(!present(&a, "refs/remotes/backup/main"));
    git(
        &a,
        &[
            "config",
            "remote.backup.fetch",
            "+refs/heads/*:refs/remotes/origin/special/*",
        ],
    )
    .unwrap();
    assert!(plan(&a, prune(&a)).is_err());
    git(
        &a,
        &["config", "remote.origin.fetch", "+refs/heads/*:refs/tags/*"],
    )
    .unwrap();
    assert!(plan(&a, prune(&a)).is_err());
}
