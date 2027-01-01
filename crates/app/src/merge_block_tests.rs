use super::*;

fn draft(app: &App) -> &Draft {
    app.merge.draft.as_ref().unwrap()
}
fn hit(app: &mut App, index: usize, cmd: &'static str) {
    app.act(Action::MergeBlock(app.merge.epoch, index, cmd))
        .unwrap();
}

#[test]
fn ignored_inputs_are_undoable_but_marker_blocks_still_require_attention() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let original = fs::read_to_string(&path).unwrap();
    let index = git(&root, &["ls-files", "-u"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    let selection = draft(&app).buffer.cursor();
    let old = app.merge.epoch;
    hit(&mut app, 0, "mergeIgnoreCurrent");
    app.act(Action::MergeBlock(old, 0, "mergeIncoming"))
        .unwrap();
    hit(&mut app, 0, "mergeIgnoreCurrent");
    assert_eq!(draft(&app).undo.len(), 1);
    assert_eq!(draft(&app).spans.0[0].handled, [true, false]);
    app.cmd("mergeActions").unwrap();
    app.act(Action::Filter("ignore current".into())).unwrap();
    assert!(app.ui.choices.get_untracked().is_empty());
    app.act(Action::Filter("ignore incoming".into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    app.act(Action::Cmd("choose".into())).unwrap();
    assert!(draft(&app).spans.0[0].is_handled());
    assert!(!draft(&app).spans.0[0].resolved);
    app.cmd("mergeUndo").unwrap();
    assert_eq!(draft(&app).spans.0[0].handled, [true, false]);
    app.cmd("mergeRedo").unwrap();
    assert_eq!(draft(&app).buffer.cursor(), selection);
    assert_eq!(draft(&app).buffer.text(), original);
    app.cmd("mergeNextUnresolved").unwrap();
    assert_eq!(draft(&app).active, 1);
    app.cmd("mergePendingCurrent").unwrap();
    assert!(!app.ui.merge.ready.get_untracked());
    assert!(draft(&app).buffer.text().contains("<<<<<<< "));
    app.cmd("mergeNextUnresolved").unwrap();
    assert_eq!(draft(&app).active, 0);
    assert!(app.cmd("mergeApply").unwrap_err().contains("markers"));
    app.cmd("mergeListUnresolved").unwrap();
    app.act(Action::Filter("markers remain".into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    app.act(Action::Cmd("choose".into())).unwrap();
    hit(&mut app, 0, "mergeRestoreBase");
    assert!(app.ui.merge.ready.get_untracked());
    assert_eq!(
        draft(&app).buffer.text(),
        "start\nbase 1\ncommon\nmore\nunchanged\ncurrent 2\nend\n"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert_eq!(git(&root, &["ls-files", "-u"]), index);
}

#[test]
fn block_buttons_target_the_rendered_conflict_and_restore_previous_focus() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    let selection = draft(&app).buffer.cursor();
    let original = draft(&app).buffer.text().to_owned();
    hit(&mut app, 1, "mergeReverse");
    assert_eq!(draft(&app).active, 1);
    assert!(
        draft(&app)
            .buffer
            .text()
            .ends_with("incoming 2\ncurrent 2\nend\n")
    );
    app.cmd("mergeUndo").unwrap();
    assert_eq!(draft(&app).active, 0);
    assert_eq!(draft(&app).buffer.cursor(), selection);
    assert_eq!(draft(&app).buffer.text(), original);
    app.cmd("mergeRedo").unwrap();
    assert_eq!(draft(&app).active, 1);
    hit(&mut app, 1, "mergeRemoveIncoming");
    assert!(
        draft(&app)
            .buffer
            .text()
            .ends_with("unchanged\ncurrent 2\nend\n")
    );
    hit(&mut app, 1, "mergeRemoveCurrent");
    assert!(
        draft(&app)
            .buffer
            .text()
            .ends_with("unchanged\nbase 2\nend\n")
    );
    assert!(draft(&app).spans.0[1].resolved);
    hit(&mut app, 0, "mergeFocusBlock");
    assert_eq!(draft(&app).active, 0);
    hit(&mut app, 1, "mergeAllCurrent");
    hit(&mut app, usize::MAX, "mergeCurrent");
    hit(&mut app, 1, "mergeReset");
    app.cmd("mergeOpenResult").unwrap();
    hit(&mut app, 0, "mergeCurrent");
    app.cmd("mergeReturn").unwrap();
    assert_eq!(draft(&app).active, 0);
    assert_eq!(draft(&app).undo.len(), 3);
}

#[test]
fn review_only_draft_resumes_on_switch_but_not_on_close_or_changed_inputs() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    hit(&mut app, 1, "mergeIgnoreIncoming");
    app.cmd("new").unwrap();
    assert!(!app.confirm_merge_close(true));
    app.cmd("mergeOpen").unwrap();
    wait(&mut app, |a| a.merge.draft.is_some());
    assert_eq!(draft(&app).active, 1);
    assert_eq!(draft(&app).spans.0[1].handled, [false, true]);
    app.cmd("new").unwrap();
    let updated = format!("new\n{}", fs::read_to_string(&path).unwrap());
    fs::write(&path, &updated).unwrap();
    app.cmd("mergeOpen").unwrap();
    wait(&mut app, |a| a.merge.draft.is_some());
    assert_eq!(draft(&app).buffer.text(), updated);
    assert_eq!(draft(&app).spans.0[1].handled, [false, false]);
    hit(&mut app, 0, "mergeIgnoreIncoming");
    app.cmd("mergeClose").unwrap();
    assert!(app.merge.parked.is_empty());
}

#[test]
fn reviewing_a_different_conflict_is_non_destructive_until_confirmed() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    app.merge_input("insert", "manual 🦀\n", false, false)
        .unwrap();
    let manual = draft(&app).buffer.text().to_owned();
    app.cmd("mergeNext").unwrap();
    app.cmd("mergeSelect").unwrap();
    let cursor = draft(&app).buffer.cursor();
    hit(&mut app, 0, "mergeCurrent");
    assert!(
        app.ui
            .review
            .get_untracked()
            .contains("Conflict 1 · Result line 2")
    );
    hit(&mut app, 1, "mergeIncoming");
    app.finish_review(app.review_id, false).unwrap();
    assert_eq!(draft(&app).active, 1);
    assert_eq!(draft(&app).buffer.cursor(), cursor);
    assert_eq!(draft(&app).buffer.text(), manual);
    hit(&mut app, 0, "mergeCurrent");
    app.draw_merge(false).unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(draft(&app).buffer.text(), manual);
    hit(&mut app, 0, "mergeCurrent");
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(draft(&app).active, 0);
    assert!(draft(&app).buffer.text().starts_with("start\ncurrent 1\n"));
    app.cmd("mergeUndo").unwrap();
    assert_eq!(draft(&app).active, 1);
    assert_eq!(draft(&app).buffer.cursor(), cursor);
    assert_eq!(draft(&app).buffer.text(), manual);
    hit(&mut app, 0, "mergeFocusBlock");
    hit(&mut app, 0, "mergeReset");
    app.finish_review(app.review_id, false).unwrap();
    assert_eq!(draft(&app).buffer.text(), manual);
    hit(&mut app, 0, "mergeReset");
    app.finish_review(app.review_id, true).unwrap();
    assert!(draft(&app).buffer.text().contains("<<<<<<< "));
    app.cmd("mergeUndo").unwrap();
    assert_eq!(draft(&app).buffer.text(), manual);
}
