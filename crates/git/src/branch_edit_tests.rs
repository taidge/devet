use super::{
    tests::{commit, fixture, plan},
    *,
};
use crate::{RefSource, history};
use std::{fs, path::PathBuf};
use tempfile::TempDir;

fn pair() -> (TempDir, PathBuf, PathBuf) {
    let (tmp, root, peer) = fixture();
    (
        tmp,
        dunce::canonicalize(root).unwrap(),
        dunce::canonicalize(peer).unwrap(),
    )
}
fn selected(root: &Path, id: &str) -> Reference {
    history::references(root)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
        .unwrap()
}
fn from(source: RefSource, name: &str) -> Request {
    Request::Edit(RefEdit::BranchFrom {
        source,
        name: name.into(),
    })
}
fn rename(source: &Reference, name: &str) -> Request {
    Request::Edit(RefEdit::Rename {
        source: source.clone(),
        name: name.into(),
    })
}
fn tag(source: &Reference, name: &str, message: &str) -> Request {
    Request::Edit(RefEdit::CreateTag {
        source: RefSource::Reference(source.clone()),
        name: name.into(),
        message: message.into(),
    })
}
fn delete(tag: &Reference) -> Request {
    Request::Edit(RefEdit::DeleteTag(tag.clone()))
}
fn execute(root: &Path, request: Request) -> Status {
    apply(root, &plan(root, request).unwrap()).unwrap()
}

fn detach(source: RefSource) -> Request {
    Request::Edit(RefEdit::CheckoutDetached(source))
}

#[test]
fn returning_after_two_detached_checkouts_uses_worktree_history_without_cached_state() {
    let (_tmp, root, _) = pair();
    let first = status(&root).unwrap().head;
    commit(&root, "second");
    let second = status(&root).unwrap().head;
    let ready = plan(&root, detach(RefSource::Commit(first.clone()))).unwrap();
    assert!(ready.writing());
    assert_eq!(apply(&root, &ready).unwrap().head, first);
    let current = execute(&root, detach(RefSource::Commit(second.clone())));
    assert!(current.branch.starts_with("Detached · "));
    assert_eq!(edits::previous(&root).unwrap(), "main");
    assert!(prepare_return(&root, &current.branch, &current.head, Some("removed")).is_err());
    let back = prepare_return(&root, &current.branch, &current.head, None).unwrap();
    let restored = apply(&root, &back).unwrap();
    assert_eq!(restored.head, second);
    assert_eq!(restored.branch, "main");
}

#[test]
fn detached_checkout_checks_tag_object_and_retains_unreferenced_work() {
    let (_tmp, root, _) = pair();
    let first = status(&root).unwrap().head;
    git(&root, &["tag", "--no-sign", "-a", "snap", "-m", "first"]).unwrap();
    commit(&root, "second");
    let snapshot = || detach(RefSource::Reference(selected(&root, "refs/tags/snap")));
    let ready = plan(&root, snapshot()).unwrap();
    git(
        &root,
        &["tag", "--no-sign", "-fa", "snap", "-m", "replaced", &first],
    )
    .unwrap();
    assert!(apply(&root, &ready).is_err());
    let ready = plan(&root, snapshot()).unwrap();
    fs::write(root.join("dirty"), "pending").unwrap();
    assert!(apply(&root, &ready).is_err());
    fs::remove_file(root.join("dirty")).unwrap();
    assert_eq!(apply(&root, &ready).unwrap().head, first);
    commit(&root, "detached work");
    let current = status(&root).unwrap();
    let back = || prepare_return(&root, &current.branch, &current.head, Some("main"));
    assert!(plan(&root, snapshot()).is_err());
    assert!(plan(&root, from(RefSource::Commit(first), "other")).is_err());
    assert!(back().is_err());
    git(&root, &["tag", "--no-sign", "keep"]).unwrap();
    assert_eq!(apply(&root, &back().unwrap()).unwrap().branch, "main");
    assert_eq!(selected(&root, "refs/tags/keep").oid, current.head);
}

#[test]
fn object_prefix_ignores_identically_named_refs_and_never_accepts_revision_syntax() {
    let (_tmp, root, _) = pair();
    let old = status(&root).unwrap().head;
    commit(&root, "second");
    let hex = &old[..10];
    git(&root, &["branch", hex]).unwrap();
    git(&root, &["tag", "--no-sign", hex]).unwrap();
    git(&root, &["config", "branch.autoSetupMerge", "always"]).unwrap();
    let tree = git(&root, &["rev-parse", "HEAD^{tree}"]).unwrap();
    for bad in [
        &old[..6],
        "123456z",
        "--all",
        "HEAD~1",
        "main",
        "deadbeef^{commit}",
        tree.trim(),
    ] {
        assert!(plan(&root, from(RefSource::Commit(bad.into()), "should-fail")).is_err());
    }
    execute(
        &root,
        Request::Edit(RefEdit::CreateTag {
            source: RefSource::Commit(hex.into()),
            name: "at-start".into(),
            message: String::new(),
        }),
    );
    assert_eq!(selected(&root, "refs/tags/at-start").oid, old);
    let ready = plan(
        &root,
        from(RefSource::Commit(hex.to_uppercase()), "topic/old"),
    )
    .unwrap();
    assert!(ready.writing());
    assert!(matches!(ready.edit(), Some(RefEdit::BranchFrom { .. })));
    assert!(ready.describe(&root).contains(&old));
    let result = apply(&root, &ready).unwrap();
    assert_eq!(result.branch, "topic/old");
    assert_eq!(result.head, old);
    assert!(result.upstream.is_empty());
    assert_eq!(
        fs::read_to_string(root.join("sample.txt")).unwrap(),
        "initial"
    );
}

#[test]
fn reference_branch_checkout_rechecks_worktree_head_and_exact_source() {
    let (_tmp, root, peer) = pair();
    let origin = selected(&root, "refs/remotes/origin/main");
    let request = from(RefSource::Reference(origin.clone()), "tracking-free");
    let ready = plan(&root, request.clone()).unwrap();
    assert!(ready.describe(&root).contains("refs/remotes/origin/main"));
    assert!(apply(&peer, &ready).is_err());
    fs::write(root.join("dirty"), "dirty").unwrap();
    assert!(plan(&root, request.clone()).is_err());
    assert!(apply(&root, &ready).is_err());
    fs::remove_file(root.join("dirty")).unwrap();
    commit(&root, "change head");
    assert!(apply(&root, &ready).is_err());
    let ready = plan(&root, request.clone()).unwrap();
    git(&root, &["update-ref", &origin.id, "HEAD"]).unwrap();
    assert!(apply(&root, &ready).is_err());
    assert!(plan(&root, request).is_err());
    let mut forged = selected(&root, &origin.id);
    forged.kind = RefKind::Local;
    assert!(plan(&root, from(RefSource::Reference(forged), "forged")).is_err());
    let branch = execute(
        &root,
        from(
            RefSource::Reference(selected(&root, &origin.id)),
            "from-remote",
        ),
    );
    assert_eq!(branch.branch, "from-remote");
    assert!(branch.upstream.is_empty());
}

#[test]
fn local_rename_preserves_upstream_and_checks_worktree_occupancy_on_both_passes() {
    let (_tmp, root, _) = pair();
    let main = selected(&root, "refs/heads/main");
    let remote = selected(&root, "refs/remotes/origin/main");
    assert!(plan(&root, rename(&remote, "bad")).is_err());
    assert!(plan(&root, rename(&main, "main")).is_err());
    let renamed = execute(&root, rename(&main, "新/main"));
    assert_eq!(renamed.upstream, "origin/main");
    assert_eq!(renamed.branch, "新/main");
    git(&root, &["branch", "--track", "side", "origin/main"]).unwrap();
    let side = selected(&root, "refs/heads/side");
    let stale = plan(&root, rename(&side, "side2")).unwrap();
    git(&root, &["config", "branch.side.merge", "refs/heads/other"]).unwrap();
    assert!(apply(&root, &stale).is_err());
    git(&root, &["config", "branch.side.merge", "refs/heads/main"]).unwrap();
    let result = execute(&root, rename(&side, "side2"));
    assert_eq!(result.branch, renamed.branch);
    assert_eq!(
        config(&root, "branch.side2.merge").unwrap().as_deref(),
        Some("refs/heads/main")
    );
    let occupied = selected(&root, "refs/heads/side2");
    let request = rename(&occupied, "no-move");
    let ready = plan(&root, request.clone()).unwrap();
    assert!(!ready.writing());
    git(&root, &["worktree", "add", "../linked", "side2"]).unwrap();
    assert!(plan(&root, request).is_err());
    assert!(apply(&root, &ready).is_err());
    assert_eq!(selected(&root, &occupied.id), occupied);
}

#[test]
fn lightweight_and_annotated_tags_are_unsigned_local_and_guard_the_raw_tag_object() {
    let (_tmp, root, _) = pair();
    let main = selected(&root, "refs/heads/main");
    git(&root, &["config", "tag.gpgSign", "true"]).unwrap();
    git(&root, &["config", "tag.forceSignAnnotated", "true"]).unwrap();
    execute(&root, tag(&main, "main", ""));
    let light = selected(&root, "refs/tags/main");
    assert_eq!(light.oid, main.oid);
    assert_eq!(
        git(&root, &["cat-file", "-t", &light.id]).unwrap().trim(),
        "commit"
    );
    assert!(plan(&root, tag(&main, "main", "overwrite")).is_err());
    assert!(plan(&root, delete(&main)).is_err());
    execute(&root, delete(&light));
    assert_eq!(selected(&root, &main.id), main);
    let message = "--force\n# 发布原文\n";
    execute(&root, tag(&main, "main", message));
    let annotated = selected(&root, &light.id);
    let raw = git(&root, &["rev-parse", &annotated.id]).unwrap();
    assert_ne!(raw.trim(), main.oid);
    let object = git(&root, &["cat-file", "tag", &annotated.id]).unwrap();
    assert!(object.ends_with(message));
    assert!(!object.contains("BEGIN PGP SIGNATURE"));
    let removal = plan(&root, delete(&annotated)).unwrap();
    let create = plan(
        &root,
        from(RefSource::Reference(annotated.clone()), "from-tag"),
    )
    .unwrap();
    assert!(removal.describe(&root).contains(raw.trim()));
    assert!(removal.describe(&root).contains(&annotated.id));
    git(
        &root,
        &[
            "-c",
            "tag.gpgSign=false",
            "-c",
            "tag.forceSignAnnotated=false",
            "tag",
            "--no-sign",
            "-f",
            "-a",
            "-m",
            "changed",
            "main",
            &main.oid,
        ],
    )
    .unwrap();
    assert_eq!(selected(&root, &annotated.id), annotated);
    assert!(apply(&root, &removal).is_err());
    assert!(apply(&root, &create).is_err());
    execute(&root, delete(&selected(&root, &annotated.id)));
    assert_eq!(selected(&root, &main.id), main);
}

#[test]
fn symbolic_aliases_non_commit_collisions_and_option_like_names_are_blocked() {
    let (_tmp, root, _) = pair();
    let main = selected(&root, "refs/heads/main");
    git(&root, &["symbolic-ref", "refs/tags/alias", &main.id]).unwrap();
    let alias = Reference {
        id: "refs/tags/alias".into(),
        kind: RefKind::Tag,
        name: "alias".into(),
        oid: main.oid.clone(),
    };
    assert!(plan(&root, delete(&alias)).is_err());
    assert!(plan(&root, tag(&main, "alias", "")).is_err());
    let blob = git(&root, &["rev-parse", "HEAD:sample.txt"]).unwrap();
    git(&root, &["update-ref", "refs/tags/blob", blob.trim()]).unwrap();
    for name in [
        "--force",
        "-F",
        "refs/heads/x",
        "invalid..name",
        "a\nb",
        "a.lock",
        "@",
        "HEAD",
        "blob",
    ] {
        assert!(plan(&root, tag(&main, name, "")).is_err(), "{name}");
    }
    assert!(plan(&root, tag(&main, "normal", "bad\0message")).is_err());
    assert!(plan(&root, rename(&main, "--force")).is_err());
    assert_eq!(selected(&root, &main.id), main);
}
