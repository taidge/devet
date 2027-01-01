use super::*;
fn commit(root: &Path, text: &str) {
    fs::write(root.join("sample.txt"), text).unwrap();
    run(root, &["add", "sample.txt"]);
    run(root, &["commit", "-m", text]);
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let temp = crate::tests::fixture();
    let root = dunce::canonicalize(temp.path()).unwrap();
    commit(&root, "initial");
    (temp, root)
}

fn run(root: &Path, args: &[&str]) {
    read(root, args).unwrap();
}

fn review(root: &Path, request: Request) -> Result<Plan, String> {
    let now = after(root)?;
    prepare(root, &request, &now.branch, &now.head)
}

fn perform(root: &Path, request: Request) -> Status {
    let plan = review(root, request).unwrap();
    assert!(plan.describe().contains(root.to_str().unwrap()));
    let (now, warning) = execute(root, &plan).unwrap();
    assert_eq!(warning, None);
    now
}

fn backup(root: &Path, text: &str) -> Entry {
    fs::write(root.join("sample.txt"), text).unwrap();
    perform(root, Request::Save(Mode::Tracked, text.into()));
    list(root).unwrap().remove(0)
}

#[test]
fn three_save_modes_cover_staged_untracked_and_tracked_content_separately() {
    let (_temp, root) = fixture();
    let root = &root;
    let sample = root.join("sample.txt");
    let new = root.join("added.txt");
    let binary = root.join("extra.bin");
    assert!(list(root).unwrap().is_empty());
    fs::write(&binary, [1, 2, 0, 4]).unwrap();
    assert!(review(root, Request::Save(Mode::Tracked, "".into())).is_err());
    fs::write(&sample, "edited").unwrap();
    assert!(review(root, Request::Save(Mode::Staged, "".into())).is_err());
    fs::write(&new, "new file").unwrap();
    run(root, &["add", "--", "added.txt"]);
    let now = perform(root, Request::Save(Mode::Staged, "仅暂存".into()));
    assert!(!new.exists());
    assert_eq!(now.staged().count(), 0);
    assert_eq!(fs::read_to_string(&sample).unwrap(), "edited");
    assert_eq!(fs::read(&binary).unwrap(), [1, 2, 0, 4]);
    let now = perform(root, Request::Save(Mode::Tracked, "--all".into()));
    assert_eq!(fs::read_to_string(&sample).unwrap(), "initial");
    assert_eq!(now.changes.len(), 1);
    assert_eq!(now.changes[0].group, Group::Untracked);
    let now = perform(root, Request::Save(Mode::IncludeUntracked, String::new()));
    assert!(now.changes.is_empty());
    assert!(!binary.exists());
    let rows = list(root).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.iter().map(|e| e.index).collect::<Vec<_>>(), [0, 1, 2]);
    assert!(rows[1].message.contains("--all"));
    assert!(rows[2].message.contains("仅暂存"));
    perform(root, Request::Apply(rows[0].clone()));
    assert_eq!(fs::read(&binary).unwrap(), [1, 2, 0, 4]);
    assert_eq!(list(root).unwrap(), rows);
    assert!(review(root, Request::Pop(rows[2].clone())).is_err());
    fs::remove_file(&binary).unwrap();
    perform(root, Request::Pop(rows[2].clone()));
    assert_eq!(fs::read_to_string(&new).unwrap(), "new file");
    assert_eq!(list(root).unwrap(), rows[..2]);
}

#[test]
fn pop_restores_an_index_snapshot_even_when_the_worktree_matches_head() {
    let (_temp, root) = fixture();
    let file = root.join("sample.txt");
    fs::write(&file, "staged only").unwrap();
    run(&root, &["add", "sample.txt"]);
    fs::write(&file, "initial").unwrap();
    fs::write(root.join("notes[1].txt"), "saved notes").unwrap();
    let clean = perform(
        &root,
        Request::Save(Mode::IncludeUntracked, "snapshot".into()),
    );
    assert!(clean.changes.is_empty());
    assert!(!root.join("notes[1].txt").exists());
    let entry = list(&root).unwrap().remove(0);
    let restored = perform(&root, Request::Pop(entry));
    assert_eq!(restored.staged().count(), 1);
    assert_eq!(
        read(&root, &["show", ":sample.txt"]).unwrap(),
        b"staged only"
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "initial");
    assert_eq!(
        fs::read_to_string(root.join("notes[1].txt")).unwrap(),
        "saved notes"
    );
    assert!(list(&root).unwrap().is_empty());
}

#[test]
fn equal_length_edits_untracked_bytes_and_index_data_expire_the_review() {
    let (_temp, root) = fixture();
    let (_other, two) = fixture();
    let root = &root;
    let sample = root.join("sample.txt");
    fs::write(&sample, "abc").unwrap();
    let plan = review(root, Request::Save(Mode::Tracked, "WIP".into())).unwrap();
    assert!(execute(&dunce::canonicalize(two).unwrap(), &plan).is_err());
    fs::write(&sample, "xyz").unwrap();
    assert!(execute(root, &plan).is_err());
    run(root, &["add", "sample.txt"]);
    fs::write(&sample, "working").unwrap();
    let plan = review(root, Request::Save(Mode::Staged, "index".into())).unwrap();
    fs::write(&sample, "ufg").unwrap();
    run(root, &["add", "sample.txt"]);
    fs::write(&sample, "working").unwrap();
    assert!(execute(root, &plan).is_err());
    let data = root.join("other.bin");
    fs::write(&data, [0, 1, 2]).unwrap();
    let plan = review(root, Request::Save(Mode::IncludeUntracked, "all".into())).unwrap();
    fs::write(&data, [0, 2, 1]).unwrap();
    assert!(execute(root, &plan).is_err());
    assert!(list(root).unwrap().is_empty());
    assert_eq!(fs::read_to_string(&sample).unwrap(), "working");
    assert_eq!(fs::read(&data).unwrap(), [0, 2, 1]);
}

#[test]
fn drop_and_pop_do_not_follow_moving_ordinals_or_changed_worktrees() {
    let (_temp, root) = fixture();
    let root = &root;
    let first = backup(root, "first");
    let stale = review(root, Request::Pop(first.clone())).unwrap();
    let clear = review(root, Request::DropAll(vec![first.clone()])).unwrap();
    backup(root, "second");
    assert!(execute(root, &stale).is_err());
    assert!(execute(root, &clear).is_err());
    assert!(review(root, Request::Drop(first)).is_err());
    let rows = list(root).unwrap();
    let drop_plan = review(root, Request::Drop(rows[0].clone())).unwrap();
    let pop = review(root, Request::Pop(rows[0].clone())).unwrap();
    fs::write(root.join("sample.txt"), "unsaved").unwrap();
    assert!(execute(root, &pop).is_err());
    assert_eq!(
        fs::read_to_string(root.join("sample.txt")).unwrap(),
        "unsaved"
    );
    perform(root, Request::Drop(rows[1].clone()));
    assert!(execute(root, &drop_plan).is_err());
    assert_eq!(list(root).unwrap(), rows[..1]);
    perform(root, Request::DropAll(list(root).unwrap()));
    assert!(list(root).unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(root.join("sample.txt")).unwrap(),
        "unsaved"
    );
}

#[test]
fn cross_branch_pop_conflicts_return_fresh_status_and_keep_the_stash() {
    let (_temp, root) = fixture();
    let root = &root;
    let entry = backup(root, "stashed");
    let old = review(root, Request::Pop(entry.clone())).unwrap();
    run(root, &["switch", "-c", "another"]);
    assert!(execute(root, &old).is_err());
    commit(root, "different");
    let plan = review(root, Request::Pop(entry.clone())).unwrap();
    let (now, warning) = execute(root, &plan).unwrap();
    assert!(now.changes.iter().any(|c| c.kind == 'U'));
    assert!(warning.unwrap().contains("conflicts"));
    assert_eq!(list(root).unwrap(), [entry]);
    assert!(review(root, Request::Save(Mode::Tracked, "".into())).is_err());
}

#[test]
fn partial_staged_failure_surfaces_the_saved_backup() {
    let (_temp, root) = fixture();
    let root = &root;
    fs::write(root.join("sample.txt"), "staged line\n").unwrap();
    run(root, &["add", "sample.txt"]);
    fs::write(root.join("sample.txt"), "different unstaged line\n").unwrap();
    let plan = review(root, Request::Save(Mode::Staged, "only staged".into())).unwrap();
    let (now, warning) = execute(root, &plan).unwrap();
    assert!(warning.is_some());
    assert!(!now.changes.is_empty());
    assert_eq!(
        fs::read_to_string(root.join("sample.txt")).unwrap(),
        "different unstaged line\n"
    );
    assert_eq!(list(root).unwrap().len(), 1);
}

#[test]
fn restore_will_not_replace_ignored_files_or_accept_symbolic_stash_refs() {
    let (_temp, root) = fixture();
    let root = &root;
    let data = root.join("hidden.bin");
    fs::write(&data, b"save").unwrap();
    run(root, &["add", "hidden.bin"]);
    perform(root, Request::Save(Mode::Tracked, String::new()));
    let entry = list(root).unwrap().remove(0);
    fs::write(root.join(".git/info/exclude"), "hidden.bin\n").unwrap();
    fs::write(&data, b"keep").unwrap();
    assert!(review(root, Request::Apply(entry.clone())).is_err());
    assert_eq!(fs::read(data).unwrap(), b"keep");
    run(root, &["symbolic-ref", "refs/stash", "refs/heads/main"]);
    assert!(list(root).is_err());
    assert!(review(root, Request::Drop(entry)).is_err());
}
