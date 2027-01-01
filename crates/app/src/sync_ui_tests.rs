use super::*;
use glory::render::{Event, NodeId};

const BUTTONS: [(&str, &str, &str); 3] = [
    ("Pull with Rebase", "gitPullRebase", "sync-pull"),
    ("Sync (Pull and Push)", "gitSync", "sync-push"),
    (
        "Sync with Rebase (Pull and Push)",
        "gitSyncRebase",
        "sync-rebase",
    ),
];

fn named(win: &WindowApp, name: &str) -> NodeId {
    let tree = win.app().tree();
    let mut stack = tree.roots().to_vec();
    while let Some(id) = stack.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().name.as_deref() == Some(name) {
            return id;
        }
        stack.extend_from_slice(&node.children);
    }
    panic!("missing button {name}");
}

fn bounds(win: &WindowApp, name: &str) -> Rect {
    let (tx, rx) = mpsc::channel();
    win.app()
        .scope()
        .request(Query::Bounds(named(win, name)), move |result| {
            tx.send(result.unwrap()).unwrap();
        })
        .unwrap();
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let QueryValue::Bounds(rect) = rx.try_recv().unwrap() else {
        panic!("missing bounds for {name}")
    };
    rect
}

fn at(win: &WindowApp, rect: Rect, class: &str) -> bool {
    win.renderer().inspect(|doc| {
        let x = (rect.x + rect.width / 2.) as f32;
        let y = (rect.y + rect.height / 2.) as f32;
        let mut hit = doc.element_from_point(x, y);
        while let Some(node) = hit.and_then(|id| doc.get_node(id)) {
            let classes = node.attr("class".into()).unwrap_or_default();
            if classes.split_ascii_whitespace().any(|s| s == class) {
                return true;
            }
            hit = node.parent;
        }
        false
    })
}

#[test]
fn tracked_sync_buttons_fit_the_narrow_sidebar_and_send_distinct_commands() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(960, 680, 1.).unwrap();
    let mut app = create(&win, temp.path());
    let ui = app.ui.scm;
    app.panel = "scm";
    app.layout();
    set(ui.tracking, "origin/long-team-name/feature · ↑1 ↓2".into());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let left = bounds(&win, "Fetch");
    let right = bounds(&win, "Remotes");
    let mut previous = left.x;
    let mut first = None;
    let commands = || {
        app.rx
            .try_iter()
            .filter_map(|msg| {
                if let Message::Action(Action::Cmd(cmd)) = msg {
                    Some(cmd)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    for (name, cmd, class) in BUTTONS {
        let rect = bounds(&win, name);
        assert!(
            rect.height >= 24. && rect.y > left.y && rect.x >= previous - 1.,
            "{rect:?}"
        );
        assert!(
            rect.width >= if class == "sync-push" { 41. } else { 72. },
            "{rect:?}"
        );
        assert!(
            rect.x + rect.width <= right.x + right.width + 1.,
            "{rect:?}"
        );
        assert!(at(&win, rect, class), "{name}: {rect:?}");
        previous = rect.x + rect.width;
        first.get_or_insert(rect);
        win.app()
            .dispatch(named(&win, name), Event::Activate)
            .unwrap();
        settle();
        assert_eq!(commands(), [cmd]);
    }
    set(ui.sync_busy, true);
    settle();
    for (name, ..) in BUTTONS {
        win.app()
            .dispatch(named(&win, name), Event::Activate)
            .unwrap();
    }
    settle();
    assert!(commands().is_empty());
    set(ui.sync_busy, false);
    let first = first.unwrap();
    set(ui.detached, true);
    settle();
    assert!(!at(&win, first, "scm-sync"));
    set(ui.detached, false);
    set(ui.operation, Some(crate::git::integration::Kind::Rebase));
    settle();
    assert!(!at(&win, first, "scm-sync"));
    set(ui.operation, None);
    set(ui.tracking, String::new());
    settle();
    assert!(!at(&win, first, "scm-sync"));
}

#[test]
fn sync_commands_are_registered_and_blocked_during_file_operations() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, temp.path());
    app.files.busy = true;
    for (name, cmd, _) in BUTTONS {
        let mut entries = COMMANDS.iter().filter(|entry| entry.0 == cmd);
        assert_eq!(entries.next().unwrap().1, format!("Git: {name}"));
        assert!(entries.next().is_none());
        assert!(app.cmd(cmd).unwrap_err().contains("file operation"));
    }
}

#[test]
fn upstream_check_ignores_enter_and_dismisses_on_escape() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, temp.path());
    set(app.ui.palette, "gitSyncCheck".into());
    app.choices();
    assert!(app.ui.choices.get_untracked()[0].action == Action::GitRefNotice);
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "gitSyncCheck");
    app.act(Action::Cmd("dismiss".into())).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert!(app.ui.choices.get_untracked().is_empty());
}
