//! Real launch reviews use a temporary workspace and never need a persistent
//! session store. Only the ignored tests start terminal processes.
use super::*;
use std::fs;

fn settings(root: &Path, value: &serde_json::Value) {
    let dir = root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), value.to_string()).unwrap();
}

fn review(app: &mut App, folder: &Path) -> u64 {
    app.cmd("newTerm").unwrap();
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    assert!(app.bottom.tabs.is_empty());
    assert_eq!(app.choice, 0);
    let shown = app.ui.review.get_untracked().replace('\\', "/");
    assert!(shown.contains(&folder.display().to_string().replace('\\', "/")));
    app.review_id
}

const INTEGRATION: &str = "terminal.integrated.shellIntegration.enabled";
const REPLIES: &str = "terminal.integrated.autoReplies";

#[test]
fn auto_reply_review_is_complete_unambiguous_and_round_trips_the_effective_rules() {
    use crate::terminal::auto_replies::Rules;
    let word = "确认？\u{202e}\u{2069}\x1b[7m\n\t\"";
    let response = " y\r\n\u{0}\u{7f}\u{85}\u{2028}\u{200b}\u{feff}\u{e0001} ";
    let value = serde_json::json!({
        (word): response,
        "literally": r"\r\n\u001b",
        " ": "  ",
        ("x".repeat(4096)): "\x1b".repeat(4096),
        "ignored": null,
        "": "ignored",
    });
    let rules = Rules::from_setting(Some(&value)).unwrap();
    let body = profiles::reply_description(&rules);
    assert!(body.contains("Auto replies (4)") && body.contains("Any terminal output"));
    assert!(body.contains("can run commands"));
    for escaped in [
        r"\u202e",
        r"\u2069",
        r"\u001b",
        r"\r\n",
        r"\u0000",
        r"\u007f",
        r"\u0085",
        r"\u2028",
        r"\u200b",
        r"\ufeff",
        r"\\r\\n\\u001b",
    ] {
        assert!(body.contains(escaped), "Missing {escaped}");
    }
    assert!(!body.contains("ignored"));
    assert!(!body.chars().any(|c| c != '\n' && c.is_control()));
    let mut lines = body.lines().filter(|s| !s.is_empty()).skip(2);
    for (index, (when, send)) in rules.iter().enumerate() {
        let raw = lines.next().unwrap();
        let trigger = raw.strip_prefix(&format!("{}. When ", index + 1)).unwrap();
        let reply = lines.next().unwrap().strip_prefix("   Send ").unwrap();
        assert_eq!(serde_json::from_str::<String>(trigger).unwrap(), when);
        assert_eq!(serde_json::from_str::<String>(reply).unwrap(), send);
    }
    assert!(lines.next().is_none());
}

#[test]
fn ignored_auto_replies_leave_the_default_launcher_alone_and_oversize_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let win = WindowApp::new();
    let app = create(&win, root);
    for value in [
        serde_json::json!({}),
        serde_json::json!({(REPLIES): []}),
        serde_json::json!({(REPLIES): {"": "unused", "none": null, "empty": "", "bool": true}}),
    ] {
        settings(root, &value);
        assert!(app.default_terminal_profile().unwrap().is_none());
    }
    settings(
        root,
        &serde_json::json!({(REPLIES): {"safe": "text", "long": "x".repeat(4097)}}),
    );
    assert!(app.default_terminal_profile().is_err());
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
}

#[test]
fn replies_alone_require_approval_and_old_approvals_cannot_launch_a_changed_set() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let original = serde_json::json!({(REPLIES): {"Ready?": "yes\r", "ignored": false}});
    for replacement in [
        serde_json::json!({}),
        serde_json::json!({(REPLIES): {"Ready?": "yes\n"}}),
        serde_json::json!({(REPLIES): {"Ready?": "yes\r", "new": "extra"}}),
        serde_json::json!({(REPLIES): {"Ready?": "x".repeat(4097)}}),
    ] {
        settings(&root, &original);
        assert!(app.default_terminal_profile().unwrap().is_some());
        let ticket = review(&mut app, &root);
        let body = app.ui.review.get_untracked();
        assert!(body.contains("Auto replies (1)") && body.contains(r#"Send "yes\r""#));
        assert!(!body.contains("ignored"));
        settings(&root, &replacement);
        assert!(app.finish_review(ticket, true).is_err());
        assert!(app.review.is_none() && app.bottom.tabs.is_empty());
    }
    // Shell integration only controls prompt instrumentation. It must
    // never bypass the review of replies to arbitrary terminal output.
    settings(
        &root,
        &serde_json::json!({(INTEGRATION): false, (REPLIES): {"Prompt": "y\r"}}),
    );
    let ticket = review(&mut app, &root);
    let body = app.ui.review.get_untracked();
    assert!(body.contains("Shell integration: Disabled") && body.contains("Prompt"));
    app.finish_review(ticket, false).unwrap();
    app.finish_review(ticket, true).unwrap();
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
}

#[test]
fn shell_integration_is_an_optional_workspace_boolean_independent_of_profile_selection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(profiles::shell_integration(root));
    let win = WindowApp::new();
    let app = create(&win, root);
    for value in [
        serde_json::json!(true),
        serde_json::json!("false"),
        serde_json::Value::Null,
    ] {
        settings(root, &serde_json::json!({(INTEGRATION): value}));
        assert!(profiles::shell_integration(root));
    }
    fs::write(
        root.join(".vscode/settings.json"),
        "{\n // Keep the default shell\n \"terminal.integrated.shellIntegration.enabled\": false,\n}",
    )
    .unwrap();
    assert!(!profiles::shell_integration(root));
    assert!(app.default_terminal_profile().unwrap().is_none());
    let other = tempfile::tempdir().unwrap();
    assert!(profiles::shell_integration(other.path()));
}

#[test]
fn launch_review_is_invalidated_if_shell_integration_changes_before_approval() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let cwd = root.join("work");
    fs::create_dir(&cwd).unwrap();
    let config = |enabled| {
        serde_json::json!({
            "terminal.integrated.cwd": "work",
            (INTEGRATION): enabled,
        })
    };
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    for (enabled, description) in [(false, "Disabled"), (true, "Allowed")] {
        settings(&root, &config(enabled));
        let id = review(&mut app, &cwd);
        assert!(
            app.ui
                .review
                .get_untracked()
                .contains(&format!("Shell integration: {description}"))
        );
        settings(&root, &config(!enabled));
        assert!(app.finish_review(id, true).is_err());
        assert!(app.bottom.tabs.is_empty() && app.review.is_none());
    }
}

#[test]
fn changing_the_directory_or_a_redacted_value_invalidates_the_launch_review() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let subdir = root.join("subdir");
    fs::create_dir(&subdir).unwrap();
    fs::create_dir(root.join("different")).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);

    // Neither test case supplies a custom shell or a default profile.
    settings(
        &root,
        &serde_json::json!({"terminal.integrated.cwd": "${workspaceFolder}/subdir"}),
    );
    let first = review(&mut app, &subdir);
    settings(
        &root,
        &serde_json::json!({"terminal.integrated.cwd": "${workspaceFolder}/different"}),
    );
    assert!(app.finish_review(first, true).is_err());
    assert!(app.bottom.tabs.is_empty());

    let env_key = if cfg!(windows) {
        "terminal.integrated.env.windows"
    } else if cfg!(target_os = "macos") {
        "terminal.integrated.env.osx"
    } else {
        "terminal.integrated.env.linux"
    };
    let environment = |value: &str| {
        serde_json::json!({
            (env_key): {"DEVET_LAUNCH_TEST": value, "DEVET_REMOVE_TEST": null}
        })
    };
    settings(&root, &environment("hidden-value-one"));
    let second = review(&mut app, &root);
    let body = app.ui.review.get_untracked();
    assert!(body.contains("DEVET_LAUNCH_TEST") && body.contains("DEVET_REMOVE_TEST"));
    assert!(!body.contains("hidden-value-one"));
    settings(&root, &environment("hidden-value-two"));
    assert!(app.finish_review(second, true).is_err());
    assert!(app.bottom.tabs.is_empty());

    let last = review(&mut app, &root);
    assert!(!app.ui.review.get_untracked().contains("hidden-value-two"));
    app.finish_review(last, false).unwrap();
    app.finish_review(last, true).unwrap();
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
}

#[cfg(windows)]
mod conpty {
    use super::*;
    use crate::terminal::Directory;
    use devet_storage::recent::Kind as HistoryKind;
    use history_tests::{run, wait_prompt};

    const CHANGE: &str = r"Set-Location -LiteralPath '..\peer folder'";
    const PROBE: &str = "($env:DEVET_LAUNCH_TEST -ceq 'workspace-only-285');\
        ($env:DEVET_PRIORITY -ceq 'profile-only-285');(Test-Path Env:OS);\
        Get-Content -LiteralPath .\\origin.txt";

    fn plain_prompt(app: &mut App, side: usize) {
        // Wait until PowerShell itself has painted its prompt. An empty
        // startup frame is not proof that OSC integration was disabled.
        let frame = history_tests::wait(app, side, "plain PowerShell prompt", |frame| {
            let text: String = frame
                .lines
                .iter()
                .flatten()
                .map(|s| s.text.as_str())
                .collect();
            text.contains("PS") && text.contains('>')
        });
        assert!(frame.marks.is_empty());
    }

    #[test]
    #[ignore = "uses isolated default PowerShell terminals across two temporary workspaces"]
    fn split_and_restart_read_the_owning_workspace_and_leave_existing_ptys_alone() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let first = dunce::canonicalize(a.path()).unwrap();
        let second = dunce::canonicalize(b.path()).unwrap();
        settings(&first, &serde_json::json!({(INTEGRATION): false}));
        let win = WindowApp::new();
        let mut app = create(&win, &first);
        app.cmd("showTerminal").unwrap();
        plain_prompt(&mut app, 0);
        assert!(app.bottom.current().unwrap().profile.is_none());
        let owner = app.bottom.session_id(0).unwrap();

        app.folder(second.clone());
        app.cmd("splitTerm").unwrap();
        plain_prompt(&mut app, 1);
        assert_eq!(app.bottom.current().unwrap().root, first);
        let child = app.bottom.session_id(1).unwrap();
        settings(&first, &serde_json::json!({(INTEGRATION): true}));
        settings(&second, &serde_json::json!({(INTEGRATION): false}));
        app.reload_terminal_settings();
        assert_eq!(app.bottom.pair(), Some([owner, child]));
        plain_prompt(&mut app, 1);

        app.cmd("restartTerm").unwrap();
        wait_prompt(&mut app, 1);
        assert_eq!(app.bottom.current().unwrap().root, first);
        assert_ne!(app.bottom.session_id(1), Some(child));
        assert_eq!(app.bottom.session_id(0), Some(owner));
        plain_prompt(&mut app, 0);
        app.cmd("newTerm").unwrap();
        assert_eq!(app.bottom.current().unwrap().root, second);
        plain_prompt(&mut app, 0);
        app.kill_term();
    }

    #[test]
    #[ignore = "opens a reviewed two-pane Windows PowerShell profile in a temporary directory"]
    fn reviewed_split_uses_one_shell_policy_even_when_cwd_and_root_disagree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let cwd = root.join("work");
        settings(&cwd, &serde_json::json!({(INTEGRATION): true}));
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        settings(
            &root,
            &serde_json::json!({
                (INTEGRATION): false,
                "terminal.integrated.cwd": "work",
                "terminal.integrated.splitCwd": "workspaceRoot",
                "terminal.integrated.defaultProfile.windows": "Plain Shell",
                "terminal.integrated.profiles.windows": {
                    "Plain Shell": {"path": powershell, "args": ["-NoLogo", "-NoProfile"]}
                }
            }),
        );
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("splitTerm").unwrap();
        let body = app.ui.review.get_untracked();
        assert!(body.contains("two terminals") && body.contains("Shell integration: Disabled"));
        assert!(app.bottom.tabs.is_empty());
        app.finish_review(app.review_id, true).unwrap();
        assert_eq!(app.bottom.tabs[0].launch_dir, cwd);
        assert_eq!(app.bottom.tabs[1].launch_dir, root);
        for side in [0, 1] {
            plain_prompt(&mut app, side);
        }
        app.kill_term();
    }

    fn directory(app: &mut App, side: usize, expected: &Path) {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            app.poll();
            let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
            if let Directory::Local(path) = &tab.directory
                && dunce::canonicalize(path.as_path()).ok().as_deref() == Some(expected)
            {
                return;
            }
            assert!(
                tab.exit.is_none() && Instant::now() < deadline,
                "pane {side} expected {expected:?}, reported {:?}",
                tab.directory
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn check_child(app: &mut App, side: usize, root: &Path, cwd: &Path, marker: &str) {
        assert!(app.review.is_none());
        wait_prompt(app, side);
        directory(app, side, cwd);
        let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
        assert_eq!(tab.root, root);
        assert_eq!(tab.launch_dir, cwd);
        let entry = run(app, side, PROBE);
        let output = app
            .bottom
            .at(side)
            .unwrap()
            .source()
            .capture()
            .command_output(&entry);
        assert_eq!(
            output.split_whitespace().collect::<Vec<_>>(),
            ["True", "True", "False", marker]
        );
    }

    #[test]
    #[ignore = "launches, splits and restarts real integrated Windows PowerShell sessions"]
    fn inherited_split_keeps_approved_environment_and_history_belongs_to_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let initial = root.join("subdir");
        let peer = root.join("peer folder");
        for (path, marker) in [(&initial, "original"), (&peer, "inherited")] {
            fs::create_dir(path).unwrap();
            fs::write(path.join("origin.txt"), marker).unwrap();
        }
        let os = std::env::var_os("OS");
        let original = std::env::var_os("DEVET_LAUNCH_TEST");
        let program = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut config = serde_json::json!({
            "terminal.integrated.cwd": "${workspaceFolder}/subdir",
            "terminal.integrated.splitCwd": "inherited",
            "terminal.integrated.env.windows": {
                "DEVET_LAUNCH_TEST": "workspace-only-285",
                "DEVET_PRIORITY": "overridden-285",
                "OS": null
            },
            "terminal.integrated.defaultProfile.windows": "Launch Fixture",
            "terminal.integrated.profiles.windows": {
                "Launch Fixture": {
                    "path": program,
                    "args": ["-NoLogo", "-NoProfile"],
                    "env": {"DEVET_PRIORITY": "profile-only-285"}
                }
            }
        });
        settings(&root, &config);
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.bottom.bounds = [0., 2410., 0., 0.].map(|x| Rect {
            x,
            y: 100.,
            width: 2400.,
            height: 300.,
        });
        let id = review(&mut app, &initial);
        let body = app.ui.review.get_untracked();
        assert!(body.contains("DEVET_LAUNCH_TEST") && body.contains("DEVET_PRIORITY"));
        for value in ["workspace-only-285", "profile-only-285", "overridden-285"] {
            assert!(!body.contains(value));
        }
        app.finish_review(id, true).unwrap();
        check_child(&mut app, 0, &root, &initial, "original");
        run(&mut app, 0, CHANGE);
        directory(&mut app, 0, &peer);
        assert_eq!(app.bottom.tabs[0].launch_dir, initial);

        // A later workspace edit is not approval to inject new variables into
        // a split of this terminal or to change its restart directory.
        config["terminal.integrated.env.windows"]["DEVET_LAUNCH_TEST"] = "unreviewed".into();
        config["terminal.integrated.cwd"] = "${workspaceFolder}".into();
        settings(&root, &config);
        app.reload_terminal_settings();
        app.cmd("splitTerm").unwrap();
        let [owner, child] = app.bottom.pair().unwrap();
        check_child(&mut app, 1, &root, &peer, "inherited");

        app.drain_terminal_activity();
        let shell = app.bottom.current().unwrap().history_shell().to_owned();
        let commands =
            app.history_for_root(&root)
                .unwrap()
                .entries(HistoryKind::Command, &shell, child);
        assert!(
            commands
                .iter()
                .any(|e| e.value == CHANGE && e.session == Some(owner))
        );
        assert!(
            commands
                .iter()
                .any(|e| e.value == PROBE && e.session == Some(child))
        );
        for folder in [&initial, &peer] {
            assert!(
                app.history_for_root(folder)
                    .unwrap()
                    .entries(HistoryKind::Command, &shell, child)
                    .is_empty()
            );
        }

        run(&mut app, 1, "Set-Location ..");
        directory(&mut app, 1, &root);
        app.cmd("restartTerm").unwrap();
        let [left, restarted] = app.bottom.pair().unwrap();
        assert_eq!(left, owner);
        assert_ne!(restarted, child);
        check_child(&mut app, 1, &root, &peer, "inherited");
        directory(&mut app, 0, &peer);
        assert_eq!(app.bottom.tabs[0].launch_dir, initial);
        assert!(std::env::var_os("OS") == os);
        assert!(std::env::var_os("DEVET_LAUNCH_TEST") == original);
        app.kill_term();
    }
}
