use super::*;
use serde_json::json;
use tempfile::tempdir;

fn install(root: &Path, dir: &str, name: &str, version: &str, label: &str) -> PathBuf {
    let path = root.join(dir);
    fs::create_dir_all(&path).unwrap();
    let package = json!({
        "name": name, "publisher": "Sample", "version": version,
        "contributes": {
            "themes": [{"label":label, "path":"theme.json"}],
            "colors": [{"id":"sample.tint", "defaults":{"light":format!("{name}.tint")}}]
        }
    });
    fs::write(path.join("package.json"), package.to_string()).unwrap();
    dunce::canonicalize(path).unwrap()
}

#[test]
fn monitors_only_unique_available_local_directories_in_priority_order() {
    let temp = tempdir().unwrap();
    let first = install(temp.path(), "z", "z", "1.0.0", "Z");
    let second = install(temp.path(), "a", "a", "1.0.0", "A");
    let paths = [
        PathBuf::from(r"\\host\unknown"),
        first.clone(),
        second.join("package.json"),
        first.join("."),
        temp.path().join("missing"),
        second.clone(),
    ];
    assert_eq!(
        Catalog::available_roots(&paths),
        [first.clone(), second.clone()]
    );
    let mut many = vec![first.clone(); MAX_ROOTS];
    many.push(second);
    assert_eq!(Catalog::available_roots(&many), [first]);
    assert!(
        Catalog::scan(&many)
            .warnings
            .iter()
            .any(|w| w.contains("64 extension roots"))
    );
}

#[test]
fn single_package_jsonc_and_message_objects_work_without_a_theme_read() {
    let temp = tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    fs::write(root.join("package.json"), r##"{
        // No engine or executable required.
        "name": "paint", "main": "./untrusted.js", "contributes": {
            "themes": [
                {"label":"%title%", "description":"%subtitle%", "uiTheme":"vs", "path":"./themes/day.json"},
                {"id":"stable", "uiTheme":"hc-light", "path":"./hc.json"},
                {"uiTheme":"hc-black", "path":"contrast.tmTheme"},
                {"uiTheme":"unknown", "path":"dark.json"},
            ],
            "colors": [
                {"id":"paint.ink", "defaults":{"dark":"#1234", "light":"editor.foreground", "highContrast":"#FEDCBA"}},
                {"id":"paint.paper", "defaults":{"light":"#fff", "highContrastLight":"#000"}}
            ],
        }
    }"##).unwrap();
    fs::write(
        root.join("package.nls.json"),
        r#"{
        "title": "清晨", "subtitle":{"message":"A light palette", "comment":["paint"]},
    }"#,
    )
    .unwrap();
    fs::write(root.join("hc.json"), "{").unwrap();
    let catalog = Catalog::scan(std::slice::from_ref(&root));
    assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
    assert_eq!(catalog.entries.len(), 4);
    let first = &catalog.entries[0];
    assert_eq!(first.extension, "undefined_publisher.paint");
    assert_eq!(first.label, "清晨");
    assert_eq!(first.id, first.label);
    assert_eq!(first.description, "A light palette");
    assert_eq!(first.root, root);
    assert_eq!(first.path, root.join("themes/day.json"));
    assert_eq!(catalog.entries[1].id, "stable");
    assert_eq!(catalog.entries[1].label, "hc.json");
    assert_eq!(
        catalog.entries.iter().map(|e| e.preset).collect::<Vec<_>>(),
        [
            Preset::Light,
            Preset::ContrastLight,
            Preset::Contrast,
            Preset::Dark
        ]
    );
    assert_eq!(
        catalog.defaults["paint.ink"]
            .each_ref()
            .map(|s| s.as_deref()),
        [
            Some("#1234"),
            Some("editor.foreground"),
            Some("#FEDCBA"),
            Some("editor.foreground")
        ]
    );
    assert_eq!(catalog.defaults["paint.paper"][3].as_deref(), Some("#000"));
    for name in ["package.json", "package.nls.json", ".obsolete"] {
        assert!(catalog.files.contains(&root.join(name)));
    }
}

#[test]
fn versions_are_scoped_to_a_root_and_lower_priority_packages_cannot_override() {
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    install(first.path(), "alpha", "Cascade", "1.9.0", "Old");
    let best = install(first.path(), "beta", "cascade", "1.10.0", "Winner");
    install(
        first.path(),
        "gamma",
        "cascade",
        "1.10.0-rc.1",
        "Pre-release",
    );
    install(first.path(), "disabled", "cascade", "2.0.0", "Obsolete");
    install(
        first.path(),
        "sample.cascade-3.0.0-win32-x64",
        "cascade",
        "3.0.0",
        "Removed",
    );
    install(first.path(), "newest", "cascade", "bad", "Invalid");
    fs::write(
        first.path().join(".obsolete"),
        r#"{
        "sample.cascade-2.0.0": true, "sample.cascade-3.0.0-win32-x64": true,
        "sample.cascade-1.10.0": false
    }"#,
    )
    .unwrap();
    install(second.path(), "other", "cascade", "10.0.0", "Shadowed");
    install(second.path(), "dup", "aaa", "1.0.0", "Winner");
    install(second.path(), "unique", "paint", "1.0.0", "Other");
    let roots = [first.path().to_owned(), second.path().to_owned()];
    let catalog = Catalog::scan(&roots);
    assert_eq!(catalog, Catalog::scan(&roots));
    assert_eq!(catalog.entries.len(), 2);
    assert_eq!(catalog.entries[0].root, best);
    assert_eq!(catalog.entries[0].extension, "Sample.cascade");
    assert_eq!(catalog.entries[1].id, "Other");
    assert_eq!(
        catalog.defaults["sample.tint"][1].as_deref(),
        Some("cascade.tint")
    );
    assert!(catalog.warnings.iter().any(|w| w.contains("duplicate")));
    assert!(catalog.warnings.iter().any(|w| w.contains("version")));
}

#[test]
fn duplicate_ids_respect_package_name_then_manifest_order_and_reserve_builtins() {
    let temp = tempdir().unwrap();
    install(temp.path(), "aaa", "zzz", "1.0.0", "Conflict");
    let winner = install(temp.path(), "zzz", "abc", "1.0.0", "Conflict");
    let mut themes = vec![
        json!({"id":"Conflict", "path":"one.json"}),
        json!({"id":"Conflict", "path":"two.json"}),
    ];
    for preset in [
        Preset::Dark,
        Preset::Light,
        Preset::Contrast,
        Preset::ContrastLight,
    ] {
        themes.push(
            json!({"id":preset.name().to_lowercase(), "label":"Duplicate", "path":"two.json"}),
        );
    }
    fs::write(
        winner.join("package.json"),
        json!({
            "publisher":"Sample", "name":"abc", "contributes":{"themes":themes}
        })
        .to_string(),
    )
    .unwrap();
    let catalog = Catalog::scan(&[temp.path().to_owned()]);
    assert_eq!(catalog.entries.len(), 1);
    assert_eq!(catalog.entries[0].path, winner.join("one.json"));
    assert_eq!(catalog.warnings.len(), 6);
}

#[test]
fn never_reads_network_or_escaping_entries_and_recovers_from_bad_metadata() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let valid = install(root, "paint", "paint", "1.0.0", "Good");
    fs::write(valid.join("package.nls.json"), "[]").unwrap();
    let bad = install(root, "broken", "broken", "1.0.0", "Bad");
    let paths = [
        "https://example.invalid/test.json",
        "//host/share/file.json",
        r"\\host\share\a",
        r"D:\theme.json",
        "/tmp/a",
        "../paint/theme.json",
        r"themes\..\..\a",
        "a:b",
        "",
        "a\0b",
    ];
    let themes: Vec<_> = paths.into_iter().map(|path| json!({"path":path})).collect();
    fs::write(
        bad.join("package.json"),
        json!({
            "name":"broken","contributes":{"themes":themes}
        })
        .to_string(),
    )
    .unwrap();
    let huge = install(root, "huge", "huge", "1.0.0", "Huge");
    fs::File::create(huge.join("package.json"))
        .unwrap()
        .set_len(META_BYTES as u64 + 1)
        .unwrap();
    let malformed = install(root, "malformed", "malformed", "1.0.0", "Malformed");
    fs::write(malformed.join("package.json"), "{").unwrap();
    let catalog = Catalog::scan(&[root.to_owned(), PathBuf::from("//host/untrusted")]);
    assert_eq!(catalog.entries.len(), 1);
    assert_eq!(catalog.entries[0].id, "Good");
    assert!(catalog.warnings.iter().any(|s| s.contains("2 MiB")));
    assert!(
        catalog
            .warnings
            .iter()
            .any(|s| s.contains("package.nls.json"))
    );
    assert!(
        catalog
            .warnings
            .iter()
            .filter(|s| s.contains("Invalid theme path"))
            .count()
            >= paths.len()
    );
    assert!(
        catalog
            .files
            .iter()
            .all(|p| p.starts_with(dunce::canonicalize(root).unwrap()))
    );
}

#[cfg(unix)]
#[test]
fn directory_manifest_and_theme_symlinks_are_not_followed() {
    use std::os::unix::fs::symlink;
    let root = tempdir().unwrap();
    let external = tempdir().unwrap();
    let other = install(external.path(), "other", "other", "1.0.0", "Hidden");
    symlink(&other, root.path().join("extension-link")).unwrap();
    let package = root.path().join("package-link");
    fs::create_dir(&package).unwrap();
    symlink(other.join("package.json"), package.join("package.json")).unwrap();
    let local = install(root.path(), "local", "local", "1.0.0", "Escaped");
    symlink(other.join("package.json"), local.join("theme.json")).unwrap();
    symlink(&other, local.join("themes")).unwrap();
    assert!(theme_path(&local, "themes/dark.json").is_err());
    let result = Catalog::scan(&[root.path().to_owned()]);
    assert!(result.entries.is_empty());
    assert_eq!(result.warnings.len(), 3);
}
