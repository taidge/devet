//! Synthetic Cargo stdout only. Fixtures are regular files, never executed.
use super::*;
use serde_json::json;
use tempfile::{TempDir, tempdir};

fn fixture() -> (TempDir, Vec<Case>) {
    let dir = tempdir().unwrap();
    let root = dir.path().join("workspace");
    let cwd = root.join("test package");
    fs::create_dir_all(cwd.join("src")).unwrap();
    fs::create_dir_all(cwd.join("tests")).unwrap();
    fs::write(
        cwd.join("Cargo.toml"),
        "[package]\nname='demo-app'\nversion='1.0.0'\n[lib]\nname='custom_library'\n",
    )
    .unwrap();
    fs::write(
        cwd.join("src/lib.rs"),
        "#[test] #[ignore] fn one() {} #[test] fn 二() {}",
    )
    .unwrap();
    fs::write(cwd.join("tests/smoke.rs"), "#[test] fn one() {}").unwrap();
    let cases = crate::discover(&root).unwrap();
    assert_eq!(cases.len(), 3);
    (dir, cases)
}

fn build(cases: &[Case]) -> Build {
    Build::new(&crate::plan(&cases[0].root, cases).unwrap(), cases).unwrap()
}

fn binary(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"test binary").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn messages(dir: &TempDir, build: &Build, i: usize) -> (Value, Value, PathBuf) {
    let target_dir = dir.path().join("separate output");
    let exe = target_dir.join(format!("custom/debug/deps/arbitrary-{i}.exe"));
    binary(&exe);
    let manifest = build.requests[i].manifest.canonicalize().unwrap();
    let id = "path+file:///workspace/test%20package#demo-app@1.0.0";
    let cwd = &build.targets[i].cwd;
    let lib = json!({"name":"custom_library", "kind":["lib"], "src_path":cwd.join("src/lib.rs")});
    let smoke = json!({"name":"smoke", "kind":["test"], "src_path":cwd.join("tests/smoke.rs")});
    let target = if build.requests[i].selector == "lib" {
        &lib
    } else {
        &smoke
    };
    let metadata = json!({
        "target_directory":target_dir,
        "packages":[
            {"name":"sibling", "manifest_path":cwd.join("sibling/Cargo.toml"), "id":"another"},
            {"name":"demo-app", "id":id, "manifest_path":manifest, "targets":[lib, smoke]}
        ]
    });
    let artifact = json!({
        "reason":"compiler-artifact", "manifest_path":manifest, "package_id":id,
        "target":target, "profile":{"test":true}, "fresh":true,
        "executable":exe.canonicalize().unwrap(), "filenames":[exe.canonicalize().unwrap()]
    });
    (metadata, artifact, exe)
}

fn feed(
    artifacts: &mut Artifacts,
    build: &Build,
    step: usize,
    value: &Value,
) -> Result<(), String> {
    artifacts.line(build, step, &value.to_string())
}

#[test]
fn plans_are_paired_per_group_and_preserve_exact_filter_policy() {
    let (_dir, cases) = fixture();
    let selection = [cases[2].clone(), cases[1].clone(), cases[0].clone()];
    let run = crate::plan(&selection[0].root, &selection).unwrap();
    let build = Build::new(&run, &selection).unwrap();
    assert_eq!(build.plan.steps.len(), 4);
    assert_eq!(build.targets.len(), 2);
    assert_eq!(build.requests[0].selector, "test:smoke");
    assert_eq!(build.requests[1].selector, "lib");
    for (i, original) in run.steps.iter().enumerate() {
        let meta = &build.plan.steps[i * 2];
        let compile = &build.plan.steps[i * 2 + 1];
        assert_eq!(meta.cwd, original.cwd);
        assert_eq!(compile.cwd, original.cwd);
        assert_eq!(meta.program, Path::new("cargo"));
        assert_eq!(compile.program, Path::new("cargo"));
        assert_eq!(
            meta.args,
            [
                "metadata",
                "--no-deps",
                "--format-version",
                "1",
                "--manifest-path",
                original.args[4].as_str(),
            ]
        );
        assert_eq!(
            compile.args[..7],
            [
                "test",
                "--no-run",
                "--message-format=json-render-diagnostics",
                "--config",
                "profile.test.debug=2",
                "--config",
                "profile.test.strip=false"
            ]
        );
        let split = original.args.iter().position(|a| a == "--").unwrap();
        assert_eq!(compile.args[7..], original.args[1..split]);
        assert_eq!(build.targets[i].args, original.args[split + 1..]);
    }
    let ignored = &cases[..1];
    let explicit = crate::plan(&cases[0].root, ignored).unwrap();
    let respect = crate::continuous_plan(&cases[0].root, ignored).unwrap();
    assert!(
        Build::new(&explicit, ignored).unwrap().targets[0]
            .args
            .iter()
            .any(|a| a == "--ignored")
    );
    assert!(
        !Build::new(&respect, ignored).unwrap().targets[0]
            .args
            .iter()
            .any(|a| a == "--ignored")
    );
    let mut altered = explicit;
    altered.steps[0].args.push("--unreviewed".into());
    assert!(Build::new(&altered, ignored).is_err());
    assert!(Build::new(&run, &[]).is_err());
}

#[test]
fn metadata_resolves_custom_library_and_external_target_directory_without_guessing() {
    let (dir, cases) = fixture();
    let build = build(&cases);
    let mut artifacts = Artifacts::default();
    let mut paths = vec![];
    for i in 0..2 {
        let (meta, data, exe) = messages(&dir, &build, i);
        let step = i * 2;
        feed(&mut artifacts, &build, step, &meta).unwrap();
        let mut dependency = data.clone();
        dependency["package_id"] = json!("another");
        dependency["executable"] = json!("ignored-dependency");
        feed(&mut artifacts, &build, step + 1, &dependency).unwrap();
        let mut other = data.clone();
        other["profile"]["test"] = json!(false);
        other["executable"] = json!("ignored-normal-binary");
        feed(&mut artifacts, &build, step + 1, &other).unwrap();
        feed(
            &mut artifacts,
            &build,
            step + 1,
            &json!({"reason":"compiler-message"}),
        )
        .unwrap();
        feed(&mut artifacts, &build, step + 1, &data).unwrap();
        feed(
            &mut artifacts,
            &build,
            step + 1,
            &json!({"reason":"build-finished","success":true}),
        )
        .unwrap();
        paths.push(dunce::canonicalize(exe).unwrap());
    }
    let programs = artifacts.finish(&build).unwrap();
    assert_eq!(programs.len(), 2);
    for (i, program) in programs.iter().enumerate() {
        assert_eq!(program.target, build.targets[i]);
        assert_eq!(program.executable, paths[i]);
        assert!(!program.executable.starts_with(&program.target.cwd));
        program.validate().unwrap();
    }
}

#[test]
fn missing_mismatched_or_ambiguous_records_never_produce_a_program() {
    let (dir, cases) = fixture();
    let build = build(&cases[..1]);
    let (metadata, data, exe) = messages(&dir, &build, 0);
    let reject = |meta: &Value, records: &[Value]| {
        let mut artifacts = Artifacts::default();
        let _ = feed(&mut artifacts, &build, 0, meta);
        for row in records {
            let _ = feed(&mut artifacts, &build, 1, row);
        }
        assert!(artifacts.finish(&build).is_err());
    };
    reject(&metadata, &[]);
    for (key, value) in [
        ("/package_id", json!("wrong-id")),
        ("/manifest_path", json!(dir.path().join("wrong.toml"))),
        ("/target/kind", json!(["bin"])),
        ("/target/name", json!("demo_app")),
        ("/target/src_path", json!(dir.path().join("wrong.rs"))),
        ("/profile/test", json!(false)),
        ("/filenames", json!([dir.path().join("unrelated.exe")])),
        ("/executable", Value::Null),
        ("/executable", json!("relative.exe")),
        ("/executable", json!(exe.with_file_name("missing.exe"))),
    ] {
        let mut bad = data.clone();
        *bad.pointer_mut(key).unwrap() = value;
        reject(&metadata, &[bad]);
    }
    for (key, value) in [
        ("/target_directory", json!("relative")),
        ("/packages/1/name", json!("not-demo")),
        ("/packages/1/id", json!("wrong-id")),
        ("/packages/1/targets/0/name", json!("not_custom")),
        (
            "/packages/1/targets/1",
            metadata["packages"][1]["targets"][0].clone(),
        ),
        ("/packages/0", metadata["packages"][1].clone()),
    ] {
        let mut bad = metadata.clone();
        *bad.pointer_mut(key).unwrap() = value;
        reject(&bad, std::slice::from_ref(&data));
    }
    let second = exe.with_file_name("other.exe");
    binary(&second);
    let mut another = data.clone();
    another["executable"] = json!(second);
    another["filenames"] = json!([second]);
    reject(&metadata, &[data.clone(), another]);
    reject(
        &metadata,
        &[
            data.clone(),
            json!({"reason":"build-finished","success":false}),
        ],
    );
    let mut artifacts = Artifacts::default();
    assert!(artifacts.line(&build, 0, "{").is_err());
    assert!(artifacts.finish(&build).is_err());
    assert!(feed(&mut Artifacts::default(), &build, 1, &data).is_err());
    assert!(feed(&mut Artifacts::default(), &build, 2, &metadata).is_err());
}

#[test]
fn rejects_sibling_prefixes_parent_components_and_same_name_replacements() {
    let (dir, cases) = fixture();
    let build = build(&cases[..1]);
    let (meta, data, exe) = messages(&dir, &build, 0);
    let outside = dir.path().join("separate output extra/other.exe");
    binary(&outside);
    for bad in [
        outside,
        exe.parent().unwrap().join("../deps/arbitrary-0.exe"),
    ] {
        let mut artifacts = Artifacts::default();
        feed(&mut artifacts, &build, 0, &meta).unwrap();
        let mut escaped = data.clone();
        escaped["executable"] = json!(bad);
        escaped["filenames"] = json!([bad]);
        assert!(feed(&mut artifacts, &build, 1, &escaped).is_err());
    }
    let collect = || {
        let mut artifacts = Artifacts::default();
        feed(&mut artifacts, &build, 0, &meta).unwrap();
        feed(&mut artifacts, &build, 1, &data).unwrap();
        artifacts
    };
    let mut program = collect().finish(&build).unwrap().remove(0);
    let pending = collect();
    fs::rename(&exe, exe.with_file_name("original.exe")).unwrap();
    binary(&exe);
    assert!(pending.finish(&build).is_err());
    assert!(program.validate().is_err());
    program.executable = exe.with_file_name("original.exe");
    assert!(program.validate().is_err());
    let fresh = collect().finish(&build).unwrap().remove(0);
    fs::write(&exe, b"changed contents").unwrap();
    assert!(fresh.validate().is_err());
    fs::remove_file(&exe).unwrap();
    assert!(fresh.validate().is_err());
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_ancestors_symlinked_executables_and_nonexecutable_files() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (dir, cases) = fixture();
    let build = build(&cases[..1]);
    let (meta, mut data, exe) = messages(&dir, &build, 0);
    let mirror = exe.parent().unwrap().join("mirror");
    symlink(exe.parent().unwrap(), &mirror).unwrap();
    let link = exe.with_file_name("link");
    symlink(&exe, &link).unwrap();
    for bad in [mirror.join(exe.file_name().unwrap()), link, exe.clone()] {
        if bad == exe {
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let mut artifacts = Artifacts::default();
        feed(&mut artifacts, &build, 0, &meta).unwrap();
        data["executable"] = json!(bad);
        data["filenames"] = json!([bad]);
        assert!(feed(&mut artifacts, &build, 1, &data).is_err());
    }
}

#[cfg(windows)]
#[test]
fn windows_extended_prefix_is_normalized_and_device_paths_are_rejected() {
    assert_eq!(
        ordinary(Path::new(r"\\?\C:\tests\app.exe")).unwrap(),
        Path::new(r"C:\tests\app.exe")
    );
    for name in [
        r"\\.\C:\tests\app.exe",
        r"C:\tests\app.exe:alternate",
        r"C:app.exe",
    ] {
        assert!(ordinary(Path::new(name)).is_err());
    }
}
