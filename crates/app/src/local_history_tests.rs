use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};

fn wait(app: &mut App, ready: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready(app) {
        app.poll();
        assert!(
            Instant::now() < deadline,
            "{}",
            app.ui.status.get_untracked()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    file: PathBuf,
    store: devet_storage::Store,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let root = base.join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir(root.join(".vscode")).unwrap();
        let file = root.join("src/demo.rs");
        fs::write(&file, "\u{feff}old\r\n").unwrap();
        Self {
            _tmp: tmp,
            root,
            file,
            store: devet_storage::Store::at(base.join("state")),
        }
    }
    fn app(&self, win: &WindowApp) -> App {
        let mut app = create(win, &self.root);
        app.store = Some(self.store.clone());
        app.open(self.file.clone(), None).unwrap();
        app
    }
    fn entries(&self) -> Vec<Entry> {
        self.store
            .local_history(&self.root)
            .entries(&self.file)
            .unwrap()
    }
}

fn edit(app: &mut App, text: &str) {
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, text);
    app.edited();
}

#[test]
fn save_queue_keeps_exact_bytes_coalesces_versions_and_drains_on_shutdown() {
    let f = Fixture::new();
    let win = WindowApp::new();
    {
        let mut app = f.app(&win);
        for text in ["中", "文"] {
            edit(&mut app, text);
            app.cmd("save").unwrap();
        }
    }
    let entries = f.entries();
    assert_eq!(entries.len(), 1);
    let archive = f.store.local_history(&f.root);
    assert_eq!(archive.read(&entries[0]).unwrap(), "\u{feff}中文old\r\n");
    assert_eq!(entries[0].source, "File Saved");
    let win2 = WindowApp::new();
    let mut app = f.app(&win2);
    let pin = app.local_create(&f.file, "checkpoint").unwrap();
    edit(&mut app, "!");
    app.cmd("save").unwrap();
    let archive = app.local_archive().unwrap();
    assert_eq!(archive.entries(&f.file).unwrap()[1], pin);
    assert_eq!(archive.read(&pin).unwrap(), "\u{feff}中文old\r\n");
    assert_eq!(archive.entries(&f.file).unwrap().len(), 3);
}

#[test]
fn policy_uses_user_and_workspace_globs_limits_and_jsonc() {
    let f = Fixture::new();
    let user = f.root.parent().unwrap().join("user.json");
    fs::write(
        &user,
        r#"{"workbench.localHistory.exclude":{"**/*.rs":true,"**/*.secret":true},
        "workbench.localHistory.mergeWindow":0.2}"#,
    )
    .unwrap();
    let policy = Policy::read(&f.root, Some(&user)).unwrap();
    assert!(!policy.tracks(&f.root, &f.file, 1));
    assert_eq!(policy.limits.merge_ms, 200);
    let config = f.root.join(".vscode/settings.json");
    fs::write(
        &config,
        r#"{
        // workspace overrides one glob
        "workbench.localHistory.exclude":{"**/*.rs":false},
        "workbench.localHistory.maxFileEntries":2,
        "workbench.localHistory.maxFileSize":1.5,
    }"#,
    )
    .unwrap();
    let policy = Policy::read(&f.root, Some(&user)).unwrap();
    assert!(policy.tracks(&f.root, &f.file, 1536));
    assert!(!policy.tracks(&f.root, &f.file, 1537));
    assert!(!policy.tracks(&f.root, &f.root.join("src/token.secret"), 1));
    assert!(!policy.tracks(&f.root, &user, 1));
    assert_eq!(policy.limits.max_entries, 2);
    fs::write(&config, r#"{"workbench.localHistory.enabled":false}"#).unwrap();
    let win = WindowApp::new();
    let mut app = f.app(&win);
    edit(&mut app, "new");
    app.cmd("save").unwrap();
    assert!(app.local_archive().unwrap().all().unwrap().is_empty());
    assert!(app.local_create(&f.file, "manual").is_err());
}

#[test]
fn restore_checks_every_side_and_keeps_recovery_versions_for_disk_and_unsaved_text() {
    let f = Fixture::new();
    let win = WindowApp::new();
    let mut app = f.app(&win);
    let original = app.local_create(&f.file, "original").unwrap();
    edit(&mut app, "saved ");
    app.cmd("save").unwrap();
    edit(&mut app, "scratch ");
    app.local_restore_request(original.clone()).unwrap();
    assert!(app.ui.review.get_untracked().contains("Unsaved changes"));
    app.finish_review(app.review_id, false).unwrap();
    assert!(app.tabs.current().unwrap().dirty());
    app.local_restore_request(original.clone()).unwrap();
    edit(&mut app, "changed ");
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(
        fs::read_to_string(&f.file).unwrap(),
        "\u{feff}saved old\r\n"
    );
    app.local_restore_request(original.clone()).unwrap();
    fs::write(&f.file, "external").unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(fs::read_to_string(&f.file).unwrap(), "external");
    app.local_restore_request(original.clone()).unwrap();
    let archive = app.local_archive().unwrap();
    let renamed = archive.rename(&original, "earlier").unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    let dirty = app.tabs.current().unwrap().disk_text();
    app.local_restore_request(renamed).unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(fs::read_to_string(&f.file).unwrap(), "\u{feff}old\r\n");
    assert_eq!(app.tabs.current().unwrap().disk_text(), "\u{feff}old\r\n");
    assert!(!app.tabs.current().unwrap().dirty());
    let entries = f.entries();
    assert_eq!(archive.read(&entries[1]).unwrap(), dirty);
    assert_eq!(archive.read(&entries[2]).unwrap(), "external");
}

#[test]
fn deleted_parent_is_recreated_and_busy_or_different_workspaces_cannot_apply_old_reviews() {
    let f = Fixture::new();
    let win = WindowApp::new();
    let mut app = f.app(&win);
    let pin = app.local_create(&f.file, "recover").unwrap();
    fs::remove_file(&f.file).unwrap();
    fs::remove_dir(f.root.join("src")).unwrap();
    app.local_restore_request(pin.clone()).unwrap();
    app.files.busy = true;
    assert!(app.finish_review(app.review_id, true).is_err());
    app.files.busy = false;
    app.local_restore_request(pin.clone()).unwrap();
    let other = f.root.join("other");
    fs::create_dir(&other).unwrap();
    app.root = other;
    assert!(app.finish_review(app.review_id, true).is_err());
    assert!(!f.file.exists());
    app.root = f.root.clone();
    app.local_restore_request(pin).unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(fs::read_to_string(&f.file).unwrap(), "\u{feff}old\r\n");
}

#[test]
fn directory_move_and_undo_relocate_history_and_invalidate_previous_timeline() {
    let f = Fixture::new();
    let win = WindowApp::new();
    let mut app = f.app(&win);
    app.cmd("toggleTimeline").unwrap();
    let pin = app.local_create(&f.file, "Pinned").unwrap();
    wait(&mut app, |a| a.ui.timeline.rows.get_untracked().len() == 1);
    let old = app.ui.timeline.rows.get_untracked()[0].action.clone();
    let dir = f.root.join("src");
    app.act(Action::File(FileAction::Submit(
        workspace::ops::Kind::Move,
        Some(dir),
        "lib".into(),
    )))
    .unwrap();
    wait(&mut app, |a| {
        !a.files.busy && a.ui.timeline.rows.get_untracked().len() == 2
    });
    assert!(app.act(old).is_err());
    let archive = app.local_archive().unwrap();
    let entries = archive.entries(&f.root.join("lib/demo.rs")).unwrap();
    assert_eq!(entries[1].id, pin.id);
    assert!(entries[0].source.starts_with("File Moved"));
    assert_eq!(archive.read(&entries[0]).unwrap(), "\u{feff}old\r\n");
    assert!(archive.read(&pin).is_err());
    app.cmd("explorer.undo").unwrap();
    wait(&mut app, |a| {
        !a.files.busy && a.ui.timeline.rows.get_untracked().len() == 3
    });
    assert_eq!(
        app.local_archive().unwrap().read(&pin).unwrap(),
        "\u{feff}old\r\n"
    );
    let row = app.ui.timeline.rows.get_untracked()[2].clone();
    assert_eq!(row.label, "Pinned");
    app.act(row.action).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "localHistoryActions");
}
