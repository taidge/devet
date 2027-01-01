//! Editor-to-terminal commands must deliver only the reviewed input and
//! never broadcast to the neighboring PTY.
use super::*;

#[test]
fn empty_input_and_untitled_files_do_not_start_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    app.cmd("new").unwrap();
    assert!(app.cmd("termRunSelected").is_err());
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "  \t\n  Write-Output SHOULD_NOT_RUN\n");
    ed.set_head(1, false);
    assert!(app.cmd("termRunSelected").is_err());
    let (_, ed) = app.active().unwrap();
    // A blank selection must not fall back to its non-empty enclosing line.
    ed.set_head(4, false);
    ed.set_head(6, true);
    assert!(app.cmd("termRunSelected").is_err());
    assert!(app.cmd("termRunFile").is_err());
    assert!(app.cmd("termSendSequence").is_err());
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
}

#[cfg(windows)]
mod powershell {
    use super::*;
    use std::fs;

    fn workbench(win: &WindowApp, root: &Path) -> App {
        let mut app = create(win, root);
        app.bottom.bounds = [0., 2410., 0., 0.].map(|x| Rect {
            x,
            y: 100.,
            width: 2400.,
            height: 300.,
        });
        app
    }

    fn completed(app: &mut App, side: usize, command: &str, marker: &str) {
        // Wait for actual output, not the echo of the command or the shell's
        // first prompt, which may arrive after the editor has requested a run.
        history_tests::wait(app, side, marker, |frame| {
            history_tests::input_prompt(frame)
                && frame.lines.iter().any(|line| {
                    line.iter()
                        .map(|span| span.text.as_str())
                        .collect::<String>()
                        .trim()
                        == marker
                })
        });
        let mut buffer = app.bottom.at(side).unwrap().source().capture();
        let history = buffer.recent_commands();
        let latest = history.first().expect("a completed PowerShell command");
        assert_eq!(latest.command, command);
        assert_eq!(latest.exit, Some(0));
        assert_eq!(buffer.command_output(latest).trim(), marker);
    }

    fn launch_review(app: &mut App) -> u64 {
        app.cmd("termRunSelected").unwrap();
        assert!(matches!(
            app.review.as_ref(),
            Some(Review::TerminalProfile(_))
        ));
        assert!(app.bottom.tabs.is_empty());
        app.review_id
    }

    #[test]
    #[ignore = "runs a local editor line on a restarted PowerShell PTY without shell integration"]
    fn restarted_plain_prompt_does_not_receive_a_previous_generation_run() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let folder = root.join(".vscode");
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("settings.json"),
            r#"{"terminal.integrated.shellIntegration.enabled":false}"#,
        )
        .unwrap();
        let file = root.join("local.txt");
        fs::write(
            &file,
            "Write-Output ('OLD_' + 21)\nWrite-Output ('NEW_' + 42)\n",
        )
        .unwrap();
        let win = WindowApp::new();
        let mut app = workbench(&win, &root);
        app.open(file.clone(), Some((1, 1))).unwrap();
        app.cmd("termRunSelected").unwrap();
        let old = app.bottom.session_id(0).unwrap();
        app.cmd("restartTerm").unwrap();
        assert_ne!(app.bottom.session_id(0), Some(old));
        assert!(app.bottom.current().unwrap().pending_run.is_none());
        app.open(file, Some((2, 1))).unwrap();
        app.cmd("termRunSelected").unwrap();
        app.terminal_run_timeout(old);
        let frame = history_tests::wait(&mut app, 0, "restarted plain PowerShell", |f| {
            f.lines.iter().any(|line| {
                line.iter()
                    .map(|s| s.text.as_str())
                    .collect::<String>()
                    .trim()
                    == "NEW_42"
            })
        });
        assert!(frame.marks.is_empty());
        assert!(
            !frame
                .lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("OLD_"))
        );
        let current = app.bottom.current().unwrap();
        assert!(!current.awaiting_powershell && current.pending_run.is_none());
        app.kill_term();
    }

    #[test]
    #[ignore = "runs a reviewed editor selection in a new integrated PowerShell ConPTY"]
    fn a_selection_is_delivered_only_after_confirming_the_same_document_revision() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let folder = root.join(".vscode");
        fs::create_dir_all(&folder).unwrap();
        let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let settings = serde_json::json!({
            "terminal.integrated.profiles.windows": {
                "Run Fixture": {"path": shell, "args": ["-NoLogo", "-NoProfile"]}
            },
            "terminal.integrated.defaultProfile.windows": "Run Fixture"
        });
        fs::write(folder.join("settings.json"), settings.to_string()).unwrap();
        let file = root.join("selection.txt");
        let selected = "  Write-Output DEVET_SELECTED";
        let source = format!("# 前缀{selected}; Write-Output OUTSIDE\n");
        fs::write(&file, &source).unwrap();
        let start = source.find(selected).unwrap();
        let select = |app: &mut App| {
            let (_, ed) = app.active().unwrap();
            ed.set_head(start + selected.len(), false);
            ed.set_head(start, true);
        };
        let win = WindowApp::new();
        let mut app = workbench(&win, &root);
        app.open(file, None).unwrap();
        select(&mut app);
        let canceled = launch_review(&mut app);
        let preview = app.ui.review.get_untracked();
        assert!(preview.contains(selected) && !preview.contains("OUTSIDE"));
        app.finish_review(canceled, false).unwrap();
        app.finish_review(canceled, true).unwrap();
        assert!(app.bottom.tabs.is_empty());

        let stale = launch_review(&mut app);
        // Even the same selected bytes must not authorize a modified document.
        let (doc, ed) = app.active().unwrap();
        ed.set_head(doc.text.len(), false);
        ed.insert(doc, "# revised\n");
        select(&mut app);
        app.edited();
        assert!(app.finish_review(stale, true).is_err());
        assert!(app.bottom.tabs.is_empty());
        let fresh = launch_review(&mut app);
        app.finish_review(fresh, true).unwrap();
        assert_eq!(app.bottom.tabs.len(), 1);
        completed(&mut app, 0, selected, "DEVET_SELECTED");
        app.kill_term();
    }

    fn send(app: &mut App, raw: &str) {
        app.cmd("termSendSequence").unwrap();
        app.act(Action::Filter(raw.into())).unwrap();
        app.cmd("choose").unwrap();
    }

    #[test]
    #[ignore = "runs a temporary batch file and sends text to a split PowerShell ConPTY"]
    fn quoted_file_launches_a_shell_then_line_and_sequence_target_only_the_active_pane() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let file = root.join("author's demo.cmd");
        fs::write(&file, "@echo DEVET_ACTIVE_FILE\r\n").unwrap();
        let line = root.join("line.txt");
        fs::write(&line, "# previous\n  Write-Output DEVET_LINE   \n# next\n").unwrap();
        let win = WindowApp::new();
        let mut app = workbench(&win, &root);
        app.open(file.clone(), None).unwrap();
        assert!(app.bottom.tabs.is_empty());
        app.cmd("termRunFile").unwrap();
        let quoted = format!("& '{}'", file.to_string_lossy().replace('\'', "''"));
        completed(&mut app, 0, &quoted, "DEVET_ACTIVE_FILE");
        let first = app.bottom.session_id(0).unwrap();
        app.cmd("splitTerm").unwrap();
        history_tests::wait_prompt(&mut app, 1);
        let pair = app.bottom.pair().unwrap();
        assert_eq!(pair[0], first);
        assert_eq!(app.bottom.side(), 1);
        app.open(line, Some((2, 8))).unwrap();
        app.cmd("termRunSelected").unwrap();
        completed(&mut app, 1, "Write-Output DEVET_LINE", "DEVET_LINE");

        // The first half is input only. The second half supplies both the
        // remaining text and the one explicit carriage return.
        send(&mut app, r"Write-Output\x20DEVET_SEQUENCE");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            app.poll();
            let input = app.bottom.at(1).unwrap().completion_prompt();
            if input
                .as_ref()
                .is_some_and(|p| p.text == "Write-Output DEVET_SEQUENCE")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "expected unsubmitted input, got {input:?}"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        // The editor must not silently append its current line to this draft.
        assert!(app.cmd("termRunSelected").is_err());
        send(&mut app, r"\x5fOK\r");
        completed(
            &mut app,
            1,
            "Write-Output DEVET_SEQUENCE_OK",
            "DEVET_SEQUENCE_OK",
        );
        assert_eq!(app.bottom.pair(), Some(pair));
        let left = app
            .bottom
            .at(0)
            .unwrap()
            .source()
            .capture()
            .recent_commands();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].command, quoted);
        app.kill_term();
    }
}
