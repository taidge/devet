use devet_git::transport::*;
use std::{path::Path, process::Command};

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Review",
            "-c",
            "user.email=review@localhost",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=disabled",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn repo() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    git(t.path(), &["init", "-q", "-b", "main"]);
    git(t.path(), &["commit", "--allow-empty", "-qm", "base"]);
    t
}

#[test]
fn protect_branch_in_linked_worktree() {
    let t = repo();
    let root = t.path();
    git(root, &["worktree", "add", "-q", "-b", "linked", "other"]);
    let oid = git(root, &["rev-parse", "HEAD"]);
    let result = delete_branch(&LocalTransport, root, "linked", &oid, false);
    assert!(result.is_err(), "deleted checked-out branch: {result:?}");
}
#[test]
fn refuse_positional_stash_deletion_before_applying() {
    let t = repo();
    let root = t.path();
    for name in ["one", "two"] {
        std::fs::write(root.join("sample"), name).unwrap();
        git(root, &["add", "sample"]);
        git(root, &["stash", "push", "-qm", name]);
    }
    let before = stashes(&LocalTransport, root).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);
    for selected in &before {
        assert!(stash_drop(&LocalTransport, root, selected).is_err());
        assert!(stash_pop(&LocalTransport, root, &head, selected).is_err());
    }
    assert!(!root.join("sample").exists());
    assert_eq!(stashes(&LocalTransport, root).unwrap(), before);
    stash_apply(&LocalTransport, root, &head, &before[0]).unwrap();
    assert_eq!(std::fs::read_to_string(root.join("sample")).unwrap(), "two");
    assert_eq!(stashes(&LocalTransport, root).unwrap(), before);
}
