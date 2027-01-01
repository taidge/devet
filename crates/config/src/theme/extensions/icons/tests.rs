use super::*;
use serde_json::json;
use std::fs;
use tempfile::tempdir;

fn fixture(base: &Path, name: &str, document: &str) -> IconEntry {
    let root = dunce::canonicalize(base).unwrap().join(name);
    fs::create_dir_all(root.join("themes")).unwrap();
    let path = root.join("themes/icons.json");
    fs::write(&path, document).unwrap();
    IconEntry {
        id: name.into(),
        extension: format!("test.{name}"),
        label: name.into(),
        description: String::new(),
        root,
        path,
    }
}

fn themed(base: &Path, mut value: Value) -> IconEntry {
    value["fonts"] = json!([{"id":"fixture", "src":[{"path":"../font.ttf"}]}]);
    for ch in "abcdefgxyz".chars() {
        value["iconDefinitions"][ch.to_string()] = json!({"fontCharacter":ch});
    }
    let entry = fixture(base, "pack", &value.to_string());
    fs::write(entry.root.join("font.ttf"), "font bytes").unwrap();
    entry
}

#[test]
fn scoped_names_compound_extensions_dot_files_and_languages_share_css_precedence() {
    let temp = tempdir().unwrap();
    let entry = themed(
        temp.path(),
        json!({
            "file":"a", "fileNames":{"Foo.D.TS":"b", "SRC/Foo.d.ts":"c", "README":"missing"},
            "fileExtensions":{"ts":"d", "d.ts":"e", "TEST/ts":"f", "ignore":"g"},
            "languageIds":{"json":"x", "typescript":"g"},
            "light":{"file":"b", "fileExtensions":{"ts":"x"}},
            "highContrast":{"file":"y", "fileExtensions":{"d.ts":"z"}}
        }),
    );
    let theme = entry.compile().unwrap();
    let lookup = |path: &str, language: &str, preset| {
        theme
            .file(Path::new(path), language, preset)
            .unwrap()
            .character
            .unwrap()
    };
    use Preset::*;
    assert_eq!(lookup("foo.d.ts", "typescript", Dark), 'b');
    assert_eq!(lookup("root/src/foo.d.ts", "", Light), 'c');
    assert_eq!(lookup("root/src/nested/foo.d.ts", "", Dark), 'b');
    assert_eq!(lookup("root/test/file.ts", "", Dark), 'f');
    assert_eq!(lookup("file.D.TS", "typescript", Dark), 'e');
    // .d.ts and light .ts tie, so the later section wins.
    assert_eq!(lookup("file.d.ts", "typescript", Light), 'x');
    assert_eq!(lookup("file.d.ts", "", ContrastLight), 'z');
    assert_eq!(lookup("file.d.ts", "", Contrast), 'z');
    assert_eq!(lookup("file.ts", "", ContrastLight), 'd');
    assert_eq!(lookup(".IGNORE", "typescript", Dark), 'g');
    assert_eq!(lookup("readme", "", Dark), 'a');
    assert_eq!(lookup("settings", "jsonc", Dark), 'x');
    assert_eq!(lookup("other", "jsonc", Contrast), 'y');
    assert_eq!(lookup("other", "JSON", Dark), 'a');
    #[cfg(windows)]
    assert_eq!(lookup(r"C:\a\src\foo.d.ts", "", Dark), 'c');
    #[cfg(unix)]
    assert_eq!(lookup(r"/a/src\foo.d.ts", "", Dark), 'e');
}

#[test]
fn expanded_folders_and_workspace_roots_have_distinct_rules() {
    let temp = tempdir().unwrap();
    let entry = themed(
        temp.path(),
        json!({
            "hidesExplorerArrows":true,
            "folder":"a", "folderExpanded":"b",
            "folderNames":{"src":"c", "lib/src":"d"},
            "folderNamesExpanded":{"LIB/src":"e"},
            "rootFolderNames":{"src":"f", "lib/src":"g"},
            "rootFolderNamesExpanded":{"src":"x"},
            "light":{"rootFolderExpanded":"y"},
            "highContrast":{"folderExpanded":"z"}
        }),
    );
    let theme = entry.compile().unwrap();
    let lookup = |path: &str, root, expanded, preset| {
        theme
            .folder(Path::new(path), root, expanded, preset)
            .unwrap()
            .character
            .unwrap()
    };
    use Preset::*;
    assert!(theme.hides_explorer_arrows);
    assert_eq!(lookup("src", false, false, Dark), 'c');
    assert_eq!(lookup("lib/src", false, false, Dark), 'd');
    assert_eq!(lookup("lib/src", false, true, Dark), 'e');
    assert_eq!(lookup("lib/src", true, false, Dark), 'f');
    assert_eq!(lookup("lib/src", true, true, Dark), 'x');
    assert_eq!(lookup("other/src", false, true, Dark), 'b');
    assert_eq!(lookup("other", true, false, Dark), 'a');
    assert_eq!(lookup("other", true, true, Light), 'y');
    assert_eq!(lookup("other", true, true, ContrastLight), 'z');
}

#[test]
fn large_maps_use_one_shared_resource_and_reuse_definition_references() {
    let temp = tempdir().unwrap();
    let mut document = json!({"iconDefinitions":{}, "fileNames":{}});
    for i in 0..2048 {
        document["iconDefinitions"][format!("i{i}")] = json!({"iconPath":"same.svg"});
    }
    for i in 0..20_000 {
        document["fileNames"][format!("file{i}")] = json!(format!("i{}", i % 2048));
    }
    let entry = fixture(temp.path(), "large", &document.to_string());
    fs::write(entry.root.join("themes/same.svg"), "<svg/>").unwrap();
    let theme = entry.compile().unwrap();
    assert_eq!(theme.files.len(), 2);
    let file = |name: &str| theme.file(Path::new(name), "", Preset::Dark).unwrap();
    assert!(std::ptr::eq(file("file1"), file("FILE2049")));
    assert!(Arc::ptr_eq(
        file("file1").image.as_ref().unwrap(),
        file("file19999").image.as_ref().unwrap()
    ));
}

#[test]
fn jsonc_multiple_fonts_images_and_masks_reuse_each_file_and_observe_replacements() {
    let temp = tempdir().unwrap();
    let entry = fixture(
        temp.path(),
        "mixed",
        r##"{
        // Two different font files and one shared image.
        "fonts":[
            {"id":"a", "size":"135%", "src":[{"path":"../a.woff"}]},
            {"id":"b", "src":[{"path":"../b.ttf"}]}
        ],
        "iconDefinitions":{
            "one":{"fontCharacter":"\\E023", "fontColor":"#abcd"},
            "two":{"fontId":"b","fontCharacter":"📖","fontSize":"121.5%"},
            "three":{"fontCharacter":"λ"},
            "picture":{"iconPath":"../logo.png", "iconMaskPath":"mask.svg"},
            "reuse":{"iconPath":".././logo.png"},
        },
        "fileNames":{"a":"one","b":"two","c":"three","d":"picture","e":"reuse"},
    }"##,
    );
    for (name, data) in [
        ("a.woff", "A"),
        ("b.ttf", "B"),
        ("logo.png", "img"),
        ("themes/mask.svg", "mask"),
    ] {
        fs::write(entry.root.join(name), data).unwrap();
    }
    let theme = entry.compile().unwrap();
    let file = |name: &str| theme.file(Path::new(name), "", Preset::Dark).unwrap();
    assert_eq!(theme.files.len(), 5);
    assert_eq!(file("a").font_size, 135);
    assert_eq!(file("a").color, Some([170, 187, 204, 221]));
    assert_eq!(file("a").character, Some('\u{e023}'));
    assert_eq!(file("b").character, Some('📖'));
    assert_eq!(file("b").font_size, 122);
    assert_eq!(file("b").font.as_deref(), Some(b"B".as_slice()));
    assert!(Arc::ptr_eq(
        file("a").font.as_ref().unwrap(),
        file("c").font.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        file("d").image.as_ref().unwrap(),
        file("e").image.as_ref().unwrap()
    ));
    assert_eq!(file("d").mask.as_deref(), Some(b"mask".as_slice()));
    assert!(theme == entry.compile().unwrap());
    fs::write(entry.root.join("themes/mask.svg"), "other").unwrap();
    assert!(theme != entry.compile().unwrap());
    assert_eq!(file("d").mask.as_deref(), Some(b"mask".as_slice()));
}

#[test]
fn catalog_localizes_selects_versions_and_keeps_language_resources_in_their_own_package() {
    let temp = tempdir().unwrap();
    let icons = themed(
        temp.path(),
        json!({
            "file":"a", "fileExtensions":{"rs":"x"}, "languageIds":{"json":"b"},
            "usesCurrentColor":true, "highContrast":{"file":"c"}
        }),
    );
    fs::write(
        icons.root.join("package.json"),
        json!({
            "publisher":"dev","name":"theme","version":"2.0.0",
            "contributes":{"iconThemes":[
                {"id":"vs-seti","label":"%name%","description":"%desc%","path":"themes/icons.json"},
                {"id":"devet-default","path":"themes/icons.json"},
                {"id":"bad","path":"../outside.json"},
                {"id":"second","path":"themes/icons.json"},
                {"path":"themes/icons.json"}
            ]}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        icons.root.join("package.nls.json"),
        r#"{"name":"图标","desc":{"message":"Local icons"}}"#,
    )
    .unwrap();
    let old = fixture(temp.path(), "old", "{}");
    fs::write(
        old.root.join("package.json"),
        r#"{
        "publisher":"dev","name":"theme","version":"1.0.0",
        "contributes":{"iconThemes":[{"id":"old","path":"themes/icons.json"}]}
    }"#,
    )
    .unwrap();
    let lang = temp.path().join("lang");
    fs::create_dir(&lang).unwrap();
    let image = json!({"light":"light.svg","dark":"dark.svg"});
    fs::write(
        lang.join("package.json"),
        json!({
            "publisher":"dev","name":"lang","version":"1.0.0",
            "contributes":{"languages":[
                {"id":"rust", "icon":image}, {"id":"jsonc", "icon":image},
                {"id":"bad","icon":{"dark":"dark.svg","light":"../escape.svg"}}
            ]}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(lang.join("light.svg"), "light").unwrap();
    fs::write(lang.join("dark.svg"), "dark").unwrap();
    let roots = [temp.path().to_owned()];
    let catalog = Catalog::scan(&roots);
    assert_eq!(catalog.icons.len(), 2);
    assert_eq!(catalog.icons[0].label, "图标");
    assert_eq!(catalog.icons[0].description, "Local icons");
    assert_eq!(catalog.icons[1].label, "second");
    assert_eq!(catalog.language_icons.len(), 2);
    let theme = catalog.icons[0].compile_with_languages(&catalog).unwrap();
    let icon = |lang: &str, preset| theme.file(Path::new("unknown"), lang, preset).unwrap();
    assert_eq!(icon("jsonc", Preset::Dark).character, Some('b'));
    assert_eq!(
        icon("rust", Preset::Light).image.as_deref(),
        Some(b"light".as_slice())
    );
    assert_eq!(
        icon("rust", Preset::ContrastLight).image.as_deref(),
        Some(b"dark".as_slice())
    );
    assert!(icon("rust", Preset::Dark).use_current_color);
    assert_eq!(
        theme
            .file(Path::new("lib.rs"), "rust", Preset::Dark)
            .unwrap()
            .character,
        Some('x')
    );
    assert!(
        Catalog::scan_with_managed(&roots, [("dev.theme", None)])
            .icons
            .is_empty()
    );
    let mut bad = catalog.clone();
    bad.language_icons[0].dark = icons.root.join("font.ttf");
    let isolated = icons.compile_with_languages(&bad).unwrap();
    assert_eq!(
        isolated
            .file(Path::new("unknown"), "rust", Preset::Dark)
            .unwrap()
            .character,
        Some('a')
    );
    fs::write(&icons.path, r#"{"showLanguageModeIcons":true}"#).unwrap();
    let only = icons.compile_with_languages(&catalog).unwrap();
    assert!(only.file(Path::new("file"), "rust", Preset::Dark).is_some());
    fs::write(
        &icons.path,
        r#"{"showLanguageModeIcons":false,"iconDefinitions":{},"languageIds":{"a":"unknown"}}"#,
    )
    .unwrap();
    let disabled = icons.compile_with_languages(&catalog).unwrap();
    assert!(
        disabled
            .file(Path::new("file"), "rust", Preset::Dark)
            .is_none()
    );
}

#[test]
fn documents_and_all_asset_types_are_bounded_and_never_leave_the_extension() {
    let temp = tempdir().unwrap();
    let entry = fixture(temp.path(), "bounds", "{}");
    fs::write(temp.path().join("outside.svg"), "outside").unwrap();
    for raw in [
        json!({"iconDefinitions":{"a":{"iconPath":"../../outside.svg"}}}),
        json!({"iconDefinitions":{"a":{"iconMaskPath":"https://example.invalid/icon.svg"}}}),
        json!({"iconDefinitions":{"a":{"iconPath":"file:///outside.svg"}}}),
        json!({"iconDefinitions":{"a":{"fontCharacter":"\\d800"}}}),
        json!({"fonts":[{"src":[{"path":"../font.ttf"},{"path":"../../outside.svg"}]}],"iconDefinitions":{}}),
        json!({"iconDefinitions":{"a":{"iconPath":"../huge.png"}}}),
    ] {
        fs::write(entry.root.join("font.ttf"), "font").unwrap();
        File::create(entry.root.join("huge.png"))
            .unwrap()
            .set_len(MAX_ASSET as u64 + 1)
            .unwrap();
        fs::write(&entry.path, raw.to_string()).unwrap();
        assert!(entry.compile().is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(temp.path(), entry.root.join("escape")).unwrap();
        fs::write(
            &entry.path,
            r#"{"iconDefinitions":{"a":{"iconPath":"../escape/outside.svg"}}}"#,
        )
        .unwrap();
        assert!(entry.compile().is_err());
    }
    let mut loader = Loader {
        bytes: MAX_BYTES - 2,
        ..Loader::default()
    };
    assert!(loader.read(entry.root.join("font.ttf")).is_err());
}
