use super::*;
use devet_editor::merge_buffer::ResultBuffer;

fn buffer(app: &App) -> &ResultBuffer {
    app.merge.snapshot.as_ref().unwrap().preview.buffer()
}
fn line(app: &App) -> usize {
    buffer(app).line(buffer(app).cursor().head)
}
fn query(app: &mut App, s: &str) {
    set(app.ui.snapshot.query, s.into());
    app.act(Action::FieldChanged(Focus::SnapshotFind)).unwrap();
}

#[test]
fn history_file_pages_searches_and_selects_without_editing_the_underlying_tab() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    app.cmd("new").unwrap();
    let id = app.tabs.active;
    let source = (1..=205).map(|n| format!("行 {n}\r\n")).collect::<String>();
    let title = "demo.txt · 123abcd";
    app.open_history_snapshot(title.into(), format!("\u{feff}{source}"));
    settle();
    assert!(app.history_snapshot_open() && app.snapshot_open() && app.diff_open());
    assert!(!app.merge_open() && !app.merge_visible());
    assert!(app.ui.snapshot.standalone.get_untracked());
    assert_eq!(app.ui.snapshot.title.get_untracked(), title);
    assert!(app.ui.layout.get_untracked().contains("snapshot-open"));
    assert_eq!(app.focus, Focus::Diff);
    app.act(Action::Merge(app.merge.epoch, "snapshotNextPage"))
        .unwrap();
    assert_eq!(line(&app), 101);
    app.cmd("find").unwrap();
    query(&mut app, "行 205");
    assert_eq!(line(&app), 205);
    assert_eq!(app.merge_selected(), Some("行 205"));
    app.snapshot_navigate("selectLine", true, false);
    assert_eq!(app.merge_selected(), Some("行 205\r\n"));
    app.cmd("goto").unwrap();
    query(&mut app, ":4");
    app.cmd("match").unwrap();
    assert_eq!(line(&app), 4);
    assert!(app.snapshot_cmd("mergeOpenBase").is_err());
    assert!(app.snapshot_cmd("mergeApply").is_err());
    app.merge_input("insert", "ignored", false, false).unwrap();
    app.snapshot_navigate("selectAll", true, false);
    assert_eq!(app.merge_selected(), Some(source.as_str()));
    app.cmd("find").unwrap();
    app.cmd("closeDiff").unwrap();
    settle();
    assert!(!app.snapshot_open() && !app.diff_open());
    assert_eq!(app.focus, Focus::Code);
    assert_eq!(app.tabs.active, id);
    assert!(app.tabs.current().unwrap().text.is_empty());
    assert!(!app.ui.snapshot.standalone.get_untracked());
    assert!(app.ui.snapshot.title.get_untracked().is_empty());
}

#[test]
fn history_return_preserves_diff_and_rejects_stale_clicks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.text_diff("Underlying".into(), crate::git::Patch::default());
    app.open_history_snapshot("First".into(), "first".into());
    let old = app.merge.epoch;
    app.open_history_snapshot("Second".into(), "second".into());
    app.act(Action::Merge(old, "mergeReturn")).unwrap();
    app.merge_point(old, 4, false).unwrap();
    assert_eq!(buffer(&app).cursor().head, 0);
    assert_eq!(buffer(&app).text(), "second");
    app.merge_point(app.merge.epoch, 3, true).unwrap();
    assert_eq!(app.merge_selected(), Some("sec"));
    app.act(Action::Merge(app.merge.epoch, "mergeReturn"))
        .unwrap();
    assert!(!app.snapshot_open() && app.diff_open());
    assert_eq!(app.ui.scm.title.get_untracked(), "Underlying");
    assert_eq!(app.focus, Focus::Diff);
    app.open_history_snapshot("Third".into(), String::new());
    app.cmd("find").unwrap();
    let old = app.merge.epoch;
    app.drop_merge();
    app.act(Action::Merge(old, "snapshotMode")).unwrap();
    assert!(!app.snapshot_open());
    assert_eq!(app.focus, Focus::Diff);
    assert!(app.ui.snapshot.title.get_untracked().is_empty());
}

#[test]
fn history_preview_parks_a_merge_draft_and_restores_its_normal_preview_controls() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    app.merge_input("insert", "manual\n", false, false).unwrap();
    let text = app.merge.draft.as_ref().unwrap().buffer.text().to_owned();
    app.cmd("mergeOpenCurrent").unwrap();
    let old = app.merge.epoch;
    app.open_history_snapshot("History".into(), "history".into());
    assert!(app.merge.parked.contains_key(&root.join("demo.txt")));
    app.act(Action::Merge(old, "mergeOpenIncoming")).unwrap();
    assert_eq!(buffer(&app).text(), "history");
    app.close_standalone_snapshot();
    app.cmd("mergeOpen").unwrap();
    wait(&mut app, |a| a.merge.draft.is_some());
    app.cmd("mergeOpenResult").unwrap();
    app.close_standalone_snapshot();
    assert!(app.merge_open() && app.snapshot_open());
    assert!(!app.ui.snapshot.standalone.get_untracked());
    assert_eq!(buffer(&app).text(), text);
}

#[test]
fn result_preview_crosses_pages_without_changing_selection_or_opening_tabs() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    // The target line determines the EOL for pasted text. Keep its neighbours LF.
    let path = root.join("demo.txt");
    let original = fs::read_to_string(&path).unwrap();
    let (header, rest) = original.split_once('\n').unwrap();
    let (opening, rest) = rest.split_once('\n').unwrap();
    fs::write(&path, format!("{header}\n{opening}\r\n{rest}")).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    let tabs = app.tabs.docs.len();
    app.cmd("mergeSelect").unwrap();
    let large = (2..=230)
        .map(|i| format!("注释 {i}\r\n"))
        .collect::<String>();
    app.merge_input("insert", &large, false, false).unwrap();
    app.cmd("mergePrev").unwrap();
    app.cmd("mergeNext").unwrap();
    app.cmd("mergeOpenResult").unwrap();
    assert_eq!(line(&app), 2);
    app.act(Action::Merge(app.merge.epoch, "snapshotNextPage"))
        .unwrap();
    assert_eq!(line(&app), 101);
    query(&mut app, "注释 230");
    assert_eq!(line(&app), 230);
    assert_eq!(app.merge_selected(), Some("注释 230"));
    app.snapshot_navigate("selectLine", true, false);
    assert_eq!(app.merge_selected(), Some("注释 230\r\n"));
    assert!(buffer(&app).text().starts_with("start\n注释 2\r\n"));
    assert!(buffer(&app).text().contains("注释 230\r\ncommon\n"));
    app.snapshot_cmd("snapshotPrevPage").unwrap();
    assert_eq!(line(&app), 101);
    app.cmd("new").unwrap();
    assert!(!app.snapshot_open());
    assert_eq!(app.tabs.docs.len(), tabs + 1);
    assert!(app.merge.parked.contains_key(&root.join("demo.txt")));
}

#[test]
fn snapshot_navigation_matches_real_versions_and_leaves_the_draft_unchanged() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let original = fs::read_to_string(&path).unwrap();
    let index = git(&root, &["ls-files", "-u"]);
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    app.merge_input("insert", "manual\n手改\n", false, false)
        .unwrap();
    app.cmd("mergeNext").unwrap();
    app.cmd("mergeSelect").unwrap();
    let d = app.merge.draft.as_ref().unwrap();
    let cursor = d.buffer.cursor();
    let text = d.buffer.text().to_owned();
    assert_eq!(d.result_line(), 7);
    let old = app.merge.epoch;
    app.act(Action::Merge(old, "mergeOpenCurrent")).unwrap();
    settle();
    assert!(app.snapshot_open() && !app.merge_visible() && !app.merge_editing());
    assert!(app.ui.layout.get_untracked().contains("snapshot-open"));
    assert_eq!(line(&app), 6);
    app.merge_point(old, 0, false).unwrap();
    assert_eq!(line(&app), 6);
    app.snapshot_navigate("selectLine", true, false);
    assert_eq!(app.merge_selected(), Some("current 2\n"));
    app.cmd("mergeOpenIncoming").unwrap();
    app.snapshot_navigate("selectLine", true, false);
    assert_eq!(app.merge_selected(), Some("incoming 2\n"));
    app.cmd("mergeOpenBase").unwrap();
    app.cmd("mergePrev").unwrap();
    app.snapshot_navigate("selectLine", true, false);
    assert_eq!(app.merge_selected(), Some("base 1\n"));
    app.cmd("mergeOpenResult").unwrap();
    assert_eq!(buffer(&app).text(), text);
    assert_eq!(line(&app), 2);
    app.cmd("mergeNext").unwrap();
    assert_eq!(line(&app), 7);
    assert!(app.cmd("mergeApply").is_err());
    assert!(app.cmd("undo").is_err());
    app.merge_input("insert", "bad", false, false).unwrap();
    let id = app.merge.epoch;
    app.cmd("closeDiff").unwrap();
    settle();
    assert!(app.merge_editing());
    app.merge_point(id, 0, false).unwrap();
    let d = app.merge.draft.as_ref().unwrap();
    assert_eq!(d.buffer.cursor(), cursor);
    assert_eq!(d.buffer.text(), text);
    assert_eq!(d.undo.len(), 1);
    app.cmd("mergeUndo").unwrap();
    assert_eq!(app.merge.draft.as_ref().unwrap().buffer.text(), original);
    assert_eq!(original, fs::read_to_string(path).unwrap());
    assert_eq!(index, git(&root, &["ls-files", "-u"]));
}

#[test]
fn snapshot_find_wraps_and_goto_rejects_invalid_rows() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeOpenBase").unwrap();
    app.cmd("find").unwrap();
    assert_eq!(app.focus, Focus::SnapshotFind);
    query(&mut app, "BASE");
    assert_eq!(app.ui.snapshot.count.get_untracked(), "1 / 2");
    app.cmd("previousMatch").unwrap();
    assert_eq!(line(&app), 6);
    assert_eq!(app.merge_selected(), Some("base"));
    app.snapshot_cmd("snapshotCase").unwrap();
    assert_eq!(app.ui.snapshot.count.get_untracked(), "0 / 0");
    app.cmd("goto").unwrap();
    query(&mut app, ":999");
    assert!(app.cmd("match").is_err());
    query(&mut app, "4");
    app.cmd("match").unwrap();
    assert_eq!(line(&app), 4);
    assert_eq!(app.focus, Focus::Diff);
    let start = buffer(&app).line_start(4);
    app.merge_point(app.merge.epoch, start + 3, true).unwrap();
    assert_eq!(app.merge_selected(), Some("mor"));
    app.cmd("mergeReturn").unwrap();
    assert!(app.merge_visible() && !app.snapshot_open());
    assert!(app.ui.snapshot.query.get_untracked().is_empty());
    app.act(Action::Focused(Focus::SnapshotFind)).unwrap();
    assert_eq!(app.focus, Focus::Diff);
}

#[test]
fn switch_input_focus_and_return_to_the_editing_selection() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeSelect").unwrap();
    let selection = app.merge_selected().unwrap().to_owned();
    app.cmd("mergeToggleInput").unwrap();
    assert_eq!(app.merge_input_side(), Some(0));
    assert!(!app.merge_editing());
    app.cmd("mergeToggleInput").unwrap();
    assert_eq!(app.merge_input_side(), Some(2));
    app.cmd("mergeFocusResult").unwrap();
    assert!(app.merge_editing());
    assert_eq!(app.merge_selected(), Some(selection.as_str()));
    app.cmd("mergeToggleInput").unwrap();
    app.cmd("mergeOpenCurrent").unwrap();
    assert_eq!(app.merge_input_side(), None);
    app.cmd("closeDiff").unwrap();
    assert!(app.merge_editing());
    assert_eq!(app.merge_selected(), Some(selection.as_str()));
}

fn automatic_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q", "-b", "main"]);
    let commit = |label: &str, prefix: &str, note: &str| {
        let text = format!(
            "{prefix}title\nintro\nfirst {label}\nshared\nsettings\n{note}\nuntouched\nother\nsecond {label}\nend\n"
        );
        fs::write(root.join("demo.txt"), text).unwrap();
        git(root, &["add", "demo.txt"]);
        git(root, &["commit", "-qm", label]);
    };
    commit("original", "", "level=1");
    git(root, &["checkout", "-qb", "feature"]);
    commit("incoming", "", "level=2");
    git(root, &["checkout", "-q", "main"]);
    commit("current", "local header\n", "level=1");
    git(root, &["merge", "--no-edit", "feature"]);
    tmp
}

#[test]
fn automatic_picker_locates_different_stage_lines_and_result_after_a_resolution() {
    let tmp = automatic_repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    let file = &app.merge.draft.as_ref().unwrap().file;
    assert_eq!(
        file.sources.automatic.len(),
        2,
        "{:?}",
        file.sources.automatic
    );
    assert_eq!(file.sources.view(file, 1, 0).line, Some(10));
    assert_eq!(file.sources.view(file, 1, 1).line, Some(9));
    assert_eq!(file.sources.view(file, 1, 2).line, Some(9));
    app.cmd("mergeCurrent").unwrap();
    app.cmd("mergeListAutomatic").unwrap();
    let old = app.ui.choices.get_untracked()[0].action.clone();
    app.act(Action::Filter("incoming".into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    app.act(Action::Cmd("choose".into())).unwrap();
    assert!(app.snapshot_open());
    assert_eq!(line(&app), 6);
    app.snapshot_navigate("selectLine", true, false);
    assert_eq!(app.merge_selected(), Some("level=2\n"));
    app.cmd("mergeOpenCurrent").unwrap();
    assert_eq!(line(&app), 7);
    app.snapshot_navigate("selectLine", true, false);
    assert_eq!(app.merge_selected(), Some("level=1\n"));
    app.cmd("mergeOpenResult").unwrap();
    assert_eq!(line(&app), 7);
    app.snapshot_navigate("selectLine", true, false);
    assert_eq!(app.merge_selected(), Some("level=2\n"));
    app.cmd("mergePrev").unwrap();
    assert_eq!(line(&app), 1);
    app.cmd("mergeReturn").unwrap();
    app.cmd("mergeListAutomatic").unwrap();
    app.act(old).unwrap();
    assert!(!app.snapshot_open());
    assert_eq!(app.ui.palette.get_untracked(), "mergeListAutomatic");
    app.act(Action::Cmd("dismiss".into())).unwrap();
    assert_eq!(
        app.merge.draft.as_ref().unwrap().first_unresolved(),
        Some(1)
    );
}
