//! Profile selection must never launch project commands until the exact
//! configuration displayed for the chosen workspace has been approved.
use super::*;
use std::fs;

const AMBER: &str = "Project Amber";
const BLUE: &str = "Project Blue";

fn settings(root: &Path, blue_value: &str) -> PathBuf {
    #[cfg(windows)]
    let (platform, path, args) = (
        "windows",
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        vec!["-NoLogo", "-NoProfile"],
    );
    #[cfg(unix)]
    let (platform, path, args) = (
        if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        },
        PathBuf::from("/bin/sh"),
        vec!["-i"],
    );
    let settings = serde_json::json!({
        (format!("terminal.integrated.profiles.{platform}")): {
            (AMBER): {
                "path": path,
                "args": args,
                "env": {"DEVET_TEST_PROFILE": "amber", "OS": null}
            },
            (BLUE): {
                "path": path,
                "args": args,
                "env": {"DEVET_TEST_PROFILE": blue_value}
            }
        },
        (format!("terminal.integrated.defaultProfile.{platform}")): BLUE
    });
    let file = root.join(".vscode/settings.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, settings.to_string()).unwrap();
    file
}

fn pick(app: &mut App, command: &str, name: &str) -> Action {
    app.cmd(command).unwrap();
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|row| row.label.contains(name) && matches!(row.action, Action::TerminalProfile(..)))
        .unwrap_or_else(|| panic!("missing {name} in {command}"))
        .action
}

fn review(app: &App, name: &str) -> u64 {
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    assert!(app.ui.review.get_untracked().contains(name));
    assert_eq!(app.choice, 0);
    assert!(app.ui.choices.get_untracked()[0].action == Action::Review(app.review_id, false));
    app.review_id
}

#[test]
fn restore_only_remembers_the_name_and_reloads_the_workspace_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    settings(root, "initial");
    let store = devet_storage::Store::at(root.join("sessions"));
    let win = WindowApp::new();
    let mut app = create(&win, root);
    app.store = Some(store.clone());
    prefer_amber(&mut app);
    app.remember_checked().unwrap();
    let saved = store.load(root).unwrap();
    assert_eq!(saved.terminal_profile.as_deref(), Some(AMBER));
    assert!(
        !serde_json::to_string(&saved)
            .unwrap()
            .contains("DEVET_TEST_PROFILE")
    );
    let win2 = WindowApp::new();
    let mut restored = create(&win2, root);
    restored.store = Some(store);
    restored.restore(false);
    assert!(restored.bottom.tabs.is_empty() && restored.review.is_none());
    assert_eq!(
        restored.preferred_terminal_profile().as_deref(),
        Some(AMBER)
    );
    restored.cmd("termFind").unwrap();
    let id = review(&restored, AMBER);
    restored.finish_review(id, false).unwrap();
    assert!(restored.bottom.tabs.is_empty());
    restored.open_terminal_settings();
    assert!(restored.preferred_terminal_profile().is_none());
}

fn prefer_amber(app: &mut App) {
    let action = pick(app, "termProfileDefault", AMBER);
    app.act(action).unwrap();
    assert_eq!(app.bottom.profiles.preferred.as_deref(), Some(AMBER));
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
}

#[test]
fn default_is_local_and_canceled_or_changed_launches_do_not_create_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let file = settings(dir.path(), "blue");
    let original = fs::read(&file).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let stale = pick(&mut app, "termProfileNew", BLUE);
    app.cmd("dismiss").unwrap();
    let fresh = pick(&mut app, "termProfileNew", AMBER);
    app.act(stale).unwrap();
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
    app.act(fresh).unwrap();
    let canceled = review(&app, AMBER);
    app.finish_review(canceled, false).unwrap();
    assert!(app.bottom.tabs.is_empty());

    prefer_amber(&mut app);
    app.cmd("newTerm").unwrap();
    let selected = review(&app, AMBER);
    assert_ne!(canceled, selected);
    app.finish_review(canceled, true).unwrap();
    assert_eq!(review(&app, AMBER), selected);
    assert!(app.bottom.tabs.is_empty());
    app.finish_review(selected, false).unwrap();

    // Reset discards the local preference, exposing the workspace default.
    app.cmd("termProfileDefault").unwrap();
    let reset = app
        .ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|row| matches!(row.action, Action::TerminalProfile(_, usize::MAX)))
        .unwrap()
        .action;
    app.act(reset).unwrap();
    assert!(app.bottom.profiles.preferred.is_none());
    assert_eq!(fs::read(file).unwrap(), original);
    app.cmd("newTerm").unwrap();
    let changed = review(&app, BLUE);
    // No settings reload: confirmation must independently re-read the file.
    settings(dir.path(), "replaced");
    assert!(app.finish_review(changed, true).is_err());
    assert!(app.bottom.tabs.is_empty());
}

#[cfg(windows)]
fn check_shell(app: &mut App, side: usize, name: &str, value: &str, has_os: bool) {
    assert!(app.review.is_none());
    history_tests::wait_prompt(app, side);
    let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
    let profile = tab.profile.as_ref().unwrap();
    assert_eq!(profile.name, name);
    assert!(profile.configured);
    assert_eq!(profile.args, ["-NoLogo", "-NoProfile"]);
    // Probe the child rather than just checking the model. Output contains
    // only boolean results, never the host environment or command line.
    let probe = format!(
        "$a=[Environment]::GetCommandLineArgs();($a -contains '-NoLogo');\
         ($a -contains '-NoProfile');($env:DEVET_TEST_PROFILE -ceq '{value}');(Test-Path Env:OS)"
    );
    let entry = history_tests::run(app, side, &probe);
    let output = app
        .bottom
        .at(side)
        .unwrap()
        .source()
        .capture()
        .command_output(&entry);
    let os = if has_os { "True" } else { "False" };
    assert_eq!(
        output.split_whitespace().collect::<Vec<_>>(),
        ["True", "True", "True", os]
    );
}

#[cfg(windows)]
#[test]
#[ignore = "starts and restarts isolated Windows PowerShell profiles on real ConPTYs"]
fn approved_profiles_isolate_children_and_survive_restart_and_ordinary_split() {
    let dir = tempfile::tempdir().unwrap();
    settings(dir.path(), "blue");
    let inherited_os = std::env::var_os("OS");
    let inherited_token = std::env::var_os("DEVET_TEST_PROFILE");
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    app.bottom.bounds = [0., 2410., 0., 0.].map(|x| Rect {
        x,
        y: 100.,
        width: 2400.,
        height: 300.,
    });
    prefer_amber(&mut app);
    app.cmd("newTerm").unwrap();
    let id = review(&app, AMBER);
    assert!(app.bottom.tabs.is_empty());
    app.finish_review(id, true).unwrap();
    check_shell(&mut app, 0, AMBER, "amber", false);
    let owner = app.bottom.session_id(0).unwrap();

    let action = pick(&mut app, "termProfileSplit", BLUE);
    app.act(action).unwrap();
    let cancel = review(&app, BLUE);
    app.finish_review(cancel, false).unwrap();
    assert!(!app.bottom.split());
    assert_eq!(app.bottom.session_id(0), Some(owner));
    let action = pick(&mut app, "termProfileSplit", BLUE);
    app.act(action).unwrap();
    let id = review(&app, BLUE);
    assert_eq!(app.bottom.tabs.len(), 1);
    app.finish_review(id, true).unwrap();
    let [first, second] = app.bottom.pair().unwrap();
    assert_eq!(first, owner);
    check_shell(&mut app, 1, BLUE, "blue", inherited_os.is_some());
    check_shell(&mut app, 0, AMBER, "amber", false);
    assert_eq!(app.bottom.profiles.preferred.as_deref(), Some(AMBER));

    // The running profile is a snapshot. Restart and ordinary Split must
    // neither import an unreviewed edit nor fall back to the default.
    settings(dir.path(), "replaced");
    app.reload_terminal_settings();
    app.cmd("restartTerm").unwrap();
    let [left, restarted] = app.bottom.pair().unwrap();
    assert_eq!(left, owner);
    assert_ne!(restarted, second);
    check_shell(&mut app, 1, BLUE, "blue", inherited_os.is_some());
    app.cmd("leftTerm").unwrap();
    app.cmd("killTerm").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(restarted));
    app.cmd("splitTerm").unwrap();
    assert_eq!(app.bottom.pair().unwrap()[0], restarted);
    check_shell(&mut app, 1, BLUE, "blue", inherited_os.is_some());
    assert!(std::env::var_os("OS") == inherited_os);
    assert!(std::env::var_os("DEVET_TEST_PROFILE") == inherited_token);
    app.kill_term();
}

#[cfg(windows)]
#[test]
#[ignore = "checks reviewed profile splits across real editor groups"]
fn profiled_editor_split_keeps_the_reviewed_target_and_shell_environment() {
    let dir = tempfile::tempdir().unwrap();
    settings(dir.path(), "blue");
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    app.bottom.bounds = [0., 0., 0., 2410.].map(|x| Rect {
        x,
        y: 100.,
        width: 2400.,
        height: 300.,
    });
    prefer_amber(&mut app);
    app.cmd("workbench.action.createTerminalEditor").unwrap();
    let id = review(&app, AMBER);
    app.finish_review(id, true).unwrap();
    check_shell(&mut app, EDITOR_SIDE, AMBER, "amber", false);
    let left = app.terminal_editor_id().unwrap();
    for approve in [false, true] {
        let action = pick(&mut app, "termProfileSplit", BLUE);
        app.act(action).unwrap();
        let id = review(&app, BLUE);
        assert!(
            app.ui
                .review
                .get_untracked()
                .contains("Location: Side Editor")
        );
        assert!(app.side_terminal_editor_id().is_none());
        app.finish_review(id, approve).unwrap();
        assert_eq!(app.terminal_editor_id(), Some(left));
        assert_eq!(app.side_terminal_editor_id().is_some(), approve);
    }
    check_shell(
        &mut app,
        SIDE_EDITOR,
        BLUE,
        "blue",
        std::env::var_os("OS").is_some(),
    );
    let right = app.side_terminal_editor_id().unwrap();
    app.cmd("workbench.action.terminal.split").unwrap();
    assert_eq!(app.side_terminal_editor_id(), Some(right));
    assert_ne!(app.terminal_editor_id(), Some(left));
    assert!(app.bottom.splits.is_empty() && !app.bottom.panel_open);
    check_shell(
        &mut app,
        EDITOR_SIDE,
        BLUE,
        "blue",
        std::env::var_os("OS").is_some(),
    );
    app.cmd("close").unwrap();
    assert_eq!(app.terminal_editor_id(), Some(left));
    app.kill_term();
}

#[cfg(windows)]
#[test]
#[ignore = "starts a temporary Command Prompt with an explicit startup argument"]
fn new_with_profile_passes_the_reviewed_arguments_to_the_selected_program() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join(".vscode");
    fs::create_dir_all(&folder).unwrap();
    let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let settings = serde_json::json!({
        "terminal.integrated.profiles.windows": {
            "Project Cmd": {
                "path": cmd,
                "args": ["/d", "/k", "echo", "DEVET_PROFILE_ARGUMENT_4821"]
            }
        }
    });
    fs::write(folder.join("settings.json"), settings.to_string()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let action = pick(&mut app, "termProfileNew", "Project Cmd");
    app.act(action).unwrap();
    let id = review(&app, "Project Cmd");
    assert!(app.bottom.tabs.is_empty());
    app.finish_review(id, true).unwrap();
    history_tests::wait(&mut app, 0, "configured cmd.exe startup output", |frame| {
        frame
            .lines
            .iter()
            .flatten()
            .any(|span| span.text.contains("DEVET_PROFILE_ARGUMENT_4821"))
    });
    assert_eq!(app.bottom.tabs.len(), 1);
    assert!(app.bottom.profiles.preferred.is_none());
    app.kill_term();
}
