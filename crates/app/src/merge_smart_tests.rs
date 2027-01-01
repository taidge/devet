use super::*;

fn draft(app: &App) -> &Draft {
    app.merge.draft.as_ref().unwrap()
}

#[test]
fn comparison_reveals_the_target_inside_a_later_diff_page() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    loaded(&mut app);
    app.cmd("mergeCompareCurrent").unwrap();
    settle();
    let mut patch = crate::git::Patch::default();
    patch.lines = (0..900)
        .map(|number| crate::git::Line {
            number,
            text: format!("+ row {number}"),
            style: "added",
            hunk: None,
        })
        .collect();
    app.show_merge_patch(patch, 600);
    settle();
    let (tx, rx) = mpsc::channel();
    let ui = app.ui.scm;
    app.scope
        .request(
            Query::ScrollMetrics(ui.patch_node.get_untracked().unwrap()),
            move |reply| {
                if let Ok(QueryValue::ScrollMetrics(m)) = reply {
                    tx.send((m.y, m.viewport_height)).unwrap();
                }
            },
        )
        .unwrap();
    settle();
    let (y, height) = rx.try_recv().unwrap();
    let rows = ui.lines.get_untracked();
    let i = rows
        .iter()
        .position(|r| r.style.contains("diff-focus"))
        .unwrap();
    assert_eq!(rows[i].number, 600);
    let top = i as f64 * 22.;
    assert!(y <= top && top + 22. <= y + height, "{y} {height} {top}");
}

#[test]
fn add_add_without_an_index_base_never_assumes_two_insertions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["commit", "--allow-empty", "-qm", "empty"]);
    let file = root.join("demo.txt");
    git(&root, &["checkout", "-qb", "feature"]);
    for (branch, content) in [("feature", "feature\n"), ("main", "main\n")] {
        git(&root, &["checkout", "-q", branch]);
        fs::write(&file, content).unwrap();
        git(&root, &["add", "demo.txt"]);
        git(&root, &["commit", "-qm", "add"]);
    }
    git(&root, &["merge", "--no-edit", "feature"]);
    let original = fs::read_to_string(file).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    wait(&mut app, |a| {
        a.repository().is_ok_and(|s| !s.changes.is_empty())
    });
    app.cmd("mergeOpen").unwrap();
    wait(&mut app, |a| a.merge.draft.is_some());
    assert!(app.cmd("mergeCompareIncoming").is_err());
    assert!(app.cmd("mergeSmart").is_err());
    app.cmd("mergeSmartAll").unwrap();
    assert_eq!(draft(&app).buffer.text(), original);
    assert!(!app.ui.merge.ready.get_untracked());
    app.cmd("mergeCurrent").unwrap();
    assert_eq!(draft(&app).buffer.text(), "main\n");
}

fn smart_repo(overlap: bool) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q", "-b", "main"]);
    let commit = |first: &str, last: &str| {
        fs::write(
            root.join("demo.txt"),
            format!("header\n{first}\nshared\nunchanged\nkeep\n{last}\nend\n"),
        )
        .unwrap();
        git(root, &["add", "demo.txt"]);
        git(root, &["commit", "-qm", "edit"]);
    };
    commit("color=red count=1", "tags=()");
    git(root, &["checkout", "-qb", "feature"]);
    commit(
        "color=red count=2",
        if overlap { "tags=Y" } else { "tags=(乙)" },
    );
    git(root, &["checkout", "-q", "main"]);
    commit(
        "color=blue count=1",
        if overlap { "tags=X" } else { "tags=(甲)" },
    );
    git(root, &["merge", "--no-edit", "feature"]);
    tmp
}

#[test]
fn smart_menu_order_batch_undo_and_apply_are_separate_transactions() {
    let tmp = smart_repo(false);
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let original = fs::read_to_string(&path).unwrap();
    let stages = git(&root, &["ls-files", "-u"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSmartAll").unwrap();
    let both = "header\ncolor=blue count=2\nshared\nunchanged\nkeep\ntags=(甲乙)\nend\n";
    assert_eq!(draft(&app).buffer.text(), both);
    assert!(app.ui.merge.ready.get_untracked());
    app.cmd("mergeUndo").unwrap();
    assert_eq!(draft(&app).buffer.text(), original);
    app.cmd("mergeNext").unwrap();
    app.cmd("mergeActions").unwrap();
    app.act(Action::Filter("smart merge incoming first".into()))
        .unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    app.act(Action::Cmd("choose".into())).unwrap();
    assert!(draft(&app).buffer.text().contains("tags=(乙甲)"));
    app.cmd("mergeSmartAll").unwrap();
    assert_eq!(draft(&app).buffer.text(), both.replace("甲乙", "乙甲"));
    app.cmd("mergeApply").unwrap();
    wait(&mut app, |a| !a.merge.checking);
    assert!(!app.merge_open(), "{}", app.ui.status.get_untracked());
    let doc = app.tabs.current().unwrap();
    assert!(doc.dirty());
    assert_eq!(doc.disk_text(), both.replace("甲乙", "乙甲"));
    app.cmd("undo").unwrap();
    assert_eq!(app.tabs.current().unwrap().disk_text(), original);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert_eq!(git(&root, &["ls-files", "-u"]), stages);
}

#[test]
fn smart_merge_leaves_overlap_unresolved_and_reviews_manual_replacement() {
    let tmp = smart_repo(true);
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    app.merge_input("insert", "manual\n", false, false).unwrap();
    let prior = draft(&app).buffer.text().to_owned();
    app.cmd("mergeSmartAll").unwrap();
    assert_eq!(draft(&app).buffer.text(), prior);
    app.cmd("mergeSmart").unwrap();
    assert!(
        app.ui
            .review
            .get_untracked()
            .contains("Manually edited conflicts")
    );
    app.finish_review(app.review_id, false).unwrap();
    assert_eq!(draft(&app).buffer.text(), prior);
    app.cmd("mergeSmart").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert!(draft(&app).buffer.text().contains("color=blue count=2"));
    app.cmd("mergeNext").unwrap();
    assert!(app.cmd("mergeSmart").is_err());
    assert_eq!(draft(&app).first_unresolved(), Some(1));
    assert!(!app.ui.merge.ready.get_untracked());
    app.cmd("mergeUndo").unwrap();
    assert_eq!(draft(&app).buffer.text(), prior);
}

#[test]
fn snapshot_comparison_preserves_an_edited_draft_selection_and_undo() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    app.merge_input("insert", "hand edit\nline 2\n", false, false)
        .unwrap();
    app.cmd("mergeNext").unwrap();
    app.cmd("mergeSelect").unwrap();
    let before = draft(&app).buffer.text().to_owned();
    let cursor = draft(&app).buffer.cursor();
    let id = app.merge.epoch;
    app.act(Action::Merge(id, "mergeCompareCurrent")).unwrap();
    assert!(app.merge_open() && !app.merge_visible() && !app.merge_editing());
    assert!(!app.ui.layout.get_untracked().contains("merging"));
    assert!(app.cmd("mergeApply").is_err());
    assert!(app.cmd("undo").is_err());
    app.merge_point(id, 0, false).unwrap();
    app.merge_input("insert", "ignored", false, false).unwrap();
    let check = |app: &mut App, expected: &str| {
        wait(app, |a| !a.ui.scm.lines.get_untracked().is_empty());
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let rows = app.ui.scm.lines.get_untracked();
        assert!(rows.iter().all(|row| row.hunk.is_none()));
        assert!(rows.iter().any(|row| row.text.contains("base ")));
        assert!(
            rows.iter()
                .any(|row| row.style.contains("diff-focus") && row.text.contains(expected)),
            "{rows:?}"
        );
    };
    check(&mut app, "current 2");
    app.cmd("mergeOtherSide").unwrap();
    check(&mut app, "incoming 2");
    app.cmd("mergePrev").unwrap();
    check(&mut app, "incoming 1");
    app.cmd("closeDiff").unwrap();
    assert!(app.merge_visible() && app.merge_editing());
    assert_eq!(draft(&app).active, 1);
    assert_eq!(draft(&app).buffer.cursor(), cursor);
    assert_eq!(draft(&app).buffer.text(), before);
    assert!(app.ui.scm.lines.get_untracked().is_empty());
    app.cmd("mergeUndo").unwrap();
    assert_eq!(draft(&app).buffer.text(), draft(&app).file.original);
}

#[test]
fn stale_comparisons_cannot_reopen_closed_views_or_overwrite_newer_results() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeCompareCurrent").unwrap();
    let old = app.merge.epoch;
    app.cmd("mergeCompareIncoming").unwrap();
    app.merge_compared(old, Err("stale worker".into()));
    assert_eq!(app.merge.comparing, Some(true));
    let active = app.merge.epoch;
    app.cmd("mergeReturn").unwrap();
    app.merge_compared(active, Err("no longer open".into()));
    assert!(!app.ui.status.get_untracked().contains("no longer open"));
    app.cmd("mergeCompareIncoming").unwrap();
    let id = app.merge.epoch;
    let file = draft(&app).file.clone();
    app.scm_cmd("closeDiff").unwrap();
    app.merge_compared(id, crate::git::merge_compare::compare(&file, 0, true, 0));
    app.poll();
    assert!(!app.diff_open());
    assert!(app.ui.scm.merge_side.get_untracked().is_none());
    assert!(app.ui.scm.lines.get_untracked().is_empty());
}
