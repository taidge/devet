use super::*;
use crate::app::resource_buffers::BufferEdit;
use std::fs;

fn create_file(root: &Path, name: &str) -> (Operation, BufferEdit) {
    let op = Operation::prepare(root, Kind::File, None, name).unwrap();
    let edit = BufferEdit {
        before: None,
        after: root.join(name),
        disk: String::new(),
        old: String::new(),
        new: "created".into(),
    };
    (op, edit)
}

fn document<'a>(app: &'a App, path: &Path) -> &'a Document {
    let id = app.tabs.find_path(path).unwrap();
    app.tabs.docs.iter().find(|doc| doc.id == id).unwrap()
}

#[test]
fn grouped_move_creation_and_unsaved_text_replay_as_one_history_entry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let old = root.join("old.rs");
    let moved = root.join("moved.rs");
    let created = root.join("created.rs");
    fs::write(&old, "old").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(old.clone(), None).unwrap();
    let id = app.tabs.find_path(&old).unwrap();
    let rename = Operation::prepare(&root, Kind::Move, Some(&old), "moved.rs").unwrap();
    let edit = BufferEdit {
        before: Some(old.clone()),
        after: moved.clone(),
        disk: "old".into(),
        old: "old".into(),
        new: "updated".into(),
    };
    let (new, create_edit) = create_file(&root, "created.rs");
    let buffers = BufferGroup(vec![edit, create_edit]);
    let retained = buffers.retained_bytes();
    app.apply_resource_group(vec![rename, new], buffers)
        .unwrap();
    assert_eq!(app.files.history.undo.len(), 1);
    let head = &app.files.history.undo[0];
    assert!(head.retained_bytes() >= head.files.retained_bytes() + retained);
    for cycle in 0..2 {
        assert!(!app.files.busy && !old.exists());
        assert_eq!(document(&app, &moved).id, id);
        assert_eq!(document(&app, &moved).text, "updated");
        assert_eq!(document(&app, &created).text, "created");
        assert!(document(&app, &created).dirty());
        assert_eq!(fs::read_to_string(&created).unwrap(), "");
        assert_eq!(fs::read_to_string(&moved).unwrap(), "old");
        app.explorer_history(false).unwrap();
        assert!(app.ui.review.get_untracked().contains("created.rs"));
        let token = app.review_id;
        app.finish_review(token, true).unwrap();
        app.finish_review(token, true).unwrap();
        assert!(!app.files.busy && !created.exists() && !moved.exists());
        assert!(app.tabs.find_path(&created).is_none());
        assert_eq!(document(&app, &old).id, id);
        assert_eq!(document(&app, &old).text, "old");
        assert!(!document(&app, &old).dirty());
        assert!(app.files.history.undo.is_empty());
        assert_eq!(app.files.history.redo.len(), 1);
        if cycle == 0 {
            app.explorer_history(true).unwrap();
            assert_eq!(app.files.history.undo.len(), 1);
            assert!(app.files.history.redo.is_empty());
        }
    }
    let (op, _) = create_file(&root, "next.rs");
    app.apply_resource_group(vec![op], BufferGroup::default())
        .unwrap();
    // A new operation on next.rs cannot discard this independent redo.
    app.explorer_history(true).unwrap();
    assert!(root.join("next.rs").exists() && moved.exists() && created.exists());
    assert_eq!(document(&app, &moved).text, "updated");
}

#[test]
fn delayed_undo_checks_new_buffer_again_and_preserves_the_entire_group() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let (one, a) = create_file(&root, "a.rs");
    let (two, b) = create_file(&root, "b.rs");
    let path = b.after.clone();
    app.apply_resource_group(vec![one, two], BufferGroup(vec![a, b]))
        .unwrap();
    app.explorer_history(false).unwrap();
    let id = app.tabs.find_path(&path).unwrap();
    let doc = app.tabs.docs.iter_mut().find(|doc| doc.id == id).unwrap();
    app.editors.entry(id).or_default().insert(doc, "!");
    assert!(app.finish_review(app.review_id, true).is_err());
    assert!(app.explorer_history(false).is_err());
    assert!(path.exists() && root.join("a.rs").exists());
    assert!(document(&app, &path).text.contains('!'));
    assert_eq!(document(&app, &root.join("a.rs")).text, "created");
    assert_eq!(app.files.history.undo.len(), 1);
    assert!(app.files.history.redo.is_empty());
}

#[test]
fn resource_preflight_rejects_another_root_busy_and_duplicate_approval() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dunce::canonicalize(dir.path()).unwrap();
    let root = parent.join("nested");
    fs::create_dir(&root).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let (foreign, _) = create_file(&parent, "nested/new.rs");
    let (local, _) = create_file(&root, "new.rs");
    assert!(
        app.apply_resource_group(vec![foreign], BufferGroup::default())
            .is_err()
    );
    app.files.busy = true;
    assert!(
        app.apply_resource_group(vec![local.clone()], BufferGroup::default())
            .is_err()
    );
    app.files.busy = false;
    assert!(!root.join("new.rs").exists());
    assert!(app.files.history.undo.is_empty());
    app.apply_resource_group(vec![local.clone()], BufferGroup::default())
        .unwrap();
    assert!(
        app.apply_resource_group(vec![local], BufferGroup::default())
            .is_err()
    );
    assert_eq!(app.files.history.undo.len(), 1);
    fs::write(root.join("new.rs"), "changed").unwrap();
    app.explorer_history(false).unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(app.files.history.undo.len(), 1);
    assert_eq!(fs::read_to_string(root.join("new.rs")).unwrap(), "changed");
}

fn text_change(path: &Path) -> BufferEdit {
    BufferEdit {
        before: Some(path.to_owned()),
        after: path.to_owned(),
        disk: "old".into(),
        old: "old".into(),
        new: "updated".into(),
    }
}

#[test]
fn editor_and_explorer_share_mixed_history_after_newer_typing_and_cancelled_reviews() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let old = root.join("old.txt");
    let moved = root.join("moved.txt");
    let added = root.join("added.txt");
    fs::write(&old, "old").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(old.clone(), None).unwrap();
    let id = app.tabs.active.unwrap();
    let mut edit = text_change(&old);
    edit.after = moved.clone();
    let rename = Operation::prepare(&root, Kind::Move, Some(&old), "moved.txt").unwrap();
    let (add, fresh) = create_file(&root, "added.txt");
    app.apply_resource_group(vec![rename, add], BufferGroup(vec![edit, fresh]))
        .unwrap();

    let (doc, editor) = app.active().unwrap();
    editor.set_head(0, false);
    editor.insert(doc, "later ");
    app.cmd("undo").unwrap();
    assert!(app.review.is_none());
    assert_eq!(document(&app, &moved).text, "updated");
    assert_eq!(app.files.history.undo.len(), 1);

    for command in ["undo", "redo"] {
        let undo = command == "undo";
        let revision = app.files.history.revision;
        app.cmd(command).unwrap();
        let ticket = app.review_id;
        assert!(app.ui.review.get_untracked().contains("added.txt"));
        app.finish_review(ticket, false).unwrap();
        assert!(app.focus == Focus::Code);
        assert_eq!(app.tabs.active, Some(id));
        assert_eq!(app.files.history.revision, revision);
        assert_eq!(old.exists(), !undo);
        assert_eq!(moved.exists(), undo);
        assert_eq!(added.exists(), undo);
        assert_eq!(
            app.tabs.current().unwrap().text,
            if undo { "updated" } else { "old" }
        );

        app.cmd(command).unwrap();
        app.finish_review(ticket, true).unwrap();
        assert!(app.review.is_some());
        assert_eq!(app.files.history.revision, revision);
        app.finish_review(app.review_id, true).unwrap();
        assert!(app.focus == Focus::Code);
        assert_eq!(app.tabs.active, Some(id));
        assert_eq!(app.files.history.revision, revision + 1);
        assert_eq!(old.exists(), undo);
        assert_eq!(moved.exists(), !undo);
        assert_eq!(added.exists(), !undo);
        assert_eq!(
            app.tabs.current().unwrap().text,
            if undo { "old" } else { "updated" }
        );
        assert_eq!(
            fs::read_to_string(if undo { &old } else { &moved }).unwrap(),
            "old"
        );
    }
    assert_eq!(document(&app, &added).text, "created");
    assert_eq!(fs::read_to_string(&added).unwrap(), "");
    app.cmd("redo").unwrap();
    assert!(app.review.is_none());
    assert_eq!(document(&app, &moved).text, "later updated");
    app.cmd("undo").unwrap();
    app.explorer_history(false).unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(document(&app, &old).text, "old");
    assert!(!added.exists());
    app.focus(Focus::Code);
    app.cmd("redo").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(document(&app, &moved).text, "updated");
    assert_eq!(document(&app, &added).text, "created");
}

#[test]
fn identical_peer_text_cannot_mask_a_different_undo_head() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let main = root.join("main.txt");
    fs::write(&main, "old").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(main.clone(), None).unwrap();
    let (op, fresh) = create_file(&root, "peer.txt");
    let peer = fresh.after.clone();
    app.apply_resource_group(vec![op], BufferGroup(vec![text_change(&main), fresh]))
        .unwrap();
    app.cmd("undo").unwrap();
    assert!(app.review.is_some());
    let id = app.tabs.find_path(&peer).unwrap();
    let doc = app.tabs.docs.iter_mut().find(|doc| doc.id == id).unwrap();
    let editor = app.editors.get_mut(&id).unwrap();
    editor.set_head(0, false);
    editor.insert(doc, "!");
    editor.backspace(doc);
    assert_eq!(doc.text, "created");
    assert!(app.finish_review(app.review_id, true).is_err());
    assert!(app.cmd("undo").is_err());
    assert!(app.explorer_history(false).is_err());
    assert_eq!(document(&app, &main).text, "updated");
    assert_eq!(document(&app, &peer).text, "created");
    assert_eq!(fs::read_to_string(&peer).unwrap(), "");
    assert_eq!(app.files.history.undo.len(), 1);
    assert!(app.files.history.redo.is_empty());
}

#[test]
fn editor_undo_restores_deleted_peer_and_redo_removes_it_with_the_text_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let main = root.join("main.txt");
    let removed = root.join("removed.txt");
    fs::write(&main, "old").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(main.clone(), None).unwrap();
    // Reversing a creation gives a real removal step without touching the
    // user's system recycle bin, even when the removal is replayed.
    let (op, _) = create_file(&root, "removed.txt");
    let deletion = journal::apply(vec![op]).unwrap().reverse().unwrap();
    assert_eq!(deletion.operations()[0].kind, Kind::Trash);
    app.finish_file_step(
        Direction::Forward,
        deletion,
        Some(Arc::new(BufferGroup(vec![text_change(&main)]))),
        false,
    );
    assert!(!removed.exists());
    app.cmd("undo").unwrap();
    assert!(app.ui.review.get_untracked().contains("removed.txt"));
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(fs::read_to_string(&removed).unwrap(), "");
    assert_eq!(document(&app, &main).text, "old");
    app.cmd("redo").unwrap();
    assert!(app.ui.review.get_untracked().contains("removed.txt"));
    app.finish_review(app.review_id, true).unwrap();
    assert!(!removed.exists());
    assert_eq!(document(&app, &main).text, "updated");
    assert_eq!(fs::read_to_string(&main).unwrap(), "old");
}

#[test]
fn editor_redo_reopens_a_closed_rename_source_only_after_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let main = root.join("main.txt");
    let source = root.join("source.txt");
    let target = root.join("target.txt");
    fs::write(&main, "old").unwrap();
    fs::write(&source, "old").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(main.clone(), None).unwrap();
    let origin = app.tabs.active;
    let mut peer = text_change(&source);
    peer.after = target.clone();
    let rename = Operation::prepare(&root, Kind::Move, Some(&source), "target.txt").unwrap();
    app.apply_resource_group(vec![rename], BufferGroup(vec![text_change(&main), peer]))
        .unwrap();
    app.cmd("undo").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    let old_id = document(&app, &source).id;
    app.act(Action::Close(old_id)).unwrap();
    app.cmd("redo").unwrap();
    assert!(app.ui.review.get_untracked().contains("Reopen"));
    app.finish_review(app.review_id, false).unwrap();
    assert!(app.tabs.find_path(&source).is_none());
    assert!(source.exists() && !target.exists());
    assert_eq!(document(&app, &main).text, "old");
    app.cmd("redo").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(app.tabs.active, origin);
    assert!(!source.exists() && app.tabs.find_path(&source).is_none());
    let reopened = document(&app, &target);
    assert_ne!(reopened.id, old_id);
    assert_eq!(reopened.text, "updated");
    assert_eq!(fs::read_to_string(&target).unwrap(), "old");
    let new_id = reopened.id;
    app.tabs.select(new_id);
    app.cmd("undo").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(app.tabs.active, Some(new_id));
    assert_eq!(document(&app, &source).id, new_id);
    assert_eq!(document(&app, &source).text, "old");
    assert_eq!(document(&app, &main).text, "old");
}

fn move_only(app: &mut App, from: &Path, name: &str) {
    let op = Operation::prepare(&app.root, Kind::Move, Some(from), name).unwrap();
    app.apply_resource_group(vec![op], BufferGroup::default())
        .unwrap();
}

fn confirm_path_command(app: &mut App, command: &str) {
    app.cmd(command).unwrap();
    assert!(app.review.is_some(), "missing {command} file review");
    app.finish_review(app.review_id, true).unwrap();
    assert!(app.review.is_none());
}

#[test]
fn path_only_move_preserves_dirty_selection_revision_and_order_of_text_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let old = root.join("old.txt");
    let moved = root.join("moved.txt");
    let raw = "\u{feff}old\r\nline\n";
    fs::write(&old, raw).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(old.clone(), None).unwrap();
    let (doc, editor) = app.active().unwrap();
    editor.set_head(0, false);
    editor.insert(doc, "pre ");
    editor.set_head(4, false);
    editor.set_head(7, true);
    let (id, revision) = (doc.id, doc.revision);
    move_only(&mut app, &old, "moved.txt");
    let (doc, editor) = app.active().unwrap();
    assert_eq!((doc.id, doc.revision), (id, revision));
    assert_eq!((editor.anchor, editor.head), (4, 7));
    assert!(doc.dirty());
    editor.insert(doc, "new");
    app.cmd("undo").unwrap();
    assert!(app.review.is_none());
    assert_eq!(document(&app, &moved).text, "pre old\nline\n");
    let (doc, editor) = app.active().unwrap();
    let revision = doc.revision;
    let selection = (editor.anchor, editor.head);

    for (cmd, before, after) in [("undo", &moved, &old), ("redo", &old, &moved)] {
        app.cmd(cmd).unwrap();
        let body = app.ui.review.get_untracked();
        assert!(body.contains("old.txt") && body.contains("moved.txt"));
        assert!(!body.contains("Also change unsaved text"));
        app.finish_review(app.review_id, false).unwrap();
        assert!(before.exists() && !after.exists());
        assert_eq!(document(&app, before).revision, revision);
        confirm_path_command(&mut app, cmd);
        assert!(!before.exists());
        assert_eq!(fs::read_to_string(after).unwrap(), raw);
        assert_eq!(app.tabs.active, Some(id));
        let (doc, editor) = app.active().unwrap();
        assert_eq!(doc.path.as_ref(), Some(after));
        assert_eq!(doc.revision, revision);
        assert_eq!((editor.anchor, editor.head), selection);
        assert_eq!(doc.disk_text(), "\u{feff}pre old\r\nline\n");
        assert!(doc.dirty());
    }
    app.cmd("redo").unwrap();
    assert!(app.review.is_none());
    assert_eq!(document(&app, &moved).text, "pre new\nline\n");
    app.cmd("undo").unwrap();
    confirm_path_command(&mut app, "undo");
    app.cmd("undo").unwrap();
    assert!(app.review.is_none());
    assert!(!document(&app, &old).dirty());
    assert_eq!(document(&app, &old).disk_text(), raw);
}

#[test]
fn resource_redo_branch_cuts_transitive_dependents_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    for name in ["a", "b", "c"] {
        fs::write(root.join(name), name).unwrap();
    }
    let rename = |from: &str, to: &str| {
        Operation::prepare(&root, Kind::Move, Some(&root.join(from)), to).unwrap()
    };
    app.apply_resource_group(
        vec![rename("a", "first"), rename("b", "second")],
        BufferGroup::default(),
    )
    .unwrap();
    move_only(&mut app, &root.join("second"), "later");
    move_only(&mut app, &root.join("c"), "unrelated");
    for _ in 0..3 {
        app.explorer_history(false).unwrap();
    }
    assert_eq!(app.files.history.redo.len(), 3);
    move_only(&mut app, &root.join("a"), "fork");
    assert_eq!(app.files.history.redo.len(), 1);
    app.explorer_history(true).unwrap();
    assert!(
        root.join("fork").exists() && root.join("b").exists() && root.join("unrelated").exists()
    );
    assert!(!root.join("later").exists());
}

#[test]
fn path_only_closed_move_and_reversal_keep_underlying_saved_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let source = root.join("history.txt");
    let moved = root.join("renamed.txt");
    fs::write(&source, "original").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(source.clone(), None).unwrap();
    let (doc, editor) = app.active().unwrap();
    editor.set_head(0, false);
    editor.insert(doc, "saved ");
    let first = doc.id;
    assert!(app.save(first, false).unwrap());
    app.act(Action::Close(first)).unwrap();
    move_only(&mut app, &source, "renamed.txt");
    assert!(app.tabs.find_path(&moved).is_none());
    app.explorer_history(false).unwrap();
    assert!(app.tabs.find_path(&source).is_none());
    app.open(source.clone(), None).unwrap();
    let new_id = app.tabs.active.unwrap();
    assert_ne!(new_id, first);
    assert_eq!(app.editors[&new_id].history_id(new_id), first);
    confirm_path_command(&mut app, "redo");
    confirm_path_command(&mut app, "undo");
    app.cmd("undo").unwrap();
    assert_eq!(document(&app, &source).text, "original");
    assert_eq!(fs::read_to_string(source).unwrap(), "saved original");
}

#[test]
fn path_only_first_open_after_two_moves_recovers_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let a = root.join("a.txt");
    let b = root.join("b.txt");
    let c = root.join("c.txt");
    fs::write(&a, "same").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    move_only(&mut app, &a, "b.txt");
    move_only(&mut app, &b, "c.txt");
    assert!(app.tabs.find_path(&c).is_none());
    app.open(c.clone(), None).unwrap();
    let doc = document(&app, &c);
    let (id, rev) = (doc.id, doc.revision);
    for (cmd, expected) in [("undo", &b), ("undo", &a), ("redo", &b), ("redo", &c)] {
        confirm_path_command(&mut app, cmd);
        assert_eq!(app.tabs.active, Some(id));
        let doc = document(&app, expected);
        assert_eq!((doc.id, doc.revision), (id, rev));
        assert!(!doc.dirty());
        for path in [&a, &b, &c] {
            assert_eq!(path.exists(), path == expected);
        }
        assert_eq!(fs::read_to_string(expected).unwrap(), "same");
    }
}

#[test]
fn path_only_late_open_of_creation_can_undo_but_replacement_does_not_inherit_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let path = root.join("created.txt");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let (op, _) = create_file(&root, "created.txt");
    app.apply_resource_group(vec![op], BufferGroup::default())
        .unwrap();
    assert!(app.tabs.find_path(&path).is_none());
    app.open(path.clone(), None).unwrap();
    confirm_path_command(&mut app, "undo");
    assert!(!path.exists() && app.tabs.find_path(&path).is_none());
    app.explorer_history(true).unwrap();
    assert!(path.exists());
    app.open(path.clone(), None).unwrap();
    let id = app.tabs.active.unwrap();
    assert!(app.editors[&id].resource_id(false).is_some());
    app.act(Action::Close(id)).unwrap();
    // Keep the original alive so even filesystems that rapidly recycle IDs
    // cannot give the replacement the same identity.
    fs::rename(&path, root.join("saved.txt")).unwrap();
    fs::write(&path, "").unwrap();
    app.open(path.clone(), None).unwrap();
    let (_, editor) = app.active().unwrap();
    assert!(editor.resource_id(false).is_none());
    app.cmd("undo").unwrap();
    assert!(app.review.is_none() && path.exists());
    assert!(root.join("saved.txt").exists());
}

#[test]
fn path_only_peer_starts_mixed_replay_and_blocks_it_when_its_history_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let main = root.join("main.txt");
    let old = root.join("old.txt");
    let moved = root.join("moved.txt");
    fs::write(&main, "old").unwrap();
    fs::write(&old, "peer").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(main.clone(), None).unwrap();
    let main_id = app.tabs.active.unwrap();
    app.open(old.clone(), None).unwrap();
    let peer = app.tabs.active.unwrap();
    let rename = Operation::prepare(&root, Kind::Move, Some(&old), "moved.txt").unwrap();
    app.apply_resource_group(vec![rename], BufferGroup(vec![text_change(&main)]))
        .unwrap();
    assert_eq!(app.tabs.active, Some(peer));
    assert_eq!(document(&app, &main).text, "updated");
    confirm_path_command(&mut app, "undo");
    assert_eq!(document(&app, &main).text, "old");
    assert_eq!(document(&app, &old).id, peer);
    confirm_path_command(&mut app, "redo");
    assert_eq!(document(&app, &main).text, "updated");
    assert_eq!(document(&app, &moved).id, peer);

    app.tabs.select(main_id);
    app.cmd("undo").unwrap();
    assert!(app.review.is_some());
    let doc = app.tabs.docs.iter_mut().find(|d| d.id == peer).unwrap();
    let editor = app.editors.get_mut(&peer).unwrap();
    editor.set_head(0, false);
    editor.insert(doc, "!");
    editor.backspace(doc);
    assert_eq!(doc.text, "peer");
    assert!(app.finish_review(app.review_id, true).is_err());
    assert!(app.explorer_history(false).is_err());
    assert_eq!(document(&app, &main).text, "updated");
    assert_eq!(fs::read_to_string(&main).unwrap(), "old");
    assert!(moved.exists() && !old.exists());
    assert_eq!(app.files.history.undo.len(), 1);
}
