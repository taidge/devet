//! A workspace setting can propose input, but each running terminal owns
//! only the rules it has been approved to send.
use super::*;
use serde_json::{Value, json};
use std::fs;

fn settings(root: &Path, rules: Option<Value>) {
    let folder = root.join(".vscode");
    fs::create_dir_all(&folder).unwrap();
    let mut config = json!({});
    if let Some(rules) = rules {
        config["terminal.integrated.autoReplies"] = rules;
    }
    fs::write(folder.join("settings.json"), config.to_string()).unwrap();
}

fn launch_review(app: &mut App) -> u64 {
    app.cmd("newTerm").unwrap();
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    assert_eq!(app.choice, 0);
    assert!(app.bottom.tabs.is_empty());
    let body = app.ui.review.get_untracked();
    assert!(body.contains("Auto replies") && body.contains("Any terminal output"));
    assert!(body.contains(r#"When "DEVET_ASK?""#));
    assert!(body.contains(r#"Send "alpha\r""#));
    app.review_id
}

#[test]
fn auto_replies_alone_require_review_and_a_changed_response_invalidates_it() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    settings(&root, Some(json!({"DEVET_ASK?": "alpha\r"})));
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let cancelled = launch_review(&mut app);
    app.finish_review(cancelled, false).unwrap();
    app.finish_review(cancelled, true).unwrap();
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());

    let changed = launch_review(&mut app);
    settings(&root, Some(json!({"DEVET_ASK?": "unreviewed\r"})));
    assert!(app.finish_review(changed, true).is_err());
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
}

#[cfg(windows)]
mod powershell {
    use super::*;
    use crate::terminal::auto_replies::Rules;
    use history_tests::{wait, wait_prompt};

    fn expect(app: &App, side: usize, rules: &Value) {
        let actual = app.bottom.at(side).unwrap().auto_replies();
        assert_eq!(actual, Rules::from_setting(Some(rules)).unwrap());
    }

    fn probe(app: &mut App, side: usize, reply: &str) {
        // Neither the trigger nor the expected output can be matched in
        // echoed input. Read-Host consumes the reply as plain test data.
        let terminal = app.bottom.at(side).unwrap();
        let old = terminal.frame().marks.last().unwrap().row;
        let command = b"$a=Read-Host ('DEVET_'+'ASK?'); Write-Output ('ACK_'+$a)\r";
        terminal.write(command).unwrap();
        let ack = format!("ACK_{reply}");
        wait(
            app,
            side,
            "PowerShell received the reviewed reply",
            |frame| {
                frame
                    .marks
                    .last()
                    .is_some_and(|m| m.row > old && m.command.is_some() && m.end.is_none())
                    && frame.lines.iter().any(|line| {
                        line.iter()
                            .map(|span| span.text.as_str())
                            .collect::<String>()
                            .trim()
                            == ack
                    })
            },
        );
    }

    fn review_current(app: &mut App) -> u64 {
        app.cmd("termApplyAutoReplies").unwrap();
        assert!(matches!(
            app.review.as_ref(),
            Some(Review::TerminalReplies(_))
        ));
        assert_eq!(app.choice, 0);
        let body = app.ui.review.get_untracked();
        assert!(body.contains(r#"When "DEVET_ASK?""#));
        assert!(body.contains(r#"Send "beta\r""#));
        app.review_id
    }

    #[test]
    #[ignore = "starts, splits and restarts isolated Windows PowerShell sessions"]
    fn approval_is_per_session_and_reload_can_only_revoke_existing_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let initial = json!({"DEVET_ASK?": "alpha\r", "OTHER_PROMPT?": "other\r"});
        let changed = json!({"DEVET_ASK?": "beta\r", "OTHER_PROMPT?": "other\r"});
        let retained = json!({"OTHER_PROMPT?": "other\r"});
        let empty = json!({});
        settings(&root, Some(initial.clone()));
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.bottom.bounds = [0., 1540., 0., 0.].map(|x| Rect {
            x,
            y: 100.,
            width: 1520.,
            height: 360.,
        });
        let approved = launch_review(&mut app);
        app.finish_review(approved, true).unwrap();
        wait_prompt(&mut app, 0);
        expect(&app, 0, &initial);
        assert!(
            app.ui.tools.sessions.get_untracked()[0]
                .detail
                .contains("Auto replies")
        );
        probe(&mut app, 0, "alpha");

        app.cmd("splitTerm").unwrap();
        assert!(app.review.is_none());
        let [owner, child] = app.bottom.pair().unwrap();
        wait_prompt(&mut app, 1);
        expect(&app, 1, &initial);
        probe(&mut app, 1, "alpha");
        settings(&root, Some(changed.clone()));
        app.reload_terminal_settings();
        for side in [0, 1] {
            expect(&app, side, &retained);
        }

        let cancelled = review_current(&mut app);
        app.finish_review(cancelled, false).unwrap();
        expect(&app, 1, &retained);
        let stale = review_current(&mut app);
        settings(&root, Some(initial));
        assert!(app.finish_review(stale, true).is_err());
        expect(&app, 1, &retained);
        settings(&root, Some(changed.clone()));
        let valid = review_current(&mut app);
        app.finish_review(valid, true).unwrap();
        expect(&app, 0, &retained);
        expect(&app, 1, &changed);
        probe(&mut app, 1, "beta");

        app.cmd("restartTerm").unwrap();
        assert!(app.review.is_none());
        let [left, replacement] = app.bottom.pair().unwrap();
        assert_eq!(left, owner);
        assert_ne!(replacement, child);
        wait_prompt(&mut app, 1);
        expect(&app, 0, &retained);
        expect(&app, 1, &changed);
        probe(&mut app, 1, "beta");

        app.cmd("termDisableAutoReplies").unwrap();
        assert!(app.review.is_none());
        expect(&app, 0, &retained);
        expect(&app, 1, &empty);
        app.reload_terminal_settings();
        expect(&app, 1, &empty);
        let valid = review_current(&mut app);
        app.finish_review(valid, true).unwrap();
        settings(&root, None);
        app.reload_terminal_settings();
        for side in [0, 1] {
            expect(&app, side, &empty);
        }
        settings(&root, Some(changed));
        app.reload_terminal_settings();
        for side in [0, 1] {
            expect(&app, side, &empty);
        }
        // Settings can be temporarily unreadable during a save. A stale
        // response must not resume even if the previous file reappears.
        let valid = review_current(&mut app);
        app.finish_review(valid, true).unwrap();
        fs::write(root.join(".vscode/settings.json"), "{").unwrap();
        app.reload_terminal_settings();
        expect(&app, 1, &empty);
        assert!(app.cmd("termApplyAutoReplies").is_err());
        assert!(
            app.ui
                .tools
                .sessions
                .get_untracked()
                .iter()
                .all(|row| !row.detail.contains("Auto replies"))
        );
        app.kill_term();
    }
}
