use super::*;

fn subscriber(pid: u32) -> (Arc<Target>, Entry, Receiver<Foreground>) {
    let (commands, rx) = mpsc::channel();
    let target = Arc::new(Target {
        root: Identity {
            pid,
            started: pid as u64 * 10,
        },
        group: AtomicU32::new(pid),
        notify: Box::new(move |v| {
            let _ = commands.send(v);
        }),
    });
    let entry = Entry {
        target: Arc::downgrade(&target),
        last: Default::default(),
    };
    (target, entry, rx)
}

fn foreground(name: &str) -> Option<Foreground> {
    Some(Foreground {
        name: Some(name.into()),
        pid: Some(42),
        has_children: true,
    })
}

fn read(rx: &Receiver<Foreground>) -> Foreground {
    rx.try_recv().unwrap()
}

#[test]
fn a_batch_coalesces_changes_and_lost_processes_revert_to_launch_titles() {
    let (first, a, arx) = subscriber(31);
    let (second, b, brx) = subscriber(32);
    let mut batch = vec![a, b];
    let tick = |roots: &[(Identity, Option<u32>)]| {
        assert_eq!(roots, &[(first.root, Some(31)), (second.root, Some(32))]);
        vec![foreground(" \u{202e}worker\r\n"), None]
    };
    sample(&mut batch, tick);
    assert_eq!(read(&arx), foreground("worker").unwrap());
    assert!(brx.try_recv().is_err());
    sample(&mut batch, tick);
    assert!(arx.try_recv().is_err());
    sample(&mut batch, |_| vec![None, foreground("editor")]);
    assert_eq!(read(&arx), Foreground::default());
    assert_eq!(read(&brx), foreground("editor").unwrap());
    drop(first);
    drop(second);
    sample(&mut batch, |_| panic!("no live terminals"));
    assert!(batch.is_empty());
}

#[test]
fn a_query_cannot_publish_after_group_change_or_terminal_retirement() {
    let (first, a, arx) = subscriber(1);
    let (second, b, brx) = subscriber(2);
    let mut batch = vec![a, b];
    sample(&mut batch, |_| {
        first.group.store(55, Ordering::Release);
        drop(second);
        vec![foreground("old"), foreground("gone")]
    });
    assert!(arx.try_recv().is_err());
    assert!(brx.try_recv().is_err());
    sample(&mut batch, |roots| {
        assert_eq!(roots, &[(first.root, Some(55))]);
        vec![foreground("new")]
    });
    assert_eq!(read(&arx), foreground("new").unwrap());
}

#[test]
fn last_sender_shutdown_wakes_the_worker() {
    let (tx, rx) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let worker = thread::spawn(move || {
        run(rx);
        done.send(()).unwrap();
    });
    let (_target, entry, _rx) = subscriber(12);
    tx.send(entry).unwrap();
    drop(tx);
    finished.recv_timeout(Duration::from_secs(5)).unwrap();
    worker.join().unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
#[ignore = "runs an interactive sh under a private PTY"]
fn unix_job_control_returns_the_foreground_to_the_shell() {
    use crate::{Event, Terminal, profiles::Profile};
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    let shell = Profile {
        name: "sh".into(),
        path: "/bin/sh".into(),
        args: vec!["-i".into()],
        env: Default::default(),
        icon: None,
        color: None,
        override_name: false,
        configured: false,
    };
    let term = Terminal::spawn_profile(
        dir.path(),
        10,
        80,
        move |event| {
            let _ = tx.send(event);
        },
        shell,
        true,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(25);
    let next = || loop {
        match rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Event::Process(info) if info.pid.is_some() => break info,
            Event::Exit(msg) => panic!("{msg}"),
            _ => {}
        }
    };
    let root = next().pid;
    term.write(b"sleep 9\r").unwrap();
    loop {
        let info = next();
        if info.pid != root {
            assert_eq!(info.name.as_deref(), Some("sleep"));
            break;
        }
    }
    term.write(b"\x03").unwrap();
    while next().pid != root {}
    term.close().recv_timeout(Duration::from_secs(8)).unwrap();
}
