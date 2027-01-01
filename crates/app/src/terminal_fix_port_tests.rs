use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    process::Stdio,
    time::{Duration, Instant},
};

#[test]
fn listener_fixture() {
    if std::env::var_os("DEVET_APP_FIX_CHILD").is_none() {
        return;
    }
    let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    println!("test-port={}", socket.local_addr().unwrap().port());
    std::io::stdout().flush().unwrap();
    let _ = std::io::stdin().read(&mut [0u8]);
    drop(socket);
}

fn poll_until(app: &mut App, ready: impl Fn(&App) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        if ready(app) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "{}",
            app.ui.status.get_untracked()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "local disposable TCP listener and real PTY"]
fn stop_requires_current_review_and_never_executes_the_original_command() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .creation_flags(0x08000000)
        .args([
            "--exact",
            "app::panel::quick_fix_tests::port_tests::listener_fixture",
            "--nocapture",
        ])
        .env("DEVET_APP_FIX_CHILD", "1")
        .stdout(Stdio::piped())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let port = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .find_map(|s| s.split_once("test-port=")?.1.trim().parse::<u16>().ok())
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.bottom.bounds[0] = Rect {
        x: 12.,
        y: 20.,
        width: 1820.,
        height: 500.,
    };
    app.cmd("showTerminal").unwrap();
    wait_prompt(&mut app, 0);
    let cmd = format!(
        "Write-Output 'listen EADDRINUSE 127.0.0.1:{port}'; & ($env:SystemRoot + '\\System32\\cmd.exe') /d /c 'exit 7'"
    );
    let row = execute(&mut app, 0, &cmd, false);
    let mut stale = None;
    for approved in [false, true] {
        app.cmd(MODE).unwrap();
        assert!(app.terminal_fixes_open());
        app.cmd("choose").unwrap();
        poll_until(&mut app, |app| app.review.is_some());
        assert!(app.ui.review.get_untracked().contains(&format!(
            "(PID {}) listening on local TCP port {port}?",
            child.id()
        )));
        let id = app.review_id;
        if let Some(old) = stale {
            assert_ne!(id, old);
            app.act(Action::Review(old, true)).unwrap();
            assert!(app.review.is_some());
        }
        assert!(child.try_wait().unwrap().is_none());
        app.act(Action::Review(id, approved)).unwrap();
        stale = Some(id);
    }
    poll_until(&mut app, |app| {
        app.bottom
            .term()
            .unwrap()
            .completion_prompt()
            .is_some_and(|p| p.text == cmd)
    });
    assert!(child.try_wait().unwrap().is_some());
    let frame = app.bottom.term().unwrap().frame();
    assert_eq!(
        frame
            .marks
            .iter()
            .rev()
            .find(|m| m.exit.is_some())
            .unwrap()
            .row,
        row
    );
    app.kill_term();
}
