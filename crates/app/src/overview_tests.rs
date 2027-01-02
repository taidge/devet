use super::*;
use git::overview::{Entry as Kind, Row};
use wingy::keyboard::{Key, ModifiersState as Mods, NamedKey as K};

fn rows(app: &App) -> Vec<Row> {
    app.ui.scm.overview.rows.get_untracked()
}
fn visible(app: &App) -> Vec<PathBuf> {
    rows(app)
        .into_iter()
        .filter(|r| matches!(r.entry, Kind::Repository { visible: true, .. }))
        .map(|r| r.root)
        .collect()
}
fn action(app: &App, root: &Path, file: bool, verb: &'static str) -> Action {
    let index = rows(app)
        .iter()
        .position(|r| {
            r.root == root
                && match r.entry {
                    Kind::Repository { .. } => !file,
                    Kind::File(_) => file,
                    _ => false,
                }
        })
        .unwrap();
    Action::Overview(app.ui.scm.overview.epoch.get_untracked(), index, verb)
}

#[test]
fn same_name_diff_stage_and_drafts_are_bound_to_the_clicked_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    let a = init(&work.join("a/app"), "one");
    let b = init(&work.join("b/app"), "two");
    fs::write(a.join("same.txt"), "first side\n").unwrap();
    fs::write(b.join("same.txt"), "second side\n").unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 780, 1.).unwrap();
    let mut app = create(&win, &work);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.scm_action(Git::Message("first draft".into())).unwrap();
    app.cmd("gitOverview").unwrap();
    settle(&mut app);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    assert_eq!(visible(&app), [a.clone(), b.clone()]);
    let files: Vec<_> = rows(&app)
        .into_iter()
        .filter(|r| matches!(r.entry, Kind::File(_)))
        .map(|r| r.detail)
        .collect();
    assert_eq!(files, ["a/app", "b/app"]);
    let old = action(&app, &a, true, "toggle");
    app.act(action(&app, &b, true, "open")).unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, b);
    assert!(app.ui.scm.title.get_untracked().starts_with("b/app"));
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains("second side"))
    );
    assert!(
        !app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains("first side"))
    );
    assert_eq!(app.ui.scm.message.get_untracked(), "");
    assert!(app.act(old).is_err());
    app.cmd("closeDiff").unwrap();
    assert!(app.focus == Focus::Overview);
    app.cmd("gitOverviewToggle").unwrap();
    assert!(app.git_writing());
    assert!(app.act(action(&app, &a, false, "open")).is_err());
    settle(&mut app);
    assert_eq!(git(&b, &["diff", "--cached", "--name-only"]), "same.txt");
    assert_eq!(git(&a, &["diff", "--cached", "--name-only"]), "");
    assert!(rows(&app).iter().any(|r| r.root == b
        && r.selected
        && matches!(&r.entry,Kind::File(c) if c.group==Group::Staged)));
    app.cmd("gitOverviewToggle").unwrap();
    settle(&mut app);
    assert_eq!(git(&b, &["diff", "--cached", "--name-only"]), "");
    app.act(action(&app, &a, true, "file")).unwrap();
    assert_eq!(
        app.tabs.current().unwrap().path.as_ref(),
        Some(&a.join("same.txt"))
    );
    assert_eq!(app.ui.scm.message.get_untracked(), "first draft");
    assert_eq!(visible(&app).len(), 2);
    app.act(action(&app, &b, false, "manage")).unwrap();
    settle(&mut app);
    assert!(!app.ui.scm.overview.open.get_untracked());
    assert_eq!(app.repository().unwrap().root, b);
    assert!(app.ui.scm.message.get_untracked().is_empty());
}

#[test]
fn overview_range_filter_folding_and_saved_visibility_follow_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    let a = init(&work.join("a"), "one");
    let b = init(&work.join("b"), "two");
    let c = init(&work.join("c"), "three");
    fs::write(b.join("only-b.txt"), "new file").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &work);
    app.store = Some(devet_storage::Store::at(tmp.path().join("sessions")));
    app.cmd("gitOverviewOnly").unwrap();
    settle(&mut app);
    assert_eq!(visible(&app), [a.clone()]);
    assert!(app.cmd("gitOverviewToggle").is_err());
    app.cmd("gitOverviewRangeDown").unwrap();
    settle(&mut app);
    assert_eq!(visible(&app), [a.clone(), b.clone()]);
    app.overview_modifiers(true, false);
    app.act(action(&app, &c, false, "open")).unwrap();
    settle(&mut app);
    assert_eq!(visible(&app).len(), 3);
    app.overview_modifiers(false, false);
    app.act(action(&app, &b, false, "open")).unwrap();
    assert_eq!(visible(&app), [b.clone()]);
    app.overview_modifiers(false, true);
    app.act(action(&app, &c, false, "open")).unwrap();
    app.overview_modifiers(false, false);
    settle(&mut app);
    assert_eq!(visible(&app), [b.clone(), c.clone()]);
    assert_eq!(app.repository().unwrap().root, c);
    let old = action(&app, &b, true, "toggle");
    app.act(action(&app, &b, false, "fold")).unwrap();
    assert_eq!(rows(&app).len(), 3);
    set(app.ui.scm.overview.query, "only-b".into());
    app.act(Action::FieldChanged(Focus::Overview)).unwrap();
    assert!(app.act(old).is_err());
    assert_eq!(rows(&app).len(), 3);
    assert!(rows(&app).iter().all(|r| r.root == b));
    app.cmd("gitOverviewEscape").unwrap();
    assert_eq!(rows(&app).len(), 3);
    app.remember();
    let store = app.store.take().unwrap();
    let mut session = store.load(&work).unwrap();
    assert!(session.git_overview);
    assert_eq!(session.git_visible, [b.clone(), c.clone()]);
    let outsider = init(&tmp.path().join("outside"), "unrelated");
    session.git_visible.push(outsider.clone());
    store.save(&session).unwrap();
    let win2 = WindowApp::new();
    let mut restored = create(&win2, &work);
    restored.store = Some(store);
    restored.restore(false);
    restored.cmd("scm").unwrap();
    settle(&mut restored);
    assert_eq!(visible(&restored), [b.clone(), c.clone()]);
    assert!(rows(&restored).iter().any(|r| r.root == b
        && matches!(
            r.entry,
            Kind::Repository {
                expanded: false,
                ..
            }
        )));
    assert_eq!(restored.repository().unwrap().root, c);
    assert!(!rows(&restored).iter().any(|r| r.root == outsider));
    restored.open(b.join("only-b.txt"), None).unwrap();
    restored.cmd("gitOverviewFile").unwrap();
    settle(&mut restored);
    assert!(
        rows(&restored)
            .iter()
            .any(|r| r.root == b && r.selected && matches!(r.entry, Kind::File(_)))
    );
    restored.cmd("gitOverviewAll").unwrap();
    settle(&mut restored);
    assert_eq!(visible(&restored), [a, b, c]);
}

#[test]
fn deleted_nested_repository_reports_failure_and_cannot_stage_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = init(&tmp.path().join("work"), "one");
    let nested = init(&parent.join("child"), "two");
    fs::write(parent.join("same.txt"), "outer").unwrap();
    fs::write(nested.join("same.txt"), "inner").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &parent);
    app.open(nested.join("same.txt"), None).unwrap();
    app.cmd("gitOverviewFile").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, nested);
    let stale = action(&app, &nested, true, "toggle");
    fs::rename(nested.join(".git"), tmp.path().join("metadata")).unwrap();
    app.cmd("gitRefresh").unwrap();
    let ticket = app.scm.id;
    app.overview_ready(ticket - 1, Default::default());
    assert!(app.scm.busy);
    settle(&mut app);
    assert!(app.ui.scm.overview.open.get_untracked());
    assert!(
        app.ui
            .scm
            .overview
            .message
            .get_untracked()
            .contains("1 unavailable")
    );
    assert!(app.act(stale).is_err());
    assert!(
        rows(&app)
            .iter()
            .any(|r| r.root == parent && matches!(r.entry, Kind::File(_)))
    );
    app.act(action(&app, &parent, false, "open")).unwrap();
    assert_eq!(app.repository().unwrap().root, parent);
    app.cmd("gitRescan").unwrap();
    settle(&mut app);
    assert_eq!(visible(&app), [parent.clone()]);
    assert_eq!(git(&parent, &["diff", "--cached", "--name-only"]), "");
}

#[test]
fn overview_push_and_pull_are_confirmed_only_for_the_active_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let work = root.join("w");
    let a = init(&work.join("a"), "one");
    let b = init(&work.join("b"), "two");
    git(&root, &["init", "-q", "--bare", "-b", "main", "server"]);
    git(
        &b,
        &[
            "remote",
            "add",
            "origin",
            root.join("server").to_str().unwrap(),
        ],
    );
    let win = WindowApp::new();
    let mut app = create(&win, &work);
    app.cmd("gitOverview").unwrap();
    settle(&mut app);
    app.act(action(&app, &b, false, "open")).unwrap();
    app.cmd("gitOverviewAll").unwrap();
    settle(&mut app);
    app.cmd("gitPush").unwrap();
    approve(&mut app, &b);
    git(&root, &["clone", "-q", "server", "peer"]);
    let peer = root.join("peer");
    fs::write(peer.join("same.txt"), "peer update\n").unwrap();
    git(&peer, &["commit", "-qam", "new content"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    app.cmd("gitPull").unwrap();
    approve(&mut app, &b);
    assert_eq!(visible(&app), [a.clone(), b.clone()]);
    assert_eq!(git(&a, &["log", "-1", "--format=%s"]), "one");
    assert_eq!(git(&b, &["log", "-1", "--format=%s"]), "new content");
    assert_eq!(app.repository().unwrap().root, b);
    assert_eq!(git(&a, &["remote"]), "");
    assert!(app.focus == Focus::Overview);
    eprintln!(
        "Overview: selected worktree push and fast-forward verified with both repositories visible"
    );
}

#[test]
fn overview_shortcuts_keep_editing_keys_available_for_search() {
    let key = |k, m| native::overview_key(&Key::Named(k), m, true);
    assert_eq!(key(K::ArrowLeft, Mods::empty()), None);
    assert_eq!(key(K::ArrowLeft, Mods::ALT), Some("gitOverviewLeft"));
    assert_eq!(key(K::Enter, Mods::CONTROL), Some("gitOverviewToggle"));
    assert_eq!(key(K::Enter, Mods::ALT), Some("gitOverviewManage"));
    assert_eq!(key(K::ArrowDown, Mods::SHIFT), Some("gitOverviewRangeDown"));
}

#[test]
fn uncanonicalized_workspace_root_matches_discovered_repository_prefixes() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    fs::create_dir_all(work.join("probe")).unwrap();
    let a = init(&work.join("a/app"), "one");
    let b = init(&work.join("b/app"), "two");
    fs::write(a.join("same.txt"), "first\n").unwrap();
    fs::write(b.join("same.txt"), "second\n").unwrap();

    let non_canonical = work.join("probe").join("..");
    let canonical = dunce::canonicalize(&work).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &non_canonical);
    assert_eq!(app.root, canonical);
    assert_eq!(app.ui.tree_root.get_untracked(), canonical);
    app.folder(non_canonical);
    assert_eq!(app.root, canonical);

    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.cmd("gitOverview").unwrap();
    settle(&mut app);
    let details: Vec<_> = rows(&app)
        .into_iter()
        .filter(|r| matches!(r.entry, Kind::File(_)))
        .map(|r| r.detail)
        .collect();
    assert_eq!(details, ["a/app", "b/app"]);
}
