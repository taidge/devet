use super::*;

fn view(app: &App) -> u64 {
    app.scm.history.as_ref().unwrap().view_id
}

fn file(app: &App, path: &str) -> usize {
    app.scm
        .history
        .as_ref()
        .unwrap()
        .files
        .iter()
        .position(|f| f.path == Path::new(path))
        .expect("snapshot file")
}

#[test]
fn preview_keeps_the_versioned_rename_and_returns_to_the_same_patch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "first");
    fs::create_dir(root.join("src")).unwrap();
    fs::rename(root.join("same.txt"), root.join("src/renamed.txt")).unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "move"]);
    let rev = git(&root, &["rev-parse", "HEAD"]);
    let path = root.join("src/renamed.txt");
    fs::write(&path, "disk version\n").unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1080, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    app.open(path.clone(), None).unwrap();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitHistoryHead").unwrap();
    settle(&mut app);
    assert!(app.ui.status.get_untracked().starts_with("HEAD · "));
    app.scm_action(Git::HistoryEntry(view(&app), 0)).unwrap();
    settle(&mut app);
    let index = file(&app, "src/renamed.txt");
    let current = view(&app);
    app.scm_action(Git::HistoryEntry(current, index)).unwrap();
    settle(&mut app);
    let title = app.ui.scm.title.get_untracked();
    app.cmd("gitHistoryTree").unwrap();
    app.cmd("gitHistoryCollapse").unwrap();
    assert!(app.scm_action(Git::HistoryOpen(current, index)).is_err());
    app.cmd("gitHistoryOpen").unwrap();
    settle(&mut app);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    assert!(app.history_snapshot_open() && !app.merge_open());
    assert!(app.ui.snapshot.title.get_untracked().contains(&rev[..8]));
    app.snapshot_navigate("selectAll", true, false);
    assert_eq!(app.merge_selected(), Some("shared\n"));
    assert!(app.cmd("save").is_err());
    assert_eq!(app.tabs.current().unwrap().text, "disk version\n");
    app.cmd("closeDiff").unwrap();
    assert!(app.diff_open() && !app.snapshot_open());
    assert_eq!(app.ui.scm.title.get_untracked(), title);
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains("rename from same.txt"))
    );
    app.cmd("closeDiff").unwrap();
    assert!(!app.diff_open());
    assert_eq!(fs::read_to_string(path).unwrap(), "disk version\n");
    assert_eq!(git(&root, &["diff", "--cached", "--name-only"]), "");
    eprintln!("Opened pinned renamed text, preserved worktree and returned to original diff");
}

#[test]
fn deleted_path_reads_parent_and_a_late_blob_cannot_reopen_after_back() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "initial");
    let parent = git(&root, &["rev-parse", "HEAD"]);
    fs::remove_file(root.join("same.txt")).unwrap();
    fs::write(root.join("binary.dat"), b"binary\0content").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "remove"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    app.scm_action(Git::HistoryEntry(view(&app), 0)).unwrap();
    settle(&mut app);
    let id = view(&app);
    let deleted = file(&app, "same.txt");
    app.scm_action(Git::HistoryOpen(id, file(&app, "binary.dat")))
        .unwrap();
    settle(&mut app);
    assert!(!app.snapshot_open());
    assert!(app.ui.scm.error.get_untracked().contains("binary"));
    assert_eq!(view(&app), id);
    app.scm_action(Git::HistoryOpen(id, deleted)).unwrap();
    settle(&mut app);
    assert!(app.history_snapshot_open());
    assert!(app.ui.snapshot.title.get_untracked().contains(&parent[..8]));
    app.snapshot_navigate("selectAll", true, false);
    assert_eq!(app.merge_selected(), Some("shared\n"));
    app.cmd("closeDiff").unwrap();
    assert!(!app.diff_open());
    app.scm_action(Git::HistoryOpen(id, deleted)).unwrap();
    app.scm_action(Git::HistoryBack).unwrap();
    settle(&mut app);
    assert!(!app.snapshot_open());
    assert!(app.scm_action(Git::HistoryOpen(id, deleted)).is_err());
    assert!(!root.join("same.txt").exists());
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
}
