use super::*;
use std::fs;

fn fixture(win: &WindowApp, root: &Path, settings: &str) -> App {
    let extensions = root.join("extensions");
    let package = extensions.join("sample");
    fs::create_dir_all(package.join("colors")).unwrap();
    fs::write(package.join("package.json"), r#"{
        "publisher":"Studio", "name":"sample", "version":"1.0.0",
        "engines":{"vscode":"*"},
        "contributes":{"themes":[
            {"id":"lunar-blue","label":"Étoile 月","uiTheme":"vs-dark","path":"./colors/theme.json"},
            {"id":"unfinished","label":"Broken","uiTheme":"vs","path":"./colors/broken.json"}
        ]}
    }"#).unwrap();
    fs::write(
        package.join("colors/theme.json"),
        r##"{
        "colors":{"editor.background":"#145678","terminal.background":"#265734"}
    }"##,
    )
    .unwrap();
    fs::write(package.join("colors/broken.json"), "{").unwrap();
    fs::create_dir_all(root.join(".vscode")).unwrap();
    fs::write(root.join(".vscode/settings.json"), settings).unwrap();
    let mut app = create(win, root);
    app.store = None;
    app.theme_library = Library::scan(&[extensions]);
    app.reload_editor_settings();
    app
}

#[test]
fn installed_themes_preview_by_id_or_label_and_restore_alias_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let source = r##"{
        "workbench.colorTheme":"Light+",
        "workbench.colorCustomizations":{"[Light+]":{
            "editor.background":"#27b1bd","terminal.background":"#25aacc"
        }}
    }"##;
    let mut app = fixture(&win, &root, source);
    let theme = app.editor_options.theme.clone();
    let terminal = app.current_terminal_theme();
    app.show_editor_theme().unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 6);
    for (i, name) in NAMES.iter().enumerate() {
        assert_eq!(rows[i].label.as_str(), *name);
    }
    assert!(rows[1].active);
    assert_eq!(app.editor_options.theme, theme);
    assert_eq!(app.current_terminal_theme(), terminal);
    app.act(Action::Filter("éTOILE".into())).unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "Étoile 月");
    assert!(rows[0].detail.contains("Studio.sample"));
    assert_eq!(app.editor_options.theme.name(), "lunar-blue");
    assert_ne!(app.current_terminal_theme(), terminal);
    app.act(Action::Filter("Devet Light".into())).unwrap();
    assert_eq!(app.editor_options.theme, theme);
    assert_eq!(app.current_terminal_theme(), terminal);
    app.act(rows[0].action.clone()).unwrap();
    app.act(Action::Filter("LUNAR".into())).unwrap();
    assert_eq!(app.editor_options.theme.name(), "lunar-blue");
    assert!(app.dismiss_editor_theme());
    assert_eq!(app.editor_options.theme, theme);
    assert_eq!(app.current_terminal_theme(), terminal);
    assert_eq!(
        fs::read_to_string(root.join(".vscode/settings.json")).unwrap(),
        source
    );
}

#[test]
fn broken_entries_cannot_be_committed_and_can_be_replaced_even_when_configured() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, "{}");
    let initial = app.editor_options.theme.clone();
    app.show_editor_theme().unwrap();
    let rows = app.ui.choices.get_untracked();
    let broken = rows.iter().find(|row| row.label == "Broken").unwrap();
    assert!(app.act(broken.action.clone()).is_err());
    assert_eq!(app.editor_options.theme, initial);
    assert!(
        app.ui
            .choices
            .get_untracked()
            .iter()
            .any(|row| row.active && row.label == "Broken" && row.detail.contains("Error"))
    );
    assert_eq!(
        fs::read_to_string(root.join(".vscode/settings.json")).unwrap(),
        "{}"
    );
    app.dismiss_editor_theme();
    let source = r#"{
        "window.autoDetectColorScheme":true,
        "workbench.preferredDarkColorTheme":"unfinished",
        "workbench.colorTheme":"Devet High Contrast"
    }"#;
    fs::write(root.join(".vscode/settings.json"), source).unwrap();
    app.reload_editor_settings();
    app.show_editor_theme().unwrap();
    assert_eq!(app.editor_options.theme, initial);
    assert!(app.act(Action::Cmd("choose".into())).is_err());
    app.act(Action::Filter("月".into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    let saved = devet_config::settings::load(&root).unwrap();
    assert_eq!(saved["workbench.preferredDarkColorTheme"], "lunar-blue");
    assert_eq!(saved[KEY], "Devet High Contrast");
    assert_eq!(app.editor_options.theme.name(), "lunar-blue");
}

#[test]
fn a_change_after_preview_rejects_the_stale_selection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root, "{}");
    app.show_editor_theme().unwrap();
    app.act(Action::Filter("lunar".into())).unwrap();
    let old = app.ui.choices.get_untracked()[0].action.clone();
    fs::write(root.join("extensions/sample/colors/theme.json"), "{}").unwrap();
    assert!(app.act(old.clone()).is_err());
    assert_eq!(app.editor_options.theme.name(), "Devet Dark");
    app.replace_theme_library(Library::scan(&[root.join("extensions")]));
    app.show_editor_theme().unwrap();
    app.act(old).unwrap();
    assert_eq!(
        fs::read_to_string(root.join(".vscode/settings.json")).unwrap(),
        "{}"
    );
    assert!(app.dismiss_editor_theme());
}

#[test]
fn icon_preview_cancel_and_jsonc_commit_keep_color_theme_and_an_explicit_null() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let source = r#"{
        // Keep the original color choice
        "workbench.colorTheme":"Devet Light",
        "workbench.iconTheme":"devet-default",
    }"#;
    let mut app = fixture(&win, &root, source);
    let settings = root.join(".vscode/settings.json");
    let original = app.ui.file_icons.get_untracked();
    assert_eq!(original.preset, Preset::Light);
    assert_eq!(original.mode, FileIcons::Builtin);
    app.cmd("workbench.action.selectIconTheme").unwrap();
    app.act(Action::Filter("none".into())).unwrap();
    let previous = app.ui.choices.get_untracked()[0].action.clone();
    app.host_appearance_changed(host_theme::Host {
        dark: false,
        high_contrast: false,
    });
    assert_eq!(app.ui.palette.get_untracked(), ICON_MODE);
    assert_eq!(app.ui.file_icons.get_untracked().mode, FileIcons::None);
    assert_eq!(fs::read_to_string(&settings).unwrap(), source);
    assert!(app.dismiss_editor_theme());
    assert_eq!(app.ui.file_icons.get_untracked(), original);
    app.show_editor_theme().unwrap();
    app.act(previous).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), MODE);
    assert!(app.dismiss_editor_theme());
    app.show_file_icon_theme().unwrap();
    app.act(Action::Filter("none".into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    let saved = fs::read_to_string(&settings).unwrap();
    assert!(saved.contains("// Keep the original color choice"));
    let prefs = devet_config::settings::load(&root).unwrap();
    assert_eq!(prefs.get(ICON_KEY), Some(&Value::Null));
    assert_eq!(prefs[KEY], "Devet Light");
    let win2 = WindowApp::new();
    let mut second = create(&win2, &root);
    assert_eq!(second.ui.file_icons.get_untracked().mode, FileIcons::None);
    second.show_file_icon_theme().unwrap();
    second.act(Action::Filter("devet file".into())).unwrap();
    second.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(
        devet_config::settings::load(&root).unwrap()[ICON_KEY],
        "devet-default"
    );
}
