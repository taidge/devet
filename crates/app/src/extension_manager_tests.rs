use super::*;
use serde_json::json;
use std::{
    fs,
    io::Write,
    time::{Duration, Instant},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn package(root: &Path, name: &str, version: &str) -> PathBuf {
    let path = root.join(format!("{name}-{version}.vsix"));
    let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let metadata = json!({
        "name": name, "publisher": "Fixture", "version": version,
        "engines": {"vscode": "*"}, "displayName": format!("月 {name}"),
        "description": "A local sample", "main": "./inactive.js",
        "contributes": {"themes": [{
            "id": format!("{name}-theme"), "label": format!("{name} Moon"),
            "uiTheme": "vs-dark", "path": "./colors.json"
        }],"iconThemes":[{
            "id":format!("{name}-icons"),"label":format!("{name} Files"), "path":"./icons.json"
        }],"productIconThemes":[
            {"id":format!("{name}-tools"),"label":format!("{name} Toolbar"),"path":"./tools.json"},
            {"id":format!("{name}-alt"),"label":format!("{name} Alternate"),"path":"./tools.json"}
        ]}
    });
    zip.start_file("extension/package.json", options).unwrap();
    zip.write_all(metadata.to_string().as_bytes()).unwrap();
    zip.start_file("extension/colors.json", options).unwrap();
    zip.write_all(br##"{"colors":{"editor.background":"#0F1220"}}"##)
        .unwrap();
    zip.start_file("extension/icons.json", options).unwrap();
    zip.write_all(br#"{"iconDefinitions":{"doc":{"iconPath":"file.svg"}},"file":"doc"}"#)
        .unwrap();
    zip.start_file("extension/file.svg", options).unwrap();
    zip.write_all(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect width="12" height="14" fill="#9a2f51"/></svg>"##).unwrap();
    zip.start_file("extension/tools.json", options).unwrap();
    zip.write_all(
        br#"{"fonts":[{"id":"ui","src":[{"path":"ui.ttf","format":"truetype"}]}],
        "iconDefinitions":{"search":{"fontCharacter":"S"}}}"#,
    )
    .unwrap();
    zip.start_file("extension/ui.ttf", options).unwrap();
    zip.write_all(b"metadata-only font fixture").unwrap();
    zip.start_file("extension/inactive.js", options).unwrap();
    zip.write_all(b"throw Error('Extension code must never run');")
        .unwrap();
    zip.finish().unwrap();
    path
}

fn fixture(win: &WindowApp, root: &Path) -> App {
    let mut app = create(win, root);
    app.store = None;
    app.extension_home = Some(root.join("managed"));
    app
}

fn finish(app: &mut App) {
    let until = Instant::now() + Duration::from_secs(15);
    while app.extensions.pending.is_some() {
        app.poll();
        assert!(Instant::now() < until, "extension worker timeout");
        thread::sleep(Duration::from_millis(5));
    }
}

fn row(app: &App, label: &str) -> Item {
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|item| item.label == label)
        .unwrap_or_else(|| panic!("no {label} in {}", app.ui.palette.get_untracked()))
}

fn click(app: &mut App, label: &str) {
    let action = row(app, label).action;
    app.act(action).unwrap();
}

#[test]
fn multi_install_isolates_failure_filters_and_opens_a_managed_theme_preview() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root);
    let bad = root.join("bad.vsix");
    fs::write(&bad, "invalid archive").unwrap();
    app.install_extensions(vec![
        package(&root, "a", "1.0.0"),
        bad,
        package(&root, "b", "1.0.0"),
    ])
    .unwrap();
    assert!(app.extension_busy());
    assert!(app.cmd("workbench.view.extensions").is_err());
    finish(&mut app);
    assert_eq!(app.extension_store().unwrap().list().unwrap().len(), 2);
    assert!(!row(&app, "Failed · bad.vsix").detail.is_empty());
    let stale = row(&app, "月 a").action;
    app.act(Action::Filter("月 @enabled FIXTURE.B".into()))
        .unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    app.act(stale).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "extensions");
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "extensionDetails");
    assert!(row(&app, "月 b").detail.contains("1.0.0"));
    assert_eq!(row(&app, "A local sample").detail, "Description");
    assert!(row(&app, "Extension code is not run").action != row(&app, "Disable").action);
    assert_eq!(row(&app, "Use Color Theme…").detail, "b-theme");
    click(&mut app, "Use Color Theme…");
    finish(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "editorTheme");
    assert_eq!(app.editor_options.theme.name(), "b-theme");
    assert!(!root.join(".vscode/settings.json").exists());
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(
        devet_config::settings::load(&root).unwrap()["workbench.colorTheme"],
        "b-theme"
    );
}

#[test]
fn enabled_state_update_identity_and_confirmed_removal_are_snapshot_checked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root);
    let store = app.extension_store().unwrap();
    store.install(&package(&root, "x", "1.0.0"), false).unwrap();
    app.cmd("workbench.extensions.action.showEnabledExtensions")
        .unwrap();
    finish(&mut app);
    click(&mut app, "月 x");
    let obsolete = row(&app, "Disable").action;
    app.act(obsolete.clone()).unwrap();
    finish(&mut app);
    app.act(obsolete).unwrap();
    assert!(!store.list().unwrap()[0].enabled);
    assert!(app.theme_library.entries().is_empty());
    app.cmd("workbench.extensions.action.showDisabledExtensions")
        .unwrap();
    finish(&mut app);
    app.act(Action::Filter("@disabled x".into())).unwrap();
    click(&mut app, "月 x");
    assert!(row(&app, "x-theme").detail.contains("Enable"));
    click(&mut app, "Enable");
    finish(&mut app);
    let current = store.list().unwrap().remove(0);
    assert!(current.enabled);
    app.start_extensions(
        Job::Update(current.clone(), package(&root, "other", "2.0.0")),
        None,
    )
    .unwrap();
    finish(&mut app);
    assert_eq!(store.list().unwrap(), vec![current.clone()]);
    assert!(!app.extensions.menu.as_ref().unwrap().errors.is_empty());
    app.start_extensions(Job::Update(current, package(&root, "x", "2.0.0")), None)
        .unwrap();
    finish(&mut app);
    assert!(row(&app, "月 x").detail.contains("2.0.0"));
    click(&mut app, "月 x");
    click(&mut app, "Uninstall…");
    app.act(Action::Filter("Uninstall".into())).unwrap();
    assert!(row(&app, "Cancel").active);
    let old = row(&app, "Uninstall").action;
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "extensionDetails");
    app.act(old).unwrap();
    assert!(!app.extension_busy());
    click(&mut app, "Uninstall…");
    // An independent update between opening the prompt and confirming must survive.
    store.install(&package(&root, "x", "3.0.0"), false).unwrap();
    click(&mut app, "Uninstall");
    finish(&mut app);
    assert_eq!(store.list().unwrap()[0].manifest.version, "3.0.0");
    click(&mut app, "月 x");
    click(&mut app, "Uninstall…");
    click(&mut app, "Uninstall");
    finish(&mut app);
    assert!(store.list().unwrap().is_empty());
    assert!(app.theme_library.entries().is_empty());
}

#[test]
fn cancelled_extension_jobs_cannot_reopen_or_replace_another_picker() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root);
    app.cmd("workbench.view.extensions").unwrap();
    let first = app.extensions.pending.as_ref().unwrap().id;
    app.cmd("dismiss").unwrap();
    app.cmd("workbench.extensions.action.showInstalledExtensions")
        .unwrap();
    app.extensions_complete(Complete {
        id: first,
        listing: Err("obsolete".into()),
        changed: 0,
        errors: Vec::new(),
        theme: None,
    });
    assert!(app.extensions.pending.is_some());
    finish(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "extensions");
    app.install_extensions(Vec::new()).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "extensions");
    let cancelled = AtomicBool::new(true);
    let job = Job::Install(vec![package(&root, "never", "1.0.0")]);
    let outcome = job.run(1, &app.extension_store().unwrap(), &cancelled);
    assert_eq!(outcome.changed, 0);
    assert!(outcome.listing.unwrap().is_empty());
    app.install_extensions(vec![package(&root, "test", "1.0.0")])
        .unwrap();
    app.act(Action::Cmd("dismiss".into())).unwrap();
    assert!(app.extension_busy());
    app.cmd("commands").unwrap();
    finish(&mut app);
    assert!(!app.extension_busy());
    assert_eq!(app.ui.palette.get_untracked(), "commands");
}

#[test]
fn managed_file_icons_follow_extension_state_without_replacing_the_color_theme() {
    use crate::file_icon_ui::Mode;
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root);
    let store = app.extension_store().unwrap();
    let item = store
        .install(&package(&root, "book", "1.2.0"), false)
        .unwrap();
    app.cmd("workbench.view.extensions").unwrap();
    finish(&mut app);
    app.act(Action::Filter("book-icons".into())).unwrap();
    click(&mut app, "月 book");
    click(&mut app, "Use File Icon Theme…");
    finish(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "fileIconTheme");
    assert!(row(&app, "book Files").active);
    assert!(!root.join(".vscode/settings.json").exists());
    app.act(Action::Cmd("choose".into())).unwrap();
    let prefs = devet_config::settings::load(&root).unwrap();
    assert_eq!(prefs["workbench.iconTheme"], "book-icons");
    assert!(!prefs.contains_key("workbench.colorTheme"));
    let mode = |app: &App| app.ui.file_icons.get_untracked().mode;
    assert!(matches!(mode(&app), Mode::Theme(_)));
    store.set_enabled(&item, false).unwrap();
    app.reload_extensions();
    assert_eq!(mode(&app), Mode::Builtin);
    store.set_enabled(&store.list().unwrap()[0], true).unwrap();
    app.reload_extensions();
    assert!(matches!(mode(&app), Mode::Theme(_)));
    store.uninstall(&store.list().unwrap()[0]).unwrap();
    app.reload_extensions();
    assert_eq!(mode(&app), Mode::Builtin);
    assert_eq!(devet_config::settings::load(&root).unwrap(), prefs);
}

#[test]
fn product_theme_selection_from_a_multi_theme_extension_is_owner_checked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, &root);
    let store = app.extension_store().unwrap();
    let installed = store
        .install(&package(&root, "tools", "1.0.0"), false)
        .unwrap();
    app.cmd("workbench.view.extensions").unwrap();
    finish(&mut app);
    app.act(Action::Filter("tools-alt".into())).unwrap();
    click(&mut app, "月 tools");
    click(&mut app, "Use Product Icon Theme · tools-tools");
    finish(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "productIconTheme");
    assert!(row(&app, "tools Toolbar").active);
    assert!(!root.join(".vscode/settings.json").exists());
    app.act(Action::Cmd("choose".into())).unwrap();
    let saved = devet_config::settings::load(&root).unwrap();
    assert_eq!(saved["workbench.productIconTheme"], "tools-tools");
    assert_eq!(saved.len(), 1);
    let selected = |app: &App| {
        app.ui
            .product_icons
            .with_untracked(|style| style.theme.is_some())
    };
    assert!(selected(&app));
    assert!(
        app.preview_extension_theme(
            "other.owner",
            &installed.directory,
            "tools-alt",
            ThemeKind::ProductIcon
        )
        .is_err()
    );
    store.set_enabled(&installed, false).unwrap();
    app.reload_extensions();
    assert!(!selected(&app));
    store.set_enabled(&store.list().unwrap()[0], true).unwrap();
    app.reload_extensions();
    assert!(selected(&app));
    store.uninstall(&store.list().unwrap()[0]).unwrap();
    app.reload_extensions();
    assert!(!selected(&app));
    assert_eq!(devet_config::settings::load(&root).unwrap(), saved);
}
