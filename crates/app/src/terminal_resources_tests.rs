//! Directory selection, launch review, and isolated external terminal probes.
use super::*;
use std::fs;

fn settings(root: &Path, value: serde_json::Value) {
    let dir = root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), value.to_string()).unwrap();
}

#[test]
fn project_settings_cannot_supply_a_native_program_when_user_settings_are_missing_or_invalid() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("workspace");
    let key = if cfg!(windows) {
        "terminal.external.windowsExec"
    } else if cfg!(target_os = "macos") {
        "terminal.external.osxExec"
    } else {
        "terminal.external.linuxExec"
    };
    settings(&root, serde_json::json!({(key): "project-only"}));
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.user_settings = None;
    assert_eq!(app.external_terminal_program().unwrap(), None);
    let user = tmp.path().join("settings.json");
    app.user_settings = Some(user.clone());
    for value in [serde_json::json!(false), serde_json::json!("invalid\nname")] {
        fs::write(&user, serde_json::json!({(key): value}).to_string()).unwrap();
        assert!(app.external_terminal_program().is_err());
    }
    fs::write(&user, "{}").unwrap();
    assert_eq!(app.external_terminal_program().unwrap(), None);
}

fn explorer(app: &mut App, path: &Path, command: &str) -> Action {
    app.act(Action::File(FileAction::Menu(path.to_owned())))
        .unwrap();
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|row| {
            matches!(&row.action, Action::File(FileAction::Request(cmd, file))
                if cmd == command && file == path)
        })
        .unwrap_or_else(|| panic!("missing {command} for {}", path.display()))
        .action
}

// Select the second directory first. The context menu belongs to the first
// directory, which must neither replace the selection nor become its head.
fn batch_menu(app: &mut App, first: &Path, second: &Path, cmd: &str) -> Action {
    app.cmd("collapse").unwrap();
    for dir in [first, second] {
        app.act(Action::Toggle(dir.to_owned())).unwrap();
    }
    app.tree();
    for (path, toggle) in [
        (second.join("probe.txt"), false),
        (first.to_owned(), true),
        (second.to_owned(), true),
        (first.join("probe.txt"), true),
    ] {
        app.act(Action::File(FileAction::Click(path, toggle, false)))
            .unwrap();
    }
    app.act(Action::File(FileAction::Menu(first.to_owned())))
        .unwrap();
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|item| {
            matches!(&item.action,
                Action::File(FileAction::Batch(name, _)) if name == cmd
            )
        })
        .unwrap_or_else(|| panic!("missing batch action {cmd}"))
        .action
}

fn review(app: &App, folders: &[&Path]) -> u64 {
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    assert_eq!(app.choice, 0);
    let shown = app.ui.review.get_untracked().replace('\\', "/");
    for folder in folders {
        assert!(
            shown.contains(&folder.display().to_string().replace('\\', "/")),
            "{shown}"
        );
    }
    assert!(app.bottom.tabs.is_empty());
    app.review_id
}

// The command does not include the marker, so input echo alone cannot pass.
fn check_shell(app: &mut App, folder: &Path, marker: &str) {
    assert!(app.terminal_panel_visible());
    let tab = app.bottom.current().unwrap();
    assert!(!tab.in_editor);
    assert_eq!(tab.launch_dir, folder);
    assert_eq!(tab.root, app.root);
    assert_eq!(app.bottom.side(), 0);
    history_tests::wait_prompt(app, 0);
    app.term_write(if cfg!(windows) {
        b"Get-Content -LiteralPath probe.txt\r"
    } else {
        b"cat ./probe.txt\r"
    });
    history_tests::wait(app, 0, marker, |frame| {
        frame.lines.iter().any(|line| {
            line.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
                .trim()
                == marker
        })
    });
}

#[test]
#[ignore = "starts two real PTYs from one approved multi-selection"]
fn explorer_batch_approves_and_opens_distinct_directories_in_selection_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = root.join("a one");
    let b = root.join("b 二 & three");
    let targets = [(&b, "PROBE_B"), (&a, "PROBE_A")];
    for (path, marker) in targets {
        fs::create_dir(path).unwrap();
        fs::write(path.join("probe.txt"), marker).unwrap();
    }
    fs::create_dir(root.join("fallback")).unwrap();
    settings(
        &root,
        serde_json::json!({
            "terminal.integrated.cwd": "${workspaceFolder}/fallback",
            "terminal.integrated.defaultLocation": "editor",
        }),
    );
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let action = batch_menu(&mut app, &a, &b, "openInIntegratedTerminal");
    app.act(action).unwrap();
    let ticket = review(&app, &[&b, &a]);
    let shown = app.ui.review.get_untracked();
    assert!(shown.contains("2 terminals"));
    assert!(shown.find("b 二 & three").unwrap() < shown.find("a one").unwrap());
    app.finish_review(ticket, true).unwrap();
    assert_eq!(app.bottom.tabs.len(), targets.len());
    assert!(app.terminal_editor_id().is_none());
    for (index, (dir, marker)) in targets.into_iter().enumerate() {
        let id = app.bottom.tabs[index].id;
        app.cmd(&format!("termSelect:{id}")).unwrap();
        check_shell(&mut app, dir, marker);
    }
    app.kill_term();
    app.kill_term();
}

#[test]
#[ignore = "starts two real shell PTYs in temporary resource folders"]
fn files_and_directories_open_one_panel_per_existing_parent_in_resource_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = root.join("代码 & test's (one) $x");
    let b = root.join("two words");
    let missing = root.join("no such file");
    let targets = [(&a, "FIRST_TARGET"), (&b, "SECOND_TARGET")];
    for (dir, marker) in targets {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("probe.txt"), marker).unwrap();
    }
    settings(
        &root,
        serde_json::json!({"terminal.integrated.defaultLocation": "editor"}),
    );
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    assert!(
        app.open_resource_terminals(vec![missing.clone()], true)
            .is_err()
    );
    assert!(app.bottom.tabs.is_empty());
    app.open_resource_terminals(
        vec![
            a.join("probe.txt"),
            missing,
            b.clone(),
            a.clone(),
            b.join("probe.txt"),
        ],
        true,
    )
    .unwrap();
    assert_eq!(app.bottom.tabs.len(), 2);
    assert!(app.terminal_editor_id().is_none());
    for (index, (path, marker)) in targets.into_iter().enumerate() {
        let id = app.bottom.tabs[index].id;
        app.cmd(&format!("termSelect:{id}")).unwrap();
        check_shell(&mut app, path, marker);
    }
    app.kill_term();
    app.kill_term();
}

#[test]
#[ignore = "starts a real shell PTY after a workspace launch approval"]
fn resource_review_covers_all_targets_and_explorer_overrides_configured_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = root.join("explorer folder");
    let b = root.join("second folder");
    for dir in [&a, &b, &root.join("configured")] {
        fs::create_dir(dir).unwrap();
    }
    let file = a.join("probe.txt");
    fs::write(&file, "FROM_EXPLORER").unwrap();
    let configure = |value: &str| {
        let platform = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        };
        settings(
            &root,
            serde_json::json!({
                "terminal.integrated.cwd": "${workspaceFolder}/configured",
                (format!("terminal.integrated.env.{platform}")): {"RESOURCE_TEST": value},
            }),
        );
    };
    configure("private-approval-value");
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let batch = vec![file.clone(), b.clone(), a.clone()];
    app.open_resource_terminals(batch.clone(), true).unwrap();
    let cancelled = review(&app, &[&a, &b]);
    assert!(
        !app.ui
            .review
            .get_untracked()
            .contains("private-approval-value")
    );
    app.finish_review(cancelled, false).unwrap();
    app.finish_review(cancelled, true).unwrap();
    assert!(app.bottom.tabs.is_empty());

    app.open_resource_terminals(batch.clone(), true).unwrap();
    let stale = review(&app, &[&a, &b]);
    configure("replacement");
    assert!(app.finish_review(stale, true).is_err());
    assert!(app.bottom.tabs.is_empty());

    // Revalidate the complete batch before launching even the first shell.
    app.open_resource_terminals(batch, true).unwrap();
    let stale = review(&app, &[&a, &b]);
    fs::remove_dir(&b).unwrap();
    assert!(app.finish_review(stale, true).is_err());
    assert!(app.bottom.tabs.is_empty());

    let action = explorer(&mut app, &file, "openInIntegratedTerminal");
    app.act(action).unwrap();
    let approved = review(&app, &[&a]);
    app.finish_review(approved, true).unwrap();
    assert_eq!(app.bottom.tabs.len(), 1);
    check_shell(&mut app, &a, "FROM_EXPLORER");
    app.kill_term();
}

fn repository_menu(app: &mut App, epoch: u64, root: &Path) -> Action {
    app.act(Action::RepositoryTerminal(epoch, root.to_owned(), None))
        .unwrap();
    let rows = app.ui.choices.get_untracked();
    assert!(rows.iter().any(|row| matches!(
        &row.action, Action::RepositoryTerminal(e, path, Some(false)) if *e == epoch && path == root
    )));
    rows.into_iter()
        .find(|row| matches!(
            &row.action, Action::RepositoryTerminal(e, path, Some(true)) if *e == epoch && path == root
        ))
        .unwrap()
        .action
}

#[test]
#[ignore = "creates two local Git repositories and a real shell PTY"]
fn repository_menu_keeps_its_own_directory_and_rejects_stale_repository_epochs() {
    use crate::app::scm::repository_tests::{choose, init, settle};

    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = init(&root.join("a/tools"), "a");
    let b = init(&root.join("b/tools"), "b");
    fs::write(a.join("probe.txt"), "TOOLS_A").unwrap();
    fs::write(b.join("probe.txt"), "TOOLS_B").unwrap();
    settings(
        &root,
        serde_json::json!({"terminal.sourceControlRepositoriesKind": "both"}),
    );
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("scm").unwrap();
    settle(&mut app);
    let (epoch, first) = app.terminal_repository().unwrap();
    let other = if first == a { &b } else { &a };
    let stale = repository_menu(&mut app, epoch, &first);
    app.cmd("dismiss").unwrap();
    choose(&mut app, other);
    let (current, selected) = app.terminal_repository().unwrap();
    assert_ne!(current, epoch);
    assert_eq!(&selected, other);
    assert!(app.act(stale).is_err());
    assert!(app.bottom.tabs.is_empty());
    let action = repository_menu(&mut app, current, &first);
    app.act(action).unwrap();
    assert_eq!(app.terminal_repository().unwrap().1, selected);
    check_shell(
        &mut app,
        &first,
        if first == a { "TOOLS_A" } else { "TOOLS_B" },
    );
    app.kill_term();
}

// macOS launches bundles through /usr/bin/open. Do not invoke a real desktop
// launcher in this test. On Windows and Linux a standalone probe can exercise
// the complete configured-program path, including launcher-specific arguments.
#[cfg(any(windows, target_os = "linux"))]
mod external {
    use super::*;
    use std::time::{Duration, Instant};

    const PROBE: &str = r#"
fn main() {
    use std::{env, fs};
    let exe = env::current_exe().unwrap();
    let output = exe.parent().unwrap();
    let mut report = env::current_dir().unwrap().into_os_string().into_string().unwrap();
    for arg in env::args().skip(1) {
        report.push('\n');
        report.push_str(&arg);
    }
    let pid = std::process::id();
    let pending = output.join(format!("probe-{pid}.pending"));
    fs::write(&pending, report).unwrap();
    fs::rename(pending, output.join(format!("probe-{pid}.ready"))).unwrap();
}
"#;

    fn compile_probe(local: &Path) -> PathBuf {
        fs::create_dir_all(local).unwrap();
        let exe = local.join(if cfg!(windows) { "wt.exe" } else { "ghostty" });
        fs::write(local.join("probe.rs"), PROBE).unwrap();
        let result = std::process::Command::new("rustc")
            .current_dir(local)
            .args(["--edition=2021", "probe.rs", "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        exe
    }

    fn expect_launch(app: &mut App, exe: &Path, cwd: &Path, action: Action) {
        expect_launches(app, exe, &[cwd], action);
    }

    fn reports(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "ready"))
            .collect()
    }

    fn expect_launches(app: &mut App, exe: &Path, targets: &[&Path], action: Action) {
        assert!(exe.is_absolute() && exe.is_file());
        assert_eq!(
            app.external_terminal_program().unwrap().as_deref(),
            Some(exe.to_str().unwrap())
        );
        let dir = exe.parent().unwrap();
        assert!(reports(dir).is_empty());
        app.act(action).unwrap();
        let start = Instant::now();
        let expected_status = if targets.len() == 1 {
            "Opened external terminal".to_owned()
        } else {
            format!("Opened {} external terminals", targets.len())
        };
        let mut launched = false;
        let ready = loop {
            app.poll();
            launched |= app.ui.status.get_untracked() == expected_status;
            let files = reports(dir);
            if launched && files.len() >= targets.len() {
                break files;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "probe failed for {targets:?}: {files:?}, status {}",
                app.ui.status.get_untracked()
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        // The launcher issues requests in order, but child completion order
        // is arbitrary. Account for every process, including any duplicates.
        let mut actual = Vec::new();
        for file in ready {
            let report = fs::read_to_string(&file).unwrap();
            fs::remove_file(file).unwrap();
            let (path, args) = report.split_once('\n').expect("missing launcher arguments");
            let cwd = dunce::canonicalize(path).unwrap();
            #[cfg(windows)]
            assert_eq!(args, "-d\n.");
            #[cfg(target_os = "linux")]
            assert_eq!(args, format!("--working-directory={}", cwd.display()));
            actual.push(cwd);
        }
        actual.sort();
        let mut expected = targets.iter().map(|p| p.to_path_buf()).collect::<Vec<_>>();
        expected.sort();
        assert_eq!(actual, expected);
        assert!(app.bottom.tabs.is_empty() && app.review.is_none());
    }

    #[test]
    #[ignore = "compiles and runs an isolated cwd/argv probe instead of an external terminal"]
    fn only_user_settings_can_choose_the_program_and_each_entry_uses_its_own_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let top = dunce::canonicalize(tmp.path()).unwrap();
        let root = top.join("workspace");
        let folder = root.join("file's parent & 目录 ($x)");
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("active.txt");
        fs::write(&file, "active document").unwrap();
        let local = top.join("local settings");
        let exe = compile_probe(&local);
        let key = if cfg!(windows) {
            "terminal.external.windowsExec"
        } else {
            "terminal.external.linuxExec"
        };
        let user = local.join("settings.json");
        fs::write(&user, serde_json::json!({(key): exe}).to_string()).unwrap();

        // Even the untrusted alternative is a copy of the same harmless probe.
        // It would report to the wrong directory if a project could override it.
        let untrusted = root.join(exe.file_name().unwrap());
        fs::copy(&exe, &untrusted).unwrap();
        settings(
            &root,
            serde_json::json!({
                (key): untrusted,
                "terminal.explorerKind": "both",
                "terminal.integrated.cwd": folder,
            }),
        );
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.user_settings = Some(user);
        app.open(file, None).unwrap();
        expect_launch(
            &mut app,
            &exe,
            &folder,
            Action::Cmd("openInTerminal".into()),
        );
        expect_launch(
            &mut app,
            &exe,
            &root,
            Action::Cmd("workbench.action.terminal.openNativeConsole".into()),
        );
        let action = explorer(&mut app, &root, "openInTerminal");
        expect_launch(&mut app, &exe, &root, action);
        assert!(reports(&root).is_empty());
    }

    #[test]
    #[ignore = "checks concurrent multi-selection launches with temporary cwd/argv probes"]
    fn explorer_batch_launches_an_external_probe_once_per_distinct_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let top = dunce::canonicalize(tmp.path()).unwrap();
        let root = top.join("workspace");
        let a = root.join("a one");
        let b = root.join("b + 二 ' & (three)");
        for path in [&a, &b] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("probe.txt"), "temporary").unwrap();
        }
        settings(&root, serde_json::json!({"terminal.explorerKind": "both"}));
        let local = top.join("user settings");
        let exe = compile_probe(&local);
        let key = if cfg!(windows) {
            "terminal.external.windowsExec"
        } else {
            "terminal.external.linuxExec"
        };
        let user = local.join("settings.json");
        fs::write(&user, serde_json::json!({(key): exe}).to_string()).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.user_settings = Some(user);
        let action = batch_menu(&mut app, &a, &b, "openInTerminal");
        expect_launches(&mut app, &exe, &[&b, &a], action);
    }
}
