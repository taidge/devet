use super::divergence_tests::{diverged, pair};
use super::*;
use Direction::{Incoming, Outgoing};
use HistoryCommand as Menu;

fn open_graph(win: &WindowApp, root: &Path) -> App {
    let mut app = create(win, root);
    app.cmd("gitHistory").unwrap();
    settle(&mut app);
    app
}

fn view(app: &App) -> u64 {
    app.scm.history.as_ref().unwrap().view_id
}

fn expand(app: &mut App, direction: Direction, expanded: bool) {
    app.act(Action::Scm(Git::RangeExpand(
        view(app),
        direction,
        expanded,
    )))
    .unwrap();
}

fn rows(app: &App) -> Vec<Item> {
    app.ui.scm.history_rows.get_untracked()
}

fn file(app: &App, direction: Direction, name: &str) -> Git {
    rows(app)
        .into_iter()
        .find_map(|row| match row.action {
            Action::Scm(g @ Git::RangeInline { direction: d, .. })
                if d == direction && row.label == name =>
            {
                Some(g)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {direction:?} row for {name}"))
}

fn visible(app: &App, target: &Git) -> bool {
    rows(app)
        .iter()
        .any(|row| matches!(&row.action, Action::Scm(g) if g == target))
}

fn menu(app: &mut App, target: &Git, cmd: Menu) {
    app.act(Action::HistoryMenu(target.clone(), cmd)).unwrap();
    settle(app);
}

fn check_text(app: &mut App, oid: &str, text: &str) {
    assert!(
        app.history_snapshot_open(),
        "{}",
        app.ui.scm.error.get_untracked()
    );
    assert!(app.ui.snapshot.title.get_untracked().contains(&oid[..8]));
    app.snapshot_navigate("selectAll", true, false);
    assert_eq!(app.merge_selected(), Some(text));
    app.cmd("closeDiff").unwrap();
}

fn check_patch(app: &App, removed: &str, added: Option<&str>) {
    assert!(app.diff_open() && !app.snapshot_open());
    let patch = &app.scm.patch;
    assert_eq!(patch.removals, 1, "{patch:?}");
    assert_eq!(patch.additions, usize::from(added.is_some()));
    assert!(
        patch.lines.iter().any(|l| l.text.ends_with(removed)),
        "{patch:?}"
    );
    if let Some(expected) = added {
        assert!(
            patch.lines.iter().any(|l| l.text.ends_with(expected)),
            "{patch:?}"
        );
    }
    assert!(patch.lines.iter().all(|l| l.hunk.is_none()));
}

#[test]
fn both_ranges_and_a_commit_keep_distinct_bases_and_pinned_tips_after_fetch() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, peer) = diverged(tmp.path());
    // Give each branch a second revision of the same path. A commit diff
    // uses its first parent, whereas both ranges start at "shared".
    fs::write(local.join("same.txt"), "local tip\n").unwrap();
    git(&local, &["commit", "-qam", "local tip"]);
    fs::write(peer.join("same.txt"), "peer tip\n").unwrap();
    git(&peer, &["commit", "-qam", "peer tip"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    git(&local, &["fetch", "-q", "origin"]);
    let local_tip = git(&local, &["rev-parse", "HEAD"]);
    let peer_tip = git(&peer, &["rev-parse", "HEAD"]);
    let win = WindowApp::new();
    let mut app = open_graph(&win, &local);
    let id = view(&app);
    let index = app
        .scm
        .history
        .as_ref()
        .unwrap()
        .commits
        .iter()
        .position(|c| c.oid == local_tip)
        .unwrap();
    expand(&mut app, Incoming, true);
    app.scm_action(Git::HistoryExpand(id, index, true)).unwrap();
    expand(&mut app, Outgoing, true);
    assert_eq!(
        rows(&app)
            .iter()
            .filter(
                |row| matches!(row.action, Action::Scm(Git::RangeInlineNote(..)))
                    && row.icon == "loading"
            )
            .count(),
        2
    );
    settle(&mut app);
    let incoming = file(&app, Incoming, "same.txt");
    let outgoing = file(&app, Outgoing, "same.txt");
    let ordinary = rows(&app)
        .into_iter()
        .find_map(|row| match row.action {
            Action::Scm(g @ Git::HistoryInline { commit, .. }) if commit == index => Some(g),
            _ => None,
        })
        .unwrap();
    assert!(matches!(incoming, Git::RangeInline { open: false, .. }));
    fs::write(peer.join("same.txt"), "later fetch\n").unwrap();
    git(&peer, &["commit", "-qam", "later"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    git(&local, &["fetch", "-q", "origin"]);
    assert_ne!(git(&local, &["rev-parse", "origin/main"]), peer_tip);
    fs::write(local.join("same.txt"), "index only\n").unwrap();
    git(&local, &["add", "same.txt"]);
    fs::write(local.join("same.txt"), "unsaved on disk\n").unwrap();
    let before = git(&local, &["diff", "--cached"]);
    app.scm_action(ordinary).unwrap();
    settle(&mut app);
    check_patch(&app, "-local side", Some("+local tip"));
    app.cmd("closeDiff").unwrap();
    menu(&mut app, &outgoing, Menu::Diff);
    check_patch(&app, "-shared", Some("+local tip"));
    menu(&mut app, &outgoing, Menu::Open);
    check_text(&mut app, &local_tip, "local tip\n");
    app.cmd("closeDiff").unwrap();
    app.act(Action::Scm(incoming.clone())).unwrap();
    settle(&mut app);
    check_patch(&app, "-shared", Some("+peer tip"));
    app.cmd("gitHistoryReveal").unwrap();
    app.cmd("gitHistoryOpen").unwrap();
    settle(&mut app);
    check_text(&mut app, &peer_tip, "peer tip\n");
    check_patch(&app, "-shared", Some("+peer tip"));
    assert_eq!(view(&app), id);
    assert!(app.scm.history.as_ref().unwrap().current.is_none());
    assert_eq!(git(&local, &["diff", "--cached"]), before);
    assert_eq!(
        fs::read_to_string(local.join("same.txt")).unwrap(),
        "unsaved on disk\n"
    );
    assert_eq!(git(&local, &["rev-parse", "HEAD"]), local_tip);
}

#[test]
fn deleted_file_uses_merge_base_not_previous_commit_and_pages_expire_on_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, peer) = pair(tmp.path());
    let base = git(&local, &["rev-parse", "HEAD"]);
    git(
        &local,
        &["commit", "--allow-empty", "-qm", "no local file changes"],
    );
    fs::write(peer.join("same.txt"), "intermediate\n").unwrap();
    git(&peer, &["commit", "-qam", "intermediate"]);
    git(&peer, &["rm", "-q", "same.txt"]);
    for i in 0..GROUP_SIZE {
        fs::write(peer.join(format!("z{i:03}.txt")), format!("item {i}\n")).unwrap();
    }
    git(&peer, &["add", "-A"]);
    git(&peer, &["commit", "-qm", "replace"]);
    git(&peer, &["push", "-q", "origin", "main"]);
    git(&local, &["fetch", "-q", "origin"]);
    let tip = git(&peer, &["rev-parse", "HEAD"]);
    let win = WindowApp::new();
    let mut app = open_graph(&win, &local);
    expand(&mut app, Incoming, true);
    expand(&mut app, Outgoing, true);
    settle(&mut app);
    assert!(rows(&app).iter().any(|row| row.icon == "empty"
        && matches!(
            row.action,
            Action::Scm(Git::RangeInlineNote(_, Outgoing, _))
        )));
    let deleted = file(&app, Incoming, "same.txt");
    assert!(matches!(deleted, Git::RangeInline { open: true, .. }));
    // Resolve Copy Path without touching the system clipboard.
    let history_menu::Intent::Copy(path, _) =
        app.history_intent(deleted.clone(), Menu::CopyPath).unwrap()
    else {
        panic!("expected copy path")
    };
    assert_eq!(path, "same.txt");
    app.scm_action(deleted.clone()).unwrap();
    settle(&mut app);
    check_text(&mut app, &base, "shared\n");
    menu(&mut app, &deleted, Menu::Diff);
    check_patch(&app, "-shared", None);
    app.cmd("closeDiff").unwrap();
    let more = rows(&app)
        .into_iter()
        .find_map(|r| match r.action {
            Action::Scm(g @ Git::RangeInlineMore(_, Incoming, _)) => Some(g),
            _ => None,
        })
        .expect("second range page");
    app.scm_action(more.clone()).unwrap();
    let last = GROUP_SIZE - 1;
    let added = file(&app, Incoming, &format!("z{last:03}.txt"));
    menu(&mut app, &added, Menu::Open);
    check_text(&mut app, &tip, &format!("item {last}\n"));
    // The previous generation's blob response must not reopen the preview.
    app.scm_action(deleted.clone()).unwrap();
    expand(&mut app, Incoming, false);
    expand(&mut app, Incoming, true);
    settle(&mut app);
    assert!(!app.diff_open());
    assert!(app.scm_action(more).is_err());
    assert!(app.scm_action(deleted).is_err());
    assert!(app.act(Action::HistoryMenu(added, Menu::Open)).is_err());
}

#[test]
fn hide_and_collapse_invalidate_only_the_requested_group_until_collapse_all() {
    let tmp = tempfile::tempdir().unwrap();
    let (local, _) = diverged(tmp.path());
    let win = WindowApp::new();
    let mut app = open_graph(&win, &local);
    let id = view(&app);
    expand(&mut app, Incoming, true);
    expand(&mut app, Outgoing, true);
    app.scm_action(Git::HistoryExpand(id, 0, true)).unwrap();
    settle(&mut app);
    let normal = rows(&app)
        .into_iter()
        .find_map(|r| match r.action {
            Action::Scm(g @ Git::HistoryInline { .. }) => Some(g),
            _ => None,
        })
        .unwrap();
    let old = file(&app, Incoming, "same.txt");
    let outgoing = file(&app, Outgoing, "same.txt");
    app.cmd("gitToggleIncoming").unwrap();
    assert!(!visible(&app, &old));
    assert!(visible(&app, &normal) && visible(&app, &outgoing));
    assert!(
        app.scm_action(Git::RangeExpand(id, Incoming, true))
            .is_err()
    );
    app.cmd("gitToggleIncoming").unwrap();
    assert!(!visible(&app, &old));
    expand(&mut app, Incoming, true);
    settle(&mut app);
    let new = file(&app, Incoming, "same.txt");
    assert_ne!(old, new);
    assert!(app.scm_action(old).is_err());
    expand(&mut app, Outgoing, false);
    assert!(!visible(&app, &outgoing));
    assert!(visible(&app, &normal) && visible(&app, &new));
    expand(&mut app, Outgoing, true);
    app.cmd("gitCollapseCommits").unwrap();
    settle(&mut app);
    assert!(rows(&app).iter().all(|r| r.depth == 0));
    assert!(app.scm_action(new).is_err());
    assert!(app.scm_action(normal).is_err());
    assert!(app.cmd("gitHistoryReveal").is_err());
    app.cmd("gitHistoryCurrent").unwrap();
    settle(&mut app);
    assert!(
        app.scm_action(Git::RangeExpand(id, Outgoing, true))
            .is_err()
    );
}
