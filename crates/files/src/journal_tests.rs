use super::*;

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    (dir, root)
}

fn op(root: &Path, kind: Kind, from: &str, to: &str) -> Operation {
    let source = (!from.is_empty()).then(|| root.join(from));
    Operation::prepare(root, kind, source.as_deref(), to).unwrap()
}

// Keep test fixtures in their own temporary directory. Never use the user's
// desktop recycle bin, even for failures halfway through a batch.
fn test_trash(path: &Path) -> Result<(), String> {
    let dest = path.parent().unwrap().join("test-bin");
    fs::create_dir_all(&dest).map_err(io_error)?;
    rename(path, &dest.join(path.file_name().unwrap())).map_err(io_error)
}

#[test]
fn resource_path_history_follows_the_same_file_across_renames_only() {
    let (_dir, root) = workspace();
    fs::write(root.join("a"), "same").unwrap();
    let first = apply(vec![op(&root, Kind::Move, "a", "b")]).unwrap();
    let b = root.join("b");
    let c = root.join("c");
    assert!(first.owns_file(&b, &b));
    let second = apply(vec![op(&root, Kind::Move, "b", "c")]).unwrap();
    assert!(first.owns_file(&b, &c));
    assert!(!first.owns_file(&c, &c));
    let inverse = second.reverse().unwrap();
    assert!(!second.owns_file(&c, &b));
    assert!(inverse.owns_file(&b, &b));
    fs::rename(&b, &c).unwrap();
    fs::write(&b, "same").unwrap();
    assert!(!first.owns_file(&b, &b));
    assert!(!inverse.owns_file(&b, &b));
}

#[test]
fn shared_missing_parents_are_cleaned_once_and_recreated_on_redo() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Step>();
    let (_dir, root) = workspace();
    let group = vec![
        op(&root, Kind::File, "", "a/b/例.txt"),
        op(&root, Kind::Folder, "", "a/b/sub"),
        op(&root, Kind::File, "", "a/second"),
    ];
    let step = apply(group.clone()).unwrap();
    assert_eq!(step.operations(), group);
    assert!(step.reversible());
    let undo = step.reverse().unwrap();
    assert!(undo.operations().iter().all(|op| op.kind == Kind::Trash));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    assert!(!step.reversible());
    let redo = undo.reverse().unwrap();
    assert!(step.reverse().is_err());
    assert!(root.join("a/b/例.txt").is_file());
    assert!(root.join("a/b/sub").is_dir());
    fs::write(root.join("a/b/keep"), "external").unwrap();
    let undo = redo.reverse().unwrap();
    assert_eq!(fs::read(root.join("a/b/keep")).unwrap(), b"external");
    let redo = undo.reverse().unwrap();
    fs::write(root.join("a/b/sub/extra"), b"added").unwrap();
    assert!(redo.reverse().is_err());
    assert!(root.join("a/b/例.txt").exists());
    assert!(root.join("a/b/sub/extra").exists());
    assert!(root.join("a/second").exists());
}

#[test]
fn copy_replays_bytes_and_empty_folders_without_rereading_the_source() {
    let (_dir, root) = workspace();
    fs::create_dir_all(root.join("orig/empty")).unwrap();
    fs::write(root.join("orig/file"), [0, 1, 2, 255]).unwrap();
    let copy = apply(vec![op(&root, Kind::Copy, "orig", "copy")]).unwrap();
    fs::write(root.join("orig/file"), "different").unwrap();
    let undo = copy.reverse().unwrap();
    assert!(!root.join("copy").exists());
    fs::write(root.join("copy"), "replacement").unwrap();
    assert!(undo.reverse().is_err());
    assert_eq!(fs::read(root.join("copy")).unwrap(), b"replacement");
    fs::remove_file(root.join("copy")).unwrap();
    let redo = undo.reverse().unwrap();
    assert_eq!(redo.operations()[0].kind, Kind::Folder);
    assert_eq!(fs::read(root.join("copy/file")).unwrap(), [0, 1, 2, 255]);
    assert!(root.join("copy/empty").is_dir());
    // A same-length, same-mtime content edit deep in the tree is still a change.
    let file = root.join("copy/file");
    let mtime = fs::metadata(&file).unwrap().modified().unwrap();
    fs::write(&file, b"edit").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert!(redo.reverse().is_err());
    assert_eq!(fs::read(file).unwrap(), b"edit");
}

#[test]
fn moves_are_preflighted_as_a_group_and_cannot_clobber_external_occupants() {
    let (_dir, root) = workspace();
    fs::create_dir(root.join("dst")).unwrap();
    fs::write(root.join("a"), "first").unwrap();
    fs::write(root.join("b"), "second").unwrap();
    let ops = vec![
        op(&root, Kind::Move, "a", "dst/a"),
        op(&root, Kind::Move, "b", "dst/b"),
    ];
    fs::write(root.join("dst/b"), "external").unwrap();
    assert!(apply(ops.clone()).is_err());
    assert!(root.join("a").exists());
    fs::remove_file(root.join("dst/b")).unwrap();
    let step = apply(ops).unwrap();
    fs::write(root.join("b"), "external").unwrap();
    assert!(step.reverse().is_err());
    assert_eq!(fs::read(root.join("b")).unwrap(), b"external");
    assert!(!root.join("a").exists());
    assert!(root.join("dst/a").exists());
    fs::remove_file(root.join("b")).unwrap();
    let undo = step.reverse().unwrap();
    assert_eq!(
        undo.operations()[0].source.as_deref(),
        Some(root.join("dst/a").as_path())
    );
    assert_eq!(
        undo.operations()[0].target.as_deref(),
        Some(root.join("a").as_path())
    );
    let redo = undo.reverse().unwrap();
    fs::write(root.join("dst/b"), "changed").unwrap();
    assert!(redo.reverse().is_err());
    assert!(root.join("dst/a").exists());
}

#[test]
fn recycling_restores_the_snapshot_and_never_replaces_a_new_file() {
    let (_dir, root) = workspace();
    fs::create_dir_all(root.join("project/docs")).unwrap();
    let path = root.join("project/docs/file");
    fs::write(&path, b"\xef\xbb\xbftext\r\n").unwrap();
    let step = apply_with(vec![op(&root, Kind::Trash, "project", "")], test_trash).unwrap();
    assert!(step.reversible());
    assert!(step.retained_bytes() >= 9);
    assert!(!path.exists());
    fs::write(root.join("project"), "occupied").unwrap();
    assert!(step.reverse().is_err());
    fs::remove_file(root.join("project")).unwrap();
    let restored = step.reverse().unwrap();
    assert_eq!(restored.operations()[0].kind, Kind::Folder);
    assert_eq!(fs::read(&path).unwrap(), b"\xef\xbb\xbftext\r\n");
    assert!(root.join("test-bin/project/docs/file").is_file());
    fs::rename(root.join("test-bin/project"), root.join("test-bin/first")).unwrap();
    let recycled = restored.reverse().unwrap();
    assert!(!path.exists());
    assert_eq!(recycled.operations()[0].kind, Kind::Trash);
    assert!(root.join("test-bin/project/docs/file").is_file());
}

#[test]
fn late_recycle_failure_rolls_back_new_parents_move_copy_and_deleted_bytes() {
    fn fail_second(path: &Path) -> Result<(), String> {
        if path.ends_with("fail") {
            return Err("simulated refusal".into());
        }
        test_trash(path)
    }
    let (_dir, root) = workspace();
    for name in ["move", "copy", "removed", "fail"] {
        fs::write(root.join(name), name).unwrap();
    }
    let group = vec![
        op(&root, Kind::File, "", "new/child"),
        op(&root, Kind::Move, "move", "dest"),
        op(&root, Kind::Copy, "copy", "duplicate"),
        op(&root, Kind::Trash, "removed", ""),
        op(&root, Kind::Trash, "fail", ""),
    ];
    assert_eq!(
        apply_with(group, fail_second).unwrap_err(),
        "simulated refusal"
    );
    for name in ["move", "copy", "removed", "fail"] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), name);
    }
    for name in ["new", "duplicate", "dest"] {
        assert!(!root.join(name).exists());
    }
}

#[test]
fn overlapping_roots_links_and_nested_worktrees_are_rejected_before_writes() {
    let (_dir, root) = workspace();
    let (_other, elsewhere) = workspace();
    let file = op(&root, Kind::File, "", "x");
    assert!(apply(vec![]).is_err());
    assert!(apply(vec![file.clone(), file.clone()]).is_err());
    assert!(apply(vec![file.clone(), op(&root, Kind::File, "", "x/y")]).is_err());
    assert!(apply(vec![file.clone(), op(&elsewhere, Kind::File, "", "y")]).is_err());
    fs::create_dir_all(root.join("tree/sub")).unwrap();
    fs::write(root.join("tree/sub/.git"), "gitdir: elsewhere").unwrap();
    for kind in [Kind::Move, Kind::Copy, Kind::Trash] {
        let action = op(&root, kind, "tree", "other");
        assert!(apply_with(vec![file.clone(), action], test_trash).is_err());
        assert!(!root.join("x").exists());
    }
    assert!(Operation::prepare(&root, Kind::File, None, "tree/sub/new").is_err());
    #[cfg(unix)]
    {
        fs::remove_file(root.join("tree/sub/.git")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("tree/sub/link")).unwrap();
        assert!(apply(vec![op(&root, Kind::Move, "tree", "other")]).is_err());
        std::os::unix::fs::symlink(elsewhere.join("missing"), root.join("dangling")).unwrap();
        assert!(Operation::prepare(&root, Kind::File, None, "dangling").is_err());
    }
}

#[test]
fn bounded_snapshots_do_not_partially_apply_large_recycle_groups() {
    let (_dir, root) = workspace();
    let big = root.join("large");
    fs::File::create(&big)
        .unwrap()
        .set_len(DATA_LIMIT as u64 + 1)
        .unwrap();
    let trash = op(&root, Kind::Trash, "large", "");
    let batch = vec![op(&root, Kind::File, "", "new"), trash.clone()];
    assert!(apply_with(batch, test_trash).is_err());
    assert!(big.exists());
    assert!(!root.join("new").exists());
    let step = apply_with(vec![trash], test_trash).unwrap();
    assert!(!step.reversible());
    assert!(step.reverse().is_err());
    assert!(!big.exists());
}

#[test]
fn create_folder_create_child_and_move_replay_across_three_generations() {
    let (_dir, root) = workspace();
    let folder = apply(vec![op(&root, Kind::Folder, "", "dir")]).unwrap();
    let create = apply(vec![op(&root, Kind::File, "", "dir/file")]).unwrap();
    let moved = apply(vec![op(&root, Kind::Move, "dir/file", "moved")]).unwrap();
    let mut undo = vec![folder, create, moved];
    let mut redo = Vec::new();
    for _ in 0..3 {
        while let Some(step) = undo.pop() {
            let next = step.reverse().unwrap();
            for previous in undo.iter().chain(&redo) {
                previous.rebind(&next);
            }
            redo.push(next);
        }
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        while let Some(step) = redo.pop() {
            let next = step.reverse().unwrap();
            for previous in undo.iter().chain(&redo) {
                previous.rebind(&next);
            }
            undo.push(next);
        }
        assert!(root.join("dir").is_dir());
        assert!(root.join("moved").is_file());
        assert!(!root.join("dir/file").exists());
    }
    // An unrelated, byte-identical replacement has no trusted ID transition.
    fs::rename(root.join("moved"), root.join("parked")).unwrap();
    fs::write(root.join("moved"), b"").unwrap();
    assert!(undo.last().unwrap().reverse().is_err());
    assert!(root.join("moved").exists());
}

#[test]
fn restored_identity_propagates_across_rename_to_earlier_copy() {
    let (_dir, root) = workspace();
    fs::create_dir(root.join("source")).unwrap();
    fs::write(root.join("source/file"), b"original").unwrap();
    let copy = apply(vec![op(&root, Kind::Copy, "source", "copy")]).unwrap();
    let moved = apply(vec![op(&root, Kind::Move, "copy", "dest")]).unwrap();
    let deleted = apply_with(vec![op(&root, Kind::Trash, "dest", "")], test_trash).unwrap();
    let restore = deleted.reverse().unwrap();
    moved.rebind(&restore);
    copy.rebind(&restore);
    moved.reverse().unwrap();
    copy.reverse().unwrap();
    assert!(!root.join("copy").exists());
    assert_eq!(fs::read(root.join("source/file")).unwrap(), b"original");
}
