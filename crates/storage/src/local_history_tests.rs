use super::*;
use tempfile::TempDir;

const MANY: Limits = Limits {
    max_entries: 50,
    merge_ms: 0,
};

fn workspace() -> (TempDir, Archive, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(not(windows))]
    let base = fs::canonicalize(temp.path()).unwrap();
    #[cfg(windows)]
    let base = temp.path().to_owned();
    let root = base.join("project");
    fs::create_dir(&root).unwrap();
    let archive = Store::at(base.join("state")).local_history(&root);
    (temp, archive, root.join("目录").join("note.rs"))
}

#[test]
fn lazy_workspace_handles_and_snapshots_survive_reopening_without_touching_the_resource() {
    let (_temp, archive, path) = workspace();
    let store = Store::at(archive.root.parent().unwrap().join("state"));
    assert!(!store.0.exists());
    let other = store.local_history(&archive.root.with_file_name("other"));
    assert!(!store.0.exists());
    let raw = "\u{feff}original 🦀\r\nsecond\rlast";
    let first = archive.add(&path, raw, "File Saved", 10, MANY).unwrap();
    assert!(valid_id(&first.id));
    let file = archive.location(&first).unwrap();
    assert!(file.starts_with(store.0.join("history")));
    assert_eq!(fs::read(&file).unwrap(), raw.as_bytes());
    assert!(!path.exists());
    let reopened = store.local_history(&archive.root);
    assert_eq!(reopened.entries(&path).unwrap(), [first.clone()]);
    assert_eq!(reopened.read(&first).unwrap(), raw);
    assert!(other.all().unwrap().is_empty());
    assert!(other.read(&first).is_err());
    assert!(other.remove(&[first.clone()]).is_err());
    assert!(
        reopened
            .add(&other.root.join("x"), "body", "save", 11, MANY)
            .is_err()
    );
    assert_eq!(archive.read(&first).unwrap(), raw);
}

#[test]
fn merge_replaces_only_the_latest_matching_source_with_a_fresh_identity() {
    let (_temp, archive, path) = workspace();
    let limits = Limits {
        max_entries: 2,
        merge_ms: 10,
    };
    let add = |source, time| {
        archive
            .add(&path, &format!("v{time}"), source, time, limits)
            .unwrap()
    };
    let a = add("save", 10);
    let file_a = archive.location(&a).unwrap();
    let unrelated = archive
        .add(&path.with_file_name("other"), "b", "save", 11, limits)
        .unwrap();
    let b = add("save", 20);
    assert_ne!(a.id, b.id);
    assert!(!file_a.exists());
    assert!(archive.read(&a).is_err());
    assert!(archive.remove(&[a]).is_err());
    let c = add("save", 31);
    assert_eq!(archive.entries(&path).unwrap(), [c.clone(), b.clone()]);
    let d = add("manual", 32);
    assert!(archive.read(&b).is_err());
    assert_eq!(archive.entries(&path).unwrap(), [d.clone(), c]);
    let e = add("save", 33);
    assert_eq!(archive.all().unwrap(), [e.clone(), d.clone(), unrelated]);
    assert_eq!(
        archive.paths().unwrap(),
        [path.clone(), path.with_file_name("other")]
    );
    assert!(archive.add(&path, "old", "save", 1, limits).is_err());
    assert_eq!(archive.entries(&path).unwrap(), [e, d]);
}

#[test]
fn zero_window_ties_and_atomic_reviewed_deletion_do_not_remove_new_records() {
    let (_temp, archive, path) = workspace();
    let a = archive.add(&path, "a", "save", 55, MANY).unwrap();
    let b = archive.add(&path, "b", "save", 55, MANY).unwrap();
    let reviewed = archive.all().unwrap();
    assert_eq!(reviewed, [b.clone(), a.clone()]);
    let renamed = archive.rename(&a, "基线").unwrap();
    assert_eq!(renamed.id, a.id);
    assert_eq!(archive.read(&renamed).unwrap(), "a");
    assert!(archive.rename(&a, "stale").is_err());
    assert!(archive.read(&a).is_err());
    assert!(archive.location(&a).is_err());
    assert!(archive.remove(&reviewed).is_err());
    assert_eq!(archive.read(&b).unwrap(), "b");
    let selection = archive.all().unwrap();
    let stale_location = archive.location(&renamed).unwrap();
    let newest = archive.add(&path, "c", "save", 56, MANY).unwrap();
    archive.remove(&selection).unwrap();
    assert_eq!(archive.all().unwrap(), [newest]);
    assert!(!stale_location.exists());
    assert!(archive.remove(&selection).is_err());
    archive.remove(&[]).unwrap();
}

#[test]
fn prefix_relocation_merges_destination_histories_with_per_file_retention() {
    let (_temp, archive, path) = workspace();
    let from = path.parent().unwrap();
    let to = archive.root.join("new");
    let target = to.join("note.rs");
    let nested = from.join("sub").join("other");
    let sibling = archive.root.join("目录-2").join("note.rs");
    let add = |p: &Path, t| archive.add(p, &format!("{t}"), "saved", t, MANY).unwrap();
    let old = add(&path, 1);
    let other = add(&sibling, 2);
    let existing = add(&target, 3);
    let sub = add(&nested, 4);
    let latest = add(&path, 5);
    let location = archive.location(&latest).unwrap();
    let old_location = archive.location(&old).unwrap();
    archive.relocate(from, &to, 2).unwrap();
    assert!(archive.entries(&path).unwrap().is_empty());
    assert!(archive.entries(&nested).unwrap().is_empty());
    assert_eq!(archive.entries(&sibling).unwrap(), [other]);
    assert!(!old_location.exists());
    assert!(archive.read(&latest).is_err());
    assert!(archive.remove(&[sub]).is_err());
    let moved = archive.entries(&target).unwrap();
    assert_eq!(moved.len(), 2);
    assert_eq!(moved[0].id, latest.id);
    assert_eq!(moved[1], existing);
    assert_eq!(archive.read(&moved[0]).unwrap(), "5");
    assert_eq!(archive.location(&moved[0]).unwrap(), location);
    let child = to.join("sub").join("other");
    let child_entry = archive.entries(&child).unwrap().remove(0);
    assert_eq!(archive.read(&child_entry).unwrap(), "4");
    archive.relocate(&child, &target, 2).unwrap();
    assert!(archive.entries(&child).unwrap().is_empty());
    assert_eq!(archive.entries(&target).unwrap()[1].id, child_entry.id);
    assert!(archive.read(&existing).is_err());
}

#[test]
fn invalid_inputs_and_overlarge_snapshots_never_drop_existing_state() {
    let (_temp, archive, path) = workspace();
    let data = "🐈".repeat(MAX_TEXT / 4);
    let good = archive.add(&path, &data, "valid", 1, MANY).unwrap();
    assert_eq!(archive.read(&good).unwrap(), data);
    for text in [&format!("{data}X")[..], "has\0nul"] {
        assert!(archive.add(&path, text, "valid", 2, MANY).is_err());
    }
    for label in ["", " \t", "bad\nname", "\u{202e}hidden", &"a".repeat(4097)] {
        assert!(archive.add(&path, "x", label, 2, MANY).is_err());
        assert!(archive.rename(&good, label).is_err());
    }
    for bad in [
        PathBuf::from("relative"),
        archive.root.clone(),
        archive.root.join("..").join("outside"),
        archive.root.join("dir").join("..").join("slot"),
    ] {
        assert!(archive.add(&bad, "x", "source", 2, MANY).is_err());
        assert!(archive.entries(&bad).is_err());
        assert!(archive.relocate(&path, &bad, 2).is_err());
    }
    assert!(
        archive
            .add(
                &path,
                "x",
                "source",
                2,
                Limits {
                    max_entries: 0,
                    ..MANY
                }
            )
            .is_err()
    );
    assert_eq!(archive.all().unwrap(), [good]);
}

#[test]
fn indexes_reject_traversal_duplicates_foreign_roots_and_unsafe_ids_even_with_a_valid_crc() {
    let (_temp, archive, path) = workspace();
    let first = archive.add(&path, "a", "save", 1, MANY).unwrap();
    archive.add(&path, "b", "save", 2, MANY).unwrap();
    let index = archive.index();
    let raw = fs::read(&index).unwrap();
    for n in 0..7 {
        let mut edited: Index = serde_json::from_slice(&raw).unwrap();
        match n {
            0 => edited.rows[0].entry.id = "../entries.json".into(),
            1 => edited.rows[0].entry.id = first.id.clone(),
            2 => edited.rows[0].entry.path = archive.root.join("../other"),
            3 => edited.root = archive.root.with_file_name("another"),
            4 => edited.rows.reverse(),
            5 => edited.rows[0].bytes = MAX_TEXT + 1,
            _ => edited.version += 1,
        }
        edited.crc = edited.checksum().unwrap();
        let invalid = serde_json::to_vec(&edited).unwrap();
        fs::write(&index, &invalid).unwrap();
        assert!(archive.all().is_err());
        assert!(archive.paths().is_err());
        assert!(archive.remove(std::slice::from_ref(&first)).is_err());
        assert!(archive.add(&path, "z", "save", 5, MANY).is_err());
        assert_eq!(fs::read(&index).unwrap(), invalid);
    }
    let mut edited: Index = serde_json::from_slice(&raw).unwrap();
    edited.rows[0].entry.source = "unreviewed edit".into();
    fs::write(&index, serde_json::to_vec(&edited).unwrap()).unwrap();
    assert!(archive.all().is_err());
    File::options()
        .write(true)
        .open(&index)
        .unwrap()
        .set_len(MAX_INDEX as u64 + 1)
        .unwrap();
    assert!(archive.all().is_err());
}

#[test]
fn corrupt_payloads_are_checked_lazily_and_cannot_cause_a_partial_remove() {
    let (_temp, archive, path) = workspace();
    let first = archive.add(&path, "ok", "save", 1, MANY).unwrap();
    let other = archive.add(&path, "xx", "save", 2, MANY).unwrap();
    let file = archive.location(&other).unwrap();
    let reviewed = archive.all().unwrap();
    for data in [[0xff, 0xff], [0, 1], *b"yy"] {
        fs::write(&file, data).unwrap();
        assert_eq!(archive.all().unwrap(), reviewed);
        assert!(archive.location(&other).is_err());
        assert!(archive.read(&other).is_err());
        assert!(archive.remove(&[first.clone(), other.clone()]).is_err());
        assert_eq!(archive.read(&first).unwrap(), "ok");
    }
}

#[test]
fn independent_windows_cannot_overwrite_each_others_saves() {
    let (_temp, archive, path) = workspace();
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for writer in 0..4 {
            let (archive, path, start) = (archive.clone(), &path, &start);
            scope.spawn(move || {
                start.wait();
                for i in 0..4 {
                    let time = i * 4 + writer;
                    archive
                        .add(path, &time.to_string(), "save", time, MANY)
                        .unwrap();
                }
            });
        }
    });
    let records = archive.all().unwrap();
    assert_eq!(records.len(), 16);
    for (i, record) in records.iter().enumerate() {
        assert_eq!(record.timestamp, 15 - i as i64);
        assert_eq!(archive.read(record).unwrap(), record.timestamp.to_string());
    }
}

#[test]
fn watcher_listing_does_not_need_the_payload_but_never_trusts_unchecked_paths() {
    let (_temp, archive, path) = workspace();
    let item = archive.add(&path, "foo", "save", 1, MANY).unwrap();
    fs::remove_file(archive.location(&item).unwrap()).unwrap();
    assert_eq!(archive.paths().unwrap(), [path]);
    assert!(archive.read(&item).is_err());
    assert!(archive.all().is_err());
    fs::write(archive.index(), b"not an index").unwrap();
    assert!(archive.paths().is_err());
}

#[cfg(any(windows, unix))]
#[test]
fn hard_links_are_not_read_renamed_or_pruned() {
    let (_temp, archive, path) = workspace();
    let item = archive.add(&path, "file", "save", 1, MANY).unwrap();
    let old = archive.location(&item).unwrap();
    let alias = archive.root.join("linked");
    fs::hard_link(&old, &alias).unwrap();
    assert!(archive.read(&item).is_err());
    assert!(archive.rename(&item, "renamed").is_err());
    assert!(
        archive
            .add(
                &path,
                "new",
                "save",
                2,
                Limits {
                    max_entries: 1,
                    merge_ms: 0
                }
            )
            .is_err()
    );
    assert!(archive.remove(std::slice::from_ref(&item)).is_err());
    assert_eq!(fs::read_to_string(&alias).unwrap(), "file");
    fs::remove_file(alias).unwrap();
    assert_eq!(archive.read(&item).unwrap(), "file");
}

#[cfg(windows)]
#[test]
fn denied_atomic_replace_leaves_old_entry_and_no_pending_snapshots() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_temp, archive, path) = workspace();
    let item = archive.add(&path, "original", "save", 1, MANY).unwrap();
    let count = || fs::read_dir(&archive.home).unwrap().count();
    let before = count();
    let reader = File::options()
        .read(true)
        .share_mode(1 | 2)
        .open(archive.index())
        .unwrap();
    assert!(
        archive
            .add(
                &path,
                "new",
                "save",
                2,
                Limits {
                    max_entries: 1,
                    merge_ms: 1
                }
            )
            .is_err()
    );
    drop(reader);
    assert_eq!(count(), before);
    assert_eq!(archive.read(&item).unwrap(), "original");
    assert_eq!(archive.all().unwrap(), [item]);
}

#[cfg(unix)]
#[test]
fn storage_is_private_and_storage_and_workspace_symlinks_are_rejected() {
    use std::os::unix::fs::{MetadataExt, symlink};
    let (_temp, archive, path) = workspace();
    let other = archive.root.join("elsewhere");
    fs::write(&other, "keep").unwrap();
    let entry = archive.add(&path, "data", "save", 1, MANY).unwrap();
    let snapshot = archive.location(&entry).unwrap();
    for p in [&snapshot, &archive.home, &archive.index()] {
        assert_eq!(fs::metadata(p).unwrap().mode() & 0o077, 0);
    }
    fs::remove_file(&snapshot).unwrap();
    symlink(&other, &snapshot).unwrap();
    assert!(archive.read(&entry).is_err());
    assert!(archive.location(&entry).is_err());
    assert!(archive.remove(std::slice::from_ref(&entry)).is_err());
    symlink(&archive.root, archive.root.join("alias")).unwrap();
    assert!(
        archive
            .add(&archive.root.join("alias/other"), "x", "save", 2, MANY)
            .is_err()
    );
    for file in [archive.index(), archive.home.join("history.lock")] {
        fs::remove_file(&file).unwrap();
        symlink(&other, file).unwrap();
        assert!(archive.all().is_err());
    }
    let state = archive.root.join("state");
    fs::create_dir(&state).unwrap();
    symlink(&archive.root, state.join("history")).unwrap();
    assert!(Store::at(state).local_history(&archive.root).all().is_err());
    assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
}

#[test]
fn directory_move_records_each_resource_once_and_rolls_back_invalid_batches() {
    let (_temp, archive, path) = workspace();
    let from = path.parent().unwrap();
    let sibling = from.join("sibling");
    let to = archive.root.join("next");
    archive.add(&path, "stale", "first", 1, MANY).unwrap();
    archive.add(&path, "latest", "second", 2, MANY).unwrap();
    archive.add(&sibling, "another", "saved", 3, MANY).unwrap();
    let before = archive.all().unwrap();
    let file_count = || fs::read_dir(&archive.home).unwrap().count();
    let count = file_count();
    assert!(
        archive
            .relocate_with(from, &to, 2, 4, |file| {
                Some(
                    if file.ends_with("note.rs") {
                        "bad\0data"
                    } else {
                        "safe"
                    }
                    .into(),
                )
            })
            .is_err()
    );
    assert_eq!(file_count(), count);
    assert_eq!(archive.all().unwrap(), before);
    let mut calls = 0;
    archive
        .relocate_with(from, &to, 2, 4, |_| {
            calls += 1;
            Some("on disk".into())
        })
        .unwrap();
    assert_eq!(calls, 2);
    for name in ["note.rs", "sibling"] {
        let versions = archive.entries(&to.join(name)).unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(archive.read(&versions[0]).unwrap(), "on disk");
        assert!(versions[0].source.starts_with("File Moved"));
        assert_eq!(
            archive.read(&versions[1]).unwrap(),
            if name == "note.rs" {
                "latest"
            } else {
                "another"
            }
        );
    }
}
