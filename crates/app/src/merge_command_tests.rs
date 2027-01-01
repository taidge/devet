use super::*;
use devet_storage::{MergeLayout, Store};

fn draft(app: &App) -> &Draft {
    app.merge.draft.as_ref().unwrap()
}
fn text(app: &App) -> &str {
    draft(app).buffer.text()
}
fn choose(app: &mut App, query: &str) {
    app.act(Action::Filter(query.into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1, "{query}");
    app.act(Action::Cmd("choose".into())).unwrap();
}
fn accept_menu(app: &mut App, query: &str) {
    app.act(Action::Merge(app.merge.epoch, "mergeActions"))
        .unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "mergeActions");
    choose(app, query);
}
fn write_draft(app: &mut App, text: &str) {
    app.cmd("mergeSelect").unwrap();
    app.merge_input("insert", text, false, false).unwrap();
}

#[test]
fn unresolved_picker_can_load_and_jump_beyond_the_first_hundred_blocks() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let contents=(0..105).map(|i|format!("gap {i}\n<<<<<<< main\nhere {i}\n||||||| base\noriginal {i}\n=======\nthere {i}\n>>>>>>> branch\n")).collect::<String>();
    fs::write(root.join("demo.txt"), contents).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    wait(&mut app, |a| {
        a.repository().is_ok_and(|s| !s.changes.is_empty())
    });
    app.cmd("mergeOpen").unwrap();
    wait(&mut app, |a| a.merge.draft.is_some());
    app.cmd("mergeListUnresolved").unwrap();
    let more = app.ui.choices.get_untracked()[100].action.clone();
    app.act(more.clone()).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 105);
    assert_eq!(app.choice, 100);
    app.act(more).unwrap();
    assert_eq!(app.choice, 100);
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(draft(&app).active, 100);
    assert_eq!(draft(&app).result_page, 8);
    app.cmd("mergeListUnresolved").unwrap();
    choose(&mut app, "there 104");
    assert_eq!(draft(&app).active, 104);
    app.cmd("mergeNextUnresolved").unwrap();
    assert_eq!(draft(&app).active, 0);
    app.cmd("mergePendingCurrent").unwrap();
    assert!(app.ui.merge.ready.get_untracked());
    app.cmd("mergeUndo").unwrap();
    assert_eq!(
        draft(&app).spans.0.iter().filter(|s| !s.resolved).count(),
        105
    );
}

#[test]
fn batch_menu_preserves_order_and_pending_only_keeps_decisions() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let original = fs::read_to_string(&path).unwrap();
    let index = git(&root, &["ls-files", "-u"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeIncoming").unwrap();
    let first = text(&app).to_owned();
    accept_menu(&mut app, "all current");
    assert_eq!(app.ui.palette.get_untracked(), "");
    assert_eq!(
        text(&app),
        "start\nincoming 1\ncurrent 1\ncommon\nmore\nunchanged\ncurrent 2\nend\n"
    );
    assert!(app.ui.merge.ready.get_untracked());
    app.cmd("mergeUndo").unwrap();
    assert_eq!(text(&app), first);
    assert_eq!(draft(&app).first_unresolved(), Some(1));
    app.cmd("mergePendingCurrent").unwrap();
    let combined = "start\nincoming 1\ncommon\nmore\nunchanged\ncurrent 2\nend\n";
    assert_eq!(text(&app), combined);
    app.cmd("mergeAllIncoming").unwrap();
    assert!(text(&app).contains("current 2\nincoming 2\n"));
    app.cmd("mergeUndo").unwrap();
    let count = draft(&app).undo.len();
    app.cmd("mergePendingIncoming").unwrap();
    assert_eq!(draft(&app).undo.len(), count);
    app.cmd("mergeRedo").unwrap();
    app.cmd("mergeUndo").unwrap();
    app.cmd("mergeApply").unwrap();
    wait(&mut app, |a| !a.merge.checking);
    assert_eq!(app.tabs.current().unwrap().disk_text(), combined);
    app.cmd("undo").unwrap();
    assert_eq!(app.tabs.current().unwrap().disk_text(), original);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(git(&root, &["ls-files", "-u"]), index);
}

#[test]
fn conflicting_bulk_action_requires_review_and_rejects_stale_approvals() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    write_draft(&mut app, "my own choice\n");
    let value = text(&app).to_owned();
    let cursor = draft(&app).buffer.cursor();
    app.cmd("mergePendingIncoming").unwrap();
    assert!(text(&app).starts_with("start\nmy own choice\n") && app.ui.merge.ready.get_untracked());
    app.cmd("mergeUndo").unwrap();
    app.cmd("mergeAllIncoming").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "review");
    assert_eq!(app.choice, 0);
    assert!(
        app.ui
            .review
            .get_untracked()
            .contains("Manually edited conflicts    1")
    );
    let old = app.review_id;
    app.finish_review(old, false).unwrap();
    assert_eq!(text(&app), value);
    assert_eq!(app.focus, Focus::Diff);
    app.cmd("mergeAllIncoming").unwrap();
    app.finish_review(old, true).unwrap();
    assert_eq!(text(&app), value);
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(
        text(&app),
        "start\nincoming 1\ncommon\nmore\nunchanged\nincoming 2\nend\n"
    );
    app.cmd("mergeUndo").unwrap();
    assert_eq!(text(&app), value);
    assert_eq!(draft(&app).buffer.cursor(), cursor);
    app.cmd("mergeAllCurrent").unwrap();
    app.draw_merge(false).unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(text(&app), value);
    app.cmd("mergeToggleCurrent").unwrap();
    app.scm_cmd("closeDiff").unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(
        app.merge.parked[&root.join("demo.txt")].buffer.text(),
        value
    );
}

#[test]
fn resetting_automatic_merge_requires_a_decision_even_without_markers() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeAllCurrent").unwrap();
    app.merge_point(app.merge.epoch, 0, false).unwrap();
    app.merge_input("insert", "context\n", false, false)
        .unwrap();
    let prior = text(&app).to_owned();
    app.cmd("mergeResetResult").unwrap();
    assert!(app.ui.review.get_untracked().contains("outside conflicts"));
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(
        text(&app),
        "start\nbase 1\ncommon\nmore\nunchanged\nbase 2\nend\n"
    );
    assert!(
        draft(&app)
            .spans
            .0
            .iter()
            .all(|s| !s.resolved && s.choice == Some(Choice::Base))
    );
    assert!(!app.ui.merge.ready.get_untracked());
    assert!(app.cmd("mergeApply").is_err());
    app.cmd("mergeUndo").unwrap();
    assert_eq!(text(&app), prior);
    app.cmd("mergeRedo").unwrap();
    app.cmd("mergeToggleIncoming").unwrap();
    app.cmd("mergeToggleCurrent").unwrap();
    assert!(text(&app).contains("incoming 1\ncurrent 1\n"));
    app.cmd("mergeToggleIncoming").unwrap();
    assert_eq!(draft(&app).spans.0[0].choice, Some(Choice::Current));
    app.cmd("mergeToggleCurrent").unwrap();
    assert_eq!(draft(&app).first_unresolved(), Some(0));
    app.cmd("mergeBase").unwrap();
    assert_eq!(draft(&app).first_unresolved(), Some(1));
    app.cmd("mergePendingCurrent").unwrap();
    assert!(app.ui.merge.ready.get_untracked());
}

#[test]
fn unresolved_navigation_wraps_uses_result_positions_and_filters_by_text() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergePrevUnresolved").unwrap();
    assert_eq!(draft(&app).active, 1);
    app.cmd("mergeNextUnresolved").unwrap();
    assert_eq!(draft(&app).active, 0);
    app.merge_point(app.merge.epoch, 0, false).unwrap();
    app.cmd("mergeNextUnresolved").unwrap();
    assert_eq!(draft(&app).active, 0);
    let end = text(&app).len();
    app.merge_point(app.merge.epoch, end, false).unwrap();
    app.cmd("mergePrevUnresolved").unwrap();
    assert_eq!(draft(&app).active, 1);
    app.cmd("mergeListUnresolved").unwrap();
    let stale = app.ui.choices.get_untracked()[1].action.clone();
    choose(&mut app, "CURRENT 1");
    assert_eq!(draft(&app).active, 0);
    write_draft(&mut app, "one\ntwo\n");
    app.cmd("mergeListUnresolved").unwrap();
    assert_eq!(
        app.ui.choices.get_untracked()[0].label,
        "Conflict 2 · Line 7"
    );
    app.act(stale).unwrap();
    assert_eq!(draft(&app).active, 0);
    choose(&mut app, "line 7");
    assert_eq!(draft(&app).active, 1);
    assert_eq!(
        draft(&app).buffer.cursor().head,
        draft(&app).spans.0[1].range.start
    );
    app.cmd("mergePrevUnresolved").unwrap();
    assert_eq!(draft(&app).active, 1);
    app.cmd("mergeIncoming").unwrap();
    app.cmd("mergeNextUnresolved").unwrap();
    assert_eq!(app.ui.status.get_untracked(), "All conflicts resolved");
    assert!(app.ui.palette.get_untracked().is_empty());
}

#[test]
fn layout_switch_preserves_selection_and_restores_only_the_workspace_preference() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let prefs = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.store = Some(Store::at(prefs.path().into()));
    loaded(&mut app);
    assert_eq!(app.merge.layout, MergeLayout::default());
    write_draft(&mut app, "never store this manual text\n");
    app.cmd("mergeSelect").unwrap();
    let cursor = draft(&app).buffer.cursor();
    let undo = draft(&app).undo.len();
    accept_menu(&mut app, "base in center");
    app.cmd("mergeToggleAutomatic").unwrap();
    assert!(app.merge.layout.show_base && app.merge.layout.base_center);
    app.cmd("mergeToggleLayout").unwrap();
    let layout = MergeLayout {
        show_automatic: true,
        show_base: true,
        columns: true,
        base_center: true,
    };
    assert_eq!(app.merge.layout, layout);
    assert_eq!(app.focus, Focus::Diff);
    assert_eq!(draft(&app).buffer.cursor(), cursor);
    assert_eq!(draft(&app).undo.len(), undo);
    app.cmd("new").unwrap();
    assert_eq!(app.merge.layout, layout);
    app.remember();
    let saved = app.store.as_ref().unwrap().load(&root).unwrap();
    assert_eq!(saved.merge_layout, layout);
    assert!(
        !serde_json::to_string(&saved)
            .unwrap()
            .contains("never store this")
    );
    let second = WindowApp::new();
    let mut other = create(&second, &root);
    other.store = Some(Store::at(prefs.path().into()));
    other.restore(false);
    assert_eq!(other.merge.layout, layout);
    assert!(other.merge.parked.is_empty());
    other.folder(prefs.path().into());
    assert_eq!(other.merge.layout, MergeLayout::default());
}
