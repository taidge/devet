use super::*;
use glory::render::{Event, NodeId};
use std::{io::Write, process::Stdio};

const TOTAL: usize = 127;

pub(super) fn mounted(dir: &Path) -> (WindowApp, App) {
    let root = init(dir, "initial");
    let mut parent = git(&root, &["rev-parse", "HEAD"]);
    let mut command = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    for name in [
        "GIT_DIR",
        "GIT_INDEX_FILE",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(name);
    }
    let mut importer = command
        .current_dir(&root)
        .args(["fast-import", "--quiet", "--done"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = importer.stdin.take().unwrap();
    for i in 1..TOTAL {
        let subject = format!("revision {i}");
        // Leave the last tree identical to the index created by init().
        let contents = if i + 1 == TOTAL {
            "shared\n".to_owned()
        } else {
            format!("value {i}\n")
        };
        writeln!(input, "commit refs/heads/main\nmark :{i}").unwrap();
        writeln!(
            input,
            "committer Devet <devet@example.invalid> 1700000000 +0000"
        )
        .unwrap();
        writeln!(input, "data {}\n{subject}\nfrom {parent}", subject.len()).unwrap();
        writeln!(
            input,
            "M 100644 inline same.txt\ndata {}\n{contents}",
            contents.len()
        )
        .unwrap();
        parent = format!(":{i}");
    }
    writeln!(input, "done").unwrap();
    drop(input);
    assert!(importer.wait().unwrap().success());
    let win = WindowApp::new();
    win.renderer().set_viewport(1100, 760, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("gitHistory").unwrap();
    flush(&win, &mut app);
    (win, app)
}

// Each paint may deliver a new viewport to the virtual list. Drain its
// actions and the resulting Git jobs before inspecting the next frame.
pub(super) fn flush(win: &WindowApp, app: &mut App) {
    for _ in 0..4 {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle(app);
    }
}

fn button_under(win: &WindowApp, mut stack: Vec<NodeId>, prefix: &str) -> Option<NodeId> {
    let tree = win.app().tree();
    while let Some(id) = stack.pop() {
        let node = tree.node(id).unwrap();
        if node
            .descriptor
            .view()
            .name
            .as_deref()
            .is_some_and(|s| s.starts_with(prefix))
        {
            return Some(id);
        }
        stack.extend_from_slice(&node.children);
    }
    None
}

fn button(win: &WindowApp, app: &App, prefix: &str) -> Option<NodeId> {
    button_under(
        win,
        vec![app.ui.scm.history_node.get_untracked().unwrap()],
        prefix,
    )
}

fn check_hit(win: &WindowApp, name: &str, class: &str) -> NodeId {
    use glory::render::{Query, QueryValue};
    let app = win.app();
    let id = button_under(win, app.tree().roots().to_vec(), name).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.scope()
        .request(Query::Bounds(id), move |result| {
            tx.send(result.unwrap()).unwrap();
        })
        .unwrap();
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let QueryValue::Bounds(rect) = rx.try_recv().unwrap() else {
        panic!("missing bounds for {name}")
    };
    // A direct Activate would skip Apace's hit testing. A clipped virtual
    // row used to steal the center of HEAD after scrolling several pages.
    win.renderer().inspect(|doc| {
        for y in [rect.y + rect.height / 2., rect.y + rect.height - 2.] {
            let x = rect.x + rect.width / 2.;
            let mut hit = doc.element_from_point(x as f32, y as f32);
            let mut classes = vec![];
            while let Some(node) = hit.and_then(|n| doc.get_node(n)) {
                let list = node.attr("class".into()).unwrap_or_default();
                classes.extend(list.split_ascii_whitespace());
                hit = node.parent;
            }
            assert!(
                classes.contains(&class),
                "{name} at ({x},{y}) hit {classes:?}"
            );
        }
    });
    id
}

fn bottom(win: &WindowApp, app: &mut App) {
    let ui = app.ui.scm;
    let rows = ui.history_rows.with_untracked(Vec::len);
    set(ui.history_position, rows as f64 * 48.);
    flush(win, app);
}

fn check_page(app: &App, count: usize) -> u64 {
    let h = app.scm.history.as_ref().unwrap();
    assert_eq!(
        h.commits.len(),
        count,
        "{}",
        app.ui.scm.error.get_untracked()
    );
    for (i, c) in h.commits.iter().enumerate() {
        if i + 1 == TOTAL {
            assert_eq!(c.subject, "initial");
        } else {
            assert_eq!(c.subject, format!("revision {}", TOTAL - i - 1));
        }
    }
    let rows = app.ui.scm.history_rows.get_untracked();
    let more = rows.last().unwrap().action == Action::Scm(Git::HistoryMore(h.view_id));
    assert_eq!(more, count < TOTAL);
    assert_eq!(h.older.is_some(), more);
    h.view_id
}

#[test]
fn viewport_end_appends_one_page_and_keeps_expanded_commit_actions() {
    let tmp = tempfile::tempdir().unwrap();
    let (win, mut app) = mounted(tmp.path());
    let ui = app.ui.scm;
    let view = check_page(&app, 60);
    let node = ui.history_node.get_untracked().unwrap();
    assert!(!app.scm.manual_history);
    assert!(button(&win, &app, "revision 126 · ").is_some());
    assert!(button(&win, &app, "Load older commits").is_none());
    app.scm_action(Git::HistoryExpand(view, 0, true)).unwrap();
    flush(&win, &mut app);
    assert_eq!(ui.history_position.get_untracked(), 0.);
    assert!(button(&win, &app, "Collapse commit 1 · ").is_some());
    let child = ui
        .history_rows
        .get_untracked()
        .into_iter()
        .find(|row| {
            matches!(
                row.action,
                Action::Scm(Git::HistoryInline {
                    commit: 0,
                    file: 0,
                    open: false,
                    ..
                })
            )
        })
        .expect("expanded tip")
        .action;
    // Child rows affect scroll offsets, never the cursor's commit count.
    assert_eq!(ui.history_page.get_untracked(), Some((view, 60)));
    set(ui.history_position, 28. * 48.);
    flush(&win, &mut app);
    check_page(&app, 60);
    assert!(button(&win, &app, "revision 126 · ").is_none());
    bottom(&win, &mut app);
    assert_eq!(check_page(&app, 120), view);
    assert_eq!(ui.history_node.get_untracked(), Some(node));
    assert_eq!(ui.history_page.get_untracked(), Some((view, 120)));
    // A duplicate from the previous tail or a different graph is a no-op.
    app.act(Action::HistoryEnd(view, 60)).unwrap();
    app.act(Action::HistoryEnd(view.wrapping_add(1), 120))
        .unwrap();
    flush(&win, &mut app);
    check_page(&app, 120);
    bottom(&win, &mut app);
    assert_eq!(check_page(&app, TOTAL), view);
    assert_eq!(ui.history_page.get_untracked(), None);
    assert!(
        ui.history_rows
            .get_untracked()
            .iter()
            .any(|r| r.action == child)
    );
    bottom(&win, &mut app);
    check_hit(&win, "Show Git Changes", "history-return");
    check_hit(&win, "Filter History by Branch or Tag", "history-filter");
    let head = check_hit(&win, "Reveal current commit (HEAD)", "history-reveal-head");
    win.app().dispatch(head, Event::Activate).unwrap();
    flush(&win, &mut app);
    assert!(button(&win, &app, "revision 126 · ").is_some());
    assert_eq!(ui.history_position.get_untracked(), 0.);
    app.act(child).unwrap();
    flush(&win, &mut app);
    assert!(app.diff_open());
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|line| line.text.contains("+shared"))
    );
    assert!(
        app.scm
            .patch
            .lines
            .iter()
            .any(|line| line.text.contains("-value 125"))
    );
    app.scm_action(Git::HistoryExpand(view, 0, false)).unwrap();
    flush(&win, &mut app);
    assert_eq!(ui.history_position.get_untracked(), 0.);
    assert!(button(&win, &app, "Expand commit 1 · ").is_some());
    // Keep the offset into the partially visible row as well.
    let offset = 42. * 48. + 11.;
    set(ui.history_position, offset);
    flush(&win, &mut app);
    for (verb, expand) in [("Expand", true), ("Collapse", false)] {
        let button = button(&win, &app, &format!("{verb} commit 43 · ")).unwrap();
        win.app().dispatch(button, Event::Activate).unwrap();
        flush(&win, &mut app);
        assert_eq!(ui.history_position.get_untracked(), offset);
        assert_eq!(
            ui.history_rows.with_untracked(Vec::len),
            TOTAL + usize::from(expand)
        );
    }
}

#[test]
fn manual_paging_requires_the_button_and_a_pending_page_cannot_be_requested_twice() {
    let tmp = tempfile::tempdir().unwrap();
    let (win, mut app) = mounted(tmp.path());
    let view = check_page(&app, 60);
    app.cmd("gitHistoryPageOnScroll").unwrap();
    assert!(app.scm.manual_history);
    bottom(&win, &mut app);
    app.act(Action::HistoryEnd(view, 60)).unwrap();
    flush(&win, &mut app);
    check_page(&app, 60);
    let more = button(&win, &app, "Load older commits").expect("manual page button");
    win.app().dispatch(more, Event::Activate).unwrap();
    flush(&win, &mut app);
    assert_eq!(check_page(&app, 120), view);
    bottom(&win, &mut app);
    check_page(&app, 120);
    set(app.ui.scm.history_position, 0.);
    flush(&win, &mut app);
    app.cmd("gitHistoryPageOnScroll").unwrap();
    assert!(!app.scm.manual_history);
    app.act(Action::HistoryEnd(view, 120)).unwrap();
    assert!(app.scm.busy);
    let job = app.scm.id;
    app.act(Action::HistoryEnd(view, 120)).unwrap();
    assert_eq!(app.scm.id, job);
    flush(&win, &mut app);
    assert_eq!(check_page(&app, TOTAL), view);
    app.act(Action::HistoryEnd(view, TOTAL)).unwrap();
    assert!(!app.scm.busy);
}

#[test]
fn failed_auto_page_preserves_the_graph_until_a_manual_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let (win, mut app) = mounted(tmp.path());
    let ui = app.ui.scm;
    let view = check_page(&app, 60);
    let original = app.repository().unwrap().root.clone();
    // Make the worker's repository unavailable without touching the files.
    app.scm.status.as_mut().unwrap().root = original.join("missing-worktree");
    bottom(&win, &mut app);
    app.scm.status.as_mut().unwrap().root = original;
    assert_eq!(check_page(&app, 60), view);
    assert!(app.scm.history.as_ref().unwrap().page_failed);
    assert!(!ui.error.get_untracked().is_empty());
    assert_eq!(ui.history_page.get_untracked(), None);
    let failed_job = app.scm.id;
    app.act(Action::HistoryEnd(view, 60)).unwrap();
    flush(&win, &mut app);
    assert_eq!(app.scm.id, failed_job);
    assert!(!app.scm.busy);
    let retry = ui.history_rows.get_untracked().pop().unwrap();
    assert!(retry.action == Action::Scm(Git::HistoryMore(view)));
    assert!(retry.label.contains("Retry"));
    app.act(retry.action).unwrap();
    flush(&win, &mut app);
    assert_eq!(check_page(&app, 120), view);
    assert!(!app.scm.history.as_ref().unwrap().page_failed);
    assert!(ui.error.get_untracked().is_empty());
    assert_eq!(ui.history_page.get_untracked(), Some((view, 120)));
}
