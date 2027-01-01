use super::*;

fn row(pid: u32, parent: u32, started: u64, name: &str) -> Process {
    Process {
        id: Identity { pid, started },
        parent,
        name: name.to_owned(),
        ..Process::default()
    }
}

fn expected(pid: u32, name: &str, has_children: bool) -> Option<Foreground> {
    Some(Foreground {
        pid: Some(pid),
        name: Some(name.into()),
        has_children,
    })
}

#[test]
fn windows_one_batch_tracks_nested_shells_and_stops_at_the_application() {
    let rows = [
        row(10, 1, 100, "PWSH.EXE"),
        row(11, 10, 110, "cmd.exe"),
        row(12, 11, 120, "cargo.exe"),
        row(13, 12, 130, "rustc.exe"),
        row(14, 10, 101, "idle-task.exe"),
        row(20, 1, 100, "git-cmd.exe"),
        row(21, 20, 110, r"C:\Git\bash.EXE"),
        // The host belongs to the same console as git-cmd. A conhost
        // underneath bash would denote a separate console (tested below).
        row(22, 20, 112, "conhost.exe"),
        row(30, 1, 10, "unrelated.exe"),
    ];
    let roots = [(rows[0].id, None), (rows[5].id, None), (rows[0].id, None)];
    let mut reads = HashSet::new();
    let batch = windows_batch(&rows, &roots, |pid| {
        assert!(reads.insert(pid), "duplicate read for {pid}");
        rows.iter().find(|r| r.id.pid == pid).map(|r| r.id.started)
    });
    assert_eq!(
        batch,
        [
            expected(12, "cargo", true),
            expected(21, "bash", true),
            expected(12, "cargo", true)
        ]
    );
    assert!(!reads.contains(&13) && !reads.contains(&22) && !reads.contains(&30));
}

#[test]
fn windows_exits_reused_pids_and_separate_consoles_do_not_take_the_title() {
    let rows = [
        row(100, 1, 40, "PowerShell.exe"),
        row(101, 100, 30, "orphan.exe"),
        row(102, 100, 50, "exited.exe"),
        row(103, 100, 60, "cmd.exe"),
        row(104, 103, 61, "visible-elsewhere.exe"),
        row(105, 103, 62, "OpenConsole.exe"),
        row(106, 100, 65, "ConHost.exe"),
        row(107, 100, 55, "active.exe"),
    ];
    let root = rows[0].id;
    let lookup = |pid| {
        rows.iter()
            .find(|r| r.id.pid == pid && pid != 102)
            .map(|r| r.id.started)
    };
    let got = windows_batch(
        &rows,
        &[
            (root, None),
            (
                Identity {
                    started: 39,
                    ..root
                },
                None,
            ),
            (
                Identity {
                    pid: 111,
                    started: 20,
                },
                None,
            ),
            (Identity::default(), None),
        ],
        lookup,
    );
    assert_eq!(got, [expected(107, "active", true), None, None, None]);
    assert_eq!(
        windows_batch(&rows[..7], &[(root, None)], lookup),
        [expected(100, "PowerShell", true)]
    );
    assert_eq!(
        windows_batch(&rows[..3], &[(root, None)], lookup),
        [expected(100, "PowerShell", false)]
    );
    assert_eq!(windows_batch(&rows, &[(root, None)], |_| None), [None]);
}

#[test]
fn windows_chains_end_at_cycles_and_ignore_stale_console_hosts() {
    let rows = [
        row(1, 2, 10, "cmd.exe"),
        row(2, 1, 10, "pwsh.exe"),
        row(3, 2, 9, "conhost.exe"),
        row(4, 4, 12, "nu.exe"),
    ];
    let got = windows_batch(&rows, &[(rows[0].id, None), (rows[3].id, None)], |pid| {
        rows.iter().find(|r| r.id.pid == pid).map(|r| r.id.started)
    });
    assert_eq!(got, [expected(2, "pwsh", true), expected(4, "nu", false)]);
}

#[test]
fn unix_only_a_live_foreground_group_leader_in_the_right_tree_supplies_a_title() {
    let rows = [
        (row(10, 1, 100, "sh"), 10),
        (row(11, 10, 110, "sleep"), 11),
        (row(12, 10, 120, "subshell"), 12),
        (row(13, 12, 121, "vim"), 13),
        (row(14, 12, 130, "pipeline"), 13),
        (row(15, 10, 90, "older"), 15),
        (row(16, 10, 200, "newer"), 16),
        (row(17, 16, 125, "reparented"), 17),
        (row(18, 19, 140, "cycle"), 18),
        (row(19, 18, 140, "cycle"), 19),
        (row(20, 1, 105, "zsh"), 20),
    ];
    let root = rows[0].0.id;
    let mut reads = HashSet::new();
    let batch = unix_batch(
        &[
            (root, Some(13)),
            (root, Some(10)),
            (root, None),
            (root, Some(0)),
            (root, Some(14)),
            (root, Some(15)),
            (root, Some(17)),
            (root, Some(18)),
            (root, Some(99)),
            (rows[10].0.id, Some(13)),
            (
                Identity {
                    started: 90,
                    ..root
                },
                None,
            ),
        ],
        |pid| {
            assert!(reads.insert(pid));
            rows.iter().find(|(row, _)| row.id.pid == pid).cloned()
        },
        |pid| if pid == 10 { vec![11, 12] } else { vec![] },
    );
    assert_eq!(batch[0], expected(13, "vim", true));
    for item in &batch[1..9] {
        assert_eq!(item, &expected(10, "sh", true));
    }
    assert_eq!(batch[9], expected(20, "zsh", false));
    assert_eq!(batch[10], None);
}

#[test]
fn invalid_roots_and_terminal_control_characters_are_filtered() {
    assert!(query(&[]).is_empty());
    assert!(identify(0).is_none());
    assert!(identify(std::process::id()).is_none());
    assert_eq!(
        foreground(42, "\u{202e}n\0a\nme\u{2069}", false)
            .name
            .as_deref(),
        Some("name")
    );
    assert_eq!(foreground(1, "\x1b\u{feff}", false).name, None);
    assert_eq!(
        foreground(1, &"字".repeat(200), false)
            .name
            .unwrap()
            .chars()
            .count(),
        128
    );
}
