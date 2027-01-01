use super::*;

fn transcript(command: &str, output: &str, code: i32) -> String {
    let output = output.replace('\n', "\r\n");
    format!(
        "\x1b]633;A\x07$ \x1b]633;B\x07{command}\r\n\x1b]633;C\x07{output}\x1b]633;D;{code}\x07"
    )
}

fn fixes(command: &str, output: &str, code: i32) -> Vec<QuickFix> {
    let sample = transcript(command, output, code);
    Buffer::from_ansi(5, 37, 1024, sample.as_bytes(), 90, 42).quick_fixes(90)
}

fn example(source: &'static str, command: &str) -> QuickFix {
    QuickFix {
        source,
        fix: Fix::Command(command.into()),
    }
}

const OPTION: &str = "error: did you mean \x60--short\x60 (with two dashes)?\n";

#[test]
fn option_correction_requires_a_real_whole_argument_and_the_last_two_lines() {
    assert_eq!(
        fixes("git status -short -- 路径", OPTION, 129),
        [example("Git Two Dashes", "git status --short -- 路径")]
    );
    for command in [
        "git status -shorter",
        "git status --short",
        "echo git status -short",
        "git status",
    ] {
        assert!(fixes(command, OPTION, 1).is_empty(), "{command}");
    }
    assert!(fixes("git status -short", OPTION, 0).is_empty());
    assert!(fixes("git status -short", &format!("{OPTION}other\n"), 1).is_empty());
}

#[test]
fn similar_commands_preserve_order_and_arguments_and_reject_shell_fragments() {
    let output = "git: 'sttaus' is not a git command. See 'git --help'.\n\n\
                  The most similar commands are\n\tstatus\n\tstash\n\tstatus\n\tbad;command\n";
    assert_eq!(
        fixes("git   sttaus -s", output, 1),
        [
            example("Git Similar", "git   status -s"),
            example("Git Similar", "git   stash -s")
        ]
    );
    assert_eq!(
        fixes(
            "git.exe staus -s",
            "The most similar command is\n  status\n",
            1
        ),
        [example("Git Similar", "git.exe status -s")]
    );
    assert!(fixes("git sttaus", output, 0).is_empty());
    assert!(fixes("git sttaus", "The most similar command is\n $(unsafe)\n", 1).is_empty());
}

#[test]
fn upstream_suggestion_accepts_nested_names_but_never_refspecs_or_shell_syntax() {
    let output = "fatal: The current branch feat has no upstream branch.\n\
                  To push the current branch and set the remote as upstream, use\n\n    \
                  git push --set-upstream origin feat/界面\n\n\
                  To have this happen automatically for branches without a tracking\n\
                  upstream, see 'push.autoSetupRemote' in 'git help config'.\n\n";
    assert_eq!(
        fixes("git push", output, 128),
        [example(
            "Git Push Set Upstream",
            "git push --set-upstream origin feat/界面"
        )]
    );
    assert!(fixes("git push", output, 0).is_empty());
    assert!(fixes("git fetch", output, 1).is_empty());
    for name in [
        "",
        "+topic",
        "--force",
        "main:other",
        "x;echo",
        "x&&exit",
        "x | foo",
        "x$(echo)",
        "a.lock/b",
        "a/.b",
        "a..b",
        "x//y",
        "topic/",
        "x\u{202e}y",
        "x\x1b[8msecret\x1b[28m",
        "x --mirror",
        "%OS%",
        "refs/heads/unsafe",
    ] {
        let output = format!("git push --set-upstream origin {name}\n");
        assert!(fixes("git push", &output, 1).is_empty(), "{name:?}");
    }
}

#[test]
fn successful_git_status_and_github_push_have_separate_tail_windows() {
    let message = "Your branch is behind 'origin/main' by 2 commits, and can be fast-forwarded.\n";
    assert_eq!(
        fixes("git status", message, 0),
        [example("Git Fast Forward Pull", "git pull")]
    );
    assert!(fixes("git status", message, 1).is_empty());
    assert!(fixes("git status", &format!("{message}{}", "row\n".repeat(8)), 0).is_empty());
    let link = "https://github.com/team/repo/pull/new/topic/界面";
    let output = format!(
        "remote: Create a pull request for 'topic/界面' on GitHub by visiting:\n\
                          remote:      {link}\nremote:\nTo github.com:team/repo.git\n\
                          * [new branch]      topic/界面 -> topic/界面\n"
    );
    let expected = QuickFix {
        source: "Git Create PR",
        fix: Fix::Open(link.to_owned()),
    };
    assert_eq!(fixes("git push origin topic/界面", &output, 0), [expected]);
    let short = "https://github.com/team/repo/pull/new/feature%2Ffoo";
    assert_eq!(
        fixes("git push", &format!("remote: {short}\n"), 0)[0].fix,
        Fix::Open(short.into())
    );
    assert!(fixes("git push", &output, 1).is_empty());
    assert!(fixes("git status", &output, 0).is_empty());
    assert!(fixes("git push", &format!("{output}{}", "row\n".repeat(16)), 0).is_empty());
    for link in [
        "http://github.com/team/repo/pull/new/x",
        "https://github.com@other.invalid/t/r/pull/new/x",
        "https://github.com/t/r/pull/new/%2E%2E/edit",
        "https://github.com/t/r/pull/new/x%0Afoo",
        "https://github.com/t/r/pull/new/x welcome",
        "https://github.com/t/r/pull/new/",
    ] {
        assert!(
            fixes("git push", &format!("remote: {link}\n"), 0).is_empty(),
            "{link}"
        );
    }
}

#[test]
fn free_port_requires_nonzero_in_range_four_or_five_digit_failure() {
    for (output, port) in [
        (
            "Error: listen EADDRINUSE: address already in use :::3000",
            3000,
        ),
        ("Unable to bind 127.0.0.1:65535", 65535),
        ("can't listen on port 8080", 8080),
        ("listen EADDRINUSE localhost:5000", 5000),
    ] {
        assert_eq!(
            fixes("node server", output, 1),
            [QuickFix {
                source: "Free Port",
                fix: Fix::FreePort(port)
            }]
        );
        assert!(fixes("node server", output, 0).is_empty());
    }
    for port in [
        "0",
        "0000",
        "80",
        "99999",
        "65536",
        "300000",
        "3000x",
        "3000\x1b[8m1",
    ] {
        assert!(
            fixes("node", &format!("can't listen on port {port}"), 1).is_empty(),
            "{port}"
        );
    }
    let output = format!("can't listen on port 3000\n{}", "line\n".repeat(30));
    assert!(fixes("node", &output, 1).is_empty());
}

#[test]
fn same_row_boundaries_hidden_commands_and_separate_occurrences_cannot_leak() {
    let sample = concat!(
        "\x1b]133;B\x07cmd\x1b]133;C\x07can't listen on port 5000\x1b]133;D;1\x07\r\n",
        "\x1b]133;B\x07cmd\x1b]133;C\x07none\x1b]133;D;1\x07can't listen on port 7000\r\n",
        "\x1b]133;B\x07cmd\x1b]133;C\x07can't listen on port 6000\x1b]133;D\x07\r\n",
        "\x1b]133;B\x07cmd\x1b]133;C\x07can't listen on port 9000",
    );
    let b = Buffer::from_ansi(2, 50, 50, sample.as_bytes(), 70, 1);
    assert_eq!(b.quick_fixes(70)[0].fix, Fix::FreePort(5000));
    for row in [69, 71, 72, 73, 74] {
        assert!(b.quick_fixes(row).is_empty());
    }
    assert!(fixes("git \x1b[8mhidden\x1b[28m status -short", OPTION, 1).is_empty());
    assert!(fixes("echo can't listen on port 7000", "failed", 1).is_empty());
    let huge = format!("{}can't listen on port 7000", "x".repeat(8192));
    assert!(fixes("node", &huge, 1).is_empty());
    let old = transcript("git status -short", OPTION, 1) + &"row\r\n".repeat(20);
    let trimmed = Buffer::from_ansi(2, 50, 5, old.as_bytes(), 80, 2);
    assert!(trimmed.quick_fixes(80).is_empty());
}
