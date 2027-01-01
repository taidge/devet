use super::*;
use serde_json::json;

fn sample(root: &Path) -> Layout {
    let tab = |id, place| Tab {
        id,
        place,
        cwd: root.join("missing 子目录"),
        profile: Some("PowerShell 7".into()),
        name: Some(format!("Tab {id}")),
        icon: Some("term-history".into()),
        color: Some("Green".into()),
        rows: 18,
        cols: 96,
        fixed_cols: Some(96),
        // Storage transports the exact bytes. Only the terminal parser
        // decides which controls may appear in a revived screen.
        replay: "\x1b[32m格子\x1b[0m\r\n\x1b]0;title\x07".into(),
    };
    Layout {
        tabs: vec![
            tab(5, Place::Panel),
            tab(34, Place::Left),
            tab(70, Place::Panel),
            tab(81, Place::Right),
        ],
        pairs: vec![[70, 5]],
        mru: vec![34, 5, 70, 81],
        panel_open: true,
        left_open: true,
        right_open: true,
        focused: true,
    }
}

#[test]
fn separate_snapshots_round_trip_without_appearing_in_recent_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let other = root.join("other");
    let store = Store::at(root.join("state"));
    store.clear_terminals(root).unwrap();
    assert!(!store.0.exists());
    let initial = sample(root);
    store.save_terminals(root, &initial).unwrap();
    assert!(store.recent().is_empty());
    assert!(store.load(root).is_none());
    assert_eq!(store.load_terminals(root), Some(initial.clone()));
    assert!(!initial.tabs[0].cwd.exists());
    assert!(store.load_terminals(&other).is_none());
    store.save_terminals(&other, &Layout::default()).unwrap();
    assert_eq!(store.load_terminals(&other), Some(Layout::default()));

    let mut changed = initial;
    changed.panel_open = false;
    changed.tabs[0].replay.clear();
    store.save_terminals(root, &changed).unwrap();
    let session = Session {
        root: root.to_owned(),
        ..Session::default()
    };
    store.save(&session).unwrap();
    assert_eq!(store.recent(), [root]);
    assert_eq!(store.load_terminals(root), Some(changed));
    let path = store.file(root).with_extension("terminals.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&store.0).unwrap().permissions().mode() & 0o077,
            0
        );
    }
    store.clear_terminals(root).unwrap();
    store.clear_terminals(root).unwrap();
    assert!(!path.exists());
    assert_eq!(store.load(root).unwrap().root, root);
    assert!(store.load_terminals(&other).is_some());
}

#[test]
fn malformed_layouts_cannot_replace_the_last_valid_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = Store::at(root.join("private"));
    let initial = sample(root);
    store.save_terminals(root, &initial).unwrap();
    let invalid: &[fn(&mut Layout)] = &[
        |s| s.tabs[0].id = 0,
        |s| {
            s.tabs[3].id = i64::MAX as u64 + 1;
            s.mru[3] = s.tabs[3].id;
        },
        |s| s.tabs[1].id = 5,
        |s| s.mru.truncate(3),
        |s| s.mru[2] = 34,
        |s| s.mru[2] = 72,
        |s| s.pairs[0] = [70, 70],
        |s| s.pairs[0] = [34, 5],
        |s| s.pairs[0] = [70, 99],
        |s| s.pairs.push([5, 70]),
        |s| s.tabs[1].place = Place::Right,
        |s| s.right_open = false,
        |s| s.tabs[0].cwd = "relative".into(),
        |s| s.tabs[0].cwd.push("../parent"),
        |s| s.tabs[0].cwd.push("bad\0dir"),
        |s| s.tabs[0].profile = Some("x".repeat(257)),
        |s| s.tabs[0].name = Some("串".repeat(129)),
        |s| s.tabs[0].name = Some(" \t".into()),
        |s| s.tabs[0].color = Some("red\n".into()),
        |s| s.tabs[0].icon = Some("\u{202e}unsafe".into()),
        |s| s.tabs[0].rows = 0,
        |s| s.tabs[0].rows = 301,
        |s| s.tabs[0].cols = 1,
        |s| s.tabs[0].cols = 601,
        |s| s.tabs[0].fixed_cols = Some(1),
        |s| s.tabs[0].fixed_cols = Some(601),
        |s| s.tabs[0].replay = "é".repeat(MAX_REPLAY / 2 + 1),
    ];
    for (i, edit) in invalid.iter().enumerate() {
        let mut bad = initial.clone();
        edit(&mut bad);
        assert!(store.save_terminals(root, &bad).is_err(), "edit {i}");
    }
    assert!(
        store
            .save_terminals(Path::new("relative"), &initial)
            .is_err()
    );
    assert_eq!(store.load_terminals(root), Some(initial));
}

#[test]
fn invalid_or_foreign_disk_data_is_ignored_and_can_be_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = Store::at(root.join("private"));
    let path = store.file(root).with_extension("terminals.json");
    let layout = sample(root);
    store.save_terminals(root, &layout).unwrap();
    let good: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (field, value) in [
        ("/version", json!(2)),
        ("/root", json!(root.join("other"))),
        ("/layout/tabs/1/rows", json!(0)),
        ("/layout/tabs/0/id", json!(u64::MAX)),
        ("/layout/mru", json!(vec![5; MAX_TABS + 1])),
        ("/layout/pairs", json!([[70, 34]])),
    ] {
        let mut bad = good.clone();
        *bad.pointer_mut(field).unwrap() = value;
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(store.load_terminals(root).is_none(), "{field}");
    }
    fs::write(&path, b"{").unwrap();
    assert!(store.load_terminals(root).is_none());
    fs::File::create(&path)
        .unwrap()
        .set_len(MAX_FILE + 1)
        .unwrap();
    assert!(store.load_terminals(root).is_none());
    store.clear_terminals(root).unwrap();
    assert!(!path.exists());
}

#[test]
fn exact_limits_and_escaped_file_budget_are_checked_separately() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = Store::at(root.join("private"));
    let mut layout = sample(root);
    let mut tab = layout.tabs[0].clone();
    tab.rows = 300;
    tab.cols = 600;
    tab.fixed_cols = None;
    tab.name = Some("🌊".repeat(128));
    tab.profile = Some("a".repeat(256));
    tab.replay = "b".repeat(MAX_REPLAY);
    layout.tabs[0].replay = tab.replay.clone();
    for n in 0..(MAX_TABS - layout.tabs.len()) {
        tab.id = i64::MAX as u64 - n as u64;
        layout.tabs.push(tab.clone());
        layout.mru.push(tab.id);
    }
    store.save_terminals(root, &layout).unwrap();
    assert!(store.load_terminals(root).unwrap() == layout);
    tab.id = 44;
    layout.tabs.push(tab);
    layout.mru.push(44);
    assert!(!layout.valid());
    layout.mru.pop();
    layout.tabs.pop();
    for tab in &mut layout.tabs {
        tab.replay = "\x1b".repeat(MAX_REPLAY);
    }
    assert!(store.save_terminals(root, &layout).is_err());
    assert!(store.load_terminals(root).unwrap().tabs[0].replay == "b".repeat(MAX_REPLAY));
}

#[cfg(windows)]
#[test]
fn only_absolute_drive_directories_can_be_revived() {
    assert!(directory(Path::new(r"C:\checkout")));
    assert!(directory(Path::new(r"\\?\C:\checkout")));
    for path in [
        r"C:partial",
        r"\rooted",
        r"\\server\share",
        r"\\.\pipe\name",
        r"C:\test:stream",
    ] {
        assert!(!directory(Path::new(path)));
    }
}

#[test]
fn a_non_file_target_is_not_overwritten_or_removed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = Store::at(root.join("private"));
    let path = store.file(root).with_extension("terminals.json");
    fs::create_dir_all(&path).unwrap();
    assert!(store.save_terminals(root, &sample(root)).is_err());
    assert!(store.load_terminals(root).is_none());
    assert!(store.clear_terminals(root).is_err());
    assert!(path.is_dir());
}

#[cfg(unix)]
#[test]
fn refuses_linked_files_and_redirected_parent_directories() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = Store::at(root.join("private"));
    let layout = sample(root);
    let target = root.join("untouched");
    fs::write(&target, b"private content").unwrap();
    fs::create_dir(&store.0).unwrap();
    let path = store.file(root).with_extension("terminals.json");
    for hard in [false, true] {
        if hard {
            fs::hard_link(&target, &path).unwrap();
        } else {
            symlink(&target, &path).unwrap();
        }
        assert!(store.load_terminals(root).is_none());
        assert!(store.save_terminals(root, &layout).is_err());
        assert!(store.clear_terminals(root).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"private content");
        fs::remove_file(&path).unwrap();
    }
    symlink(&store.0, root.join("redirected")).unwrap();
    let redirected = Store::at(root.join("redirected/nested"));
    assert!(redirected.save_terminals(root, &layout).is_err());
    assert!(!store.0.join("nested").exists());
}
