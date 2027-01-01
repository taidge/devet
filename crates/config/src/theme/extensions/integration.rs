use super::*;
use crate::theme::Ink;
use serde_json::json;
use std::fs;

#[test]
fn file_rules_and_workspace_overrides_resolve_independently_per_window() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("package.json"),
        r##"{
        "name":"ink","publisher":"demo","contributes":{
            "themes":[{"id":"paper","label":"Display Paper","uiTheme":"vs","path":"paper.json"}],
            "colors":[
                {"id":"demo.accent","defaults":{"light":"demo.link"}},
                {"id":"demo.link","defaults":{"light":"sideBar.background"}},
                {"id":"demo.loop","defaults":{"light":"demo.loop2"}},
                {"id":"demo.loop2","defaults":{"light":"demo.loop"}},
                {"id":"demo.fallback","defaults":{"light":"#1234"}}
            ]
        }
    }"##,
    )
    .unwrap();
    fs::write(root.join("base.json"),r##"{
        "colors":{"editor.background":"#fafafa","sideBar.background":"#abc"},
        "tokenColors":[{"settings":{"foreground":"#222"}},{"scope":"keyword","settings":{"foreground":"#345","fontStyle":"bold"}}],
        "semanticTokenColors":{"function":{"foreground":"#345","italic":true}},
        "semanticHighlighting":true
    }"##).unwrap();
    fs::write(
        root.join("paper.json"),
        r##"{
        "include":"base.json", "colors":{"panel.background":"#ddd"},
        "semanticTokenColors":{"function":{"foreground":"#789"}}
    }"##,
    )
    .unwrap();
    let cat = Catalog::scan(&[root.to_owned()]);
    let src = cat.entries[0].compile().unwrap();
    let raw = json!({"workbench.colorTheme":"paper"});
    let base = Theme::compose(raw.as_object().unwrap(), Some(&cat), Some(&src));
    let edited = json!({
        "workbench.colorTheme":"paper",
        "workbench.colorCustomizations":{
            "editor.background":"#000",
            "[paper]":{"editor.background":"default","editor.foreground":"#445","sideBar.background":"#123"},
            "[Devet Light]":{"sideBar.background":"#f00"}
        },
        "editor.tokenColorCustomizations":{"[paper]":{"keywords":"#ffdd11"}},
        "editor.semanticTokenColorCustomizations":{"[paper]":{"rules":{"function":{"bold":true,"foreground":"#234"}}}}
    });
    let next = Theme::compose(edited.as_object().unwrap(), Some(&cat), Some(&src));
    assert!(base.semantic_enabled());
    assert_eq!(base.name(), "paper");
    assert_eq!(base.preset(), Preset::Light);
    assert_eq!(base.ui("demo.accent"), color("#abc"));
    assert_eq!(next.ui("demo.accent"), color("#123"));
    assert_eq!(next.ui("demo.loop"), None);
    assert_eq!(next.ui("panel.background"), color("#ddd"));
    assert_eq!(next.ui("editor.background"), color("#fafafa"));
    assert_eq!(base.token("rust", "tok-plain").fg, color("#222"));
    assert_eq!(next.token("rust", "tok-plain").fg, color("#445"));
    assert_eq!(base.token("rust", "tok-keyword").fg, color("#345"));
    let keyword = next.token("rust", "tok-keyword");
    assert_eq!(keyword.fg, color("#ffdd11"));
    assert!(keyword.bold);
    let function = |theme: &Theme| {
        theme
            .semantic
            .resolve("rust", "function", &[], Ink::default())
            .unwrap()
    };
    assert_eq!(function(&base).fg, color("#789"));
    assert_eq!(function(&next).fg, color("#234"));
    assert!(function(&next).bold && function(&next).italic);
    let hc = json!({"workbench.colorTheme":"Devet High Contrast Light"});
    let hc = Theme::compose(hc.as_object().unwrap(), Some(&cat), None);
    assert_eq!(hc.ui("demo.fallback"), color("#1234"));
}
