use super::*;
use Kind::Rebase;
use Request::{Abort, Continue, SkipRebase, Start};

fn run(root: &Path, args: &[&str]) -> String {
    String::from_utf8(read(root, args).unwrap())
        .unwrap()
        .trim()
        .to_owned()
}

fn commit(root: &Path, text: &str) -> String {
    fs::write(root.join("same"), format!("{text}\n")).unwrap();
    run(root, &["add", "same"]);
    run(root, &["commit", "-qm", text]);
    run(root, &["rev-parse", "HEAD"])
}

fn fork() -> (tempfile::TempDir, PathBuf, RebaseProgress) {
    let tmp = crate::tests::fixture();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    commit(&root, "base");
    run(&root, &["switch", "-qc", "upstream"]);
    let onto = commit(&root, "upstream");
    run(&root, &["switch", "-q", "main"]);
    let current = commit(&root, "first");
    let original = commit(&root, "second");
    (
        tmp,
        root,
        RebaseProgress {
            branch: "main".into(),
            onto,
            current,
            original,
            step: 1,
            total: 2,
        },
    )
}

fn plan(root: &Path, request: Request) -> Result<Plan, String> {
    let now = status(root)?;
    prepare(root, &request, &now.branch, &now.head)
}

fn conflict(root: &Path, expected: &RebaseProgress) {
    let ready = plan(
        root,
        Start(Rebase, RefSource::Commit(expected.onto.clone())),
    )
    .unwrap();
    let (now, warning) = execute(root, &ready).unwrap();
    assert!(warning.unwrap().contains("conflict"));
    assert_eq!(now.operation, Some(Rebase));
    assert_eq!(now.rebase.as_ref(), Some(expected));
}

#[test]
fn rejects_non_pick_instructions_and_treats_subjects_as_data() {
    let id = "1".repeat(40);
    let text = format!("pick {id} exec is in the subject\r\n\n# comment\np {id} another\n");
    assert_eq!(picks(text.as_bytes()).unwrap(), [&*id, &*id]);
    for command in [
        "exec ignored",
        " x ignored",
        "edit",
        "fixup",
        "merge",
        "reset",
        "update-ref",
        "drop",
        "pick bad",
        "pick bad\0",
    ] {
        assert!(
            picks(format!("pick {id}\n{command}\n").as_bytes()).is_err(),
            "{command}"
        );
    }
}

#[test]
fn skip_then_continue_rechecks_each_step_and_staged_resolution() {
    let (_temp, root, first) = fork();
    let root = &root;
    conflict(root, &first);
    assert!(plan(root, Continue(Rebase)).is_err());
    let skip = plan(root, SkipRebase).unwrap();
    let body = skip.describe();
    assert!(
        body.contains("lost")
            && body.contains(&first.current)
            && body.contains(&first.onto)
            && body.contains(&first.original)
    );
    let (now, warning) = execute(root, &skip).unwrap();
    assert!(warning.unwrap().contains("conflict"));
    let second = now.rebase.unwrap();
    assert_eq!((second.step, second.total), (2, 2));
    assert_eq!(second.current, first.original);
    assert!(execute(root, &skip).is_err());
    fs::write(root.join("same"), "solved\n").unwrap();
    run(root, &["add", "same"]);
    let stale = plan(root, Continue(Rebase)).unwrap();
    fs::write(root.join("same"), "edited\n").unwrap();
    run(root, &["add", "same"]);
    assert!(execute(root, &stale).is_err());
    let ready = plan(root, Continue(Rebase)).unwrap();
    let (now, warning) = execute(root, &ready).unwrap();
    assert_eq!(warning, None);
    assert_eq!(now.operation, None);
    assert_eq!(now.branch, "main");
    assert_eq!(run(root, &["rev-parse", "HEAD^"]), first.onto);
    assert_eq!(run(root, &["show", "HEAD:same"]), "edited");
}

#[test]
fn moving_branch_todo_edit_and_autostash_invalidate_an_abort() {
    let (_temp, root, p) = fork();
    let root = &root;
    conflict(root, &p);
    let abort = plan(root, Abort(Rebase)).unwrap();
    let dir = root.join(".git/rebase-merge");
    let todo = dir.join("git-rebase-todo");
    let original = fs::read(&todo).unwrap();
    fs::write(&todo, b"exec ignored\n").unwrap();
    assert!(plan(root, SkipRebase).is_err());
    assert!(execute(root, &abort).is_err());
    let mut changed = original.clone();
    changed.extend_from_slice(b"\n# changed after review\n");
    fs::write(&todo, changed).unwrap();
    assert!(execute(root, &abort).is_err());
    fs::write(&todo, original).unwrap();
    fs::write(dir.join("autostash"), &p.original).unwrap();
    assert!(plan(root, Abort(Rebase)).is_err());
    fs::remove_file(dir.join("autostash")).unwrap();
    run(
        root,
        &["update-ref", "refs/heads/main", &p.onto, &p.original],
    );
    assert!(plan(root, Abort(Rebase)).is_err());
    assert!(execute(root, &abort).is_err());
    assert_eq!(run(root, &["rev-parse", "refs/heads/main"]), p.onto);
    run(
        root,
        &["update-ref", "refs/heads/main", &p.original, &p.onto],
    );
    let ready = plan(root, Abort(Rebase)).unwrap();
    let (now, warning) = execute(root, &ready).unwrap();
    assert_eq!(warning, None);
    assert_eq!(now.head, p.original);
    assert_eq!(now.operation, None);
    assert_eq!(now.branch, "main");
}

#[test]
fn linked_worktree_and_fallback_progress_stay_private() {
    let (_temp, root, mut p) = fork();
    run(
        &root,
        &["worktree", "add", "-qb", "feature/linked", "linked", "HEAD"],
    );
    let linked = dunce::canonicalize(root.join("linked")).unwrap();
    p.branch = "feature/linked".into();
    conflict(&linked, &p);
    assert_eq!(active(&root), None);
    assert_eq!(progress(&root), None);
    let dir = git_dir(&linked).unwrap();
    let state = dir.join("rebase-merge");
    fs::write(dir.join("REBASE_HEAD"), format!("{}\n", p.current)).unwrap();
    if state.join("stopped-sha").exists() {
        fs::remove_file(state.join("stopped-sha")).unwrap();
    }
    assert_eq!(progress(&linked).unwrap(), p);
    fs::write(state.join("msgnum"), "3\n").unwrap();
    assert_eq!(progress(&linked), None);
    assert!(plan(&linked, SkipRebase).is_err());
}

#[test]
fn detached_head_cannot_start_rebase() {
    let (_temp, root, p) = fork();
    run(&root, &["switch", "-q", "--detach"]);
    assert!(plan(&root, Start(Rebase, RefSource::Commit(p.onto))).is_err());
}
