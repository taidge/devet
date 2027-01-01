use super::*;

const PREV: &str = "gitPreviousCommitMessage";
const NEXT: &str = "gitNextCommitMessage";

fn staged(dir: &Path) -> PathBuf {
    let root = init(dir, "initial");
    // The workbench starts its own Git subprocess, independent of git()'s
    // per-call identity. Keep overrides inside this disposable repository.
    for (key, value) in [
        ("user.name", "Devet"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.hooksPath", ".git/test-disabled"),
    ] {
        git(&root, &["config", "--local", key, value]);
    }
    fs::write(root.join("same.txt"), "staged\n").unwrap();
    git(&root, &["add", "same.txt"]);
    root
}

fn edit(app: &mut App, value: &str) {
    app.scm_action(Git::Message(value.to_owned())).unwrap();
}

fn input(app: &App) -> String {
    app.ui.scm.message.get_untracked()
}

fn recall(app: &mut App, command: &str, expected: &str) {
    app.cmd(command).unwrap();
    settle(app);
    assert_eq!(app.focus, Focus::Commit);
    assert_eq!(input(app), expected);
}

#[test]
fn only_successful_submissions_enter_history_and_newer_edits_survive() {
    let tmp = tempfile::tempdir().unwrap();
    let root = staged(tmp.path());
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    edit(&mut app, "first submission");
    app.cmd("gitCommit").unwrap();
    // Change the input before handling the worker's successful reply.
    edit(&mut app, "next draft");
    settle(&mut app);
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s"]),
        "first submission"
    );
    assert_eq!(input(&app), "next draft");
    recall(&mut app, PREV, "first submission");
    recall(&mut app, NEXT, "next draft");

    fs::write(root.join("same.txt"), "another change\n").unwrap();
    git(&root, &["add", "same.txt"]);
    app.cmd("gitRefresh").unwrap();
    settle(&mut app);
    // The user reviewed a staged file, but the worker sees a changed index.
    let head = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["reset", "-q", "--", "same.txt"]);
    edit(&mut app, "failed attempt");
    app.cmd("gitCommit").unwrap();
    settle(&mut app);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(input(&app), "failed attempt");
    edit(&mut app, "retry");
    recall(&mut app, PREV, "first submission");
    recall(&mut app, NEXT, "retry");
    git(&root, &["add", "same.txt"]);
    app.cmd("gitRefresh").unwrap();
    settle(&mut app);
    app.cmd("gitCommit").unwrap();
    settle(&mut app);
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "retry");
    assert!(input(&app).is_empty());
    recall(&mut app, PREV, "retry");
    recall(&mut app, PREV, "first submission");
    edit(&mut app, "revised first submission");
    recall(&mut app, PREV, "retry");
    recall(&mut app, NEXT, "revised first submission");
}

#[test]
fn switching_and_clearing_preserve_drafts_and_isolate_history_by_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("work");
    let a = staged(&workspace.join("a"));
    let b = staged(&workspace.join("b"));
    let win = WindowApp::new();
    let mut app = create(&win, &workspace);
    let store = devet_storage::Store::at(tmp.path().join("sessions"));
    app.store = Some(store.clone());
    app.cmd("scm").unwrap();
    settle(&mut app);
    assert!(!app.scm.save_messages);
    assert!(app.save_commit_messages().is_none());
    app.cmd("gitSaveCommitMessages").unwrap();
    assert!(app.scm.save_messages);
    for (root, message, draft) in [(&a, "commit A", "draft A"), (&b, "commit B", "draft B")] {
        choose(&mut app, root);
        recall(&mut app, PREV, "");
        edit(&mut app, message);
        app.cmd("gitCommit").unwrap();
        settle(&mut app);
        assert_eq!(git(root, &["log", "-1", "--format=%s"]), message);
        edit(&mut app, draft);
    }
    choose(&mut app, &a);
    assert_eq!(input(&app), "draft A");
    recall(&mut app, PREV, "commit A");
    // Browsing an old message must not replace either saved draft.
    app.remember();
    let saved = store.load(&workspace).unwrap().git_messages.unwrap();
    assert_eq!(saved[&a], ["commit A", "draft A"]);
    assert_eq!(saved[&b], ["commit B", "draft B"]);
    // Reopen with no editor tabs. Only a discovered worktree may receive
    // its saved input, even when a sibling has its own active draft.
    let next_win = WindowApp::new();
    let mut restored = create(&next_win, &workspace);
    restored.store = Some(store.clone());
    restored.restore(false);
    assert_eq!(input(&restored), "");
    restored.cmd("scm").unwrap();
    settle(&mut restored);
    assert_eq!(input(&restored), "draft A");
    recall(&mut restored, PREV, "commit A");
    choose(&mut restored, &b);
    assert_eq!(input(&restored), "draft B");
    recall(&mut restored, PREV, "commit B");
    recall(&mut restored, NEXT, "draft B");
    recall(&mut app, NEXT, "draft A");
    app.cmd("gitClearCommitMessages").unwrap();
    assert_eq!(input(&app), "draft A");
    recall(&mut app, PREV, "draft A");
    let saved = app.save_commit_messages().unwrap();
    assert_eq!(saved[&a], ["draft A"]);
    assert_eq!(saved[&b], ["commit B", "draft B"]);
    choose(&mut app, &b);
    assert_eq!(input(&app), "draft B");
    app.cmd("gitSaveCommitMessages").unwrap();
    assert!(!app.scm.save_messages);
    assert!(store.load(&workspace).unwrap().git_messages.is_none());
    recall(&mut app, PREV, "commit B");
    recall(&mut app, NEXT, "draft B");
}

fn flush(win: &WindowApp, app: &mut App) {
    for _ in 0..4 {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle(app);
    }
}

fn select(win: &WindowApp, app: &mut App, start: usize, end: usize) {
    app.scope
        .set_input_selection(
            app.ui.scm.commit_node.get_untracked().unwrap(),
            glory::render::TextSelection {
                start,
                end,
                ..Default::default()
            },
        )
        .unwrap();
    flush(win, app);
}

fn check_caret(win: &WindowApp, app: &mut App, expected: usize) {
    let (tx, rx) = std::sync::mpsc::channel();
    app.scope
        .request(
            Query::Selection(app.ui.scm.commit_node.get_untracked().unwrap()),
            move |result| {
                if let Ok(QueryValue::Selection { start, end }) = result {
                    tx.send((start, end)).unwrap();
                }
            },
        )
        .unwrap();
    flush(win, app);
    assert_eq!(rx.try_recv().unwrap(), (expected, expected));
}

#[test]
fn native_history_navigation_honors_utf16_boundaries_selection_and_forced_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let root = staged(tmp.path());
    let win = WindowApp::new();
    win.renderer().set_viewport(1100, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    flush(&win, &mut app);
    app.cmd("scm").unwrap();
    flush(&win, &mut app);
    let saved = "修复🦀";
    let draft = "🦀新草稿";
    edit(&mut app, saved);
    app.cmd("gitCommit").unwrap();
    flush(&win, &mut app);
    edit(&mut app, draft);
    app.focus(Focus::Commit);
    flush(&win, &mut app);
    select(&win, &mut app, 0, 2);
    app.commit_message_key(true, false);
    flush(&win, &mut app);
    assert_eq!(input(&app), draft);
    check_caret(&win, &mut app, 0);
    select(&win, &mut app, 2, 2);
    app.commit_message_key(true, false);
    flush(&win, &mut app);
    assert_eq!(input(&app), draft);
    assert!(app.commit_message_key(true, true));
    flush(&win, &mut app);
    assert_eq!(input(&app), saved);
    check_caret(&win, &mut app, 0);
    app.commit_message_key(false, false);
    flush(&win, &mut app);
    assert_eq!(input(&app), saved);
    let end = saved.encode_utf16().count();
    check_caret(&win, &mut app, end);
    assert!(app.commit_message_key(false, false));
    flush(&win, &mut app);
    assert_eq!(input(&app), draft);
    check_caret(&win, &mut app, draft.encode_utf16().count());
    select(&win, &mut app, 0, 0);
    // A reply to an old selection query cannot overwrite a new edit.
    assert!(app.commit_message_key(true, false));
    edit(&mut app, "新输入");
    flush(&win, &mut app);
    assert_eq!(input(&app), "新输入");
    select(&win, &mut app, 0, 0);
    assert!(app.commit_message_key(true, false));
    flush(&win, &mut app);
    assert_eq!(input(&app), saved);
    app.focus(Focus::Code);
    assert!(!app.commit_message_key(false, true));
}
