use super::*;
use std::fs;

fn fixture(win: &WindowApp, dir: &Path) -> (App, Archive, PathBuf) {
    let root = dir.join("workspace");
    fs::create_dir(&root).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let mut app = create(win, &root);
    app.store = Some(devet_storage::Store::at(
        root.parent().unwrap().join("state"),
    ));
    app.user_settings = None;
    let file = root.join("test.txt");
    let raw = "\u{feff}saved\r\n";
    fs::write(&file, raw).unwrap();
    app.tabs.open(file.clone(), raw.into());
    let archive = app.local_archive().unwrap();
    (app, archive, file)
}

fn add(store: &Archive, path: &Path, source: &str, text: &str, time: i64) -> Entry {
    store
        .add(
            path,
            text,
            source,
            time,
            Limits {
                max_entries: 100,
                merge_ms: 0,
            },
        )
        .unwrap()
}

fn choose(app: &mut App, filter: &str) {
    app.act(Action::Filter(filter.into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
}

#[test]
fn named_entry_uses_disk_and_stale_picks_cannot_rename_or_delete() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, archive, path) = fixture(&win, dir.path());
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "unsaved ");
    app.act(Action::Cmd("workbench.action.localHistory.create".into()))
        .unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "localHistoryCreate");
    let old = app.ui.choices.get_untracked()[0].action.clone();
    app.act(Action::Filter("   ".into())).unwrap();
    assert!(app.act(Action::Cmd("choose".into())).is_err());
    assert!(app.act(old).is_err());
    choose(&mut app, "保存点");
    let initial = archive.entries(&path).unwrap().remove(0);
    assert_eq!(initial.source, "保存点");
    assert_eq!(archive.read(&initial).unwrap(), "\u{feff}saved\r\n");
    app.local_entry_actions(initial.clone()).unwrap();
    choose(&mut app, "rename");
    assert_eq!(app.ui.filter.get_untracked(), "保存点");
    choose(&mut app, "Checkpoint");
    assert!(app.local_entry_actions(initial).is_err());
    let renamed = archive.entries(&path).unwrap().remove(0);
    assert_eq!(renamed.source, "Checkpoint");
    app.local_entry_actions(renamed.clone()).unwrap();
    choose(&mut app, "delete");
    assert_eq!(app.ui.palette.get_untracked(), "review");
    app.finish_review(app.review_id, false).unwrap();
    assert!(archive.read(&renamed).is_ok());
    app.local_entry_actions(renamed.clone()).unwrap();
    choose(&mut app, "delete");
    let latest = archive.rename(&renamed, "Updated outside picker").unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert!(archive.read(&latest).is_ok());
    app.local_entry_actions(latest).unwrap();
    choose(&mut app, "delete");
    app.finish_review(app.review_id, true).unwrap();
    assert!(archive.entries(&path).unwrap().is_empty());
    assert!(app.tabs.current().unwrap().dirty());
}

#[test]
fn select_resource_and_diff_versions_or_unsaved_text_then_restore_from_preview() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, archive, path) = fixture(&win, dir.path());
    let old = add(&archive, &path, "Pre-edit", "\u{feff}one\r\n", 10);
    let current = add(&archive, &path, "Later", "two\n", 20);
    let other = app.root.join("nested/test.txt");
    fs::create_dir(other.parent().unwrap()).unwrap();
    fs::write(&other, "removed").unwrap();
    add(&archive, &other, "Gone", "backup", 30);
    fs::remove_file(&other).unwrap();
    app.local_command("restoreViaPicker").unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 2);
    let stale = app.ui.choices.get_untracked()[0].action.clone();
    app.act(Action::Filter("NESTED/".into())).unwrap();
    assert!(app.act(stale).is_err());
    app.act(Action::Cmd("choose".into())).unwrap();
    choose(&mut app, "Gone");
    choose(&mut app, "open");
    assert!(app.history_snapshot_open());
    assert!(
        app.ui
            .snapshot
            .title
            .get_untracked()
            .contains("nested/test.txt")
    );
    app.local_command("restoreViaEditor").unwrap();
    assert!(app.ui.review.get_untracked().contains("Recreate"));
    app.finish_review(app.review_id, false).unwrap();
    assert!(!other.exists());
    app.close_standalone_snapshot();
    assert!(app.local_command("restoreViaEditor").is_err());
    app.local_entry_command(old.clone(), "selectForCompare")
        .unwrap();
    for action in ["compareWithPrevious", "compareWithSelected"] {
        app.local_entry_command(current.clone(), action).unwrap();
        let rows = app.ui.scm.lines.get_untracked();
        assert!(rows.iter().any(|row| row.text.ends_with("-one")));
        assert!(rows.iter().any(|row| row.text.ends_with("+two")));
        app.cmd("closeDiff").unwrap();
    }
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "modified ");
    app.local_entry_command(current, "compareWithFile").unwrap();
    assert!(
        app.ui
            .scm
            .lines
            .get_untracked()
            .iter()
            .any(|line| line.text.ends_with("+modified saved"))
    );
    app.local_command("restoreViaEditor").unwrap();
    assert!(app.ui.review.get_untracked().contains("Unsaved changes"));
    app.finish_review(app.review_id, false).unwrap();
    app.local_entry_command(old, "compareWithPrevious").unwrap();
    assert!(app.history_snapshot_open());
    assert_eq!(fs::read_to_string(path).unwrap(), "\u{feff}saved\r\n");
}

#[test]
fn destructive_review_freezes_the_workspace_and_the_set_of_entries() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, archive, path) = fixture(&win, dir.path());
    add(&archive, &path, "first", "1", 5);
    app.local_command("deleteAll").unwrap();
    add(&archive, &path, "second", "2", 6);
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(archive.all().unwrap().len(), 2);
    app.local_command("show").unwrap();
    let old = app.ui.choices.get_untracked()[0].action.clone();
    let workspace = app.root.clone();
    app.root = dir.path().join("other");
    assert!(app.act(old).is_err());
    app.root = workspace;
    app.act(Action::Cmd("dismiss".into())).unwrap();
    app.local_command("deleteAll").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert!(archive.all().unwrap().is_empty());
    assert!(path.is_file());
}

#[test]
fn paged_history_has_unique_callbacks_and_changing_the_filter_resets_the_page() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let path = root.join("example");
    let entries = (0..=PAGE)
        .map(|i| Entry {
            path: path.clone(),
            id: i.to_string(),
            source: format!("版本 {i}"),
            timestamp: 0,
        })
        .collect();
    let mut dialog = Dialog {
        root,
        page: Page::Versions(path, entries, None),
        start: 0,
        filter: None,
        token: 0,
        choices: vec![],
    };
    let first = dialog.rows(String::new(), None);
    assert_eq!(first[PAGE].label, "Next Page");
    dialog.start = PAGE;
    let second = dialog.rows(String::new(), None);
    assert_eq!(second[0].label, "Previous Page");
    assert_eq!(second[1].label, format!("版本 {PAGE}"));
    assert!(first[0].action != second[0].action);
    let filtered = dialog.rows("版本 0".into(), None);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].label, "版本 0");
    assert!(!usable_name("line\nbreak"));
    assert!(!usable_name("unsafe\u{202e}"));
    assert!(!usable_name(&"x".repeat(4097)));
}
