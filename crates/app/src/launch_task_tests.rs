use super::*;
#[path = "background_task_tests.rs"]
mod background_tests;
use std::{
    fs,
    time::{Duration, Instant},
};

const MODE: &str = "DEVET_TEST_LAUNCH_TASK";

/// The fixture runs this single test case as a short-lived process, with its
/// own temp workspace as cwd. No global environment mutation in the parent.
#[test]
fn task_child() {
    let Ok(mode) = env::var(MODE) else {
        return;
    };
    assert!(Path::new(".devet-hook-fixture").is_file());
    if let Some(event) = mode
        .strip_prefix("record:")
        .or_else(|| mode.strip_prefix("fail:"))
    {
        use std::io::Write;
        let fail = mode.starts_with("fail:");
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(if fail { "failures.log" } else { "order.log" })
            .unwrap();
        writeln!(log, "{event}").unwrap();
        if fail {
            drop(log);
            std::process::exit(9);
        }
        return;
    }
    match mode.as_str() {
        "init" => {
            fs::create_dir_all("out").unwrap();
            fs::write("boot.flag", "pre").unwrap();
        }
        "fail" => std::process::exit(9),
        "slow" => {
            fs::write("slow.flag", "ready").unwrap();
            thread::sleep(Duration::from_secs(20));
        }
        "after" => {
            use std::io::Write;
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("post.flag")
                .unwrap();
            writeln!(f, "after").unwrap();
        }
        _ => panic!("unknown fixture"),
    }
}

fn helper(label: &str, mode: &str) -> Value {
    json!({
        "type":"process","label":label,"hide":true,
        "command":env::current_exe().unwrap(),
        "args":["--exact","app::debugger::launch::hook_tests::task_child","--nocapture"],
        "options":{"env":{(MODE):mode}}
    })
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    fs::create_dir(root.join(".vscode")).unwrap();
    fs::write(root.join(".devet-hook-fixture"), "").unwrap();
    (temp, root)
}

fn configure(root: &Path, program: &Path, before: &str, post: bool, tasks: Vec<Value>) {
    fs::write(
        root.join(".vscode/tasks.json"),
        json!({"version":"2.0.0","tasks":tasks}).to_string(),
    )
    .unwrap();
    let mut launch = json!({"type":"lldb","name":"Demo","request":"launch","program":program,
        "preLaunchTask":before,"args":["--list"]});
    if post {
        launch["postDebugTask"] = json!({"type":"process","label":"cleanup"});
    }
    fs::write(
        root.join(".vscode/launch.json"),
        json!({"configurations":[launch]}).to_string(),
    )
    .unwrap();
}

fn task_errors(root: &Path, policy: &str) {
    fs::write(
        root.join(".vscode/settings.json"),
        json!({"debug.onTaskErrors":policy}).to_string(),
    )
    .unwrap();
}

fn choose(app: &mut App) {
    app.act(Action::Cmd("launchProfiles".into())).unwrap();
    app.cmd("choose").unwrap();
    assert!(matches!(&app.review, Some(Review::Launch(_))));
    assert_eq!(app.choice, 0);
    assert!(!app.job_running() && app.debug.client.is_none());
}

fn approve(app: &mut App) {
    assert_eq!(app.ui.palette.get_untracked(), "review");
    app.finish_review(app.review_id, true).unwrap();
}

fn wait(app: &mut App, until: impl Fn(&App) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        if until(app) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(45),
            "hook {:?}, debug {:?}, info {}, status {}, job {}, restart {:?}, console {:?}",
            app.profiles.flow.phase(),
            app.debug.state.phase,
            app.debug.state.info,
            app.ui.status.get_untracked(),
            app.ui.tools.jobs.status.get_untracked(),
            app.launch_progress(),
            app.debug
                .state
                .output
                .iter()
                .rev()
                .take(6)
                .collect::<Vec<_>>()
        );
        thread::sleep(Duration::from_millis(12));
    }
}

#[test]
#[ignore = "uses local rustc and LLDB to build a disposable program, run to cursor and finish a reviewed task"]
fn build_launch_stop_cleanup_and_recheck() {
    let (_temp, root) = fixture();
    let program = PathBuf::from(format!("out/sample{}", env::consts::EXE_SUFFIX));
    let source = root.join("sample.rs");
    fs::write(
        &source,
        concat!(
            "fn main(){\n",
            "    let value = 17;\n",
            "    println!(\"hook sample {}\", value);\n",
            "    std::fs::write(\"ran.flag\", b\"ok\").unwrap();\n",
            "}\n"
        ),
    )
    .unwrap();
    let build = json!({"label":"build","type":"process","command":"rustc","dependsOn":"init",
        "args":["-g","-C","opt-level=0","sample.rs","-o",program]});
    let tasks = vec![helper("init", "init"), build, helper("cleanup", "after")];
    configure(&root, &program, "build", true, tasks.clone());
    let win = WindowApp::new();
    win.renderer().set_viewport(1180, 790, 1.).unwrap();
    let mut app = create(&win, &root);
    app.open(source.clone(), Some((3, 1))).unwrap();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    choose(&mut app);
    let review = app.ui.review.get_untracked();
    assert!(review.contains("BEFORE LAUNCH") && review.contains("AFTER DEBUGGING"));
    assert!(review.contains("rustc") && review.contains("cleanup") && review.contains("init"));
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    app.finish_review(app.review_id, false).unwrap();
    assert!(!root.join("out").exists() && !app.job_running());
    choose(&mut app);
    approve(&mut app);
    assert!(matches!(app.profiles.flow.phase(), Stage::Pre(_)));
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "tasks");
    assert!(app.cmd("debugStart").is_err());
    assert!(app.cmd("launchProfiles").is_err());
    wait(&mut app, |a| {
        a.profiles.flow.phase() == Stage::Idle && !a.job_running()
    });
    assert!(
        root.join(&program).is_file(),
        "{}",
        app.ui.status.get_untracked()
    );
    assert_eq!(fs::read_to_string(root.join("boot.flag")).unwrap(), "pre");
    assert_eq!(fs::read_to_string(root.join("ran.flag")).unwrap(), "ok");
    assert_eq!(
        fs::read_to_string(root.join("post.flag"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(app.debug.state.phase, Phase::Ended);
    assert!(
        app.debug
            .state
            .output
            .iter()
            .any(|s| s.contains("hook sample 17"))
    );
    let first = app.debug.serial;
    app.launch_ended(first);
    app.poll();
    assert_eq!(app.profiles.flow.phase(), Stage::Idle);
    assert!(app.cmd("taskRepeat").is_err());
    // Reuse the first build. A nonzero exit may allow a launch, but only
    // after the user has reviewed the command, policy and cursor target.
    configure(
        &root,
        &program,
        "build",
        true,
        vec![helper("build", "fail:build"), helper("cleanup", "after")],
    );
    task_errors(&root, "debugAnyway");
    app.open(source.clone(), Some((3, 1))).unwrap();
    app.cmd("debugRunToCursor").unwrap();
    assert!(app.ui.review.get_untracked().contains("sample.rs:3"));
    assert!(app.ui.review.get_untracked().contains("debugAnyway"));
    assert!(matches!(app.review, Some(Review::Launch(_))));
    assert!(!app.job_running() && !root.join("failures.log").exists());
    approve(&mut app);
    wait(&mut app, |a| {
        a.review.is_some()
            || (a.debug.serial > first && selected(&a.debug.state).is_some_and(|f| f.line == 3))
    });
    assert!(app.review.is_none());
    assert_eq!(
        fs::read_to_string(root.join("failures.log"))
            .unwrap()
            .trim(),
        "build"
    );
    assert_eq!(app.profiles.flow.phase(), Stage::Debug(app.debug.serial));
    app.cmd("debugStop").unwrap();
    wait(&mut app, |a| {
        a.profiles.flow.phase() == Stage::Idle && !a.job_running()
    });
    assert_eq!(
        fs::read_to_string(root.join("post.flag"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    // Fail a real task, then explicitly opt in to the previously built artifact.
    task_errors(&root, "prompt");
    configure(
        &root,
        &program,
        "bad",
        true,
        vec![helper("bad", "fail"), helper("cleanup", "after")],
    );
    app.open(source, Some((3, 1))).unwrap();
    app.cmd("debugBreak").unwrap();
    choose(&mut app);
    approve(&mut app);
    wait(&mut app, |a| {
        matches!(a.review, Some(Review::DebugAnyway(_)))
    });
    assert_eq!(app.choice, 0);
    approve(&mut app);
    wait(&mut app, |a| a.debug.state.phase == Phase::Paused);
    configure(
        &root,
        &program,
        "bad",
        true,
        vec![helper("bad", "fail"), helper("cleanup", "init")],
    );
    // A Rust macro can have several breakpoint locations on the same line.
    // End this session explicitly so no further hit can block post validation.
    app.cmd("debugStop").unwrap();
    wait(&mut app, |a| a.profiles.flow.phase() == Stage::Idle);
    assert!(
        app.ui
            .status
            .get_untracked()
            .contains("postDebugTask changed")
    );
    assert_eq!(
        fs::read_to_string(root.join("post.flag"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    eprintln!(
        "Verified reviewed rustc build → LLDB launch → cleanup, Run to Cursor → Stop → cleanup, failed build override and changed post-task rejection"
    );
}

#[test]
#[ignore = "runs temporary failing child jobs and resolves the installed adapter for review"]
fn failed_launch_policy_opens_problems_only_when_requested_and_rechecks_the_review() {
    let (_temp, root) = fixture();
    let exe = env::current_exe().unwrap();
    configure(&root, &exe, "test", false, vec![helper("test", "fail:pre")]);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let finished = |a: &App| {
        a.review.is_some() || a.debug.client.is_some() || (!a.job_running() && !a.launch_waiting())
    };
    for policy in ["prompt", "abort", "showErrors"] {
        // The first iteration has no settings.json: prompting must be the default.
        if policy != "prompt" {
            task_errors(&root, policy);
        }
        choose(&mut app);
        assert!(
            app.ui
                .review
                .get_untracked()
                .contains(&format!("debug.onTaskErrors = {policy}"))
        );
        assert_eq!(app.ui.choices.get_untracked().len(), 2);
        approve(&mut app);
        wait(&mut app, finished);
        if policy == "prompt" {
            assert!(matches!(app.review, Some(Review::DebugAnyway(_))));
            assert!(app.ui.review.get_untracked().contains("Exit code 9"));
            assert_eq!(app.choice, 0);
            let rows = app.ui.choices.get_untracked();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[2].label, "Show Errors");
            assert!(rows[2].action == Action::ReviewProblems(app.review_id));
            app.act(rows[2].action.clone()).unwrap();
        }
        assert!(app.review.is_none() && app.ui.palette.get_untracked().is_empty());
        assert_eq!(app.profiles.flow.phase(), Stage::Idle);
        assert_eq!(
            app.ui.tools.panel_kind.get_untracked() == "problems",
            policy != "abort"
        );
        assert_eq!(app.debug.serial, 0);
        assert!(app.debug.client.is_none());
    }

    // Neither approving an obsolete review nor editing the policy while the
    // failed task's result is queued should launch the reviewed program.
    task_errors(&root, "abort");
    choose(&mut app);
    task_errors(&root, "debugAnyway");
    assert!(
        app.finish_review(app.review_id, true)
            .unwrap_err()
            .contains("changed")
    );
    assert!(!app.job_running() && !app.launch_waiting());
    choose(&mut app);
    approve(&mut app);
    task_errors(&root, "abort");
    wait(&mut app, finished);
    assert!(app.review.is_none() && app.debug.client.is_none());
    assert_eq!(app.debug.serial, 0);
    assert!(app.ui.status.get_untracked().contains("changed"));
    assert_eq!(
        fs::read_to_string(root.join("failures.log"))
            .unwrap()
            .lines()
            .count(),
        4
    );

    // A spawn failure is not an exit code, and must not reuse the previous 9.
    let mut missing = helper("test", "init");
    missing["command"] = json!(root.join("missing-task-command"));
    configure(&root, &exe, "test", false, vec![missing]);
    task_errors(&root, "debugAnyway");
    choose(&mut app);
    approve(&mut app);
    wait(&mut app, finished);
    assert!(matches!(app.review, Some(Review::DebugAnyway(_))));
    assert!(
        app.ui
            .review
            .get_untracked()
            .contains("Task execution error")
    );
    app.finish_review(app.review_id, false).unwrap();
    assert_eq!(app.debug.serial, 0);
    assert!(!app.launch_waiting() && !app.job_running());
}

#[test]
#[ignore = "starts only child fixture jobs and uses the installed adapter path for review"]
fn blocked_replaced_cancelled_and_stale_tasks_never_launch() {
    let (_temp, root) = fixture();
    let exe = env::current_exe().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    configure(&root, &exe, "test", false, vec![helper("test", "init")]);
    choose(&mut app);
    configure(&root, &exe, "test", false, vec![helper("test", "fail")]);
    assert!(
        app.finish_review(app.review_id, true)
            .unwrap_err()
            .contains("changed")
    );
    assert!(!app.job_running());
    choose(&mut app);
    approve(&mut app);
    app.cmd("commands").unwrap();
    wait(&mut app, |a| a.profiles.flow.phase() == Stage::Decision);
    assert_eq!(app.ui.palette.get_untracked(), "commands");
    app.act(Action::Cmd("dismiss".into())).unwrap();
    app.poll();
    assert_eq!(app.choice, 0);
    assert!(matches!(app.review, Some(Review::DebugAnyway(_))));
    let expired = app.ui.choices.get_untracked()[1].action.clone();
    let expired_problems = app.ui.choices.get_untracked()[2].action.clone();
    app.finish_review(app.review_id, false).unwrap();
    assert!(app.profiles.flow.phase() == Stage::Idle && app.debug.client.is_none());
    app.cmd("debugStart").unwrap();
    app.act(expired).unwrap();
    app.act(expired_problems).unwrap();
    assert!(matches!(app.review, Some(Review::Launch(_))));
    assert_ne!(app.ui.tools.panel_kind.get_untracked(), "problems");
    assert!(!app.job_running());
    app.finish_review(app.review_id, false).unwrap();
    configure(&root, &exe, "test", false, vec![helper("test", "init")]);
    choose(&mut app);
    approve(&mut app);
    configure(&root, &exe, "test", false, vec![helper("test", "slow")]);
    wait(&mut app, |a| !a.job_running());
    assert!(app.debug.client.is_none() && app.ui.status.get_untracked().contains("changed"));
    // Cancellation must not be mistaken for an ordinary nonzero exit.
    task_errors(&root, "debugAnyway");
    for cancel in ["taskStop", "debugStop", "workspace"] {
        let flag = root.join("slow.flag");
        if flag.exists() {
            fs::remove_file(&flag).unwrap();
        }
        choose(&mut app);
        approve(&mut app);
        wait(&mut app, |_| flag.exists());
        let Stage::Pre(old) = app.profiles.flow.phase() else {
            panic!()
        };
        if cancel == "workspace" {
            let other = tempfile::tempdir().unwrap();
            app.folder(other.path().to_owned());
        } else {
            app.cmd(cancel).unwrap();
        }
        wait(&mut app, |a| !a.job_running() && !a.launch_waiting());
        app.hook_finished(old, Outcome::Success, tasks::Failure::Exit(0));
        app.poll();
        assert_eq!(app.debug.serial, if cancel == "workspace" { 1 } else { 0 });
        assert!(app.debug.client.is_none() && app.review.is_none());
    }
    eprintln!(
        "Verified task review and launch revalidation, decline, taskStop, Shift+F5 and workspace cancellation"
    );
}

#[test]
#[ignore = "uses a reviewed child task with the installed adapter path, without starting the adapter"]
fn cursor_changes_and_missing_artifact_block_after_prelaunch() {
    let (_temp, root) = fixture();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let file = root.join("sample.txt");
    fs::write(&file, "first\nnext\n").unwrap();
    app.open(file, Some((1, 1))).unwrap();
    configure(
        &root,
        Path::new("out/missing"),
        "test",
        false,
        vec![helper("test", "init")],
    );
    choose(&mut app);
    approve(&mut app);
    wait(&mut app, |a| !a.job_running());
    assert!(app.debug.client.is_none() && !app.launch_waiting());
    assert!(app.ui.status.get_untracked().contains("missing"));
    app.cmd("debugRunToCursor").unwrap();
    approve(&mut app);
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 2, 1, false);
    wait(&mut app, |a| !a.job_running());
    assert_eq!(app.debug.serial, 0);
    assert!(app.ui.status.get_untracked().contains("target changed"));
}

#[path = "debug_restart_tests.rs"]
mod restart_tests;
