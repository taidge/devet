use super::*;
use serde_json::{Value, json};
use tempfile::tempdir;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn archive(base: &Path, name: &str, version: &str, extra: &[(&str, &str)]) -> PathBuf {
    let path = base.join(format!("{name}-{version}.vsix"));
    let file = File::create(&path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let manifest = json!({
        "publisher": "Sample",
        "name": name,
        "version": version,
        "displayName": format!("Sample {name}"),
        "description": "Local extension store fixture",
        "engines": {"vscode":"*"}
    });
    zip.start_file("extension/package.json", options).unwrap();
    zip.write_all(manifest.to_string().as_bytes()).unwrap();
    for &(entry, content) in extra {
        zip.start_file(entry, options).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    path
}

fn managed(temp: &tempfile::TempDir) -> Store {
    Store::new(
        dunce::canonicalize(temp.path())
            .unwrap()
            .join("home/managed"),
    )
}

#[test]
fn discovery_does_not_write_and_lifecycle_persists_generations() {
    let temp = tempdir().unwrap();
    let store = managed(&temp);
    assert!(store.list().unwrap().is_empty());
    assert!(!store.root().exists());
    let vsix = archive(
        temp.path(),
        "example",
        "1.0.0",
        &[("extension/readme.md", "hello")],
    );
    let first = store.install(&vsix, false).unwrap();
    assert!(first.enabled);
    assert_eq!(first.manifest.id, "sample.example");
    assert_eq!(
        fs::read_to_string(first.directory.join("readme.md")).unwrap(),
        "hello"
    );
    assert_eq!(
        first.directory.parent().unwrap(),
        store.root().join("packages")
    );
    assert_eq!(store.set_enabled(&first, true).unwrap(), first);

    let disabled = store.set_enabled(&first, false).unwrap();
    assert_ne!(first.generation, disabled.generation);
    assert_eq!(first.directory, disabled.directory);
    assert!(!disabled.enabled);
    let reopened = managed(&temp);
    assert_eq!(reopened.list().unwrap(), [disabled.clone()]);
    assert!(reopened.uninstall(&first).is_err());
    assert!(reopened.set_enabled(&first, true).is_err());
    assert!(reopened.update(&first, &vsix, true).is_err());
    let enabled = reopened.set_enabled(&disabled, true).unwrap();
    assert_ne!(enabled.generation, first.generation);
    assert!(store.uninstall(&first).is_err());
    reopened.uninstall(&enabled).unwrap();
    assert!(store.list().unwrap().is_empty());
    assert!(!first.directory.exists());
    assert!(vsix.is_file());
    assert!(store.uninstall(&enabled).is_err());
}

#[test]
fn update_checks_the_selected_install_and_compares_semver_before_publication() {
    let temp = tempdir().unwrap();
    let store = managed(&temp);
    let initial = archive(temp.path(), "theme", "1.9.0", &[]);
    let newer = archive(temp.path(), "theme", "1.10.0", &[]);
    let rc = archive(temp.path(), "theme", "1.10.0-rc.1", &[]);
    let wrong = archive(temp.path(), "other", "1.0.0", &[]);
    let first = store.install(&initial, false).unwrap();
    let first = store.set_enabled(&first, false).unwrap();
    assert!(store.update(&first, &wrong, true).is_err());
    let upgraded = store.update(&first, &newer, false).unwrap();
    assert_eq!(upgraded.manifest.version, "1.10.0");
    assert!(!upgraded.enabled && !first.directory.exists());
    assert!(store.update(&first, &newer, true).is_err());
    assert!(
        store
            .install(&initial, false)
            .unwrap_err()
            .contains("--force")
    );
    assert!(
        store
            .update(&upgraded, &rc, false)
            .unwrap_err()
            .contains("--force")
    );
    assert_eq!(store.list().unwrap(), [upgraded.clone()]);
    let replaced = store.install(&newer, false).unwrap();
    assert_ne!(replaced.directory, upgraded.directory);
    assert!(!replaced.enabled);
    assert!(store.uninstall(&upgraded).is_err());
    let downgraded = store.update(&replaced, &rc, true).unwrap();
    assert!(!downgraded.enabled);
    assert_eq!(downgraded.manifest.version, "1.10.0-rc.1");
    assert_eq!(
        fs::read_dir(store.root().join("packages")).unwrap().count(),
        1
    );
}

#[test]
fn failed_extraction_and_marker_collision_leave_previous_registry_and_files_intact() {
    let temp = tempdir().unwrap();
    let store = managed(&temp);
    let source = archive(temp.path(), "paint", "1.0.0", &[]);
    let original = store.install(&source, false).unwrap();
    let before = fs::read(store.root().join(REGISTRY)).unwrap();
    let broken = temp.path().join("broken.vsix");
    fs::write(&broken, "not a zip").unwrap();
    let collision = archive(
        temp.path(),
        "paint",
        "2.0.0",
        &[("extension/.devet-managed.json", "forged")],
    );
    for path in [broken, collision] {
        assert!(store.update(&original, &path, true).is_err());
        assert_eq!(fs::read(store.root().join(REGISTRY)).unwrap(), before);
        assert_eq!(store.list().unwrap(), [original.clone()]);
        assert_eq!(
            fs::read_dir(store.root().join("packages")).unwrap().count(),
            1
        );
    }
}

#[cfg(windows)]
#[test]
fn blocked_registry_replacement_rolls_back_the_new_package() {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempdir().unwrap();
    let store = managed(&temp);
    let original = store
        .install(&archive(temp.path(), "theme", "1.0.0", &[]), false)
        .unwrap();
    let update = archive(temp.path(), "theme", "2.0.0", &[]);
    let registry = store.root().join(REGISTRY);
    let before = fs::read(&registry).unwrap();
    // Permit competing readers and writers but deny deletion/rename.
    let guard = OpenOptions::new()
        .read(true)
        .share_mode(1 | 2)
        .open(&registry)
        .unwrap();
    assert!(store.update(&original, &update, false).is_err());
    assert!(store.uninstall(&original).is_err());
    assert!(store.set_enabled(&original, false).is_err());
    assert_eq!(fs::read(&registry).unwrap(), before);
    assert_eq!(
        fs::read_dir(store.root().join("packages")).unwrap().count(),
        1
    );
    assert_eq!(store.list().unwrap(), [original.clone()]);
    drop(guard);
    assert_eq!(
        store
            .update(&original, &update, false)
            .unwrap()
            .manifest
            .version,
        "2.0.0"
    );
}

#[test]
fn broken_packages_are_isolated_and_retirement_never_sweeps_unknown_directories() {
    let temp = tempdir().unwrap();
    let store = managed(&temp);
    let broken_path = archive(temp.path(), "broken", "1.0.0", &[]);
    let broken = store.install(&broken_path, false).unwrap();
    let good = store
        .install(&archive(temp.path(), "good", "1.0.0", &[]), false)
        .unwrap();
    let unrelated = store
        .root()
        .join("packages")
        .join(Uuid::new_v4().to_string());
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("notes.txt"), "keep").unwrap();
    fs::write(broken.directory.join(MARKER), "{}").unwrap();
    assert_eq!(store.list().unwrap(), [good.clone()]);
    assert!(store.uninstall(&broken).is_err());
    let restored = store.install(&broken_path, false).unwrap();
    assert!(broken.directory.join("package.json").is_file());
    assert_ne!(broken.directory, restored.directory);
    store.uninstall(&good).unwrap();
    store.uninstall(&restored).unwrap();
    assert_eq!(
        fs::read_to_string(unrelated.join("notes.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn corrupt_registry_and_forged_selection_cannot_redirect_uninstall() {
    let temp = tempdir().unwrap();
    let store = managed(&temp);
    let vsix = archive(temp.path(), "test", "1.0.0", &[]);
    let real = store.install(&vsix, false).unwrap();
    let mut forged = real.clone();
    forged.directory = temp.path().to_owned();
    assert!(store.uninstall(&forged).is_err());
    let path = store.root().join(REGISTRY);
    let registry = fs::read(&path).unwrap();
    let mut invalid: Value = serde_json::from_slice(&registry).unwrap();
    invalid["entries"][0]["package"] = json!("../../outside");
    for bytes in [
        b"{".to_vec(),
        serde_json::to_vec(&invalid).unwrap(),
        vec![b' '; MAX_BYTES + 1],
    ] {
        fs::write(&path, &bytes).unwrap();
        assert!(store.list().is_err());
        assert!(store.install(&vsix, true).is_err());
        assert!(store.uninstall(&real).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(real.directory.join(MARKER).is_file());
    }
}

#[test]
fn concurrent_writers_merge_distinct_installs_and_only_one_can_replace_a_generation() {
    use std::sync::{Arc, Barrier};
    let temp = tempdir().unwrap();
    let store = managed(&temp);
    let simultaneous = |tasks: Vec<(PathBuf, Option<Installed>)>| {
        let gate = Arc::new(Barrier::new(tasks.len()));
        let handles: Vec<_> = tasks
            .into_iter()
            .map(|(path, expected)| {
                let gate = gate.clone();
                let store = store.clone();
                std::thread::spawn(move || {
                    gate.wait();
                    match expected {
                        None => store.install(&path, false),
                        Some(old) => store.update(&old, &path, true),
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    };
    let installs = simultaneous(vec![
        (archive(temp.path(), "one", "1.0.0", &[]), None),
        (archive(temp.path(), "two", "1.0.0", &[]), None),
    ]);
    let mut original = installs.into_iter().map(Result::unwrap).collect::<Vec<_>>();
    assert_eq!(store.list().unwrap(), original);
    let selected = original.remove(0);
    let updates = simultaneous(vec![
        (
            archive(temp.path(), "one", "2.0.0", &[]),
            Some(selected.clone()),
        ),
        (archive(temp.path(), "one", "3.0.0", &[]), Some(selected)),
    ]);
    assert_eq!(updates.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(store.list().unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
fn links_cannot_replace_the_store_registry_or_package() {
    use std::os::unix::fs::symlink;
    let temp = tempdir().unwrap();
    let store = managed(&temp);
    let vsix = archive(temp.path(), "test", "1.0.0", &[]);
    let link = temp.path().join("link");
    symlink(temp.path(), &link).unwrap();
    assert!(
        Store::new(link.join("nested"))
            .install(&vsix, true)
            .is_err()
    );
    assert!(!temp.path().join("nested").exists());

    let item = store.install(&vsix, false).unwrap();
    let backup = temp.path().join("outside");
    fs::rename(&item.directory, &backup).unwrap();
    symlink(&backup, &item.directory).unwrap();
    assert!(store.list().unwrap().is_empty());
    assert!(store.uninstall(&item).is_err());
    let replacement = store.install(&vsix, false).unwrap();
    assert!(backup.join("package.json").is_file());
    let index = store.root().join(REGISTRY);
    let external = temp.path().join("registry-backup");
    fs::rename(&index, &external).unwrap();
    symlink(&external, &index).unwrap();
    assert!(store.list().is_err());
    assert!(store.uninstall(&replacement).is_err());
    assert!(replacement.directory.exists());
    assert!(external.is_file());
}
