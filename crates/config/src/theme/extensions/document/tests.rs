use super::*;
use crate::theme::Preset;
use serde_json::json;

fn entry() -> (tempfile::TempDir, Entry) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("extension");
    fs::create_dir_all(root.join("themes")).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let entry = Entry {
        id: "devet.test".into(),
        label: "Test".into(),
        description: String::new(),
        extension: "devet.fixture".into(),
        preset: Preset::Dark,
        path: root.join("themes/test.jsonc"),
        root,
    };
    (temp, entry)
}

#[test]
fn jsonc_includes_resolve_from_each_importer_and_append_rules_before_overrides() {
    let (_temp, theme) = entry();
    let base = theme.root.join("起点.json");
    let middle = theme.root.join("middle.JSONC");
    fs::write(
        &base,
        r##"{
        "colors": {"a":"#123", "b":"#4567", "c":"#def"},
        "tokenColors": [{"name":"first"}],
        "semanticTokenColors": {"type":"#ffff00","class":"#ff00ff"},
        "semanticHighlighting":true
    }"##,
    )
    .unwrap();
    fs::write(
        &middle,
        r##"{
        "include":"./起点.json", "tokenColors":[{"name":"second"}],
        "colors":{"a":"#abc", "b":null, "c":"invalid"},
    }"##,
    )
    .unwrap();
    fs::write(
        &theme.path,
        concat!(
            "\u{feff}",
            r##"{
        // Include first regardless of property order.
        "tokenColors": [{"name":"third","settings":{"caret":"#123"}},],
        "semanticTokenColors": {"class":{"foreground":"#12345678"}},
        "semanticHighlighting":false,
        "include":"../middle.JSONC",
        "colors":{"a":"#13572468","invalid":"black"},
    }"##
        ),
    )
    .unwrap();
    let doc = theme.load().unwrap();
    assert_eq!(doc.files, [theme.path.clone(), middle, base]);
    assert_eq!(doc.colors["a"], [0x13, 0x57, 0x24, 0x68]);
    assert_eq!(doc.colors["b"], [0x44, 0x55, 0x66, 0x77]);
    assert_eq!(doc.colors["c"], [0xdd, 0xee, 0xff, 255]);
    assert_eq!(doc.colors.len(), 3);
    assert_eq!(
        doc.tokens,
        [
            json!({"name":"first"}),
            json!({"name":"second"}),
            json!({"name":"third","settings":{"caret":"#123"}}),
        ]
    );
    assert_eq!(doc.highlighting, Some(true));
    assert_eq!(doc.semantic.len(), 2);
    assert_eq!(
        doc.semantic[0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["type", "class"]
    );
    assert_eq!(doc.semantic[1]["class"]["foreground"], "#12345678");
    fs::write(&theme.path, r#"{"semanticHighlighting":false}"#).unwrap();
    assert_eq!(theme.load().unwrap().highlighting, Some(false));
}

const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN"
    "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>settings</key><array>
        <dict><key>settings</key><dict>
            <key>background</key><string>#102030</string>
            <key>caret</key><string>#405060</string>
            <key>ansiRed</key><string>#aa0000</string>
            <key>fontStyle</key><string>italic</string>
        </dict></dict>
        <dict><key>scope</key><string>comment</string>
            <key>name</key><string>A &amp; B</string>
            <key>settings</key><dict>
                <key>foreground</key><string>#708090</string>
            </dict>
        </dict>
    </array>
</dict></plist>"#;

#[test]
fn textmate_file_and_token_path_share_legacy_settings_conversion() {
    let (_temp, mut theme) = entry();
    let plist = theme.root.join("Legacy Colors.tmTheme");
    fs::write(&plist, PLIST).unwrap();
    fs::write(
        &theme.path,
        r##"{
        "colors":{"editor.background":"#000","editor.foreground":"#010101"},
        "tokenColors":"../Legacy Colors.tmTheme"
    }"##,
    )
    .unwrap();
    let doc = theme.load().unwrap();
    assert_eq!(doc.files, [theme.path.clone(), plist.clone()]);
    assert_eq!(doc.colors["editor.background"], [16, 32, 48, 255]);
    assert_eq!(doc.colors["editor.foreground"], [1, 1, 1, 255]);
    assert_eq!(doc.colors["editorCursor.foreground"], [64, 80, 96, 255]);
    assert_eq!(doc.colors["terminal.ansiRed"], [170, 0, 0, 255]);
    assert_eq!(
        doc.tokens,
        [
            json!({"settings":{"background":"#102030","fontStyle":"italic"}}),
            json!({"scope":"comment","name":"A & B","settings":{"foreground":"#708090"}}),
        ]
    );
    theme.path = plist;
    let direct = theme.load().unwrap();
    assert_eq!(direct.tokens, doc.tokens);
    assert!(!direct.colors.contains_key("editor.foreground"));
    assert_eq!(direct.highlighting, None);
}

#[test]
fn repeated_textmate_references_preserve_rule_order_but_share_one_file_watch() {
    let (_temp, theme) = entry();
    let path = theme.root.join("base.tmTheme");
    let older = PLIST.replace("-//Apple//", "-//Apple Computer//");
    fs::write(&path, older).unwrap();
    fs::write(
        &theme.path,
        r##"{
        "include": "../base.tmTheme",
        "colors": {"editor.background":"#fff"},
        "tokenColors": "../base.tmTheme"
    }"##,
    )
    .unwrap();
    let doc = theme.load().unwrap();
    assert_eq!(doc.files, [theme.path, path]);
    assert_eq!(doc.colors["editor.background"], [16, 32, 48, 255]);
    assert_eq!(doc.tokens.len(), 4);
    assert_eq!(doc.tokens[..2], doc.tokens[2..]);
}

#[test]
fn json_settings_do_not_convert_scoped_colors_or_process_extra_theme_sections() {
    let (_temp, theme) = entry();
    let scoped = json!({"scope":["a","b"],"settings":{"caret":"#aaa"}});
    fs::write(
        &theme.path,
        json!({
            "colors":{"unused":"#fff"},
            "semanticHighlighting":true,
            "settings":[{"settings":{
                "guide":"#001","activeGuide":"#002","findMatchHighlight":"#003",
                "ansiBrightWhite":"#004","ansiShadow":"#005","foreground":"#006"
            }}, scoped, {}]
        })
        .to_string(),
    )
    .unwrap();
    let doc = theme.load().unwrap();
    for (key, shade) in [
        ("editorIndentGuide.background1", 1),
        ("editorIndentGuide.activeBackground1", 2),
        ("editor.findMatchHighlightBackground", 3),
        ("peekViewResult.matchHighlightBackground", 3),
        ("terminal.ansiBrightWhite", 4),
        ("editor.foreground", 6),
    ] {
        assert_eq!(doc.colors[key], [0, 0, shade * 17, 255]);
    }
    assert_eq!(doc.colors.len(), 6);
    assert_eq!(
        doc.tokens,
        [
            json!({"settings":{"foreground":"#006"}}),
            scoped,
            json!({"settings":{}})
        ]
    );
    assert_eq!(doc.highlighting, None);
}

#[test]
fn malformed_inputs_cycles_and_limits_cannot_produce_partial_documents() {
    let (_temp, theme) = entry();
    let base = theme.root.join("loop.json");
    fs::write(&base, r#"{"include":"themes/test.jsonc"}"#).unwrap();
    fs::write(&theme.path, r#"{"include":"../loop.json"}"#).unwrap();
    assert!(theme.load().unwrap_err().contains("Circular"));
    for bad in [
        "{",
        "[]",
        r#"{"include":true}"#,
        r#"{"tokenColors":{}}"#,
        r#"{"tokenColors":"missing.tmTheme"}"#,
        r#"{"settings":"bad"}"#,
    ] {
        fs::write(&theme.path, bad).unwrap();
        assert!(theme.load().is_err());
    }
    fs::write(&theme.path, r#"{"include":"../0.json"}"#).unwrap();
    for n in 0..MAX_DEPTH {
        let next = json!({"include":format!("{}.json", n + 1)});
        fs::write(theme.root.join(format!("{n}.json")), next.to_string()).unwrap();
    }
    assert!(theme.load().unwrap_err().contains("Too many"));
    fs::File::create(&theme.path)
        .unwrap()
        .set_len(MAX_BYTES + 1)
        .unwrap();
    assert!(theme.load().unwrap_err().contains("size limit"));
    let mut loader = Loader {
        bytes: TOTAL_BYTES - 1,
        ..Loader::default()
    };
    fs::write(&theme.path, "{}").unwrap();
    assert!(loader.read(&theme.path, false).is_err());
    loader.charge(MAX_RULES).unwrap();
    assert!(loader.charge(1).is_err());
}

#[test]
fn plist_rejects_entities_custom_dtd_invalid_dictionaries_and_unbounded_nesting() {
    let body = "<plist><dict><key>settings</key><array/></dict></plist>";
    for decl in [
        r#"<!DOCTYPE plist SYSTEM "file:///forbidden">"#,
        r#"<!DOCTYPE plist [<!ENTITY raw SYSTEM "file:///forbidden">]>"#,
        r#"<!DOCTYPE plist [<!ENTITY a "replacement">]>"#,
    ] {
        assert!(plist::settings(&format!("{decl}{body}")).is_err());
    }
    assert!(plist::settings("<plist><dict/></plist>").is_err());
    assert!(plist::settings("<plist><dict><key>settings</key></dict></plist>").is_err());
    let nested = format!("{}{}", "<array>".repeat(40), "</array>".repeat(40));
    assert!(plist::settings(&body.replace("<array/>", &nested)).is_err());
}

#[test]
fn imports_reject_escapes_uris_and_absolute_paths_even_for_local_files() {
    let (temp, mut theme) = entry();
    let outside = temp.path().join("outside.json");
    fs::write(&outside, "{}").unwrap();
    let inside = theme.root.join("inside.json");
    fs::write(&inside, "{}").unwrap();
    for file in [
        "../../outside.json",
        r"..\..\outside.json",
        "https://example.invalid/theme",
        r"\\server\resource",
        "C:relative",
        "file:///theme",
        inside.to_str().unwrap(),
        "../../extension/inside.json",
    ] {
        fs::write(&theme.path, json!({"include":file}).to_string()).unwrap();
        assert!(theme.load().is_err());
    }
    theme.path = outside;
    assert!(theme.load().is_err());
}

#[cfg(unix)]
#[test]
fn replaced_file_and_linked_ancestor_are_rechecked_even_after_success() {
    use std::os::unix::fs::symlink;
    let (temp, theme) = entry();
    let outside = temp.path().join("outside.json");
    fs::write(&outside, "{}").unwrap();
    fs::write(&theme.path, "{}").unwrap();
    assert!(theme.load().is_ok());
    fs::remove_file(&theme.path).unwrap();
    symlink(&outside, &theme.path).unwrap();
    assert!(theme.load().is_err());
    fs::remove_file(&theme.path).unwrap();
    symlink(temp.path(), theme.root.join("link")).unwrap();
    fs::write(&theme.path, r#"{"include":"../link/outside.json"}"#).unwrap();
    assert!(theme.load().is_err());
}
