//! All fixtures are parsed as text. None of these tests launches Cargo.
use super::*;
use std::fs;
use tempfile::{TempDir, tempdir};

fn write(dir: &Path, path: &str, text: &str) {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn fixture() -> TempDir {
    let d = tempdir().unwrap();
    let root = d.path();
    write(root, "Cargo.toml", "[workspace]\nmembers=['crates/*']\n");
    write(
        root,
        "crates/one/Cargo.toml",
        "[package]\nname='one'\nversion='0.1.0'\n",
    );
    write(
        root,
        "crates/one/src/lib.rs",
        r##"
// #[test] fn imaginary() {}
const EXAMPLE:&str = "#[test] fn just_text() {}";
#[cfg(test)]
mod tests {
    #[test] fn same() {}
    #[ignore = "slow machine"]
    #[test]
    fn slow() {}
    mod child;
}
#[cfg(not(test))]
#[test]
fn unreachable() {}
mod nested;
#[path = "custom file.rs"]
mod mapped;
"##,
    );
    write(
        root,
        "crates/one/src/tests/child.rs",
        "#[tokio::test]\nasync fn smoke() {}\n",
    );
    write(root, "crates/one/src/nested/mod.rs", "mod sibling;\n");
    write(
        root,
        "crates/one/src/nested/sibling.rs",
        "#[test] fn unicode_例() {}\n",
    );
    write(
        root,
        "crates/one/src/custom file.rs",
        "#[test] fn path_override() {}\n",
    );
    write(
        root,
        "crates/one/src/unlinked.rs",
        "#[test] fn orphan() {}\n",
    );
    write(
        root,
        "crates/one/src/main.rs",
        "mod tests { #[test] fn same() {} }\n",
    );
    write(
        root,
        "crates/one/src/bin/export/main.rs",
        "#[test] fn binary() {}\n",
    );
    write(
        root,
        "crates/one/tests/integration.rs",
        "mod common; #[test] fn ok() {}\n",
    );
    write(
        root,
        "crates/one/tests/common/mod.rs",
        "#[test] fn shared() {}\n",
    );
    write(
        root,
        "crates/one/tests/session/main.rs",
        "#[test] fn other() {}\n",
    );
    write(
        root,
        "crates/two/Cargo.toml",
        "[package]\nname='two'\nversion='0.1.0'\n[lib]\npath='lib.rs'\n",
    );
    write(
        root,
        "crates/two/lib.rs",
        "mod tests { #[test] fn same() {} }\n",
    );
    d
}

#[test]
fn discovery_follows_project_module_graph_and_source_spans() {
    let d = fixture();
    let cases = discover(d.path()).unwrap();
    let names: Vec<_> = cases
        .iter()
        .map(|c| (c.package.as_str(), c.target.as_str(), c.name.as_str()))
        .collect();
    assert_eq!(names.len(), 11, "{names:?}");
    for expected in [
        ("one", "lib", "tests::same"),
        ("one", "lib", "tests::child::smoke"),
        ("one", "lib", "nested::sibling::unicode_例"),
        ("one", "lib", "mapped::path_override"),
        ("one", "bin:one", "tests::same"),
        ("one", "bin:export", "binary"),
        ("one", "test:integration", "common::shared"),
        ("one", "test:session", "other"),
        ("two", "lib", "tests::same"),
    ] {
        assert!(names.contains(&expected), "{expected:?}");
    }
    let ignored = cases.iter().find(|c| c.ignored).unwrap();
    assert_eq!(ignored.name, "tests::slow");
    assert_eq!(ignored.line, 9);
    assert_eq!(ignored.path, d.path().join("crates/one/src/lib.rs"));
    assert!(!d.path().join("Cargo.lock").exists());
    assert!(!d.path().join("target").exists());
}

#[test]
fn custom_targets_ignore_disabled_harnesses_unlinked_files_and_module_cycles() {
    let d = tempdir().unwrap();
    let root = d.path();
    write(
        root,
        "Cargo.toml",
        r#"
[package]
name="sample"
autotests=false
[[bin]]
name="manual"
path="src/bin/old.rs"
[[test]]
name="enabled"
path="extra/entry.rs"
[[test]]
name="disabled"
harness=false
path="extra/no.rs"
[lib]
test=false
"#,
    );
    write(root, "src/bin/old.rs", "#[test] fn bin() {}");
    write(root, "tests/unlinked.rs", "#[test] fn other() {}");
    write(root, "src/lib.rs", "#[test] fn other() {}");
    write(
        root,
        "extra/entry.rs",
        r#"#[path="entry.rs"] mod cycle; #[test] fn once() {}"#,
    );
    write(root, "extra/no.rs", "#[test] fn other() {}");
    let cases = discover(root).unwrap();
    let names: Vec<_> = cases
        .iter()
        .map(|c| (c.target.as_str(), c.name.as_str()))
        .collect();
    assert_eq!(names, [("bin:manual", "bin"), ("test:enabled", "once")]);
}

#[test]
fn bad_project_does_not_hide_sibling_tests_or_read_paths_outside_the_workspace() {
    let d = tempdir().unwrap();
    let root = d.path().join("sub");
    write(d.path(), "outside.rs", "#[test] fn outside() {}");
    write(&root, "broken/Cargo.toml", "[oops");
    write(&root, "ok/Cargo.toml", "[package]\nname='ok'\n");
    write(
        &root,
        "ok/src/lib.rs",
        r#"#[path="../../../outside.rs"] mod foreign; #[test] fn local() {}"#,
    );
    let cases = discover(&root).unwrap();
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0].name, "local");
    assert!(discover(&root.join("broken")).is_err());
}

#[test]
fn exact_plans_partition_same_names_and_honor_ignore() {
    let d = fixture();
    let cases = discover(d.path()).unwrap();
    let selected: Vec<_> = cases
        .iter()
        .filter(|c| c.name == "tests::same" || c.ignored)
        .cloned()
        .collect();
    let plan_all = plan(d.path(), &selected).unwrap();
    assert_eq!(plan_all.steps.len(), 3);
    for step in &plan_all.steps {
        assert_eq!(step.program, Path::new("cargo"));
        assert!(step.env.is_empty());
        assert_eq!(step.matchers, ["$rustc"]);
        let args = &step.args;
        let sep = args.iter().position(|s| s == "--").unwrap();
        assert!(args[..sep].iter().any(|s| s == "--manifest-path"));
        assert!(args[sep..].iter().any(|s| s == "--exact"));
        assert!(args[sep..].iter().any(|s| s == "tests::same"));
        assert!(!args.iter().any(|s| s == "--ignored" || s.contains("smoke")));
    }
    let ignored = cases.iter().find(|c| c.ignored).unwrap();
    let single = plan(d.path(), std::slice::from_ref(ignored)).unwrap();
    assert!(single.steps[0].args.iter().any(|s| s == "--ignored"));
    assert_eq!(single.steps[0].args.last().unwrap(), "tests::slow");
    let watched = continuous_plan(d.path(), std::slice::from_ref(ignored)).unwrap();
    assert!(!watched.steps[0].args.iter().any(|s| s == "--ignored"));
    assert_eq!(watched.steps[0].args.last().unwrap(), "tests::slow");
}

#[test]
fn names_and_target_globs_cannot_turn_into_flags() {
    let d = fixture();
    let mut case = discover(d.path()).unwrap().remove(0);
    for name in [
        "--list",
        "name; echo test",
        "mod::--ignored",
        "ok\n--skip",
        "ok::",
    ] {
        case.name = name.into();
        assert!(plan(d.path(), std::slice::from_ref(&case)).is_err());
    }
    case.name = "safe".into();
    for target in ["test:*", "bin:--example", "example:abc?", "bad:xyz"] {
        case.target = target.into();
        assert!(plan(d.path(), std::slice::from_ref(&case)).is_err());
    }
    assert!(plan(d.path(), &[]).is_err());
}

#[test]
fn per_step_results_keep_input_order_and_extract_panic_details() {
    let d = fixture();
    let cases: Vec<_> = discover(d.path())
        .unwrap()
        .into_iter()
        .filter(|c| c.name == "tests::same")
        .collect();
    let mut tracker = Tracker::new(&cases);
    assert!(tracker.results().iter().all(|r| r.state == State::Queued));
    tracker.line(1, "running 1 test");
    assert_eq!(tracker.results()[1].state, State::Running);
    tracker.line(1, "test tests::same ... FAILED");
    tracker.line(1, "failures:");
    tracker.line(1, "---- tests::same stdout ----");
    tracker.line(
        1,
        "thread 'tests::same' (32945) panicked at crates/one/src/custom file.rs:19:7:",
    );
    tracker.line(1, "assertion `left == right` failed");
    tracker.line(1, " left: 1");
    tracker.line(1, "right: 2");
    tracker.line(1, "failures:");
    tracker.line(1, "test result: FAILED. 0 passed; 1 failed;");
    tracker.line(0, "test tests::same - should panic ... ok");
    tracker.line(2, "test tests::same ... ignored, no device");
    tracker.finish(false, false);
    let results = tracker.results();
    assert_eq!(results[0].state, State::Passed);
    assert_eq!(results[1].state, State::Failed);
    assert_eq!(
        results[1].location,
        Some((d.path().join("crates/one/src/custom file.rs"), 19, 7))
    );
    assert!(results[1].message.contains("left: 1"));
    assert_eq!(results[2].state, State::Skipped);
    assert_eq!(results[2].message, "no device");
}

#[test]
fn incomplete_cancelled_and_filtered_tests_are_distinct() {
    let d = fixture();
    let cases: Vec<_> = discover(d.path())
        .unwrap()
        .into_iter()
        .filter(|c| c.name == "tests::same")
        .collect();
    let mut tracker = Tracker::new(&cases);
    tracker.line(0, "running 0 tests");
    tracker.line(0, "test result: ok. 0 passed; 0 failed");
    tracker.line(1, "running 1 test");
    tracker.line(2, "test tests::same ... ok");
    tracker.line(99, "ignored");
    tracker.finish(false, true);
    assert_eq!(
        tracker
            .results()
            .iter()
            .map(|r| r.state)
            .collect::<Vec<_>>(),
        [State::Skipped, State::Cancelled, State::Passed]
    );
    tracker.line(1, "test tests::same ... ok");
    assert_eq!(tracker.results()[1].state, State::Cancelled);
    let mut tracker = Tracker::new(&cases);
    tracker.finish(false, false);
    assert!(tracker.results().iter().all(|r| r.state == State::Errored));
}

#[test]
fn duplicate_selections_share_a_filter_and_uncaptured_panics_can_still_pass() {
    let d = fixture();
    let first = discover(d.path()).unwrap().remove(0);
    let cases = [first.clone(), first.clone()];
    let run = plan(d.path(), &cases).unwrap();
    assert_eq!(run.steps.len(), 1);
    assert_eq!(
        run.steps[0]
            .args
            .iter()
            .filter(|s| **s == first.name)
            .count(),
        1
    );
    let mut tracker = Tracker::new(&cases);
    tracker.line(
        0,
        &format!(
            "thread '{}' panicked at 'expected panic', {}:3:4",
            first.name,
            first.path.display()
        ),
    );
    tracker.line(0, &format!("test {} - should panic ... ok", first.name));
    tracker.finish(true, false);
    assert!(
        tracker
            .results()
            .iter()
            .all(|r| r.state == State::Passed && r.location.is_none() && r.message.is_empty())
    );
}
