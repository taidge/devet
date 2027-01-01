use super::*;
use std::time::Instant;

fn wait_for_rows(app: &mut App) {
    let start = Instant::now();
    while app.processes.busy {
        app.poll();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "process sampler stalled"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(app.processes.error.is_none(), "{:?}", app.processes.error);
}

pub(in crate::app::debugger) fn pick_child(app: &mut App, pid: u32) {
    app.act(Action::Cmd("debugPickProcess".into())).unwrap();
    assert!(app.process_open() && !app.processes.own);
    let epoch = app.processes.epoch;
    set(app.ui.processes.query, pid.to_string());
    app.act(Action::FieldChanged(Focus::Processes)).unwrap();
    wait_for_rows(app);
    let id = app
        .processes
        .rows
        .iter()
        .find(|r| r.id.pid == pid)
        .expect("test child in picker")
        .id;
    app.act(Action::Process(epoch, Some(id), "select")).unwrap();
    assert_eq!(app.processes.selected(), Some(id));
    app.act(Action::Process(epoch, None, "refresh")).unwrap();
    wait_for_rows(app);
    assert_eq!(app.processes.selected(), Some(id));
    assert_eq!(app.ui.processes.query.get_untracked(), pid.to_string());
    assert!(app.process_key(&Key::Named(K::Enter), ModifiersState::default(), false));
    assert!(!app.process_open());
    assert_eq!(app.ui.palette.get_untracked(), "review");
}

fn sample(pid: u32, parent: u32, started: u64) -> Process {
    Process {
        id: Identity { pid, started },
        parent,
        name: format!("worker-{pid}"),
        ..Default::default()
    }
}

#[test]
fn keyboard_and_modal_routing_keep_identity_across_refresh_and_ignore_old_actions() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    window.renderer().set_viewport(1050, 720, 1.).unwrap();
    let mut app = create(&window, dir.path());
    window
        .mount(ui::workbench(app.ui, app.bus.clone()))
        .unwrap();
    let settle = || {
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap()
    };
    settle();
    app.act(Action::Cmd("processExplorer".into())).unwrap();
    let e = app.processes.epoch;
    let root = sample(std::process::id(), 0, 1);
    let child = sample(100001, root.id.pid, 2);
    let rows = vec![root.clone(), child.clone()];
    app.process_result(e, Ok(rows.clone()));
    settle();
    assert_eq!(app.focus, Focus::Processes);
    let node = app.ui.processes.input.get_untracked().unwrap();
    let (tx, rx) = mpsc::channel();
    app.scope
        .request(Query::Bounds(node), move |result| {
            tx.send(matches!(result,Ok(QueryValue::Bounds(r)) if r.width>100. && r.height>5.))
                .unwrap();
        })
        .unwrap();
    settle();
    assert_eq!(rx.try_recv(), Ok(true));
    app.act(Action::Cmd("new".into())).unwrap();
    app.act(Action::Focused(Focus::Code)).unwrap();
    assert_eq!(app.focus, Focus::Processes);
    assert!(app.tabs.docs.is_empty());
    let press = |app: &mut App, k| {
        assert!(app.process_key(&Key::Named(k), ModifiersState::default(), false))
    };
    press(&mut app, K::ArrowDown);
    assert_eq!(app.processes.selected(), Some(root.id));
    press(&mut app, K::Enter);
    assert!(app.process_open() && app.review.is_none());
    app.process_action(e, Some(root.id), "toggle");
    assert_eq!(app.processes.rows.len(), 1);
    set(app.ui.processes.query, "100001".into());
    app.act(Action::FieldChanged(Focus::Processes)).unwrap();
    assert_eq!(app.processes.rows.len(), 2);
    press(&mut app, K::ArrowDown);
    assert_eq!(app.processes.selected(), Some(child.id));
    app.process_result(e, Err("offline".into()));
    app.process_action(e, Some(child.id), "attach");
    assert!(app.review.is_none());
    app.process_result(e, Ok(rows.clone()));
    assert_eq!(app.processes.selected(), Some(child.id));
    app.process_result(
        e,
        Ok(vec![root.clone(), sample(child.id.pid, root.id.pid, 3)]),
    );
    app.process_action(e, Some(child.id), "select");
    app.process_action(e, Some(child.id), "attach");
    assert!(app.review.is_none() && app.processes.selected().is_none());
    press(&mut app, K::Escape);
    assert!(!app.process_open() && app.focus == Focus::Code);
    app.act(Action::Focused(Focus::Processes)).unwrap();
    assert_eq!(app.focus, Focus::Code);
    app.open_processes(false).unwrap();
    app.process_result(e, Ok(rows));
    app.process_action(e, None, "close");
    assert!(app.process_open() && app.processes.rows.is_empty());
    let epoch = app.processes.epoch;
    app.process_result(
        epoch,
        Ok((1..=200).map(|i| sample(i, 0, i as u64)).collect()),
    );
    assert_eq!(app.processes.limit, PAGE);
    app.process_action(epoch, None, "more");
    assert_eq!(app.processes.limit, PAGE * 2);
    app.process_action(epoch, None, "sort");
    assert_eq!(app.processes.sort, Sort::Pid);
    app.process_key(&Key::Named(K::End), ModifiersState::CONTROL, false);
    assert_eq!(app.processes.selected().unwrap().pid, 200);
    app.reset_debugger();
    assert!(!app.process_open());
    app.poll();
    assert!(!app.process_open());
}

#[cfg(windows)]
#[test]
#[ignore = "uses a disposable child and the configured adapter path, never starts a debugger"]
fn picker_cancel_and_exit_during_review_never_reach_dap() {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, dir.path());
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "dap_probe_child", "--nocapture"])
        .env("DEVET_DAP_PROBE_CHILD", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .unwrap();
    let pid = child.id();
    pick_child(&mut app, pid);
    assert_eq!(app.choice, 0);
    app.finish_review(app.review_id, false).unwrap();
    assert!(app.debug.client.is_none() && child.try_wait().unwrap().is_none());
    pick_child(&mut app, pid);
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    assert!(app.finish_review(app.review_id, true).is_err());
    assert!(app.debug.client.is_none());
}
