use super::*;

const CODE: &str = r#"pub fn calc(value: bool) -> usize {
    if value {
        17
    } else {
        42
    }
}
#[test] fn first() {
    assert_eq!(calc(true),17);
}
#[test] fn second() {
    assert_eq!(calc(false),0);
}
"#;

fn project(win: &WindowApp, dir: &Path) -> (App, PathBuf) {
    let root = dunce::canonicalize(dir).unwrap().join("coverage fixture");
    fs::create_dir_all(root.join("src")).unwrap();
    let file = root.join("src/lib.rs");
    fs::write(&file, CODE).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='coverage_fixture'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    let mut app = create(win, &root);
    app.bounds = Rect {
        x: 0.,
        y: 0.,
        width: 960.,
        height: 450.,
    };
    app.open(file.clone(), Some((8, 1))).unwrap();
    app.cmd("testsView").unwrap();
    pump(&mut app, |a| a.jobs.tests.ready);
    (app, file)
}

#[test]
fn coverage_review_is_scoped_and_invalidated_by_source_changes() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, file) = project(&window, dir.path());
    assert!(app.cmd("testing.openCoverage").is_err());
    app.cmd("testing.coverageAtCursor").unwrap();
    let text = app.ui.review.get_untracked();
    assert!(
        text.contains("first")
            && !text.contains("\"second\"")
            && text.contains("instrument-coverage")
            && text.contains("llvm-profdata"),
        "{text}"
    );
    assert_eq!(app.choice, 0);
    app.finish_review(app.review_id, false).unwrap();
    let rows = app.ui.tools.jobs.tests.get_untracked();
    let test = rows
        .iter()
        .find(|r| r.title == "first")
        .unwrap()
        .coverage
        .as_ref()
        .unwrap();
    app.cmd(test).unwrap();
    fs::write(&file, format!("// modified\n{CODE}")).unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert!(!app.job_running());
    assert!(app.jobs.tests.history.runs().is_empty());
    app.cmd("testsRefresh").unwrap();
    pump(&mut app, |a| a.jobs.tests.ready);
    assert!(app.cmd(test).is_err());
}

#[test]
#[ignore = "uses real rustc, Cargo, llvm-profdata and llvm-cov from llvm-tools-preview"]
fn real_llvm_coverage_by_test_survives_failure_and_tracks_source() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    window.renderer().set_viewport(1320, 850, 1.).unwrap();
    let (mut app, file) = project(&window, dir.path());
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
    app.cmd("testing.coverageAll").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert!(app.job_blocking());
    app.cmd("taskStop").unwrap();
    pump(&mut app, |a| !a.job_running());
    assert_eq!(
        app.jobs.tests.history.runs()[0].status,
        devet_testing::results::Status::Cancelled
    );
    assert!(!app.ui.tools.jobs.coverage.get_untracked().available);
    app.cmd("testing.coverageFilePerTest").unwrap();
    let review = app.ui.review.get_untracked();
    assert!(
        review.contains("Per test") && review.contains("first") && review.contains("second"),
        "{review}"
    );
    app.finish_review(app.review_id, true).unwrap();
    pump(&mut app, |a| !a.job_running());
    settle();
    let saved = app.ui.tools.jobs.coverage;
    let panel = saved.get_untracked();
    let out = log(&app);
    assert!(
        panel.visible && panel.by_test,
        "{} {out}",
        app.ui.status.get_untracked()
    );
    let record = &app.jobs.tests.history.runs()[0];
    assert!(record.coverage && !record.debug);
    assert_eq!(
        record.status,
        devet_testing::results::Status::Failed,
        "{out}"
    );
    assert_eq!(
        app.jobs
            .tests
            .history
            .outcomes(record.id)
            .iter()
            .map(|o| o.state)
            .collect::<Vec<_>>(),
        vec![devet_testing::State::Passed, devet_testing::State::Failed],
        "{out}"
    );
    let row = panel.rows.iter().find(|r| r.label == "lib.rs").unwrap();
    assert_eq!(row.expanded, Some(false));
    assert!(!app.explorer_coverage(&file).is_empty());
    app.cmd(&row.toggle).unwrap();
    settle();
    assert!(
        saved
            .get_untracked()
            .rows
            .iter()
            .any(|r| r.label.contains("calc"))
    );
    assert!(app.cmd(&row.open).is_err());
    app.cmd("testing.coverageFilterToTestInEditor").unwrap();
    let choices = app.ui.choices.get_untracked();
    let choice = choices
        .iter()
        .position(|r| r.label.starts_with("first"))
        .unwrap();
    app.choice = choice;
    app.cmd("choose").unwrap();
    assert!(saved.get_untracked().filtered);
    app.cmd("testing.toggleInlineCoverage").unwrap();
    settle();
    assert_eq!(app.ui.viewport.painted_coverage(3).unwrap().0, "covered");
    assert_eq!(app.ui.viewport.painted_coverage(5).unwrap().0, "uncovered");
    app.open(file.clone(), Some((3, 1))).unwrap();
    app.cmd("testing.coverage.goToNextMissedLine").unwrap();
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(doc).0, 5);
    ed.insert(doc, "// dirty\n");
    app.edited();
    app.render(false);
    assert!(app.ui.viewport.painted_coverage(3).is_none());
    assert!(app.cmd("testing.coverage.goToPreviousMissedLine").is_err());
    app.cmd("testing.toggleCoverageInExplorer").unwrap();
    assert!(app.explorer_coverage(&file).is_empty());
    app.cmd("testsView").unwrap();
    assert!(!saved.get_untracked().visible);
    app.cmd("testing.openCoverage").unwrap();
    assert!(saved.get_untracked().visible);
    app.cmd("testing.clearTestResults").unwrap();
    assert!(!saved.get_untracked().available);
}

fn choose_coverage(app: &mut App, name: &str) {
    let rows = app.ui.choices.get_untracked();
    app.choice = rows
        .iter()
        .position(|item| item.label == name)
        .unwrap_or_else(|| {
            panic!(
                "Missing {name} among {:?}",
                rows.iter().map(|r| &r.label).collect::<Vec<_>>()
            )
        });
    app.cmd("choose").unwrap();
}

#[test]
fn archived_coverage_rejects_late_actions_and_keeps_results_when_cleared() {
    use devet_testing::{coverage::Report, coverage_run::Reports};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, file) = project(&window, dir.path());
    let panel = app.ui.tools.jobs.coverage;
    let old = 51;
    let all = Arc::new(
        Report::parse(
            &app.root,
            &app.root,
            "SF:src/lib.rs\nDA:3,1\nDA:5,0\nend_of_record\n",
        )
        .unwrap(),
    );
    app.jobs.serial = old;
    let history = &mut app.jobs.tests.history;
    history.begin(old, app.jobs.tests.cases.clone(), false);
    history.mark_coverage();
    history.line(0, false, "test first ... ok");
    history.line(0, false, "test second ... FAILED");
    history.finish(false, false, None);
    history
        .attach_coverage(
            old,
            Reports {
                all: all.clone(),
                targets: vec![(0, all.clone())],
                individual: vec![(0, all)],
            },
        )
        .unwrap();
    app.test_rows();
    app.cmd("testing.openCoverage").unwrap();
    let previous = panel.get_untracked();
    assert!(previous.visible && !app.explorer_coverage(&file).is_empty());
    app.cmd("testing.coverage.select:51:case:0").unwrap();
    for stale in [
        previous.close.unwrap(),
        previous.rows[0].open.clone(),
        "testing.coverage.select:51:step:1".into(),
        "testing.coverage.select:51:case:1".into(),
        "testing.coverage.select:51:failed".into(),
    ] {
        assert!(app.cmd(&stale).is_err(), "{stale}");
        assert!(panel.get_untracked().filtered);
    }
    for request in [
        "testing.coverageFailedFromLastRun",
        "testing.results.coverageRun:51:case:1",
        "testing.results.coverageRun:51:step:0",
        "testing.coverageLastRun",
    ] {
        app.cmd(request).unwrap();
        pump(&mut app, |a| a.jobs.tests.ready);
        assert!(app.review.is_some(), "{}", app.ui.status.get_untracked());
        let text = app.ui.review.get_untracked();
        assert!(
            text.contains("instrument-coverage") && text.contains("second"),
            "{text}"
        );
        assert_eq!(
            text.contains("\"first\""),
            request.ends_with("step:0")
                || request.ends_with("LastRun") && !request.contains("Failed"),
            "{text}"
        );
        assert_eq!(app.choice, 0);
        app.finish_review(app.review_id, false).unwrap();
        assert!(!app.job_running());
    }
    app.jobs
        .tests
        .history
        .begin(52, app.jobs.tests.cases.clone(), false);
    app.jobs.tests.history.finish(true, false, None);
    app.test_rows();
    assert!(!panel.get_untracked().visible && panel.get_untracked().available);
    assert!(app.explorer_coverage(&file).is_empty());
    assert!(app.ui.viewport.painted_coverage(3).is_none());
    app.cmd("testing.coverage.history").unwrap();
    choose_coverage(&mut app, "Coverage #51");
    assert_eq!(panel.get_untracked().run, old);
    assert_eq!(app.ui.viewport.painted_coverage(3).unwrap().0, "covered");
    app.cmd("testing.coverage.close:51:all").unwrap();
    assert!(!panel.get_untracked().visible && panel.get_untracked().available);
    app.cmd("testing.openCoverage").unwrap();
    app.cmd("testing.coverage.clear").unwrap();
    assert_eq!(app.jobs.tests.history.runs().len(), 2);
    assert!(
        app.jobs
            .tests
            .history
            .runs()
            .iter()
            .all(|r| r.reports().is_none())
    );
    assert!(app.cmd("testing.coverage.select:51:all").is_err());
    assert!(app.cmd("testing.coverage.history").is_err());
    assert!(!panel.get_untracked().available);
}

#[test]
#[ignore = "runs two real coverage jobs against distinct Cargo targets with llvm-tools-preview"]
fn real_llvm_coverage_history_separates_targets_and_preserves_run_identity() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, file) = project(&window, dir.path());
    let root = app.root.clone();
    let integration = root.join("tests/external.rs");
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        &integration,
        "#[test] fn external_test() { assert_eq!(coverage_fixture::calc(true),17); }\n",
    )
    .unwrap();
    app.cmd("testsRefresh").unwrap();
    pump(&mut app, |a| a.jobs.tests.ready);
    assert_eq!(app.jobs.tests.cases.len(), 3);
    let panel = app.ui.tools.jobs.coverage;
    app.cmd("testing.coverageAll").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    pump(&mut app, |a| !a.job_running());
    let job = &app.jobs.tests.history.runs()[0];
    let first = job.id;
    let reports = job
        .reports()
        .unwrap_or_else(|| panic!("{} {}", app.ui.status.get_untracked(), log(&app)));
    assert_eq!(reports.targets.len(), 2);
    assert!(reports.all.files.contains_key(&file) && reports.all.files.contains_key(&integration));
    let index = job
        .cases
        .iter()
        .position(|c| c.name == "external_test")
        .unwrap();
    let step = job.steps[index];
    for (id, report) in &reports.targets {
        assert_eq!(*id == step, report.files.contains_key(&integration));
    }
    app.cmd("testing.coverage.targets").unwrap();
    choose_coverage(&mut app, "coverage_fixture · lib");
    assert!(app.explorer_coverage(&integration).is_empty());
    let close = panel.get_untracked().close.unwrap();
    app.cmd(&format!("testing.results.coverageRun:{first}:step:{step}"))
        .unwrap();
    pump(&mut app, |a| a.jobs.tests.ready);
    assert!(app.ui.review.get_untracked().contains("external_test"));
    app.finish_review(app.review_id, true).unwrap();
    pump(&mut app, |a| !a.job_running());
    assert!(panel.get_untracked().visible, "{}", log(&app));
    assert_ne!(panel.get_untracked().run, first);
    assert!(app.cmd(&close).is_err());
    app.cmd("testing.coverage.history").unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 2);
    choose_coverage(&mut app, &format!("Coverage #{first}"));
    assert_eq!(panel.get_untracked().run, first);
    app.cmd(&format!("testing.coverage.select:{first}:step:{step}"))
        .unwrap();
    assert!(!app.explorer_coverage(&integration).is_empty());
    fs::write(&integration, "// changed\n").unwrap();
    let row = panel
        .get_untracked()
        .rows
        .into_iter()
        .find(|r| r.label == "external.rs")
        .unwrap();
    assert!(app.cmd(&row.open).unwrap_err().contains("Source changed"));
    assert_eq!(app.jobs.tests.history.runs().len(), 2);
}
