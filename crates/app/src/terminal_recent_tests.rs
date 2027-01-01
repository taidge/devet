//! Recent items are shared across sessions. Delivery is bound to the session
//! that opened the picker, not to the one that originally ran the command.
use super::*;
use history_tests::{run, wait_prompt};
use std::fs;

const COMMANDS: &str = "termRecentCommand";
const DIRECTORIES: &str = "termRecentDirectory";

fn entries(app: &App) -> Vec<ui::Item> {
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .filter(|row| matches!(row.action, Action::TermRecent(_, _, RecentOp::Edit)))
        .collect()
}

fn op(app: &App, expected: RecentOp) -> Action {
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .map(|row| row.action)
        .find(|action| matches!(action, Action::TermRecent(_, _, kind) if *kind == expected))
        .unwrap_or_else(|| panic!("missing recent action {expected:?}"))
}

fn apply(app: &mut App, expected: RecentOp) {
    let action = op(app, expected);
    app.act(action).unwrap();
}

fn limit(app: &mut App, count: usize) {
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let settings = serde_json::json!({"terminal.integrated.shellIntegration.history": count});
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
}

#[test]
#[ignore = "records a bounded history in a temporary terminal session"]
fn recent_limit_removal_and_disabled_collection_apply_to_the_workbench() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    limit(&mut app, 2);
    app.cmd(COMMANDS).unwrap();
    assert_eq!(app.bottom.tabs.len(), 1);
    assert!(entries(&app).is_empty());
    app.cmd("dismiss").unwrap();
    wait_prompt(&mut app, 0);
    for command in ["echo FIRST", "echo SECOND", "echo THIRD", "echo SECOND"] {
        run(&mut app, 0, command);
    }
    app.cmd(COMMANDS).unwrap();
    let rows = entries(&app);
    assert_eq!(
        rows.iter()
            .map(|row| row.label.as_str())
            .collect::<Vec<_>>(),
        ["echo SECOND", "echo THIRD"]
    );
    app.act(rows[1].action.clone()).unwrap();
    assert_eq!(app.ui.filter.get_untracked(), "echo THIRD");
    apply(&mut app, RecentOp::Remove);
    assert_eq!(app.ui.palette.get_untracked(), COMMANDS);
    assert_eq!(entries(&app).len(), 1);
    app.cmd("dismiss").unwrap();
    // Reopening the picker must not re-import the removed scrollback mark.
    app.cmd(COMMANDS).unwrap();
    let rows = entries(&app);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "echo SECOND");
    app.cmd("dismiss").unwrap();

    limit(&mut app, 0);
    run(&mut app, 0, "echo NOT-RECORDED");
    for cmd in [COMMANDS, DIRECTORIES] {
        app.cmd(cmd).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), cmd);
        assert!(entries(&app).is_empty());
        app.cmd("dismiss").unwrap();
    }
    app.kill_term();
}

#[cfg(windows)]
mod powershell {
    use super::*;
    use crate::terminal::Directory;
    use history_tests::{split, wait};

    const PEER: &str = "Add-Content -Encoding ascii -Path events.log -Value BLUE";
    const CURRENT: &str = "Write-Output RIGHT";
    const EDITED: &str = "Add-Content -Encoding ascii -Path events.log -Value EDITED";

    fn receipts(root: &Path) -> String {
        fs::read_to_string(root.join("events.log"))
            .unwrap()
            .replace("\r\n", "\n")
    }

    fn prompt(app: &App) -> usize {
        let frame = app.bottom.term().unwrap().frame();
        frame.marks.last().unwrap().row
    }

    fn completed(app: &mut App, previous: usize, command: &str) {
        wait(app, 1, command, |frame| {
            frame.marks.last().is_some_and(|mark| {
                mark.row > previous && mark.command.is_some() && mark.end.is_none()
            })
        });
        let mut buffer = app.bottom.at(1).unwrap().source().capture();
        let commands = buffer.recent_commands();
        assert_eq!(commands[0].command, command);
        assert_eq!(commands[0].exit, Some(0));
    }

    fn preview_and_pin(app: &mut App) {
        let before = prompt(app);
        app.cmd(COMMANDS).unwrap();
        let rows = entries(app);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, CURRENT);
        assert!(rows[0].detail.contains("Current session"));
        assert_eq!(rows[1].label, PEER);
        assert!(rows[1].detail.contains("Other session"));
        app.act(Action::Filter("bLuE".into())).unwrap();
        assert_eq!(entries(app).len(), 1);
        app.act(rows[0].action.clone()).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), COMMANDS);
        app.cmd("choose").unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "termRecentEdit");
        assert_eq!(app.ui.filter.get_untracked(), PEER);
        let cancelled = op(app, RecentOp::Run);
        app.cmd("dismiss").unwrap();
        assert_eq!(app.ui.palette.get_untracked(), COMMANDS);
        assert_eq!(app.ui.filter.get_untracked(), "bLuE");
        app.act(cancelled).unwrap();
        app.cmd("dismiss").unwrap();
        assert_eq!(app.focus, Focus::Terminal);
        assert_eq!(prompt(app), before);

        app.cmd(COMMANDS).unwrap();
        app.act(entries(app)[1].action.clone()).unwrap();
        apply(app, RecentOp::Pin);
        let pinned = entries(app);
        assert_eq!(pinned[0].label, PEER);
        assert!(pinned[0].detail.contains("Pinned"));
        app.act(pinned[0].action.clone()).unwrap();
        apply(app, RecentOp::Pin);
        let unpinned = entries(app);
        assert_eq!(unpinned[0].label, CURRENT);
        assert!(!unpinned[1].detail.contains("Pinned"));
        app.act(unpinned[1].action.clone()).unwrap();
        apply(app, RecentOp::Back);
        app.cmd("dismiss").unwrap();
        assert_eq!(receipts(&app.root), "BLUE\nBLUE\n");
    }

    fn insert_then_run(app: &mut App) {
        let before = prompt(app);
        app.cmd(COMMANDS).unwrap();
        app.act(Action::Filter("BLUE".into())).unwrap();
        apply(app, RecentOp::Edit);
        apply(app, RecentOp::Insert);
        assert!(app.ui.palette.get_untracked().is_empty());
        assert_eq!(app.focus, Focus::Terminal);
        let frame = wait(app, 1, "input without Enter", |frame| {
            frame
                .lines
                .iter()
                .flatten()
                .any(|span| span.text.contains("BLUE"))
        });
        // Render spans omit spaces between differently coloured tokens.
        // Read the original grid to verify the exact pending command.
        let mark = frame.marks.last().unwrap();
        let mut buffer = app.bottom.at(1).unwrap().source().capture();
        let start = (mark.command.unwrap(), mark.command_col);
        let text = buffer.text(start, (buffer.bottom(), frame.cols));
        assert_eq!(text.trim_end(), PEER);
        assert_eq!(prompt(app), before);
        assert_eq!(receipts(&app.root), "BLUE\nBLUE\n");
        // Finish the pending line with WhatIf. Its transcript proves both
        // that the insertion was exact and that only this Enter ran it.
        app.term_write(b" -WhatIf\r");
        completed(app, before, &format!("{PEER} -WhatIf"));
        assert_eq!(receipts(&app.root), "BLUE\nBLUE\n");
        let before = prompt(app);
        app.cmd(COMMANDS).unwrap();
        app.act(Action::Filter("RIGHT".into())).unwrap();
        apply(app, RecentOp::Edit);
        let stale = op(app, RecentOp::Run);
        app.act(Action::Filter(EDITED.into())).unwrap();
        assert_eq!(app.ui.review.get_untracked(), EDITED);
        app.act(stale).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "termRecentEdit");
        apply(app, RecentOp::Run);
        completed(app, before, EDITED);
        assert_eq!(receipts(&app.root), "BLUE\nBLUE\nEDITED\n");
    }

    fn visit_quoted_directory(app: &mut App) {
        let target = app.root.join("owner's 目录");
        fs::create_dir(&target).unwrap();
        run(
            app,
            0,
            "Set-Location -LiteralPath (Get-Item owner*).FullName",
        );
        let expected = format!(
            "Set-Location -LiteralPath '{}'",
            target.to_string_lossy().replace('\'', "''")
        );
        let before = prompt(app);
        app.cmd(DIRECTORIES).unwrap();
        app.act(Action::Filter("owner's 目录".into())).unwrap();
        assert_eq!(entries(app).len(), 1);
        apply(app, RecentOp::Edit);
        assert_eq!(app.ui.filter.get_untracked(), expected);
        assert_eq!(app.ui.review.get_untracked(), expected);
        assert_eq!(app.bottom.side(), 1);
        let current = &app.bottom.tabs[1].directory;
        assert!(matches!(current, Directory::Local(dir) if dir.as_path() == app.root.as_path()));
        apply(app, RecentOp::Run);
        completed(app, before, &expected);
        let current = &app.bottom.tabs[1].directory;
        assert!(matches!(current, Directory::Local(dir) if dir.as_path() == target.as_path()));
    }

    #[test]
    #[ignore = "uses PowerShell prompt integration in two PTYs and one replacement"]
    fn a_shared_history_can_only_send_input_to_the_reviewed_session() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let win = WindowApp::new();
        let mut app = split(&win, &root);
        run(&mut app, 1, CURRENT);
        run(&mut app, 0, PEER);
        run(&mut app, 0, PEER);
        preview_and_pin(&mut app);
        insert_then_run(&mut app);
        visit_quoted_directory(&mut app);
        let old = app.bottom.pair().unwrap();
        app.cmd(COMMANDS).unwrap();
        app.act(Action::Filter("EDITED".into())).unwrap();
        apply(&mut app, RecentOp::Edit);
        let stale = op(&app, RecentOp::Run);
        app.panel_command("restartTerm").unwrap();
        let new = app.bottom.pair().unwrap();
        assert_eq!(old[0], new[0]);
        assert_ne!(old[1], new[1]);
        wait_prompt(&mut app, 1);
        app.act(stale).unwrap();
        run(&mut app, 1, "Write-Output FRESH");
        assert_eq!(receipts(&root), "BLUE\nBLUE\nEDITED\n");
        app.cmd(COMMANDS).unwrap();
        assert!(entries(&app).iter().any(|row| row.label == EDITED));
        app.cmd("dismiss").unwrap();
        app.cmd("termClearPrevious").unwrap();
        app.cmd(COMMANDS).unwrap();
        let current = entries(&app);
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].label, "Write-Output FRESH");
        app.cmd("dismiss").unwrap();
        app.kill_term();
    }
}
