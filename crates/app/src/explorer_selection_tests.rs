use super::*;
use std::fs;

fn workspace(win: &WindowApp, dir: &tempfile::TempDir) -> App {
    let root = dunce::canonicalize(dir.path()).unwrap();
    for folder in ["a", "b", ".vscode", "configured"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    for file in ["a/1.txt", "a/2.txt", "a/3.txt", "b/1.txt", "open.txt"] {
        fs::write(root.join(file), file).unwrap();
    }
    configure(&root, "both");
    let mut app = create(win, &root);
    app.open(root.join("open.txt"), None).unwrap();
    for name in ["a", "b"] {
        app.act(Action::Toggle(root.join(name))).unwrap();
    }
    app.tree();
    app
}

fn configure(root: &Path, kind: &str) {
    // Force a launch review so that even an incorrect dispatch cannot
    // start a shell from an ordinary, non-ignored selection test.
    let settings = serde_json::json!({
        "terminal.explorerKind": kind,
        "terminal.integrated.cwd": "${workspaceFolder}/configured",
    });
    fs::write(root.join(".vscode/settings.json"), settings.to_string()).unwrap();
}

fn click(app: &mut App, path: &str, toggle: bool, range: bool) {
    let path = app.root.join(path);
    app.act(Action::File(FileAction::Click(path, toggle, range)))
        .unwrap();
}

fn key(app: &mut App, key: &'static str, shift: bool) {
    app.act(Action::File(FileAction::Key(key, false, shift)))
        .unwrap();
}

fn menu(app: &mut App, path: &str) -> Vec<Action> {
    app.act(Action::File(FileAction::Menu(app.root.join(path))))
        .unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "fileActions");
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .map(|r| r.action)
        .collect()
}

fn integrated(actions: &[Action]) -> Action {
    actions
        .iter()
        .find(|a| matches!(a, Action::File(FileAction::Batch(cmd, _)) if cmd == INTEGRATED.0))
        .expect("missing integrated batch command")
        .clone()
}

fn paths(app: &App, names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(|name| app.root.join(name)).collect()
}

fn check_selection(app: &App, names: &[&str]) {
    let expected = paths(app, names);
    assert_eq!(app.files.selection.selected(), expected.as_slice());
    let rows = app.ui.tree.get_untracked();
    assert_eq!(rows.iter().filter(|row| row.active).count(), names.len());
    for row in rows {
        let path = match row.action {
            Action::Open(path, _) | Action::Toggle(path) => path,
            _ => panic!("unexpected tree action"),
        };
        assert_eq!(row.active, expected.contains(&path), "{}", path.display());
    }
}

#[test]
fn modified_clicks_keep_the_active_document_and_keyboard_uses_visible_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = workspace(&win, &tmp);
    let original = app.tabs.active;
    click(&mut app, "b/1.txt", true, false);
    click(&mut app, "a", true, false);
    assert_eq!(app.focus, Focus::Explorer);
    assert_eq!(app.ui.tree_focus.get_untracked(), Some(app.root.join("a")));
    assert!(app.expanded.contains(&app.root.join("a")));
    check_selection(&app, &["b/1.txt", "a"]);
    click(&mut app, "a", true, false);
    check_selection(&app, &["b/1.txt"]);
    assert_eq!(app.tree_context(), paths(&app, &["a"]));

    key(&mut app, "right", false);
    assert_eq!(app.tree_context(), paths(&app, &["a/1.txt"]));
    key(&mut app, "down", true);
    check_selection(&app, &["a/1.txt", "a/2.txt"]);
    click(&mut app, "a/3.txt", false, true);
    check_selection(&app, &["a/1.txt", "a/2.txt", "a/3.txt"]);
    key(&mut app, "up", true);
    check_selection(&app, &["a/1.txt", "a/2.txt"]);
    key(&mut app, "all", false);
    check_selection(&app, &["a/1.txt", "a/2.txt", "a/3.txt"]);
    key(&mut app, "all", false);
    check_selection(&app, &["a", "a/1.txt", "a/2.txt", "a/3.txt"]);
    assert_eq!(app.tabs.active, original);
    assert_eq!(app.tabs.docs.len(), 1);

    click(&mut app, "a", false, false);
    assert!(!app.expanded.contains(&app.root.join("a")));
    check_selection(&app, &["a"]);
    let hidden = FileAction::Click(app.root.join("a/1.txt"), true, false);
    assert!(app.act(Action::File(hidden)).is_err());
    click(&mut app, "b/1.txt", false, true);
    check_selection(&app, &["a", "b", "b/1.txt"]);
    key(&mut app, "escape", false);
    assert_eq!(app.focus, Focus::Code);
    assert!(app.tree_context().is_empty());
    assert_eq!(app.tabs.active, original);
    click(&mut app, "b/1.txt", false, false);
    assert_eq!(app.focus, Focus::Code);
    assert_ne!(app.tabs.active, original);
    check_selection(&app, &["b/1.txt"]);
}

#[test]
fn menu_inside_selection_preserves_click_order_and_outside_restores_single_actions() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = workspace(&win, &tmp);
    click(&mut app, "b/1.txt", true, false);
    click(&mut app, "a/2.txt", true, false);
    let actions = menu(&mut app, "b/1.txt");
    check_selection(&app, &["b/1.txt", "a/2.txt"]);
    let mut commands = actions
        .iter()
        .map(|action| {
            let Action::File(FileAction::Batch(command, serial)) = action else {
                panic!("a multi-selection cannot offer single-file actions");
            };
            assert_eq!(*serial, app.files.serial);
            command.as_str()
        })
        .collect::<Vec<_>>();
    commands.sort_unstable();
    assert_eq!(
        commands,
        [
            "compareSelected",
            "fileCopyPath",
            "fileCopyRelative",
            "openInIntegratedTerminal",
            "openInTerminal"
        ]
    );
    let stale = integrated(&actions);
    app.cmd("dismiss").unwrap();
    assert!(app.act(stale.clone()).is_err());
    let next = menu(&mut app, "b/1.txt");
    assert!(integrated(&next) != stale);
    assert!(app.act(stale).is_err());
    assert!(app.review.is_none());
    app.cmd("dismiss").unwrap();

    let single = menu(&mut app, "a/3.txt");
    check_selection(&app, &["a/3.txt"]);
    assert!(single.iter().all(|row| matches!(row,
        Action::File(FileAction::Request(_, path)) if path == &app.root.join("a/3.txt")
    )));
    assert!(single.iter().any(|row| matches!(row,
        Action::File(FileAction::Request(cmd, _)) if cmd == "fileRename"
    )));
    let all = single
        .into_iter()
        .find(|row| {
            matches!(row,
                Action::File(FileAction::Request(cmd, _)) if cmd == "list.selectAll"
            )
        })
        .unwrap();
    app.act(all).unwrap();
    assert_eq!(app.focus, Focus::Explorer);
    check_selection(&app, &["a/1.txt", "a/2.txt", "a/3.txt"]);
    let action = integrated(&menu(&mut app, "a/2.txt"));
    app.act(action).unwrap();
    cancel_review(&mut app, &["a"]);
}

#[test]
fn copied_paths_use_separate_separator_preferences_without_touching_the_clipboard() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = workspace(&win, &tmp);
    click(&mut app, "b/1.txt", true, false);
    click(&mut app, "a/1.txt", true, false);
    click(&mut app, "a", true, false);
    let selected = app.tree_context();
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    let absolute = selected
        .iter()
        .map(|p| {
            p.display()
                .to_string()
                .replace('/', std::path::MAIN_SEPARATOR_STR)
        })
        .collect::<Vec<_>>()
        .join(newline);
    let relative = ["b/1.txt", "a/1.txt", "a"].join(newline);
    assert_eq!(app.tree_copy_text(&selected, false), absolute);
    assert_eq!(
        app.tree_copy_text(&selected, true),
        relative.replace('/', std::path::MAIN_SEPARATOR_STR)
    );
    let config = serde_json::json!({
        "explorer.copyPathSeparator": "/",
        "explorer.copyRelativePathSeparator": "\\",
    });
    fs::write(app.root.join(".vscode/settings.json"), config.to_string()).unwrap();
    assert_eq!(
        app.tree_copy_text(&selected, false),
        absolute.replace('\\', "/")
    );
    assert_eq!(
        app.tree_copy_text(&selected, true),
        relative.replace('/', "\\")
    );
}

fn cancel_review(app: &mut App, expected: &[&str]) {
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    assert_eq!(app.choice, 0);
    let review = app.ui.review.get_untracked();
    let folders = review
        .lines()
        .skip_while(|line| !line.starts_with("Folder: "))
        .take_while(|line| !line.starts_with("Arguments: "))
        .map(|line| PathBuf::from(line.trim_start_matches("Folder: ").trim()))
        .collect::<Vec<_>>();
    let expected = expected
        .iter()
        .map(|p| {
            if p.is_empty() {
                app.root.clone()
            } else {
                app.root.join(p)
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(folders, expected);
    let id = app.review_id;
    app.act(Action::Review(id, false)).unwrap();
    app.act(Action::Review(id, true)).unwrap();
    assert!(app.review.is_none());
    assert!(!app.any_terminal_visible());
}

#[test]
fn menu_palette_and_direct_commands_respect_tree_focus_and_cancel_the_entire_batch() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = workspace(&win, &tmp);
    click(&mut app, "b/1.txt", true, false);
    click(&mut app, "a/2.txt", true, false);
    click(&mut app, "a", true, false);
    let action = integrated(&menu(&mut app, "a"));
    app.act(action).unwrap();
    cancel_review(&mut app, &["b", "a"]);

    app.focus(Focus::Explorer);
    app.cmd(INTEGRATED.0).unwrap();
    cancel_review(&mut app, &["b", "a"]);

    app.focus(Focus::Explorer);
    app.act(Action::Cmd("commands".into())).unwrap();
    app.act(Action::Filter(
        "Explorer: Open in Integrated Terminal".into(),
    ))
    .unwrap();
    assert!(matches!(
        app.ui.choices.get_untracked().as_slice(),
        [Item { action: Action::Cmd(cmd), .. }] if cmd == INTEGRATED.0
    ));
    app.act(Action::Cmd("choose".into())).unwrap();
    cancel_review(&mut app, &["b", "a"]);

    // The active document was never part of the selected folders.
    app.focus(Focus::Code);
    assert!(app.tree_context().is_empty());
    let current = app.tabs.current().unwrap().path.as_deref();
    assert_eq!(current, Some(app.root.join("open.txt").as_path()));
    app.cmd(INTEGRATED.0).unwrap();
    cancel_review(&mut app, &[""]);
}

#[test]
fn stale_menu_rejects_removed_retyped_or_disallowed_selection_before_launch_review() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = workspace(&win, &tmp);
    click(&mut app, "a/1.txt", true, false);
    click(&mut app, "b/1.txt", true, false);
    let filtered = integrated(&menu(&mut app, "a/1.txt"));
    app.act(Action::Filter("Copy Path".into())).unwrap();
    assert!(app.act(filtered).is_err());
    assert!(app.review.is_none());
    app.cmd("dismiss").unwrap();

    let action = integrated(&menu(&mut app, "a/1.txt"));
    configure(&app.root, "external");
    assert!(app.act(action).is_err());
    assert!(app.review.is_none());
    configure(&app.root, "both");

    // The clicked row remains valid. Invalidating a different selected file
    // must not turn a two-folder action into a partial launch.
    let other = app.root.join("b/1.txt");
    let stale = integrated(&menu(&mut app, "a/1.txt"));
    fs::remove_file(&other).unwrap();
    assert!(app.act(stale).is_err());
    assert!(app.review.is_none());
    fs::write(&other, "replacement").unwrap();
    let stale = integrated(&menu(&mut app, "a/1.txt"));
    fs::remove_file(&other).unwrap();
    fs::create_dir(&other).unwrap();
    assert!(app.act(stale).is_err());
    assert!(app.review.is_none());
    assert!(!app.any_terminal_visible());
}

#[test]
fn explorer_folder_search_uses_ordered_unique_parents_and_replaces_stale_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = workspace(&win, &tmp);
    click(&mut app, "b", true, false);
    click(&mut app, "a/2.txt", true, false);
    click(&mut app, "a/1.txt", true, false);
    let actions = menu(&mut app, "b");
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a,Action::File(FileAction::Batch(c,_)) if c=="compareSelected"))
    );
    let find = actions
        .into_iter()
        .find(
            |a| matches!(a,Action::File(FileAction::Batch(c,_)) if c=="filesExplorer.findInFolder"),
        )
        .unwrap();
    app.act(find.clone()).unwrap();
    assert_eq!(app.panel, "searching");
    assert_eq!(app.focus, Focus::Search);
    assert!(app.ui.batch.details.get_untracked());
    assert_eq!(app.ui.batch.include.get_untracked(), "./b, ./a");
    assert!(app.act(find).is_err());
    app.act(Action::Search(".txt".into())).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    while app.searching {
        app.poll();
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(app.ui.hits.get_untracked().len(), 4);
    app.cmd("explorer").unwrap();
    let _ = menu(&mut app, "open.txt");
    app.cmd("dismiss").unwrap();
    key(&mut app, "findInFolder", true);
    assert_eq!(app.panel, "searching");
    assert_eq!(app.ui.batch.include.get_untracked(), "");
}

#[test]
fn ordered_compare_is_exclusive_to_two_files_and_revalidates_on_click() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = workspace(&win, &tmp);
    click(&mut app, "b/1.txt", true, false);
    click(&mut app, "a/1.txt", true, false);
    let actions = menu(&mut app, "a/1.txt");
    let compare = actions
        .into_iter()
        .find(|a| matches!(a,Action::File(FileAction::Batch(c,_)) if c=="compareSelected"))
        .unwrap();
    let path = app.root.join("a/1.txt");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(app.act(compare).is_err());
    assert!(!app.diff_open());
}
