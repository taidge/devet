//! End-to-end tests exercise the platform watcher, not synthetic rename pairs.
#![cfg(any(windows, unix))]

use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};

fn wait(app: &mut App, ready: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll();
        if ready(app) && app.disk.reading.is_none() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{}",
            app.ui.status.get_untracked()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn edit(app: &mut App) {
    let (doc, editor) = app.active().unwrap();
    editor.set_head(0, false);
    editor.insert(doc, "draft ");
    app.edited();
}

#[test]
fn renamed_dirty_editor_keeps_undo_when_original_name_is_reused() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let old = root.join("memo.txt");
    let next = root.join("草稿.txt");
    let last = root.join("after-save.txt");
    fs::write(&old, "original").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.test_start_monitor();
    app.open(old.clone(), None).unwrap();
    let id = app.tabs.active.unwrap();
    edit(&mut app);
    app.compare_source = Some(old.clone());
    fs::rename(&old, &next).unwrap();
    fs::write(&old, "unrelated").unwrap();
    wait(&mut app, |app| app.tabs.find_path(&next) == Some(id));
    assert_eq!(app.tabs.active, Some(id));
    assert_eq!(app.compare_source.as_ref(), Some(&next));
    assert!(app.tabs.current().unwrap().dirty());
    assert_eq!(app.tabs.current().unwrap().text, "draft original");
    app.cmd("undo").unwrap();
    assert_eq!(app.tabs.current().unwrap().text, "original");
    app.cmd("redo").unwrap();
    // Atomic save changes the underlying file ID. Its own notifications
    // must not interfere with a subsequent, genuine rename.
    assert!(app.save(id, false).unwrap());
    fs::rename(&next, &last).unwrap();
    wait(&mut app, |app| app.tabs.find_path(&last) == Some(id));
    assert_eq!(fs::read_to_string(old).unwrap(), "unrelated");
    assert_eq!(fs::read_to_string(last).unwrap(), "draft original");
    assert_eq!(app.tabs.docs.len(), 1);
    assert!(!app.disk.missing(id));
}

#[test]
fn renamed_parent_and_child_follow_independent_identities_across_a_batch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let src = root.join("source");
    let middle = root.join("middle");
    let dest = root.join("dest");
    fs::create_dir_all(src.join("nested")).unwrap();
    let old = src.join("nested/first.txt");
    let second = src.join("nested/second.txt");
    for path in [&old, &second] {
        fs::write(path, "same").unwrap();
    }
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(second, None).unwrap();
    let b = app.tabs.active.unwrap();
    app.open(old.clone(), None).unwrap();
    let a = app.tabs.active.unwrap();
    edit(&mut app);
    app.test_start_monitor();
    fs::rename(old, src.join("nested/changed.txt")).unwrap();
    fs::rename(&src, &middle).unwrap();
    fs::rename(&middle, &dest).unwrap();
    wait(&mut app, |app| {
        app.tabs.find_path(&dest.join("nested/changed.txt")) == Some(a)
            && app.tabs.find_path(&dest.join("nested/second.txt")) == Some(b)
    });
    assert_eq!(app.tabs.current().unwrap().text, "draft same");
    assert!(app.expanded.contains(&dest.join("nested")));
    assert!(!app.expanded.contains(&src));
}

#[test]
fn rename_onto_another_open_buffer_does_not_join_or_overwrite_dirty_tabs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let from = root.join("from.txt");
    let to = root.join("to.txt");
    fs::write(&from, "source").unwrap();
    fs::write(&to, "destination").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(to.clone(), None).unwrap();
    edit(&mut app);
    let target = app.tabs.active.unwrap();
    app.open(from.clone(), None).unwrap();
    edit(&mut app);
    let source = app.tabs.active.unwrap();
    app.test_start_monitor();
    fs::rename(&from, &to).unwrap();
    wait(&mut app, |app| app.disk.missing(source));
    assert_eq!(app.tabs.find_path(&from), Some(source));
    assert_eq!(app.tabs.find_path(&to), Some(target));
    assert_eq!(app.tabs.current().unwrap().text, "draft source");
    let other = app.tabs.docs.iter().find(|doc| doc.id == target).unwrap();
    assert_eq!(other.text, "draft destination");
    assert!(other.dirty());
    assert_eq!(app.disk.alerts[&target], "changed");
}

#[test]
fn obsolete_destination_and_previous_workspace_cannot_redirect_an_editor() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let from = root.join("before.txt");
    let to = root.join("after.txt");
    fs::write(&from, "identical").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(from.clone(), None).unwrap();
    edit(&mut app);
    app.test_start_monitor();
    fs::rename(&from, &to).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let (epoch, batch) = loop {
        if let Message::Disk(epoch, batch) = app
            .rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
            && batch.renames.targets().iter().any(|(path, _)| path == &to)
        {
            break (epoch, batch);
        }
    };
    // Simulate an already queued callback whose target was replaced before
    // dispatch. Keep the original alive so its ID cannot be reused.
    fs::rename(&to, root.join("parked.txt")).unwrap();
    fs::write(&to, "identical").unwrap();
    app.disk_changed(epoch, batch);
    assert_eq!(app.tabs.current().unwrap().path.as_ref(), Some(&from));
    assert_eq!(app.tabs.current().unwrap().text, "draft identical");
    let old_version = app.index_version;
    let other = tempfile::tempdir().unwrap();
    app.root = dunce::canonicalize(other.path()).unwrap();
    app.start_monitor();
    app.disk_changed(
        epoch,
        workspace::DiskEvents {
            structure: true,
            ..Default::default()
        },
    );
    assert_eq!(app.index_version, old_version);
}

#[test]
fn history_follows_a_closed_file_and_then_its_containing_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    let src = root.join("item.txt");
    let same = root.join("renamed-item.txt");
    let first = root.join("folder/item.txt");
    let second = root.join("renamed/item.txt");
    fs::write(&src, "saved text").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.store = Some(devet_storage::Store::at(store.path().to_owned()));
    app.test_start_monitor();
    app.local_create(&src, "Version").unwrap();
    wait(&mut app, |app| app.history_path_tracked(&src));
    fs::rename(&src, &same).unwrap();
    wait(&mut app, |app| app.history_path_tracked(&same));
    fs::rename(&same, &first).unwrap();
    wait(&mut app, |app| app.history_path_tracked(&first));
    fs::rename(root.join("folder"), root.join("renamed")).unwrap();
    wait(&mut app, |app| app.history_path_tracked(&second));
    let archive = app.local_archive().unwrap();
    let entries = archive.entries(&second).unwrap();
    assert_eq!(entries.len(), 4);
    assert!(entries[0].source.starts_with("File Moved"));
    assert!(entries[1].source.starts_with("File Moved"));
    assert!(entries[2].source.starts_with("File Renamed"));
    assert_eq!(entries[3].source, "Version");
    for entry in entries {
        assert_eq!(archive.read(&entry).unwrap(), "saved text");
    }
    assert!(archive.entries(&src).unwrap().is_empty());
    assert!(app.tabs.docs.is_empty());
}
