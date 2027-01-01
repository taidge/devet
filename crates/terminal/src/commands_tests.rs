use super::*;

fn file(leaf: &str) -> String {
    let base = if cfg!(windows) {
        "C:/工作区"
    } else {
        "/工作区"
    };
    format!("{base}/{leaf}")
}

#[test]
fn powershell_invokes_literal_paths_and_splits_smart_quotes() {
    let path = file("Sue's (test) $HOME & $(whoami).cmd");
    assert_eq!(
        prepare_path("PowerShell.EXE", Path::new(&path)).unwrap(),
        format!("& '{}'", file("Sue''s (test) $HOME & $(whoami).cmd"))
    );
    let smart = file("it’s “my” file.ps1");
    assert_eq!(
        prepare_path("pwsh", Path::new(&smart)).unwrap(),
        format!(
            "& ('{}' + [char]8217 + 's ' + [char]8220 + 'my' + [char]8221 + ' file.ps1')",
            file("it")
        )
    );
    let simple = file("run.ps1");
    assert_eq!(
        prepare_path("pwsh", Path::new(&simple)).unwrap(),
        format!("& '{simple}'")
    );
}

#[test]
fn command_prompt_protects_separators_and_rejects_variable_expansion() {
    let path = file("a & b (1) ^.cmd");
    assert_eq!(
        prepare_path("CMD", Path::new(&path)).unwrap(),
        format!("\"{path}\"")
    );
    for leaf in [
        "a\"b.cmd",
        "%TEMP%.cmd",
        "!PATH!.cmd",
        "unsafe|file",
        ">file",
        "<file",
    ] {
        assert!(prepare_path("cmd", Path::new(&file(leaf))).is_err());
    }
    assert!(prepare_path("cmd", Path::new(&file(&"x".repeat(8190)))).is_err());
}

#[test]
fn posix_and_fish_preserve_literal_metacharacters() {
    let name = file("it's $(id) ; & $HOME");
    for shell in ["sh", "bash", "ksh", "zsh", "dash"] {
        assert_eq!(
            prepare_path(shell, Path::new(&name)).unwrap(),
            format!("'{}'", file("it'\\''s $(id) ; & $HOME"))
        );
    }
    assert_eq!(
        prepare_path("fish", Path::new(&name)).unwrap(),
        format!("'{}'", file("it\\'s $(id) ; & $HOME"))
    );
    #[cfg(unix)]
    {
        assert_eq!(
            prepare_path("bash", Path::new(r"/x/a\b")).unwrap(),
            r"'/x/a\b'"
        );
        assert_eq!(
            prepare_path("fish", Path::new(r"/x/a\b")).unwrap(),
            r"'/x/a\\b'"
        );
    }
    #[cfg(windows)]
    assert_eq!(
        prepare_path("bash", Path::new(r"C:\x\a b")).unwrap(),
        "'C:/x/a b'"
    );
}

#[test]
fn invalid_paths_cannot_turn_into_different_commands() {
    for shell in ["pwsh", "cmd", "sh", "fish"] {
        assert!(prepare_path(shell, Path::new("../file")).is_err());
        for control in ['\0', '\n', '\r', '\t', '\x1b', '\u{2028}', '\u{202e}'] {
            assert!(prepare_path(shell, Path::new(&file(&format!("a{control}b")))).is_err());
        }
    }
    assert!(prepare_path("python", Path::new(&file("run.py"))).is_err());
    #[cfg(unix)]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        assert!(prepare_path("sh", Path::new(OsStr::from_bytes(b"/tmp/\xff"))).is_err());
    }
}

#[test]
fn sequence_decodes_only_complete_ascii_hex_pairs_and_named_breaks() {
    assert_eq!(unescape_sequence(r"a\nb\r\x1b[A\xZZ"), "a\nb\r\x1b[A\\xZZ");
    assert_eq!(unescape_sequence(r"\x00\xFF\xfF\x0a1"), "\0ÿÿ\n1");
    assert_eq!(unescape_sequence(r"\x5cn"), r"\n");
    assert_eq!(unescape_sequence(r"\\n"), "\\\n");
    for literal in [
        r"\", r"\x", r"\xZ", r"\x+1", r"\t", r"\X01", r"\x你", r"\x1你",
    ] {
        assert_eq!(unescape_sequence(literal), literal);
    }
    assert_eq!(unescape_sequence(r"中文\xzz\x41\q"), r"中文\xzzA\q");
}
