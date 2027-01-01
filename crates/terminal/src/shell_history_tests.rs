use super::*;

fn snapshot(shell: &str, contents: &str) -> FileHistory {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("历史 file");
    fs::write(&file, contents).unwrap();
    let history = read(shell, &file).unwrap();
    assert_eq!(history.path, file);
    assert_eq!(history.text, contents);
    assert_eq!(fs::read(&file).unwrap(), contents.as_bytes());
    history
}

#[test]
fn explicit_paths_are_validated_without_assuming_a_default_or_opening_any_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("another user").join("archive 记录.txt");
    for shell in ["pwsh", "bash", "zsh", "fish", "python"] {
        assert!(supports(shell));
        validate_path(shell, &path).unwrap();
        assert_eq!(
            read(shell, &path).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    for shell in ["", "cmd", "unknown", "bash.exe"] {
        assert!(!supports(shell));
        assert_eq!(
            validate_path(shell, &path).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }
    for invalid in [
        PathBuf::from("relative/file"),
        PathBuf::from("~/.bash_history"),
        dir.path().join("bad\nname"),
        dir.path().join("bad\0name"),
        dir.path().join("bad\u{202e}name"),
        dir.path().join("bad\u{2069}name"),
    ] {
        assert_eq!(
            validate_path("zsh", &invalid).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            read("zsh", &invalid).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}

#[cfg(windows)]
#[test]
fn redirected_profiles_are_valid_but_devices_and_streams_are_not() {
    // Pure syntax checks. None of these locations may be probed.
    for value in [
        r"\\files.example.invalid\users\user\PSReadLine.txt",
        r"\\?\UNC\files.example.invalid\users\private history",
        r"\\?\D:\Shell history\目录.txt",
        r"C:\foo\.bash_history",
        "C:/term/com10.txt",
    ] {
        validate_path("pwsh", Path::new(value)).unwrap();
    }
    for value in [
        r"C:history",
        r"\no-drive",
        r"\\.\pipe\history",
        r"\\?\GLOBALROOT\Device\Volume\history",
        r"\\files.example.invalid\PIPE\test",
        r"\\files.example.invalid\mailslot\test",
        r"C:\dir\.zsh_history:ads",
        r"C:\dir\NUL",
        r"C:\COM1.txt",
        r"C:\dir\lpt².log",
        r"C:\dir\con .txt",
        r"C:\dir\file.",
        r"C:\dir\file ",
        r"C:\dir\CONOUT$",
        r"C:\dir\file\.",
        r"C:\dir\*.txt",
    ] {
        assert_eq!(
            validate_path("pwsh", Path::new(value)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "{value}"
        );
    }
}

#[test]
fn a_nondefault_file_is_a_frozen_multiline_snapshot_only_until_the_next_read() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("archive without an extension");
    let original = "\u{feff}Write-Output 'first'\x60\r\n  'second'\r\n";
    fs::write(&file, original).unwrap();
    let snapshot = read("pwsh", &file).unwrap();
    fs::write(&file, b"new\n").unwrap();
    assert_eq!(snapshot.path, file);
    assert_eq!(snapshot.text, original);
    assert_eq!(snapshot.commands, ["Write-Output 'first'\n  'second'"]);
    assert_eq!(read("pwsh", &file).unwrap().commands, ["new"]);
    fs::remove_file(&file).unwrap();
    assert_eq!(
        read("pwsh", &file).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[cfg(any(unix, windows))]
#[test]
fn replacing_the_checked_file_with_a_symlink_cannot_redirect_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selected");
    let target = dir.path().join("other");
    fs::write(&path, "prior\n").unwrap();
    fs::write(&target, "unexpected\n").unwrap();
    check_file(&fs::symlink_metadata(&path).unwrap()).unwrap();
    fs::remove_file(&path).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_file(&target, &path) {
        if e.raw_os_error() == Some(1314) || e.kind() == io::ErrorKind::PermissionDenied {
            eprintln!("Skipping Windows history symlink fixture: {e}");
            return; // Creating links can require developer mode or privilege.
        }
        panic!("temporary symlink: {e}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(open_file(&path).is_err());
    assert!(read("bash", &path).is_err());
}

#[cfg(unix)]
#[test]
fn replacing_the_checked_file_with_a_fifo_never_waits_for_a_writer() {
    use std::{ffi::CString, os::unix::ffi::OsStrExt, sync::mpsc, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selected");
    fs::write(&path, "prior\n").unwrap();
    check_file(&fs::symlink_metadata(&path).unwrap()).unwrap();
    fs::remove_file(&path).unwrap();
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: a NUL-terminated path in our private temporary directory.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        tx.send(open_file(&path).is_err() && read("bash", &path).is_err())
            .unwrap();
    });
    assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap());
    worker.join().unwrap();
}

#[test]
fn resolves_only_supplied_absolute_directories_without_opening_files() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("XDG data");
    let roaming = dir.path().join("roaming");
    let env = |key: &str| match key {
        "XDG_DATA_HOME" => Some(data.clone()),
        "APPDATA" => Some(roaming.clone()),
        _ => None,
    };
    for (shell, leaf) in [
        ("bash", ".bash_history"),
        ("zsh", ".zsh_history"),
        ("python", ".python_history"),
    ] {
        assert_eq!(default_path(shell, &home, env), Some(home.join(leaf)));
        assert!(default_path(shell, Path::new("relative"), env).is_none());
    }
    let expected = if cfg!(windows) {
        roaming.join("Microsoft/Windows/PowerShell/PSReadLine/ConsoleHost_history.txt")
    } else {
        data.join("powershell/PSReadLine/ConsoleHost_history.txt")
    };
    assert_eq!(default_path("pwsh", &home, env), Some(expected));
    #[cfg(windows)]
    assert!(
        default_path("pwsh", &home, env)
            .unwrap()
            .strip_prefix(&roaming)
            .unwrap()
            .as_os_str()
            .to_string_lossy()
            .chars()
            .all(|c| c != '/')
    );
    assert_eq!(
        default_path("fish", &home, env),
        Some(data.join("fish/fish_history"))
    );
    assert_eq!(
        default_path("fish", &home, |_| Some("relative".into())),
        Some(home.join(".local/share/fish/fish_history"))
    );
    assert_eq!(
        default_path("pwsh", &home, |_| None),
        (!cfg!(windows))
            .then(|| home.join(".local/share/powershell/PSReadLine/ConsoleHost_history.txt"))
    );
    assert_eq!(default_path("cmd", &home, env), None);
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
}

#[test]
fn bash_honors_quoted_lines_backslash_syntax_and_timestamp_records() {
    let ordinary = snapshot(
        "bash",
        concat!(
            "echo 'one\n\nthree'\n",
            "echo \"escaped \\\" quote\"\n",
            "git log \\\n  --oneline\n",
            "echo ok # don't join\n",
            "echo 'incomplete\n"
        ),
    );
    assert_eq!(
        ordinary.commands,
        [
            "echo ok # don't join",
            "git log \\\n  --oneline",
            "echo \"escaped \\\" quote\"",
            "echo 'one\n\nthree'",
        ]
    );
    let stamped = snapshot(
        "bash",
        "earlier\n#1677351831\nfor x in a b; do\n  echo \"$x\"\ndone\n#1677351832\nlater\n",
    );
    assert_eq!(
        stamped.commands,
        ["later", "for x in a b; do\n  echo \"$x\"\ndone", "earlier"]
    );
}

#[test]
fn pwsh_odd_trailing_backticks_continue_without_touching_inline_escapes() {
    let h = snapshot(
        "pwsh",
        concat!(
            "\u{feff}Write-Output '原文'\r\n",
            "Write-Output \"a`n\"`\r\n",
            "`\r\n",
            "  next\r\n",
            "literal``\r\n",
            "escaped```\nsecond\n",
            "unfinished`\n",
        ),
    );
    assert_eq!(
        h.commands,
        [
            "escaped``\nsecond",
            "literal``",
            "Write-Output \"a`n\"\n\n  next",
            "Write-Output '原文'",
        ]
    );
}

#[test]
fn zsh_preserves_embedded_semicolons_and_non_header_text() {
    let h = snapshot(
        "zsh",
        ": 1655252330:0;echo first; echo second\\\n\\\ncontinued\n: 1655252332:1;whoami\n",
    );
    assert_eq!(
        h.commands,
        ["whoami", "echo first; echo second\n\ncontinued"]
    );
    let plain = snapshot("zsh", "echo : 1:0;body\nfirst\\\r\nsecond\r\nlast");
    assert_eq!(plain.commands, ["last", "first\nsecond", "echo : 1:0;body"]);
}

#[test]
fn fish_decodes_only_history_escapes_and_ignores_metadata() {
    let h = snapshot(
        "fish",
        concat!(
            "- cmd: echo hello\\nworld\n  when: 12770000\n",
            "  paths:\n    - /tmp/entry\n",
            "- cmd: printf '%s\\\\n' a b\n",
            "- cmd: echo a \\\\\\nb\n",
            "  - cmd: not a root record\n",
            "- cmd: echo \\q\n",
        ),
    );
    assert_eq!(
        h.commands,
        [
            "echo \\q",
            "echo a \\\nb",
            "printf '%s\\n' a b",
            "echo hello\nworld"
        ]
    );
}

#[test]
fn python_and_other_shells_keep_latest_occurrence_and_original_whitespace() {
    for shell in ["python", "zsh", "bash", "pwsh"] {
        let h = snapshot(shell, "repeat\n\n    \n  spaced  \nlast\nrepeat\n");
        assert_eq!(h.commands, ["repeat", "last", "  spaced  "]);
    }
    let input = (0..1100).map(|i| format!("{i}\n")).collect::<String>() + "1098\n1098\nold\n";
    let h = snapshot("python", &input);
    assert_eq!(h.commands.len(), 1000);
    assert_eq!(h.commands[0], "old");
    assert_eq!(h.commands[1], "1098");
    assert_eq!(h.commands[2], "1099");
    assert_eq!(h.commands.last().unwrap(), "101");
}

#[test]
fn rejects_whole_unsafe_or_oversized_entries_including_their_tails() {
    let exact = "界".repeat(2730) + "ab";
    assert_eq!(exact.len(), COMMAND_BYTES);
    let input = format!(
        "{exact}\n{exact}x`\nnever offer tail\nunsafe\u{202e}text\nbad\x1b[31m`\nalso rejected\nsafe\n"
    );
    assert_eq!(snapshot("pwsh", &input).commands, ["safe", exact.as_str()]);
    for bad in ['\r', '\t', '\0', '\u{7f}', '\u{85}', '\u{2028}', '\u{2067}'] {
        assert!(
            snapshot("python", &format!("bad{bad}command"))
                .commands
                .is_empty()
        );
    }
    let many = "x".repeat(MAX_BYTES);
    assert!(snapshot("python", &many).commands.is_empty());
}

#[test]
fn read_errors_are_bounded_and_do_not_quote_untrusted_data() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("data");
    assert_eq!(
        read("cmd", &file).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
    assert_eq!(
        read("bash", &file).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        read("python", dir.path()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    fs::write(&file, b"private command\n\xff").unwrap();
    let error = read("fish", &file).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(!error.to_string().contains("private"));
    fs::File::create(&file)
        .unwrap()
        .set_len(MAX_BYTES as u64 + 1)
        .unwrap();
    assert_eq!(
        read("pwsh", &file).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[cfg(unix)]
#[test]
fn links_and_sockets_are_not_followed_or_read() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("data");
    let alias = dir.path().join("alias");
    let socket = dir.path().join("socket");
    fs::write(&plain, b"test").unwrap();
    std::os::unix::fs::symlink(&plain, &alias).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    for file in [alias, socket] {
        assert_eq!(
            read("bash", &file).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
