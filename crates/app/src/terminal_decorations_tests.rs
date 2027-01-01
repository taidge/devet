//! The workbench must project the frame being displayed, even if its shell
//! has moved on while a selection or a command preview is open.
use super::*;
use crate::terminal::settings::DecorationSettings;
use crate::terminal::{
    Frame,
    decorations::{Projection, Settings, Status},
};
use history_tests::{run, split, wait, wait_prompt};
use std::fs;

fn settings(root: &Path, mode: &str, guide: bool) {
    let dir = root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let values = serde_json::json!({
        (Settings::VISIBILITY): mode,
        (Settings::GUIDE): guide,
    });
    fs::write(dir.join("settings.json"), values.to_string()).unwrap();
}

fn hover(app: &mut App, side: usize, row: usize) {
    let pane = app.bottom.bounds[side];
    let point = (
        pane.x + 56.,
        pane.y + 6. + (row as f64 + 0.5) * app.bottom.metrics.rh,
    );
    app.hover_terminal_guide(Some((side, point)));
}

fn visible(app: &App, side: usize, absolute: usize) -> usize {
    let frame = app.bottom.at(side).unwrap().frame();
    assert!((frame.top..frame.top + frame.lines.len()).contains(&absolute));
    absolute - frame.top
}

fn check_mode(app: &mut App, side: usize, command: usize, mode: &str, guide: bool) {
    let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
    assert_eq!(tab.decorations.visibility(), mode);
    assert_eq!(tab.decorations.guide, guide);
    let row = visible(app, side, command);
    let pane = app.ui.tools.panes[side];
    let view = pane.decoration_projection();
    if matches!(mode, "both" | "gutter") {
        assert!(view.gutter.contains(&(row, Status::Success)), "{view:?}");
    } else {
        assert!(view.gutter.is_empty());
    }
    if matches!(mode, "both" | "overviewRuler") {
        assert!(view.height > 0 && !view.ticks.is_empty(), "{view:?}");
    } else {
        assert_eq!(view.height, 0);
        assert!(view.ticks.is_empty());
    }
    hover(app, side, row);
    if guide {
        let range = pane
            .command_guide()
            .expect("hover over a completed command");
        assert_eq!(range.start, row);
        assert!(range.end > row + 1, "include command output: {range:?}");
        hover(app, side, range.end - 1);
        assert_eq!(pane.command_guide(), Some(range));
    } else {
        assert!(pane.command_guide().is_none());
    }
}

#[test]
#[ignore = "two real PTYs, independent decoration settings and an editor terminal"]
fn visibility_and_command_guides_follow_the_workspace_and_hovered_pane() {
    let one = tempfile::tempdir().unwrap();
    let two = tempfile::tempdir().unwrap();
    let a = dunce::canonicalize(one.path()).unwrap();
    let b = dunce::canonicalize(two.path()).unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, &a);
    let [left, right] = app.bottom.pair().unwrap();
    let first = run(&mut app, 0, "echo ALPHA").row;
    let second = run(&mut app, 1, "echo BRAVO").row;
    let panes = app.ui.tools.panes;
    check_mode(&mut app, 0, first, "both", true);
    assert_eq!(app.bottom.session_id(1), Some(right));
    assert_eq!(app.bottom.side(), 1);
    assert!(panes[1].command_guide().is_none());
    check_mode(&mut app, 1, second, "both", true);
    assert!(panes[0].command_guide().is_none());
    for (mode, guide) in [
        ("never", true),
        ("overviewRuler", false),
        ("gutter", true),
        ("both", false),
        ("both", true),
    ] {
        settings(&a, mode, guide);
        app.reload_terminal_settings();
        if !guide {
            assert!(panes[1].command_guide().is_none());
        }
        check_mode(&mut app, 0, first, mode, guide);
        check_mode(&mut app, 1, second, mode, guide);
    }
    app.hover_terminal_guide(None);
    assert!(panes[1].command_guide().is_none());

    settings(&b, "overviewRuler", true);
    app.folder(b);
    app.cmd("termNewEditor").unwrap();
    let editor = app.terminal_editor_id().unwrap();
    wait_prompt(&mut app, EDITOR_SIDE);
    let third = run(&mut app, EDITOR_SIDE, "echo CHARLIE").row;
    check_mode(&mut app, EDITOR_SIDE, third, "overviewRuler", true);
    app.cmd(&format!("termSelect:{left}")).unwrap();
    assert_eq!(app.bottom.pair(), Some([left, right]));
    // Only the editor above the panel belongs to workspace B.
    settings(&app.root, "never", false);
    app.reload_terminal_settings();
    check_mode(&mut app, 0, first, "both", true);
    check_mode(&mut app, 1, second, "both", true);
    app.cmd(&format!("termEditorSelect:{editor}")).unwrap();
    check_mode(&mut app, EDITOR_SIDE, third, "never", false);
    assert!(panes[1].command_guide().is_none());
    app.kill_term();
}

fn contains(frame: &Frame, text: &str) -> bool {
    frame.lines.iter().any(|line| {
        line.iter()
            .map(|s| s.text.as_str())
            .collect::<String>()
            .trim_end()
            == text
    })
}

fn fail_after_input(app: &mut App) -> usize {
    // The command is blocked on input, not on an arbitrary delay. On Windows
    // the real PowerShell integration supplies all four command boundaries.
    let cmd = if cfg!(windows) {
        "Write-Output ('WAITING_'+'NOW'); Read-Host READY | Out-Null; & ($env:SystemRoot + '\\System32\\cmd.exe') /d /c 'exit 7'\r"
    } else {
        concat!(
            "printf '\\033]633;A\\007$ \\033]633;B\\007wait-input\\n\\033]633;C\\007WAITING_%s\\n' NOW; ",
            "read reply; printf '\\033]633;D;7\\007'\r"
        )
    };
    app.term_write(cmd.as_bytes());
    let running = wait(app, 0, "command waiting for input", |f| {
        contains(f, "WAITING_NOW")
            && f.marks
                .iter()
                .any(|m| m.executed.is_some() && m.end.is_none())
    });
    let row = running
        .marks
        .iter()
        .rev()
        .find(|m| m.executed.is_some() && m.end.is_none())
        .unwrap()
        .row;
    let pane = app.ui.tools.panes[0];
    let view = pane.decoration_projection();
    assert!(
        view.gutter.contains(&(row - running.top, Status::Running)),
        "{view:?}"
    );
    hover(app, 0, row - running.top);
    assert!(pane.command_guide().is_none());
    app.term_write(b"done\r");
    let failed = wait(app, 0, "non-zero native exit", |f| {
        f.marks.iter().any(|m| m.row == row && m.exit == Some(7))
    });
    let view = pane.decoration_projection();
    assert!(
        view.gutter.contains(&(row - failed.top, Status::Failure)),
        "{view:?}"
    );
    assert!(
        view.ticks
            .iter()
            .any(|&(_, state)| state == Status::Failure)
    );
    row
}

#[test]
#[ignore = "real shell command transitions, frozen views, navigation and an alternate screen"]
fn decorations_follow_scrollback_and_hide_guides_on_read_only_snapshots() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.bottom.bounds[0] = Rect {
        x: 48.,
        y: 120.,
        width: 1670.,
        height: 492.,
    };
    app.cmd("showTerminal").unwrap();
    wait_prompt(&mut app, 0);
    let pane = app.ui.tools.panes[0];
    if cfg!(windows) {
        let view = pane.decoration_projection();
        assert!(
            view.gutter
                .iter()
                .any(|&(_, state)| state == Status::Prompt)
        );
    }
    let failure = fail_after_input(&mut app);
    let ok = run(&mut app, 0, "echo SNAPSHOT_OK");
    check_mode(&mut app, 0, ok.row, "both", true);
    let before = pane.decoration_projection();
    app.cmd("termSelectAll").unwrap();
    assert!(pane.command_guide().is_none());
    let frozen_row = visible(&app, 0, ok.row);
    // Direct PTY writes let the shell progress without the keyboard path
    // clearing the frozen selection before the new frame arrives.
    run(&mut app, 0, "echo LATER_OK");
    hover(&mut app, 0, frozen_row);
    assert!(pane.command_guide().is_none());
    assert_eq!(pane.decoration_projection().gutter, before.gutter);
    assert_eq!(pane.decoration_projection().ticks, before.ticks);
    app.cmd("termClearSelection").unwrap();
    assert_ne!(pane.decoration_projection().gutter, before.gutter);

    let lines = (0..60).map(|n| format!("ROW-{n}\n")).collect::<String>();
    fs::write(tmp.path().join("rows.txt"), lines).unwrap();
    let read = if cfg!(windows) {
        "Get-Content rows.txt"
    } else {
        "cat rows.txt"
    };
    let long = run(&mut app, 0, read);
    let live = app.bottom.term().unwrap().frame();
    assert!(live.top > long.row);
    let tail = pane.decoration_projection();
    assert!(tail.ticks.iter().any(|&(_, s)| s == Status::Failure));
    assert!(!tail.gutter.iter().any(|&(_, s)| s == Status::Failure));
    // A guide that began above the viewport still covers its visible output.
    hover(&mut app, 0, 5);
    let clipped = pane.command_guide().unwrap();
    assert_eq!(clipped.start, 0);
    assert!(clipped.contains(&5));

    app.cmd("termHistory").unwrap();
    app.act(Action::Filter("SNAPSHOT_OK".into())).unwrap();
    let preview = pane.link_view();
    let preview_row = ok.row - preview.top;
    assert!(
        pane.decoration_projection()
            .gutter
            .contains(&(preview_row, Status::Success))
    );
    hover(&mut app, 0, preview_row);
    assert!(pane.command_guide().is_none());
    assert_eq!(app.bottom.term().unwrap().frame().top, live.top);
    app.cmd("dismiss").unwrap();
    assert_eq!(pane.decoration_projection().gutter, tail.gutter);

    app.cmd("termMarkPrev").unwrap();
    // Check the flash immediately. Polling for PTY redraws here would race
    // the normal timeout for removing a transient navigation tick.
    assert_eq!(app.bottom.current().unwrap().flash, Some(long.row));
    assert!(pane.decoration_projection().navigation.is_some());
    let older = wait(&mut app, 0, "navigation to the long command", |f| {
        f.top <= long.row && long.row < f.top + f.lines.len() && f.scrollback > 0
    });
    let moved = pane.decoration_projection();
    assert_eq!(moved.ticks, tail.ticks);
    let start = long.row - older.top;
    hover(&mut app, 0, start);
    assert_eq!(pane.command_guide(), Some(start..older.lines.len()));
    // Do not assume a fixed number of rows between commands. Prompt width
    // and the shell's echo of its input can differ across platforms.
    app.cmd("termScrollToTop").unwrap();
    let first = wait(&mut app, 0, "oldest command", |f| f.top == f.base);
    let top = pane.decoration_projection();
    assert!(top.gutter.contains(&(failure - first.top, Status::Failure)));
    assert_eq!(top.ticks, tail.ticks);
    assert!(top.navigation.is_none());
    app.cmd("termScrollToBottom").unwrap();
    wait(&mut app, 0, "back at live output", |f| f.scrollback == 0);
    assert!(pane.decoration_projection().navigation.is_none());
    assert_eq!(pane.decoration_projection().gutter, tail.gutter);

    let (command, quit) = slider_tests::alternate_screen();
    app.term_write(command.as_bytes());
    wait(&mut app, 0, "alternate screen", |f| {
        f.alternate
            && f.lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("Tracking pointer"))
    });
    hover(&mut app, 0, 1);
    assert!(pane.command_guide().is_none());
    assert_eq!(pane.decoration_projection(), Projection::default());
    app.term_write(quit);
    wait(&mut app, 0, "return to primary grid", |f| {
        !f.alternate && contains(f, "RESTORED_OK")
    });
    assert!(
        pane.decoration_projection()
            .ticks
            .iter()
            .any(|&(_, s)| s == Status::Failure)
    );
    app.kill_term();
}
