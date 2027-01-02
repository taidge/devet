use super::*;
use devet_storage::Store;
use std::fs;

fn write(root: &Path, source: &str) {
    fs::create_dir_all(root.join(".vscode")).unwrap();
    fs::write(root.join(".vscode/settings.json"), source).unwrap();
}
fn fixture(win: &WindowApp, root: &Path, settings: &str) -> App {
    write(root, settings);
    let mut app = create(win, root);
    app.store = None;
    app.minimap_hidden = true;
    app.bounds.width = viewport::x(30) + 12.2;
    app
}

#[test]
fn symbol_navigation_tracks_language_scope_tab_changes_and_settings_reload() {
    use goto_settings::Multiple;
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{
            "editor.gotoLocation.multipleDefinitions":"goto",
            "editor.gotoLocation.multipleReferences":"gotoAndPeek",
            "editor.gotoLocation.alternativeDefinitionCommand":"editor.action.peekDeclaration",
            "editor.definitionLinkOpensInPeek":true,
            // The single-language setting takes precedence even when listed first.
            "[Rust]":{
                "editor.gotoLocation.multipleDefinitions":"peek",
                "editor.gotoLocation.multipleReferences":"invalid",
                "editor.gotoLocation.alternativeDefinitionCommand":"",
                "editor.definitionLinkOpensInPeek":false
            },
            "[rust][typescriptreact]":{
                "editor.gotoLocation.multipleDefinitions":"gotoAndPeek",
                "editor.gotoLocation.alternativeDefinitionCommand":"editor.action.goToImplementation",
                "editor.gotoLocation.alternativeReferenceCommand":"editor.action.revealDefinitionAside",
            }
        }"#,
    );
    for name in ["note.txt", "view.tsx", "lib.rs"] {
        fs::write(root.join(name), "foo").unwrap();
    }
    app.open(root.join("note.txt"), None).unwrap();
    assert_eq!(app.symbol_multiple("Definition"), Multiple::Goto);
    assert_eq!(
        app.symbol_alternative("Definition"),
        Some("editor.action.peekDeclaration")
    );
    assert_eq!(app.symbol_alternative("Reference"), None);
    assert!(app.definition_link_peek());
    app.open(root.join("view.tsx"), None).unwrap();
    assert_eq!(app.symbol_multiple("Definition"), Multiple::GotoAndPeek);
    assert_eq!(
        app.symbol_alternative("Definition"),
        Some("editor.action.goToImplementation")
    );
    assert!(app.definition_link_peek());
    app.open(root.join("lib.rs"), None).unwrap();
    assert_eq!(app.symbol_multiple("Definition"), Multiple::Peek);
    assert_eq!(app.symbol_multiple("Reference"), Multiple::GotoAndPeek);
    assert_eq!(app.symbol_alternative("Definition"), None);
    assert_eq!(
        app.symbol_alternative("Reference"),
        Some("editor.action.revealDefinitionAside")
    );
    assert!(!app.definition_link_peek());

    write(&root, "{ invalid");
    app.reload_editor_settings();
    assert_eq!(app.symbol_multiple("Reference"), Multiple::GotoAndPeek);
    write(
        &root,
        r#"{
        "editor.gotoLocation.multipleDeclarations":"goto",
        "editor.gotoLocation.alternativeDeclarationCommand":"unknown",
        "[rust]":{"editor.definitionLinkOpensInPeek":true}
    }"#,
    );
    app.reload_editor_settings();
    assert!(app.definition_link_peek());
    assert_eq!(app.symbol_multiple("Declaration"), Multiple::Goto);
    assert_eq!(app.symbol_multiple("Reference"), Multiple::Peek);
    assert_eq!(
        app.symbol_alternative("Declaration"),
        Some("editor.action.goToReferences")
    );
    assert_eq!(
        app.symbol_alternative("Definition"),
        Some("editor.action.goToReferences")
    );
    assert_eq!(app.symbol_alternative("Reference"), None);
    fs::remove_file(root.join(".vscode/settings.json")).unwrap();
    app.reload_editor_settings();
    assert_eq!(app.symbol_multiple("Declaration"), Multiple::Peek);
    assert!(!app.definition_link_peek());
}

#[test]
fn language_settings_resolve_and_reload_without_erasing_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{
        // A scoped override wins even when a combined selector comes later.
        "editor.wordWrap":"bounded",
        "editor.wordWrapColumn":24,
        "editor.wordWrapIndicator":true,
        "[typescriptreact]":{"editor.wordWrapColumn":15,"editor.wordBreak":"keepAll"},
        "[typescriptreact][rust]":{"editor.wordWrapColumn":18,"editor.dragAndDrop":false},
        "[rust]":{"editor.wrappingIndent":"deepIndent","editor.wrapOnEscapedLineFeeds":true}
    }"#,
    );
    for (label, n) in [("a.tsx", 15), ("b.rs", 18), ("c.txt", 24)] {
        let path = root.join(label);
        fs::write(&path, "abcdefghijklmnopqrstuvwxyz\n").unwrap();
        app.open(path, None).unwrap();
        assert_eq!(app.text_drag_enabled(), label == "c.txt");
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.layout_key().0, n);
        assert_eq!(ed.row_count(doc), 3);
        let rules = ed.wrap_rules();
        assert_eq!(rules.bounded, Some(n));
        assert_eq!(rules.keep_all, label == "a.tsx");
        assert_eq!(rules.escaped, label == "b.rs");
        assert_eq!(rules.indent == WrapIndent::DeepIndent, label == "b.rs");
    }
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "αβ");
    app.edited();
    write(&root, "{ bad");
    app.reload_editor_settings();
    assert_eq!(app.active().unwrap().1.layout_key().0, 24);
    write(
        &root,
        r#"{"editor.wordWrap":"on","editor.wordWrapIndicator":true,"editor.columnSelection":true}"#,
    );
    app.reload_editor_settings();
    assert!(app.column_selection_enabled());
    assert!(!app.text_drag_enabled());
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.layout_key().0, 29);
    assert!(doc.dirty());
    ed.undo(doc);
    assert_eq!(doc.text, "abcdefghijklmnopqrstuvwxyz\n");
    assert!(!doc.dirty());
    fs::remove_file(root.join(".vscode/settings.json")).unwrap();
    app.reload_editor_settings();
    assert!(!app.active().unwrap().1.wrapping());
    assert!(app.text_drag_enabled());
}

#[test]
fn fixed_column_allows_horizontal_reveal_and_toggle_returns_to_live_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{"editor.wordWrap":"wordWrapColumn","editor.wordWrapColumn":50}"#,
    );
    let path = root.join("wide.txt");
    fs::write(&path, "x".repeat(120)).unwrap();
    app.open(path, Some((1, 45))).unwrap();
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.layout_key().0, 50);
    assert_eq!(ed.row_count(doc), 3);
    assert!(ed.left > 0 && ed.left <= 20);
    assert_eq!(ed.cursor(doc), (1, 45));
    app.cmd("editor.action.toggleWordWrap").unwrap();
    assert!(!app.active().unwrap().1.wrapping());
    write(
        &root,
        r#"{"editor.wordWrap":"bounded","editor.wordWrapColumn":16}"#,
    );
    app.reload_editor_settings();
    assert!(!app.active().unwrap().1.wrapping());
    app.cmd("toggleWordWrap").unwrap();
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.wrap_override(), None);
    assert_eq!(ed.layout_key().0, 16);
    assert_eq!(ed.left, 0);
    assert_eq!(ed.cursor(doc), (1, 45));
    app.bounds.width = viewport::x(8) + 12.2;
    app.render(false);
    assert_eq!(app.active().unwrap().1.layout_key().0, 8);
    app.bounds.width = viewport::x(40) + 12.2;
    app.render(true);
    assert_eq!(app.active().unwrap().1.layout_key().0, 16);
}

#[test]
fn mirror_overrides_survive_restart_and_follow_new_settings_when_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let storage = tempfile::tempdir().unwrap();
    let store = Store::at(storage.path().to_owned());
    let path = root.join("a.txt");
    fs::write(&path, "a".repeat(300)).unwrap();
    {
        let win = WindowApp::new();
        let mut app = fixture(
            &win,
            &root,
            r#"{"editor.wordWrap":"bounded","editor.wordWrapColumn":12}"#,
        );
        app.store = Some(store.clone());
        app.open(path.clone(), Some((1, 34))).unwrap();
        app.cmd("split").unwrap();
        app.cmd("toggleWordWrap").unwrap();
        assert_eq!(app.active().unwrap().1.wrap_override(), Some(false));
        assert_eq!(app.peer_editor().unwrap().1.wrap_override(), None);
        app.remember_checked().unwrap();
    }
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{"editor.wordWrap":"bounded","editor.wordWrapColumn":19}"#,
    );
    app.store = Some(store);
    assert!(app.restore(true));
    assert!(!app.active().unwrap().1.wrapping());
    assert_eq!(app.peer_editor().unwrap().1.layout_key().0, 19);
    app.cmd("toggleWordWrap").unwrap();
    assert_eq!(app.active().unwrap().1.layout_key().0, 19);
    let id = app.tabs.active.unwrap();
    app.cmd("toggleWordWrap").unwrap();
    app.replace_disk_content(id, "updated text");
    app.render(true);
    assert_eq!(app.active().unwrap().1.wrap_override(), Some(false));
    assert_eq!(app.peer_editor().unwrap().1.wrap_override(), None);
}

#[test]
fn drop_targets_exclude_overlays_and_distinguish_indentation_from_real_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{"editor.wordWrap":"wordWrapColumn","editor.wordWrapColumn":10,"editor.wordWrapIndicator":true}"#,
    );
    app.tabs.new_draft("  abcdefghijklmnop");
    app.show(None);
    let (x, y) = (app.bounds.x, app.bounds.y);
    let point = |col, row| {
        (
            x + viewport::x(col) + 1.,
            y + viewport::TOP + row as f64 * viewport::LINE + 4.,
        )
    };
    assert!(app.text_drop_point((x, y)).is_none());
    assert!(app.text_drop_point(point(0, 0)).unwrap().on_text);
    assert!(!app.text_drop_point(point(0, 1)).unwrap().on_text);
    assert_eq!(app.text_drop_point(point(3, 1)).unwrap().byte, 11);
    assert!(app.text_drop_point(point(10, 0)).is_none());
    let end = app.text_drop_point(point(22, 1)).unwrap();
    assert_eq!(end.byte, 18);
    assert!(!end.on_text);
    app.text_drop_marker(Some(end), true);
    app.text_drop_marker(None, false);
    set(app.ui.palette, "commands".into());
    assert!(app.text_drop_point(point(1, 0)).is_none());
}

#[test]
fn parameter_hints_resolve_each_flag_by_language_and_reload_workspace_defaults() {
    let flags = |options: Options| (options.parameter_hints, options.parameter_cycle);
    assert_eq!(flags(Options::default()), (true, true));
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{
            "editor.parameterHints.enabled": false,
            "editor.parameterHints.cycle": true,
            "[rust]": {"editor.parameterHints.enabled": false},
            "[typescript]": {"editor.parameterHints.cycle": "true"},
            "[rust][typescript]": {
                "editor.parameterHints.enabled": true,
                "editor.parameterHints.cycle": false
            },
            "[python]": {"editor.parameterHints.enabled": true}
        }"#,
    );
    for (file, expected) in [
        ("a.txt", (false, true)),
        ("a.py", (true, true)),
        ("a.ts", (true, false)),
        ("a.rs", (false, false)),
    ] {
        let path = root.join(file);
        fs::write(&path, "foo()").unwrap();
        app.open(path, None).unwrap();
        assert_eq!(flags(app.pane_options(false)), expected, "{file}");
    }
    write(&root, r#"{"editor.parameterHints.cycle":false}"#);
    app.reload_editor_settings();
    assert_eq!(flags(app.pane_options(false)), (true, false));
    write(
        &root,
        r#"{"editor.parameterHints.enabled":"false","editor.parameterHints.cycle":0}"#,
    );
    app.reload_editor_settings();
    assert_eq!(flags(app.pane_options(false)), (true, true));
}

#[test]
fn semantic_highlighting_respects_language_precedence_and_theme_default() {
    let map = serde_json::from_str(
        r#"{
        "editor.semanticHighlighting.enabled":false,
        "[rust][typescript]":{"editor.semanticHighlighting.enabled":true},
        "[typescript]":{"editor.semanticHighlighting.enabled":false},
        "[python]":{"editor.semanticHighlighting.enabled":"configuredByTheme"},
        "[go]":{"editor.semanticHighlighting.enabled":"false"}
    }"#,
    )
    .unwrap();
    let options = Settings::read(&map);
    let mut tabs = crate::model::Tabs::default();
    for (file, enabled) in [
        ("a.rs", true),
        ("a.ts", false),
        ("a.py", true),
        ("a.go", false),
        ("a.txt", false),
    ] {
        tabs.open(file.into(), String::new());
        assert_eq!(
            options.for_doc(tabs.current().unwrap()).semantic,
            enabled,
            "{file}"
        );
    }
    assert!(
        Settings::default()
            .for_doc(tabs.current().unwrap())
            .semantic
    );
}

#[test]
fn preview_cancel_filter_commit_and_external_change_are_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let source = "\u{feff}{\r\n // keep this comment\r\n \"editor.wordWrap\":\"off\",\r\n}\r\n";
    let mut app = fixture(&win, &root, source);
    let path = root.join(".vscode/settings.json");
    let code = root.join("a.rs");
    fs::write(&code, "fn hello() {}").unwrap();
    app.open(code, None).unwrap();
    app.cmd("split").unwrap();
    app.render(false);
    let ink = |app: &App| {
        let a = app.ui.viewport.test_ink("fn").unwrap();
        assert_eq!(Some(a), app.ui.peer.test_ink("fn"));
        a
    };
    let dark = ink(&app);
    app.cmd("workbench.action.selectTheme").unwrap();
    let stale = app.ui.choices.get_untracked()[1].action.clone();
    app.choice = 1;
    app.choices();
    assert_ne!(ink(&app), dark);
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    app.act(stale).unwrap();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    assert_eq!(ink(&app), dark);
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    app.cmd("workbench.action.selectTheme").unwrap();
    app.act(Action::Filter("light".into())).unwrap();
    let light = ink(&app);
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(ink(&app), light);
    let saved = fs::read_to_string(&path).unwrap();
    assert_eq!(
        saved.replacen("\r\n \"workbench.colorTheme\": \"Devet Light\",", "", 1),
        source
    );
    assert_eq!(
        devet_config::jsonc(&saved).unwrap()["workbench.colorTheme"],
        "Devet Light"
    );
    app.cmd("workbench.action.selectTheme").unwrap();
    app.act(Action::Filter("contrast".into())).unwrap();
    let stale = app.ui.choices.get_untracked()[0].action.clone();
    write(
        &root,
        r##"{"editor.tokenColorCustomizations":{"keywords":"#31c49b"}}"##,
    );
    app.reload_editor_settings();
    app.act(stale).unwrap();
    assert_eq!(ink(&app).fg, Some([49, 196, 155, 255]));
    assert!(
        !fs::read_to_string(&path)
            .unwrap()
            .contains("workbench.colorTheme")
    );
}

#[test]
fn theme_writes_reject_dirty_or_newer_settings_without_leaving_preview() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, "{}");
    app.cmd("workbench.action.selectTheme").unwrap();
    app.act(Action::Filter("light".into())).unwrap();
    let external = r#"{"workbench.colorTheme":"Devet High Contrast"}"#;
    write(&root, external);
    assert!(app.act(Action::Cmd("choose".into())).is_err());
    assert_eq!(app.editor_options.theme.name(), "Devet High Contrast");
    let path = root.join(".vscode/settings.json");
    app.open(path.clone(), None).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, " ");
    app.cmd("workbench.action.selectTheme").unwrap();
    app.act(Action::Filter("light".into())).unwrap();
    assert!(app.act(Action::Cmd("choose".into())).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), external);
    assert!(app.tabs.current().unwrap().dirty());
    assert_eq!(app.editor_options.theme.name(), "Devet High Contrast");
}

#[test]
fn theme_semantic_switch_obeys_explicit_language_values_and_configured_by_theme() {
    let options = Settings::read(
        &serde_json::from_str(
            r#"{
        "editor.semanticTokenColorCustomizations":{"enabled":false},
        "editor.semanticHighlighting.enabled":true,
        "[rust]":{"editor.semanticHighlighting.enabled":"configuredByTheme"},
        "[go]":{"editor.semanticHighlighting.enabled":false}
    }"#,
        )
        .unwrap(),
    );
    let mut tabs = crate::model::Tabs::default();
    for (path, enabled) in [("demo.rs", false), ("demo.go", false), ("sample.ts", true)] {
        tabs.open(path.into(), String::new());
        assert_eq!(options.for_doc(tabs.current().unwrap()).semantic, enabled);
    }
}

#[test]
fn system_switch_and_preview_use_the_active_preference_without_touching_manual_theme() {
    use host_theme::Host;
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let source = r#"{
        "window.autoDetectColorScheme":true,
        "workbench.colorTheme":"Devet High Contrast",
        "editor.semanticTokenColorCustomizations":{"[Devet Light]":{"enabled":false}}
    }"#;
    let mut app = fixture(&win, &root, source);
    let light = Host {
        dark: false,
        high_contrast: false,
    };
    let hc = Host {
        dark: false,
        high_contrast: true,
    };
    assert_eq!(app.editor_options.theme.name(), "Devet Dark");
    app.host_appearance_changed(light);
    assert_eq!(app.editor_options.theme.name(), "Devet Light");
    assert!(!app.editor_options.base.semantic);
    app.show_editor_theme().unwrap();
    app.act(Action::Filter("Devet Dark".into())).unwrap();
    assert!(app.editor_options.base.semantic);
    let stale = app.ui.choices.get_untracked()[0].action.clone();
    app.host_appearance_changed(hc);
    app.act(stale).unwrap();
    assert_eq!(app.editor_options.theme.name(), "Devet High Contrast Light");
    let path = root.join(".vscode/settings.json");
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    app.show_editor_theme().unwrap();
    app.act(Action::Filter("Devet Dark".into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    let saved = devet_config::settings::load(&root).unwrap();
    assert_eq!(
        saved["workbench.preferredHighContrastLightColorTheme"],
        "Devet Dark"
    );
    assert_eq!(saved["workbench.colorTheme"], "Devet High Contrast");
    assert!(!saved.contains_key("workbench.preferredLightColorTheme"));
    app.host_appearance_changed(light);
    assert!(!app.editor_options.base.semantic);
    app.show_editor_theme().unwrap();
    app.act(Action::Filter("Devet Dark".into())).unwrap();
    app.dismiss_editor_theme();
    assert!(!app.editor_options.base.semantic);
    app.host_appearance_changed(hc);
    assert_eq!(app.editor_options.theme.name(), "Devet Dark");
}

#[test]
fn manual_preview_survives_irrelevant_host_and_settings_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, "{}");
    app.show_editor_theme().unwrap();
    app.act(Action::Filter("Devet Light".into())).unwrap();
    app.host_appearance_changed(host_theme::Host {
        dark: false,
        high_contrast: false,
    });
    app.reload_terminal_settings();
    app.reload_editor_settings();
    assert_eq!(app.editor_options.theme.name(), "Devet Light");
    assert!(app.dismiss_editor_theme());
    assert_eq!(app.editor_options.theme.name(), "Devet Dark");
}

#[test]
fn workspace_and_language_indent_options_control_editing_and_viewport_tab_cells() {
    use devet_editor::kernel::IndentOptions;

    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(
        &win,
        &root,
        r#"{
            "editor.tabSize": 2,
            "editor.insertSpaces": true,
            "[go]": {
                "editor.tabSize": 8,
                "editor.insertSpaces": false
            }
        }"#,
    );
    fs::write(root.join("config.yaml"), "server:\nport: 80\n").unwrap();
    fs::write(root.join("main.go"), "\tfmt.Println()\n").unwrap();

    // YAML inherits workspace 2-space indentation.
    app.open(root.join("config.yaml"), None).unwrap();
    app.render(false);
    {
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.indent_options(), IndentOptions::new(2, true));
        ed.set_head(doc.text.find("port").unwrap(), false);
        ed.indent(doc, false);
        assert_eq!(doc.text, "server:\n  port: 80\n");
    }

    // Go overrides to 8-cell literal tabs, and display_column, hit-testing,
    // soft-wrap cuts, and continuation indent all agree on an 8-cell tab width.
    app.open(root.join("main.go"), None).unwrap();
    app.render(false);
    {
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.indent_options(), IndentOptions::new(8, false));
        let row0 = ed.screen_row(doc, 0).unwrap();
        assert_eq!(ed.display_column(doc, row0, 1), 8);
        // With an 8-cell leading tab, column 8 is byte 1 ('f'), whereas column 2 is still inside '\t'.
        assert_eq!(viewport::hit(doc, ed, viewport::x(2), viewport::TOP), 0);
        assert_eq!(viewport::hit(doc, ed, viewport::x(8), viewport::TOP), 1);
    }

    // Enabling 12-column wordWrap for Go breaks `\tfmt.Println()` after 4 body chars (`\tfmt.`,
    // 8 + 4 = 12 cells) with an 8-cell continuation indent on row 1.
    write(
        &root,
        r#"{
            "[go]": {
                "editor.tabSize": 8,
                "editor.insertSpaces": false,
                "editor.wordWrap": "wordWrapColumn",
                "editor.wordWrapColumn": 12
            }
        }"#,
    );
    app.reload_editor_settings();
    {
        let (doc, ed) = app.active().unwrap();
        let seg0 = ed.screen_row(doc, 0).unwrap();
        let seg1 = ed.screen_row(doc, 1).unwrap();
        assert_eq!(&doc.text[seg0.start..seg0.end], "\tfmt.");
        assert_eq!(seg1.indent, 8);
        assert_eq!(ed.display_column(doc, seg1, seg1.start), 8);
    }

    // Hot-reloading `.vscode/settings.json` to tabSize 2 updates display_column,
    // soft-wrap projection, and hit-testing immediately.
    write(
        &root,
        r#"{
            "[go]": {
                "editor.tabSize": 2,
                "editor.insertSpaces": false
            }
        }"#,
    );
    app.reload_editor_settings();
    {
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.indent_options(), IndentOptions::new(2, false));
        let row0 = ed.screen_row(doc, 0).unwrap();
        assert_eq!(ed.display_column(doc, row0, 1), 2);
        assert_eq!(viewport::hit(doc, ed, viewport::x(2), viewport::TOP), 1);
    }
}
