//! Fake Cargo and libtest streams. This fixture never executes the files it creates.
use super::*;
use crate::profiles;
use serde_json::json;
use std::{cell::Cell, fs, path::Path, sync::atomic::AtomicUsize};

fn fixture() -> (tempfile::TempDir, Catalog, Plan) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("test workspace");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n[features]\na=[]\nb=[]\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "#[test] fn shared() {}\n").unwrap();
    fs::write(root.join("tests/smoke.rs"), "#[test] fn shared() {}\n").unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let catalog = crate::catalog(&root).unwrap();
    assert_eq!(catalog.targets.len(), 2);
    let plan = crate::plan(&root, &catalog.targets).unwrap();
    (temp, catalog, plan)
}

fn job() -> (Job, Receiver<Event>) {
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let signal = Arc::new(Signal {
        cancelled: AtomicBool::new(false),
        queued: AtomicBool::new(false),
        wake: Box::new(|| {}),
    });
    (Job { tx, signal }, rx)
}

#[test]
fn reviewed_plan_preserves_profiles_without_forwarding_harness_filters() {
    let (_temp, catalog, plan) = fixture();
    let custom = json!([
        {"label":"Selected", "release":true, "noDefaultFeatures":true, "features":["a","b"]},
        {"label":"Everything", "allFeatures":true}
    ]);
    for profile in profiles::parse(Some(&custom)).unwrap() {
        let mut run = plan.clone();
        profile.apply(&mut run).unwrap();
        let request = Request::new(&run, &catalog).unwrap();
        assert_eq!(request.catalog(), &catalog);
        assert!(Arc::ptr_eq(
            &request.shared_catalog(),
            &request.clone().shared_catalog()
        ));
        assert_eq!(request.plan.steps.len(), 4);
        for (pair, original) in request.plan.steps.chunks_exact(2).zip(&run.steps) {
            assert_eq!(pair[0].args[0], "metadata");
            let args = &pair[1].args;
            assert_eq!(&args[..2], ["test", "--no-run"]);
            let split = original.args.iter().position(|s| s == "--").unwrap();
            assert!(args.ends_with(&original.args[1..split]));
            assert!(
                !args
                    .iter()
                    .any(|s| s == "--" || s == "--list" || s == "--exact")
            );
            let mode = if original.args.iter().any(|s| s == "--release") {
                "release"
            } else {
                "test"
            };
            assert!(args.contains(&format!("profile.{mode}.debug=2")));
            assert!(args.contains(&format!("profile.{mode}.strip=false")));
        }
        let description = request.describe();
        for item in [
            "4 list queries",
            "--list --format=pretty",
            "--list --ignored",
            "initialization code",
            "demo · test:smoke",
        ] {
            assert!(description.contains(item), "{description}");
        }
        let mut altered = request;
        altered.plan.steps[1].args.push("--unapproved".into());
        assert!(Worker::start(altered, || {}).is_err());
        run.steps[1]
            .env
            .insert("RUSTC_WRAPPER".into(), "unreviewed".into());
        assert!(Request::new(&run, &catalog).is_err());
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Failure {
    #[default]
    None,
    Build,
    ChangedArtifact,
    ChangedSource,
    LastQuery,
    NoTrailer,
    Cancel,
}

#[derive(Default)]
struct Fake {
    fail: Failure,
    calls: Cell<usize>,
}

fn binary(path: &Path) {
    fs::write(path, b"stub executable").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl Driver for Fake {
    fn execute(&self, job: &Job, plan: Plan, line: &mut OnLine<'_>) -> Result<(), String> {
        let call = self.calls.get();
        self.calls.set(call + 1);
        let first = &plan.steps[0];
        let root = &first.cwd;
        let target_dir = root.join("target");
        if call == 0 {
            assert_eq!(plan.steps.len(), 4);
            if self.fail == Failure::Build {
                return Err("Build failed".into());
            }
            fs::create_dir_all(&target_dir).unwrap();
            let targets = [
                json!({"name":"demo","kind":["lib"],"src_path":root.join("src/lib.rs")}),
                json!({"name":"smoke","kind":["test"],"src_path":root.join("tests/smoke.rs")}),
            ];
            let metadata = json!({
                "target_directory":target_dir,
                "packages":[{
                    "id":"demo1", "name":"demo", "manifest_path":root.join("Cargo.toml"),
                    "targets":targets
                }]
            });
            for (i, target) in targets.iter().enumerate() {
                line(i * 2, metadata.to_string())?;
                let path = target_dir.join(format!("test-{i}.exe"));
                binary(&path);
                line(
                    i * 2 + 1,
                    json!({
                        "reason":"compiler-artifact", "package_id":"demo1", "profile":{"test":true},
                        "manifest_path":root.join("Cargo.toml"), "target":target, "executable":path
                    })
                    .to_string(),
                )?;
                line(
                    i * 2 + 1,
                    json!({"reason":"build-finished","success":true}).to_string(),
                )?;
            }
            return Ok(());
        }
        assert_eq!(plan.steps.len(), 1);
        assert!(first.background.is_none() && first.env.is_empty());
        let index = (call - 1) / 2;
        assert_eq!(first.program, target_dir.join(format!("test-{index}.exe")));
        if call % 2 == 1 {
            assert_eq!(first.args, ["--list", "--format=pretty", "--color=never"]);
            line(0, "shared: test".into())?;
            line(0, "generated::example: test".into())?;
            line(0, "2 tests, 0 benchmarks".into())?;
        } else {
            assert_eq!(
                first.args,
                ["--list", "--ignored", "--format=pretty", "--color=never"]
            );
            if call == 2 {
                line(0, "shared: test".into())?;
                line(0, "1 test, 0 benchmarks".into())?;
            } else if self.fail != Failure::NoTrailer {
                line(0, "0 tests, 0 benchmarks".into())?;
            }
        }
        match (self.fail, call) {
            (Failure::ChangedArtifact, 1) => fs::write(&first.program, b"replaced").unwrap(),
            (Failure::Cancel, 1) => job.signal.cancelled.store(true, Ordering::Release),
            (Failure::ChangedSource, 4) => {
                fs::write(root.join("src/lib.rs"), "// replaced").unwrap()
            }
            (Failure::LastQuery, 4) => return Err("Nonzero exit".into()),
            _ => {}
        }
        Ok(())
    }
}

#[test]
fn lists_every_target_twice_and_merges_source_and_generated_cases_together() {
    let (_temp, catalog, plan) = fixture();
    let request = Request::new(&plan, &catalog).unwrap();
    let driver = Fake::default();
    let (job, _rx) = job();
    let cases = job.collect(request, &driver).unwrap();
    assert_eq!(driver.calls.get(), 5);
    assert_eq!(cases.len(), 4);
    for case in cases {
        assert_eq!(case.has_source(), case.name == "shared");
        assert_eq!(case.ignored, case.target == "lib" && case.name == "shared");
    }
}

#[test]
fn never_returns_partial_results_or_runs_an_artifact_after_a_failed_check() {
    for (fail, calls) in [
        (Failure::Build, 1),
        (Failure::ChangedArtifact, 2),
        (Failure::Cancel, 2),
        (Failure::ChangedSource, 5),
        (Failure::NoTrailer, 5),
        (Failure::LastQuery, 5),
    ] {
        let (_temp, catalog, plan) = fixture();
        let driver = Fake {
            fail,
            ..Fake::default()
        };
        let (job, _rx) = job();
        let result = job.collect(Request::new(&plan, &catalog).unwrap(), &driver);
        assert!(result.is_err());
        assert_eq!(driver.calls.get(), calls);
    }
    let (_temp, catalog, plan) = fixture();
    let request = Request::new(&plan, &catalog).unwrap();
    fs::write(
        catalog.targets[0].root.join("src/lib.rs"),
        "// stale before build",
    )
    .unwrap();
    let driver = Fake::default();
    let (job, _rx) = job();
    assert!(job.collect(request, &driver).is_err());
    assert_eq!(driver.calls.get(), 0);
}

#[test]
fn listing_budget_is_shared_and_late_cancel_suppresses_queued_success() {
    let mut budget = Budget {
        lines: LIST_LINES - 2,
        bytes: LIST_BYTES - 3,
    };
    assert!(budget.add("four").is_err());
    budget.add("界").unwrap();
    budget.add("").unwrap();
    assert!(budget.add("").is_err());
    assert!(Budget::default().add(&"x".repeat(LINE_BYTES + 1)).is_err());

    let (mut job, rx) = job();
    let count = Arc::new(AtomicUsize::new(0));
    let wakes = count.clone();
    Arc::get_mut(&mut job.signal).unwrap().wake = Box::new(move || {
        wakes.fetch_add(1, Ordering::Relaxed);
    });
    let worker = Worker {
        signal: job.signal.clone(),
        thread: thread::current(),
        rx,
    };
    for i in 0..QUEUE {
        job.send(Event::Status(i.to_string())).unwrap();
    }
    assert_eq!(count.load(Ordering::Relaxed), 1);
    assert_eq!(worker.drain().len(), QUEUE);
    assert_eq!(count.load(Ordering::Relaxed), 2);
    job.send(Event::Done {
        cancelled: false,
        result: Ok(vec![]),
    })
    .unwrap();
    worker.cancel();
    assert!(matches!(
        worker.drain().as_slice(),
        [Event::Done {
            cancelled: true,
            result: Err(_)
        }]
    ));
    assert!(job.send(Event::Status("too late".into())).is_err());
}
