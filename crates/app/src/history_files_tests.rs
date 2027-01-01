use super::*;

fn rows(app: &App) -> Vec<Item> {
    app.ui.scm.history_rows.get_untracked()
}
fn folder(app: &App, name: &str, diff: bool) -> Git {
    rows(app)
        .into_iter()
        .find_map(|row| match row.action {
            Action::Scm(Git::HistoryFolder(id, path, false)) if row.label == name => {
                Some(Git::HistoryFolder(id, path, diff))
            }
            _ => None,
        })
        .expect("visible folder")
}

#[test]
fn history_folders_reveal_renames_and_review_full_collapsed_subtrees() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "base");
    fs::create_dir_all(root.join("packages/core/src")).unwrap();
    fs::rename(root.join("same.txt"), root.join("packages/core/moved.txt")).unwrap();
    fs::write(root.join("packages/core/src/part2.rs"), "second\n").unwrap();
    fs::write(root.join("packages/core/src/part10.rs"), "tenth\n").unwrap();
    fs::write(root.join("outside.txt"), "root only\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "organize"]);
    fs::write(root.join("packages/core/src/part2.rs"), "uncommitted\n").unwrap();
    let before = git(&root, &["status", "--porcelain"]);
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 740, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let paint = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    run(&mut app, "gitHistory");
    app.scm_action(Git::HistoryEntry(view(&app), 0)).unwrap();
    settle(&mut app);
    run(&mut app, "gitHistoryTree");
    paint();
    let tree = rows(&app);
    let names = tree.iter().map(|r| r.label.as_str()).collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "View All Changes",
            "packages/core",
            "src",
            "part2.rs",
            "part10.rs",
            "moved.txt",
            "outside.txt"
        ]
    );
    assert_eq!(tree[3].depth, 2);
    assert_eq!(tree[5].icon, "R");
    assert!(tree[5].detail.contains("same.txt → "));
    let first = tree[3].action.clone();
    app.act(first.clone()).unwrap();
    settle(&mut app);
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|line| line.text.contains("second"))
    );
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .all(|line| !line.text.contains("uncommitted"))
    );
    run(&mut app, "closeDiff");
    let diff = folder(&app, "packages/core", true);
    let child = folder(&app, "src", true);
    app.scm_action(folder(&app, "packages/core", false))
        .unwrap();
    assert_eq!(rows(&app).len(), 3);
    assert!(app.act(first).is_err());
    assert!(app.scm_action(child).is_err());
    app.scm_action(Git::HistoryAll(view(&app))).unwrap();
    settle(&mut app);
    let ordered = app.ui.scm.sections.get_untracked();
    assert_eq!(ordered.len(), 4);
    assert!(ordered[0].path.ends_with("part2.rs"));
    assert!(ordered[1].path.ends_with("part10.rs"));
    assert_eq!(ordered[2].kind, 'R');
    assert!(ordered[3].path.ends_with("outside.txt"));
    run(&mut app, "closeDiff");
    app.scm_action(diff.clone()).unwrap();
    settle(&mut app);
    let sections = app.ui.scm.sections.get_untracked();
    assert_eq!(sections.len(), 3);
    assert!(sections.iter().all(|s| !s.path.contains("outside")));
    assert!(sections.iter().any(|s| s.kind == 'R'));
    assert!(!app.scm.multi.as_ref().unwrap().live());
    run(&mut app, "closeDiff");
    run(&mut app, "gitHistoryList");
    assert_eq!(rows(&app).len(), 5);
    assert!(app.scm_action(diff.clone()).is_err());
    run(&mut app, "gitHistoryTree");
    assert_eq!(rows(&app).len(), 3);
    run(&mut app, "gitHistoryReveal");
    paint();
    assert!(rows(&app).iter().any(|r| r.active && r.label == "part2.rs"));
    run(&mut app, "gitHistoryCollapse");
    assert_eq!(rows(&app).len(), 3);
    run(&mut app, "gitHistoryExpand");
    assert_eq!(rows(&app).len(), 7);
    app.scm_action(Git::HistoryBack).unwrap();
    assert!(app.scm_action(diff).is_err());
    assert_eq!(before, git(&root, &["status", "--porcelain"]));
    eprintln!(
        "History tree: collapsed folder review, rename, selection reveal and stale actions verified"
    );
}

#[test]
fn incoming_folder_diff_uses_pinned_target_after_fetch() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, peer) = pair(tmp.path());
    fs::create_dir(peer.join("server")).unwrap();
    for path in ["server/port.txt", "notes.txt"] {
        fs::write(peer.join(path), "approved\n").unwrap();
    }
    git(&peer, &["add", "-A"]);
    git(&peer, &["commit", "-qm", "remote changes"]);
    let tip = git(&peer, &["rev-parse", "HEAD"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    git(&local, &["fetch", "-q", "origin"]);
    let win = WindowApp::new();
    let mut app = create(&win, &local);
    run(&mut app, "gitHistory");
    app.scm_action(Git::Divergence(view(&app), Incoming))
        .unwrap();
    settle(&mut app);
    run(&mut app, "gitHistoryTree");
    let review = folder(&app, "server", true);
    fs::write(peer.join("server/port.txt"), "new tip\n").unwrap();
    git(&peer, &["commit", "-qam", "later"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    git(&local, &["fetch", "-q", "origin"]);
    assert_ne!(git(&local, &["rev-parse", "origin/main"]), tip);
    app.scm_action(review).unwrap();
    settle(&mut app);
    let sections = app.ui.scm.sections.get_untracked();
    assert_eq!(sections.len(), 1);
    assert!(sections[0].path.contains("port.txt"));
    assert!(
        sections[0]
            .lines
            .iter()
            .any(|l| l.text.contains("approved"))
    );
    assert!(!sections[0].lines.iter().any(|l| l.text.contains("new tip")));
    let title = app.ui.scm.title.get_untracked();
    assert!(title.contains(&tip[..8]) && title.contains("server"));
    assert!(git(&local, &["status", "--porcelain"]).is_empty());
    eprintln!("Incoming history folder used the selected snapshot after a second fetch");
}

#[test]
fn outgoing_folder_cannot_be_replayed_in_a_different_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, peer) = pair(tmp.path());
    for repo in [&local, &peer] {
        fs::create_dir(repo.join("shared")).unwrap();
        fs::write(repo.join("shared/data.txt"), "saved\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-qm", "outgoing"]);
    }
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    run(&mut app, "scm");
    if app.repository().unwrap().root != local {
        choose(&mut app, &local);
    }
    run(&mut app, "gitOutgoing");
    run(&mut app, "gitHistoryTree");
    let previous = folder(&app, "shared", true);
    choose(&mut app, &peer);
    run(&mut app, "gitOutgoing");
    let current = folder(&app, "shared", true);
    assert!(app.scm_action(previous).is_err());
    assert!(!app.diff_open());
    app.scm_action(current).unwrap();
    settle(&mut app);
    assert!(
        app.ui
            .scm
            .title
            .get_untracked()
            .contains("Outgoing Changes")
    );
    let sections = app.ui.scm.sections.get_untracked();
    assert_eq!(sections.len(), 1);
    assert!(sections[0].lines.iter().any(|l| l.text.contains("saved")));
}
