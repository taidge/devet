use super::*;
use std::fs;

const MANIFEST: &str =
    "[package]\nname='devet_continuous_fixture'\nversion='0.1.0'\nedition='2024'\n[workspace]\n";

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "#[test] fn happy() {}\n#[test] fn other() {panic!()}\n",
    )
    .unwrap();
    (dir, root)
}
fn until(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        if done(app) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out: {} / {} / {} / {:?}",
            app.ui.status.get_untracked(),
            app.jobs.state,
            app.ui.tools.jobs.continuous.get_untracked(),
            app.ui.tools.jobs.summary.get_untracked()
        );
        thread::sleep(Duration::from_millis(12));
    }
}

fn discover(app: &mut App) {
    app.cmd("testsView").unwrap();
    until(app, |a| a.jobs.tests.ready);
}

fn select(app: &App, title: &str) -> (String, Coverage) {
    app.ui
        .tools
        .jobs
        .tests
        .get_untracked()
        .into_iter()
        .find(|r| r.title == title)
        .unwrap()
        .watch
        .unwrap()
}

fn propose(app: &mut App, cmd: &str) {
    app.cmd(cmd).unwrap();
    until(app, |a| {
        a.review.is_some()
            || a.jobs.continuous.proposing.is_none() && a.jobs.tests.pending.is_none()
    });
    assert!(
        matches!(app.review, Some(Review::Continuous(_))),
        "{}",
        app.ui.status.get_untracked()
    );
    assert_eq!(app.choice, 0);
    assert!(app.ui.review.get_untracked().contains("--exact"));
}

#[test]
fn watch_approval_is_explicit_and_stale_selection_cannot_retarget_a_test() {
    let (_tmp, root) = project();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    discover(&mut app);
    let (cmd, coverage) = select(&app, "happy");
    assert_eq!(coverage, Coverage::Off);
    propose(&mut app, &cmd);
    assert!(!app.ui.review.get_untracked().contains("\"other\""));
    app.finish_review(app.review_id, false).unwrap();
    assert!(!app.jobs.continuous.active());
    assert_eq!(app.jobs.serial, 0);
    propose(&mut app, &cmd);
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(select(&app, "happy").1, Coverage::Direct);
    assert_eq!(select(&app, "other").1, Coverage::Off);
    assert_eq!(
        app.ui.tools.jobs.tests.get_untracked()[0]
            .watch
            .as_ref()
            .unwrap()
            .1,
        Coverage::Partial
    );
    assert!(app.cmd(&cmd).is_err());
    // Never run an outstanding scan once the owning selection has stopped.
    assert!(app.drive_continuous());
    let old = app.jobs.continuous.scanning.clone().unwrap();
    let stop = select(&app, "happy").0;
    app.cmd(&stop).unwrap();
    assert!(!app.jobs.continuous.active());
    let result = ScanResult {
        token: old,
        version: app.jobs.tests.version,
        job: Scan::Run(Snapshot::read(
            &root,
            &Selection::all(),
            &Profile::default(),
        )),
    };
    app.continuous_ready(result);
    assert!(app.jobs.run.is_none());
    assert_eq!(app.ui.activity.tests.get_untracked(), ui::TestBadge::None);
    assert_eq!(app.jobs.serial, 0);
}

#[test]
fn changes_coalesce_wait_for_editors_and_ignore_other_workspaces() {
    let (_tmp, root) = project();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    propose(&mut app, "testing.startContinuousRun");
    app.finish_review(app.review_id, true).unwrap();
    let inherited = select(&app, "happy");
    assert_eq!(inherited.1, Coverage::Inherited);
    assert!(app.cmd(&inherited.0).is_err());
    app.jobs.continuous.due = None;
    let mut batch = workspace::DiskEvents::default();
    batch.paths.insert(root.join("target/debug/generated.rs"));
    batch.paths.insert(root.join("Cargo.lock"));
    app.continuous_changes(&batch);
    assert!(app.continuous_deadline().is_none());
    batch.paths.insert(root.join("src/lib.rs"));
    app.continuous_changes(&batch);
    let first = app.continuous_deadline().unwrap();
    app.continuous_changes(&batch);
    assert!(app.continuous_deadline().unwrap() >= first);
    assert!(!app.drive_continuous());
    app.jobs.continuous.due = Some(Instant::now());
    set(app.ui.palette, "commands".into());
    assert!(app.continuous_deadline().is_none());
    set(app.ui.palette, String::new());
    assert!(app.drive_continuous());
    let token = app.jobs.continuous.scanning.clone().unwrap();
    app.continuous_changes(&batch);
    app.continuous_ready(ScanResult {
        token,
        version: app.jobs.tests.version,
        job: Scan::Run(Snapshot::read(
            &root,
            &Selection::all(),
            &Profile::default(),
        )),
    });
    assert!(app.jobs.run.is_none() && app.jobs.continuous.due.is_some());
    let other = tempfile::tempdir().unwrap();
    app.folder(other.path().to_owned());
    assert!(app.continuous_deadline().is_none());
    assert_eq!(app.ui.tools.jobs.continuous.get_untracked(), "");
    assert!(!app.job_running());
}

#[test]
fn newly_added_target_and_configuration_revision_never_inherit_old_approval() {
    for config in [true, false] {
        let (_tmp, root) = project();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        propose(&mut app, "testing.startContinuousRun");
        if config {
            fs::write(root.join("Cargo.toml"), format!("{MANIFEST}# changed\n")).unwrap();
        } else {
            fs::create_dir(root.join("tests")).unwrap();
            fs::write(root.join("tests/extra.rs"), "#[test] fn extra(){}").unwrap();
        }
        app.finish_review(app.review_id, true).unwrap();
        until(&mut app, |a| {
            !a.jobs.continuous.active() || a.jobs.serial != 0
        });
        assert_eq!(app.jobs.serial, 0);
        assert!(
            app.ui
                .status
                .get_untracked()
                .contains("Review the run again")
        );
    }
}

#[test]
#[ignore = "launches Cargo and uses the native filesystem watcher in a disposable Rust project"]
fn real_continuous_test_scope_survives_edits_disappearance_and_reruns_without_stealing_focus() {
    let (_tmp, root) = project();
    let win = WindowApp::new();
    win.renderer().set_viewport(1050, 700, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    discover(&mut app);
    let path = root.join("src/lib.rs");
    let cmd = select(&app, "happy").0;
    propose(&mut app, &cmd);
    app.finish_review(app.review_id, true).unwrap();
    let panel = app.ui.tools.panel_kind.get_untracked();
    let focus = app.focus;
    until(&mut app, |a| a.jobs.serial >= 1 && a.jobs.run.is_none());
    assert!(
        app.jobs.state.starts_with("Succeeded"),
        "{}",
        app.jobs.state
    );
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), panel);
    assert_eq!(app.focus, focus);
    assert!(app.jobs.last.is_none());
    assert_eq!(
        app.ui.activity.tests.get_untracked(),
        ui::TestBadge::Watching
    );
    assert_eq!(select(&app, "other").1, Coverage::Off);
    fs::write(&path, "#[test] fn other(){ panic!() }\n").unwrap();
    until(&mut app, |a| a.jobs.continuous.waiting);
    assert_eq!(app.jobs.serial, 1);
    fs::write(
        &path,
        "#[test] fn other(){ panic!() }\n\n#[test] fn happy(){ panic!(\"expected\") }\n",
    )
    .unwrap();
    until(&mut app, |a| a.jobs.serial >= 2 && a.jobs.run.is_none());
    assert!(app.jobs.state.starts_with("Failed"), "{}", app.jobs.state);
    assert_eq!(
        app.ui.activity.tests.get_untracked(),
        ui::TestBadge::Count(1, "failed tests")
    );
    assert_eq!(select(&app, "happy").1, Coverage::Direct);
    assert!(app.cmd(&cmd).is_err());
    fs::write(
        &path,
        "#[test] fn other(){ panic!() }\n#[test] fn happy(){}\n",
    )
    .unwrap();
    until(&mut app, |a| a.jobs.serial >= 3 && a.jobs.run.is_none());
    assert_eq!(
        app.ui.activity.tests.get_untracked(),
        ui::TestBadge::Watching
    );
    assert_eq!(app.jobs.serial, 3);
    let history = &app.jobs.tests.history;
    assert_eq!(history.runs().len(), 3);
    assert!(
        history
            .runs()
            .iter()
            .all(|r| r.continuous && !r.explicit_ignored)
    );
    assert_eq!(history.outcomes(2)[0].state, devet_testing::State::Failed);
    assert_eq!(history.outcomes(3)[0].state, devet_testing::State::Passed);
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), panel);
    app.cmd("testing.stopContinuousRun").unwrap();
    assert_eq!(app.ui.activity.tests.get_untracked(), ui::TestBadge::None);
    assert!(app.continuous_deadline().is_none());
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
}

#[test]
#[ignore = "starts a real Cargo test and cancels its sleeping process tree"]
fn stop_continuous_run_cancels_only_its_own_job_and_queued_edits() {
    let (_tmp, root) = project();
    let path = root.join("src/lib.rs");
    let marker = root.join("started.txt");
    fs::write(
        &path,
        r#"#[test] fn slow(){
        std::fs::write("started.txt","running").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(25));
        std::fs::write("ended.txt","unexpected").unwrap();
    }"#,
    )
    .unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    propose(&mut app, "testing.startContinuousRun");
    app.finish_review(app.review_id, true).unwrap();
    until(&mut app, |a| {
        marker.exists() || a.jobs.serial > 0 && a.jobs.run.is_none()
    });
    assert!(marker.exists(), "{}", app.jobs.state);
    fs::write(&path, "#[test] fn quick() {}").unwrap();
    until(&mut app, |a| a.jobs.continuous.due.is_some());
    assert!(app.continuous_deadline().is_none());
    app.cmd("testing.clearTestResults").unwrap();
    assert_eq!(app.jobs.tests.history.runs().len(), 1);
    app.cmd("testing.stopContinuousRun").unwrap();
    assert!(app.jobs.continuous.due.is_none());
    let at = Instant::now();
    until(&mut app, |a| a.jobs.run.is_none());
    assert!(at.elapsed() < Duration::from_secs(15));
    assert_eq!(app.jobs.serial, 1);
    assert!(!root.join("ended.txt").exists());
    assert_eq!(
        app.jobs.tests.history.runs()[0].status,
        devet_testing::results::Status::Cancelled
    );
    // A later one-off run is independent. A delayed Stop Watching
    // callback must not terminate it.
    app.cmd("testsRefresh").unwrap();
    until(&mut app, |a| a.jobs.tests.ready);
    app.cmd("testsRun").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    app.cmd("testing.stopContinuousRun").unwrap();
    until(&mut app, |a| a.jobs.run.is_none());
    assert!(
        app.jobs.state.starts_with("Succeeded"),
        "{}",
        app.jobs.state
    );
}
