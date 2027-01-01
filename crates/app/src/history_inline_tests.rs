//! Exercise the actual graph row actions against temporary Git repositories.
use super::*;

fn view(app: &App) -> u64 {
    app.scm.history.as_ref().unwrap().view_id
}

fn expand(app: &mut App, commit: usize, expanded: bool) {
    app.act(Action::Scm(Git::HistoryExpand(view(app), commit, expanded)))
        .unwrap();
}

fn files(app: &App, index: usize) -> Vec<Git> {
    app.ui
        .scm
        .history_rows
        .get_untracked()
        .into_iter()
        .filter_map(|row| match row.action {
            Action::Scm(action @ Git::HistoryInline { commit, .. }) if commit == index => {
                assert_eq!(row.depth, 1);
                Some(action)
            }
            _ => None,
        })
        .collect()
}

fn note(app: &App, index: usize, icon: &str) -> Item {
    let row = app.ui.scm.history_rows.get_untracked().into_iter().find(|row| {
        matches!(row.action, Action::Scm(Git::HistoryInlineNote(id, commit, _)) if id == view(app) && commit == index)
    }).expect("inline status row");
    assert_eq!(row.icon, icon, "{} {}", row.label, row.detail);
    row
}

fn single(app: &App, index: usize, primary_open: bool) -> Git {
    let actions = files(app, index);
    assert_eq!(actions.len(), 1);
    assert!(
        matches!(actions[0], Git::HistoryInline {view: id, file: 0, open, ..} if id == view(app) && open == primary_open)
    );
    actions.into_iter().next().unwrap()
}

fn click(app: &mut App, action: &Git, full_text: bool) {
    let mut action = action.clone();
    let Git::HistoryInline { open, .. } = &mut action else {
        unreachable!()
    };
    // The secondary button on a file row flips only this field.
    *open = full_text;
    app.act(Action::Scm(action)).unwrap();
    settle(app);
    assert!(app.scm.history.as_ref().unwrap().current.is_none());
    assert!(app.diff_open(), "{}", app.ui.scm.error.get_untracked());
    assert_eq!(app.history_snapshot_open(), full_text);
}

fn snapshot(app: &mut App, action: &Git, oid: &str, text: &str) {
    click(app, action, true);
    assert!(app.ui.snapshot.title.get_untracked().contains(&oid[..8]));
    app.snapshot_navigate("selectAll", true, false);
    assert_eq!(app.merge_selected(), Some(text));
    app.cmd("closeDiff").unwrap();
}

#[test]
fn expanded_commits_open_their_own_files_and_keep_the_details_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "create");
    let created = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("same.txt"), "second version\n").unwrap();
    git(&root, &["commit", "-qam", "modify"]);
    let modified = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["mv", "same.txt", "moved.txt"]);
    git(&root, &["commit", "-qm", "rename"]);
    let renamed = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["rm", "-q", "moved.txt"]);
    git(&root, &["commit", "-qm", "delete"]);
    fs::write(root.join("same.txt"), "untracked\n").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    let id = view(&app);
    expand(&mut app, 3, true);
    expand(&mut app, 2, true);
    settle(&mut app);
    let add = single(&app, 3, true);
    let edit = single(&app, 2, false);
    snapshot(&mut app, &add, &created, "shared\n");
    click(&mut app, &edit, false);
    let patch = &app.scm.patch.lines;
    assert!(patch.iter().any(|l| l.text.contains("-shared")));
    assert!(patch.iter().any(|l| l.text.contains("+second version")));
    assert!(!patch.iter().any(|l| l.text.contains("untracked")));
    snapshot(&mut app, &edit, &modified, "second version\n");
    assert!(app.diff_open() && !app.snapshot_open());
    app.cmd("closeDiff").unwrap();
    // Collapse and reopen before polling the read. The same commit and path
    // are visible again, but the previous expansion no longer owns the blob.
    app.scm_action(add.clone()).unwrap();
    expand(&mut app, 3, false);
    assert!(files(&app, 3).is_empty());
    assert_eq!(single(&app, 2, false), edit);
    expand(&mut app, 3, true);
    settle(&mut app);
    assert_ne!(single(&app, 3, true), add);
    assert!(app.scm_action(add).is_err());
    assert!(!app.diff_open());
    expand(&mut app, 1, true);
    expand(&mut app, 0, true);
    settle(&mut app);
    let rename = single(&app, 1, false);
    let delete = single(&app, 0, true);
    click(&mut app, &rename, false);
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains("rename from same.txt"))
    );
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains("rename to moved.txt"))
    );
    app.cmd("closeDiff").unwrap();
    snapshot(&mut app, &rename, &renamed, "second version\n");
    snapshot(&mut app, &delete, &renamed, "second version\n");
    click(&mut app, &delete, false);
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains("-second version"))
    );
    app.cmd("closeDiff").unwrap();
    assert_eq!(view(&app), id);
    assert_eq!(app.ui.scm.history_graph.get_untracked().len(), 4);
    let rows = app.ui.scm.history_rows.get_untracked();
    let parent = rows
        .iter()
        .position(|r| r.action == Action::Scm(Git::HistoryEntry(id, 2)))
        .unwrap();
    assert!(rows[parent + 1].action == Action::Scm(edit.clone()));
    app.act(rows[parent].action.clone()).unwrap();
    settle(&mut app);
    let h = app.scm.history.as_ref().unwrap();
    assert!(h.current.is_some());
    assert_eq!(h.files[0].kind, 'M');
    assert!(app.scm_action(edit.clone()).is_err());
    app.scm_action(Git::HistoryBack).unwrap();
    assert_ne!(view(&app), id);
    assert_ne!(single(&app, 2, false), edit);
    assert!(app.scm_action(edit).is_err());
    assert_eq!(
        fs::read_to_string(root.join("same.txt")).unwrap(),
        "untracked\n"
    );
    assert_eq!(git(&root, &["status", "--porcelain"]), "?? same.txt");
}

#[test]
fn loading_empty_and_missing_commit_are_distinct_and_late_reads_stay_collapsed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "base");
    git(&root, &["commit", "--allow-empty", "-qm", "empty"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    expand(&mut app, 1, true);
    note(&app, 1, "loading");
    expand(&mut app, 1, false);
    expand(&mut app, 0, true);
    note(&app, 0, "loading");
    settle(&mut app);
    assert_eq!(note(&app, 0, "empty").label, "No file changes");
    assert!(files(&app, 1).is_empty());
    // Model a commit pruned after graph enumeration without deleting objects.
    let commit = &mut app.scm.history.as_mut().unwrap().commits[1];
    commit.oid = "f".repeat(commit.oid.len());
    expand(&mut app, 1, true);
    settle(&mut app);
    assert!(!note(&app, 1, "error").detail.is_empty());
    note(&app, 0, "empty");
    assert!(!app.diff_open());
}

#[test]
fn paging_expanded_files_preserves_graph_indices_and_scrolls_to_the_actual_head_row() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "head on main");
    git(&root, &["checkout", "-qb", "topic"]);
    for i in 0..=GROUP_SIZE {
        fs::write(
            root.join(format!("item-{i:04}.txt")),
            format!("entry {i}\n"),
        )
        .unwrap();
    }
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "many files"]);
    let topic = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "-q", "main"]);
    let win = WindowApp::new();
    win.renderer().set_viewport(1100, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let paint = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    app.cmd("gitHistoryAll").unwrap();
    settle(&mut app);
    assert_eq!(app.scm.history.as_ref().unwrap().commits[0].oid, topic);
    let id = view(&app);
    expand(&mut app, 0, true);
    settle(&mut app);
    assert_eq!(files(&app, 0).len(), GROUP_SIZE);
    let ui = app.ui.scm;
    let more = ui
        .history_rows
        .get_untracked()
        .into_iter()
        .find(|r| matches!(r.action, Action::Scm(Git::HistoryInlineMore(v,0,_)) if v==id))
        .expect("next file page")
        .action;
    app.act(more.clone()).unwrap();
    let actions = files(&app, 0);
    assert_eq!(actions.len(), GROUP_SIZE + 1);
    assert!(
        actions
            .iter()
            .enumerate()
            .all(|(i, a)| matches!(a,Git::HistoryInline {file,open:true,..} if *file==i))
    );
    let rows = ui.history_rows.get_untracked();
    assert!(
        !rows
            .iter()
            .any(|r| matches!(r.action, Action::Scm(Git::HistoryInlineMore(..))))
    );
    assert!(
        rows.iter()
            .position(|r| r.active && r.action == Action::Scm(Git::HistoryEntry(id, 1)))
            .unwrap()
            > GROUP_SIZE
    );
    paint();
    app.cmd("gitHistoryHead").unwrap();
    paint();
    assert!(app.ui.status.get_untracked().starts_with("HEAD · "));
    let (tx, rx) = std::sync::mpsc::channel();
    app.scope
        .request(
            Query::ScrollMetrics(ui.history_node.get_untracked().unwrap()),
            move |reply| {
                if let Ok(QueryValue::ScrollMetrics(m)) = reply {
                    tx.send((m.y, m.viewport_height, m.content_height)).unwrap();
                }
            },
        )
        .unwrap();
    paint();
    let (offset, height, content) = rx.try_recv().unwrap();
    assert!(
        offset > 0. && offset + height >= content - 48.,
        "{offset} {height} {content}"
    );
    snapshot(
        &mut app,
        actions.last().unwrap(),
        &topic,
        &format!("entry {GROUP_SIZE}\n"),
    );
    expand(&mut app, 0, false);
    expand(&mut app, 0, true);
    settle(&mut app);
    assert!(app.act(more).is_err());
}

#[test]
fn worktrees_with_the_same_commit_do_not_share_expansion_or_callbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = dunce::canonicalize(tmp.path()).unwrap();
    let first = init(&workspace.join("a"), "identical");
    git(&workspace, &["clone", "-q", "--no-hardlinks", "a", "b"]);
    let second = workspace.join("b");
    let win = WindowApp::new();
    let mut app = create(&win, &workspace);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, first);
    let original = view(&app);
    expand(&mut app, 0, true);
    settle(&mut app);
    let stale = single(&app, 0, true);
    // Switch while a versioned file read for the same object is in flight.
    app.scm_action(stale.clone()).unwrap();
    choose(&mut app, &second);
    assert!(files(&app, 0).is_empty());
    assert!(
        app.scm_action(Git::HistoryExpand(original, 0, true))
            .is_err()
    );
    expand(&mut app, 0, true);
    settle(&mut app);
    assert!(app.scm_action(stale).is_err());
    assert!(!app.diff_open());
    let current = single(&app, 0, true);
    let oid = git(&second, &["rev-parse", "HEAD"]);
    snapshot(&mut app, &current, &oid, "shared\n");
}
