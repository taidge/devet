use super::*;
#[path = "commit_input_tests.rs"]
mod commit_input_tests;
#[path = "compare_actions_tests.rs"]
mod compare_actions_tests;
#[path = "divergence_tests.rs"]
mod divergence_tests;
#[path = "history_branch_tests.rs"]
mod history_branch_tests;
#[path = "history_inline_tests.rs"]
mod history_inline_tests;
#[path = "history_menu_tests.rs"]
mod history_menu_tests;
#[path = "history_open_tests.rs"]
mod history_open_tests;
#[path = "history_paging_tests.rs"]
mod history_paging_tests;
#[path = "overview_tests.rs"]
mod overview_tests;
#[path = "range_inline_tests.rs"]
mod range_inline_tests;
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    for k in [
        "GIT_DIR",
        "GIT_INDEX_FILE",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(k);
    }
    let res = cmd
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Devet",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=.git/test-disabled",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&res.stderr)
    );
    String::from_utf8(res.stdout).unwrap().trim().to_owned()
}

pub(in crate::app) fn init(root: &Path, title: &str) -> PathBuf {
    fs::create_dir_all(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join("same.txt"), "shared\n").unwrap();
    git(root, &["add", "same.txt"]);
    git(root, &["commit", "-qm", title]);
    dunce::canonicalize(root).unwrap()
}

pub(in crate::app) fn settle(app: &mut App) {
    let since = Instant::now();
    loop {
        app.poll();
        if !app.scm.busy && app.scm.section_read.is_none() && !app.history_children_busy() {
            break;
        }
        assert!(
            since.elapsed() < Duration::from_secs(30),
            "Git timed out · {}",
            app.ui.scm.summary.get_untracked()
        );
        thread::sleep(Duration::from_millis(8));
    }
}

pub(in crate::app) fn choose(app: &mut App, root: &Path) {
    app.act(Action::Repository(app.scm.epoch, root.to_owned()))
        .unwrap();
    settle(app);
    assert_eq!(app.repository().unwrap().root, root);
}

#[test]
fn collapse_all_invalidates_queued_and_pending_children_and_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(tmp.path(), "first");
    fs::write(root.join("same.txt"), "v2\n").unwrap();
    git(&root, &["commit", "-qam", "second"]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    let id = app.scm.history.as_ref().unwrap().view_id;
    let expand = |app: &mut App, i| {
        app.act(Action::Scm(Git::HistoryExpand(id, i, true)))
            .unwrap()
    };
    expand(&mut app, 0);
    expand(&mut app, 1);
    assert!(app.history_children_busy());
    app.cmd("gitCollapseCommits").unwrap();
    expand(&mut app, 0);
    settle(&mut app);
    let rows = app.ui.scm.history_rows.get_untracked();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].icon, "M");
    app.act(rows[1].action.clone()).unwrap();
    settle(&mut app);
    app.cmd("gitHistoryReveal").unwrap();
    app.cmd("gitHistoryOpen").unwrap();
    app.cmd("gitCollapseCommits").unwrap();
    settle(&mut app);
    assert!(!app.history_snapshot_open());
    assert!(app.diff_open());
    assert!(app.act(rows[1].action.clone()).is_err());
    assert!(app.cmd("gitHistoryReveal").is_err());
    expand(&mut app, 1);
    app.cmd("gitHistoryCurrent").unwrap();
    settle(&mut app);
    assert_eq!(app.ui.scm.history_rows.get_untracked().len(), 2);
    assert!(app.scm_action(Git::HistoryExpand(id, 1, true)).is_err());
}

fn row(app: &App, id: &str, verb: &'static str) -> Action {
    Action::Artifact(
        app.ui.scm.artifacts.epoch.get_untracked(),
        id.to_owned(),
        verb,
    )
}

#[test]
fn artifact_browser_pins_exact_refs_and_rejects_moved_and_closed_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = init(&tmp.path().join("repo"), "base");
    let base = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["tag", "-a", "release/v1", "-m", "stable"]);
    git(&root, &["commit", "--allow-empty", "-qm", "tip"]);
    git(&root, &["branch", "release/v1"]);
    let win = WindowApp::new();
    win.renderer().set_viewport(1100, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitRefs").unwrap();
    settle(&mut app);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let ui = app.ui.scm.artifacts;
    assert!(ui.open.get_untracked());
    assert!(app.focus == Focus::Refs);
    let tag = "refs/tags/release/v1";
    let branch = "refs/heads/release/v1";
    assert!(app.act(row(&app, tag, "switch")).is_err());
    set(ui.query, "tags v1".into());
    app.act(Action::FieldChanged(Focus::Refs)).unwrap();
    assert_eq!(app.scm.refs.trees[&root].selected().unwrap().id, tag);
    app.cmd("gitRefsOpen").unwrap();
    settle(&mut app);
    assert_eq!(app.scm.filter, Filter::Selected(vec![tag.to_owned()]));
    let commits = &app.scm.history.as_ref().unwrap().commits;
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].oid, base);
    assert!(!ui.open.get_untracked());
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    app.cmd("gitRefs").unwrap();
    settle(&mut app);
    app.cmd("gitRefsEscape").unwrap();
    assert!(ui.query.get_untracked().is_empty());
    let stale = row(&app, branch, "open");
    git(&root, &["update-ref", branch, &base]);
    app.act(stale.clone()).unwrap();
    settle(&mut app);
    assert!(app.ui.status.get_untracked().contains("changed"));
    assert!(app.scm.history.is_none());
    assert!(app.act(stale).is_err());
    app.act(row(&app, branch, "open")).unwrap();
    app.cmd("gitRefsClose").unwrap();
    settle(&mut app);
    assert!(!ui.open.get_untracked() && app.scm.history.is_none());
    assert_eq!(app.scm.filter, Filter::Selected(vec![tag.to_owned()]));
}

#[test]
fn artifact_refresh_and_switch_keep_repository_navigation_and_confirmations_isolated() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("work");
    let a = init(&workspace.join("a"), "one");
    let b = init(&workspace.join("b"), "two");
    for root in [&a, &b] {
        git(root, &["branch", "feature/nav"]);
    }
    let win = WindowApp::new();
    let mut app = create(&win, &workspace);
    app.cmd("gitRefsCollapse").unwrap();
    settle(&mut app);
    let ui = app.ui.scm.artifacts;
    assert!(
        ui.rows
            .get_untracked()
            .iter()
            .all(|r| r.expanded == Some(false))
    );
    app.cmd("gitRefsReveal").unwrap();
    assert!(
        ui.rows
            .get_untracked()
            .iter()
            .any(|r| r.current && r.selected)
    );
    set(ui.query, "feature/nav".into());
    app.act(Action::FieldChanged(Focus::Refs)).unwrap();
    let branch = "refs/heads/feature/nav";
    let stale = row(&app, branch, "switch");
    choose(&mut app, &b);
    assert_eq!(ui.query.get_untracked(), "");
    assert!(app.act(stale).is_err());
    app.act(row(&app, branch, "select")).unwrap();
    app.cmd("gitRefsSwitch").unwrap();
    settle(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "review");
    assert_eq!(git(&b, &["branch", "--show-current"]), "main");
    app.act(Action::Review(app.review_id, false)).unwrap();
    assert!(app.focus == Focus::Refs);
    app.cmd("gitRefsSwitch").unwrap();
    approve(&mut app, &b);
    assert_eq!(app.repository().unwrap().branch, "feature/nav");
    assert!(app.scm.refs.trees[&b].artifact(branch).unwrap().current);
    choose(&mut app, &a);
    assert_eq!(ui.query.get_untracked(), "feature/nav");
    assert_eq!(app.repository().unwrap().branch, "main");
    assert_eq!(app.scm.refs.trees[&a].selected().unwrap().id, branch);
    app.cmd("gitRefsSwitch").unwrap();
    app.cmd("gitRefsClose").unwrap();
    settle(&mut app);
    assert!(app.ui.palette.get_untracked().is_empty() && app.review.is_none());
    assert_eq!(app.repository().unwrap().branch, "main");
}

#[test]
fn artifact_keyboard_keeps_filter_caret_and_switch_separate() {
    use wingy::keyboard::{Key, ModifiersState as Mods, NamedKey as K};
    let command = |key, mods, query| native::artifact_key(&Key::Named(key), mods, query);
    assert_eq!(command(K::ArrowRight, Mods::empty(), true), None);
    assert_eq!(
        command(K::ArrowRight, Mods::ALT, true),
        Some("gitRefsRight")
    );
    assert_eq!(
        command(K::ArrowLeft, Mods::empty(), false),
        Some("gitRefsLeft")
    );
    assert_eq!(command(K::Enter, Mods::empty(), true), Some("gitRefsOpen"));
    assert_eq!(
        command(K::Enter, Mods::CONTROL, true),
        Some("gitRefsSwitch")
    );
    assert_eq!(
        command(K::Escape, Mods::empty(), false),
        Some("gitRefsEscape")
    );
}

#[test]
fn identical_names_and_index_entries_keep_changes_history_and_drafts_separate() {
    let temp = tempfile::tempdir().unwrap();
    let top = dunce::canonicalize(temp.path()).unwrap();
    let workspace = top.join("workspace");
    let first = init(&workspace.join("a/tools"), "first");
    let second = init(&workspace.join("b/tools"), "second");
    for dir in [&first, &second] {
        fs::write(dir.join("same.txt"), "modified\n").unwrap();
    }
    let window = WindowApp::new();
    window.renderer().set_viewport(1100, 760, 1.).unwrap();
    let mut app = create(&window, &workspace);
    window
        .mount(ui::workbench(app.ui, app.bus.clone()))
        .unwrap();
    app.store = Some(devet_storage::Store::at(top.join("sessions")));
    app.cmd("scm").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, first);
    let old = app.repository().unwrap().changes[0].clone();
    app.scm_action(Git::Message("private draft".into()))
        .unwrap();
    app.scm_action(Git::Compare(old.clone())).unwrap();
    settle(&mut app);
    assert!(app.diff_open());
    app.scm.filter = Filter::Current;
    let epoch = app.scm.epoch;
    app.cmd("gitRepositories").unwrap();
    app.act(Action::Filter("b/tools main".into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    app.act(Action::Cmd("choose".into())).unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, second);
    assert!(!app.diff_open());
    assert!(app.ui.scm.message.get_untracked().is_empty());
    assert_eq!(app.scm.filter, Filter::All);
    assert!(app.select_repository(epoch, &first).is_err());
    assert!(app.scm_action(Git::Toggle(old.clone())).is_err());
    assert!(git::run_at(0, &second, Job::Toggle(old)).result.is_err());
    let change = app.repository().unwrap().changes[0].clone();
    app.scm_action(Git::Toggle(change)).unwrap();
    assert!(app.select_repository(app.scm.epoch, &first).is_err());
    settle(&mut app);
    assert_eq!(git(&first, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(
        git(&second, &["diff", "--cached", "--name-only"]),
        "same.txt"
    );
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    assert_eq!(
        app.scm.history.as_ref().unwrap().commits[0].subject,
        "second"
    );
    let old_view = app.scm.history.as_ref().unwrap().view_id;
    let late = git::run_at(app.scm.id, &second, Job::Refresh);
    choose(&mut app, &first);
    app.scm_event(late);
    assert_eq!(app.repository().unwrap().root, first);
    assert!(app.scm_action(Git::HistoryEntry(old_view, 0)).is_err());
    assert_eq!(
        app.scm.history.as_ref().unwrap().commits[0].subject,
        "first"
    );
    assert_eq!(app.ui.scm.message.get_untracked(), "private draft");
    assert_eq!(app.scm.filter, Filter::Current);
    app.open(second.join("same.txt"), None).unwrap();
    app.cmd("gitFileRepository").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, second);
    app.cmd("gitSortRepositories").unwrap();
    app.remember();
    let stored = app.store.as_ref().unwrap().load(&workspace).unwrap();
    assert_eq!(stored.git_repository.as_ref(), Some(&second));
    assert_eq!(stored.git_history.get(&first), Some(&Vec::<String>::new()));
    assert!(stored.git_sort_name);
    window
        .app()
        .settle(glory::App::DEFAULT_SETTLE_PASSES)
        .unwrap();
    let win = WindowApp::new();
    let mut restored = create(&win, &workspace);
    restored.store = app.store.take();
    restored.cmd("scm").unwrap();
    restored.restore(false);
    settle(&mut restored);
    assert_eq!(restored.repository().unwrap().root, second);
    assert!(restored.scm.by_name);
    choose(&mut restored, &first);
    assert_eq!(restored.scm.filter, Filter::Current);
    assert!(restored.ui.scm.message.get_untracked().is_empty());
}

#[test]
fn disappearing_nested_worktree_cannot_redirect_a_stage_to_its_parent() {
    let temp = tempfile::tempdir().unwrap();
    let parent = init(&temp.path().join("parent"), "parent");
    let child = init(&parent.join("child"), "child");
    fs::write(child.join("other.txt"), "untracked").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &parent);
    app.cmd("scm").unwrap();
    settle(&mut app);
    choose(&mut app, &child);
    let change = app.repository().unwrap().changes[0].clone();
    let epoch = app.scm.epoch;
    fs::rename(child.join(".git"), temp.path().join("saved-metadata")).unwrap();
    assert!(git::run_at(1, &child, Job::Toggle(change)).result.is_err());
    assert_eq!(git(&parent, &["diff", "--cached", "--name-only"]), "");
    app.cmd("gitRescan").unwrap();
    settle(&mut app);
    assert_eq!(app.repository().unwrap().root, parent);
    assert!(app.select_repository(epoch, &child).is_err());
    assert!(app.select_repository(app.scm.epoch, &child).is_err());
    assert!(app.select_repository(app.scm.epoch, temp.path()).is_err());
}

fn tree_action(app: &mut App, group: Group, path: &str, op: &'static str) -> Result<(), String> {
    app.act(Action::ScmTree(app.scm.tree_epoch, group, path.into(), op))
}

#[test]
fn folder_diff_and_review_are_group_scoped_and_cannot_replay() {
    let temp = tempfile::tempdir().unwrap();
    let root = init(&temp.path().join("project"), "base");
    fs::create_dir_all(root.join("src/pkg")).unwrap();
    for path in ["src/pkg/a.rs", "src/pkg/b.rs", "other.rs"] {
        fs::write(root.join(path), "original\n").unwrap();
    }
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "tracked"]);
    for path in [
        "src/pkg/a.rs",
        "src/pkg/b.rs",
        "other.rs",
        "src/pkg/untracked.rs",
    ] {
        fs::write(root.join(path), "changed\n").unwrap();
    }
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.cmd("gitTree").unwrap();
    settle(&mut app);
    let stale = app.scm.tree_epoch;
    tree_action(&mut app, Group::Changes, "src/pkg", "toggle").unwrap();
    assert!(
        app.act(Action::ScmTree(
            stale,
            Group::Changes,
            "src/pkg".into(),
            "stage"
        ))
        .is_err()
    );
    tree_action(&mut app, Group::Changes, "src/pkg", "diff").unwrap();
    settle(&mut app);
    let sections = app.ui.scm.sections.get_untracked();
    assert_eq!(
        sections.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
        ["src/pkg/a.rs", "src/pkg/b.rs"]
    );
    assert!(
        sections
            .iter()
            .all(|s| s.lines.iter().any(|l| l.style == "added"))
    );
    tree_action(&mut app, Group::Changes, "src/pkg", "stage").unwrap();
    assert!(app.ui.review.get_untracked().contains("2 files"));
    app.act(Action::Review(app.review_id, false)).unwrap();
    assert_eq!(git(&root, &["diff", "--cached", "--name-only"]), "");
    tree_action(&mut app, Group::Changes, "src/pkg", "stage").unwrap();
    approve(&mut app, &root);
    assert!(!app.diff_open());
    assert_eq!(
        git(&root, &["diff", "--cached", "--name-only"]),
        "src/pkg/a.rs\nsrc/pkg/b.rs"
    );
    assert_eq!(
        app.ui.scm.counts[Group::Changes as usize].get_untracked(),
        1
    );
    assert_eq!(
        app.ui.scm.counts[Group::Untracked as usize].get_untracked(),
        1
    );
    tree_action(&mut app, Group::Staged, "src/pkg", "stage").unwrap();
    approve(&mut app, &root);
    assert_eq!(git(&root, &["diff", "--cached", "--name-only"]), "");
    tree_action(&mut app, Group::Untracked, "", "diff").unwrap();
    settle(&mut app);
    let sections = app.ui.scm.sections.get_untracked();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].path, "src/pkg/untracked.rs");
    eprintln!(
        "SCM tree verified scoped diffs, folder stage cancellation and confirmed stage/unstage"
    );
}

#[test]
fn reveal_loads_the_right_page_and_restores_worktree_specific_folders() {
    use git::tree::{Entry, PAGE, Sort};
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("work");
    let first = init(&workspace.join("a"), "first");
    let second = init(&workspace.join("b"), "second");
    for root in [&first, &second] {
        fs::create_dir_all(root.join("src/lib")).unwrap();
        fs::write(root.join("src/lib/z.txt"), "new").unwrap();
    }
    for n in 0..PAGE + 1 {
        fs::write(second.join(format!("src/lib/f{n}.txt")), "x").unwrap();
    }
    fs::write(second.join("same.txt"), "working").unwrap();
    let window = WindowApp::new();
    window.renderer().set_viewport(1100, 780, 1.).unwrap();
    let mut app = create(&window, &workspace);
    window
        .mount(ui::workbench(app.ui, app.bus.clone()))
        .unwrap();
    app.store = Some(devet_storage::Store::at(temp.path().join("session")));
    app.cmd("scm").unwrap();
    settle(&mut app);
    app.cmd("gitSortStatus").unwrap();
    app.cmd("gitTree").unwrap();
    let group = Group::Untracked;
    tree_action(&mut app, group, "src/lib", "toggle").unwrap();
    assert_eq!(app.scm.tree.page(group).rows.len(), 1);
    choose(&mut app, &second);
    assert!(app.scm.tree.page(group).more);
    assert_eq!(app.scm.tree.page(group).rows.len(), PAGE);
    tree_action(&mut app, group, "", "more").unwrap();
    assert!(!app.scm.tree.page(group).more);
    app.cmd("gitCollapseFolders").unwrap();
    tree_action(&mut app, group, "", "toggle").unwrap();
    assert!(app.scm.tree.page(group).collapsed);
    app.cmd("gitCompactFolders").unwrap();
    app.remember();
    let restored_window = WindowApp::new();
    restored_window
        .renderer()
        .set_viewport(1180, 800, 1.)
        .unwrap();
    let mut restored = create(&restored_window, &workspace);
    restored_window
        .mount(ui::workbench(restored.ui, restored.bus.clone()))
        .unwrap();
    restored.store = app.store.take();
    restored.cmd("scm").unwrap();
    restored.restore(false);
    settle(&mut restored);
    assert_eq!(restored.repository().unwrap().root, second);
    assert!(restored.scm.mode.tree && !restored.scm.mode.compact);
    assert_eq!(restored.scm.mode.sort, Sort::Status);
    assert!(restored.scm.tree.page(group).collapsed);
    choose(&mut restored, &first);
    restored.cmd("gitCompactFolders").unwrap();
    assert_eq!(restored.scm.tree.page(group).rows.len(), 1);
    restored.open(second.join("src/lib/z.txt"), None).unwrap();
    restored_window
        .app()
        .settle(glory::App::DEFAULT_SETTLE_PASSES)
        .unwrap();
    restored.cmd("gitRevealChange").unwrap();
    settle(&mut restored);
    restored_window
        .app()
        .settle(glory::App::DEFAULT_SETTLE_PASSES)
        .unwrap();
    assert_eq!(restored.repository().unwrap().root, second);
    let page = restored.scm.tree.page(group);
    assert!(!page.more && !page.collapsed && page.rows.len() > PAGE);
    assert!(page.rows.last().is_some_and(
        |r| r.active && matches!(&r.entry,Entry::File(c) if c.path==Path::new("src/lib/z.txt"))
    ));
    assert_eq!(page.total, PAGE + 2);
    assert_eq!(restored.ui.scm.counts[1].get_untracked(), 1);
    eprintln!(
        "SCM active file revealed across repositories after restoring folder collapse and {} rows",
        page.rows.len()
    );
}

pub(super) fn approve(app: &mut App, root: &Path) {
    settle(app);
    let text = app.ui.review.get_untracked();
    assert_eq!(
        app.ui.palette.get_untracked(),
        "review",
        "{} {}",
        app.ui.status.get_untracked(),
        app.ui.scm.error.get_untracked()
    );
    assert!(text.contains(root.to_str().unwrap()), "{text}");
    app.act(Action::Review(app.review_id, true)).unwrap();
    settle(app);
    assert_eq!(app.ui.scm.error.get_untracked(), "");
}

#[test]
fn publish_fetch_and_fast_forward_use_only_the_confirmed_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let work = root.join("dev");
    let a = init(&work.join("a"), "first");
    let b = init(&work.join("b"), "second");
    let original = git(&a, &["rev-parse", "HEAD"]);
    for (dir, name) in [(&a, "origin-a"), (&b, "origin-b")] {
        git(&root, &["init", "--bare", "-q", "-b", "main", name]);
        git(
            dir,
            &["remote", "add", "origin", root.join(name).to_str().unwrap()],
        );
    }
    let win = WindowApp::new();
    let mut app = create(&win, &work);
    app.cmd("gitRefs").unwrap();
    settle(&mut app);
    choose(&mut app, &b);
    app.cmd("gitPush").unwrap();
    approve(&mut app, &b);
    assert_eq!(app.repository().unwrap().upstream, "origin/main");
    let remote_tip = |app: &App| {
        app.scm.refs.trees[&b]
            .artifact("refs/remotes/origin/main")
            .unwrap()
            .reference
            .oid
            .clone()
    };
    assert_eq!(remote_tip(&app), git(&b, &["rev-parse", "HEAD"]));
    assert!(git(&root.join("origin-a"), &["branch", "--list"]).is_empty());
    git(&root, &["clone", "-q", "origin-b", "other"]);
    let peer = root.join("other");
    fs::write(peer.join("same.txt"), "remote update\n").unwrap();
    git(&peer, &["commit", "-qam", "upstream"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    app.open(b.join("same.txt"), None).unwrap();
    app.cmd("gitFetch").unwrap();
    approve(&mut app, &b);
    assert_eq!(app.repository().unwrap().behind, 1);
    assert_eq!(remote_tip(&app), git(&peer, &["rev-parse", "HEAD"]));
    app.cmd("gitPull").unwrap();
    approve(&mut app, &b);
    assert_eq!(app.repository().unwrap().behind, 0);
    assert_eq!(
        remote_tip(&app),
        app.scm.refs.trees[&b]
            .artifact("refs/heads/main")
            .unwrap()
            .reference
            .oid
    );
    assert_eq!(app.tabs.current().unwrap().text, "remote update\n");
    app.cmd("gitCreate").unwrap();
    app.act(Action::Filter("work".into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    approve(&mut app, &b);
    assert_eq!(app.repository().unwrap().branch, "work");
    assert!(
        app.scm.refs.trees[&b]
            .artifact("refs/heads/work")
            .unwrap()
            .current
    );
    choose(&mut app, &a);
    assert_eq!(app.repository().unwrap().branch, "main");
    assert_eq!(git(&a, &["rev-parse", "HEAD"]), original);
    assert_eq!(git(&a, &["branch", "--list", "work"]), "");
    assert!(git(&root.join("origin-a"), &["branch", "--list"]).is_empty());
    eprintln!(
        "Multi-repository Git: local publish, fetch, fast-forward, open buffer reload and branch creation isolated"
    );
}
