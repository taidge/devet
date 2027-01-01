use super::*;

fn draft(app: &App) -> &Draft {
    app.merge.draft.as_ref().unwrap()
}
fn result(app: &App) -> &str {
    draft(app).buffer.text()
}
fn insert(app: &mut App, text: &str) {
    app.merge_input("insert", text, false, false).unwrap();
}
fn point(app: &mut App, at: usize, extend: bool) {
    app.act(Action::MergePoint(app.merge.epoch, at, extend))
        .unwrap();
}

#[test]
fn edits_and_choices_share_history_then_apply_once_without_touching_disk_or_index() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let original = fs::read_to_string(&path).unwrap();
    let index = git(&root, &["ls-files", "-u"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(path.clone(), None).unwrap();
    loaded(&mut app);
    let old = app.merge.epoch;
    app.cmd("mergeSelect").unwrap();
    let selected = app.merge_selected().unwrap().to_owned();
    assert!(selected.starts_with("<<<<<<< ") && selected.contains("incoming 1"));
    app.act(Action::MergePoint(old, 0, false)).unwrap();
    assert_eq!(app.merge_selected(), Some(selected.as_str()));
    insert(&mut app, "手写 🦀\n尾行\n");
    let manual = draft(&app).buffer.cursor();
    assert!(draft(&app).spans.0[0].resolved);
    app.cmd("undo").unwrap();
    assert_eq!(app.merge_selected(), Some(selected.as_str()));
    assert_eq!(result(&app), original);
    app.cmd("redo").unwrap();
    assert_eq!(draft(&app).buffer.cursor(), manual);
    app.cmd("mergeNext").unwrap();
    assert_eq!(draft(&app).result_line(), 7);
    app.cmd("mergeIncoming").unwrap();
    assert!(app.ui.merge.ready.get_untracked());
    point(&mut app, 0, false);
    point(&mut app, 5, true);
    assert_eq!(app.merge_selected(), Some("start"));
    insert(&mut app, "header");
    let expected = "header\n手写 🦀\n尾行\ncommon\nmore\nunchanged\nincoming 2\nend\n";
    assert_eq!(result(&app), expected);
    app.cmd("mergeUndo").unwrap();
    app.cmd("mergeUndo").unwrap();
    assert_eq!(draft(&app).first_unresolved(), Some(1));
    app.cmd("mergeRedo").unwrap();
    app.cmd("mergeRedo").unwrap();
    assert_eq!(result(&app), expected);
    assert!(app.cmd("save").is_err());
    assert_eq!(app.tabs.current().unwrap().disk_text(), original);
    app.cmd("mergeApply").unwrap();
    insert(&mut app, "late");
    wait(&mut app, |a| !a.merge.checking);
    assert!(!app.merge_open(), "{}", app.ui.status.get_untracked());
    assert!(app.merge.parked.is_empty());
    assert_eq!(app.tabs.current().unwrap().disk_text(), expected);
    app.cmd("undo").unwrap();
    assert_eq!(app.tabs.current().unwrap().disk_text(), original);
    app.cmd("redo").unwrap();
    assert_eq!(app.tabs.current().unwrap().disk_text(), expected);
    assert_eq!(git(&root, &["ls-files", "-u"]), index);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
fn cross_block_selection_partial_markers_and_reset_use_the_updated_ranges() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    let original = result(&app).to_owned();
    let start = draft(&app).spans.0[0].range.start;
    let end = draft(&app).spans.0[1].range.end;
    point(&mut app, start, false);
    point(&mut app, end, true);
    insert(&mut app, "custom\n=======\n");
    assert!(!app.ui.merge.ready.get_untracked());
    assert!(app.cmd("mergeApply").is_err());
    app.cmd("mergeUndo").unwrap();
    assert_eq!(result(&app), original);
    assert_eq!(app.merge_selected(), Some(&original[start..end]));
    insert(&mut app, "manual\n");
    assert_eq!(result(&app), "start\nmanual\nend\n");
    assert!(app.ui.merge.ready.get_untracked());
    assert!(app.cmd("mergeRedo").is_err());
    app.cmd("mergeNext").unwrap();
    app.cmd("mergeReset").unwrap();
    assert!(!app.ui.merge.ready.get_untracked());
    assert!(result(&app).contains("incoming 2"));
    app.cmd("mergeBase").unwrap();
    assert_eq!(result(&app), "start\nmanual\nbase 2\nend\n");
    let context = result(&app).find("end\n").unwrap();
    point(&mut app, context, false);
    insert(&mut app, "outside ");
    app.cmd("mergeCurrent").unwrap();
    assert_eq!(result(&app), "start\nmanual\ncurrent 2\noutside end\n");
    app.cmd("mergeUndo").unwrap();
    app.cmd("mergeUndo").unwrap();
    point(&mut app, 0, false);
    insert(&mut app, "<<<<<<< unmatched\n");
    assert!(!app.ui.merge.ready.get_untracked());
    assert!(app.cmd("mergeApply").is_err());
    app.cmd("mergeUndo").unwrap();
    assert!(app.ui.merge.ready.get_untracked());
    assert!(app.merge_input("insert", "\0", false, false).is_err());
    assert!(
        app.merge_input(
            "insert",
            &"x".repeat(workspace::MAX_BYTES as usize),
            false,
            false
        )
        .is_err()
    );
    assert_eq!(result(&app), "start\nmanual\nbase 2\nend\n");
}

#[test]
fn parked_drafts_resume_and_require_explicit_discard_with_stale_checks() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    insert(&mut app, "mixed\n");
    app.cmd("mergeNext").unwrap();
    app.cmd("mergeBoth").unwrap();
    let expected = result(&app).to_owned();
    app.cmd("new").unwrap();
    assert!(!app.merge_open() && app.merge.parked.contains_key(&path));
    app.cmd("exit").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "review");
    app.finish_review(app.review_id, false).unwrap();
    assert!(!app.quit);
    app.cmd("mergeOpen").unwrap();
    wait(&mut app, |a| a.merge.draft.is_some());
    assert_eq!(result(&app), expected);
    assert!(!app.merge.stale);
    app.cmd("mergeClose").unwrap();
    let old = app.review_id;
    app.finish_review(old, false).unwrap();
    app.finish_review(old, true).unwrap();
    assert_eq!(result(&app), expected);
    app.cmd("new").unwrap();
    let external = format!("external\n{}", fs::read_to_string(&path).unwrap());
    fs::write(&path, &external).unwrap();
    app.cmd("mergeOpen").unwrap();
    wait(&mut app, |a| a.merge.draft.is_some());
    assert!(app.merge.stale && !app.ui.merge.ready.get_untracked());
    assert_eq!(result(&app), expected);
    assert!(app.cmd("mergeApply").is_err());
    app.cmd("closeDiff").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert!(!app.merge_open() && app.merge.parked.is_empty());
    assert_eq!(fs::read_to_string(path).unwrap(), external);
}

#[test]
fn applying_a_manually_rewritten_bom_file_preserves_exact_bytes_and_undo() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let original = format!(
        "\u{feff}{}",
        fs::read_to_string(&path)
            .unwrap()
            .replace('\n', "\r\n")
            .replace("more\r\n", "more\n")
    );
    fs::write(&path, &original).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeEdit").unwrap();
    app.merge_input("selectAll", "", true, false).unwrap();
    insert(&mut app, "新结果\nno final newline");
    let expected = "\u{feff}新结果\r\nno final newline";
    assert_eq!(result(&app), expected);
    app.cmd("mergeApply").unwrap();
    wait(&mut app, |a| !a.merge.checking);
    assert_eq!(app.tabs.current().unwrap().disk_text(), expected);
    app.cmd("undo").unwrap();
    assert_eq!(app.tabs.current().unwrap().disk_text(), original);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
fn recovery_picker_works_after_git_no_longer_lists_the_conflict() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let original = format!(
        "\u{feff}{}",
        fs::read_to_string(&path)
            .unwrap()
            .replace("start\n", "start\r\n")
    );
    fs::write(&path, &original).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    insert(&mut app, "recover me\n");
    let expected = result(&app).to_owned();
    let stale = app.merge_draft_rows("")[0].action.clone();
    app.cmd("new").unwrap();
    fs::write(&path, "resolved in another tool\n").unwrap();
    git(&root, &["add", "demo.txt"]);
    assert!(git(&root, &["ls-files", "-u"]).is_empty());
    let index = git(&root, &["ls-files", "-s"]);
    assert!(app.act(stale).is_err());
    app.act(Action::Cmd("mergeDrafts".into())).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "mergeDrafts");
    app.act(Action::Filter("absent".into())).unwrap();
    assert!(app.ui.choices.get_untracked().is_empty());
    app.act(Action::Filter("DEMO".into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked()[0].label, "demo.txt");
    app.act(Action::Cmd("choose".into())).unwrap();
    let doc = app.tabs.current().unwrap();
    assert!(doc.path.is_none() && doc.dirty() && doc.has_bom());
    assert_eq!(doc.disk_text(), expected);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "resolved in another tool\n"
    );
    assert_eq!(git(&root, &["ls-files", "-s"]), index);
    assert!(app.merge.parked.is_empty() && app.cmd("mergeDrafts").is_err());
}
