use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};

fn pump(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(app) {
        app.poll();
        if start.elapsed() > Duration::from_secs(75) {
            panic!("Timeout: {}", app.ui.status.get_untracked());
        }
        thread::sleep(Duration::from_millis(10));
    }
}
fn approve(app: &mut App, expected_panel: &str) {
    assert_eq!(app.ui.palette.get_untracked(), "review");
    assert_eq!(app.choice, 0);
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), expected_panel);
    pump(app, |a| a.jobs.run.is_none());
}
fn log(app: &App) -> String {
    app.jobs
        .lines
        .iter()
        .map(|(_, _, s)| s.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn task_review_cancellation_stale_config_and_workspace_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.cmd("taskConfigure").unwrap();
    app.cmd("taskBuild").unwrap();
    assert!(app.ui.review.get_untracked().contains("cargo"));
    app.finish_review(app.review_id, false).unwrap();
    assert!(app.jobs.run.is_none());
    app.cmd("taskBuild").unwrap();
    fs::write(root.join(".vscode/tasks.json"), r#"{"tasks":[]}"#).unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert!(app.jobs.run.is_none());
    let old = app.jobs.serial;
    app.reset_jobs();
    app.poll_job(old);
    assert!(app.jobs.lines.is_empty());
}

#[test]
#[ignore = "runs a reviewed local shell task emitting a compiler diagnostic"]
fn configured_task_captures_a_real_shell_diagnostic_and_navigates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join(".vscode")).unwrap();
    fs::write(root.join("main.c"), "int main() {\n  bad;\n}\n").unwrap();
    fs::write(
        root.join(".vscode/tasks.json"),
        r#"{
        "version":"2.0.0",
        "tasks":[{"type":"shell","label":"Inspect warnings","group":"build",
            "command":"echo","args":["main.c:2:3: warning: sample diagnostic"],
            "problemMatcher":"$gcc"}]
    }"#,
    )
    .unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.cmd("taskBuild").unwrap();
    assert!(app.jobs.run.is_none());
    assert!(app.ui.review.get_untracked().contains("sample diagnostic"));
    approve(&mut app, "tasks");
    assert!(app.jobs.state.starts_with("Succeeded"), "{}", log(&app));
    assert!(app.jobs.tests.history.runs().is_empty());
    let issues = app.ui.tools.problems.rows.get_untracked();
    assert_eq!(issues.len(), 2, "{}", log(&app));
    assert_eq!(issues[0].icon, "group-open");
    assert_eq!(issues[1].label, "sample diagnostic");
    app.act(issues[1].action.clone()).unwrap();
    assert_eq!(app.ui.cursor.get_untracked(), "Ln 2, Col 3");
    eprintln!("Shell task · stdout → Problems → main.c:2:3");
}

#[test]
fn task_problems_are_navigable_and_independent_of_language_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    let path = root.join("file.txt");
    fs::write(&path, "ok\nbad\n").unwrap();
    app.jobs.problems.push(Problem {
        path: path.clone(),
        line: 2,
        column: 2,
        severity: 1,
        message: "task error".into(),
    });
    app.refresh_problems();
    assert_eq!(app.ui.tools.problems.rows.get_untracked().len(), 2);
    app.cmd("nextProblem").unwrap();
    assert_eq!(app.tabs.current().unwrap().path, Some(path));
    assert_eq!(app.ui.cursor.get_untracked(), "Ln 2, Col 2");
    app.reset_jobs();
    assert!(app.ui.tools.problems.rows.get_untracked().is_empty());
}

#[test]
#[ignore = "starts a local Cargo process in a disposable, dependency-free test package"]
fn native_test_explorer_executes_selected_tests_and_jumps_to_failure() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='devet_fixture'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    let path = root.join("src/lib.rs");
    fs::write(&path,"#[test] fn good() { println!(\"successful message\"); }\n#[test] fn broken() {\n    assert_eq!(1,2);\n}\n#[test] #[ignore] fn slow() {}\n").unwrap();
    let window = WindowApp::new();
    window.renderer().set_viewport(1050, 700, 1.).unwrap();
    let mut app = create(&window, &root);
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
    app.cmd("testsView").unwrap();
    pump(&mut app, |a| {
        !a.ui.tools.jobs.tests.get_untracked().is_empty()
    });
    settle();
    assert_eq!(app.ui.tools.jobs.tests.get_untracked().len(), 4);
    assert!(app.jobs.run.is_none());
    app.editor_options.open_results = editor_options::OpenResults::Failure;
    app.cmd("testsRun").unwrap();
    assert!(app.ui.review.get_untracked().contains("--exact"));
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(
        app.ui.activity.tests.get_untracked(),
        ui::TestBadge::Running
    );
    assert_ne!(app.ui.tools.panel_kind.get_untracked(), "test-results");
    settle();
    pump(&mut app, |a| a.jobs.run.is_none());
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "test-results");
    app.editor_options.open_results = editor_options::OpenResults::Start;
    assert_eq!(
        app.ui.activity.tests.get_untracked(),
        ui::TestBadge::Count(1, "failed tests")
    );
    for (mode, expected) in [
        (
            editor_options::TestCount::Skipped,
            ui::TestBadge::Count(1, "skipped tests"),
        ),
        (editor_options::TestCount::Off, ui::TestBadge::None),
        (
            editor_options::TestCount::Passed,
            ui::TestBadge::Count(1, "passed tests"),
        ),
        (
            editor_options::TestCount::Failed,
            ui::TestBadge::Count(1, "failed tests"),
        ),
    ] {
        app.editor_options.test_count = mode;
        app.update_test_badge();
        assert_eq!(app.ui.activity.tests.get_untracked(), expected);
    }
    settle();
    let rows = app.ui.tools.jobs.tests.get_untracked();
    let status = |name: &str| rows.iter().find(|r| r.title == name).unwrap().style.clone();
    assert_eq!(status("good"), "passed", "{}", log(&app));
    assert_eq!(status("broken"), "failed", "{}", log(&app));
    assert_eq!(status("slow"), "skipped", "{}", log(&app));
    let first = app.jobs.serial;
    let history = &app.jobs.tests.history;
    assert_eq!(history.runs().len(), 1);
    assert!(!history.runs()[0].continuous);
    let index = history.runs()[0]
        .cases
        .iter()
        .position(|c| c.name == "broken")
        .unwrap();
    let good = history.runs()[0]
        .cases
        .iter()
        .position(|c| c.name == "good")
        .unwrap();
    let captured = history.messages(first, good);
    assert_eq!(captured.len(), 1, "{}", log(&app));
    assert!(
        !captured[0].error && captured[0].text == "successful message",
        "{captured:?}"
    );
    assert!(history.messages(first, index).last().unwrap().error);
    let failure = format!("testing.results.failure:{first}:{index}");
    app.cmd(&failure).unwrap();
    assert!(app.ui.cursor.get_untracked().starts_with("Ln 3,"));
    app.cmd(&format!("testing.results.source:{first}:{index}"))
        .unwrap();
    assert!(app.ui.cursor.get_untracked().starts_with("Ln 2,"));
    let broken = rows.iter().find(|r| r.title == "broken").unwrap();
    app.act(broken.failure.clone().unwrap()).unwrap();
    assert_eq!(app.tabs.current().unwrap().path.as_ref(), Some(&path));
    assert!(app.ui.cursor.get_untracked().starts_with("Ln 3,"));
    app.cmd("testsFailed").unwrap();
    let review = app.ui.review.get_untracked();
    assert!(review.contains("broken") && !review.contains("good"));
    app.finish_review(app.review_id, false).unwrap();
    let one = rows.iter().find(|r| r.title == "good").unwrap().run.clone();
    app.cmd(&one).unwrap();
    approve(&mut app, "test-results");
    assert!(app.jobs.state.starts_with("Succeeded"), "{}", log(&app));
    assert!(log(&app).contains("1 passed"));
    assert_eq!(app.ui.activity.tests.get_untracked(), ui::TestBadge::None);
    app.cmd("testing.showMostRecentOutput").unwrap();
    settle();
    let panel = app.ui.tools.jobs.results.panel.get_untracked();
    assert!(
        panel.lines.iter().any(|l| l.text.contains("1 passed")),
        "{panel:?}"
    );
    assert!(!panel.lines.iter().any(|l| l.text.contains("panicked")));
    app.cmd("taskClear").unwrap();
    assert_eq!(app.jobs.tests.history.runs().len(), 2);
    let version = app.jobs.tests.version;
    app.cmd("testsRefresh").unwrap();
    assert!(app.cmd(&one).is_err());
    assert_ne!(version, app.jobs.tests.version);
    pump(&mut app, |a| a.jobs.tests.ready);
    // The historical failed-only operation must follow identity after
    // reordering. A new sibling must never enter the reviewed plan.
    fs::write(
        &path,
        "#[test] fn added() {}\n#[test] fn good() {}\n#[test] fn broken() {}\n",
    )
    .unwrap();
    let rerun = format!("testing.results.run:{first}:failed");
    app.cmd(&rerun).unwrap();
    pump(&mut app, |a| a.jobs.tests.pending.is_none());
    let review = app.ui.review.get_untracked();
    assert!(
        review.contains("broken") && !review.contains("good") && !review.contains("added"),
        "{review}"
    );
    approve(&mut app, "test-results");
    assert_eq!(app.jobs.tests.history.runs().len(), 3);
    assert_eq!(
        app.jobs.tests.history.outcomes(first)[index].state,
        devet_testing::State::Failed
    );
    assert!(log(&app).contains("1 passed"));
    app.cmd("testing.reRunLastRun").unwrap();
    pump(&mut app, |a| a.jobs.tests.pending.is_none());
    assert!(app.ui.review.get_untracked().contains("broken"));
    app.finish_review(app.review_id, false).unwrap();
    fs::write(&path, "#[test] fn replacement() {}\n").unwrap();
    app.cmd(&rerun).unwrap();
    pump(&mut app, |a| a.jobs.tests.pending.is_none());
    assert!(app.review.is_none() && !app.job_running());
    app.cmd("testing.clearTestResults").unwrap();
    settle();
    assert!(!app.ui.tools.jobs.has_results.get_untracked());
    assert!(app.jobs.tests.history.runs().is_empty());
    assert!(app.cmd(&rerun).is_err());
    assert!(app.cmd(&failure).is_err());
    assert!(app.cmd("testing.showMostRecentOutput").is_err());
    assert!(log(&app).contains("1 passed"));
    eprintln!(
        "Test tree · passed, failed, ignored, source jump, rerun and stale selection verified"
    );
}

#[test]
fn history_settings_and_ignore_policy_survive_review_and_reset() {
    use editor_options::{OpenResults, Settings};
    for (setting, expected) in [
        ("neverOpen", OpenResults::Never),
        ("openOnTestFailure", OpenResults::Failure),
        ("openOnTestStart", OpenResults::Start),
        ("openExplorerOnTestStart", OpenResults::Explorer),
        ("invalid", OpenResults::Start),
    ] {
        let config = serde_json::json!({"testing.automaticallyOpenTestResults":setting});
        assert_eq!(
            Settings::read(config.as_object().unwrap()).open_results,
            expected
        );
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "#[test] #[ignore] fn slow() {}").unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.cmd("testsRun").unwrap();
    pump(&mut app, |a| a.jobs.tests.pending.is_none());
    assert!(app.ui.review.get_untracked().contains("--exact"));
    assert!(!app.ui.review.get_untracked().contains("--ignored"));
    app.finish_review(app.review_id, false).unwrap();
    let direct = app
        .ui
        .tools
        .jobs
        .tests
        .get_untracked()
        .iter()
        .find(|r| r.title == "slow")
        .unwrap()
        .run
        .clone();
    app.cmd(&direct).unwrap();
    assert!(app.ui.review.get_untracked().contains("--ignored"));
    app.finish_review(app.review_id, false).unwrap();
    let suite = &mut app.jobs.tests;
    suite.begin(1, &[0], true);
    suite.history.line(0, false, "test slow ... ignored");
    suite.finish(true, false, None);
    for (command, ignored) in [
        ("testing.reRunLastRun", false),
        ("testing.results.run:1:case:0", true),
    ] {
        app.cmd(command).unwrap();
        pump(&mut app, |a| a.jobs.tests.pending.is_none());
        assert_eq!(app.ui.review.get_untracked().contains("--ignored"), ignored);
        app.finish_review(app.review_id, false).unwrap();
    }
    assert!(app.cmd("testing.results.source:1:4").is_err());
    assert!(app.cmd("testing.results.run:1:case:0:1").is_err());
    app.cmd("testing.results").unwrap();
    assert!(app.ui.tools.jobs.has_results.get_untracked());
    app.cmd("testing.reRunLastRun").unwrap();
    app.reset_jobs();
    app.poll();
    assert!(!app.ui.tools.jobs.has_results.get_untracked());
    assert!(
        app.ui
            .tools
            .jobs
            .results
            .panel
            .get_untracked()
            .rows
            .is_empty()
    );
    assert!(app.review.is_none());
    assert!(app.cmd("testing.results.source:1:0").is_err());
}

#[test]
#[ignore = "requires Cargo, Rust debug symbols and lldb-dap"]
fn real_test_debugger_builds_breaks_and_runs_exact_targets() {
    use devet_testing::{State, results::Status};
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='debug_suite'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    let path = root.join("src/lib.rs");
    let src = "#[test] fn first(){\n    let v=std::hint::black_box(17);\n    assert_eq!(v,42);\n}\n#[test] #[ignore] fn deferred(){}\n";
    fs::write(&path, src).unwrap();
    fs::write(
        root.join("tests/second.rs"),
        "#[test] fn other(){std::fs::write(\"ran.txt\", \"yes\").unwrap();}\n",
    )
    .unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.open(path.clone(), Some((1, 1))).unwrap();
    app.cmd("testing.debugAll").unwrap();
    pump(&mut app, |a| a.review.is_some());
    assert_eq!(app.choice, 0);
    let review = app.ui.review.get_untracked();
    for text in [
        "metadata",
        "--no-run",
        "profile.test.debug=2",
        "profile.test.strip=false",
        "--exact",
        "deferred",
        "first",
        "other",
    ] {
        assert!(review.contains(text), "{review}");
    }
    assert!(!review.contains("--ignored"));
    app.finish_review(app.review_id, false).unwrap();
    assert!(!app.job_running());
    app.cmd("testing.debugCurrentFile").unwrap();
    assert!(!app.ui.review.get_untracked().contains("other"));
    fs::write(&path, format!("{src}\n")).unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    fs::write(&path, src).unwrap();
    app.cmd("testing.debugAll").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert!(app.cmd("debugStart").is_err());
    app.cmd("debugStop").unwrap();
    pump(&mut app, |a| !a.job_running());
    assert_eq!(app.jobs.tests.history.runs()[0].status, Status::Cancelled);
    assert!(!app.debugger_busy());
    // Break on the ordinary statement. The assertion macro emits multiple
    // sequence points on one line on MSVC and stops twice in LLDB.
    app.toggle_point(path.clone(), 2).unwrap();
    app.cmd("testing.debugAll").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    pump(&mut app, |a| !a.job_running() || a.test_debug_paused(2));
    assert!(app.test_debug_paused(2), "{}", log(&app));
    assert!(app.job_blocking());
    assert!(app.cmd("taskRepeat").is_err());
    app.cmd("debugStart").unwrap();
    pump(&mut app, |a| !a.job_running());
    let record = &app.jobs.tests.history.runs()[0];
    let out = log(&app);
    assert!(record.debug && !record.continuous);
    assert_eq!(record.status, Status::Failed, "{out}");
    assert!(
        out.contains("left: 17") && !out.contains("compiler-artifact"),
        "{out}"
    );
    assert!(root.join("ran.txt").exists(), "{out}");
    for (case, result) in record
        .cases
        .iter()
        .zip(app.jobs.tests.history.outcomes(record.id))
    {
        let expected = match case.name.as_str() {
            "first" => State::Failed,
            "deferred" => State::Skipped,
            "other" => State::Passed,
            _ => unreachable!(),
        };
        assert_eq!(result.state, expected, "{}: {out}", case.name);
    }
    app.cmd("testing.debugFailedFromLastRun").unwrap();
    pump(&mut app, |a| a.review.is_some());
    let review = app.ui.review.get_untracked();
    assert!(
        review.contains("first") && !review.contains("other") && !review.contains("deferred"),
        "{review}"
    );
    app.finish_review(app.review_id, true).unwrap();
    pump(&mut app, |a| !a.job_running() || a.test_debug_paused(2));
    assert!(app.test_debug_paused(2), "{}", log(&app));
    app.cmd("taskStop").unwrap();
    pump(&mut app, |a| !a.job_running());
    assert_eq!(app.jobs.tests.history.runs()[0].status, Status::Cancelled);
    assert!(!app.debugger_busy());
}

#[path = "coverage_tests.rs"]
mod coverage_tests;
