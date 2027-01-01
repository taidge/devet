//! Exercise command gutter actions against the actual PTY and workbench.
//! Copy data is inspected before the clipboard boundary.
use super::*;
use crate::terminal::mouse::Button;
use history_tests::{run, split, wait, wait_prompt};
use std::fs;
use ui::TerminalMenu;

const RERUN: &str = "terminal.rerunCommand";
const VISIBILITY: &str = "terminal.toggleVisibility";
const OUTPUT_KEYS: [&str; 3] = [
    "terminal.copyOutput",
    "terminal.copyCommandAndOutput",
    "terminal.copyOutputAsHtml",
];

fn point(app: &App, side: usize, absolute: usize) -> (f64, f64) {
    let frame = app.bottom.at(side).unwrap().frame();
    assert!((frame.top..frame.top + frame.lines.len()).contains(&absolute));
    let row = absolute - frame.top;
    let bounds = app.bottom.bounds[side];
    (
        bounds.x + 8.,
        bounds.y + 6. + (row as f64 + 0.5) * app.bottom.metrics.rh,
    )
}

fn tooltip(app: &App, side: usize, row: usize, status: &str) {
    app.hover_terminal_guide(Some((side, point(app, side, row))));
    let (relative, detail) = app.ui.tools.panes[side].command_tooltip().unwrap();
    assert_eq!(relative + app.bottom.at(side).unwrap().frame().top, row);
    assert!(detail.contains(status), "{detail}");
}

fn click(app: &mut App, side: usize, row: usize, button: Button) -> TerminalMenu {
    let session = app.bottom.session_id(side).unwrap();
    let p = point(app, side, row);
    let mods = Modifiers::default();
    let capture = app
        .term_mouse_down(side, p, button, mods)
        .expect("command mark");
    assert!(app.ui.tools.menu.get_untracked().is_none());
    app.term_mouse_up(capture, p, mods);
    let menu = app.ui.tools.menu.get_untracked().expect("menu on release");
    assert_eq!(menu.session, session);
    assert_eq!(app.bottom.side(), side);
    let flags = menu.decoration.expect("command actions, not the grid menu");
    let context = button == Button::Right;
    assert_eq!(flags.context, context);
    let keys: Vec<_> = menu.entries().into_iter().map(|(key, _, _)| key).collect();
    assert_eq!(keys.contains(&VISIBILITY), context);
    assert_eq!(keys.contains(&RERUN), flags.rerun);
    assert!(keys.contains(&"terminal.copyCommand"));
    assert!(keys.contains(&"terminal.learnShellIntegration"));
    for key in OUTPUT_KEYS {
        assert_eq!(keys.contains(&key), flags.output, "{key}");
    }
    for key in ["termRecentCommand", "termRecentDirectory"] {
        assert_eq!(keys.contains(&key), !menu.exited);
    }
    menu
}

fn copy(app: &App, menu: &TerminalMenu, cmd: &str, output: &str) {
    assert!(menu.decoration.unwrap().output);
    for (kind, expected) in [
        (TerminalCopy::Command, cmd.to_owned()),
        (TerminalCopy::Output, output.to_owned()),
        (TerminalCopy::CommandAndOutput, format!("{cmd}\n{output}")),
        (TerminalCopy::OutputAsHtml, output.to_owned()),
    ] {
        let (text, html) = app.decoration_copy_data(menu.id, kind).unwrap();
        assert_eq!(text, expected);
        if kind == TerminalCopy::OutputAsHtml {
            let html = html.expect("rich output");
            assert!(html.contains("<!--StartFragment-->") && html.contains("<!--EndFragment-->"));
            if output.contains("<&>") {
                assert!(html.contains("&lt;&amp;&gt;"), "{html}");
            }
        } else {
            assert!(html.is_none());
        }
    }
}

fn stale(app: &mut App, id: u64) {
    assert!(app.decoration_copy_data(id, TerminalCopy::Command).is_err());
    app.act(Action::TerminalMenu(id, RERUN)).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
}

fn record(app: &mut App, side: usize, command: &str, text: &str) -> usize {
    fs::write(app.root.join("sample.txt"), format!("{text}\n")).unwrap();
    run(app, side, command).row
}

#[test]
#[ignore = "two real shells run identical commands with different output"]
fn command_mark_uses_the_clicked_occurrence_and_only_runs_after_explicit_review() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, tmp.path());
    let command = if cfg!(windows) {
        "Add-Content count.txt tick -Encoding Ascii; Get-Content sample.txt"
    } else {
        "echo tick >> count.txt; cat sample.txt"
    };
    let first = record(&mut app, 0, command, "ONE <&>\nonly-first");
    let second = record(&mut app, 0, command, "SECOND");
    let peer = record(&mut app, 1, command, "OTHER PANE");
    assert!(second > first);
    assert_eq!(app.bottom.side(), 1);
    tooltip(&app, 0, first, "Command succeeded");
    assert!(app.ui.tools.panes[1].command_tooltip().is_none());
    let original = click(&mut app, 0, first, Button::Left);
    copy(&app, &original, command, "ONE <&>\nonly-first");
    app.act(Action::TerminalMenu(original.id, "dismiss"))
        .unwrap();

    let latest = click(&mut app, 0, second, Button::Right);
    stale(&mut app, original.id);
    assert_eq!(app.ui.tools.menu.get_untracked().unwrap().id, latest.id);
    copy(&app, &latest, command, "SECOND");
    app.act(Action::TerminalMenu(latest.id, VISIBILITY))
        .unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termToggleVisibility");
    app.cmd("dismiss").unwrap();
    let other = click(&mut app, 1, peer, Button::Left);
    assert_ne!(latest.session, other.session);
    copy(&app, &other, command, "OTHER PANE");
    app.cmd("leftTerm").unwrap();
    stale(&mut app, other.id);
    review(&mut app, first, command);
    app.kill_term();
}

fn review(app: &mut App, row: usize, command: &str) {
    let app_root = app.root.clone();
    let count = || {
        fs::read_to_string(app_root.join("count.txt"))
            .unwrap()
            .lines()
            .count()
    };
    #[cfg(windows)]
    let prompt = app.bottom.term().unwrap().frame().marks.last().unwrap().row;
    let peer = app
        .bottom
        .at(1)
        .unwrap()
        .source()
        .capture()
        .recent_commands();
    let enter = |app: &mut App| {
        let menu = click(app, 0, row, Button::Left);
        assert!(menu.decoration.unwrap().rerun);
        app.act(Action::TerminalMenu(menu.id, RERUN)).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "termRecentEdit");
        assert_eq!(app.ui.filter.get_untracked(), command);
        let choices = app.ui.choices.get_untracked();
        assert!(matches!(
            choices[app.choice].action,
            Action::TermRecent(_, _, RecentOp::Back)
        ));
        choices
            .into_iter()
            .find(|item| matches!(item.action, Action::TermRecent(_, _, RecentOp::Run)))
            .expect("explicit Run action")
            .action
    };
    let cancelled = enter(app);
    let inspect = app
        .ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|item| matches!(item.action, Action::TermRecent(_, _, RecentOp::Output)))
        .expect("view the original occurrence")
        .action;
    app.act(inspect).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentOutput");
    let preview = app.ui.review.get_untracked();
    assert!(preview.contains("only-first"));
    assert!(!preview.contains("SECOND") && !preview.contains("OTHER PANE"));
    app.cmd("dismiss").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentEdit");
    app.cmd("choose").unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    app.act(cancelled).unwrap();
    assert_eq!(count(), 3);
    // Only deliver input to a real empty prompt. The Unix helper emits
    // synthetic boundaries and cannot promise a writable prompt.
    #[cfg(windows)]
    {
        assert_eq!(
            app.bottom.term().unwrap().frame().marks.last().unwrap().row,
            prompt
        );
        fs::write(app_root.join("sample.txt"), "ACTUAL-RERUN\n").unwrap();
        let approved = enter(app);
        assert_eq!(count(), 3);
        app.act(approved).unwrap();
        assert!(app.ui.palette.get_untracked().is_empty());
        wait(app, 0, "reviewed command executed once", |f| {
            f.marks
                .last()
                .is_some_and(|m| m.row > prompt && m.command.is_some() && m.end.is_none())
        });
        let mut buffer = app.bottom.term().unwrap().source().capture();
        let fresh = buffer.recent_commands().remove(0);
        assert_eq!(fresh.command, command);
        assert_eq!(fresh.exit, Some(0));
        assert_eq!(buffer.command_output(&fresh), "ACTUAL-RERUN");
        assert_eq!(count(), 4);
    }
    assert_eq!(
        app.bottom
            .at(1)
            .unwrap()
            .source()
            .capture()
            .recent_commands(),
        peer
    );
}

fn fail(app: &mut App) -> usize {
    let command = if cfg!(windows) {
        "Write-Output FAILED_ROW; & ($env:SystemRoot + '\\System32\\cmd.exe') /d /c 'exit 7'\r"
    } else {
        // Supply the command boundaries explicitly just like history_tests.
        concat!(
            "printf '\\033]633;A\\007$ \\033]633;B\\007false\\n\\033]633;C\\007'; ",
            "printf 'FAILED_ROW\\n'; printf '\\033]633;D;7\\007'\r"
        )
    };
    app.term_write(command.as_bytes());
    let frame = wait(app, 0, "failure marker", |f| {
        f.marks.iter().any(|m| m.exit == Some(7))
            && (!cfg!(windows)
                || f.marks
                    .last()
                    .is_some_and(|m| m.command.is_some() && m.end.is_none()))
    });
    frame.marks.iter().find(|m| m.exit == Some(7)).unwrap().row
}

#[test]
#[ignore = "real shell output, alternate screen and replacement PTY invalidate old command targets"]
fn release_and_menu_actions_must_still_belong_to_the_original_screen_and_session() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.bottom.recent.history_path = Some(tmp.path().join("test-history"));
    app.bottom.bounds[0] = Rect {
        x: 34.,
        y: 100.,
        width: 1850.,
        height: 732.,
    };
    app.cmd("showTerminal").unwrap();
    wait_prompt(&mut app, 0);
    let quiet = if cfg!(windows) { "$null = 1" } else { "true" };
    let empty = run(&mut app, 0, quiet);
    let menu = click(&mut app, 0, empty.row, Button::Left);
    assert!(!menu.decoration.unwrap().output);
    assert_eq!(
        app.decoration_copy_data(menu.id, TerminalCopy::Command)
            .unwrap(),
        (quiet.to_owned(), None)
    );
    assert!(
        app.decoration_copy_data(menu.id, TerminalCopy::Output)
            .is_err()
    );
    app.act(Action::TerminalMenu(menu.id, "termRecentCommand"))
        .unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentCommand");
    app.cmd("dismiss").unwrap();

    let failed = fail(&mut app);
    tooltip(&app, 0, failed, "Command failed");
    let (_, status) = app.ui.tools.panes[0].command_tooltip().unwrap();
    assert!(status.contains("Exit code 7"), "{status}");
    let menu = click(&mut app, 0, failed, Button::Right);
    assert_eq!(
        app.decoration_copy_data(menu.id, TerminalCopy::Output)
            .unwrap()
            .0,
        "FAILED_ROW"
    );
    app.act(Action::TerminalMenu(menu.id, "termRecentDirectory"))
        .unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentDirectory");
    app.cmd("dismiss").unwrap();

    // Changing rows between down and up must not redirect the click.
    let mods = Modifiers::default();
    let p = point(&app, 0, failed);
    let capture = app.term_mouse_down(0, p, Button::Left, mods).unwrap();
    let elsewhere = (p.0, p.1 + app.bottom.metrics.rh);
    app.term_mouse_up(capture, elsewhere, mods);
    assert!(app.ui.tools.menu.get_untracked().is_none());
    let capture = app.term_mouse_down(0, p, Button::Left, mods).unwrap();
    let later = run(&mut app, 0, "echo LATER");
    app.term_mouse_up(capture, p, mods);
    assert!(app.ui.tools.menu.get_untracked().is_none());

    // Even if the row and its text are still visible the snapshot is stale.
    let before_write = click(&mut app, 0, failed, Button::Left);
    run(&mut app, 0, "echo UPDATED");
    stale(&mut app, before_write.id);
    let primary = click(&mut app, 0, later.row, Button::Left);
    let (command, quit) = slider_tests::alternate_screen();
    app.bottom
        .term()
        .unwrap()
        .write(command.as_bytes())
        .unwrap();
    wait(&mut app, 0, "TUI opened", |frame| {
        frame.alternate
            && frame
                .lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("Tracking pointer"))
    });
    stale(&mut app, primary.id);
    app.term_write(quit);
    wait(&mut app, 0, "restored PTY", |frame| {
        !frame.alternate
            && frame.lines.iter().any(|line| {
                line.iter()
                    .map(|s| s.text.as_str())
                    .collect::<String>()
                    .trim()
                    == "RESTORED_OK"
            })
    });
    let last = run(&mut app, 0, "echo FINAL_MARK");
    app.term_write(b"exit 0\r");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !app.term_exited() {
        app.poll();
        assert!(Instant::now() < deadline, "terminal did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    app.term_frame();
    let exited = click(&mut app, 0, last.row, Button::Right);
    assert!(exited.exited);
    assert!(!exited.decoration.unwrap().rerun);
    copy(&app, &exited, "echo FINAL_MARK", "FINAL_MARK");
    app.cmd("restartTerm").unwrap();
    wait_prompt(&mut app, 0);
    assert_ne!(app.bottom.session_id(0), Some(exited.session));
    stale(&mut app, exited.id);
    app.kill_term();
}
