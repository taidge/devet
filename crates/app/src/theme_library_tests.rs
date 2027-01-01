use super::*;
use serde_json::json;
use std::{
    fs,
    time::{Duration, Instant},
};

fn package(root: &Path) {
    fs::create_dir_all(root.join("themes")).unwrap();
    fs::write(root.join("package.json"),r#"{
        "name":"sky","publisher":"studio","version":"1.0.0",
        "contributes":{"themes":[{"id":"sky.cyan","label":"Cyan","uiTheme":"vs","path":"themes/sky.json"}]}
    }"#).unwrap();
    fs::write(root.join("themes/sky.json"), r#"{"include":"base.json"}"#).unwrap();
    write_base(root, "#123456");
}
fn write_base(root: &Path, background: &str) {
    fs::write(
        root.join("themes/base.json"),
        json!({"colors":{
            "editor.background":"#abcdef","sideBar.background":background,
            "panel.background":background,"terminal.ansiRed":"#871236"
        }})
        .to_string(),
    )
    .unwrap();
}

fn workspace(root: &Path) {
    fs::create_dir_all(root.join(".vscode")).unwrap();
    fs::write(
        root.join(".vscode/settings.json"),
        r#"{
        "window.autoDetectColorScheme":true,
        "workbench.preferredLightColorTheme":"sky.cyan"
    }"#,
    )
    .unwrap();
}
const LIGHT: host_theme::Host = host_theme::Host {
    dark: false,
    high_contrast: false,
};

#[test]
fn snapshot_updates_preserve_last_good_theme_and_reject_stale_clicks() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("addons");
    let package_root = dir.join("studio.sky");
    package(&package_root);
    workspace(tmp.path());
    let library = Library::scan(&[dir]);
    let win = WindowApp::new();
    let mut app = create_with_themes(&win, tmp.path(), library.clone(), LIGHT);
    app.open_terminal_settings();
    let get = |app: &App| app.current_terminal_theme().panel.background;
    assert_eq!(get(&app), [18, 52, 86]);
    assert_eq!(
        app.current_terminal_theme().panel.ansi[1],
        [0x87, 0x12, 0x36]
    );
    assert_eq!(
        app.current_terminal_theme().editor.background,
        [0xab, 0xcd, 0xef]
    );
    assert_eq!(app.editor_options.theme.name(), "sky.cyan");
    assert!(!app.editor_options.theme.semantic_enabled());
    assert!(library.validate("sky.cyan").is_ok());
    assert!(library.refresh().is_none());
    app.show_editor_theme().unwrap();
    app.act(Action::Filter("Devet Dark".into())).unwrap();
    let stale = app.ui.choices.get_untracked()[0].action.clone();
    fs::write(package_root.join("themes/base.json"), "{").unwrap();
    assert!(library.validate("sky.cyan").is_err());
    let invalid = library.refresh().unwrap();
    app.replace_theme_library(invalid.clone());
    app.act(stale).unwrap();
    assert_eq!(app.editor_options.theme.name(), "sky.cyan");
    assert_eq!(get(&app), [18, 52, 86]);
    write_base(&package_root, "#4174ac");
    app.replace_theme_library(invalid.refresh().unwrap());
    assert_eq!(get(&app), [0x41, 0x74, 0xac]);
    assert_eq!(
        app.editor_options.theme.ui("sideBar.background"),
        Some([0x41, 0x74, 0xac, 255])
    );
    app.host_appearance_changed(Default::default());
    assert_eq!(app.editor_options.theme.name(), "Devet Dark");
    app.host_appearance_changed(LIGHT);
    assert_eq!(get(&app), [0x41, 0x74, 0xac]);
    assert_eq!(
        devet_config::settings::load(tmp.path()).unwrap()["workbench.preferredLightColorTheme"],
        "sky.cyan"
    );
}

#[test]
fn real_monitor_follows_manifest_and_include_changes_without_restarting_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("addons");
    fs::create_dir(&dir).unwrap();
    workspace(root);
    let win = WindowApp::new();
    let library = Library::scan(std::slice::from_ref(&dir));
    let mut app = create_with_themes(&win, root, library.clone(), LIGHT);
    let _monitor = Monitor::start(library, app.bus.clone()).unwrap();
    let wait = |app: &mut App, bg: Option<[u8; 3]>| {
        let start = Instant::now();
        loop {
            app.poll();
            if match bg {
                None => app.theme_library.entries().is_empty(),
                Some(color) => app.current_terminal_theme().panel.background == color,
            } {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "Expected {bg:?}, found {:?}",
                app.theme_library.entries()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let ext = dir.join("studio.sky");
    package(&ext);
    wait(&mut app, Some([18, 52, 86]));
    write_base(&ext, "#002244");
    wait(&mut app, Some([0, 34, 68]));
    fs::remove_file(ext.join("package.json")).unwrap();
    wait(&mut app, None);
    assert_eq!(app.editor_options.theme.name(), "Devet Dark");
}

#[test]
fn managed_registration_masks_external_copies_and_monitor_reloads_another_process() {
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let manual = root.join("read-only");
    package(&manual);
    workspace(root);
    let home = root.join("profile");
    let path = root.join("Cyan.vsix");
    let mut archive = ZipWriter::new(fs::File::create(&path).unwrap());
    for (filename, content) in [
        (
            "extension/package.json",
            fs::read(manual.join("package.json")).unwrap(),
        ),
        (
            "extension/themes/sky.json",
            br##"{"colors":{"panel.background":"#431259"}}"##.to_vec(),
        ),
    ] {
        archive
            .start_file(filename, SimpleFileOptions::default())
            .unwrap();
        archive.write_all(&content).unwrap();
    }
    archive.finish().unwrap();
    let win = WindowApp::new();
    let initial = Library::load(std::slice::from_ref(&manual), Some(home.clone())).unwrap();
    let mut app = create_with_themes(&win, root, initial.clone(), LIGHT);
    app.open_terminal_settings();
    let get = |app: &App| app.current_terminal_theme().panel.background;
    assert_eq!(get(&app), [18, 52, 86]);
    let store = Store::new(home);
    let _watch = Monitor::start(initial.clone(), app.bus.clone()).unwrap();
    let installed = store.install(&path, false).unwrap();
    let deadline = Instant::now() + Duration::from_secs(14);
    while get(&app) != [0x43, 0x12, 0x59] {
        assert!(
            Instant::now() < deadline,
            "registry notification not received"
        );
        std::thread::sleep(Duration::from_millis(25));
        app.poll();
    }
    let live = app.theme_library.clone();
    assert!(live.validate("sky.cyan").is_ok());
    let disabled = store.set_enabled(&installed, false).unwrap();
    assert!(live.validate("sky.cyan").is_err());
    app.reload_extensions();
    assert!(app.theme_library.entries().is_empty());
    app.received_theme_library(initial, live);
    assert!(app.theme_library.entries().is_empty());
    let enabled = store.set_enabled(&disabled, true).unwrap();
    app.reload_extensions();
    assert_eq!(get(&app), [0x43, 0x12, 0x59]);
    store.uninstall(&enabled).unwrap();
    app.reload_extensions();
    assert_eq!(get(&app), [18, 52, 86]);
    assert!(manual.join("package.json").is_file());
}

#[test]
fn icon_monitor_reloads_image_bytes_rejects_stale_preview_and_recovers_from_broken_json() {
    use crate::file_icon_ui::Mode;
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let package = root.join("icons");
    fs::create_dir_all(package.join("media")).unwrap();
    fs::write(
        package.join("package.json"),
        r#"{
        "publisher":"studio","name":"toolbox","version":"1.0.0",
        "contributes":{"iconThemes":[{"id":"vs-seti","label":"Local Set","path":"map.json"}]}
    }"#,
    )
    .unwrap();
    let map = r#"{"iconDefinitions":{"main":{"iconPath":"./media/art.svg"}},"file":"main"}"#;
    fs::write(package.join("map.json"), map).unwrap();
    let image = |color: &str| {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="{color}"/></svg>"#
        )
    };
    let path = package.join("media/art.svg");
    fs::write(&path, image("red")).unwrap();
    let library = Library::scan(&[package.clone()]);
    let win = WindowApp::new();
    let mut app = create_with_themes(&win, &root, library.clone(), LIGHT);
    let read = |app: &App| {
        let style = app.ui.file_icons.get_untracked();
        let Mode::Theme(theme) = style.mode else {
            panic!("expected an installed theme")
        };
        let icon = theme
            .file(Path::new("doc.md"), "markdown", style.preset)
            .unwrap();
        icon.image.clone().unwrap()
    };
    assert_eq!(read(&app).as_ref(), image("red").as_bytes());
    app.show_file_icon_theme().unwrap();
    let old = app
        .ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|row| row.label == "Local Set")
        .unwrap()
        .action;
    fs::write(&path, image("blue")).unwrap();
    assert!(app.act(old).is_err());
    assert!(!root.join(".vscode/settings.json").exists());
    let _monitor = Monitor::start(library.clone(), app.bus.clone()).unwrap();
    let advance = |app: &mut App| {
        let previous = app.theme_library.clone();
        let start = Instant::now();
        while app.theme_library.same(&previous) {
            app.poll();
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "icon update timeout"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    advance(&mut app);
    assert_eq!(read(&app).as_ref(), image("blue").as_bytes());
    fs::write(package.join("map.json"), "{").unwrap();
    advance(&mut app);
    assert_eq!(read(&app).as_ref(), image("blue").as_bytes());
    fs::write(&path, image("green")).unwrap();
    fs::write(package.join("map.json"), map).unwrap();
    advance(&mut app);
    assert_eq!(read(&app).as_ref(), image("green").as_bytes());
}
