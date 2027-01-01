//! Integration tests for reviewed, long-running preLaunchTask processes.
//! Files gate each output burst. An OS file lock witnesses real process exit
//! independently of the application's task and debug state.
use super::*;
use std::io::Write;

fn lock_file(root: &Path) -> fs::File {
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("watch.lock"))
        .unwrap()
}

#[test]
fn watch_child() {
    let Ok(mode) = env::var(MODE) else {
        return;
    };
    let Some(mode) = mode.strip_prefix("watch:") else {
        return;
    };
    assert!(Path::new(".devet-hook-fixture").is_file());
    let lock = lock_file(Path::new("."));
    lock.try_lock().unwrap();
    if mode == "cleanup" {
        // The foreground postDebugTask must not race a surviving watcher.
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("cleanup.log")
            .unwrap();
        writeln!(log, "cleanup").unwrap();
        return;
    }
    let gate = |name: &str| {
        let start = Instant::now();
        while !Path::new(name).exists() {
            assert!(
                start.elapsed() < Duration::from_secs(75),
                "waiting for {name}"
            );
            thread::sleep(Duration::from_millis(12));
        }
    };
    // Start on a fresh line, independently of the test harness's prefix.
    println!("\nBEGIN\nwatcher listening");
    std::io::stdout().flush().unwrap();
    gate("release.first");
    match mode {
        "exit" => return,
        "fail" => std::process::exit(9),
        "error" => println!("probe.c:2:5: error: first build failed"),
        "warn" => println!("probe.c:2:5: warning: advisory"),
        _ => panic!("unknown watcher mode"),
    }
    println!("READY\nfirst build complete");
    std::io::stdout().flush().unwrap();
    gate("release.second");
    println!("BEGIN\nprobe.c:1:1: error: later rebuild failed\nREADY\nsecond build complete");
    std::io::stdout().flush().unwrap();
    // The test intentionally never releases this gate: the task owner must
    // terminate the process, including on cancellation or workspace change.
    gate("release.exit");
}

fn child(label: &str, mode: &str) -> Value {
    let mut task = helper(label, &format!("watch:{mode}"));
    task["args"][1] = json!("app::debugger::launch::hook_tests::background_tests::watch_child");
    task
}

fn watcher(mode: &str) -> Value {
    let mut task = child("watch", mode);
    task["isBackground"] = json!(true);
    task["problemMatcher"] = json!({
        "base":"$gcc",
        "background":{"activeOnStart":true,"beginsPattern":"^BEGIN$","endsPattern":"^READY$"}
    });
    task
}

fn output(app: &App, text: &str) -> bool {
    app.ui
        .tools
        .jobs
        .log
        .with_untracked(|rows| rows.iter().any(|(_, _, line)| line == text))
}

fn start_watcher(app: &mut App, root: &Path, program: &Path, mode: &str, policy: &str, post: bool) {
    for gate in ["release.first", "release.second"] {
        let path = root.join(gate);
        if path.exists() {
            fs::remove_file(path).unwrap();
        }
    }
    fs::write(root.join("probe.c"), "int a;\nint b;\n").unwrap();
    let mut tasks = vec![watcher(mode)];
    if post {
        tasks.push(child("cleanup", "cleanup"));
    }
    configure(root, program, "watch", post, tasks);
    task_errors(root, policy);
    let previous = app.debug.serial;
    choose(app);
    assert!(app.ui.review.get_untracked().contains("^READY$"));
    assert!(lock_file(root).try_lock().is_ok());
    approve(app);
    wait(app, |a| output(a, "watcher listening") || !a.job_running());
    assert!(
        output(app, "watcher listening"),
        "{}",
        app.ui.status.get_untracked()
    );
    assert!(lock_file(root).try_lock().is_err());
    assert!(app.job_running() && app.launch_waiting());
    assert_eq!(app.debug.serial, previous);
    assert!(app.debug.client.is_none() && app.review.is_none());
}

#[test]
#[ignore = "uses local rustc and LLDB with a disposable program and real build watchers"]
fn ready_launches_once_then_releases_the_watcher_before_post_debug() {
    let (_temp, root) = fixture();
    let source = root.join("sample.rs");
    let program = root.join(format!("sample{}", env::consts::EXE_SUFFIX));
    fs::write(
        &source,
        concat!(
            "fn main() {\n",
            "    let subtotal = 17;\n",
            "    let value = subtotal + 1;\n",
            "    println!(\"done {}\", value);\n",
            "}\n"
        ),
    )
    .unwrap();
    let compiler = std::process::Command::new("rustc")
        .current_dir(&root)
        .args(["-g", "-C", "opt-level=0", "sample.rs", "-o"])
        .arg(&program)
        .output()
        .unwrap();
    assert!(
        compiler.status.success(),
        "{}",
        String::from_utf8_lossy(&compiler.stderr)
    );

    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.open(source.clone(), Some((3, 1))).unwrap();
    app.cmd("debugBreak").unwrap();
    for (mode, policy, serial) in [("warn", "abort", 1), ("error", "debugAnyway", 3)] {
        start_watcher(&mut app, &root, &program, mode, policy, true);
        if mode == "warn" {
            // A diagnostic already present in the workspace does not belong
            // to this task's output. Only its own warning should be considered.
            app.jobs.problems.push(devet_tasks::matcher::Problem {
                path: source.clone(),
                line: 2,
                column: 1,
                severity: 1,
                message: "unrelated workspace problem".into(),
            });
        }
        release(&root, "first");
        wait(&mut app, |a| {
            a.review.is_some()
                || selected(&a.debug.state).is_some_and(|frame| frame.line == 3)
                || (!a.launch_waiting() && a.debug.client.is_none())
        });
        assert_eq!(
            app.debug.serial,
            serial,
            "{}",
            app.ui.status.get_untracked()
        );
        assert_eq!(app.profiles.flow.phase(), Stage::Debug(serial));
        assert_eq!(app.debug.state.phase, Phase::Paused);
        assert!(app.job_running() && lock_file(&root).try_lock().is_err());
        assert!(app.jobs.problems.iter().any(|p| p.message
            == if mode == "warn" {
                "advisory"
            } else {
                "first build failed"
            }));
        let at = app.debug.state.paused_at().unwrap();
        release(&root, "second");
        wait(&mut app, |a| output(a, "second build complete"));
        assert!(
            app.jobs
                .problems
                .iter()
                .any(|p| p.message == "later rebuild failed")
        );
        assert!(
            !app.jobs
                .problems
                .iter()
                .any(|p| matches!(p.message.as_str(), "first build failed" | "advisory"))
        );
        assert!(app.job_running() && !app.launch_waiting() && app.review.is_none());
        assert_eq!(app.debug.serial, serial);
        assert_eq!(app.debug.state.paused_at(), Some(at));
        let final_serial = if mode == "error" {
            app.cmd("taskStop").unwrap();
            stopped(&mut app, &root);
            assert!(app.debug.client.is_some());
            assert_eq!(app.debug.state.paused_at(), Some(at));
            serial
        } else {
            // Both the cleanup and replacement watcher must acquire the
            // exclusive lock held by the first watcher. Only a fresh READY
            // may let the next adapter launch.
            fs::remove_file(root.join("release.first")).unwrap();
            fs::remove_file(root.join("release.second")).unwrap();
            app.cmd("debugRestart").unwrap();
            approve(&mut app);
            wait(&mut app, |a| {
                a.review.is_some()
                    || !a.launch_waiting()
                    || (root.join("cleanup.log").is_file()
                        && output(a, "watcher listening")
                        && lock_file(&root).try_lock().is_err())
            });
            assert!(app.debug.client.is_none() && app.launch_waiting() && app.review.is_none());
            assert_eq!(app.debug.serial, serial);
            release(&root, "first");
            wait(&mut app, |a| {
                a.review.is_some()
                    || (a.debug.serial == serial + 1
                        && selected(&a.debug.state).is_some_and(|frame| frame.line == 3))
            });
            assert_eq!(app.profiles.flow.phase(), Stage::Debug(serial + 1));
            assert_eq!(app.debug.serial, serial + 1);
            assert!(app.job_running());
            serial + 1
        };
        app.cmd("debugStop").unwrap();
        wait(&mut app, |a| {
            a.debug.client.is_none() && a.profiles.flow.phase() == Stage::Idle
        });
        stopped(&mut app, &root);
        assert_eq!(
            fs::read_to_string(root.join("cleanup.log"))
                .unwrap()
                .lines()
                .count(),
            final_serial as usize
        );
    }
}

#[test]
#[ignore = "borrows a manually started background process for a reviewed launch"]
fn declining_a_launch_leaves_a_user_started_watcher_running() {
    let (_temp, root) = fixture();
    let mut task = watcher("error");
    task["hide"] = json!(false);
    fs::write(root.join("probe.c"), "int a;\nint b;\n").unwrap();
    configure(
        &root,
        &env::current_exe().unwrap(),
        "watch",
        false,
        vec![task],
    );
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.cmd("taskRun").unwrap();
    app.cmd("choose").unwrap();
    assert!(matches!(app.review, Some(Review::Run(_))));
    approve(&mut app);
    wait(&mut app, |a| {
        output(a, "watcher listening") || !a.job_running()
    });
    assert!(app.job_running() && lock_file(&root).try_lock().is_err());

    // The existing foreground process is still waiting for its first build.
    app.cmd("launchProfiles").unwrap();
    app.cmd("choose").unwrap();
    assert!(matches!(app.review, Some(Review::Launch(_))));
    approve(&mut app);
    assert!(app.launch_waiting());
    release(&root, "first");
    wait(&mut app, |a| a.review.is_some() || !a.launch_waiting());
    assert!(matches!(app.review, Some(Review::DebugAnyway(_))));
    assert!(
        app.ui
            .review
            .get_untracked()
            .contains("Background build reported errors")
    );
    app.finish_review(app.review_id, false).unwrap();
    assert!(app.job_running() && !app.launch_waiting());
    // An already idle task must be reusable without another marker. If a
    // build completes during the failure prompt, the old decision is stale.
    app.cmd("launchProfiles").unwrap();
    app.cmd("choose").unwrap();
    approve(&mut app);
    wait(&mut app, |a| a.review.is_some() || !a.launch_waiting());
    assert!(matches!(app.review, Some(Review::DebugAnyway(_))));
    release(&root, "second");
    wait(&mut app, |a| {
        output(a, "second build complete") || !a.job_running()
    });
    assert!(output(&app, "second build complete"));
    assert!(lock_file(&root).try_lock().is_err());
    assert!(
        app.finish_review(app.review_id, true)
            .unwrap_err()
            .contains("changed")
    );
    assert!(app.review.is_none() && app.debug.client.is_none());
    app.cmd("taskStop").unwrap();
    stopped(&mut app, &root);
}

fn release(root: &Path, round: &str) {
    fs::write(root.join(format!("release.{round}")), "").unwrap();
}

fn stopped(app: &mut App, root: &Path) {
    wait(app, |a| {
        !a.job_running() && !a.launch_waiting() && lock_file(root).try_lock().is_ok()
    });
    assert!(app.review.is_none());
}

#[test]
#[ignore = "runs real watcher children in disposable workspaces and resolves the local adapter"]
fn early_exit_and_background_diagnostics_follow_the_reviewed_policy() {
    let (_temp, root) = fixture();
    let program = env::current_exe().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    for (mode, policy, ask) in [
        ("exit", "debugAnyway", true),
        ("fail", "debugAnyway", true),
        ("error", "prompt", true),
        ("error", "abort", false),
        ("error", "showErrors", false),
    ] {
        start_watcher(&mut app, &root, &program, mode, policy, false);
        release(&root, "first");
        wait(&mut app, |a| {
            a.review.is_some() || !a.launch_waiting() || a.debug.client.is_some()
        });
        assert_eq!(app.debug.serial, 0, "{mode} {policy}");
        assert_eq!(matches!(app.review, Some(Review::DebugAnyway(_))), ask);
        if ask {
            assert_eq!(app.choice, 0);
            app.finish_review(app.review_id, false).unwrap();
        }
        stopped(&mut app, &root);
        assert!(app.debug.client.is_none());
        assert_eq!(
            app.ui.tools.panel_kind.get_untracked() == "problems",
            policy == "showErrors"
        );
        if mode == "error" {
            assert!(app.jobs.problems.iter().any(|p| {
                p.severity == 1 && p.line == 2 && p.column == 5 && p.message == "first build failed"
            }));
        }
    }
}

#[test]
#[ignore = "starts temporary background tasks and checks cancellation and plan freshness"]
fn changed_or_cancelled_background_plans_release_the_process_without_launching() {
    let (_temp, root) = fixture();
    let other = tempfile::tempdir().unwrap();
    let program = env::current_exe().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    for operation in ["matcher", "taskStop", "debugStop", "workspace"] {
        start_watcher(&mut app, &root, &program, "warn", "debugAnyway", false);
        match operation {
            "matcher" => {
                // Only the marker changed. The already running watcher still
                // sends READY, but its launch no longer matches the review.
                let mut changed = watcher("warn");
                changed["problemMatcher"]["background"]["endsPattern"] = json!("^DONE$");
                configure(&root, &program, "watch", false, vec![changed]);
            }
            "workspace" => app.folder(other.path().to_owned()),
            command => app.cmd(command).unwrap(),
        }
        release(&root, "first");
        stopped(&mut app, &root);
        assert!(app.debug.client.is_none());
        assert_eq!(
            app.debug.serial,
            if operation == "workspace" { 1 } else { 0 }
        );
    }
}
