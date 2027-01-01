use super::*;
use std::fs;

#[test]
fn folders_resolve_files_preserve_order_and_skip_invalid_entries() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let one = root.join("项目 A & $hello");
    let two = root.join("second");
    fs::create_dir(&one).unwrap();
    fs::create_dir(&two).unwrap();
    let file = one.join("file #1.txt");
    fs::write(&file, "sample").unwrap();
    let resources = vec![
        root.join("missing"),
        PathBuf::from("."),
        PathBuf::from("https://example.invalid/resource"),
        file.clone(),
        two.clone(),
        one.clone(),
        two.join("..").join(one.file_name().unwrap()),
        file,
        PathBuf::from("//blocked.invalid/share/dir"),
    ];
    assert_eq!(folders(resources), [one, two]);
}

#[cfg(unix)]
#[test]
fn directory_aliases_coalesce_but_file_symlinks_use_their_containing_folder() {
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let dir = root.join("target");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("file"), "").unwrap();
    symlink(&dir, root.join("alias")).unwrap();
    symlink(dir.join("file"), root.join("file-link")).unwrap();
    let _socket = UnixListener::bind(root.join("socket")).unwrap();
    assert!(folders(vec![root.join("socket")]).is_empty());
    assert_eq!(
        folders(vec![
            root.join("alias"),
            dir.clone(),
            root.join("file-link")
        ]),
        [dir, root]
    );
}

#[cfg(windows)]
#[test]
fn network_device_and_drive_relative_paths_are_rejected_without_probing() {
    for path in [
        r"\\blocked.invalid\share",
        r"\\?\UNC\blocked.invalid\share",
        r"\\.\pipe\test",
        r"C:dir",
        r"\dir",
    ] {
        assert!(check_local(Path::new(path)).is_none(), "{path}");
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn lookup_rejects_relative_entries_and_canonical_aliases_of_the_working_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let cwd = root.join("project");
    let bin = root.join("trusted tools");
    let alias = root.join("trusted tools").join("..").join("project");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&cwd).unwrap();
    let name = Path::new("terminal-tool");
    let leaf = if cfg!(windows) {
        "terminal-tool.exe"
    } else {
        "terminal-tool"
    };
    for dir in [&bin, &cwd] {
        let file = dir.join(leaf);
        fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let forbidden = &[cwd.as_path()];
    let path = std::env::join_paths([Path::new("."), Path::new(""), &cwd, &alias]).unwrap();
    assert!(binary(name, &path, forbidden).is_err());
    let path = std::env::join_paths([&alias, &cwd, &bin]).unwrap();
    assert_eq!(binary(name, &path, forbidden).unwrap(), bin.join(leaf));
    assert_eq!(
        binary(&cwd.join(name), &path, forbidden).unwrap(),
        cwd.join(leaf)
    );
    assert!(binary(&Path::new(".").join(name), &path, forbidden).is_err());
    assert!(binary(&Path::new("rel").join(name), &path, forbidden).is_err());
    assert!(binary(name, &path, &[&cwd, &bin]).is_err());
    #[cfg(windows)]
    {
        fs::write(bin.join("terminal.cmd"), "").unwrap();
        assert!(binary(Path::new("terminal.cmd"), &path, forbidden).is_err());
        assert!(binary(&bin.join("terminal.cmd"), &path, forbidden).is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(cwd.join(leaf), bin.join("alias")).unwrap();
        assert!(binary(Path::new("alias"), &path, forbidden).is_err());
        fs::write(bin.join("not-executable"), "").unwrap();
        assert!(binary(Path::new("not-executable"), &path, forbidden).is_err());
    }
}

#[test]
fn platform_arguments_never_parse_a_folder_as_a_command_line() {
    let cwd = Path::new("/work/a & b; $(echo nope) %TEMP%! 🗃");
    let (kind, cmd) = windows_command(Path::new("custom terminal.exe"), cwd);
    assert_eq!(kind, WindowsLauncher::Console);
    assert_eq!(cmd.get_current_dir(), Some(cwd));
    assert_eq!(cmd.get_args().len(), 0);
    let (kind, wt) = windows_command(Path::new("WT.EXE"), cwd);
    assert_eq!(kind, WindowsLauncher::Wt);
    assert_eq!(wt.get_current_dir(), Some(cwd));
    assert_eq!(wt.get_args().collect::<Vec<_>>(), ["-d", "."]);
    let (kind, cmder) = windows_command(Path::new("Cmder.exe"), cwd);
    assert_eq!(kind, WindowsLauncher::Cmder);
    assert_eq!(cmder.get_current_dir(), None);
    assert_eq!(cmder.get_args().collect::<Vec<_>>(), [cwd.as_os_str()]);
    let mac = mac_command(Path::new("My Terminal.app"), cwd);
    assert_eq!(mac.get_program(), "/usr/bin/open");
    assert_eq!(
        mac.get_args().collect::<Vec<_>>(),
        [
            OsStr::new("-a"),
            OsStr::new("My Terminal.app"),
            cwd.as_os_str()
        ]
    );
    let ghostty = linux_command(Path::new("/bin/Ghostty"), cwd);
    assert_eq!(ghostty.get_current_dir(), Some(cwd));
    assert_eq!(
        ghostty.get_args().collect::<Vec<_>>(),
        ["--working-directory=/work/a & b; $(echo nope) %TEMP%! 🗃"]
    );
    let linux = linux_command(Path::new("/opt/Some tools/terminal"), cwd);
    assert_eq!(linux.get_args().len(), 0);
    assert_eq!(linux.get_current_dir(), Some(cwd));
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn linux_default_prefers_distribution_then_desktop_then_path_names() {
    assert_eq!(
        linux_defaults(
            true,
            "gnome-classic",
            "truecolor".into(),
            "xterm-256color".into()
        ),
        [
            "x-terminal-emulator",
            "gnome-terminal",
            "truecolor",
            "xterm-256color",
            "xterm"
        ]
    );
    assert_eq!(
        linux_defaults(false, "kde-plasma", "./unsafe".into(), "/tmp/bad".into()),
        ["konsole", "xterm"]
    );
}

#[test]
fn launcher_strips_internal_environment_without_disturbing_normal_shell_settings() {
    for name in [
        "DEVET_ZSH_FIXTURE",
        "VSCODE_CLI",
        "ELECTRON_RUN_AS_NODE",
        "GDK_PIXBUF_MODULE_FILE",
        "SNAP",
        "SNAP_NAME",
    ] {
        assert!(private_env(OsStr::new(name)));
    }
    for name in [
        "PATH",
        "HOME",
        "USERPROFILE",
        "TERM",
        "VSCODE_PORTABLE",
        "VSCODE_ENV_PREPEND",
        "SHELL",
    ] {
        assert!(!private_env(OsStr::new(name)));
    }
}
