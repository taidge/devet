use super::*;
use Kind::{Command, Directory};

fn memory(limit: usize) -> History {
    History::open(None, Path::new("memory"), limit).unwrap()
}

fn commands(history: &History, session: u64) -> Vec<String> {
    history
        .entries(Command, "pwsh", session)
        .into_iter()
        .map(|e| e.value)
        .collect()
}

fn record(history: &mut History, session: u64, command: &str) {
    history.record(Command, "pwsh", session, command).unwrap();
}

#[test]
fn recent_order_tracks_repeats_without_losing_pins() {
    let mut h = memory(10);
    record(&mut h, 1, "one");
    let one = h.entries(Command, "pwsh", 1).remove(0);
    h.pin(&one, true).unwrap();
    record(&mut h, 2, "two");
    record(&mut h, 2, "three");
    record(&mut h, 1, "four");
    assert_eq!(commands(&h, 2), ["one", "three", "two", "four"]);
    assert_eq!(commands(&h, 1), ["one", "four", "three", "two"]);
    record(&mut h, 2, "one");
    record(&mut h, 2, "two");
    assert_eq!(commands(&h, 2), ["one", "two", "three", "four"]);
    let first = &h.entries(Command, "pwsh", 1)[0];
    assert!(first.pinned);
    assert_eq!(first.session, Some(2));
    h.pin(first, false).unwrap();
    assert_eq!(commands(&h, 2), ["two", "one", "three", "four"]);
    h.remove(first).unwrap();
    h.pin(first, true).unwrap();
    assert_eq!(commands(&h, 2), ["two", "three", "four"]);
}

#[test]
fn shells_partition_commands_but_directories_share_one_bounded_list() {
    let dir = tempfile::tempdir().unwrap();
    let path = |leaf: &str| dir.path().join(leaf).to_str().unwrap().to_owned();
    let mut h = memory(3);
    record(&mut h, 1, "pwd");
    h.record(Command, "bash", 2, "pwd").unwrap();
    h.record(Directory, "pwsh", 1, &path("a b")).unwrap();
    h.record(Directory, "pwsh", 1, &path("工作区")).unwrap();
    h.record(Directory, "bash", 2, &path("a b")).unwrap();
    let dirs = h.entries(Directory, "pwsh", 2);
    assert_eq!(dirs.len(), 2);
    assert_eq!(dirs[0].value, path("a b"));
    assert_eq!(dirs[0].session, Some(2));
    assert!(dirs.iter().all(|e| e.shell.is_empty()));
    assert_eq!(h.entries(Directory, "zsh", 2), dirs);
    assert_eq!(h.entries(Command, "bash", 1)[0].session, Some(2));
    assert_eq!(h.entries(Command, "pwsh", 2)[0].session, Some(1));
    h.clear_previous(1).unwrap();
    assert_eq!(commands(&h, 1), ["pwd"]);
    assert!(h.entries(Command, "bash", 1).is_empty());
    assert_eq!(h.entries(Directory, "bash", 1)[0].value, path("工作区"));
    assert_eq!(h.entries(Directory, "bash", 1).len(), 1);
}

#[test]
fn pins_survive_capacity_eviction_and_zero_disables_collection() {
    let mut h = memory(2);
    record(&mut h, 1, "pinned");
    h.pin(&h.entries(Command, "pwsh", 1)[0], true).unwrap();
    record(&mut h, 1, "old");
    record(&mut h, 1, "new");
    assert_eq!(commands(&h, 1), ["pinned", "new"]);
    h.set_limit(1).unwrap();
    assert_eq!(commands(&h, 1), ["pinned"]);
    h.set_limit(0).unwrap();
    record(&mut h, 1, "disabled");
    h.set_limit(usize::MAX).unwrap();
    assert_eq!(h.limit, MAX_LIMIT);
    assert!(commands(&h, 1).is_empty());
}

#[test]
fn unsafe_or_incomplete_values_are_ignored_without_rewriting_valid_text() {
    let mut h = memory(30);
    for text in [
        "",
        "   ",
        "one\ntwo",
        "x\r",
        "echo \0",
        "\x1b[3J",
        "\u{7f}",
        "a\tb",
        "a\u{202e}b",
    ] {
        record(&mut h, 1, text);
    }
    h.record(Command, "\0", 1, "bad shell").unwrap();
    h.record(Directory, "pwsh", 1, "./relative").unwrap();
    record(&mut h, 1, &"x".repeat(8193));
    assert!(h.data.rows.is_empty());
    let raw = "  echo 'quoted #命令'  ";
    record(&mut h, 1, raw);
    record(&mut h, 1, raw.trim());
    assert_eq!(commands(&h, 1), [raw.trim(), raw]);
}

#[test]
fn batch_preserves_frame_order_and_skips_invalid_observations_before_disk_access() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("store"));
    let open = || History::open(Some(&store), dir.path(), 4).unwrap();
    let mut h = open();
    h.record_batch(
        "pwsh",
        1,
        &[(Command, "hidden\u{2067}"), (Directory, "relative")],
    )
    .unwrap();
    assert!(!store.0.exists());
    let path = dir.path().to_str().unwrap();
    h.record_batch(
        "pwsh",
        2,
        &[
            (Command, "repeat"),
            (Directory, path),
            (Command, "skipped\u{2028}"),
            (Command, "second"),
            (Command, "repeat"),
        ],
    )
    .unwrap();
    assert_eq!(commands(&h, 2), ["repeat", "second"]);
    assert_eq!(h.entries(Directory, "bash", 2)[0].value, path);
    assert_eq!(open().data.sequence, 4);
    let large = (0..300).map(|i| i.to_string()).collect::<Vec<_>>();
    let batch = large
        .iter()
        .map(|s| (Command, s.as_str()))
        .collect::<Vec<_>>();
    h.record_batch("pwsh", 2, &batch).unwrap();
    assert_eq!(commands(&open(), 2), ["299", "298", "297", "296"]);
}

#[test]
fn reopening_preserves_workspace_pins_but_never_pty_identity_or_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("storage"));
    let root = dir.path().join("project");
    let open = |limit| History::open(Some(&store), &root, limit).unwrap();
    let mut h = open(0);
    record(&mut h, 7, "skip");
    assert!(!store.0.exists());
    h.set_limit(4).unwrap();
    let session = 9_551_305_428_738_817_u64;
    record(&mut h, session, "  git status  ");
    h.pin(&h.entries(Command, "pwsh", session)[0], true)
        .unwrap();
    record(&mut h, session, "git diff");
    h.record(Directory, "pwsh", session, root.to_str().unwrap())
        .unwrap();
    let raw = fs::read_to_string(h.file.as_ref().unwrap()).unwrap();
    assert!(!raw.contains("\"session\":"));
    assert!(!raw.contains(&session.to_string()));
    assert!(!store.file(&root).exists());
    assert!(store.recent().is_empty());
    let previous = open(1);
    assert_eq!(commands(&previous, session), ["  git status  "]);
    let item = &previous.entries(Command, "pwsh", session)[0];
    assert!(item.pinned && item.session.is_none());
    assert_eq!(
        previous.entries(Directory, "pwsh", session)[0].session,
        None
    );
    assert_eq!(commands(&open(4), session), ["  git status  "]);
    let other = History::open(Some(&store), &dir.path().join("other"), 4).unwrap();
    assert!(commands(&other, session).is_empty());
    drop(open(0));
    assert!(commands(&open(4), session).is_empty());
    assert!(open(4).entries(Directory, "pwsh", session).is_empty());
}

#[test]
fn windows_merge_without_resurrecting_deleted_rows_or_claiming_another_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_owned());
    let open = || History::open(Some(&store), dir.path(), 10).unwrap();
    let mut a = open();
    let mut b = open();
    record(&mut a, 1, "shared");
    record(&mut b, 1, "other");
    assert_eq!(commands(&a, 1), ["shared", "other"]);
    let shared = &a.entries(Command, "pwsh", 1)[0];
    b.pin(shared, true).unwrap();
    record(&mut a, 1, "mine");
    assert!(a.entries(Command, "pwsh", 1)[0].pinned);
    b.remove(&b.entries(Command, "pwsh", 1)[1]).unwrap();
    record(&mut b, 1, "shared");
    assert_eq!(commands(&a, 1), ["shared", "mine"]);
    assert_eq!(a.entries(Command, "pwsh", 1)[0].session, None);
    a.clear_previous(1).unwrap();
    assert_eq!(commands(&open(), 1), ["mine"]);
    assert_eq!(commands(&b, 1), ["mine"]);
}

#[test]
fn invalid_or_misdirected_files_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_owned());
    let root = dir.path().join("one");
    let open = || History::open(Some(&store), &root, 4);
    let mut h = open().unwrap();
    let path = h.file.clone().unwrap();
    let other = Saved::empty(&dir.path().join("other"));
    for bad in [
        serde_json::to_vec(&other).unwrap(),
        b"not JSON".to_vec(),
        vec![b' '; MAX_FILE + 1],
    ] {
        fs::write(&path, &bad).unwrap();
        assert!(open().is_err());
        assert!(h.record(Command, "pwsh", 1, "attempt").is_err());
        assert_eq!(fs::read(&path).unwrap(), bad);
    }
}

#[test]
fn loading_applies_content_checks_and_an_escaped_byte_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = Saved::empty(dir.path());
    for i in 1..=160 {
        let value = match i {
            1 | 160 => "repeat".to_owned(),
            159 => "unsafe\ncommand".to_owned(),
            _ => format!("{}{}", "\"".repeat(8100), i),
        };
        state.rows.push(Record {
            order: i,
            entry: Entry {
                kind: Command,
                value,
                shell: "pwsh".into(),
                session: None,
                pinned: i == 2,
            },
        });
        state.sequence = i;
    }
    let store = Store::at(dir.path().to_owned());
    let path = store.file(dir.path()).with_extension("terminal-history");
    state.write(&path).unwrap();
    let h = History::open(Some(&store), dir.path(), 1000).unwrap();
    let loaded = h.entries(Command, "pwsh", 1);
    assert!(loaded[0].pinned);
    assert_eq!(loaded[1].value, "repeat");
    assert_eq!(loaded.iter().filter(|e| e.value == "repeat").count(), 1);
    assert!(loaded.iter().all(|e| !e.value.contains('\n')));
    assert!(loaded.len() < 150);
    assert!(fs::metadata(path).unwrap().len() < MAX_FILE as u64 / 2);
}
