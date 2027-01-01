use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};

const SOURCE: &str = r##"{
    // Preserve independent color and file settings.
    "workbench.iconTheme":null,
    "workbench.colorTheme":"Devet Light",
    "workbench.colorCustomizations":{"activityBar.foreground":"#eca419"},
    "workbench.productIconTheme":"studio-actions",
}"##;
const THEME: &str = r#"{
    "fonts":[{"id":"studio","src":[{"path":"./face.ttf","format":"truetype"}]}],
    "iconDefinitions":{"explorer-view-icon":{"fontCharacter":"L"}}
}"#;

fn fixture(win: &WindowApp, root: &Path) -> App {
    let dir = root.join("addons/studio");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(root.join(".vscode")).unwrap();
    fs::write(root.join(".vscode/settings.json"), SOURCE).unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{
        "publisher":"studio","name":"tools","version":"2.0.0",
        "contributes":{"productIconThemes":[
            {"id":"studio-actions","label":"Workbench Tools","path":"actions.json"},
            {"id":"broken","label":"Damaged","path":"bad.json"}
        ],"icons":{"sample-alias":{"description":"Example","default":"explorer-view-icon"}}}
    }"#,
    )
    .unwrap();
    fs::write(dir.join("actions.json"), THEME).unwrap();
    fs::write(dir.join("bad.json"), "{").unwrap();
    fs::write(dir.join("face.ttf"), b"first").unwrap();
    let library = Library::scan(&[root.join("addons")]);
    let mut app = create_with_themes(win, root, library, Default::default());
    app.store = None;
    app
}
fn current(app: &App) -> Arc<ProductTheme> {
    app.ui
        .product_icons
        .with_untracked(|style| style.theme.clone().unwrap())
}

#[test]
fn product_preview_cancel_and_default_commit_are_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root);
    let original = current(&app);
    assert!(original.definitions.contains_key("explorer-view-icon"));
    assert_eq!(
        app.ui.product_icons.get_untracked().activity,
        [236, 164, 25, 255]
    );
    let color = app.editor_options.theme.clone();
    let files = app.ui.file_icons.get_untracked();
    let path = root.join(".vscode/settings.json");
    app.cmd("workbench.action.selectProductIconTheme").unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows[0].label, "Default");
    assert_eq!(rows[1].label, "Damaged");
    assert_eq!(rows[2].label, "Workbench Tools");
    assert!(rows[2].active);
    app.act(Action::Filter("Default".into())).unwrap();
    assert!(current(&app).definitions.is_empty());
    assert_eq!(current(&app).aliases["sample-alias"], "explorer-view-icon");
    assert_eq!(fs::read_to_string(&path).unwrap(), SOURCE);
    app.act(rows[2].action.clone()).unwrap();
    assert!(app.dismiss_editor_theme());
    assert!(Arc::ptr_eq(&current(&app), &original));
    app.show_product_icon_theme().unwrap();
    app.act(Action::Filter("Damaged".into())).unwrap();
    assert!(app.ui.choices.get_untracked()[0].detail.contains("Error"));
    assert!(
        app.act(app.ui.choices.get_untracked()[0].action.clone())
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), SOURCE);
    app.act(Action::Filter("Default".into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("// Preserve independent"));
    let prefs = devet_config::settings::load(&root).unwrap();
    assert_eq!(prefs[PRODUCT_KEY], "Default");
    assert_eq!(prefs.get(ICON_KEY), Some(&Value::Null));
    assert_eq!(app.editor_options.theme, color);
    assert_eq!(app.ui.file_icons.get_untracked(), files);
    assert!(current(&app).definitions.is_empty());
    app.show_product_icon_theme().unwrap();
    app.act(Action::Filter("STUDIO-ACTIONS".into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(
        devet_config::settings::load(&root).unwrap()[PRODUCT_KEY],
        "studio-actions"
    );
    assert_eq!(current(&app).definitions, original.definitions);
}

#[test]
fn product_monitor_follows_fonts_rejects_stale_clicks_and_recovers_from_broken_theme() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root);
    let face = root.join("addons/studio/face.ttf");
    let doc = root.join("addons/studio/actions.json");
    app.show_product_icon_theme().unwrap();
    let action = app.ui.choices.get_untracked()[2].action.clone();
    fs::write(&face, b"second").unwrap();
    assert!(app.act(action).is_err());
    assert_eq!(
        fs::read_to_string(root.join(".vscode/settings.json")).unwrap(),
        SOURCE
    );
    let _monitor =
        theme_library::Monitor::start(app.theme_library.clone(), app.bus.clone()).unwrap();
    let advance = |app: &mut App| {
        let previous = app.theme_library.clone();
        let start = Instant::now();
        while app.theme_library.same(&previous) {
            app.poll();
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "product icon update timeout"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    advance(&mut app);
    assert_eq!(current(&app).fonts[0][0].as_ref(), b"second");
    assert_eq!(app.ui.palette.get_untracked(), "");
    fs::write(&doc, "{").unwrap();
    advance(&mut app);
    assert_eq!(current(&app).fonts[0][0].as_ref(), b"second");
    fs::write(&doc, THEME.replace("\"L\"", "\"M\"")).unwrap();
    advance(&mut app);
    assert_eq!(
        current(&app).definitions["explorer-view-icon"].character,
        'M'
    );
    fs::remove_file(root.join("addons/studio/package.json")).unwrap();
    advance(&mut app);
    assert!(app.ui.product_icons.get_untracked().theme.is_none());
    assert_eq!(
        fs::read_to_string(root.join(".vscode/settings.json")).unwrap(),
        SOURCE
    );
}
