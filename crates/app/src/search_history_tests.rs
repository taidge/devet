use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};

fn idle(app: &mut App) {
    let end = Instant::now() + Duration::from_secs(8);
    while app.searching {
        app.poll();
        assert!(Instant::now() < end, "{}", app.ui.summary.get_untracked());
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn special_names_are_literals_and_the_same_scope_applies_to_replace() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let name = "项目,[post]{a,b}";
    for folder in [name, "项目,p", "项目,[post]a", "other"] {
        fs::create_dir(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("file.txt"), "needle").unwrap();
    }
    let file = root.join(name).join("file.txt");
    let scope = workspace::ScopeFilter {
        include: folder_filter(&root, &[root.join(name), file.clone()]).unwrap(),
        ..Default::default()
    };
    assert!(!scope.include.contains(", "));
    let found = workspace::search_scoped(
        &root,
        "needle",
        Default::default(),
        100,
        &scope,
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(found.len(), 1, "{}", scope.include);
    assert_eq!(found[0].path, file);
    let files = workspace::preview_scoped(
        &root,
        "needle",
        Default::default(),
        "updated",
        &scope,
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, file);
    assert_eq!(
        folder_filter(&root, &[root.clone(), root.join(name)]).unwrap(),
        ""
    );
    assert!(folder_filter(&root, &[root.join("gone")]).is_err());
    assert!(folder_filter(&root, &[root.parent().unwrap().to_owned()]).is_err());
}

#[test]
fn history_isolated_by_input_and_workspace_and_clear_blocks_late_results() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let state = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.store = Some(devet_storage::Store::at(state.path().to_owned()));
    fs::write(root.join("test.txt"), "one two").unwrap();
    app.cmd("search").unwrap();
    for (query, include, exclude, replacement) in [
        ("one", "*.txt", "old", "一"),
        ("two", "**/*.txt", "tmp", "二"),
    ] {
        app.act(Action::Search(query.into())).unwrap();
        for (field, value) in [
            (Focus::SearchReplace, replacement),
            (Focus::Include, include),
            (Focus::Exclude, exclude),
        ] {
            app.act(Action::SearchField(field, value.into())).unwrap();
        }
        idle(&mut app);
        assert_eq!(app.ui.hits.get_untracked().len(), 1);
        app.record_search_history(true);
    }
    let mut other = create(&win, &root);
    other.store = Some(devet_storage::Store::at(state.path().to_owned()));
    other.restore(false);
    other.cmd("search").unwrap();
    other.cmd("searchScope").unwrap();
    for (field, first, last) in [
        (Focus::Search, "one", "two"),
        (Focus::Include, "*.txt", "**/*.txt"),
        (Focus::Exclude, "old", "tmp"),
        (Focus::SearchReplace, "一", "二"),
    ] {
        other.focus(field);
        for (previous, expected) in [
            (true, last),
            (true, first),
            (true, first),
            (false, last),
            (false, ""),
        ] {
            other.navigate_search_history(previous);
            assert_eq!(other.field_value(field), expected);
        }
    }
    other.act(Action::Search("two".into())).unwrap();
    other.cmd("search.action.clearHistory").unwrap();
    idle(&mut other);
    assert_eq!(other.ui.query.get_untracked(), "two");
    assert_eq!(other.search_history.saved, SearchHistory::default());
    assert_eq!(
        other
            .store
            .as_ref()
            .unwrap()
            .load(&root)
            .unwrap()
            .search_history,
        SearchHistory::default()
    );
    other.act(Action::Search("one".into())).unwrap();
    idle(&mut other);
    assert_eq!(other.search_history.saved.search, ["one"]);
    let second = tempfile::tempdir().unwrap();
    other.folder(dunce::canonicalize(second.path()).unwrap());
    other.restore(false);
    assert_eq!(other.search_history.saved, SearchHistory::default());
    assert_eq!(other.ui.query.get_untracked(), "");
}
