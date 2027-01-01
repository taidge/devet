use super::*;
use std::fs;
use tempfile::{TempDir, tempdir};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn project(source: &str) -> TempDir {
    let project = tempdir().unwrap();
    write(
        project.path(),
        "Cargo.toml",
        "[package]\nname='demo'\nversion='1.0.0'\n",
    );
    write(project.path(), "src/lib.rs", source);
    project
}

fn listing(names: &[&str]) -> Vec<String> {
    let mut lines: Vec<_> = names.iter().map(|name| format!("{name}: test")).collect();
    lines.push(String::new());
    lines.push(format!(
        "{} test{}, 0 benchmarks",
        names.len(),
        if names.len() == 1 { "" } else { "s" }
    ));
    lines
}

#[test]
fn passive_scan_includes_macro_only_and_empty_targets_without_starting_cargo() {
    let d = project("make_tests!();");
    let root = d.path();
    write(
        root,
        "Cargo.toml",
        r#"
[package]
name="demo"
version="1.0.0"
[[bin]]
name="demo"
test=false
[[test]]
name="not_libtest"
harness=false
[[example]]
name="opt_in"
test=true
[[bench]]
name="measured"
test=true
"#,
    );
    write(root, "src/main.rs", "fn main() {}");
    write(root, "src/bin/custom/main.rs", "fn main() {}");
    write(root, "tests/not_libtest.rs", "#[test] fn skipped() {}");
    write(root, "tests/empty.rs", "");
    write(root, "examples/opt_in.rs", "fn main() {}");
    write(root, "examples/default.rs", "fn main() {}");
    write(root, "benches/measured.rs", "");
    let c = catalog(root).unwrap();
    assert!(c.cases.is_empty());
    assert_eq!(c.cases, crate::discover(root).unwrap());
    let names: Vec<_> = c.targets.iter().map(|t| t.target.as_str()).collect();
    assert_eq!(
        names,
        [
            "bench:measured",
            "bin:custom",
            "example:opt_in",
            "lib",
            "test:empty"
        ]
    );
    assert!(
        c.targets
            .iter()
            .all(|t| !t.has_source() && !t.ignored && t.path.is_file())
    );
    assert_eq!(c.targets[3].path, root.join("src/lib.rs"));
    assert_eq!(
        c.targets[3].source_key,
        crate::decorations::source_key("make_tests!();")
    );
    // Planning only constructs argv. No Cargo process or workspace writes.
    assert_eq!(
        crate::plan(root, &c.targets).unwrap().steps.len(),
        names.len()
    );
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());
    assert_eq!(catalog(root).unwrap(), c);
}

#[test]
fn workspace_and_macro_inputs_affect_identity_without_changing_known_cases() {
    let d = tempdir().unwrap();
    let root = d.path();
    let workspace = "[workspace]\nmembers=['demo']\n";
    write(root, "Cargo.toml", workspace);
    write(root, "demo/Cargo.toml", "[package]\nname='demo'\n");
    write(
        root,
        "demo/src/lib.rs",
        "mod factory; include!(\"extra.rs\");",
    );
    write(root, "demo/src/factory.rs", "make_test!(a);");
    write(root, "demo/src/extra.rs", "generate!(x);");
    let original = catalog(root).unwrap();
    write(root, "Cargo.lock", "# produced by Cargo");
    write(
        root,
        "target/debug/build/demo/out/generated.rs",
        "make_test!(generated);",
    );
    write(root, "README.md", "# unrelated");
    assert_eq!(original, catalog(root).unwrap());
    for (path, before, changed) in [
        (
            "Cargo.toml",
            workspace,
            "[workspace]\nmembers=['demo']\nresolver='2'\n",
        ),
        (
            "demo/Cargo.toml",
            "[package]\nname='demo'\n",
            "[package]\nname='demo'\nversion='0.1.0'\n",
        ),
        ("demo/src/factory.rs", "make_test!(a);", "make_test!(b);"),
        ("demo/src/extra.rs", "generate!(x);", "generate!(y);"),
    ] {
        write(root, path, changed);
        let updated = catalog(root).unwrap();
        assert_eq!(original.targets, updated.targets);
        assert_eq!(original.cases, updated.cases);
        assert_ne!(original, updated);
        write(root, path, before);
        assert_eq!(original, catalog(root).unwrap());
    }
}

#[test]
fn listing_is_authoritative_per_target_and_never_invents_a_declaration() {
    let d = project("mod tests;\n#[cfg(feature=\"off\")] #[test] fn disabled() {}\n");
    let root = d.path();
    write(
        root,
        "src/tests.rs",
        "\u{feff}#[test]\r\n#[ignore]\r\nfn known() {}\r\n",
    );
    write(root, "tests/external.rs", "build_suite!();");
    let c = catalog(root).unwrap();
    assert_eq!(c.cases.len(), 2);
    let known = c.cases.iter().find(|t| t.name == "tests::known").unwrap();
    assert!(known.ignored);
    let mut all = listing(&["tests::known", "宏::例", "macro_case", "macro_case"]);
    all[0].push_str("\r\n");
    let lists = [
        (all, listing(&["macro_case"])),
        (listing(&["tests::known"]), listing(&["tests::known"])),
    ];
    let merged = c.merge(&lists).unwrap();
    let names: Vec<_> = merged
        .iter()
        .map(|x| (x.target.as_str(), x.name.as_str(), x.ignored))
        .collect();
    assert_eq!(
        names,
        [
            ("lib", "macro_case", true),
            ("lib", "宏::例", false),
            ("lib", "tests::known", false),
            ("test:external", "tests::known", true),
        ]
    );
    assert_eq!(merged[2].line, 3);
    assert_eq!(merged[2].path, known.path);
    assert_eq!(merged[2].source_key, known.source_key);
    for (case, target) in [(0, 0), (1, 0), (3, 1)] {
        assert!(!merged[case].has_source());
        assert_eq!(merged[case].path, c.targets[target].path);
        assert_eq!(merged[case].source_key, c.targets[target].source_key);
    }
    assert_eq!(crate::plan(root, &merged).unwrap().steps.len(), 2);
    let mut reordered = lists.clone();
    reordered[0].0.swap(0, 1);
    assert_eq!(merged, c.merge(&reordered).unwrap());
    assert_eq!(c.cases, crate::discover(root).unwrap());
}

#[test]
fn alternative_cfg_definitions_are_ambiguous_and_benchmarks_are_not_tests() {
    let d = project(
        "#[cfg(unix)] #[test] fn duplicate() {}\n#[cfg(windows)] #[test] fn duplicate() {}",
    );
    let c = catalog(d.path()).unwrap();
    let list = vec![
        "bench_a: benchmark".into(),
        "duplicate: test".into(),
        "1 test, 1 benchmark".into(),
    ];
    let result = c.merge(&[(list, listing(&[]))]).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, "duplicate");
    assert!(!result[0].has_source());
    assert!(c.merge(&[(listing(&[]), listing(&[]))]).unwrap().is_empty());
}

#[test]
fn incomplete_or_untrusted_output_cannot_publish_a_partial_result() {
    let d = project("#[test] fn unit() {}");
    write(d.path(), "tests/smoke.rs", "suite!();");
    let c = catalog(d.path()).unwrap();
    let saved = c.clone();
    let first = (listing(&["unit"]), listing(&[]));
    assert!(c.merge(std::slice::from_ref(&first)).is_err());
    for bad in [
        (Vec::new(), listing(&[])),
        (listing(&["valid"]), Vec::new()),
        (
            vec!["valid: test".into(), "0 tests, 0 benchmarks".into()],
            listing(&[]),
        ),
        (
            vec!["0 tests, 0 benchmarks".into(), "late: test".into()],
            listing(&[]),
        ),
        (listing(&["valid"]), listing(&["unit"])),
        (listing(&["--help"]), listing(&[])),
        (listing(&["a::"]), listing(&[])),
        (listing(&["a;b"]), listing(&[])),
        (listing(&["a\nother"]), listing(&[])),
        (listing(&["a\u{202e}b"]), listing(&[])),
        (listing(&[&"n".repeat(LINE_BYTES)]), listing(&[])),
        (vec![String::new(); LIST_LINES], listing(&[])),
        (
            vec!["n".repeat(LINE_BYTES); LIST_BYTES / LINE_BYTES],
            listing(&[]),
        ),
    ] {
        assert!(c.merge(&[first.clone(), bad]).is_err());
        assert_eq!(saved, c);
    }
    assert_eq!(
        c.merge(&[first, (listing(&[]), listing(&[]))]).unwrap(),
        c.cases
    );
}
