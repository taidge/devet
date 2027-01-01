//! Real PTYs and live scrollback changes.
use super::*;
use crate::terminal::settings::ScrollbackSettings;
use crate::terminal::{Frame, Scrollback};
use history_tests::{run, wait, wait_prompt};
use std::fs;

fn configure(root: &Path, lines: usize) {
    let dir = root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let settings = serde_json::json!({(Scrollback::SETTING): lines});
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
}

fn reload(app: &mut App, lines: usize) {
    configure(&app.root, lines);
    app.reload_terminal_settings();
}

fn open(win: &WindowApp, root: &Path) -> App {
    let mut app = create(win, root);
    app.bottom.bounds[0] = Rect {
        x: 40.,
        y: 100.,
        width: 1400.,
        height: 412.,
    };
    app.cmd("showTerminal").unwrap();
    wait_prompt(&mut app, 0);
    app
}

fn wait_for(app: &mut App, reason: &str, ready: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.poll();
        if ready(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{reason}, count {}, status {}",
            app.ui.tools.find.count.get_untracked(),
            app.ui.status.get_untracked()
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn visible(frame: &Frame, marker: &str) -> bool {
    frame.lines.iter().any(|line| {
        line.iter()
            .map(|s| s.text.as_str())
            .collect::<String>()
            .trim()
            == marker
    })
}

fn stream(app: &mut App, text: &str, end: &str) {
    fs::write(app.root.join("rows.txt"), text).unwrap();
    // Do not wait on the previous prompt's mark: that row is deliberately
    // evicted by this command. The final marker is never present in its echo.
    if cfg!(windows) {
        app.term_write(b"Get-Content rows.txt\r");
    } else {
        app.term_write(b"cat rows.txt\r");
    }
    wait(app, 0, end, |f| {
        visible(f, end)
            && (!cfg!(windows)
                || f.marks
                    .last()
                    .is_some_and(|m| m.command.is_some() && m.end.is_none()))
    });
}

fn query(app: &mut App, text: &str) {
    app.cmd("termFind").unwrap();
    set(app.ui.tools.find.query, text.to_owned());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
}

fn matches(app: &mut App, text: &str, n: usize) {
    let find = app.ui.tools.find;
    let suffix = format!(" of {n}");
    wait_for(app, "rescanned live scrollback", |app| {
        let tab = app.bottom.current().unwrap();
        let (hits, _) = tab.find.highlights(tab.term.revision());
        find.count.get_untracked().ends_with(&suffix) && hits.len() == n
    });
    assert!(find.open.get_untracked());
    assert_eq!(find.query.get_untracked(), text);
    assert!(find.error.get_untracked().is_empty());
}

fn capture(app: &mut App, side: usize) {
    let r = app.terminal_bar(side).unwrap().slider;
    let point = (r.x + r.width / 2., r.y + r.height / 2.);
    assert!(app.press_terminal_scrollbar(side, point));
    assert!(app.terminal_slider_dragging());
}

#[test]
#[ignore = "streams more than 5000 lines through the real shell in a temporary workspace"]
fn trimming_rebuilds_find_and_drops_stale_grid_state_without_clearing_command_history() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = open(&win, dir.path());
    let id = app.bottom.session_id(0).unwrap();
    assert_eq!(app.bottom.term().unwrap().scrollback().lines(), 1000);
    let command = "echo INDEPENDENT_COMMAND";
    run(&mut app, 0, command);
    app.drain_terminal_activity();
    let data = format!(
        "OLDER_THAN_DEFAULT\n{}TRACER_old\n{}TRACER_middle\n{}TRACER_visible\nSHORT_END\n",
        "a\n".repeat(550),
        "b\n".repeat(610),
        "c\n".repeat(80)
    );
    stream(&mut app, &data, "SHORT_END");
    assert_eq!(app.terminal_bar(0).unwrap().history, 1000);
    query(&mut app, "TRACER_");
    matches(&mut app, "TRACER_", 3);
    app.cmd("termNext").unwrap();
    wait(&mut app, 0, "first match in older history", |f| {
        visible(f, "TRACER_old")
    });
    capture(&mut app, 0);
    reload(&mut app, 1000);
    assert!(app.terminal_slider_dragging());
    reload(&mut app, 128);
    assert!(!app.terminal_slider_dragging());
    assert!(!app.drag_terminal_slider((0., -500.)));
    assert_eq!(app.terminal_bar(0).unwrap().history, 128);
    matches(&mut app, "TRACER_", 2);
    app.cmd("termSelectAll").unwrap();
    let frozen = app.term_selected_text().unwrap();
    assert!(frozen.contains("TRACER_middle") && !frozen.contains("TRACER_old"));
    reload(&mut app, 128);
    assert_eq!(app.term_selected_text(), Some(frozen));
    reload(&mut app, 0);
    assert!(app.term_selected_text().is_none());
    assert!(app.terminal_bar(0).is_none());
    matches(&mut app, "TRACER_", 1);
    app.cmd("termFindClose").unwrap();
    app.cmd("termScrollToTop").unwrap();
    let term = app.bottom.term().unwrap();
    assert_eq!(term.mouse_state().offset, 0);
    assert!(visible(&term.frame(), "TRACER_visible"));
    app.cmd("termRecentCommand").unwrap();
    assert!(
        app.ui
            .choices
            .get_untracked()
            .iter()
            .any(|row| row.label == command)
    );
    app.cmd("dismiss").unwrap();

    // Growing the limit cannot resurrect evicted rows. A subsequent burst
    // should keep its first line even beyond the former fixed 4000-row cap.
    reload(&mut app, 4600);
    assert!(app.terminal_bar(0).is_none());
    let large = format!("LONG_FIRST\n{}LONG_END\n", "retained\n".repeat(4200));
    stream(&mut app, &large, "LONG_END");
    let bar = app.terminal_bar(0).unwrap();
    assert!((4001..=4600).contains(&bar.history), "{bar:?}");
    app.cmd("termSelectAll").unwrap();
    let all = app.term_selected_text().unwrap();
    assert!(all.contains("LONG_FIRST") && all.contains("LONG_END"));
    assert!(!all.contains("TRACER_middle"));
    app.cmd("termClearSelection").unwrap();
    // Change the grid before dispatching the in-flight search response.
    query(&mut app, "LONG_FIRST");
    reload(&mut app, 12);
    matches(&mut app, "LONG_FIRST", 0);
    assert_eq!(app.terminal_bar(0).unwrap().history, 12);
    assert_eq!(app.bottom.session_id(0), Some(id));
    app.kill_term();
}

fn session(app: &App, id: u64) -> &Terminal {
    &app.bottom.tabs.iter().find(|t| t.id == id).unwrap().term
}

#[test]
#[ignore = "switches workspaces with a live split pair and a separate terminal editor"]
fn hidden_sessions_reload_only_their_own_settings_and_restart_uses_the_launch_root() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let a = dunce::canonicalize(first.path()).unwrap();
    let b = dunce::canonicalize(second.path()).unwrap();
    configure(&a, 73);
    configure(&b, 19);
    let win = WindowApp::new();
    let (mut app, _) = selection_tests::split(&win, &a);
    let [left, right] = app.bottom.pair().unwrap();
    for id in [left, right] {
        assert_eq!(session(&app, id).scrollback().lines(), 73);
    }
    app.folder(b);
    app.cmd("termNewEditor").unwrap();
    let editor = app.terminal_editor_id().unwrap();
    wait_prompt(&mut app, EDITOR_SIDE);
    assert_eq!(session(&app, editor).scrollback().lines(), 19);
    app.cmd(&format!("termSelect:{left}")).unwrap();
    assert_eq!(app.bottom.pair(), Some([left, right]));
    app.cmd("termSelectAll").unwrap();
    let text = app.term_selected_text().unwrap();
    assert!(text.contains("ARCHIVE-0"));
    capture(&mut app, 1);
    // Active workspace B owns only the editor above the panel. A change in B
    // must not interrupt either an active selection or a drag in A.
    reload(&mut app, 0);
    assert_eq!(session(&app, editor).scrollback().lines(), 0);
    assert!(app.terminal_slider_dragging());
    assert_eq!(app.term_selected_text(), Some(text));
    for id in [left, right] {
        assert_eq!(session(&app, id).scrollback().lines(), 73);
    }
    app.end_terminal_slider_drag();
    app.cmd("termClearSelection").unwrap();

    configure(&a, 7);
    app.cmd("restartTerm").unwrap();
    let [fresh, sibling] = app.bottom.pair().unwrap();
    assert_ne!(fresh, left);
    assert_eq!(sibling, right);
    wait_prompt(&mut app, 0);
    assert_eq!(session(&app, fresh).scrollback().lines(), 7);
    assert_eq!(session(&app, right).scrollback().lines(), 73);
    app.folder(a);
    app.cmd(&format!("termEditorSelect:{editor}")).unwrap();
    assert_eq!(app.terminal_editor_id(), Some(editor));
    reload(&mut app, 5);
    assert_eq!(session(&app, editor).scrollback().lines(), 0);
    for id in [fresh, right] {
        assert_eq!(session(&app, id).scrollback().lines(), 5);
    }
    assert_eq!(session(&app, right).scroll_viewport().unwrap().history, 5);
    app.cmd(&format!("termSelect:{right}")).unwrap();
    assert_eq!(app.terminal_bar(1).unwrap().history, 5);
    reload(&mut app, Scrollback::MAX + 1);
    assert_eq!(session(&app, fresh).scrollback().lines(), Scrollback::MAX);
    assert_eq!(app.terminal_bar(1).unwrap().history, 5);
    app.kill_term();
}

#[test]
#[ignore = "changes main-grid retention during a full-screen program and after shell exit"]
fn pending_capacity_applies_to_the_primary_grid_and_survives_shell_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = open(&win, tmp.path());
    let id = app.bottom.session_id(0).unwrap();
    stream(
        &mut app,
        &format!("{}BEFORE_ALT\n", "primary\n".repeat(120)),
        "BEFORE_ALT",
    );
    assert!(app.terminal_bar(0).unwrap().history > 70);
    let (command, quit) = slider_tests::alternate_screen();
    app.term_write(command.as_bytes());
    wait(&mut app, 0, "alternate display", |f| {
        f.alternate
            && f.lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("Tracking pointer"))
    });
    reload(&mut app, 31);
    assert!(app.terminal_bar(0).is_none());
    let tab = session(&app, id);
    assert_eq!(tab.scrollback().lines(), 31);
    assert!(tab.frame().alternate);
    assert!(
        tab.frame()
            .lines
            .iter()
            .flatten()
            .any(|s| s.text.contains("Tracking pointer"))
    );
    app.term_write(quit);
    wait(&mut app, 0, "primary display", |f| {
        !f.alternate && visible(f, "RESTORED_OK")
    });
    assert_eq!(app.terminal_bar(0).unwrap().history, 31);
    app.term_write(b"exit 0\r");
    wait_for(&mut app, "shell exit", |a| a.term_exited());
    let before = session(&app, id).frame();
    reload(&mut app, 8);
    assert_eq!(app.terminal_bar(0).unwrap().history, 8);
    app.cmd("termScrollToTop").unwrap();
    assert_eq!(session(&app, id).frame().scrollback, 8);
    reload(&mut app, 0);
    assert!(app.terminal_bar(0).is_none());
    let after = session(&app, id).frame();
    assert_eq!(after.scrollback, 0);
    assert_eq!(after.base, after.top);
    assert_eq!(after.top, before.top);
    assert!(visible(&after, "RESTORED_OK"));
    assert!(app.term_exited());
    app.kill_term();
}
