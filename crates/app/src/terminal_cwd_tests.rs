//! Relative diagnostics belong to the directory of their output row.
use super::*;
use crate::terminal::Buffer;
use std::fs;

const BASE: usize = 47;

fn file_in(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let file = dir.join("same.rs");
    fs::write(&file, "first\nsecond\nthird\n").unwrap();
    file
}

fn pointer(app: &App, row: usize) -> (f64, f64) {
    let bounds = app.bottom.bounds[0];
    let m = app.bottom.metrics;
    (
        bounds.x + 14. + m.cw * 4.5,
        bounds.y + 6. + m.rh * (row as f64 + 0.5),
    )
}

fn freeze_history(app: &mut App, transcript: &str, revision: u64) {
    app.cmd("showTerminal").unwrap();
    let buffer = Buffer::from_ansi(6, 64, 64, transcript.as_bytes(), BASE, revision);
    let anchor = pointer(app, 5);
    let mut selection = ui::TerminalSelection::with_metrics(
        buffer,
        app.bottom.bounds[0],
        anchor,
        Kind::Simple,
        app.bottom.metrics,
    );
    // All diagnostics have already scrolled off the live screen.
    assert!(selection.frame.top >= BASE + 6);
    assert!(selection.scroll(64, anchor));
    assert_eq!(selection.frame.top, BASE);
    app.bottom.selection = Some(selection);
    app.term_frame();
}

#[test]
#[ignore = "freezes a terminal's output in a temporary workspace"]
fn each_scrollback_link_uses_its_own_directory_and_never_falls_back_on_invalid_hints() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = dunce::canonicalize(tmp.path()).unwrap();
    let root = parent.join("project");
    let first = root.join("build 甲");
    let second = root.join("build 乙");
    let outside = parent.join("other");
    let files = [file_in(&root), file_in(&first), file_in(&second)];
    let forbidden = file_in(&outside);
    let local = first
        .to_string_lossy()
        .replace('\\', r"\\")
        .replace(';', r"\x3b")
        .replace(' ', r"\x20");
    let uri = |p: &Path| url::Url::from_directory_path(p).unwrap();
    let transcript = format!(
        concat!(
            "./same.rs:1:2\r\n",
            "\x1b]633;P;Cwd={}\x07./same.rs:2:2\r\n",
            "\x1b]7;{}\x07./same.rs:3:2\r\n",
            "\x1b]7;{}\x07./same.rs:1:2\r\n",
            "\x1b]633;P;Cwd=relative\x07./same.rs:1:2\r\n",
            "\x1b]7;{}\x07./same.rs:1:2\r\n",
            "\x1b]7;{}\x07{}"
        ),
        local,
        uri(&second),
        uri(&outside),
        uri(&root.join("missing")),
        uri(&second),
        "later output\r\n".repeat(12),
    );
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let metrics = app.bottom.metrics;
    app.bottom.bounds[0] = Rect {
        x: 16.,
        y: 80.,
        width: 28. + 64.5 * metrics.cw,
        height: 12. + 6. * metrics.rh,
    };
    freeze_history(&mut app, &transcript, 100);
    for row in 3..6 {
        let point = pointer(&app, row);
        assert!(!app.hover_terminal_link(Some((0, point))), "row {row}");
        assert!(app.follow_terminal_link(0, point).is_err());
        assert!(app.ui.tools.panes[0].link_hit().is_none());
        assert!(app.review.is_none());
    }
    assert!(app.tabs.find_path(&forbidden).is_none());
    assert!(app.tabs.find_path(&files[0]).is_none());
    for (row, path) in files.iter().enumerate() {
        freeze_history(&mut app, &transcript, 101 + row as u64);
        let point = pointer(&app, row);
        assert!(app.hover_terminal_link(Some((0, point))), "row {row}");
        app.follow_terminal_link(0, point).unwrap();
        let location = app.location().unwrap();
        assert_eq!(&location.path, path);
        assert_eq!((location.line, location.column), (row + 1, 2));
    }
    app.kill_term();
}

#[test]
#[ignore = "starts a shell in a temporary subdirectory"]
fn launch_links_and_workspace_root_splits_use_distinct_bases() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let sub = root.join("client area");
    file_in(&root);
    let target = file_in(&sub);
    fs::create_dir(root.join(".vscode")).unwrap();
    fs::write(
        root.join(".vscode/settings.json"),
        r#"{
        "terminal.integrated.cwd":"client area",
        "terminal.integrated.splitCwd":"workspaceRoot"
    }"#,
    )
    .unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let metrics = app.bottom.metrics;
    app.bottom.bounds[0] = Rect {
        x: 16.,
        y: 80.,
        width: 28. + 64.5 * metrics.cw,
        height: 12. + 6. * metrics.rh,
    };
    app.cmd("newTerm").unwrap();
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    app.finish_review(app.review_id, true).unwrap();
    let tab = app.bottom.current().unwrap();
    assert_eq!(tab.root, root);
    assert_eq!(tab.launch_dir, sub);
    let output = format!("./same.rs:2:3\r\n{}", "after\r\n".repeat(16));
    freeze_history(&mut app, &output, 95);
    let point = pointer(&app, 0);
    assert!(app.hover_terminal_link(Some((0, point))));
    app.follow_terminal_link(0, point).unwrap();
    assert_eq!(app.location().unwrap().path, target);
    app.cmd("splitTerm").unwrap();
    let right = app.bottom.current().unwrap();
    assert_eq!(right.launch_dir, root);
    assert_eq!(right.root, root);
    app.kill_term();
}

#[cfg(windows)]
fn wait_for_directory(app: &mut App, side: usize, path: &Path) {
    use crate::terminal::Directory;
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.poll();
        let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
        if let Directory::Local(actual) = &tab.directory
            && dunce::canonicalize(actual.as_path()).ok().as_deref() == Some(path)
        {
            return;
        }
        assert!(
            tab.exit.is_none() && Instant::now() < deadline,
            "pane {side}: expected {path:?}, got {:?}, exit {:?}",
            tab.directory,
            tab.exit
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(windows)]
fn templates(app: &mut App, title: &str) {
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let settings = serde_json::json!({
        "terminal.integrated.tabs.title": title,
        "terminal.integrated.tabs.description": "dir=${cwdFolder}",
        "terminal.integrated.tabs.separator": " :: "
    });
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
}

#[cfg(windows)]
fn assert_title(app: &App, side: usize, title: &str) {
    let rows = app.ui.tools.sessions.get_untracked();
    let (_, value) = rows[side].label.split_once(' ').unwrap();
    assert_eq!(value.trim_start(), title);
    assert!(
        app.ui.tools.panes[side]
            .title
            .get_untracked()
            .contains(title)
    );
}

#[cfg(windows)]
#[test]
#[ignore = "uses Set-Location and prompt integration in two real PowerShell sessions"]
fn powershell_directories_and_templates_are_independent_and_restart_uses_launch_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let dirs = ["left 甲", "right 乙"];
    for dir in dirs {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("splitTerm").unwrap();
    let pair = app.bottom.pair().unwrap();
    for side in 0..2 {
        wait_for_directory(&mut app, side, &root);
    }
    for (side, dir) in dirs.iter().enumerate() {
        let command = format!("Set-Location -LiteralPath '{dir}'\r");
        app.bottom
            .at(side)
            .unwrap()
            .write(command.as_bytes())
            .unwrap();
        wait_for_directory(&mut app, side, &root.join(dir));
        assert_eq!(app.bottom.tabs[side].root, root);
    }
    assert_eq!(app.bottom.side(), 1);
    templates(&mut app, "task${separator}${cwdFolder}");
    for (side, dir) in dirs.iter().enumerate() {
        assert_title(&app, side, &format!("task :: {dir}"));
        let rows = app.ui.tools.sessions.get_untracked();
        assert!(rows[side].detail.contains(&format!("dir={dir}")));
    }
    app.cmd("leftTerm").unwrap();
    app.cmd("termRename").unwrap();
    app.act(Action::Filter("Custom".into())).unwrap();
    app.cmd("choose").unwrap();
    templates(&mut app, "");
    assert_title(&app, 0, "Custom");
    assert_title(&app, 1, &app.bottom.tabs[1].title);
    app.cmd("termResetName").unwrap();
    assert_title(&app, 0, &app.bottom.tabs[0].title);

    templates(&mut app, "task${separator}${cwdFolder}");
    app.cmd("restartTerm").unwrap();
    let [fresh, peer] = app.bottom.pair().unwrap();
    assert_ne!(fresh, pair[0]);
    assert_eq!(peer, pair[1]);
    assert_eq!(
        app.bottom.tabs[0].directory,
        crate::terminal::Directory::Launch
    );
    app.term_event(pair[0], Event::Changed);
    assert_eq!(
        app.bottom.tabs[0].directory,
        crate::terminal::Directory::Launch
    );
    wait_for_directory(&mut app, 0, &root);
    assert_title(&app, 0, "task");
    assert_title(&app, 1, "task :: right 乙");
    assert_eq!(app.bottom.tabs[0].root, root);

    // Emit a filename without echoing it in the command, then immediately
    // leave that folder. Ctrl+Enter must resolve the old output, even though
    // a different file with the same name now exists at the prompt.
    let right = root.join(dirs[1]);
    let expected = file_in(&right);
    file_in(&root);
    fs::write(right.join("result.txt"), "./same.rs:2:3\n").unwrap();
    app.cmd("rightTerm").unwrap();
    app.term_write(b"Get-Content result.txt; Set-Location ..\r");
    wait_for_directory(&mut app, 1, &root);
    assert_title(&app, 1, "task");
    app.cmd("termFind").unwrap();
    set(app.ui.tools.find.query, "same.rs:2:3".into());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while app.ui.tools.find.count.get_untracked() != "1 of 1" {
        app.poll();
        assert!(
            Instant::now() < deadline,
            "{:?}",
            app.bottom.term().unwrap().frame().lines
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    app.cmd("termOpenMatch").unwrap();
    let loc = app.location().unwrap();
    assert_eq!(loc.path, expected);
    assert_eq!((loc.line, loc.column), (2, 3));
    app.kill_term();
}
