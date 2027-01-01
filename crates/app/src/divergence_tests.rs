use super::*;
use Direction::{Incoming, Outgoing};

#[test]
fn incoming_node_waits_for_the_common_ancestor_and_uses_the_original_page() {
    use std::{io::Write, process::Stdio};
    let tmp = tempfile::tempdir().unwrap();
    let (local, _) = pair(tmp.path());
    let base = git(&local, &["rev-parse", "HEAD"]);
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    for var in [
        "GIT_DIR",
        "GIT_INDEX_FILE",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(var);
    }
    let mut process = cmd
        .current_dir(&local)
        .args(["fast-import", "--quiet", "--done"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stream = process.stdin.take().unwrap();
    for i in 1..=62 {
        let from = if i == 1 {
            base.clone()
        } else {
            format!(":{}", i - 1)
        };
        writeln!(stream,"commit refs/remotes/origin/main\nmark :{i}\ncommitter Devet <devet@example.invalid> 1700000000 +0000\ndata 3\ntip\nfrom {from}\n").unwrap();
    }
    writeln!(stream, "done").unwrap();
    drop(stream);
    assert!(process.wait().unwrap().success());
    let win = WindowApp::new();
    let mut app = create(&win, &local);
    run(&mut app, "gitHistory");
    assert_eq!(app.scm.history.as_ref().unwrap().commits.len(), 60);
    assert!(nodes(&app).is_empty());
    assert!(app.ui.scm.history_notice.get_untracked().contains("older"));
    let pinned = app.scm.history.as_ref().unwrap().commits[0].oid.clone();
    app.scm_action(Git::HistoryPick(view(&app), 0, String::new()))
        .unwrap();
    git(&local, &["update-ref", "refs/remotes/origin/main", &base]);
    run(&mut app, "gitHistoryHead");
    assert!(app.ui.status.get_untracked().starts_with("HEAD · "));
    assert_eq!(nodes(&app), [Incoming]);
    assert_eq!(app.scm.history.as_ref().unwrap().commits.len(), 63);
    assert_eq!(app.comparison_view().base, pinned);
    assert!(
        app.ui
            .scm
            .history_rows
            .get_untracked()
            .iter()
            .any(|r| r.label == "Incoming Changes · 62")
    );
    app.scm_action(Git::HistoryPick(view(&app), 62, pinned))
        .unwrap();
    settle(&mut app);
    assert_eq!(app.comparison_view().target, base);
    assert_eq!(app.ui.scm.history_notice.get_untracked(), "No file changes");
    app.cmd("gitClearComparison").unwrap();
    run(&mut app, "gitHistory");
    assert!(nodes(&app).is_empty());
}

pub(super) fn pair(temp: &Path) -> (PathBuf, PathBuf) {
    let local = init(&temp.join("work"), "shared");
    git(temp, &["init", "-q", "--bare", "-b", "main", "server"]);
    git(
        &local,
        &[
            "remote",
            "add",
            "origin",
            temp.join("server").to_str().unwrap(),
        ],
    );
    git(&local, &["push", "-qu", "origin", "main"]);
    git(temp, &["clone", "-q", "server", "peer"]);
    (local, temp.join("peer"))
}

pub(super) fn diverged(temp: &Path) -> (PathBuf, PathBuf) {
    let (local, peer) = pair(temp);
    fs::write(local.join("same.txt"), "local side\n").unwrap();
    git(&local, &["commit", "-qam", "local"]);
    fs::write(peer.join("same.txt"), "peer side\n").unwrap();
    fs::write(peer.join("z.txt"), "another remote file\n").unwrap();
    git(&peer, &["add", "z.txt"]);
    git(&peer, &["commit", "-qam", "remote"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    git(&local, &["fetch", "-q", "origin"]);
    (local, peer)
}

fn nodes(app: &App) -> Vec<Direction> {
    app.ui
        .scm
        .history_rows
        .get_untracked()
        .into_iter()
        .filter_map(|row| match row.action {
            Action::Scm(Git::Divergence(_, d)) => Some(d),
            _ => None,
        })
        .collect()
}
fn view(app: &App) -> u64 {
    app.scm.history.as_ref().unwrap().view_id
}
#[path = "history_files_tests.rs"]
mod history_files_tests;
fn run(app: &mut App, cmd: &str) {
    app.cmd(cmd).unwrap();
    settle(app);
}

#[test]
fn graph_anchors_and_range_files_keep_original_tips_while_upstream_moves() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, peer) = diverged(tmp.path());
    let tip = git(&peer, &["rev-parse", "HEAD"]);
    let win = WindowApp::new();
    win.renderer().set_viewport(1080, 750, 1.).unwrap();
    let mut app = create(&win, &local);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    run(&mut app, "gitHistory");
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    assert_eq!(
        nodes(&app),
        [Outgoing, Incoming],
        "{}",
        app.ui.scm.history_notice.get_untracked()
    );
    let rows = app.ui.scm.history_rows.get_untracked();
    assert_eq!(rows.len(), 5);
    for (i, row) in rows.iter().enumerate() {
        if row.icon == "outgoing" {
            assert_eq!(rows[i + 1].label, "local");
        }
        if row.icon == "incoming" {
            assert_eq!(rows[i + 1].label, "shared");
        }
        if let Action::Scm(Git::HistoryEntry(_, index)) = row.action {
            assert_eq!(
                row.label,
                app.scm.history.as_ref().unwrap().commits[index].subject
            );
        }
    }
    assert_eq!(app.ui.scm.history_graph.get_untracked().len(), 3);
    let first = view(&app);
    // Moving both the ref and the worktree must not retarget rendered nodes.
    git(&local, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    fs::write(local.join("same.txt"), "uncommitted change\n").unwrap();
    app.scm_action(Git::Divergence(first, Incoming)).unwrap();
    settle(&mut app);
    assert!(
        app.ui
            .scm
            .history_notice
            .get_untracked()
            .contains(&tip[..8])
    );
    assert_eq!(app.scm.history.as_ref().unwrap().files.len(), 2);
    assert!(app.scm_action(Git::Divergence(first, Outgoing)).is_err());
    let files = view(&app);
    app.scm_action(Git::HistoryOpen(files, 0)).unwrap();
    settle(&mut app);
    assert!(app.history_snapshot_open());
    app.snapshot_navigate("selectAll", true, false);
    assert_eq!(app.merge_selected(), Some("peer side\n"));
    app.cmd("closeDiff").unwrap();
    app.scm_action(Git::HistoryEntry(files, 0)).unwrap();
    settle(&mut app);
    let patch = &app.scm.patch.lines;
    assert!(patch.iter().any(|l| l.text.contains("peer side")));
    assert!(
        !patch
            .iter()
            .any(|l| l.text.contains("uncommitted") || l.text.contains("local side"))
    );
    assert!(patch.iter().all(|l| l.hunk.is_none()));
    run(&mut app, "closeDiff");
    app.scm_action(Git::HistoryAll(files)).unwrap();
    settle(&mut app);
    assert_eq!(app.ui.scm.sections.get_untracked().len(), 2);
    assert!(app.ui.scm.title.get_untracked().contains(&tip[..8]));
    assert!(!app.scm.multi.as_ref().unwrap().live());
    assert!(
        app.ui
            .scm
            .sections
            .get_untracked()
            .iter()
            .any(|s| s.lines.iter().any(|l| l.text.contains("peer side")))
    );
    run(&mut app, "closeDiff");
    app.scm_action(Git::HistoryBack).unwrap();
    assert_eq!(nodes(&app), [Outgoing, Incoming]);
    assert!(app.scm_action(Git::HistoryAll(files)).is_err());
    app.scm_action(Git::Divergence(view(&app), Outgoing))
        .unwrap();
    settle(&mut app);
    app.scm_action(Git::HistoryEntry(view(&app), 0)).unwrap();
    settle(&mut app);
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|l| l.text.contains("local side"))
    );
    run(&mut app, "closeDiff");
    run(&mut app, "gitHistory");
    assert!(nodes(&app).is_empty());
    assert!(
        app.ui
            .scm
            .history_notice
            .get_untracked()
            .contains("Up to date")
    );
    assert!(app.scm_action(Git::Divergence(first, Incoming)).is_err());
}

#[test]
fn direction_filters_toggles_and_explicit_commands_do_not_change_history_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, _) = diverged(tmp.path());
    git(&local, &["tag", "main"]);
    let win = WindowApp::new();
    let mut app = create(&win, &local);
    app.store = Some(devet_storage::Store::at(tmp.path().join("sessions")));
    run(&mut app, "gitHistoryCurrent");
    assert_eq!(nodes(&app), [Outgoing]);
    let old = view(&app);
    run(&mut app, "gitToggleOutgoing");
    assert_eq!(nodes(&app), []);
    assert!(app.scm_action(Git::Divergence(old, Outgoing)).is_err());
    app.remember();
    assert_eq!(
        app.store
            .as_ref()
            .unwrap()
            .load(&local)
            .unwrap()
            .git_hidden_directions,
        [false, true]
    );
    run(&mut app, "gitToggleOutgoing");
    assert_eq!(nodes(&app), [Outgoing]);
    app.scm.filter = Filter::Selected(vec!["refs/remotes/origin/main".into()]);
    run(&mut app, "gitHistory");
    assert_eq!(nodes(&app), [Incoming]);
    app.scm.filter = Filter::Selected(vec!["refs/tags/main".into()]);
    run(&mut app, "gitHistory");
    assert!(nodes(&app).is_empty());
    run(&mut app, "gitOutgoingDiff");
    let base = git(&local, &["rev-parse", "HEAD^"]);
    let target = git(&local, &["rev-parse", "HEAD"]);
    assert_eq!(
        app.ui.scm.history_rows.get_untracked()[0].detail,
        format!("1 file · {:.8} → {:.8}", base, target)
    );
    assert!(
        app.ui
            .scm
            .title
            .get_untracked()
            .contains("Outgoing Changes")
    );
    assert_eq!(app.ui.scm.sections.get_untracked().len(), 1);
    assert!(
        app.ui.scm.sections.get_untracked()[0]
            .lines
            .iter()
            .any(|l| l.text.contains("local side"))
    );
    run(&mut app, "closeDiff");
    app.scm_action(Git::HistoryBack).unwrap();
    assert!(nodes(&app).is_empty());
    assert_eq!(
        app.scm.filter,
        Filter::Selected(vec!["refs/tags/main".into()])
    );
    run(&mut app, "gitIncoming");
    assert_eq!(app.scm.history.as_ref().unwrap().files.len(), 2);
    assert!(
        app.ui.scm.history_rows.get_untracked()[0]
            .detail
            .starts_with("2 files · ")
    );
    app.scm_action(Git::HistoryBack).unwrap();
    run(&mut app, "gitRefs");
    app.act(row(&app, "refs/remotes/origin/main", "open"))
        .unwrap();
    settle(&mut app);
    assert_eq!(nodes(&app), [Incoming]);
}

#[test]
fn fetch_fast_forward_push_and_empty_deltas_refresh_both_graph_directions() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, peer) = pair(tmp.path());
    let win = WindowApp::new();
    let mut app = create(&win, &local);
    run(&mut app, "gitHistory");
    assert!(nodes(&app).is_empty());
    git(&peer, &["commit", "--allow-empty", "-qm", "marker"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    app.cmd("gitFetch").unwrap();
    approve(&mut app, &local);
    assert_eq!(nodes(&app), [Incoming]);
    run(&mut app, "gitIncomingDiff");
    assert!(app.scm.multi.is_none());
    assert!(
        app.ui
            .scm
            .history_notice
            .get_untracked()
            .contains("No file changes")
    );
    app.scm_action(Git::HistoryBack).unwrap();
    let old = view(&app);
    app.cmd("gitPull").unwrap();
    approve(&mut app, &local);
    assert!(nodes(&app).is_empty());
    assert!(app.scm_action(Git::Divergence(old, Incoming)).is_err());
    fs::write(local.join("same.txt"), "publish\n").unwrap();
    git(&local, &["commit", "-qam", "publish"]);
    run(&mut app, "gitRefresh");
    assert_eq!(nodes(&app), [Outgoing]);
    app.cmd("gitPush").unwrap();
    approve(&mut app, &local);
    assert!(nodes(&app).is_empty());
    assert!(
        app.ui
            .scm
            .history_notice
            .get_untracked()
            .contains("Up to date")
    );
    run(&mut app, "gitIncoming");
    assert_eq!(
        app.ui.scm.history_notice.get_untracked(),
        "No incoming changes"
    );
    eprintln!(
        "Git graph: local fetch, empty delta, fast-forward, outgoing change and push verified"
    );
}

#[test]
fn switching_roots_discards_the_pending_comparison_and_rejects_old_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, _) = diverged(tmp.path());
    let second = init(&local.join("nested"), "other");
    let win = WindowApp::new();
    let mut app = create(&win, &local);
    run(&mut app, "gitHistory");
    let old = view(&app);
    app.scm_action(Git::Divergence(old, Incoming)).unwrap();
    choose(&mut app, &second);
    assert!(nodes(&app).is_empty());
    assert!(
        app.ui
            .scm
            .history_notice
            .get_untracked()
            .contains("No upstream")
    );
    assert!(app.scm_action(Git::Divergence(old, Outgoing)).is_err());
    assert!(!app.diff_open());
    choose(&mut app, &local);
    let old = view(&app);
    app.scm_action(Git::Divergence(old, Incoming)).unwrap();
    app.scm_action(Git::HistoryBack).unwrap();
    settle(&mut app);
    assert!(app.scm.history.as_ref().unwrap().files.is_empty());
    assert_eq!(nodes(&app), [Outgoing, Incoming]);
}
