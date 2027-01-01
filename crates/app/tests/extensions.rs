//! Exercise independent Devet processes against the same isolated profile.
//! These invocations must complete without creating a desktop window.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output},
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn package(dir: &Path, file: &str, version: &str, broken: bool) {
    let mut zip = ZipWriter::new(fs::File::create(dir.join(file)).unwrap());
    let manifest = json!({
        "publisher":"Blue","name":"Rain","version":version,"displayName":"Rain 配色",
        "main":"./index.js",
        "contributes":{"themes":[{"id":"rain.blue","label":"Rain Blue","uiTheme":"vs","path":"./theme.json"}]}
    });
    for (name, contents) in [
        ("[Content_Types].xml", "<Types/>".to_owned()),
        ("extension/package.json", manifest.to_string()),
        (
            "extension/index.js",
            "throw Error('unexpected activation')".to_owned(),
        ),
        (
            "extension/theme.json",
            if broken {
                "{".to_owned()
            } else {
                json!({"colors":{"panel.background":"#036"}}).to_string()
            },
        ),
    ] {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(contents.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_devet"))
        .current_dir(dir)
        .env("DEVET_EXTENSION_HOME", dir.join("profile"))
        .env("DEVET_EXTENSIONS", dir.join("manual"))
        .args(args)
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn list(dir: &Path) -> Value {
    serde_json::from_str(&ok(dir, &["--list-extensions", "--json"])).unwrap()
}

#[test]
fn installed_versions_survive_restarts_downgrade_and_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    package(dir, "v1 theme.vsix", "1.0.0", false);
    package(dir, "新版.vsix", "2.0.0", false);
    package(dir, "invalid.vsix", "3.0.0", true);
    let info: Value = serde_json::from_str(&ok(
        dir,
        &["--inspect-extension", "v1 theme.vsix", "--json"],
    ))
    .unwrap();
    assert_eq!(info["id"], "blue.rain");
    assert_eq!(info["themes"], json!(["rain.blue"]));
    assert_eq!(info["has_code"], true);
    assert_eq!(list(dir), json!([]));
    assert!(!dir.join("profile").exists());
    ok(dir, &["--install-extension", "v1 theme.vsix"]);
    assert_eq!(
        ok(dir, &["--list-extensions", "--show-versions"]),
        "blue.rain@1.0.0"
    );
    let location = ok(dir, &["--locate-extension=Blue.Rain"]);
    assert!(Path::new(&location).join("theme.json").is_file());
    ok(dir, &["--disable-extension", "BLUE.RAIN"]);
    ok(dir, &["--install-extension=新版.vsix"]);
    let v2 = list(dir);
    assert_eq!(v2[0]["version"], "2.0.0");
    assert_eq!(v2[0]["enabled"], false);
    assert_ne!(v2[0]["directory"], location);
    for file in ["invalid.vsix", "v1 theme.vsix", "missing.vsix"] {
        let out = run(dir, &["--install-extension", file]);
        assert!(!out.status.success());
        assert!(!out.stderr.is_empty());
        assert_eq!(list(dir), v2);
    }
    ok(dir, &["--force", "--install-extension", "v1 theme.vsix"]);
    assert_eq!(list(dir)[0]["enabled"], false);
    ok(dir, &["--enable-extension", "blue.rain"]);
    assert_eq!(list(dir)[0]["enabled"], true);
    assert_eq!(list(dir)[0]["version"], "1.0.0");
    ok(dir, &["--uninstall-extension", "blue.rain"]);
    assert_eq!(list(dir), json!([]));
    assert!(dir.join("v1 theme.vsix").is_file());
}

#[test]
fn independent_profiles_and_batch_failure_do_not_modify_manual_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let manual = dir.join("manual");
    fs::create_dir(&manual).unwrap();
    fs::write(manual.join("package.json"), "external").unwrap();
    package(dir, "good.vsix", "0.5.0", false);
    let out = run(
        dir,
        &[
            "--extensions-dir",
            "second profile",
            "--install-extension",
            "missing.vsix",
            "--install-extension",
            "good.vsix",
        ],
    );
    assert!(!out.status.success());
    assert_eq!(
        ok(
            dir,
            &["--extensions-dir=second profile", "--list-extensions"]
        ),
        "blue.rain"
    );
    assert_eq!(list(dir), json!([]));
    for args in [
        vec!["--uninstall-extension", "blue.rain"],
        vec!["--install-extension", "good.vsix", "other.vsix"],
        vec!["--install-extension", "good.vsix", "--unknown"],
        vec!["--install-extension", "--force"],
        vec!["--enable-extension", "../manual"],
    ] {
        assert!(!run(dir, &args).status.success());
        assert_eq!(list(dir), json!([]));
    }
    assert_eq!(
        fs::read_to_string(manual.join("package.json")).unwrap(),
        "external"
    );
}
