use super::*;

fn sample(root: &Path) -> (PathBuf, Value) {
    let file = root.join("sample.rs");
    let program = root.join(format!("sample{}", env::consts::EXE_SUFFIX));
    fs::write(
        &file,
        concat!(
            "fn main() {\n",
            "    let subtotal = 17;\n",
            "    let value = subtotal + 1;\n",
            "    println!(\"done {}\",value);\n",
            "    if std::env::args().nth(1).as_deref() == Some(\"running\") {\n",
            "        use std::io::Write;\n",
            "        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(\"run.log\").unwrap();\n",
            "        writeln!(f, \"{}\", std::process::id()).unwrap();\n",
            "        drop(f);\n",
            "        std::thread::sleep(std::time::Duration::from_secs(30));\n",
            "    }\n",
            "}\n"
        ),
    )
    .unwrap();
    let output = std::process::Command::new("rustc")
        .current_dir(root)
        .args(["-g", "-C", "opt-level=0", "sample.rs", "-o"])
        .arg(&program)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        file,
        json!({"type":"lldb","name":"Sample","request":"launch","program":program,"args":["first"]}),
    )
}

fn config(root: &Path, launch: &Value) {
    fs::write(
        root.join(".vscode/launch.json"),
        json!({"configurations":[launch]}).to_string(),
    )
    .unwrap();
}

fn write_hooks(root: &Path, before: &str, after: &str) {
    let tasks = vec![
        helper("pre-restart", before),
        helper("post-debug", "record:post-debug"),
        helper("build", "record:build"),
        helper("post-restart", after),
    ];
    fs::write(
        root.join(".vscode/tasks.json"),
        json!({"tasks":tasks}).to_string(),
    )
    .unwrap();
}

fn order(root: &Path) -> Vec<String> {
    fs::read_to_string(root.join("order.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn hooks(launch: &mut Value) {
    launch["preRestartTask"] = json!({"type":"process","label":"pre-restart"});
    launch["postDebugTask"] = json!("post-debug");
    launch["preLaunchTask"] = json!("build");
    launch["postRestartTask"] = json!("post-restart");
}

fn start(app: &mut App, source: PathBuf) {
    app.open(source, Some((3, 1))).unwrap();
    app.cmd("debugBreak").unwrap();
    app.set_watches(vec![Watch::new("subtotal".into())])
        .unwrap();
    choose(app);
    approve(app);
    wait(app, |a| {
        selected(&a.debug.state).is_some_and(|f| f.line == 3)
            && a.debug.state.watches[0].value.is_some()
    });
}

fn restart(app: &mut App) {
    app.cmd("debugRestart").unwrap();
    assert!(matches!(app.review, Some(Review::Restart(_))));
    assert_eq!(app.choice, 0);
    approve(app);
    assert!(app.cmd("debugRestart").is_err());
}

// Keep the launch and breakpoint fixture alive across this check. Every
// failed task writes a marker before exiting so skipping a step cannot pass.
fn verify_restart_failure_policy(app: &mut App, root: &Path) {
    let old = app.debug.serial;
    let paused = app.debug.state.paused_at();
    let labels = ["pre-restart", "post-debug", "build", "post-restart"];
    let tasks = labels.map(|label| helper(label, &format!("fail:{label}")));
    fs::write(
        root.join(".vscode/tasks.json"),
        json!({"tasks":tasks}).to_string(),
    )
    .unwrap();

    app.cmd("debugRestart").unwrap();
    task_errors(root, "debugAnyway");
    assert!(
        app.finish_review(app.review_id, true)
            .unwrap_err()
            .contains("changed")
    );
    assert_eq!(app.debug.state.paused_at(), paused);
    assert!(!root.join("failures.log").exists());
    app.cmd("debugRestart").unwrap();
    assert!(
        app.ui
            .review
            .get_untracked()
            .contains("debug.onTaskErrors = debugAnyway")
    );
    assert!(matches!(app.review, Some(Review::Restart(_))));
    approve(app);
    // Restart setup and previous-session cleanup always require a choice.
    // The two launch-related failures should then advance automatically.
    for field in ["preRestartTask", "postDebugTask"] {
        wait(app, |a| a.review.is_some() || !a.launch_waiting());
        assert!(matches!(app.review, Some(Review::RestartAnyway(_))));
        assert!(app.ui.review.get_untracked().contains(field));
        assert_eq!(app.choice, 0);
        assert!(app.ui.choices.get_untracked()[2].action == Action::ReviewProblems(app.review_id));
        approve(app);
    }
    wait(app, |a| {
        a.review.is_some()
            || (!a.launch_waiting()
                && (a.debug.client.is_none()
                    || selected(&a.debug.state).is_some_and(|f| f.line == 3)))
    });
    assert!(app.review.is_none(), "{}", app.ui.review.get_untracked());
    assert_eq!(app.debug.serial, old + 1);
    assert_eq!(app.debug.state.phase, Phase::Paused);
    assert_eq!(
        fs::read_to_string(root.join("failures.log"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        labels
    );
}

#[test]
fn reject_missing_session_and_attached_targets() {
    let (_temp, root) = fixture();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    assert!(
        app.cmd("debugRestart")
            .unwrap_err()
            .contains("Start debugging")
    );
    app.debug.state.phase = Phase::Running;
    app.debug.state.attached = true;
    assert!(app.cmd("debugRestart").unwrap_err().contains("attached"));
    assert!(app.review.is_none() && !app.launch_waiting());
}

#[test]
#[cfg(windows)]
#[ignore = "uses rustc and LLDB to verify both process identities during a running restart"]
fn restart_while_running_verifies_process_exit() {
    let (_temp, root) = fixture();
    let (_, mut launch) = sample(&root);
    launch["args"] = json!(["running"]);
    hooks(&mut launch);
    config(&root, &launch);
    write_hooks(&root, "record:pre-restart", "record:post-restart");
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    choose(&mut app);
    approve(&mut app);
    let pids = || {
        fs::read_to_string(root.join("run.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|p| p.parse::<u32>().ok())
            .collect::<Vec<_>>()
    };
    wait(&mut app, |a| {
        a.debug.state.phase == Phase::Running && !pids().is_empty()
    });
    restart(&mut app);
    wait(&mut app, |a| {
        !a.launch_waiting()
            && (a.debug.state.phase == Phase::Ended
                || (a.debug.state.phase == Phase::Running && pids().len() == 2))
    });
    assert_eq!(
        app.debug.state.phase,
        Phase::Running,
        "{} {:?}",
        app.ui.status.get_untracked(),
        app.debug.state.output
    );
    let ids = pids();
    assert_ne!(ids[0], ids[1]);
    let mut sampler = devet_processes::Sampler::default();
    let processes = sampler.sample().unwrap();
    assert!(!processes.iter().any(|p| p.id.pid == ids[0]));
    assert!(processes.iter().any(|p| p.id.pid == ids[1]));
    app.cmd("debugStop").unwrap();
    wait(&mut app, |a| {
        a.debug.client.is_none() && !a.launch_waiting()
    });
    assert!(app.debug.state.termination_confirmed);
    assert!(!sampler.sample().unwrap().iter().any(|p| p.id.pid == ids[1]));
    assert_eq!(
        order(&root),
        [
            "build",
            "pre-restart",
            "post-debug",
            "build",
            "post-restart",
            "post-debug"
        ]
    );
    eprintln!("Running LLDB launch restarted with a new PID and both fixture processes exited");
}

#[test]
#[ignore = "uses rustc and LLDB to restart a launched program with a real breakpoint"]
fn restart_keeps_breakpoint_watch_and_console() {
    let (_temp, root) = fixture();
    let settings = root.join(".vscode/settings.json");
    fs::write(&settings, r#"{"debug.autoExpandLazyVariables":"off"}"#).unwrap();
    let (source, launch) = sample(&root);
    config(&root, &launch);
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    start(&mut app, source.clone());
    let id = app.debug.serial;
    let paused = app.debug.state.paused_at().unwrap();
    let native = app.debug.state.supports_restart;
    let original_watch = app.debug.state.watches[0].entry();
    let original = app.debug.state.console.clone();
    assert!(!original.is_empty());
    app.act(Action::DebugMotion(id, Some(paused), "debugRestart"))
        .unwrap();
    app.finish_review(app.review_id, false).unwrap();
    assert_eq!(app.debug.state.paused_at(), Some(paused));
    assert!(app.debug.client.is_some() && !app.launch_waiting());
    assert!(!app.debug.state.auto_expand_lazy);
    app.cmd("debugRestart").unwrap();
    fs::write(&settings, r#"{"debug.autoExpandLazyVariables":"on"}"#).unwrap();
    assert!(
        app.finish_review(app.review_id, true)
            .unwrap_err()
            .contains("review again")
    );
    assert_eq!(app.debug.state.paused_at(), Some(paused));
    assert!(!app.debug.state.auto_expand_lazy);
    restart(&mut app);
    wait(&mut app, |a| {
        let s = &a.debug.state;
        (s.phase == Phase::Ended && !a.launch_waiting())
            || ((s.restart_count > 0 || a.debug.serial > id)
                && !s.restart_pending
                && selected(s).is_some_and(|f| f.line == 3)
                && s.watches[0].value.is_some()
                && locate(&s.verified, &source) == [3])
    });
    let s = &app.debug.state;
    assert_eq!(s.phase, Phase::Paused, "{s:?}");
    assert_eq!(app.debug.serial == id, native);
    assert!(s.auto_expand_lazy);
    assert_ne!((app.debug.serial, s.paused_at()), (id, Some(paused)));
    assert_eq!(s.watches[0].expression, "subtotal");
    assert_eq!(s.watches[0].entry(), original_watch);
    assert!(
        s.watches[0].value.as_ref().unwrap().contains("17"),
        "{:?}",
        s.watches
    );
    assert!(s.console.iter().any(|row| row.text == original[0].text));
    assert!(
        app.act(Action::DebugMotion(id, Some(paused), "debugRestart"))
            .is_err()
    );
    app.cmd("debugStop").unwrap();
    wait(&mut app, |a| a.debug.client.is_none());
    eprintln!(
        "LLDB restart native={native}, hit line 3 again, verified watch subtotal=17 and preserved console"
    );
}

#[test]
#[ignore = "runs rustc, LLDB and isolated debug jobs to verify reconfiguration and the full restart chain"]
fn restart_reloads_reordered_profile_runs_tasks_once_and_blocks_changed_plans() {
    let (_temp, root) = fixture();
    let (source, mut launch) = sample(&root);
    hooks(&mut launch);
    config(&root, &launch);
    write_hooks(&root, "record:pre-restart", "record:post-restart");
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    start(&mut app, source.clone());
    let first = app.debug.serial;
    assert_eq!(order(&root), ["build"]);
    let old_stop = app.debug.state.paused_at();
    app.cmd("debugRestart").unwrap();
    let review = app.ui.review.get_untracked();
    let fields = [
        "preRestartTask",
        "postDebugTask",
        "preLaunchTask",
        "postRestartTask",
    ]
    .map(|s| review.find(s).unwrap());
    assert!(fields.windows(2).all(|p| p[0] < p[1]));
    launch["args"] = json!(["second"]);
    let other = json!({"name":"Other","request":"launch","program":"missing"});
    fs::write(
        root.join(".vscode/launch.json"),
        json!({"configurations":[other,launch]}).to_string(),
    )
    .unwrap();
    assert!(
        app.finish_review(app.review_id, true)
            .unwrap_err()
            .contains("changed")
    );
    assert_eq!(app.debug.state.paused_at(), old_stop);
    assert_eq!(order(&root), ["build"]);
    restart(&mut app);
    let ticket = app.profiles.ticket;
    app.restart_ready(ticket);
    assert!(!app.job_running());
    wait(&mut app, |a| {
        !a.launch_waiting()
            && (a.debug.state.phase == Phase::Ended
                || (a.debug.serial > first
                    && selected(&a.debug.state).is_some_and(|f| f.line == 3)
                    && a.debug.state.watches[0].value.is_some()))
    });
    assert_eq!(
        app.debug.state.phase,
        Phase::Paused,
        "{}",
        app.ui.status.get_untracked()
    );
    assert_eq!(app.debug.serial, first + 1);
    assert_eq!(app.profiles.selected, Some(1));
    assert_eq!(
        app.debug.launched.as_ref().unwrap().arguments["args"],
        json!(["second"])
    );
    assert_eq!(
        order(&root),
        [
            "build",
            "pre-restart",
            "post-debug",
            "build",
            "post-restart"
        ]
    );
    assert!(
        app.debug
            .state
            .output
            .iter()
            .any(|line| line.contains("Restarting debug session"))
    );
    app.launch_ended(first);
    app.restart_ready(ticket);
    assert!(
        app.act(Action::DebugMotion(first, old_stop, "debugRestart"))
            .is_err()
    );
    assert_eq!(app.profiles.flow.phase(), Stage::Debug(first + 1));
    app.cmd("debugStop").unwrap();
    wait(&mut app, |a| {
        a.debug.client.is_none() && !a.launch_waiting() && !a.job_running()
    });
    assert_eq!(
        order(&root),
        [
            "build",
            "pre-restart",
            "post-debug",
            "build",
            "post-restart",
            "post-debug"
        ]
    );
    eprintln!(
        "LLDB stopped, ran preRestartTask → postDebugTask → preLaunchTask → postRestartTask, hit same breakpoint with new arguments and stopped with cleanup once"
    );
}

#[test]
#[ignore = "uses local LLDB and temporary failing tasks to check restart decisions, cancellation and plan freshness"]
fn restart_failure_decision_and_cancellation_do_not_relaunch_unreviewed_code() {
    let (_temp, root) = fixture();
    let (source, mut launch) = sample(&root);
    hooks(&mut launch);
    config(&root, &launch);
    write_hooks(&root, "fail", "record:post-restart");
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    start(&mut app, source);
    verify_restart_failure_policy(&mut app, &root);
    write_hooks(&root, "fail", "record:post-restart");
    let id = app.debug.serial;
    restart(&mut app);
    wait(&mut app, |a| {
        matches!(a.review, Some(Review::RestartAnyway(_)))
    });
    let expired = app.ui.choices.get_untracked()[1].action.clone();
    assert_eq!(app.choice, 0);
    app.finish_review(app.review_id, false).unwrap();
    app.act(expired).unwrap();
    app.poll();
    assert!(!app.launch_waiting() && app.debug.client.is_none());
    assert_eq!(app.debug.serial, id);
    assert_eq!(order(&root), ["build"]);
    app.cmd("debugStart").unwrap();
    approve(&mut app);
    wait(&mut app, |a| selected(&a.debug.state).is_some());
    restart(&mut app);
    wait(&mut app, |a| {
        matches!(a.review, Some(Review::RestartAnyway(_)))
    });
    write_hooks(&root, "fail", "record:replaced");
    approve(&mut app);
    wait(&mut app, |a| !a.launch_waiting());
    assert!(app.ui.status.get_untracked().contains("changed"));
    assert_eq!(order(&root), ["build", "build"]);
    write_hooks(&root, "slow", "record:post-restart");
    app.cmd("debugStart").unwrap();
    approve(&mut app);
    wait(&mut app, |a| selected(&a.debug.state).is_some());
    restart(&mut app);
    wait(&mut app, |_| root.join("slow.flag").exists());
    let ticket = app.profiles.ticket;
    app.cmd("debugStop").unwrap();
    app.restart_ready(ticket);
    wait(&mut app, |a| !a.job_running());
    assert!(app.debug.client.is_none() && !app.launch_waiting());
    assert_eq!(app.debug.serial, id + 2);
    assert_eq!(order(&root), ["build", "build", "build"]);
    // Switch roots while the old session's delay callback is still outstanding.
    app.cmd("debugStart").unwrap();
    approve(&mut app);
    wait(&mut app, |a| selected(&a.debug.state).is_some());
    restart(&mut app);
    let ticket = app.profiles.ticket;
    wait(&mut app, |a| a.debug.client.is_none());
    let other = tempfile::tempdir().unwrap();
    app.folder(other.path().to_owned());
    app.restart_ready(ticket);
    app.poll();
    assert!(!app.job_running() && !app.launch_waiting() && app.debug.client.is_none());
    assert_eq!(order(&root), ["build", "build", "build", "build"]);
    eprintln!(
        "Restart failure default cancellation, stale approval, changed task, Shift+F5 and workspace switch verified"
    );
}
