use super::*;
use serde_json::json;
use std::io::Write;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

type Writer = ZipWriter<Cursor<Vec<u8>>>;
const MINIMAL: &str = r#"{"publisher":"Alice","name":"test_pack","version":"1.2.0"}"#;

fn fixture(write: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    write(&mut archive);
    archive.finish().unwrap().into_inner()
}

fn file(zip: &mut Writer, name: &str, body: &str) {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file(name, options).unwrap();
    zip.write_all(body.as_bytes()).unwrap();
}

#[test]
fn product_theme_install_checks_all_sources_before_switching_the_active_version() {
    use devet_config::theme::extensions::product::ProductTheme;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("symbols.vsix");
    let store = crate::Store::new(dunce::canonicalize(tmp.path()).unwrap().join("store"));
    let build = |fallback: &str, own: &str| {
        fixture(|zip| {
            let mut package = devet_config::jsonc(MINIMAL).unwrap();
            package["contributes"] = json!({
                "productIconThemes":[{"id":"%theme%","path":"./themes/icon.json"}],
                "icons":{"alice-file":{"description":"File","default":{"fontCharacter":"F","fontPath":own}}}
            });
            file(zip, PACKAGE, &package.to_string());
            file(zip, NLS, r#"{"theme":"alice-symbols"}"#);
            file(
                zip,
                "extension/themes/icon.json",
                &json!({
                    "fonts":[{"id":"fixture","src":[
                        {"path":"../local.ttf","format":"truetype"},
                        {"path":fallback,"format":"woff2"}
                    ]}],
                    "iconDefinitions":{"files":{"fontCharacter":"\\EB05"}}
                })
                .to_string(),
            );
            file(zip, "extension/local.ttf", "ttf-font");
            file(zip, "extension/other.woff2", "woff2-font");
        })
    };
    fs::write(&path, build("../other.woff2", "./local.ttf")).unwrap();
    assert_eq!(
        inspect(&path).unwrap().product_icon_themes,
        ["alice-symbols"]
    );
    let installed = store.install(&path, false).unwrap();
    let catalog = Catalog::scan(std::slice::from_ref(&installed.directory));
    let product = ProductTheme::load(&catalog, "alice-symbols").unwrap();
    assert_eq!(product.fonts[0].len(), 2);
    assert_eq!(product.contributed["alice-file"].character, 'F');
    for (fallback, own) in [
        ("../../outside.woff2", "./local.ttf"),
        ("https://example.invalid/icon.woff2", "./local.ttf"),
        ("../other.woff2", "../unsafe.ttf"),
        ("../other.woff2", "missing.ttf"),
    ] {
        fs::write(&path, build(fallback, own)).unwrap();
        assert!(store.update(&installed, &path, true).is_err());
        assert_eq!(store.list().unwrap(), [installed.clone()]);
    }
}

#[test]
fn product_theme_metadata_rejects_empty_reserved_duplicate_and_escaping_ids() {
    for items in [
        json!([{"path":"theme.json"}]),
        json!([{"id":"Default","path":"theme.json"}]),
        json!([{"id":"id","path":"../theme.json"}]),
        json!([{"id":"id","path":"a.json"},{"id":"ID","path":"b.json"}]),
    ] {
        let mut package = devet_config::jsonc(MINIMAL).unwrap();
        package["contributes"] = json!({"productIconThemes":items});
        assert!(metadata::parse(&package.to_string(), None).is_err());
    }
}

#[test]
fn managed_icon_themes_are_inspected_and_resources_checked_before_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("icons.vsix");
    let store = crate::Store::new(dunce::canonicalize(tmp.path()).unwrap().join("store"));
    let build = |icon_path: &str| {
        fixture(|zip| {
            let mut package = devet_config::jsonc(MINIMAL).unwrap();
            package["contributes"] = json!({
                "iconThemes":[{"id":"%id%","label":"Icons","path":"./themes/icons.json"}]
            });
            file(zip, PACKAGE, &package.to_string());
            file(zip, NLS, r#"{"id":{"message":"icon.demo"}}"#);
            file(
                zip,
                "extension/themes/icons.json",
                &json!({
                    "iconDefinitions":{"image":{"iconPath":icon_path}},
                    "file":"image"
                })
                .to_string(),
            );
            file(
                zip,
                "extension/assets/a.svg",
                r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#,
            );
        })
    };
    fs::write(&path, build("../assets/a.svg")).unwrap();
    let manifest = inspect(&path).unwrap();
    assert_eq!(manifest.icon_themes, ["icon.demo"]);
    let installed = store.install(&path, false).unwrap();
    assert_eq!(installed.manifest, manifest);
    for invalid in [
        "../missing.svg",
        "../../outside.svg",
        "//host/icon.png",
        "https://example.invalid/icon",
    ] {
        fs::write(&path, build(invalid)).unwrap();
        assert!(store.update(&installed, &path, false).is_err());
        assert_eq!(store.list().unwrap(), [installed.clone()]);
    }
}

#[test]
fn file_icon_contributions_require_distinct_ids_and_safe_local_paths() {
    for bad in [
        json!([{"path":"test.json"}]),
        json!([{"id":"devet-default","path":"test.json"}]),
        json!([{"id":"A","path":"test.json"},{"id":"a","path":"other.json"}]),
        json!([{"id":"safe","path":"../outside.json"}]),
    ] {
        let mut data = devet_config::jsonc(MINIMAL).unwrap();
        data["contributes"] = json!({"iconThemes":bad});
        assert!(metadata::parse(&data.to_string(), None).is_err());
    }
}

#[test]
fn installs_data_only_and_validates_localized_theme_ids_in_declaration_order() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Archive name is not the extension id.vsix");
    let stage = tmp.path().join("stage");
    fs::create_dir(&stage).unwrap();
    let bytes = fixture(|zip| {
        file(zip, "[Content_Types].xml", "<Types/>");
        file(zip, "extension.vsixmanifest", "<PackageManifest/>");
        file(zip, "package/services/metadata/info", "ignored");
        zip.add_directory("extension/", SimpleFileOptions::default())
            .unwrap();
        file(
            zip,
            PACKAGE,
            &json!({
                "publisher":"Example", "name":"My-Pack", "version":"1.0.0-rc.1+local",
                "displayName":"%title%", "description":"%desc%", "main":"./index.js",
                "contributes":{"themes":[
                    {"id":"custom.1","label":"My Theme","path":"./themes/dark.jsonc"},
                    {"label":"%light%","path":"./themes/亮色.json","uiTheme":"vs"}
                ]}
            })
            .to_string(),
        );
        file(
            zip,
            NLS,
            r#"{"title":"Colors","desc":{"message":"Hello\nworld"},"light":"浅色"}"#,
        );
        file(
            zip,
            "extension/index.js",
            "throw new Error('Never execute');",
        );
        file(
            zip,
            "extension/themes/dark.jsonc",
            r##"{"colors":{"editor.foreground":"#abc"},}"##,
        );
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("extension/themes/亮色.json", opts).unwrap();
        zip.write_all(br#"{"include":"./dark.jsonc"}"#).unwrap();
        // A late explicit parent for an earlier implicit directory is legal.
        zip.add_directory("extension/themes/", SimpleFileOptions::default())
            .unwrap();
    });
    fs::write(&path, bytes).unwrap();
    let expected = Manifest {
        id: "example.my-pack".into(),
        version: "1.0.0-rc.1+local".into(),
        display_name: "Colors".into(),
        description: "Hello world".into(),
        themes: vec!["custom.1".into(), "浅色".into()],
        icon_themes: Vec::new(),
        product_icon_themes: Vec::new(),
        has_code: true,
    };
    assert_eq!(inspect(&path).unwrap(), expected);
    assert_eq!(fs::read_dir(&stage).unwrap().count(), 0);
    assert_eq!(extract(&path, &stage).unwrap(), expected);
    assert_eq!(manifest(&stage).unwrap(), expected);
    assert!(stage.join("themes/亮色.json").is_file());
    assert_eq!(
        fs::read_to_string(stage.join("index.js")).unwrap(),
        "throw new Error('Never execute');"
    );
    for name in [
        "extension",
        "[Content_Types].xml",
        "extension.vsixmanifest",
        "package",
    ] {
        assert!(!stage.join(name).exists());
    }
    assert!(extract(&path, &stage).is_err());
}

#[test]
fn invalid_identity_version_nls_and_duplicate_themes_are_rejected() {
    let plain = metadata::parse(MINIMAL, None).unwrap();
    assert!(!plain.has_code);
    assert_eq!(plain.id, "alice.test_pack");
    assert_eq!(plain.display_name, "test_pack");
    assert!(metadata::parse(MINIMAL, Some("[]")).is_err());
    for (field, value) in [
        ("publisher", "../alice"),
        ("publisher", ""),
        ("publisher", "x.y"),
        ("name", "a/b"),
        ("name", "_leading"),
        ("version", "1.0"),
        ("version", "^1.2.3"),
        ("version", "1.2.03"),
    ] {
        let mut data = devet_config::jsonc(MINIMAL).unwrap();
        data[field] = json!(value);
        assert!(
            metadata::parse(&data.to_string(), None).is_err(),
            "{field}: {value}"
        );
    }
    let mut data = devet_config::jsonc(MINIMAL).unwrap();
    data["browser"] = json!("client.js");
    assert!(metadata::parse(&data.to_string(), None).unwrap().has_code);
    for bad in [
        json!([{"path":"../escape.json"}]),
        json!([{"path":"https://example.invalid/light.json"}]),
        json!([{"id":"One","path":"a.json"},{"id":"one","path":"b.json"}]),
        json!([{"id":12,"path":"test.json"}]),
        json!([{"label":"missing"}]),
        json!({"id":"wrong shape"}),
    ] {
        data["contributes"] = json!({"themes":bad});
        assert!(metadata::parse(&data.to_string(), None).is_err());
    }
}

#[test]
fn missing_malformed_or_escaping_theme_resources_fail_before_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("damaged.vsix");
    for theme in [
        None,
        Some("{"),
        Some(r#"{"include":"../outside.json"}"#),
        Some(r#"{"tokenColors":"gone.tmTheme"}"#),
    ] {
        let stage = tempfile::tempdir_in(tmp.path()).unwrap();
        let bytes = fixture(|zip| {
            let mut package = devet_config::jsonc(MINIMAL).unwrap();
            package["contributes"] = json!({"themes":[{"path":"./test.json"}]});
            file(zip, PACKAGE, &package.to_string());
            if let Some(theme) = theme {
                file(zip, "extension/test.json", theme);
            }
        });
        fs::write(&path, bytes).unwrap();
        assert_eq!(inspect(&path).unwrap().themes, ["test.json"]);
        assert!(extract(&path, stage.path()).is_err());
    }
}

#[test]
fn rejects_unsafe_entries_before_creating_files_even_outside_extension() {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir_in(tmp.path()).unwrap();
    let path = tmp.path().join("unsafe.vsix");
    for name in [
        "extension/../escape",
        "../escape",
        "extension/a/../../escape",
        "/extension/a",
        "extension//nested",
        "extension/./file",
        "extension/back\\slash",
        "C:/drive",
        "//server/share",
        "extension/ads:fork",
        "extension/com1.txt",
        "extension/NUL",
        "extension/LPT²",
        "extension/trailing.",
        "extension/trailing ",
        "extension/.obsolete",
        "extension/.devet-managed.json",
        "extension/PACKAGE.JSON",
        "extension/code",
        "extension/Code/file/sub",
        "extension/code/other",
    ] {
        let bytes = fixture(|zip| {
            file(zip, PACKAGE, MINIMAL);
            file(zip, "extension/Code/file", "first");
            file(zip, name, "second");
        });
        fs::write(&path, bytes).unwrap();
        assert!(inspect(&path).is_err(), "{name}");
        assert!(extract(&path, stage.path()).is_err(), "{name}");
        assert_eq!(fs::read_dir(stage.path()).unwrap().count(), 0);
    }
    assert!(!tmp.path().join("escape").exists());
}

#[test]
fn symlinks_special_modes_and_encrypted_entries_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("links.vsix");
    let bytes = fixture(|zip| {
        file(zip, PACKAGE, MINIMAL);
        zip.add_symlink("extension/link", "../outside", SimpleFileOptions::default())
            .unwrap();
    });
    fs::write(&path, bytes).unwrap();
    assert!(inspect(&path).is_err());
    for attr in [0o010644 << 16, 0o060644 << 16, 0x400] {
        let bytes = fixture(|zip| {
            file(zip, PACKAGE, MINIMAL);
            zip.start_file(
                "extension/special",
                SimpleFileOptions::default().external_attributes(attr),
            )
            .unwrap();
        });
        fs::write(&path, bytes).unwrap();
        assert!(inspect(&path).is_err());
    }
    let mut bytes = fixture(|zip| file(zip, PACKAGE, MINIMAL));
    let central = bytes.windows(4).position(|b| b == b"PK\x01\x02").unwrap();
    bytes[6] |= 1;
    bytes[central + 8] |= 1;
    fs::write(&path, bytes).unwrap();
    assert!(inspect(&path).is_err());
}

#[test]
fn rejects_duplicate_headers_inconsistent_names_and_corrupted_payloads() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("duplicate.vsix");
    let bytes = fixture(|zip| {
        file(zip, PACKAGE, MINIMAL);
        file(zip, "extension/aaa", "payload-A");
        file(zip, "extension/bbb", "payload-B");
    });
    let needle = b"extension/bbb";
    let offsets: Vec<_> = bytes
        .windows(needle.len())
        .enumerate()
        .filter_map(|(i, b)| (b == needle).then_some(i))
        .collect();
    assert_eq!(offsets.len(), 2);
    let mut duplicate = bytes.clone();
    for offset in offsets {
        duplicate[offset..offset + needle.len()].copy_from_slice(b"extension/aaa");
        fs::write(&path, &duplicate).unwrap();
        assert!(inspect(&path).is_err());
    }
    let mut corrupted = bytes;
    let offset = corrupted
        .windows(9)
        .position(|b| b == b"payload-A")
        .unwrap();
    corrupted[offset] ^= 1;
    fs::write(&path, corrupted).unwrap();
    let empty = tempfile::tempdir_in(tmp.path()).unwrap();
    assert!(extract(&path, empty.path()).is_err());
}

#[test]
fn bounded_zip64_sizes_never_wrap_and_count_all_entries() {
    let mut budget = Budget::default();
    assert!(budget.add(u64::MAX, 0, MAX_FILE).is_err());
    assert!(budget.add(1, MAX_FILE + 1, MAX_FILE).is_err());
    assert!(budget.add(1, u64::MAX, MAX_FILE).is_err());
    for _ in 0..MAX_TOTAL / MAX_FILE {
        budget.add(MIB, MAX_FILE, MAX_FILE).unwrap();
    }
    assert!(budget.add(1, 1, MAX_FILE).is_err());
    assert!(budget.add(MAX_PACKAGE, 0, MAX_FILE).is_err());
}

#[test]
fn missing_manifest_and_size_limits_are_enforced() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("limits.vsix");
    for bytes in [
        fixture(|zip| file(zip, "package.json", MINIMAL)),
        fixture(|zip| file(zip, PACKAGE, &" ".repeat(MAX_METADATA as usize + 1))),
    ] {
        fs::write(&path, bytes).unwrap();
        assert!(inspect(&path).is_err());
    }
    File::create(&path)
        .unwrap()
        .set_len(MAX_PACKAGE + 1)
        .unwrap();
    assert!(inspect(&path).is_err());
    let mut layout = paths::Layout::default();
    assert!(layout.register(&"d/".repeat(33), true).is_err());
    assert!(layout.register(&"a".repeat(256), false).is_err());
}

#[cfg(unix)]
#[test]
fn staging_and_installed_metadata_do_not_follow_links() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir_in(tmp.path()).unwrap();
    let path = tmp.path().join("valid.vsix");
    fs::write(&path, fixture(|zip| file(zip, PACKAGE, MINIMAL))).unwrap();
    let redirect = tmp.path().join("redirect");
    symlink(stage.path(), &redirect).unwrap();
    assert!(extract(&path, &redirect).is_err());
    assert_eq!(fs::read_dir(stage.path()).unwrap().count(), 0);
    let elsewhere = tmp.path().join("manifest");
    fs::write(&elsewhere, MINIMAL).unwrap();
    symlink(&elsewhere, stage.path().join("package.json")).unwrap();
    assert!(manifest(stage.path()).is_err());
}
