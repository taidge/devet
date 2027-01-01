use super::*;
use Kind::Merge;
use Request::{Abort, Continue, Start};

fn run(root: &Path, args: &[&str]) -> String {
    String::from_utf8(read(root, args).unwrap())
        .unwrap()
        .trim()
        .to_owned()
}

fn commit(root: &Path, file: &str, text: &str) -> String {
    fs::write(root.join(file), text).unwrap();
    run(root, &["add", "--", file]);
    run(root, &["commit", "-qm", text]);
    run(root, &["rev-parse", "HEAD"])
}

fn fork(conflict: bool) -> (tempfile::TempDir, PathBuf, String) {
    let temp = crate::tests::fixture();
    let root = dunce::canonicalize(temp.path()).unwrap();
    commit(&root, "sample", "initial\n");
    run(&root, &["switch", "-qc", "topic"]);
    let source = commit(&root, "sample", "incoming\n");
    run(&root, &["switch", "-q", "main"]);
    if conflict {
        commit(&root, "sample", "current\n");
    }
    (temp, root, source)
}

fn review(root: &Path, action: Request) -> Result<Plan, String> {
    let now = status(root)?;
    prepare(root, &action, &now.branch, &now.head)
}

fn merge(root: &Path, commit: &str) -> Plan {
    review(root, Start(Merge, RefSource::Commit(commit.into()))).unwrap()
}

fn conflict(root: &Path, source: &str) {
    let plan = merge(root, source);
    let (now, warning) = execute(root, &plan).unwrap();
    assert!(warning.unwrap().contains("conflicts"));
    assert_eq!(now.operation, Some(Merge));
    assert!(now.changes.iter().any(|c| c.kind == 'U'));
}

#[test]
fn fast_forward_requires_clean_worktree_and_rechecks_root_head_and_affected_files() {
    let (_temp, root, source) = fork(false);
    let root = &root;
    run(root, &["config", "merge.ff", "false"]);
    run(root, &["config", "merge.autoStash", "true"]);
    let plan = merge(root, &source);
    assert!(plan.describe().contains(root.to_str().unwrap()));
    assert!(plan.describe().contains("Fast-forward"));
    assert!(plan.describe().contains(&source));
    let (_other, second, _) = fork(false);
    assert!(execute(&second, &plan).is_err());
    fs::write(root.join("loose"), "untracked").unwrap();
    assert!(execute(root, &plan).is_err());
    fs::remove_file(root.join("loose")).unwrap();
    run(root, &["update-index", "--assume-unchanged", "sample"]);
    let hidden = merge(root, &source);
    fs::write(root.join("sample"), "changed").unwrap();
    assert!(execute(root, &hidden).is_err());
    assert_eq!(fs::read_to_string(root.join("sample")).unwrap(), "changed");
    run(root, &["update-index", "--no-assume-unchanged", "sample"]);
    fs::write(root.join("sample"), "initial\n").unwrap();
    let original = run(root, &["rev-parse", "HEAD"]);
    let plan = merge(root, &source);
    let (now, warning) = execute(root, &plan).unwrap();
    assert_eq!(warning, None);
    assert_eq!(now.head, source);
    assert_eq!(now.operation, None);
    assert_eq!(run(root, &["log", "-1", "--format=%P"]), original);
    assert_eq!(
        fs::read_to_string(root.join("sample")).unwrap(),
        "incoming\n"
    );
    assert!(execute(root, &plan).is_err());
    assert!(review(root, Start(Merge, RefSource::Commit(source))).is_err());
}

#[test]
fn diverged_branch_creates_two_parent_commit_without_interactive_editor() {
    let (_temp, root, source) = fork(false);
    let root = &root;
    let head = commit(root, "other", "separate\n");
    run(
        root,
        &["config", "core.editor", "invalid-editor-never-spawn"],
    );
    let plan = merge(root, &source);
    assert!(plan.describe().contains("two parents"));
    let (now, warning) = execute(root, &plan).unwrap();
    assert_eq!(warning, None);
    assert!(now.changes.is_empty());
    assert_eq!(now.operation, None);
    assert_eq!(
        run(root, &["log", "-1", "--format=%P"]),
        format!("{head} {source}")
    );
    assert_eq!(run(root, &["show", "HEAD:sample"]), "incoming");
    assert_eq!(run(root, &["show", "HEAD:other"]), "separate");
}

#[test]
fn conflicts_reject_outdated_resolutions_and_can_abort_or_continue() {
    let (_temp, root, source) = fork(true);
    let root = &root;
    let original = run(root, &["rev-parse", "HEAD"]);
    conflict(root, &source);
    assert!(review(root, Continue(Merge)).is_err());
    assert!(review(root, Abort(Kind::CherryPick)).is_err());
    let abort = review(root, Abort(Merge)).unwrap();
    assert!(abort.describe().contains("will be lost"));
    fs::write(root.join(".git/ORIG_HEAD"), format!("{source}\n")).unwrap();
    assert!(review(root, Abort(Merge)).is_err());
    assert!(execute(root, &abort).is_err());
    fs::write(root.join(".git/ORIG_HEAD"), format!("{original}\n")).unwrap();
    fs::write(root.join("sample"), "resolved\n").unwrap();
    assert!(execute(root, &abort).is_err());
    assert!(review(root, Continue(Merge)).is_err());
    let abort = review(root, Abort(Merge)).unwrap();
    let (now, warning) = execute(root, &abort).unwrap();
    assert_eq!(warning, None);
    assert_eq!(now.operation, None);
    assert_eq!(now.head, original);
    assert_eq!(
        fs::read_to_string(root.join("sample")).unwrap(),
        "current\n"
    );
    conflict(root, &source);
    fs::write(root.join("sample"), "resolved\n").unwrap();
    run(root, &["add", "sample"]);
    let resume = review(root, Continue(Merge)).unwrap();
    fs::write(root.join(".git/MERGE_MSG"), "changed message\n").unwrap();
    assert!(execute(root, &resume).is_err());
    let resume = review(root, Continue(Merge)).unwrap();
    fs::write(root.join("sample"), "restaged\n").unwrap();
    run(root, &["add", "sample"]);
    assert!(execute(root, &resume).is_err());
    let resume = review(root, Continue(Merge)).unwrap();
    let (now, warning) = execute(root, &resume).unwrap();
    assert_eq!(warning, None);
    assert_eq!(now.operation, None);
    assert_eq!(
        run(root, &["log", "-1", "--format=%P"]),
        format!("{original} {source}")
    );
    assert_eq!(run(root, &["show", "HEAD:sample"]), "restaged");
}

#[test]
fn ignored_destination_and_overlapping_sequences_are_never_overwritten() {
    let (_temp, root, _) = fork(false);
    let root = &root;
    run(root, &["switch", "-q", "topic"]);
    let source = commit(root, "ignored", "from branch\n");
    run(root, &["switch", "-q", "main"]);
    let ready = merge(root, &source);
    fs::write(root.join(".git/info/exclude"), "ignored\n").unwrap();
    fs::write(root.join("ignored"), "protected\n").unwrap();
    assert!(execute(root, &ready).is_err());
    assert_eq!(
        fs::read_to_string(root.join("ignored")).unwrap(),
        "protected\n"
    );
    fs::remove_file(root.join("ignored")).unwrap();
    run(root, &["config", "branch.main.mergeoptions", "--squash"]);
    assert!(execute(root, &ready).is_err());
    run(root, &["config", "--unset", "branch.main.mergeoptions"]);
    for folder in ["sequencer", "rebase-apply", "rebase-merge"] {
        let path = root.join(".git").join(folder);
        fs::create_dir(&path).unwrap();
        assert!(execute(root, &ready).is_err());
        fs::remove_dir(path).unwrap();
    }
    fs::write(
        root.join(".git/MERGE_HEAD"),
        format!("{source}\n{source}\n"),
    )
    .unwrap();
    assert_eq!(active(root), None);
    assert!(review(root, Abort(Merge)).is_err());
    assert!(execute(root, &ready).is_err());
}

#[test]
fn linked_worktree_uses_its_own_operation_markers() {
    let (temp, root, source) = fork(true);
    let linked = root.join("dependent");
    run(
        &root,
        &["worktree", "add", "-qb", "linked", "dependent", "HEAD"],
    );
    let linked = dunce::canonicalize(linked).unwrap();
    conflict(&linked, &source);
    assert_eq!(active(&root), None);
    assert_eq!(active(&linked), Some(Merge));
    let ready = review(&linked, Abort(Merge)).unwrap();
    assert!(execute(&root, &ready).is_err());
    assert_eq!(execute(&linked, &ready).unwrap().0.operation, None);
    assert_eq!(run(&linked, &["show", "HEAD:sample"]), "current");
    drop(temp);
}
