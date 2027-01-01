use super::*;

fn pick(app: &mut App, oid: &str) {
    let h = app.scm.history.as_ref().unwrap();
    let index = h
        .commits
        .iter()
        .position(|c| c.oid == oid)
        .expect("commit in graph");
    app.scm_action(Git::HistoryPick(
        h.view_id,
        index,
        app.comparison_view().base,
    ))
    .unwrap();
    settle(app);
}

fn filtered(app: &mut App, query: &str) {
    app.act(Action::Filter(query.into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    app.act(Action::Cmd("choose".into())).unwrap();
    settle(app);
}

#[test]
fn picker_opens_cross_branch_pair_and_swaps_after_ref_moves() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "origin commit");
    git(&root, &["checkout", "-qb", "left"]);
    fs::create_dir(root.join("routes")).unwrap();
    fs::write(root.join("routes/left.txt"), "left only\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "first endpoint"]);
    let left = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "-q", "main"]);
    fs::create_dir_all(root.join("routes")).unwrap();
    fs::write(root.join("routes/right.txt"), "right only\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "second endpoint"]);
    let right = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("routes/right.txt"), "staged\n").unwrap();
    git(&root, &["add", "-A"]);
    fs::write(root.join("routes/right.txt"), "unsaved working copy\n").unwrap();
    let before = git(&root, &["diff", "HEAD"]);
    let index = git(&root, &["write-tree"]);
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 720, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitCompareCommits").unwrap();
    settle(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "gitCompareCommits");
    filtered(&mut app, "first endpoint");
    assert_eq!(app.ui.scm.comparison.get_untracked().base, left);
    assert!(app.ui.filter.get_untracked().is_empty());
    filtered(&mut app, "second endpoint");
    assert!(app.ui.palette.get_untracked().is_empty());
    let old = app.ui.scm.comparison.get_untracked();
    assert_eq!((&old.base, &old.target), (&left, &right));
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let sections = app.ui.scm.sections.get_untracked();
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[0].kind, 'D');
    assert_eq!(sections[1].kind, 'A');
    assert!(
        sections[0]
            .lines
            .iter()
            .any(|line| line.text.contains("left only"))
    );
    assert!(
        sections[1]
            .lines
            .iter()
            .any(|line| line.text.contains("right only"))
    );
    assert!(!app.scm.multi.as_ref().unwrap().live());
    git(&root, &["branch", "-f", "left", "main"]);
    app.cmd("gitSwapCommits").unwrap();
    settle(&mut app);
    let reversed = app.ui.scm.comparison.get_untracked();
    assert_eq!((&reversed.base, &reversed.target), (&right, &left));
    assert_ne!(old.view_id, reversed.view_id);
    let changed = app.ui.scm.sections.get_untracked();
    assert_eq!(changed[0].kind, 'A');
    assert_eq!(changed[1].kind, 'D');
    for (i, text) in ["left only\n", "right only\n"].into_iter().enumerate() {
        app.scm_action(Git::HistoryOpen(reversed.view_id, i))
            .unwrap();
        settle(&mut app);
        app.snapshot_navigate("selectAll", true, false);
        assert_eq!(app.merge_selected(), Some(text));
        app.cmd("closeDiff").unwrap();
        assert!(app.scm.multi.is_some());
    }
    assert!(app.scm_action(Git::HistorySwap(old.view_id)).is_err());
    assert!(
        app.scm_action(Git::HistoryClear(old.view_id, left))
            .is_err()
    );
    app.cmd("gitHistoryTree").unwrap();
    app.scm_action(Git::HistoryFolder(reversed.view_id, "routes".into(), true))
        .unwrap();
    settle(&mut app);
    assert_eq!(app.ui.scm.sections.get_untracked().len(), 2);
    app.scm_action(Git::HistoryEntry(reversed.view_id, 0))
        .unwrap();
    settle(&mut app);
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains("left only"))
    );
    assert!(app.scm.patch.lines.iter().all(|l| l.hunk.is_none()));
    app.cmd("gitClearComparison").unwrap();
    assert!(!app.diff_open());
    assert!(app.ui.scm.comparison.get_untracked().base.is_empty());
    assert_eq!(git(&root, &["diff", "HEAD"]), before);
    assert_eq!(git(&root, &["write-tree"]), index);
    eprintln!("Commit picker: divergent branches, moved ref, swap, folder and file diff verified");
}

#[test]
fn filtered_out_base_still_compares_empty_trees_and_keeps_normal_commit_actions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "base");
    let first = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "-qb", "separate"]);
    git(
        &root,
        &["commit", "-q", "--allow-empty", "-m", "same contents"],
    );
    let second = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "-q", "main"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    pick(&mut app, &second);
    let stale = app.comparison_view();
    app.cmd("gitHistoryCurrent").unwrap();
    settle(&mut app);
    let view = app.comparison_view();
    assert_eq!(view.base, second);
    assert_eq!(view.index, None);
    assert_ne!(view.view_id, stale.view_id);
    assert!(
        app.scm_action(Git::HistoryPick(stale.view_id, 0, second.clone()))
            .is_err()
    );
    assert!(
        app.scm_action(Git::HistoryPick(view.view_id, 0, String::new()))
            .is_err()
    );
    pick(&mut app, &first);
    assert_eq!(app.ui.scm.history_notice.get_untracked(), "No file changes");
    assert!(app.ui.status.get_untracked().ends_with("No file changes"));
    assert!(!app.diff_open());
    app.scm_action(Git::HistoryBack).unwrap();
    let v = app.comparison_view();
    assert_eq!(v.base, second);
    app.scm_action(Git::HistoryEntry(v.view_id, 0)).unwrap();
    settle(&mut app);
    assert!(app.ui.scm.comparison.get_untracked().base.is_empty());
    assert_eq!(app.scm.history.as_ref().unwrap().files.len(), 1);
    app.scm_action(Git::HistoryBack).unwrap();
    assert_eq!(app.comparison_view().base, second);
}

#[test]
fn changing_repository_drops_pinned_base_even_with_matching_commit_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let first = init(&tmp.path().join("one"), "base");
    git(tmp.path(), &["clone", "-q", "one", "two"]);
    let second = dunce::canonicalize(tmp.path().join("two")).unwrap();
    let oid = git(&first, &["rev-parse", "HEAD"]);
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    if app.repository().unwrap().root != first {
        choose(&mut app, &first);
    }
    pick(&mut app, &oid);
    let old = app.comparison_view();
    choose(&mut app, &second);
    assert!(app.comparison_view().base.is_empty());
    assert!(
        app.scm_action(Git::HistoryClear(old.view_id, oid.clone()))
            .is_err()
    );
    pick(&mut app, &oid);
    assert_eq!(app.comparison_view().base, oid);
    choose(&mut app, &first);
    assert!(app.comparison_view().base.is_empty());
}
