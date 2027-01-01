use super::*;
use serde_json::json;

// Discovery is deliberately limited to file metadata. These are never run.
fn fixture(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"fixture").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    path
}

fn build(settings: Value, shell: &Path, detected: Vec<Profile>, env: Environment<'_>) -> Catalog {
    catalog(
        settings.as_object().unwrap(),
        "linux",
        shell,
        detected,
        &mut Search::new(env),
    )
}

#[test]
fn project_paths_environment_and_metadata_are_resolved_together() {
    let temp = tempfile::tempdir().unwrap();
    let shell = fixture(temp.path(), "tool.exe");
    let env = |key: &str| (key == "BIN").then(|| temp.path().as_os_str().to_owned());
    let options = json!({
        "terminal.integrated.profiles.linux": {
            "测试": {
                "path": ["./tool.exe", "${env:MISSING}/tool.exe", "${env:BIN}/tool.exe"],
                "args": ["--flag", "two words", ""],
                "env": {"EXTRA": "hello", "EMPTY": "", "REMOVE": null},
                "icon": "terminal-bash", "color": "terminal.ansiBlue",
                "overrideName": true, "isAutoDetected": true
            }
        },
        "terminal.integrated.defaultProfile.linux": "测试",
        "terminal.integrated.profiles.windows": {"Ignored": {"path": shell}},
        "terminal.integrated.defaultProfile.windows": "Ignored"
    });
    let c = build(options, &shell, vec![profile("tool", shell.clone())], &env);
    assert_eq!(c.profiles.len(), 2);
    assert_eq!(c.default, Some(1));
    assert_eq!(c.missing_default, None);
    let p = &c.profiles[1];
    assert_eq!(p.path, shell);
    assert_eq!(p.name, "测试");
    assert_eq!(p.args, ["--flag", "two words", ""]);
    assert_eq!(p.env["EXTRA"].as_deref(), Some("hello"));
    assert_eq!(p.env["EMPTY"].as_deref(), Some(""));
    assert_eq!(p.env["REMOVE"], None);
    assert_eq!(p.icon.as_deref(), Some("terminal-bash"));
    assert_eq!(p.color.as_deref(), Some("terminal.ansiBlue"));
    assert!(p.override_name && p.configured);
}

#[test]
fn defaults_do_not_inherit_an_overridden_source() {
    let temp = tempfile::tempdir().unwrap();
    let shell = fixture(temp.path(), "pwsh.exe");
    let originals = vec![
        profile("PowerShell", shell.clone()),
        profile("Command Prompt", fixture(temp.path(), "cmd.exe")),
    ];
    let c = build(
        json!({
            "terminal.integrated.profiles.linux": {
                "PowerShell": {"path": shell, "args": ["-Command", "text"]},
                "Alias": {"source": "PowerShell"},
                "Empty": {"source": "PowerShell", "args": []},
                "Literal": {"source": "Command Prompt", "args": "two words"}
            },
            "terminal.integrated.defaultProfile.linux": "Missing"
        }),
        &shell,
        originals.clone(),
        &|_| None,
    );
    assert_eq!(c.missing_default.as_deref(), Some("Missing"));
    assert_eq!(c.default, Some(1));
    assert_eq!(c.profiles[1].args, ["/d"]);
    assert!(!c.profiles[1].configured);
    assert!(c.profiles[0].configured);
    let alias = c.profiles.iter().find(|p| p.name == "Alias").unwrap();
    assert_eq!(alias.args, ["-NoLogo", "-NoProfile"]);
    assert!(alias.configured);
    assert!(
        c.profiles
            .iter()
            .find(|p| p.name == "Empty")
            .unwrap()
            .args
            .is_empty()
    );
    assert_eq!(
        c.profiles
            .iter()
            .find(|p| p.name == "Literal")
            .unwrap()
            .args,
        ["two words"]
    );

    let hidden = build(
        json!({
            "terminal.integrated.profiles.linux": {
                "PowerShell": null,
                "Command Prompt": {"path":"./cmd.exe"}
            },
            "terminal.integrated.defaultProfile.linux": "PowerShell"
        }),
        &shell,
        originals,
        &|_| None,
    );
    assert!(hidden.profiles.is_empty());
    assert_eq!(hidden.default, None);
    assert_eq!(hidden.missing_default.as_deref(), Some("PowerShell"));
}

#[test]
fn bare_names_use_absolute_search_directories_only() {
    let temp = tempfile::tempdir().unwrap();
    let tool = fixture(temp.path(), "tool.exe");
    let paths = std::env::join_paths([Path::new("."), Path::new("relative"), temp.path()]).unwrap();
    let env = |key: &str| (key == "PATH").then(|| paths.clone());
    let mut search = Search::new(&env);
    assert_eq!(search.dirs, [temp.path().to_owned()]);
    assert_eq!(search.resolve("tool.exe").as_deref(), Some(tool.as_path()));
    #[cfg(windows)]
    assert_eq!(search.resolve("tool"), Some(tool));
    for raw in [
        "./tool.exe",
        "../tool.exe",
        r".\tool.exe",
        "X:tool.exe",
        "${workspaceFolder}/tool.exe",
        "bad\0name",
    ] {
        assert_eq!(search.resolve(raw), None);
    }
    assert_eq!(search.resolve(temp.path().to_str().unwrap()), None);
    assert!(
        build(
            json!({
                "terminal.integrated.profiles.linux": {
                    "Wrong type": {"path":"tool.exe", "args":[false]},
                    "Bad key": {"path":"tool.exe", "env":{"A=B":"v"}},
                    "Bad value": {"path":"tool.exe", "env":{"A":false}},
                    "Bad argument": {"path":"tool.exe", "args":["\r"]},
                    "Bad\u{202e}name": {"path":"tool.exe"},
                    "Unknown": {"source":"Unknown"}
                }
            }),
            temp.path(),
            vec![],
            &env
        )
        .profiles
        .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn unix_profiles_disambiguate_names_and_append_the_login_shell() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let first = fixture(temp.path(), "a/zsh");
    let second = fixture(temp.path(), "b/zsh");
    let preferred = fixture(temp.path(), "login/sh");
    let blocked = fixture(temp.path(), "not-a-shell");
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o600)).unwrap();
    let text = format!(
        "# comment\n{}\n{} # another\n{}\n{}\nrelative\n",
        first.display(),
        second.display(),
        first.display(),
        blocked.display()
    );
    let detected = unix(&text, &preferred, &mut Search::new(&|_| None));
    let c = build(json!({}), &preferred, detected, &|_| None);
    assert_eq!(
        c.profiles
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["zsh", "zsh (2)", "sh"]
    );
    assert_eq!(c.default, Some(2));
    assert_eq!(c.profiles[2].path, preferred);
    assert!(c.profiles.iter().all(|p| !p.configured));
}

#[cfg(unix)]
#[test]
fn unix_discovers_powershell_on_path_without_changing_the_login_shell_or_its_args() {
    let temp = tempfile::tempdir().unwrap();
    let preferred = fixture(temp.path(), "login/bash");
    let pwsh = fixture(temp.path(), "tools/pwsh");
    let preview = fixture(temp.path(), "tools/pwsh-preview");
    let dirs =
        std::env::join_paths([Path::new("."), Path::new("local"), pwsh.parent().unwrap()]).unwrap();
    let env = |key: &str| (key == "PATH").then(|| dirs.clone());
    let mut search = Search::new(&env);
    let discovered = unix("", &preferred, &mut search);
    let c = build(json!({}), &preferred, discovered.clone(), &env);
    assert_eq!(c.default, Some(0));
    assert_eq!(c.profiles[0].path, preferred);
    assert_eq!(c.profiles.len(), 3);
    for (profile, path) in c.profiles[1..].iter().zip([&pwsh, &preview]) {
        assert_eq!(profile.path, *path);
        assert_eq!(profile.name, path.file_name().unwrap().to_str().unwrap());
        assert_eq!(profile.icon.as_deref(), Some("terminal-powershell"));
        assert!(profile.args.is_empty() && !profile.configured);
    }
    let listed = unix(pwsh.to_str().unwrap(), &pwsh, &mut search);
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].path, pwsh);

    let c = build(
        json!({
            "terminal.integrated.profiles.linux": {
                "pwsh": null,
                "Default PowerShell": {"source": "PowerShell"},
                "No profile": {"path": "pwsh", "args": ["-NoProfile"]},
            },
            "terminal.integrated.defaultProfile.linux": "No profile",
        }),
        &preferred,
        discovered,
        &env,
    );
    assert!(c.profiles.iter().all(|p| p.name != "pwsh"));
    let alias = c
        .profiles
        .iter()
        .find(|p| p.name == "Default PowerShell")
        .unwrap();
    assert_eq!(alias.path, pwsh);
    assert!(alias.configured && alias.args.is_empty());
    let chosen = &c.profiles[c.default.unwrap()];
    assert_eq!(chosen.path, pwsh);
    assert!(chosen.configured);
    assert_eq!(chosen.args, ["-NoProfile"]);
}

#[cfg(windows)]
#[test]
fn powershell_path_fallback_supports_preview_and_keeps_legacy_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let legacy = fixture(root, "System32/WindowsPowerShell/v1.0/powershell.exe");
    let preview = fixture(root, "pwsh-preview.exe");
    let env = |key: &str| match key {
        "ProgramFiles" | "SystemRoot" | "PATH" | "HOMEDRIVE" => Some(root.as_os_str().to_owned()),
        _ => None,
    };
    let discover = || windows(&mut Search::new(&env), &legacy, &Map::new(), Vec::new);
    let found = discover();
    assert_eq!(found[0].path, preview);
    assert_eq!(found[0].args, ["-NoLogo", "-NoProfile"]);
    assert_eq!(found[1].path, legacy);
    let stable = fixture(root, "pwsh.exe");
    assert_eq!(discover()[0].path, stable);
}

#[cfg(windows)]
#[test]
fn windows_discovery_prefers_the_system_launcher_and_stable_powershell() {
    let temp = tempfile::tempdir().unwrap();
    let system = temp.path().join("Windows");
    let programs = temp.path().join("Program Files");
    let preferred = fixture(&system, "System32/WindowsPowerShell/v1.0/powershell.exe");
    fixture(&system, "System32/cmd.exe");
    fixture(&programs, "PowerShell/6/pwsh.exe");
    let stable = fixture(&programs, "PowerShell/7/pwsh.exe");
    fixture(&programs, "PowerShell/8-preview/pwsh.exe");
    fixture(&programs, "Git/bin/bash.exe");
    fixture(temp.path(), "cygwin64/bin/bash.exe");
    fixture(temp.path(), "msys64/usr/bin/bash.exe");
    let env = |key: &str| match key {
        "ProgramFiles" => Some(programs.as_os_str().to_owned()),
        "SystemRoot" => Some(system.as_os_str().to_owned()),
        "HOMEDRIVE" => Some(temp.path().as_os_str().to_owned()),
        _ => None,
    };
    let mut search = Search::new(&env);
    let profiles = windows(&mut search, &preferred, &Map::new(), || {
        panic!("no launcher")
    });
    let c = catalog(&Map::new(), "windows", &preferred, profiles, &mut search);
    assert_eq!(
        c.profiles
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        [
            "PowerShell",
            "Windows PowerShell",
            "Git Bash",
            "Command Prompt",
            "Cygwin",
            "bash (MSYS2)"
        ]
    );
    assert_eq!(c.default, Some(1));
    assert_eq!(c.profiles[0].path, stable);
    assert_eq!(c.profiles[1].args, ["-NoLogo", "-NoProfile"]);
    assert_eq!(c.profiles[2].args, ["--login", "-i"]);
    assert_eq!(c.profiles[3].args, ["/d"]);
    assert_eq!(c.profiles[5].env["CHERE_INVOKING"].as_deref(), Some("1"));
    assert!(c.profiles.iter().all(|p| !p.configured));
    let c = catalog(&Map::new(), "windows", &stable, c.profiles, &mut search);
    assert_eq!(c.default, Some(0));
}

#[test]
fn requires_path_checks_the_expanded_file_not_an_executable_on_path() {
    let temp = tempfile::tempdir().unwrap();
    let shell = fixture(temp.path(), "shell.exe");
    let required = temp.path().join("enable-me.txt");
    fs::write(&required, b"present").unwrap();
    let env = |key: &str| (key == "ROOT").then(|| temp.path().as_os_str().to_owned());
    let options = json!({
        "terminal.integrated.profiles.linux": {
            "Enabled": {"path": shell, "requiresPath": required},
            "Alias": {"source": "Default", "requiresPath": {"path":"${env:ROOT}/enable-me.txt"}},
            "Relative": {"path": shell, "requiresPath": "enable-me.txt"},
            "Directory": {"path": shell, "requiresPath": temp.path()},
            "Missing": {"path": shell, "requiresPath": temp.path().join("missing")},
            "Incomplete": {"path": shell, "requiresPath": {}}
        }
    });
    let c = build(
        options,
        &shell,
        vec![profile("Default", shell.clone())],
        &env,
    );
    assert_eq!(c.profiles.len(), 3);
    assert!(
        c.profiles
            .iter()
            .any(|p| p.configured && p.name == "Enabled")
    );
    assert!(c.profiles.iter().any(|p| p.configured && p.name == "Alias"));
}

#[cfg(windows)]
#[test]
fn windows_bare_names_respect_directory_and_pathext_order() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    let cmd = fixture(&first, "tool.cmd");
    let exe = fixture(&first, "tool.exe");
    fixture(&second, "tool.com");
    fixture(&first, "tool.vbs");
    let dotted = fixture(&first, "shell.host.exe");
    let env = |key: &str| match key {
        "PATH" => Some(std::env::join_paths([&first, &second]).unwrap()),
        "PATHEXT" => Some(".VBS;.COM;.CmD;.exe;.cmd".into()),
        _ => None,
    };
    let mut search = Search::new(&env);
    assert_eq!(search.resolve("tool"), Some(cmd));
    assert_eq!(search.resolve("tool.exe"), Some(exe));
    assert_eq!(search.resolve("shell.host"), Some(dotted));
    assert_eq!(search.resolve("tool.vbs"), None);
}

#[cfg(windows)]
#[test]
fn windows_wsl_is_opt_out_and_uses_only_valid_distinct_registered_names() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let env = |key: &str| match key {
        "ProgramFiles" | "SystemRoot" | "HOMEDRIVE" => Some(root.as_os_str().to_owned()),
        _ => None,
    };
    let cmd = fixture(root, "System32/cmd.exe");
    let launcher = fixture(root, "System32/wsl.exe");
    let mut search = Search::new(&env);
    let off = json!({"terminal.integrated.useWslProfiles":false});
    let disabled = windows(&mut search, &cmd, off.as_object().unwrap(), || {
        panic!("disabled")
    });
    assert_eq!(disabled.len(), 1);
    let profiles = windows(&mut search, &cmd, &Map::new(), || {
        let mut names: Vec<String> = [
            "",
            "--help",
            "-d",
            "/?",
            " --install",
            "bad\n",
            "bad\u{202e}",
            "foo%bar",
            "docker-desktop-data",
            "Docker-Desktop",
            "Ubuntu-24.04",
            "ubuntu-24.04",
            "Debian",
            "Alpine",
            "Test Linux",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        names.push("a".repeat(129));
        names
    });
    assert_eq!(profiles.len(), 5);
    let ubuntu = profiles
        .iter()
        .find(|p| p.name == "Ubuntu-24.04 (WSL)")
        .unwrap();
    assert_eq!(ubuntu.args, ["-d", "Ubuntu-24.04"]);
    assert_eq!(ubuntu.path, launcher);
    assert_eq!(ubuntu.icon.as_deref(), Some("terminal-ubuntu"));
    assert!(!ubuntu.configured);
    let options = json!({
        "terminal.integrated.profiles.windows": {
            "Alpine (WSL)":null,
            "Ubuntu-24.04 (WSL)":{"path":cmd},
            "Other":{"source":"Test Linux (WSL)"}
        },
        "terminal.integrated.defaultProfile.windows":"Debian (WSL)"
    });
    let c = catalog(
        options.as_object().unwrap(),
        "windows",
        &cmd,
        profiles,
        &mut search,
    );
    assert_eq!(c.profiles.len(), 5);
    assert!(!c.profiles.iter().any(|p| p.name == "Alpine (WSL)"));
    let replaced = c
        .profiles
        .iter()
        .find(|p| p.name == "Ubuntu-24.04 (WSL)")
        .unwrap();
    assert!(replaced.configured);
    assert_eq!(replaced.path, cmd);
    assert_eq!(replaced.args, ["/d"]);
    let other = c.profiles.iter().find(|p| p.name == "Other").unwrap();
    assert!(other.configured);
    assert_eq!(other.args, ["-d", "Test Linux"]);
    let selected = &c.profiles[c.default.unwrap()];
    assert_eq!(selected.name, "Debian (WSL)");
    assert_eq!(selected.icon.as_deref(), Some("terminal-debian"));
}

#[cfg(windows)]
#[test]
fn cmder_requires_a_local_script_without_command_interpolation() {
    let temp = tempfile::tempdir().unwrap();
    let drive = temp.path();
    let cmd = fixture(drive, "System32/cmd.exe");
    assert!(cmder(&|_| None, drive, &cmd).is_none());
    let fallback = fixture(drive, r"cmder\vendor\bin\vscode_init.cmd");
    assert_eq!(
        cmder(&|_| None, drive, &cmd).unwrap().args[2],
        fallback.to_str().unwrap()
    );
    let home = drive.join("Custom Shell");
    let init = fixture(&home, r"vendor\bin\vscode_init.cmd");
    let env = |key: &str| match key {
        "ProgramFiles" | "SystemRoot" | "HOMEDRIVE" => Some(drive.as_os_str().to_owned()),
        "CMDER_ROOT" => Some(home.as_os_str().to_owned()),
        _ => None,
    };
    let mut search = Search::new(&env);
    let profiles = windows(&mut search, &cmd, &Map::new(), Vec::new);
    let p = profiles.iter().find(|p| p.name == "Cmder").unwrap();
    assert_eq!(p.path, cmd);
    assert_eq!(p.args, ["/d", "/K", init.to_str().unwrap()]);
    let options = json!({"terminal.integrated.profiles.windows":{"Cmder":null}});
    let hidden = catalog(
        options.as_object().unwrap(),
        "windows",
        &cmd,
        profiles,
        &mut search,
    );
    assert_eq!(hidden.profiles.len(), 1);
    for bad in ["unsafe&dir", "%EXPAND%", "!var!", "bad^dir"] {
        let root = drive.join(bad);
        fixture(&root, r"vendor\bin\vscode_init.cmd");
        assert!(cmder(&|_| Some(root.as_os_str().to_owned()), drive, &cmd).is_none());
    }
    assert!(cmder(&|_| Some("relative".into()), drive, &cmd).is_none());
}
