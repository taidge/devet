//! These fixtures simulate Cargo, the harness and LLVM. No toolchain or
//! workspace program is launched by these tests.
use super::*;
use serde_json::json;
use std::cell::{Cell, RefCell};

fn fixture() -> (tempfile::TempDir, Vec<Case>) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("workspace with space");
    fs::create_dir_all(folder.join("src")).unwrap();
    let root = dunce::canonicalize(folder).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\n",
    )
    .unwrap();
    let path = root.join("src/test code.rs");
    fs::write(&path, "fn a() {}\nfn b() {}\n").unwrap();
    let cases = [
        ("lib", "broken"),
        ("test:smoke", "shared"),
        ("lib", "shared"),
    ]
    .into_iter()
    .map(|(target, name)| Case {
        path: path.clone(),
        root: root.clone(),
        package: "demo".into(),
        manifest: root.join("Cargo.toml"),
        name: name.into(),
        line: 1,
        source_key: 1,
        target: target.into(),
        ignored: false,
    })
    .collect();
    (dir, cases)
}

fn request(cases: &[Case], per_test: bool) -> Request {
    let plan = crate::plan(&cases[0].root, cases).unwrap();
    Request::new(&plan, cases, per_test).unwrap()
}

fn job() -> (Job, Receiver<Event>) {
    let (tx, rx) = mpsc::sync_channel(128);
    let signal = Arc::new(Signal {
        stop: AtomicBool::new(false),
        queued: AtomicBool::new(false),
        wake: Box::new(|| {}),
    });
    (
        Job {
            started: SystemTime::now(),
            signal,
            tx,
        },
        rx,
    )
}

#[test]
fn approval_keeps_debug_symbols_filters_and_the_original_ignore_policy() {
    let (_tmp, mut cases) = fixture();
    cases[0].ignored = true;
    let run = crate::plan(&cases[0].root, &cases).unwrap();
    let grouped = Request::new(&run, &cases, false).unwrap();
    assert_eq!(grouped.invocations.len(), 2);
    assert_eq!(grouped.invocations[0].args, grouped.build.targets[0].args);
    assert!(run.steps.iter().all(|s| s.env.is_empty()));
    for pair in grouped.plan.steps.chunks_exact(2) {
        assert!(pair[0].env.is_empty());
        assert!(pair[1].args.iter().any(|a| a == "profile.test.debug=2"));
        assert!(
            pair[1].env.values().any(|v| v.ends_with(INSTRUMENT))
                || pair[1]
                    .args
                    .windows(2)
                    .any(|a| a == ["--config", "build.rustflags=[\"-Cinstrument-coverage\"]"])
        );
    }
    let separate = request(&cases, true);
    assert_ne!(grouped, separate);
    assert_eq!(separate.invocations.len(), 3);
    assert_eq!(separate.invocations[1].case, Some(2));
    for item in &separate.invocations {
        assert!(item.args.iter().any(|a| a == "--exact"));
        assert!(!item.args.iter().any(|a| a == "--ignored"));
        assert_eq!(item.args.last(), Some(&cases[item.case.unwrap()].name));
    }
    let approved = separate.describe();
    for literal in [
        "rustc --print target-libdir",
        "llvm-profdata",
        "llvm-cov",
        "per-target reports",
        "No second test run",
        "3 test",
        "shared",
        "--exact",
    ] {
        assert!(approved.contains(literal));
    }
    let only = request(&cases[..1], true);
    assert!(only.invocations[0].args.iter().any(|a| a == "--ignored"));
    assert!(Request::new(&run, &vec![cases[0].clone(); MAX_INDIVIDUAL + 1], true).is_err());
    let mut altered = run;
    altered.steps[0].program = "other-program".into();
    assert!(Request::new(&altered, &cases, false).is_err());
}

#[test]
fn instrumentation_respects_cargo_flag_precedence_without_changing_the_host() {
    assert_eq!(flags(None, None).unwrap(), None);
    let plain = Some(std::ffi::OsString::from("-C debuginfo=2"));
    assert_eq!(
        flags(None, plain.clone()).unwrap(),
        Some(("RUSTFLAGS", "-C debuginfo=2 -Cinstrument-coverage".into()))
    );
    assert_eq!(
        flags(Some("-Lsome path\x1f-Copt-level=1".into()), plain).unwrap(),
        Some((
            "CARGO_ENCODED_RUSTFLAGS",
            "-Lsome path\x1f-Copt-level=1\x1f-Cinstrument-coverage".into()
        ))
    );
}

#[test]
fn coalesced_wakes_continue_after_full_drain_and_cancellation_still_delivers_done() {
    use std::sync::atomic::AtomicUsize;
    let calls = Arc::new(AtomicUsize::new(0));
    let wake = calls.clone();
    let (mut owner, rx) = job();
    Arc::get_mut(&mut owner.signal).unwrap().wake = Box::new(move || {
        wake.fetch_add(1, Ordering::Relaxed);
    });
    let worker = Worker {
        signal: owner.signal.clone(),
        thread: thread::current(),
        rx,
    };
    for i in 0..128 {
        owner.send(Event::Status(i.to_string())).unwrap();
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(worker.drain().len(), 128);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    worker.cancel();
    assert!(owner.log(true, "late".into()).is_err());
    owner
        .send(Event::Done {
            success: false,
            cancelled: true,
            error: None,
            reports: None,
        })
        .unwrap();
    assert!(matches!(
        worker.drain().as_slice(),
        [Event::Done {
            cancelled: true,
            ..
        }]
    ));
}

#[derive(Default)]
struct Fake {
    folders: RefCell<Vec<PathBuf>>,
    exports: Cell<usize>,
    merges: RefCell<Vec<Vec<usize>>>,
    object_counts: RefCell<Vec<usize>>,
    missing: Option<usize>,
    extra_profile: bool,
    fail_export: Option<usize>,
    change_source: Option<usize>,
    cancel: bool,
    change_binary: bool,
}

fn binary(path: &Path) {
    fs::write(path, b"test executable fixture").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl Driver for Fake {
    fn execute(
        &self,
        job: &Job,
        plan: Plan,
        strict: bool,
        line: &mut OnLine<'_>,
    ) -> Result<Option<i32>, String> {
        job.check()?;
        let first = &plan.steps[0];
        match first.program.file_stem().unwrap().to_str().unwrap() {
            "rustc" => {
                assert_eq!(first.args, ["--print", "target-libdir"]);
                let toolchain = first.cwd.join("test toolchain");
                fs::create_dir_all(toolchain.join("bin")).unwrap();
                for tool in ["llvm-profdata", "llvm-cov"] {
                    fs::write(
                        toolchain.join(format!("bin/{tool}{}", env::consts::EXE_SUFFIX)),
                        b"tool",
                    )
                    .unwrap();
                }
                line(0, false, toolchain.join("lib").to_str().unwrap().into())?;
            }
            "cargo" => {
                assert!(strict);
                let folder = first.cwd.join("custom output");
                fs::create_dir_all(&folder).unwrap();
                let targets = [
                    json!({"name":"demo","kind":["lib"]}),
                    json!({"name":"smoke","kind":["test"]}),
                ];
                let manifest = first.cwd.join("Cargo.toml");
                let meta = json!({"target_directory":folder,"packages":[
                    {"id":"demo1","name":"demo","manifest_path":manifest,"targets":targets}
                ]});
                for (i, pair) in plan.steps.chunks_exact(2).enumerate() {
                    assert!(
                        pair.iter()
                            .all(|step| step.env["LLVM_PROFILE_FILE"].contains("build-"))
                    );
                    line(i * 2, false, meta.to_string())?;
                    let executable = folder.join(format!("program-{i}.exe"));
                    binary(&executable);
                    let artifact = json!({"reason":"compiler-artifact","package_id":"demo1",
                        "profile":{"test":true}, "target":targets[i], "manifest_path":manifest,
                        "executable":executable});
                    line(i * 2 + 1, false, artifact.to_string())?;
                    line(
                        i * 2 + 1,
                        false,
                        json!({"reason":"build-finished","success":true}).to_string(),
                    )?;
                }
            }
            "llvm-profdata" => {
                assert!(strict);
                assert_eq!(
                    first.args[..4],
                    ["merge", "-sparse", "-o", "merged.profdata"]
                );
                assert!(
                    first.args[4..]
                        .iter()
                        .all(|name| first.cwd.join(name).is_file())
                );
                self.merges.borrow_mut().push(
                    first.args[4..]
                        .iter()
                        .map(|name| {
                            Path::new(name)
                                .parent()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .strip_prefix("run-")
                                .unwrap()
                                .parse()
                                .unwrap()
                        })
                        .collect(),
                );
                fs::write(first.cwd.join("merged.profdata"), b"merged").unwrap();
            }
            "llvm-cov" => {
                assert!(strict);
                let n = self.exports.get();
                self.exports.set(n + 1);
                assert_eq!(first.args[0], "export");
                assert!(first.args.iter().any(|s| s == "-format=lcov"));
                let count = 1 + first.args.iter().filter(|s| *s == "-object").count();
                self.object_counts.borrow_mut().push(count);
                if self.fail_export == Some(n) {
                    return Err("fixture export failed".into());
                }
                if self.change_source == Some(n) {
                    fs::write(
                        first.cwd.join("src/test code.rs"),
                        "fn changed() {}\nfn b() {}\n",
                    )
                    .unwrap();
                }
                line(0, false, "SF:src/test code.rs".into())?;
                line(0, false, format!("DA:1,{}", n + 1))?;
                line(0, false, "DA:2,0".into())?;
                line(0, false, "end_of_record".into())?;
            }
            "program-0" | "program-1" => {
                assert!(!strict);
                let profile =
                    PathBuf::from(first.env["LLVM_PROFILE_FILE"].replace("%m-%p", "123-45"));
                let ordinal = self.folders.borrow().len();
                self.folders
                    .borrow_mut()
                    .push(profile.parent().unwrap().to_owned());
                if self.missing != Some(ordinal) {
                    fs::write(&profile, b"raw").unwrap();
                    if self.extra_profile {
                        fs::write(profile.with_file_name("123-46.profraw"), b"child raw").unwrap();
                    }
                }
                if self.cancel {
                    job.signal.stop.store(true, Ordering::Release);
                    job.check()?;
                }
                if self.change_binary {
                    fs::write(&first.program, b"replaced").unwrap();
                }
                let name = first.args.last().unwrap();
                let bad = name == "broken";
                let status = if bad { "FAILED" } else { "ok" };
                line(0, false, "running 1 test".into())?;
                line(0, false, format!("test {name} ... {status}"))?;
                line(0, false, format!("test result: {status}."))?;
                return Ok(Some(if bad { 101 } else { 0 }));
            }
            other => panic!("unexpected program: {other}"),
        }
        Ok(Some(0))
    }
}

#[test]
fn per_test_collects_failed_profiles_and_reports_one_harness_exit_per_step() {
    let (_tmp, cases) = fixture();
    let (job, events) = job();
    let fake = Fake::default();
    let (success, reports) = job.collect(request(&cases, true), &fake).unwrap();
    assert!(!success);
    assert_eq!(fake.exports.get(), 5);
    assert_eq!(
        &*fake.merges.borrow(),
        &[vec![0, 1, 2], vec![0, 1], vec![0], vec![1], vec![2]]
    );
    assert_eq!(&*fake.object_counts.borrow(), &[2, 1, 1, 1, 1]);
    assert_eq!(
        reports
            .targets
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    assert!(!Arc::ptr_eq(&reports.targets[0].1, &reports.all));
    assert!(!Arc::ptr_eq(
        &reports.targets[0].1,
        &reports.individual[0].1
    ));
    assert!(Arc::ptr_eq(&reports.targets[1].1, &reports.individual[1].1));
    assert_eq!(reports.all.stats.lines.covered, 1);
    assert_eq!(reports.all.stats.lines.total, 2);
    assert_eq!(
        reports
            .individual
            .iter()
            .map(|(i, _)| *i)
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    let folders = fake.folders.borrow();
    assert_eq!(folders.len(), 3);
    assert_ne!(folders[0], folders[1]);
    assert!(!folders[0].parent().unwrap().exists());

    let mut history = crate::results::History::default();
    history.begin(3, cases, false);
    let mut exits = Vec::new();
    let mut boundaries = Vec::new();
    for event in events.try_iter() {
        match event {
            Event::Line { step, stderr, text } => history.line(step, stderr, &text),
            Event::NextInvocation { step } => {
                boundaries.push(step);
                history.next_invocation(step);
            }
            Event::Exit { step, code } => {
                exits.push((step, code));
                history.exit(step, code);
            }
            _ => {}
        }
    }
    history.finish(success, false, None);
    assert_eq!(boundaries, [0]);
    assert_eq!(exits, [(0, Some(101)), (1, Some(0))]);
    use crate::State::*;
    assert_eq!(
        history
            .outcomes(3)
            .iter()
            .map(|r| r.state)
            .collect::<Vec<_>>(),
        [Failed, Passed, Passed]
    );
}

#[test]
fn grouped_mode_exports_per_step_without_launching_tests_again() {
    let (_tmp, cases) = fixture();
    let (job, _events) = job();
    let fake = Fake::default();
    let (_, reports) = job.collect(request(&cases, false), &fake).unwrap();
    assert_eq!(fake.folders.borrow().len(), 2);
    assert_eq!(fake.exports.get(), 3);
    assert_eq!(&*fake.merges.borrow(), &[vec![0, 1], vec![0], vec![1]]);
    assert_eq!(reports.targets.len(), 2);
    assert!(reports.individual.is_empty());
    assert!(!Arc::ptr_eq(&reports.targets[0].1, &reports.targets[1].1));
}

#[test]
fn identical_scopes_share_the_same_export_even_with_child_profiles() {
    let (_tmp, cases) = fixture();
    for per_test in [false, true] {
        let (job, _events) = job();
        let fake = Fake {
            extra_profile: true,
            ..Default::default()
        };
        let (success, reports) = job.collect(request(&cases[..1], per_test), &fake).unwrap();
        assert!(!success);
        assert_eq!(fake.folders.borrow().len(), 1);
        assert_eq!(&*fake.merges.borrow(), &[vec![0, 0]]);
        assert_eq!(fake.exports.get(), 1);
        assert_eq!(reports.targets.len(), 1);
        assert!(Arc::ptr_eq(&reports.all, &reports.targets[0].1));
        if per_test {
            assert_eq!(reports.individual.len(), 1);
            assert!(Arc::ptr_eq(&reports.all, &reports.individual[0].1));
        } else {
            assert!(reports.individual.is_empty());
        }
    }
}

#[test]
fn missing_profiles_do_not_renumber_steps_or_attribute_a_sibling_to_a_failed_case() {
    let (_tmp, cases) = fixture();
    for count in [2, 3] {
        let (job, events) = job();
        let fake = Fake {
            missing: Some(0),
            ..Default::default()
        };
        let (success, reports) = job.collect(request(&cases[..count], true), &fake).unwrap();
        assert!(!success);
        assert!(events.try_iter().any(|event| matches!(
            event, Event::Log { stderr: true, text } if text.contains("No LLVM profile")
        )));
        assert_eq!(reports.individual.len(), count - 1);
        assert_eq!(reports.individual[0].0, 1);
        if count == 2 {
            assert_eq!(reports.targets.len(), 1);
            assert_eq!(reports.targets[0].0, 1);
            assert!(Arc::ptr_eq(&reports.all, &reports.targets[0].1));
            assert!(Arc::ptr_eq(&reports.all, &reports.individual[0].1));
            assert_eq!(&*fake.merges.borrow(), &[vec![1]]);
        } else {
            assert_eq!(reports.targets.len(), 2);
            assert_eq!(reports.individual[1].0, 2);
            assert!(Arc::ptr_eq(&reports.individual[0].1, &reports.targets[1].1));
            assert!(Arc::ptr_eq(&reports.individual[1].1, &reports.targets[0].1));
            assert_eq!(&*fake.merges.borrow(), &[vec![1, 2], vec![1], vec![2]]);
        }
    }
}

#[test]
fn missing_successful_profile_or_bad_target_export_cannot_publish_partial_reports() {
    for fake in [
        Fake {
            missing: Some(1),
            ..Default::default()
        },
        Fake {
            fail_export: Some(1),
            ..Default::default()
        },
        Fake {
            change_source: Some(1),
            ..Default::default()
        },
    ] {
        let (_tmp, cases) = fixture();
        let (job, _events) = job();
        let error = job.collect(request(&cases, true), &fake).unwrap_err();
        let expected = if fake.missing.is_some() {
            "No LLVM profile"
        } else if fake.fail_export.is_some() {
            "fixture export failed"
        } else {
            "Source changed"
        };
        assert!(error.contains(expected), "{error}");
        assert!(!fake.folders.borrow()[0].parent().unwrap().exists());
    }
}

#[test]
fn cancel_stale_sources_and_replaced_binaries_refuse_results_and_clean_profiles() {
    for n in 0..3 {
        let (_tmp, cases) = fixture();
        let (mut job, _events) = job();
        let fake = Fake {
            cancel: n == 0,
            change_binary: n == 1,
            ..Default::default()
        };
        if n == 2 {
            job.started = SystemTime::UNIX_EPOCH;
        }
        let err = job.collect(request(&cases, true), &fake).unwrap_err();
        assert!(
            err.contains(["cancelled", "changed", "Source changed"][n]),
            "{err}"
        );
        let folders = fake.folders.borrow();
        assert!(!folders.is_empty() && !folders[0].parent().unwrap().exists());
    }
}
