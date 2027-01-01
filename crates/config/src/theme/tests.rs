use super::*;
use serde_json::json;

fn read(value: Value) -> Theme {
    Theme::read(value.as_object().unwrap())
}

#[test]
fn colors_are_straight_rgba_and_validate_every_digit() {
    assert_eq!(color("#0Af"), Some([0, 170, 255, 255]));
    assert_eq!(color("#8aF4"), Some([136, 170, 255, 68]));
    assert_eq!(color("#123456"), Some([18, 52, 86, 255]));
    assert_eq!(color(" #a0BcD000 "), Some([160, 188, 208, 0]));
    for invalid in [
        "", "abc", "#", "#12", "#12345", "#1234567", "#12gg", "#é1", "0xABCDEF",
    ] {
        assert_eq!(color(invalid), None, "{invalid}");
    }
}

#[test]
fn uncustomized_dark_uses_css_and_presets_have_editor_contrast() {
    assert_eq!(read(json!({})), Theme::default());
    for name in [
        "Devet Dark",
        "Dark+",
        "Default Dark Modern",
        "Dark+ (default dark)",
    ] {
        let dark = read(json!({"workbench.colorTheme":name}));
        assert_eq!(dark, Theme::default());
        assert_eq!(dark.name(), "Devet Dark");
        assert_eq!(dark.ui("editor.background"), None);
        assert_eq!(dark.token("rust", "tok-plain"), Ink::default());
        assert_eq!(dark.token("rust", "tok-comment"), Ink::default());
        assert!(dark.semantic_enabled());
    }
    for (name, canonical, background) in [
        ("Light+", "Devet Light", "#fff"),
        ("Default Light Modern", "Devet Light", "#fff"),
        ("Devet High Contrast", "Devet High Contrast", "#000"),
        ("Default High Contrast", "Devet High Contrast", "#000"),
        ("hc-light", "Devet High Contrast Light", "#fff"),
        (
            "Default High Contrast Light",
            "Devet High Contrast Light",
            "#fff",
        ),
    ] {
        let t = read(json!({"workbench.colorTheme":name}));
        assert_eq!(t.name(), canonical);
        assert_eq!(t.ui("editor.background"), color(background));
        assert_eq!(t.token("rust", "tok-plain").fg, t.ui("editor.foreground"));
        for key in [
            "editor.selectionBackground",
            "editorCursor.foreground",
            "minimapSlider.background",
            "editorGutter.addedBackground",
            "editorBracketHighlight.foreground6",
            "editorError.foreground",
        ] {
            assert!(t.ui(key).is_some(), "{key}");
        }
        for class in [
            "tok-plain",
            "tok-keyword",
            "tok-op",
            "tok-fn",
            "tok-string",
            "tok-type",
            "tok-comment",
            "tok-number",
            "tok-meta",
            "tok-constant",
            "tok-property",
            "tok-parameter",
            "tok-variable",
            "tok-macro",
        ] {
            let ink = t.token("python", class);
            assert!(ink.fg.is_some() && ink.fg != color(background), "{class}");
        }
    }
}

#[test]
fn marker_navigation_colors_separate_the_frame_header_and_message_background() {
    for preset in [
        "Devet Light",
        "Devet High Contrast",
        "Devet High Contrast Light",
    ] {
        let theme = read(json!({"workbench.colorTheme":preset}));
        let body = theme.ui("editorMarkerNavigation.background").unwrap();
        for severity in ["Error", "Warning", "Info"] {
            let key = format!("editorMarkerNavigation{severity}");
            let edge = theme.ui(&format!("{key}.background")).unwrap();
            let head = theme.ui(&format!("{key}.headerBackground")).unwrap();
            assert_ne!(edge, body);
            assert_ne!(edge, head);
            assert_ne!(theme.ui("peekViewTitleLabel.foreground"), Some(head));
        }
    }
    let dark = read(json!({"workbench.colorCustomizations":{
        "editorMarkerNavigation.background":"#123456",
        "editorMarkerNavigationWarning.background":"#fa0",
        "editorMarkerNavigationWarning.headerBackground":"#fa03"
    }}));
    assert_eq!(
        dark.ui("editorMarkerNavigation.background"),
        color("#123456")
    );
    assert_eq!(
        dark.ui("editorMarkerNavigationWarning.background"),
        color("#fa0")
    );
    assert_eq!(
        dark.ui("editorMarkerNavigationWarning.headerBackground"),
        color("#fa03")
    );
    assert_eq!(dark.ui("editorMarkerNavigationError.background"), None);
}

#[test]
fn theme_alias_multiple_ids_and_wildcards_resolve_each_property_in_order() {
    let t = read(json!({
        "workbench.colorTheme":"Default Light Modern",
        "workbench.colorCustomizations":{
            "editor.background":"#fff0ef",
            "editor.foreground":"#112233",
            "editorCursor.foreground":"#aac",
            "[Unrelated][Devet Light]":{"editor.background":"default","editor.foreground":"#abc"},
            "[*Light*]":{"editor.foreground":"#111","minimap.background":"#7788"},
            "[Default *]":{"editorCursor.foreground":"#f00"},
            "[Default * Modern]":{"editorCursor.foreground":"#000"},
            "[default light modern]":{"editorCursor.foreground":"#999"},
            "[Default Light Modern]":{"minimap.background":"#2468"},
            "[*Dark]":{"editor.foreground":"#222"},
            "extra.key":"#00aa2488",
            "bad.key":"currentColor"
        }
    }));
    assert_eq!(t.ui("editor.foreground"), color("#abc"));
    assert_eq!(t.ui("editorCursor.foreground"), color("#f00"));
    assert_eq!(t.ui("editor.background"), color("#fff"));
    assert_eq!(t.ui("minimap.background"), color("#2468"));
    assert_eq!(t.ui("extra.key"), color("#00aa2488"));
    assert_eq!(t.ui("bad.key"), None);
    assert_eq!(t.token("rust", "tok-plain").fg, color("#abc"));
    let dark = read(json!({"workbench.colorCustomizations":{"editor.foreground":"#123"}}));
    assert_eq!(dark.token("rust", "tok-plain").fg, color("#123"));
    assert_eq!(dark.token("rust", "tok-keyword").fg, None);
}

#[test]
fn group_colors_can_set_fonts_and_do_not_color_operators_as_keywords() {
    let t = read(json!({"editor.tokenColorCustomizations":{
        "comments":{"foreground":"#dec","fontStyle":"italic underline"},
        "strings":"#123", "keywords":"#456", "numbers":"#789", "types":"#abc",
        "functions":"#fed", "variables":"#5af",
        "[Devet Dark]":{"numbers":"#d00","types":"invalid"}
    }}));
    for (class, hex) in [
        ("tok-string", "#123"),
        ("tok-keyword", "#456"),
        ("tok-number", "#d00"),
        ("tok-type", "#abc"),
        ("tok-fn", "#fed"),
        ("tok-macro", "#fed"),
        ("tok-variable", "#5af"),
        ("tok-property", "#5af"),
        ("tok-parameter", "#5af"),
    ] {
        assert_eq!(t.token("rust", class).fg, color(hex), "{class}");
    }
    assert_eq!(
        t.token("rust", "tok-comment"),
        Ink {
            fg: color("#dec"),
            italic: true,
            underline: true,
            ..Ink::default()
        }
    );
    assert_eq!(t.token("rust", "tok-op"), Ink::default());
}

#[test]
fn specificity_is_independent_for_color_and_font_and_empty_style_clears() {
    let t = read(json!({"editor.tokenColorCustomizations":{
        "comments":{"foreground":"#111","fontStyle":"italic"},
        "textMateRules":[
            {"scope":"source.rust comment.line.double-slash.rust", "settings":{"foreground":"#315"}},
            {"scope":["comment","string.quoted, constant.numeric"], "settings":{"foreground":"#222","fontStyle":"bold underline strikethrough"}},
            {"scope":"source.* comment", "settings":{"fontStyle":"bold"}},
            {"scope":"source.python comment", "settings":{"fontStyle":""}},
            {"scope":"keyword - keyword.operator", "settings":{"foreground":"#a02"}},
            {"scope":"source.rust meta.function.rust entity.name.function", "settings":{"foreground":"#1cd"}},
            {"scope":"entity.name.function", "settings":{"foreground":"#999"}}
        ],
        "[*Dark]":{"textMateRules":[{"scope":"comment","settings":{"foreground":"#e90"}}]}
    }}));
    assert_eq!(
        t.token("rust", "tok-comment"),
        Ink {
            fg: color("#315"),
            bold: true,
            ..Ink::default()
        }
    );
    assert_eq!(
        t.token("python", "tok-comment"),
        Ink {
            fg: color("#e90"),
            ..Ink::default()
        }
    );
    assert_eq!(t.token("rust", "tok-op"), Ink::default());
    assert_eq!(t.token("rust", "tok-keyword").fg, color("#a02"));
    assert_eq!(t.token("rust", "tok-fn").fg, color("#1cd"));
    assert_eq!(t.token("go", "tok-fn").fg, color("#999"));
    for class in ["tok-string", "tok-number"] {
        let ink = t.token("cpp", class);
        assert_eq!(ink.fg, color("#222"));
        assert!(ink.bold && ink.underline && ink.strike && !ink.italic);
    }
}

#[test]
fn real_grammar_names_and_language_suffixes_are_scoped_to_the_document() {
    let t = read(json!({"editor.tokenColorCustomizations":{"textMateRules":[
        {"scope":"source.js string.template.js","settings":{"foreground":"#101"}},
        {"scope":"source.tsx entity.name.function.ts","settings":{"foreground":"#202"}},
        {"scope":"source.cs support.type.cs","settings":{"foreground":"#303"}},
        {"scope":"text.html.markdown markup.heading.markdown","settings":{"foreground":"#404"}},
        {"scope":"source.json support.type.property-name.json","settings":{"foreground":"#505"}},
        {"scope":"source.python comment.line.number-sign.python","settings":{"foreground":"#606"}},
        {"scope":"source.shell keyword.control.shell","settings":{"foreground":"#707"}},
        {"scope":"source.rust variable.*.rust","settings":{"foreground":"#808"}}
    ]}}));
    for (lang, class, expected) in [
        ("javascript", "tok-string", "#101"),
        ("typescriptreact", "tok-fn", "#202"),
        ("csharp", "tok-type", "#303"),
        ("markdown", "tok-keyword", "#404"),
        ("json", "tok-meta", "#505"),
        ("python", "tok-comment", "#606"),
        ("shellscript", "tok-keyword", "#707"),
        ("rust", "tok-parameter", "#808"),
    ] {
        assert_eq!(t.token(lang, class).fg, color(expected), "{lang}");
        assert_eq!(t.token("go", class).fg, None, "{class}");
    }
}

#[test]
fn section_order_and_selector_order_both_affect_the_result_and_equality() {
    let a = json!({"editor.tokenColorCustomizations":{
        "[Devet *]":{"keywords":"#111"},
        "[* Dark]":{"keywords":"#222"}
    }});
    let b = json!({"editor.tokenColorCustomizations":{
        "[* Dark]":{"keywords":"#222"},
        "[Devet *]":{"keywords":"#111"}
    }});
    let (a, b) = (read(a), read(b));
    assert_ne!(a, b);
    assert_eq!(a.token("rust", "tok-keyword").fg, color("#222"));
    assert_eq!(b.token("rust", "tok-keyword").fg, color("#111"));
    let rule = |fg: &str| json!({"scope":"comment","settings":{"foreground":fg}});
    let t =
        |x, y| read(json!({"editor.tokenColorCustomizations":{"textMateRules":[rule(x),rule(y)]}}));
    assert_ne!(t("#111", "#222"), t("#222", "#111"));
    assert_eq!(
        t("#111", "#222").token("rust", "tok-comment").fg,
        color("#222")
    );
}

#[test]
fn semantic_overrides_deprecated_flag_and_keeps_matching_rule_sections() {
    let deprecated = read(json!({"editor.tokenColorCustomizations":{
        "semanticHighlighting":true,"[Devet Dark]":{"semanticHighlighting":false}
    }}));
    assert!(!deprecated.semantic_enabled());
    let t = read(json!({
        "editor.tokenColorCustomizations":{"semanticHighlighting":false},
        "editor.semanticTokenColorCustomizations":{
            "enabled":false,"rules":{"variable":"#123"},
            "[Devet Dark]":{"enabled":true,"rules":{"function":"#456"}},
            "[Devet *]":{"enabled":false,"rules":{"function":"#789"}},
            "[Devet Light]":{"rules":{"variable":"#fff"}}
        }
    }));
    assert!(t.semantic_enabled());
    for (kind, fg) in [("variable", "#123"), ("function", "#456")] {
        assert_eq!(
            t.semantic
                .resolve("rust", kind, &[], Ink::default())
                .unwrap()
                .fg,
            color(fg)
        );
    }
}

#[test]
fn malformed_rules_do_not_discard_other_settings() {
    let t = read(json!({"editor.tokenColorCustomizations":{
        "keywords":"#432", "comments":null, "types":{"fontStyle":false},
        "textMateRules":[false,null,{"scope":12,"settings":{"foreground":"#00f"}},
            {"scope":"keyword", "settings":{"fontStyle":"not-bold","foreground":"bad"}},
            {"scope":"source.python", "settings":{"fontStyle":"bold"}}]
    }}));
    assert_eq!(
        t.token("rust", "tok-keyword"),
        Ink {
            fg: color("#432"),
            ..Ink::default()
        }
    );
    assert_eq!(
        t.token("python", "tok-op"),
        Ink {
            bold: true,
            ..Ink::default()
        }
    );
    assert_eq!(
        t.token("python", "tok-type"),
        Ink {
            bold: true,
            ..Ink::default()
        }
    );
}
