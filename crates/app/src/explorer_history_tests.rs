use super::tests::wait;
use super::*;
use std::fs;

fn setup(win: &WindowApp, dir: &tempfile::TempDir) -> App {
    let root = dunce::canonicalize(dir.path()).unwrap();
    for folder in ["a", "b", "dst", ".vscode"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    for path in ["a/code.rs", "b/code.rs", "sibling.txt", "dst/file.txt"] {
        fs::write(root.join(path), path).unwrap();
    }
    let mut app = create(win, &root);
    app.open(root.join("a/code.rs"), Some((1, 1))).unwrap();
    for dir in ["a", "b", "dst"] {
        app.expanded.insert(root.join(dir));
    }
    app.tree();
    app
}

fn finish(app: &mut App, cmd: &str) {
    app.cmd(cmd).unwrap();
    if app.review.is_some() {
        app.finish_review(app.review_id, true).unwrap();
    }
    assert!(app.files.busy);
    wait(app);
}

#[test]
fn selected_tree_moves_once_and_preserves_buffer_and_breakpoints_across_undo() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    app.cmd("debugBreak").unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "!");
    app.edited();
    let selected = ["sibling.txt", "a/code.rs", "a"].map(|s| root.join(s));
    app.files.selection.clear();
    for path in &selected {
        app.file_action(FileAction::Click(path.clone(), true, false))
            .unwrap();
    }
    let sources = app.drag_sources(&selected[0]);
    assert_eq!(sources, selected);
    assert_eq!(app.drag_sources(&root.join("b")), [root.join("b")]);
    app.explorer_drop(sources.clone(), root.join("dst/file.txt"), false)
        .unwrap();
    assert!(!app.files.busy);
    let review = app.ui.review.get_untracked();
    assert!(review.contains("sibling.txt → dst/sibling.txt"));
    assert!(!review.contains("code.rs"));
    app.finish_review(app.review_id, false).unwrap();
    assert!(root.join("a").exists());
    app.explorer_drop(sources, root.join("dst"), false).unwrap();
    app.finish_review(app.review_id, true).unwrap();
    wait(&mut app);
    let moved = root.join("dst/a/code.rs");
    assert!(
        moved.exists() && root.join("dst/sibling.txt").exists(),
        "{}",
        app.ui.status.get_untracked()
    );
    assert_eq!(app.tabs.current().unwrap().path.as_ref(), Some(&moved));
    assert_eq!(app.saved_points()[Path::new("dst/a/code.rs")], [1]);
    assert_eq!(app.focus, Focus::Explorer);
    finish(&mut app, "undo");
    assert!(selected.iter().all(|p| p.exists()));
    assert!(app.tabs.current().unwrap().dirty());
    assert_eq!(app.saved_points()[Path::new("a/code.rs")], [1]);
    finish(&mut app, "redo");
    assert!(moved.exists());
    app.focus(Focus::Code);
    app.cmd("undo").unwrap();
    assert!(!app.tabs.current().unwrap().dirty());
    assert!(moved.exists());
}

#[test]
fn copy_conflicts_are_numbered_and_dirty_or_changed_copies_block_the_whole_inverse() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    let first = root.join("dst/code.rs");
    let second = root.join("dst/code copy.rs");
    app.explorer_drop(
        vec![root.join("a/code.rs"), root.join("b/code.rs")],
        root.join("dst"),
        true,
    )
    .unwrap();
    wait(&mut app);
    assert_eq!(fs::read_to_string(&first).unwrap(), "a/code.rs");
    assert_eq!(fs::read_to_string(&second).unwrap(), "b/code.rs");
    app.open(second.clone(), None).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "!");
    app.edited();
    assert!(app.cmd("explorer.undo").is_err());
    app.cmd("undo").unwrap();
    app.cmd("explorer.undo").unwrap();
    assert!(app.review.is_some());
    fs::write(&second, "different content").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    wait(&mut app);
    assert!(first.exists());
    assert_eq!(fs::read_to_string(second).unwrap(), "different content");
    assert!(app.files.history.available(false));
    assert!(!app.files.history.available(true));
}

#[test]
fn reviewed_moves_revalidate_sources_and_do_not_overwrite_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    let src = root.join("sibling.txt");
    let dst = root.join("dst");
    assert!(
        app.explorer_drop(vec![root.join("a")], root.join("a/code.rs"), false)
            .is_err()
    );
    assert!(
        app.explorer_drop(
            vec![root.join("a/code.rs"), root.join("b/code.rs")],
            dst.clone(),
            false
        )
        .is_err()
    );
    assert!(
        app.explorer_drop(vec![src.clone()], root.clone(), false)
            .is_err()
    );
    app.explorer_drop(vec![src.clone(), root.join("a")], dst.clone(), false)
        .unwrap();
    fs::create_dir(dst.join("a")).unwrap();
    app.finish_review(app.review_id, true).unwrap();
    wait(&mut app);
    assert!(src.exists() && root.join("a/code.rs").exists());
    assert!(!dst.join("sibling.txt").exists());
    assert!(!app.files.history.available(false));
    app.explorer_drop(vec![src.clone()], dst.clone(), false)
        .unwrap();
    fs::write(&src, "changed source file").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    wait(&mut app);
    assert!(src.exists());
    assert!(!dst.join("sibling.txt").exists());
}

#[test]
fn creating_nested_resources_and_moving_them_supports_a_full_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    for (kind, source, name) in [
        (Kind::Folder, None, "new"),
        (Kind::File, None, "new/foo.txt"),
        (Kind::Move, Some(root.join("new/foo.txt")), "dst/bar.txt"),
    ] {
        app.run_operation(Operation::prepare(&root, kind, source.as_deref(), name).unwrap())
            .unwrap();
        wait(&mut app);
    }
    assert!(root.join("dst/bar.txt").exists());
    for _ in 0..3 {
        finish(&mut app, "explorer.undo");
    }
    assert!(
        !root.join("new").exists() && !root.join("dst/bar.txt").exists(),
        "{}",
        app.ui.status.get_untracked()
    );
    assert!(app.cmd("explorer.undo").is_err());
    for _ in 0..3 {
        finish(&mut app, "explorer.redo");
    }
    assert!(
        root.join("new").is_dir() && root.join("dst/bar.txt").exists(),
        "{}",
        app.ui.status.get_untracked()
    );
    assert!(app.cmd("explorer.redo").is_err());
    finish(&mut app, "explorer.undo");
    app.explorer_drop(vec![root.join("sibling.txt")], root.clone(), true)
        .unwrap();
    wait(&mut app);
    assert!(root.join("sibling copy.txt").exists());
    finish(&mut app, "explorer.redo");
    assert!(root.join("dst/bar.txt").exists());
    assert!(!root.join("new/foo.txt").exists());
    assert_eq!(
        fs::read_to_string(root.join("sibling copy.txt")).unwrap(),
        "sibling.txt"
    );
    assert!(app.cmd("explorer.redo").is_err());
}

fn begin_move(app: &mut App, from: &Path, name: &str) {
    let operation = Operation::prepare(&app.root, Kind::Move, Some(from), name).unwrap();
    app.run_operation(operation).unwrap();
    assert!(app.files.busy);
}

fn editor_move(app: &mut App, command: &str) {
    assert_eq!(app.focus, Focus::Code);
    app.cmd(command).unwrap();
    assert!(app.review.is_some() && !app.files.busy);
    app.finish_review(app.review_id, true).unwrap();
    assert!(app.files.busy);
}

#[test]
fn explorer_async_move_and_replay_keep_intervening_input_ahead_of_the_path_marker() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let old = app.root.join("sibling.txt");
    let moved = app.root.join("dst/moved.txt");
    app.open(old.clone(), None).unwrap();
    let id = app.tabs.active.unwrap();
    begin_move(&mut app, &old, "dst/moved.txt");
    // The worker may already have returned. The UI has not consumed FileDone.
    let type_before_receipt = |app: &mut App, expected: &Path| {
        let (doc, editor) = app.active().unwrap();
        editor.set_head(0, false);
        editor.insert(doc, "pending ");
        let revision = doc.revision;
        app.edited();
        wait(app);
        assert_eq!(app.tabs.active, Some(id));
        assert_eq!(app.focus, Focus::Code);
        let (doc, editor) = app.active().unwrap();
        assert_eq!(doc.path.as_deref(), Some(expected));
        assert_eq!(doc.revision, revision);
        assert_eq!(doc.text, "pending sibling.txt");
        assert_eq!(editor.head, "pending ".len());
        assert_eq!(fs::read_to_string(expected).unwrap(), "sibling.txt");
        app.cmd("undo").unwrap();
        assert!(app.review.is_none() && !app.files.busy);
        assert_eq!(app.tabs.current().unwrap().text, "sibling.txt");
        assert!(expected.exists());
    };
    type_before_receipt(&mut app, &moved);
    app.cmd("undo").unwrap();
    assert!(app.review.is_some());
    app.finish_review(app.review_id, false).unwrap();
    assert!(moved.exists() && !old.exists() && !app.files.busy);
    editor_move(&mut app, "undo");
    wait(&mut app);
    assert!(old.exists() && !moved.exists());
    editor_move(&mut app, "redo");
    type_before_receipt(&mut app, &moved);
    editor_move(&mut app, "undo");
    type_before_receipt(&mut app, &old);
    assert!(!moved.exists());
}

#[test]
fn explorer_independent_editors_choose_their_own_undo_and_redo() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let a = app.root.join("sibling.txt");
    let b = app.root.join("dst/file.txt");
    let next_a = app.root.join("dst/alpha.txt");
    let next_b = app.root.join("beta.txt");
    for (source, target) in [(&a, "dst/alpha.txt"), (&b, "beta.txt")] {
        app.open(source.clone(), None).unwrap();
        begin_move(&mut app, source, target);
        wait(&mut app);
    }
    for (command, before, after, unchanged) in [
        ("undo", &next_a, &a, &next_b),
        ("undo", &next_b, &b, &a),
        ("redo", &b, &next_b, &a),
        ("redo", &a, &next_a, &next_b),
    ] {
        app.open(before.clone(), None).unwrap();
        let active = app.tabs.active;
        let peer = app.tabs.find_path(unchanged).unwrap();
        editor_move(&mut app, command);
        wait(&mut app);
        assert!(!before.exists() && after.exists() && unchanged.exists());
        assert_eq!(app.tabs.active, active);
        assert_eq!(app.tabs.find_path(after), active);
        assert_eq!(app.tabs.find_path(unchanged), Some(peer));
    }
}

#[test]
fn explorer_focus_selects_its_source_even_with_a_newer_workspace_move() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    let source = root.join("sibling.txt");
    let target = root.join("renamed.txt");
    let peer = root.join("dst/file.txt");
    let other = root.join("other.txt");
    begin_move(&mut app, &source, "renamed.txt");
    wait(&mut app);
    let op = Operation::prepare(&root, Kind::Move, Some(&peer), "other.txt").unwrap();
    app.apply_resource_group(
        vec![op],
        crate::app::resource_buffers::BufferGroup::default(),
    )
    .unwrap();
    app.focus_tree();
    finish(&mut app, "undo");
    assert!(source.exists() && !target.exists() && !peer.exists() && other.exists());
    assert_eq!(app.focus, Focus::Explorer);
    finish(&mut app, "redo");
    assert!(!source.exists() && target.exists() && !peer.exists() && other.exists());
    app.open(other.clone(), None).unwrap();
    app.cmd("undo").unwrap();
    assert!(app.review.is_some());
    app.finish_review(app.review_id, true).unwrap();
    assert!(peer.exists() && !other.exists() && target.exists());
}

#[test]
fn explorer_disabled_shortcuts_leave_explicit_file_commands_available() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    let source = root.join("sibling.txt");
    let target = root.join("renamed.txt");
    begin_move(&mut app, &source, "renamed.txt");
    wait(&mut app);
    fs::write(
        root.join(".vscode/settings.json"),
        r#"{"explorer.enableUndo":false}"#,
    )
    .unwrap();
    app.focus_tree();
    for (shortcut, explicit, exists) in [
        ("undo", "explorer.undo", &target),
        ("redo", "explorer.redo", &source),
    ] {
        assert!(app.cmd(shortcut).is_err());
        assert!(app.review.is_none() && !app.files.busy);
        assert!(exists.exists());
        assert_eq!(app.focus, Focus::Explorer);
        finish(&mut app, explicit);
        assert!(!exists.exists());
    }
    assert!(target.exists());
}

#[test]
fn explorer_new_move_replaces_only_overlapping_redo_records() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    let a = root.join("sibling.txt");
    let b = root.join("dst/file.txt");
    begin_move(&mut app, &a, "first.txt");
    wait(&mut app);
    begin_move(&mut app, &b, "second.txt");
    wait(&mut app);
    finish(&mut app, "explorer.undo");
    finish(&mut app, "explorer.undo");
    assert!(a.exists() && b.exists());
    begin_move(&mut app, &a, "replacement.txt");
    wait(&mut app);
    finish(&mut app, "explorer.redo");
    assert!(!a.exists() && !b.exists() && !root.join("first.txt").exists());
    assert_eq!(
        fs::read_to_string(root.join("replacement.txt")).unwrap(),
        "sibling.txt"
    );
    assert_eq!(
        fs::read_to_string(root.join("second.txt")).unwrap(),
        "dst/file.txt"
    );
    assert!(app.cmd("explorer.redo").is_err());
}

#[test]
fn explorer_parent_move_blocks_child_history_until_the_folder_is_restored() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    let old = root.join("sibling.txt");
    app.open(old.clone(), None).unwrap();
    begin_move(&mut app, &old, "dst/inside.txt");
    wait(&mut app);
    begin_move(&mut app, &root.join("dst"), "relocated");
    wait(&mut app);
    assert!(app.cmd("undo").is_err());
    assert!(app.review.is_none() && !app.files.busy);
    assert!(root.join("relocated/inside.txt").exists() && !old.exists());
    finish(&mut app, "explorer.undo");
    assert!(root.join("dst/inside.txt").exists());
    app.focus(Focus::Code);
    editor_move(&mut app, "undo");
    wait(&mut app);
    assert!(old.exists() && !root.join("dst/inside.txt").exists());
}

#[test]
fn drag_settings_are_checked_again_at_drop_and_default_to_no_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = setup(&win, &dir);
    let root = app.root.clone();
    let src = root.join("sibling.txt");
    let config = root.join(".vscode/settings.json");
    fs::write(&config, r#"{"explorer.enableDragAndDrop":false}"#).unwrap();
    assert!(app.drag_sources(&src).is_empty());
    assert!(
        app.explorer_drop(vec![src.clone()], root.join("dst"), false)
            .is_err()
    );
    fs::write(&config, r#"{"explorer.incrementalNaming":"disabled"}"#).unwrap();
    assert!(
        app.explorer_drop(vec![src.clone()], root.clone(), true)
            .is_err()
    );
    fs::write(&config,r#"{"explorer.incrementalNaming":"smart","explorer.confirmDragAndDrop":false,"explorer.confirmUndo":"verbose"}"#).unwrap();
    app.explorer_drop(vec![src.clone()], root.clone(), true)
        .unwrap();
    wait(&mut app);
    assert!(root.join("sibling.1.txt").exists());
    app.explorer_drop(vec![src], root.join("dst"), false)
        .unwrap();
    assert!(app.files.busy && app.review.is_none());
    wait(&mut app);
    app.cmd("explorer.undo").unwrap();
    assert!(app.review.is_some());
    app.finish_review(app.review_id, false).unwrap();
    assert!(root.join("dst/sibling.txt").exists());
}
