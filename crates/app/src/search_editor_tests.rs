use super::*;
use std::fs;
fn settle(app: &mut App) {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll();
        if app
            .search_editors
            .pages
            .values()
            .all(|p| p.pending.is_none())
        {
            break;
        }
        assert!(Instant::now() < until, "search editor timeout");
        thread::sleep(Duration::from_millis(10));
    }
}
fn fixture(win: &WindowApp, root: &Path, settings: &str) -> App {
    fs::create_dir_all(root.join(".vscode")).unwrap();
    fs::write(root.join(".vscode/settings.json"), settings).unwrap();
    let mut app = create(win, root);
    app.store = None;
    app
}
fn search(app: &mut App, q: &str) -> u64 {
    set(app.ui.query, q.to_owned());
    set(app.ui.batch.include, "*.txt".into());
    app.cmd("search.action.openInEditor").unwrap();
    app.tabs.active.unwrap()
}

#[test]
fn sidebar_result_handles_multicursors_delete_undo_and_in_memory_utf16_side_jump() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, "{}");
    let source = root.join("a.txt");
    fs::write(&source, "saved").unwrap();
    app.open(source.clone(), None).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "😀 find find\n");
    let id = search(&mut app, "find");
    settle(&mut app);
    let d = app.tabs.current().unwrap();
    let original = d.text.clone();
    assert!(!d.dirty());
    assert!(original.contains("2 results - 1 file"), "{original}");
    assert!(original.contains("saved"));
    app.cmd("selectAllSearchEditorMatches").unwrap();
    assert_eq!(app.editors[&id].selection_count(), 2);
    app.cmd("search.searchEditor.action.deleteFileResults")
        .unwrap();
    assert!(!app.tabs.current().unwrap().text.contains("a.txt:"));
    let (doc, ed) = app.active().unwrap();
    ed.undo(doc);
    app.edited();
    settle(&mut app);
    assert_eq!(app.tabs.current().unwrap().text, original);
    app.editors.get_mut(&id).unwrap().set_head(0, false);
    app.cmd("searchEditor.next").unwrap();
    assert_eq!(
        app.editors[&id].selected(app.tabs.current().unwrap()),
        "find"
    );
    app.cmd("searchEditor.openSide").unwrap();
    assert_eq!(app.panes.other, Some(id));
    let (doc, ed) = app.active().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&source));
    assert_eq!(ed.cursor(doc), (1, 4));
    assert_eq!(fs::read_to_string(source).unwrap(), "saved");
    app.focus_pane(!app.panes.right);
    assert_eq!(app.tabs.active, Some(id));
    assert_eq!(app.ui.search_editor.config().query, "find");
    app.cmd("searchEditor.previous").unwrap();
    assert_eq!(app.editors[&id].head, original.rfind("find").unwrap() + 4);
}

#[test]
fn delayed_result_cannot_overwrite_edited_closed_or_cancelled_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, "{}");
    fs::write(root.join("x.txt"), "one two").unwrap();
    let id = search(&mut app, "one");
    let token = app.search_editors.pages[&id]
        .pending
        .as_ref()
        .unwrap()
        .token
        .clone();
    let late = || Complete {
        id,
        token: token.clone(),
        result: Ok(Answer::Run(Results {
            text: "stale".into(),
            matches: vec![],
            limited: false,
        })),
    };
    let (d, e) = app.active().unwrap();
    e.insert(d, "my notes");
    app.edited();
    app.search_editor_ready(late());
    app.configure_search_editor(
        Config {
            query: "two".into(),
            ..Default::default()
        },
        false,
    )
    .unwrap();
    settle(&mut app);
    assert_eq!(app.tabs.current().unwrap().text, "my notes");
    assert!(!app.ui.search_editor.running());
    let other = search(&mut app, "two");
    app.cmd("searchEditor.cancel").unwrap();
    app.search_editor_ready(late());
    assert!(app.tabs.current().unwrap().text.is_empty());
    app.cmd("rerunSearchEditorSearch").unwrap();
    app.tabs.close(other);
    app.show(None);
    settle(&mut app);
    assert_eq!(app.tabs.active, Some(id));
    assert!(!app.search_editors.pages.contains_key(&other));
    assert_eq!(app.tabs.current().unwrap().text, "my notes");
}

#[test]
fn saved_search_reopens_with_matches_and_config_only_changes_are_saved() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, r#"{"search.searchOnType":false}"#);
    let store = tempfile::tempdir().unwrap();
    app.store = Some(devet_storage::Store::at(store.path().to_owned()));
    let path = root.join("sample.code-search");
    fs::write(root.join("t.txt"), "abc").unwrap();
    let raw = "\u{feff}# Query: abc\r\n\r\n1 result - 1 file\r\n\r\nt.txt:\r\n  1: abc\r\n";
    fs::write(&path, raw).unwrap();
    app.open(path.clone(), None).unwrap();
    settle(&mut app);
    let id = app.tabs.active.unwrap();
    assert_eq!(app.search_decorations(Some(id)).len(), 1);
    assert_eq!(app.tabs.current().unwrap().disk_text(), raw);
    app.cmd("searchEditor.details").unwrap();
    assert!(app.tabs.current().unwrap().dirty());
    assert!(app.save(id, false).unwrap());
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.starts_with("\u{feff}# Query: abc\r\n"));
    assert!(saved.ends_with("\r\n\r\n1 result - 1 file\r\n\r\nt.txt:\r\n  1: abc\r\n"));
    app.remember_checked().unwrap();
    let second = WindowApp::new();
    let mut other = create(&second, &root);
    other.store = Some(devet_storage::Store::at(store.path().to_owned()));
    assert!(other.restore(true));
    other.show(None);
    settle(&mut other);
    assert_eq!(other.search_decorations(other.tabs.active).len(), 1);
    assert!(other.ui.search_editor.config().details);
    assert_eq!(other.tabs.current().unwrap().disk_text(), saved);
    other.cmd("searchEditor.next").unwrap();
    fs::write(root.join("t.txt"), "changed").unwrap();
    assert!(
        other
            .cmd("searchEditor.open")
            .unwrap_err()
            .contains("changed")
    );
    assert!(other.is_search_editor());
    fs::write(&path, "concurrent writer").unwrap();
    assert!(other.save(other.tabs.active.unwrap(), false).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "concurrent writer");
}

#[test]
fn independent_searches_keep_scopes_and_reuse_the_last_tab_without_changing_the_sidebar() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{"search.searchEditor.reusePriorSearchConfiguration":true,"search.searchEditor.defaultNumberOfContextLines":null,"search.searchOnType":false}"#,
    );
    fs::write(root.join("a.txt"), "foo bar").unwrap();
    let one = search(&mut app, "foo");
    let two = search(&mut app, "bar");
    settle(&mut app);
    assert_ne!(one, two);
    assert_eq!(app.search_decorations(Some(one)).len(), 1);
    assert_eq!(app.search_decorations(Some(two)).len(), 1);
    app.cmd("searchEditor.moreContext").unwrap();
    settle(&mut app);
    app.tabs.select(one);
    app.show(None);
    assert_eq!(app.ui.search_editor.config().query, "foo");
    app.cmd("search.action.openEditor").unwrap();
    assert_eq!(app.tabs.active, Some(two));
    assert_eq!(app.ui.search_editor.config().query, "bar");
    app.cmd("search.action.openNewEditor").unwrap();
    assert_ne!(app.tabs.active, Some(two));
    assert_eq!(app.ui.search_editor.config().context, 1);
    assert!(app.ui.search_editor.config().include.contains("txt"));
    app.cmd("searchEditor.historyPrevious").unwrap();
    assert_eq!(app.ui.query.get_untracked(), "bar");
    app.cmd("search.action.clearHistory").unwrap();
    assert!(app.search_editors.previous.is_none());
    assert!(app.search_history.saved.search.is_empty());
}

#[test]
fn invalid_regex_then_debounced_search_recovers_and_does_not_resurrect_cleared_history() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, r#"{"search.searchOnTypeDebouncePeriod":10}"#);
    fs::write(root.join("data.txt"), "abc").unwrap();
    app.cmd("search.action.openNewEditor").unwrap();
    let id = app.tabs.active.unwrap();
    for q in ["old", "("] {
        app.configure_search_editor(
            Config {
                query: q.into(),
                regex: true,
                include: "*.txt".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    }
    settle(&mut app);
    assert!(app.tabs.current().unwrap().text.is_empty());
    assert!(!app.search_editors.pages[&id].summary.is_empty());
    app.configure_search_editor(
        Config {
            query: "abc".into(),
            include: "*.txt".into(),
            ..Default::default()
        },
        false,
    )
    .unwrap();
    app.cmd("search.action.clearHistory").unwrap();
    settle(&mut app);
    assert_eq!(app.search_decorations(Some(id)).len(), 1);
    assert!(app.search_history.saved.search.is_empty());
    assert!(app.search_editors.previous.is_none());
}

#[test]
fn workspace_excludes_are_applied_without_changing_the_serialized_scope() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{"files.exclude":{"**/a.txt":true,"**/b.txt":true},"search.exclude":{"**/b.txt":false},"search.searchOnTypeDebouncePeriod":1}"#,
    );
    for file in ["a.txt", "b.txt"] {
        fs::write(root.join(file), "needle").unwrap();
    }
    let id = search(&mut app, "needle");
    settle(&mut app);
    let d = app.tabs.current().unwrap();
    assert!(!d.text.contains("a.txt:"));
    assert!(d.text.contains("b.txt:"));
    assert!(d.search_config().unwrap().exclude.is_empty());
    app.cmd("searchEditor.ignores").unwrap();
    settle(&mut app);
    assert_eq!(app.search_decorations(Some(id)).len(), 2);
}

#[test]
fn debounce_takes_the_last_live_buffer_even_if_focus_has_moved() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, r#"{"search.searchOnTypeDebouncePeriod":10}"#);
    let path = root.join("late.txt");
    fs::write(&path, "disk").unwrap();
    app.cmd("search.action.openNewEditor").unwrap();
    let id = app.tabs.active.unwrap();
    app.configure_search_editor(
        Config {
            query: "latest".into(),
            only_open: true,
            ..Default::default()
        },
        false,
    )
    .unwrap();
    app.open(path, None).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "latest");
    app.edited();
    settle(&mut app);
    assert_ne!(app.tabs.active, Some(id));
    assert_eq!(app.search_decorations(Some(id)).len(), 1);
}
