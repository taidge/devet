use super::*;
use std::path::Path;

#[test]
fn child_process() {
    let Ok(mode) = std::env::var("DEVET_TEST_CHILD_MODE") else {
        return;
    };
    println!("child ready");
    eprintln!("diagnostic 🦀");
    assert!(Path::new("workspace.txt").is_file());
    let wait_for = |file: &str| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !Path::new(file).is_file() {
            assert!(Instant::now() < deadline, "waiting for {file}");
            thread::sleep(Duration::from_millis(10));
        }
    };
    match mode.as_str() {
        "fail" => std::process::exit(7),
        "wait" => thread::sleep(Duration::from_secs(30)),
        "watch" => {
            println!("\nBEGIN\nBEGIN\nEND\nEND");
            wait_for("release");
            println!("BEGIN\nrebuild\nEND\nEND");
        }
        "watch-stderr" => {
            eprintln!("\nEND\nEND");
            wait_for("release");
            eprintln!("still watching");
        }
        "next" => std::fs::write("next.started", "ok").unwrap(),
        "linger-a" | "linger-b" => {
            println!("\nBEGIN\nEND");
            wait_for("release");
            std::fs::write(mode, "still running").unwrap();
        }
        "long-marker" => println!("\nBEGIN\n{}END", "x".repeat(64 * 1024)),
        _ => println!("end"),
    }
}

fn step(root: &Path, mode: &str) -> Step {
    std::fs::write(root.join("workspace.txt"), "fixture").unwrap();
    Step {
        label: mode.into(),
        program: std::env::current_exe().unwrap(),
        args: ["--exact", "runner::tests::child_process", "--nocapture"]
            .map(str::to_string)
            .to_vec(),
        cwd: root.to_path_buf(),
        env: [("DEVET_TEST_CHILD_MODE".into(), mode.into())].into(),
        matchers: vec![],
        background: None,
    }
}

fn collect(plan: Plan, keep_going: bool, cancel: bool) -> Vec<Event> {
    let (tx, rx) = mpsc::channel();
    let run = Run::start(plan, keep_going, move || {
        let _ = tx.send(());
    })
    .unwrap();
    let mut events = Vec::new();
    loop {
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        for event in run.drain() {
            if cancel && matches!(&event,Event::Line{text,..} if text.contains("child ready")) {
                run.cancel();
            }
            let done = matches!(event, Event::Done { .. });
            events.push(event);
            if done {
                return events;
            }
        }
    }
}

#[test]
fn cwd_env_separate_streams_and_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let plan = Plan {
        label: "sample".into(),
        steps: vec![step(dir.path(), "ok")],
    };
    let events = collect(plan, false, false);
    assert!(
        events
            .iter()
            .any(|e| matches!(e,Event::Line{stderr:true,text,..} if text=="diagnostic 🦀"))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e,Event::Line{stderr:false,text,..} if text=="end"))
    );
    assert!(
        matches!(events.last(), Some(Event::Done { success: true, .. })),
        "{events:?}"
    );
}

#[test]
fn cancel_an_active_job_and_skip_remaining_steps() {
    let dir = tempfile::tempdir().unwrap();
    let plan = Plan {
        label: "cancel".into(),
        steps: vec![step(dir.path(), "wait"), step(dir.path(), "ok")],
    };
    let events = collect(plan, true, true);
    assert!(!events.iter().any(|e| matches!(e, Event::Start(1))));
    assert!(
        matches!(
            events.last(),
            Some(Event::Done {
                success: false,
                cancelled: true,
                ..
            })
        ),
        "{events:?}"
    );
}

#[test]
fn failed_dependency_stops_tasks_but_independent_tests_continue() {
    let dir = tempfile::tempdir().unwrap();
    let plan = Plan {
        label: "fail".into(),
        steps: vec![step(dir.path(), "fail"), step(dir.path(), "ok")],
    };
    for keep in [false, true] {
        let events = collect(plan.clone(), keep, false);
        assert!(
            events.iter().any(|e| matches!(
                e,
                Event::Exit {
                    step: 0,
                    code: Some(7)
                }
            )),
            "{events:?}"
        );
        assert_eq!(events.iter().any(|e| matches!(e, Event::Start(1))), keep);
        assert!(matches!(
            events.last(),
            Some(Event::Done {
                success: false,
                cancelled: false,
                ..
            })
        ));
    }
}

#[test]
fn carriage_return_updates_and_unterminated_tail_are_preserved() {
    let (tx, rx) = mpsc::sync_channel(8);
    reader(&b"one\rtwo\r\nlast"[..], 3, false, false, tx).unwrap();
    let lines: Vec<_> = rx
        .into_iter()
        .filter_map(|(step, msg)| {
            assert_eq!(step, 3);
            match msg {
                Packet::Line {
                    stderr: false,
                    text,
                    whole: true,
                } => Some(text),
                Packet::Closed => None,
                _ => panic!("unexpected reader output"),
            }
        })
        .collect();
    assert_eq!(lines, ["one", "two", "last"]);
}

fn background(root: &Path, mode: &str, active_on_start: bool) -> Step {
    Step {
        background: Some(Background {
            active_on_start,
            begins: "^BEGIN$".into(),
            ends: "^END$".into(),
        }),
        ..step(root, mode)
    }
}

#[test]
fn start_and_end_hints_use_elapsed_time_since_spawn_and_stop_after_first_readiness() {
    let watcher = |active_on_start| {
        Watcher::new(&Background {
            active_on_start,
            begins: "begin".into(),
            ends: "end".into(),
        })
        .unwrap()
    };
    let at = Duration::from_secs;
    let mut silent = watcher(false);
    assert_eq!(silent.waiting(at(4)), None);
    assert_eq!(silent.waiting(at(5)), Some(false));
    assert_eq!(silent.waiting(at(10)), None);
    assert_eq!(silent.waiting(at(99)), None);
    let mut late = watcher(false);
    assert_eq!(late.waiting(at(6)), Some(false));
    late.busy = true;
    assert_eq!(late.waiting(at(9)), None);
    assert_eq!(late.waiting(at(10)), Some(true));
    assert_eq!(late.waiting(at(60)), None);
    let mut active = watcher(true);
    assert_eq!(active.waiting(at(5)), None);
    assert_eq!(active.waiting(at(10)), Some(true));
    assert_eq!(active.waiting(at(25)), None);
    let mut done = watcher(false);
    done.ready = true;
    assert_eq!(done.waiting(at(5)), None);
    done.busy = true;
    assert_eq!(done.waiting(at(12)), None);
}

#[test]
fn watchers_release_the_chain_once_and_remain_observable_during_rebuilds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let plan = Plan {
        label: "build".into(),
        steps: vec![
            background(root, "watch", false),
            background(root, "watch-stderr", true),
            step(root, "next"),
        ],
    };
    let (tx, rx) = mpsc::channel();
    let run = Run::start(plan, false, move || {
        let _ = tx.send(());
    })
    .unwrap();
    let mut events = Vec::new();
    loop {
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        for event in run.drain() {
            if matches!(event, Event::Ready) {
                assert!(root.join("next.started").is_file());
                std::fs::write(root.join("release"), "ok").unwrap();
            }
            events.push(event);
        }
        if matches!(events.last(), Some(Event::Done { .. })) {
            break;
        }
    }
    assert!(
        matches!(events.last(), Some(Event::Done { success: true, .. })),
        "{events:?}"
    );
    let phases = events
        .iter()
        .filter_map(|event| match event {
            Event::Start(i) => Some(format!("start {i}")),
            Event::Activity { step, busy } => Some(format!("{step} {busy}")),
            Event::Line { step, text, .. }
                if matches!(text.as_str(), "BEGIN" | "END" | "rebuild") =>
            {
                Some(format!("{step} {text}"))
            }
            Event::Exit { step: 2, .. } => Some("exit 2".into()),
            Event::Ready => Some("ready".into()),
            _ => None,
        })
        .collect::<Vec<_>>();
    // Remaining repeated END lines may interleave with newly started steps.
    let filtered = phases
        .iter()
        .filter(|p| !p.ends_with(" END"))
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert_eq!(
        filtered,
        [
            "start 0",
            "0 true",
            "0 BEGIN",
            "0 BEGIN",
            "0 false",
            "start 1",
            "1 true",
            "1 false",
            "start 2",
            "exit 2",
            "ready",
            "0 true",
            "0 BEGIN",
            "0 rebuild",
            "0 false",
        ]
    );
    for step in [0, 1] {
        let own = phases
            .iter()
            .filter(|p| p.starts_with(&format!("{step} ")))
            .map(String::as_str)
            .collect::<Vec<_>>();
        if step == 0 {
            assert_eq!(
                own,
                [
                    "0 true",
                    "0 BEGIN",
                    "0 BEGIN",
                    "0 END",
                    "0 false",
                    "0 END",
                    "0 true",
                    "0 BEGIN",
                    "0 rebuild",
                    "0 END",
                    "0 false",
                    "0 END"
                ]
            );
        } else {
            assert_eq!(own, ["1 true", "1 END", "1 false", "1 END"]);
        }
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Line{step:1,stderr:true,text} if text=="still watching"))
    );
    let first = events
        .iter()
        .position(|e| matches!(e, Event::Start(1)))
        .unwrap();
    assert!(matches!(
        events[first + 1],
        Event::Activity {
            step: 1,
            busy: true
        }
    ));
}

#[test]
fn incomplete_or_partial_marker_fails_even_after_zero_exit() {
    let dir = tempfile::tempdir().unwrap();
    for mode in ["ok", "long-marker"] {
        let mut watcher = background(dir.path(), mode, false);
        // An end on an inactive watcher is not a build. A split line's
        // suffix must not count as an anchored marker, either.
        watcher.background.as_mut().unwrap().ends = "(?i)^end$".into();
        let plan = Plan {
            label: mode.into(),
            steps: vec![watcher, step(dir.path(), "next")],
        };
        let events = collect(plan, true, false);
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Exit {
                step: 0,
                code: Some(0)
            }
        )));
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Ready | Event::Start(1) | Event::Activity { busy: false, .. }
        )));
        assert!(
            matches!(events.last(), Some(Event::Done{success:false,cancelled:false,error:Some(message)}) if message.contains("before becoming ready")),
            "{events:?}"
        );
        assert!(!dir.path().join("next.started").exists());
    }
}

#[test]
fn invalid_background_plans_are_rejected_before_running_any_dependency() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut watch = background(root, "ok", true);
    let excessive = Plan {
        label: "over limit".into(),
        steps: vec![watch.clone(); MAX_BACKGROUND + 1],
    };
    assert!(Run::start(excessive, false, || {}).is_err());
    watch.background.as_mut().unwrap().ends = "[".into();
    let events = collect(
        Plan {
            label: "bad".into(),
            steps: vec![step(root, "next"), watch],
        },
        false,
        false,
    );
    assert!(matches!(
        events.as_slice(),
        [Event::Done {
            success: false,
            error: Some(_),
            ..
        }]
    ));
    assert!(!root.join("next.started").exists());
}

#[test]
fn cancel_and_drop_stop_every_ready_background_process() {
    for cancel in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plan = Plan {
            label: "stop watchers".into(),
            steps: vec![
                background(root, "linger-a", false),
                background(root, "linger-b", false),
            ],
        };
        let (tx, rx) = mpsc::channel();
        let run = Run::start(plan, false, move || {
            let _ = tx.send(());
        })
        .unwrap();
        loop {
            rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let events = run.drain();
            assert!(
                !events.iter().any(|e| matches!(e, Event::Done { .. })),
                "{events:?}"
            );
            if events.iter().any(|e| matches!(e, Event::Ready)) {
                break;
            }
        }
        if cancel {
            run.cancel();
            loop {
                rx.recv_timeout(Duration::from_secs(10)).unwrap();
                let events = run.drain();
                if let Some(Event::Done {
                    cancelled, success, ..
                }) = events.last()
                {
                    assert!(*cancelled && !*success);
                    break;
                }
            }
        }
        drop(run);
        std::fs::write(root.join("release"), "ok").unwrap();
        thread::sleep(Duration::from_millis(80));
        assert!(!root.join("linger-a").exists() && !root.join("linger-b").exists());
    }
}

#[test]
fn json_output_preserves_whole_large_records_and_rejects_lossy_paths() {
    let (tx, rx) = mpsc::sync_channel(3);
    let record = "界".repeat(60000);
    let mut bytes = record.as_bytes().to_vec();
    bytes.extend_from_slice(&[10, 255, 10]);
    reader(io::Cursor::new(bytes), 7, false, true, tx).unwrap();
    assert!(matches!(rx.recv().unwrap(),(7,Packet::Line{whole:true,text,..}) if text==record));
    assert!(matches!(rx.recv().unwrap(), (7, Packet::Failure(_))));
}
