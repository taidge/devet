use super::*;
use HistoryCommand as Menu;

#[test]
fn large_reference_sets_can_use_search_and_leaving_the_graph_cancels_preparation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "many branches");
    git(&root, &["branch", "topic"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    let h = app.scm.history.as_ref().unwrap();
    let target = Git::HistoryEntry(h.view_id, 0);
    let actual = h.commits[0]
        .references
        .iter()
        .position(|r| r.name == "topic")
        .unwrap();
    reject(&mut app, &target, Menu::BrowseSwitch);
    reject(&mut app, &target, Menu::BrowseDelete);
    // Simulate a large namespace in the frozen projection. The repository
    // picker must query Git afresh instead of inventing selectable branches.
    let c = &mut app.scm.history.as_mut().unwrap().commits[0];
    let oid = c.oid.clone();
    c.references
        .extend((0..sapid::menu::MAX_MENU_LEVEL_ITEMS).map(|i| Reference {
            id: format!("refs/heads/test/{i}"),
            name: format!("test/{i}"),
            kind: RefKind::Local,
            oid: oid.clone(),
        }));
    app.history_rows();
    for (command, palette) in [
        (Menu::BrowseSwitch, "gitBranches"),
        (Menu::BrowseDelete, "gitDelete"),
    ] {
        menu(&mut app, &target, command);
        assert_eq!(app.ui.palette.get_untracked(), palette);
        let choices = app.ui.choices.get_untracked();
        assert!(choices.iter().any(|row| row.label == "topic"));
        assert!(choices.iter().all(|row| !row.label.starts_with("test/")));
        set(app.ui.palette, String::new());
    }
    app.act(Action::HistoryMenu(target, Menu::Switch(actual)))
        .unwrap();
    app.changes_view();
    settle(&mut app);
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
}

// Capture the same target the context menu received. In particular, Open
// and Diff share the primary action's original "open" flag.
fn target(app: &App, label: &str, path: &str) -> Git {
    app.ui
        .scm
        .history_rows
        .get_untracked()
        .into_iter()
        .find_map(|row| match row.action {
            Action::Scm(action)
                if row.label == label && row.detail.replace('\\', "/").ends_with(path) =>
            {
                Some(action)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing history row: {label} · {path}"))
}

fn menu(app: &mut App, row: &Git, command: Menu) {
    app.act(Action::HistoryMenu(row.clone(), command)).unwrap();
    settle(app);
}

// Exercise the exact clipboard payload without changing the OS clipboard.
fn copied(app: &App, row: &Git, command: Menu) -> String {
    let history_menu::Intent::Copy(value, _) = app.history_intent(row.clone(), command).unwrap()
    else {
        panic!("expected a clipboard command")
    };
    value
}

fn reject(app: &mut App, row: &Git, command: Menu) {
    assert!(
        app.act(Action::HistoryMenu(row.clone(), command)).is_err(),
        "accepted {command:?} for {row:?}"
    );
    assert!(!app.scm.busy);
}

fn preview(app: &mut App, row: &Git, revision: &str, contents: &str) {
    menu(app, row, Menu::Open);
    assert!(
        app.history_snapshot_open(),
        "{}",
        app.ui.scm.error.get_untracked()
    );
    assert!(
        app.ui
            .snapshot
            .title
            .get_untracked()
            .contains(&revision[..8])
    );
    app.snapshot_navigate("selectAll", true, false);
    assert_eq!(app.merge_selected(), Some(contents));
    app.cmd("closeDiff").unwrap();
}

fn diff(app: &mut App, row: &Git, expected: &str) {
    menu(app, row, Menu::Diff);
    assert!(app.diff_open() && !app.snapshot_open());
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains(expected)),
        "missing {expected} in {:?}",
        app.scm.patch
    );
    app.cmd("closeDiff").unwrap();
}

#[test]
fn commit_changes_use_the_parent_without_replacing_the_pinned_base_or_graph() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "base");
    let base = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("unrelated.txt"), "only in parent change\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "parent"]);
    for dir in ["src", "tests"] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("data.txt"), format!("{dir} content\n")).unwrap();
    }
    git(&root, &["mv", "same.txt", "src/moved.txt"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "organize"]);
    let organized = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["commit", "--allow-empty", "-qm", "empty"]);
    fs::write(root.join("src/data.txt"), "local edit\n").unwrap();
    let before = git(&root, &["status", "--porcelain"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    let id = app.scm.history.as_ref().unwrap().view_id;
    app.scm_action(Git::HistoryPick(id, 3, String::new()))
        .unwrap();
    let organize = target(&app, "organize", "");
    assert_eq!(copied(&app, &organize, Menu::CopyId), organized);
    assert_eq!(copied(&app, &organize, Menu::CopySubject), "organize");
    reject(&mut app, &organize, Menu::Open);
    let empty = target(&app, "empty", "");
    menu(&mut app, &organize, Menu::Expand);
    let moved = target(&app, "moved.txt", "src/moved.txt");
    assert_eq!(
        Path::new(&copied(&app, &moved, Menu::CopyPath)),
        Path::new("src/moved.txt")
    );
    let mut other_action = moved.clone();
    if let Git::HistoryInline { open, .. } = &mut other_action {
        *open = !*open;
    }
    reject(&mut app, &other_action, Menu::Open);
    menu(&mut app, &organize, Menu::Changes);
    assert!(!app.scm.multi.as_ref().unwrap().live());
    assert!(app.ui.scm.title.get_untracked().contains(&organized[..8]));
    let sections = app.ui.scm.sections.get_untracked();
    assert_eq!(sections.len(), 3);
    assert!(
        sections
            .iter()
            .any(|s| s.kind == 'R' && s.path.ends_with("moved.txt"))
    );
    assert!(!sections.iter().any(|s| s.path.contains("unrelated")));
    assert!(
        sections
            .iter()
            .flat_map(|s| &s.lines)
            .any(|line| line.text.contains("+src content"))
    );
    let h = app.scm.history.as_ref().unwrap();
    assert!(h.current.is_none());
    assert_eq!(h.view_id, id);
    assert_eq!(app.comparison_view().base, base);
    assert_eq!(target(&app, "moved.txt", "src/moved.txt"), moved);
    menu(&mut app, &empty, Menu::Changes);
    assert!(!app.diff_open());
    assert!(app.ui.status.get_untracked().contains("No file changes"));
    preview(&mut app, &moved, &organized, "shared\n");
    diff(&mut app, &moved, "rename from same.txt");
    menu(&mut app, &organize, Menu::Collapse);
    reject(&mut app, &moved, Menu::Open);
    menu(&mut app, &organize, Menu::Expand);
    reject(&mut app, &moved, Menu::Diff);
    menu(&mut app, &organize, Menu::Files);
    assert!(app.scm.history.as_ref().unwrap().current.is_some());
    reject(&mut app, &organize, Menu::Changes);
    app.cmd("gitHistoryTree").unwrap();
    let src = target(&app, "src", "");
    assert_eq!(copied(&app, &src, Menu::CopyPath), "src");
    let first = target(&app, "data.txt", "src/data.txt");
    let second = target(&app, "data.txt", "tests/data.txt");
    assert_eq!(
        Path::new(&copied(&app, &second, Menu::CopyPath)),
        Path::new("tests/data.txt")
    );
    assert_ne!(first, second);
    menu(&mut app, &src, Menu::Collapse);
    reject(&mut app, &src, Menu::Collapse);
    reject(&mut app, &first, Menu::Open);
    menu(&mut app, &src, Menu::Diff);
    let sections = app.ui.scm.sections.get_untracked();
    assert_eq!(sections.len(), 2);
    assert!(sections.iter().all(|s| !s.path.contains("tests")));
    app.cmd("closeDiff").unwrap();
    menu(&mut app, &src, Menu::Expand);
    preview(&mut app, &first, &organized, "src content\n");
    preview(&mut app, &second, &organized, "tests content\n");
    diff(&mut app, &first, "+src content");
    app.scm_action(Git::HistoryBack).unwrap();
    reject(&mut app, &first, Menu::Open);
    reject(&mut app, &src, Menu::Diff);
    assert_eq!(app.comparison_view().base, base);
    assert_eq!(git(&root, &["status", "--porcelain"]), before);
}

#[test]
fn root_and_merge_reviews_use_empty_tree_and_first_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "root revision");
    git(&root, &["checkout", "-qb", "topic"]);
    fs::write(root.join("feature.rs"), "feature\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "feature"]);
    git(&root, &["checkout", "-q", "main"]);
    fs::write(root.join("main.rs"), "other\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "on main"]);
    git(&root, &["merge", "--no-ff", "-qm", "merge topic", "topic"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    for (subject, file) in [("root revision", "same.txt"), ("merge topic", "feature.rs")] {
        let entry = target(&app, subject, "");
        menu(&mut app, &entry, Menu::Changes);
        let sections = app.ui.scm.sections.get_untracked();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].kind, 'A');
        assert!(sections[0].path.ends_with(file));
        assert!(app.scm.history.as_ref().unwrap().current.is_none());
        app.cmd("closeDiff").unwrap();
    }
}

#[test]
fn deletion_menu_reads_the_parent_and_cannot_be_replayed_in_an_identical_clone() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = dunce::canonicalize(tmp.path()).unwrap();
    let a = init(&workspace.join("a"), "create");
    let parent = git(&a, &["rev-parse", "HEAD"]);
    git(&a, &["rm", "-q", "same.txt"]);
    git(&a, &["commit", "-qm", "remove"]);
    git(&workspace, &["clone", "-q", "--no-hardlinks", "a", "b"]);
    fs::write(a.join("same.txt"), "untracked replacement\n").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &workspace);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, a);
    let remove = target(&app, "remove", "");
    menu(&mut app, &remove, Menu::Expand);
    let child = target(&app, "same.txt", "same.txt");
    preview(&mut app, &child, &parent, "shared\n");
    diff(&mut app, &child, "-shared");
    menu(&mut app, &remove, Menu::Files);
    let deleted = target(&app, "same.txt", "same.txt");
    preview(&mut app, &deleted, &parent, "shared\n");
    diff(&mut app, &deleted, "-shared");
    app.scm_action(Git::HistoryBack).unwrap();
    let remove = target(&app, "remove", "");
    let child = target(&app, "same.txt", "same.txt");
    // Switch repositories before polling the result of the old menu.
    app.act(Action::HistoryMenu(remove.clone(), Menu::Changes))
        .unwrap();
    choose(&mut app, &workspace.join("b"));
    let current = target(&app, "remove", "");
    menu(&mut app, &current, Menu::Expand);
    reject(&mut app, &remove, Menu::Changes);
    reject(&mut app, &child, Menu::Open);
    assert!(!app.diff_open());
    let current = target(&app, "same.txt", "same.txt");
    preview(&mut app, &current, &parent, "shared\n");
}

#[test]
fn virtual_rows_keep_the_original_commit_and_file_until_the_graph_is_replaced() {
    use super::history_paging_tests::{flush, mounted};
    let tmp = tempfile::tempdir().unwrap();
    let (win, mut app) = mounted(tmp.path());
    let ui = app.ui.scm;
    let scroll = |app: &mut App, row: usize| {
        set(ui.history_position, row as f64 * 48.);
        flush(&win, app);
    };
    scroll(&mut app, 38);
    let revision = target(&app, "revision 84", "");
    menu(&mut app, &revision, Menu::Expand);
    flush(&win, &mut app);
    let child = target(&app, "same.txt", "same.txt");
    let oid = app.scm.history.as_ref().unwrap().commits[42].oid.clone();
    // Recycle the row, append a page and replace the visible file with one
    // of the same name from another commit.
    scroll(&mut app, ui.history_rows.with_untracked(Vec::len));
    assert_eq!(app.scm.history.as_ref().unwrap().commits.len(), 120);
    scroll(&mut app, 78);
    let older = target(&app, "revision 44", "");
    menu(&mut app, &older, Menu::Expand);
    flush(&win, &mut app);
    let later_child = ui
        .history_rows
        .get_untracked()
        .into_iter()
        .find_map(|r| match r.action {
            Action::Scm(g @ Git::HistoryInline { commit: 82, .. }) => Some(g),
            _ => None,
        })
        .expect("second expanded commit");
    diff(&mut app, &later_child, "+value 44");
    scroll(&mut app, 38);
    preview(&mut app, &child, &oid, "value 84\n");
    diff(&mut app, &child, "+value 84");
    app.cmd("gitHistoryCurrent").unwrap();
    settle(&mut app);
    reject(&mut app, &revision, Menu::Files);
    reject(&mut app, &child, Menu::Open);
    assert!(!app.diff_open());
}
