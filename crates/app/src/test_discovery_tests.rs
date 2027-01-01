use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};

const SOURCE: &str = r#"
macro_rules! register {
    ($name:ident) => {
        #[test]
        fn $name() {
            let mut result = std::fs::read_to_string("ran.txt").unwrap_or_default();
            result.push_str(stringify!($name));
            std::fs::write("ran.txt", result).unwrap();
        }
    }
}
#[cfg(feature="extra")]
register!(generated);
#[cfg(not(feature="extra"))]
register!(base);
macro_rules! skipped {
    () => { #[test] #[ignore] fn sleeper(){std::fs::write("ignored.txt","yes").unwrap();} }
}
skipped!();
"#;

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join(".vscode")).unwrap();
    fs::write(root.join("Cargo.toml"),"[package]\nname='devet_generated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[features]\nextra=[]\n").unwrap();
    fs::write(root.join("src/lib.rs"), SOURCE).unwrap();
    fs::write(root.join(".vscode/settings.json"), r#"{"testing.rustProfiles":[{"label":"Extra","features":["extra"],"noDefaultFeatures":true}]}"#).unwrap();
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
            start.elapsed() < Duration::from_secs(90),
            "{} / {} / {:?}",
            app.jobs.state,
            app.ui.status.get_untracked(),
            app.jobs.lines
        );
        thread::sleep(Duration::from_millis(14));
    }
}

fn choose(app: &mut App, label: &str) {
    app.cmd("testing.selectProfile").unwrap();
    app.choice = app
        .ui
        .choices
        .get_untracked()
        .iter()
        .position(|item| item.label == label)
        .unwrap();
    app.cmd("choose").unwrap();
    until(app, |a| a.jobs.tests.ready);
    assert_eq!(app.ui.tools.jobs.profile.get_untracked(), label);
}

fn list(app: &mut App) {
    app.cmd("testing.discoverCompiled").unwrap();
    until(app, |a| a.jobs.tests.pending.is_none());
    assert!(app.review.is_some(), "{}", app.ui.status.get_untracked());
    let body = app.ui.review.get_untracked();
    for flag in ["--list --ignored", "--no-run", "build scripts"] {
        assert!(body.contains(flag), "{body}");
    }
    assert!(!body.contains("__devet_list_tests"));
}

fn confirm(app: &mut App) {
    app.finish_review(app.review_id, true).unwrap();
    until(app, |a| !a.job_running());
}

#[test]
fn macro_only_project_stays_passive_and_rejects_stale_reviews() {
    let (_tmp, root) = project();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.cmd("testsView").unwrap();
    until(&mut app, |a| a.jobs.tests.ready);
    assert!(app.jobs.tests.cases.is_empty());
    list(&mut app);
    app.finish_review(app.review_id, false).unwrap();
    assert_eq!(app.jobs.serial, 0);
    choose(&mut app, "Release");
    list(&mut app);
    assert!(app.ui.review.get_untracked().contains("--release"));
    app.finish_review(app.review_id, false).unwrap();
    choose(&mut app, "Extra");
    list(&mut app);
    let text = app.ui.review.get_untracked();
    assert!(text.contains("--features") && text.contains("--no-default-features"));
    fs::write(root.join(".vscode/settings.json"), "{}").unwrap();
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(app.jobs.serial, 0);
    assert!(!root.join("Cargo.lock").exists());
}

#[test]
#[ignore = "executes Cargo in a temporary package"]
fn real_macro_discovery_filter_retest_profile_and_continuous_relisting() {
    let (_tmp, root) = project();
    let window = WindowApp::new();
    window.renderer().set_viewport(1050, 700, 1.).unwrap();
    let mut app = create(&window, &root);
    window
        .mount(ui::workbench(app.ui, app.bus.clone()))
        .unwrap();
    choose(&mut app, "Extra");
    list(&mut app);
    confirm(&mut app);
    assert!(
        app.jobs.tests.compiled.is_some(),
        "{} / {:?}",
        app.jobs.state,
        app.jobs.lines
    );
    assert!(app.jobs.tests.history.runs().is_empty());
    let cases = &app.jobs.tests.cases;
    assert_eq!(
        cases
            .iter()
            .map(|c| (&*c.name, c.ignored, c.has_source()))
            .collect::<Vec<_>>(),
        [("generated", false, false), ("sleeper", true, false)]
    );
    let ran = root.join("ran.txt");
    let skipped = root.join("ignored.txt");
    assert!(!ran.exists() && !skipped.exists());
    let rows = app.ui.tools.jobs.tests.get_untracked();
    let leaf = rows.iter().find(|r| r.title == "generated").unwrap();
    assert!(leaf.detail.contains("Compiled") && !leaf.detail.contains(":0"));
    app.cmd(&leaf.run).unwrap();
    assert!(app.ui.review.get_untracked().contains("--features"));
    confirm(&mut app);
    assert_eq!(fs::read_to_string(&ran).unwrap(), "generated");
    let run = app.jobs.tests.history.runs().front().unwrap();
    assert_eq!(run.profile.label, "Extra");
    let id = run.id;
    assert!(app.result_location(&format!("{id}:0"), false).is_err());
    app.cmd(&format!("testing.results.run:{id}:case:0"))
        .unwrap();
    until(&mut app, |a| a.jobs.tests.pending.is_none());
    assert!(app.ui.review.get_untracked().contains("generated"));
    confirm(&mut app);
    assert_eq!(fs::read_to_string(&ran).unwrap(), "generatedgenerated");
    assert!(!skipped.exists());
    let rows = app.ui.tools.jobs.tests.get_untracked();
    let sleeper = rows.iter().find(|r| r.title == "sleeper").unwrap();
    app.cmd(&sleeper.run).unwrap();
    assert!(app.ui.review.get_untracked().contains("--ignored"));
    confirm(&mut app);
    assert!(skipped.exists());
    fs::remove_file(&skipped).unwrap();

    app.cmd("testing.startContinuousRun").unwrap();
    until(&mut app, |a| a.review.is_some());
    assert!(app.ui.review.get_untracked().contains("--list --ignored"));
    app.finish_review(app.review_id, true).unwrap();
    assert!(app.cmd("testing.selectProfile").is_err());
    until(&mut app, |a| {
        !a.job_running()
            && a.jobs
                .tests
                .history
                .runs()
                .front()
                .is_some_and(|r| r.continuous)
    });
    assert_eq!(
        fs::read_to_string(&ran).unwrap(),
        "generatedgeneratedgenerated"
    );
    fs::write(
        root.join("src/lib.rs"),
        SOURCE.replace("register!(generated)", "register!(replaced)"),
    )
    .unwrap();
    until(&mut app, |a| {
        !a.job_running()
            && a.jobs.tests.cases.iter().any(|c| c.name == "replaced")
            && fs::read_to_string(&ran).is_ok_and(|v| v.ends_with("replaced"))
    });
    assert!(!skipped.exists());
    app.cmd("testing.stopContinuousRun").unwrap();
    assert!(app.cmd(&leaf.run).is_err());
    app.cmd("testsRefresh").unwrap();
    until(&mut app, |a| a.jobs.tests.ready);
    assert!(app.jobs.tests.compiled.is_some());
    fs::write(root.join("src/lib.rs"), SOURCE).unwrap();
    app.cmd("testsRefresh").unwrap();
    until(&mut app, |a| a.jobs.tests.ready);
    assert!(app.jobs.tests.compiled.is_none() && app.jobs.tests.cases.is_empty());
    choose(&mut app, "Default");
    list(&mut app);
    confirm(&mut app);
    assert!(app.jobs.tests.cases.iter().any(|c| c.name == "base"));
    assert!(!app.jobs.tests.cases.iter().any(|c| c.name == "generated"));
}
