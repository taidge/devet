use super::*;
use serde_json::{Value, json};
use std::fs;
use tempfile::tempdir;

fn package(dir: &Path, name: &str, contributes: Value) -> PathBuf {
    let root = dir.join(name);
    fs::create_dir_all(root.join("themes")).unwrap();
    fs::write(
        root.join("package.json"),
        json!({
            "name":name, "publisher":"studio", "version":"1.0.0", "contributes":contributes
        })
        .to_string(),
    )
    .unwrap();
    dunce::canonicalize(root).unwrap()
}

fn scan(dir: &Path) -> Catalog {
    Catalog::scan(&[dir.to_path_buf()])
}

#[test]
fn product_catalog_is_independent_localized_and_honors_disabling() {
    let temp = tempdir().unwrap();
    let root = package(
        temp.path(),
        "pack",
        json!({
            "iconThemes":[{"id":"one","path":"files.json"}],
            "productIconThemes":[
                {"id":"one","label":"%label%","description":"%description%","path":"./themes/test.json"},
                {"id":"two","path":"./themes/demo.json"},
                {"path":"no-id.json"},
                {"id":"DEFAULT","path":"reserved.json"},
                {"id":"one","path":"second.json"},
                {"id":"escape","path":"../outside.json"}
            ],
            "icons":{"studio-alias":{"description":"text","default":"search"}}
        }),
    );
    fs::write(
        root.join("package.nls.json"),
        r#"{
        "label":"产品图标", "description":{"message":"A palette of symbols"},
    }"#,
    )
    .unwrap();
    let catalog = scan(temp.path());
    assert_eq!(catalog.icons.len(), 1);
    assert_eq!(catalog.products.len(), 2);
    assert_eq!(catalog.products[0].label, "产品图标");
    assert_eq!(catalog.products[0].description, "A palette of symbols");
    assert_eq!(catalog.products[0].path, root.join("themes/test.json"));
    assert_eq!(catalog.products[1].label, "demo.json");
    assert_eq!(catalog.contributions[0].root, root);
    assert!(ProductTheme::load(&catalog, "missing").is_err());
    let masked = Catalog::scan_with_managed(&[temp.path().to_owned()], [("studio.pack", None)]);
    assert!(masked.products.is_empty() && masked.contributions.is_empty());
}

#[test]
fn ordered_font_sources_jsonc_glyphs_and_shared_data_survive_hot_reload() {
    let temp = tempdir().unwrap();
    let root = package(
        temp.path(),
        "pack",
        json!({
            "productIconThemes":[{"id":"theme","path":"themes/icon.json"}],
            "icons":{"studio-image":{"description":"Uploaded","default":{"fontPath":"shared.ttf","fontCharacter":"V"}}}
        }),
    );
    fs::write(
        root.join("themes/icon.json"),
        r#"{
        // Missing and unsupported sources come before the real ones.
        "fonts":[
            {"id":"first_1","src":[
                {"path":"no.woff","format":"woff"}, {"path":"../ignore.bin","format":"invalid"},
                {"path":"../a.woff2","format":"woff2"}, {"path":"../shared.ttf","format":"truetype"}
            ]},
            {"id":"second-2","src":[{"path":"../shared.ttf","format":"truetype"}]}
        ],
        "iconDefinitions":{
            "files":{"fontCharacter":"\\EB05"},
            "search":{"fontId":"second-2","fontCharacter":"λ"},
            "studio-image":{"fontCharacter":"S"},
            "bad-character":{"fontCharacter":"\\D800"},
            "bad-reference":{"fontId":"unknown","fontCharacter":"a"},
        },
    }"#,
    )
    .unwrap();
    fs::write(root.join("ignore.bin"), "unsupported").unwrap();
    fs::write(root.join("a.woff2"), "primary").unwrap();
    fs::write(root.join("shared.ttf"), "secondary").unwrap();
    let catalog = scan(temp.path());
    let theme = ProductTheme::load(&catalog, "theme").unwrap();
    assert_eq!(theme.definitions.len(), 3);
    assert_eq!(
        theme.definitions["files"],
        Glyph {
            font: 0,
            character: '\u{eb05}'
        }
    );
    assert_eq!(
        theme.definitions["search"],
        Glyph {
            font: 1,
            character: 'λ'
        }
    );
    assert_eq!(theme.definitions["studio-image"].character, 'S');
    assert_eq!(theme.contributed["studio-image"].character, 'V');
    assert_eq!(theme.fonts[0].len(), 2);
    assert_eq!(theme.fonts[0][0].as_ref(), b"primary");
    assert_eq!(theme.fonts[0][1].as_ref(), b"secondary");
    assert!(Arc::ptr_eq(&theme.fonts[0][1], &theme.fonts[1][0]));
    assert!(Arc::ptr_eq(
        &theme.fonts[0][1],
        &theme.fonts[theme.contributed["studio-image"].font][0]
    ));
    assert_eq!(theme.files.len(), 3);
    assert_eq!(theme, ProductTheme::load(&catalog, "theme").unwrap());
    fs::write(root.join("shared.ttf"), "replacement").unwrap();
    assert_ne!(theme, ProductTheme::load(&catalog, "theme").unwrap());
    assert_eq!(theme.fonts[0][1].as_ref(), b"secondary");
}

#[test]
fn default_retains_alias_chains_and_first_valid_registration_without_replacing_builtins() {
    let temp = tempdir().unwrap();
    let alias = json!({"description":"Alias","default":"demo-target~spin"});
    let glyph = json!({"description":"Glyph","default":{"fontPath":"./font.woff2","fontCharacter":"\\EA79"}});
    package(
        temp.path(),
        "alpha",
        json!({"icons":{
            "git-commit":alias,"explorer-view-icon":alias,"repo-create":alias,
            "demo-first":alias,"demo-retry":glyph,
            "demo-chain":{"description":"Chain","default":"demo-first"},
            "demo-no-description":{"default":"search"},
            "demo--bad":alias,"demo-undescribed":{"description":"","default":"x"}
        }}),
    );
    let second = package(
        temp.path(),
        "beta",
        json!({"icons":{
            "demo-first":glyph,"demo-retry":glyph,"demo-target":glyph,
            "demo-cycle":{"description":"Loop","default":"demo-cycle"}
        }}),
    );
    fs::write(second.join("font.woff2"), "font").unwrap();
    let catalog = scan(temp.path());
    let theme = ProductTheme::load(&catalog, DEFAULT).unwrap();
    assert!(registered("git-commit"));
    assert_eq!(builtin_alias("explorer-view-icon"), Some("files"));
    assert!(theme.definitions.is_empty());
    assert_eq!(theme.aliases.len(), 3);
    assert_eq!(theme.aliases["demo-chain"], "demo-first");
    assert_eq!(theme.aliases["demo-first"], "demo-target~spin");
    assert_eq!(theme.aliases["demo-cycle"], "demo-cycle");
    assert_eq!(theme.fonts.len(), 1);
    assert_eq!(theme.contributed.len(), 2);
    assert_eq!(
        theme.contributed["demo-target"],
        theme.contributed["demo-retry"]
    );
    assert_eq!(theme.files, [second.join("font.woff2")]);
    assert!(ProductTheme::validate_package(&catalog).is_err());
}

#[test]
fn invalid_theme_and_escaping_fallback_do_not_break_other_packages() {
    let temp = tempdir().unwrap();
    let root = package(
        temp.path(),
        "theme",
        json!({
            "productIconThemes":[{"id":"bad","path":"themes/test.json"}]
        }),
    );
    fs::write(root.join("ok.ttf"), "valid").unwrap();
    fs::write(temp.path().join("outside.ttf"), "outside").unwrap();
    let catalog = scan(temp.path());
    for raw in [
        "../../outside.ttf",
        "miss/../../../a.ttf",
        "//host/share.ttf",
        "https://example.invalid/test",
        "D:/a.ttf",
    ] {
        let doc = json!({
            "fonts":[{"id":"main","src":[
                {"path":"../ok.ttf","format":"truetype"},
                {"path":raw,"format":"unsupported"}
            ]}],
            "iconDefinitions":{"search":{"fontCharacter":"?"}}
        });
        fs::write(root.join("themes/test.json"), doc.to_string()).unwrap();
        assert!(ProductTheme::load(&catalog, "bad").is_err(), "{raw}");
        assert!(
            ProductTheme::load(&catalog, DEFAULT)
                .unwrap()
                .fonts
                .is_empty()
        );
    }
    fs::write(
        root.join("themes/test.json"),
        r#"{
        "fonts":[{"id":"main","src":[{"path":"missing.ttf"}]}], "iconDefinitions":{}
    }"#,
    )
    .unwrap();
    assert!(ProductTheme::load(&catalog, "bad").is_err());
    fs::File::create(root.join("themes/missing.ttf"))
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    assert!(ProductTheme::load(&catalog, "bad").is_err());
}

#[cfg(unix)]
#[test]
fn link_replacement_invalidates_theme_and_suppresses_only_the_affected_default_font() {
    let temp = tempdir().unwrap();
    let root = package(
        temp.path(),
        "pack",
        json!({
            "productIconThemes":[{"id":"theme","path":"theme.json"}],
            "icons":{
                "demo-primary":{"description":"Icon","default":{"fontPath":"font.ttf","fontCharacter":"A"}},
                "demo-backup":{"description":"Alias","default":"search"}
            }
        }),
    );
    fs::write(
        root.join("theme.json"),
        r#"{
        "fonts":[{"id":"main","src":[{"path":"font.ttf","format":"truetype"}]}],
        "iconDefinitions":{"search":{"fontCharacter":"A"}}
    }"#,
    )
    .unwrap();
    let path = root.join("font.ttf");
    fs::write(&path, "valid").unwrap();
    let catalog = scan(temp.path());
    assert!(ProductTheme::load(&catalog, "theme").is_ok());
    let other = temp.path().join("outside.ttf");
    fs::rename(&path, &other).unwrap();
    std::os::unix::fs::symlink(other, path).unwrap();
    assert!(ProductTheme::load(&catalog, "theme").is_err());
    let defaults = ProductTheme::load(&catalog, DEFAULT).unwrap();
    assert!(defaults.contributed.is_empty());
    assert_eq!(defaults.aliases["demo-backup"], "search");
}
