use super::*;
#[path = "merge_block_tests.rs"]
mod blocks;
#[path = "merge_command_tests.rs"]
mod commands;
#[path = "merge_edit_tests.rs"]
mod edits;
#[path = "merge_smart_tests.rs"]
mod smart;
#[path = "merge_snapshot_tests.rs"]
mod snapshots;
#[path = "merge_sync_tests.rs"]
mod synchronized;
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

fn git(root: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let o = cmd
        .current_dir(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=devet@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "-c",
            "core.autocrlf=false",
            "-c",
            "merge.conflictStyle=diff3",
            "-c",
            "rerere.enabled=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(i32::from(args[0] == "merge")),
        "{args:?} {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}
pub(super) fn repo() -> tempfile::TempDir {
    repo_with(|value| format!("start\n{value} 1\ncommon\nmore\nunchanged\n{value} 2\nend\n"))
}
fn repo_with(contents: impl Fn(&str) -> String) -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    let commit = |value: &str| {
        fs::write(root.join("demo.txt"), contents(value)).unwrap();
        git(root, &["add", "demo.txt"]);
        git(root, &["commit", "-qm", value]);
    };
    commit("base");
    git(root, &["checkout", "-qb", "feature"]);
    commit("incoming");
    git(root, &["checkout", "-q", "main"]);
    commit("current");
    git(root, &["merge", "--no-edit", "feature"]);
    temp
}
fn wait(app: &mut App, ready: impl Fn(&App) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        if ready(app) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "{}",
            app.ui.status.get_untracked()
        );
        thread::sleep(Duration::from_millis(8));
    }
}
fn loaded(app: &mut App) {
    app.cmd("scm").unwrap();
    wait(app, |a| a.repository().is_ok_and(|s| !s.changes.is_empty()));
    let change = app.repository().unwrap().changes[0].clone();
    assert_eq!(change.kind, 'U');
    app.scm_action(crate::git::Action::Compare(change)).unwrap();
    wait(app, |a| a.merge.draft.is_some());
    assert_eq!(app.merge.draft.as_ref().unwrap().spans.0.len(), 2);
}

#[test]
fn merge_editor_resolves_two_conflicts_in_one_buffer_transaction() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let original = fs::read_to_string(&path).unwrap();
    let stages = git(&root, &["ls-files", "-u"]);
    let win = WindowApp::new();
    win.renderer().set_viewport(1120, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    app.merge.layout = devet_storage::MergeLayout {
        show_automatic: false,
        show_base: true,
        base_center: true,
        columns: false,
    };
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    loaded(&mut app);
    settle();
    let ui = app.ui.merge;
    let bounds = |node: glory::Cage<Option<glory::render::NodeId>>| {
        let (tx, rx) = mpsc::channel();
        app.scope
            .request(Query::Bounds(node.get_untracked().unwrap()), move |value| {
                if let Ok(QueryValue::Bounds(r)) = value {
                    let _ = tx.send(r);
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    let cols = ui.source_nodes.map(bounds);
    let result = bounds(ui.result_node);
    for (i, col) in cols.iter().enumerate() {
        assert!(
            col.width > 100. && col.height > 70. && col.y + col.height <= result.y + 1.,
            "{col:?} {result:?}"
        );
        if i > 0 {
            assert!(col.x >= cols[i - 1].x + cols[i - 1].width - 1.)
        }
    }
    assert!(result.width > 500. && result.height > 90. && bounds(ui.apply_node).width > 50.);
    assert!(!ui.ready.get_untracked());
    let stale = Action::Merge(app.merge.epoch, "mergeBase");
    app.cmd("mergeCurrent").unwrap();
    app.act(stale).unwrap();
    assert!(app.cmd("mergeApply").is_err());
    assert_eq!(app.merge.draft.as_ref().unwrap().active, 1);
    app.cmd("mergeBoth").unwrap();
    app.cmd("mergeUndo").unwrap();
    assert!(!ui.ready.get_untracked());
    app.cmd("mergeRedo").unwrap();
    app.cmd("mergeIncoming").unwrap();
    settle();
    assert!(ui.ready.get_untracked());
    app.cmd("mergeApply").unwrap();
    wait(&mut app, |a| !a.merge.checking);
    settle();
    assert!(!app.merge_open(), "{}", app.ui.status.get_untracked());
    let expected = "start\ncurrent 1\ncommon\nmore\nunchanged\nincoming 2\nend\n";
    assert_eq!(app.tabs.current().unwrap().disk_text(), expected);
    assert!(app.tabs.current().unwrap().dirty());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(git(&root, &["ls-files", "-u"]), stages);
    let change = app.repository().unwrap().changes[0].clone();
    assert!(app.scm_action(crate::git::Action::Toggle(change)).is_err());
    app.cmd("undo").unwrap();
    assert_eq!(app.tabs.current().unwrap().disk_text(), original);
    app.cmd("redo").unwrap();
    assert_eq!(app.tabs.current().unwrap().disk_text(), expected);
    app.cmd("save").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    assert_eq!(git(&root, &["ls-files", "-u"]), stages);
}

#[test]
fn merge_rejects_outdated_previews_and_late_callbacks() {
    let tmp = repo();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("demo.txt");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    app.cmd("mergeReverse").unwrap();
    app.cmd("mergeNext").unwrap();
    app.cmd("mergeBase").unwrap();
    let last = app.merge.epoch;
    fs::write(&path, "external replacement\n").unwrap();
    app.cmd("mergeApply").unwrap();
    wait(&mut app, |a| !a.merge.checking);
    assert!(app.merge_open());
    assert!(app.tabs.current().is_none());
    assert!(app.ui.status.get_untracked().contains("changed"));
    app.cmd("closeDiff").unwrap();
    app.merge_checked(last + 1, Ok(()));
    app.merge_loaded(last, Err("late".into()));
    assert!(!app.diff_open() && app.tabs.current().is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), "external replacement\n");
}
