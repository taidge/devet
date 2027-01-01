//! Terminal-editor actions use session IDs, independent of the underlying
//! text tabs. All processes below run in disposable workspaces.
use super::*;
use history_tests::{run, wait, wait_prompt};
use std::fs;

const DRAFT: &str = "unsaved editor text · 中文";

pub(super) fn draft(app: &mut App) -> u64 {
    app.cmd("new").unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, DRAFT);
    let id = doc.id;
    app.edited();
    id
}

pub(super) fn check_draft(app: &App, id: u64) {
    let doc = app.tabs.docs.iter().find(|d| d.id == id).unwrap();
    assert!(doc.dirty() && doc.path.is_none());
    assert_eq!(doc.text, DRAFT);
}

fn check_editor(app: &App, id: u64) {
    assert_eq!(app.terminal_editor_id(), Some(id));
    assert_eq!(app.bottom.side(), EDITOR_SIDE);
    assert_eq!(app.bottom.session_id(EDITOR_SIDE), Some(id));
    assert_eq!(app.ui.tools.panel_kind.get_untracked(), "terminal");
    let tab = app.bottom.current().unwrap();
    assert_eq!(tab.id, id);
    assert!(tab.in_editor && !app.bottom.split());
    let editors = app.ui.tools.editor_sessions.get_untracked();
    let row = editors.iter().find(|row| row.active).unwrap();
    assert!(row.action == Action::Cmd(format!("termEditorSelect:{id}")));
    assert_eq!(row.label, tab.label_pair(&app.bottom.labels).0);
    assert!(
        !app.ui
            .tools
            .sessions
            .get_untracked()
            .iter()
            .any(|p| { p.action == Action::Cmd(format!("termSelect:{id}")) })
    );
}

pub(super) fn settle(win: &WindowApp, app: &mut App) {
    for _ in 0..3 {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        app.term_bounds();
        app.poll();
    }
}

fn wait_for(app: &mut App, reason: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.poll();
        if done(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{reason}: {}",
            app.ui.status.get_untracked()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn output(app: &mut App, side: usize, expected: &str) {
    wait(app, side, expected, |frame| {
        frame.lines.iter().any(|line| {
            line.iter()
                .map(|part| part.text.as_str())
                .collect::<String>()
                .trim()
                == expected
        })
    });
}

fn check_find(app: &mut App) {
    let find = app.ui.tools.find;
    assert_eq!(find.query.get_untracked(), "LAKE_");
    assert!(find.options.get_untracked().case_sensitive);
    app.cmd("termFind").unwrap();
    wait_for(app, "both historical matches", |_| {
        find.count.get_untracked().ends_with(" of 2")
    });
}

#[test]
fn missing_or_retired_editor_targets_do_not_launch_or_close_anything() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    for cmd in ["termToEditor", "termToEditorSide", "termToPanel"] {
        assert!(app.cmd(cmd).is_err());
    }
    app.cmd(&format!("termEditorSelect:{text}")).unwrap();
    app.cmd(&format!("termEditorClose:{text}")).unwrap();
    assert!(app.bottom.tabs.is_empty() && app.terminal_editor_id().is_none());
    check_draft(&app, text);
}

#[test]
#[ignore = "moves one of two live PTYs between the mounted panel and editor grid"]
fn moving_a_running_split_preserves_the_child_scrollback_and_session_search() {
    let dir = tempfile::tempdir().unwrap();
    let data = format!("LAKE_first\nLAKE_second\n{}", "filler\n".repeat(96));
    fs::write(dir.path().join("archive.txt"), data).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1440, 900, 1.).unwrap();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("splitTerm").unwrap();
    settle(&win, &mut app);
    let [left, right] = app.bottom.pair().unwrap();
    let panel_height = app.bottom.bounds[1].height;
    assert!(panel_height > 60.);
    for side in [0, 1] {
        wait_prompt(&mut app, side);
    }
    let read = if cfg!(windows) {
        "Get-Content archive.txt"
    } else {
        "cat archive.txt"
    };
    run(&mut app, 1, read);
    let snapshot = |app: &App| {
        let mut buffer = app.bottom.term().unwrap().source().capture();
        let frame = buffer.frame(buffer.base());
        let text = buffer.text((buffer.base(), 0), (buffer.bottom(), frame.cols));
        format!(
            "{}x{} {:?} {:?} {:?}",
            frame.cols,
            frame.lines.len(),
            frame.marks,
            buffer.recent_commands(),
            text.replace("filler\n", "")
        )
    };
    // Only this child can print the final marker. The file is created once
    // the terminal has returned to the panel and the sibling is unchanged.
    let pending = if cfg!(windows) {
        "Write-Output ('BUSY_'+'START'); while (!(Test-Path release)) { Start-Sleep -Milliseconds 50 }; Write-Output ('BUSY_'+'DONE')\r"
    } else {
        "printf 'BUSY_%s\\n' START; while [ ! -f release ]; do sleep 0.05; done; printf 'BUSY_%s\\n' DONE\r"
    };
    app.term_write(pending.as_bytes());
    output(&mut app, 1, "BUSY_START");
    app.cmd("termFind").unwrap();
    set(app.ui.tools.find.query, "LAKE_".into());
    app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
    app.cmd("termCase").unwrap();
    check_find(&mut app);
    app.cmd("termSelectAll").unwrap();
    assert!(app.term_selected_text().unwrap().contains("LAKE_first"));
    let before = snapshot(&app);
    app.cmd("termToEditor").unwrap();
    settle(&win, &mut app);
    check_editor(&app, right);
    assert!(app.active().is_none() && app.cmd("undo").is_err());
    check_draft(&app, text);
    assert!(!app.bottom.selecting());
    assert!(app.bottom.bounds[EDITOR_SIDE].height > panel_height);
    assert!(app.ui.tools.panel_open.get_untracked());
    assert_eq!(app.bottom.session_id(0), Some(left));
    assert_eq!(app.bottom.session_id(1), None);
    assert_eq!(app.bottom.panel_pair(), None);
    assert!(app.bottom.splits.is_empty());
    let panel = app.ui.tools.sessions.get_untracked();
    assert_eq!(panel.len(), 1);
    assert!(panel[0].action == Action::Cmd(format!("termSelect:{left}")));
    let select = app.ui.tools.editor_sessions.get_untracked()[0]
        .action
        .clone();
    check_find(&mut app);
    let moved = snapshot(&app);
    app.cmd("termFindClose").unwrap();
    assert_eq!(app.side_terminal_editor_id(), None);
    assert_eq!(app.bottom.tabs.len(), 2);

    app.act(Action::Select(text)).unwrap();
    assert_eq!(app.focus, Focus::Code);
    assert!(app.terminal_editor_id().is_none());
    assert_eq!(app.bottom.session_id(EDITOR_SIDE), None);
    assert_eq!(app.bottom.session_id(0), Some(left));
    assert_eq!(app.ui.tools.editor_sessions.get_untracked().len(), 1);
    app.act(select.clone()).unwrap();
    check_editor(&app, right);
    app.cmd("showTerminal").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(left));
    assert_eq!(app.terminal_editor_id(), Some(right));
    assert_eq!(app.bottom.side(), 0);
    assert_eq!(app.bottom.session_id(EDITOR_SIDE), Some(right));
    assert_eq!(app.bottom.tabs.len(), 2);
    assert!(app.ui.tools.find.query.get_untracked().is_empty());
    app.act(select.clone()).unwrap();
    app.cmd("termToPanel").unwrap();
    settle(&win, &mut app);
    assert!(app.terminal_editor_id().is_none() && !app.bottom.split());
    assert_eq!(app.bottom.session_id(0), Some(right));
    assert!(app.ui.tools.editor_sessions.get_untracked().is_empty());
    assert_eq!(app.ui.tools.sessions.get_untracked().len(), 2);
    check_find(&mut app);
    let mut buffer = app.bottom.term().unwrap().source().capture();
    let history = buffer.recent_commands();
    let previous = history
        .iter()
        .find(|entry| entry.command == read)
        .unwrap_or_else(|| {
            panic!(
                "before: {before}\nmoved: {moved}\nreturned: {}",
                snapshot(&app)
            )
        });
    assert_eq!(previous.exit, Some(0));
    let recovered = buffer.command_output(previous);
    assert!(recovered.contains("LAKE_first"));
    assert_eq!(
        recovered.lines().filter(|line| *line == "filler").count(),
        96,
        "{recovered:?}"
    );
    app.cmd("termFindClose").unwrap();
    app.cmd("termScrollToBottom").unwrap();
    fs::write(dir.path().join("release"), b"").unwrap();
    output(&mut app, 0, "BUSY_DONE");
    app.cmd(&format!("termSelect:{left}")).unwrap();
    app.act(select).unwrap();
    app.cmd(&format!("termEditorClose:{right}")).unwrap();
    assert_eq!(app.bottom.session_id(0), Some(left));
    assert_eq!(app.bottom.tabs.len(), 2);
    check_draft(&app, text);
    app.kill_term();
}

#[test]
#[ignore = "exits and replaces a real terminal editor without closing a text draft"]
fn editor_restart_and_close_keep_text_and_the_panel_terminal_independent() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    app.cmd("termNewEditor").unwrap();
    let first = app.terminal_editor_id().unwrap();
    check_editor(&app, first);
    assert!(!app.ui.tools.panel_open.get_untracked());
    assert_eq!(app.bottom.session_id(0), None);
    wait_prompt(&mut app, EDITOR_SIDE);
    assert!(app.ui.tools.sessions.get_untracked().is_empty());
    let old = app.ui.tools.editor_sessions.get_untracked()[0]
        .action
        .clone();
    app.cmd("prev").unwrap();
    assert_eq!(app.tabs.active, Some(text));
    assert!(app.terminal_editor_id().is_none());
    app.cmd("next").unwrap();
    check_editor(&app, first);

    // With only an editor open, Show Terminal must create an independent
    // panel session. Neither command is allowed to move the existing shell.
    app.cmd("showTerminal").unwrap();
    assert_eq!(app.terminal_editor_id(), Some(first));
    assert_eq!(app.bottom.side(), 0);
    assert!(app.ui.tools.panel_open.get_untracked());
    let panel = app.bottom.session_id(0).unwrap();
    assert_ne!(first, panel);
    wait_prompt(&mut app, 0);
    assert_eq!(app.ui.tools.sessions.get_untracked().len(), 1);
    app.act(old.clone()).unwrap();
    check_editor(&app, first);
    app.term_write(b"exit 0\r");
    wait_for(&mut app, "editor shell exits", |a| a.term_exited());
    check_editor(&app, first);
    assert_eq!(
        app.ui.tools.editor_sessions.get_untracked()[0].detail,
        "Exited"
    );
    app.cmd("restartTerm").unwrap();
    let fresh = app.terminal_editor_id().unwrap();
    assert_ne!(first, fresh);
    assert_eq!(app.bottom.session_id(0), Some(panel));
    wait_prompt(&mut app, EDITOR_SIDE);
    app.term_event(first, Event::Exit("late exit".into()));
    app.act(old).unwrap();
    app.cmd(&format!("termEditorClose:{first}")).unwrap();
    assert!(!app.term_exited());
    check_editor(&app, fresh);
    assert_eq!(app.focus, Focus::Terminal);
    check_draft(&app, text);
    app.cmd("close").unwrap();
    assert!(app.terminal_editor_id().is_none());
    assert!(app.ui.tools.panel_open.get_untracked());
    assert_eq!(app.bottom.session_id(0), Some(panel));
    assert!(app.ui.tools.editor_sessions.get_untracked().is_empty());
    assert_eq!(app.focus, Focus::Code);
    assert_eq!(app.tabs.active, Some(text));
    check_draft(&app, text);
    app.cmd("showTerminal").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(panel));
    assert_eq!(app.bottom.tabs.len(), 1);
    app.kill_term();
}

#[test]
#[ignore = "cycles through a draft and two running terminal editors"]
fn editor_cycle_context_menu_and_background_close_use_the_correct_location() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    app.cmd("termNewEditor").unwrap();
    let first = app.terminal_editor_id().unwrap();
    app.cmd("termNewEditor").unwrap();
    let second = app.terminal_editor_id().unwrap();
    assert_ne!(first, second);
    assert!(
        app.ui
            .tabs
            .with_untracked(|tabs| tabs.iter().all(|t| !t.active))
    );
    assert!(app.active().is_none());
    for cmd in ["save", "saveAs", "undo", "termRunSelected"] {
        assert!(app.cmd(cmd).is_err(), "{cmd}");
    }
    app.cmd("termProfileSplit").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termProfileSplit");
    app.cmd("dismiss").unwrap();
    assert_eq!(app.side_terminal_editor_id(), None);
    assert_eq!(app.bottom.tabs.len(), 2);
    app.cmd("next").unwrap();
    assert!(app.terminal_editor_id().is_none());
    assert!(
        app.ui
            .tabs
            .with_untracked(|tabs| tabs.iter().any(|t| t.active && t.id == text))
    );
    app.cmd("next").unwrap();
    check_editor(&app, first);
    app.cmd("prevTerm").unwrap();
    check_editor(&app, second);
    app.cmd("nextTerm").unwrap();
    check_editor(&app, first);
    app.cmd("prev").unwrap();
    assert_eq!(app.focus, Focus::Code);
    app.terminal_tab_menu(second, (120., 62.)).unwrap();
    let menu = app.ui.tools.menu.get_untracked().unwrap();
    assert!(menu.editor && menu.tab && menu.session == second);
    check_editor(&app, second);
    app.terminal_menu_action(menu.id, "termToPanel").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(second));
    assert_eq!(app.terminal_editor_id(), Some(first));
    assert_eq!(app.bottom.side(), 0);
    assert_eq!(app.bottom.session_id(EDITOR_SIDE), Some(first));
    app.cmd(&format!("termEditorClose:{first}")).unwrap();
    assert!(app.terminal_editor_id().is_none());
    assert_eq!(app.bottom.session_id(0), Some(second));
    assert_eq!(app.bottom.tabs.len(), 1);
    assert!(app.ui.tools.editor_sessions.get_untracked().is_empty());
    app.cmd(&format!("termEditorSelect:{second}")).unwrap();
    assert!(app.terminal_editor_id().is_none());
    check_draft(&app, text);
    app.kill_term();
}

const PROFILE: &str = "Editor test profile";

fn profile(root: &Path, marker: &str) {
    #[cfg(windows)]
    let (platform, program, args) = (
        "windows",
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        vec!["-NoLogo", "-NoProfile"],
    );
    #[cfg(unix)]
    let (platform, program, args) = (
        if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        },
        PathBuf::from("/bin/sh"),
        vec!["-i"],
    );
    let config = serde_json::json!({
        (format!("terminal.integrated.defaultProfile.{platform}")): PROFILE,
        (format!("terminal.integrated.profiles.{platform}")): {
            (PROFILE): {
                "path": program,
                "args": args,
                "env": {"DEVET_EDITOR_PROBE": marker, "ENV": null}
            }
        }
    });
    let dir = root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), config.to_string()).unwrap();
}

fn pending(app: &App) -> u64 {
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    assert!(app.ui.review.get_untracked().contains(PROFILE));
    assert!(app.bottom.tabs.is_empty());
    assert!(app.ui.tools.editor_sessions.get_untracked().is_empty());
    assert_eq!(app.choice, 0);
    app.review_id
}

#[test]
fn cancelling_the_profile_picker_review_or_changing_settings_cannot_launch_an_editor() {
    let dir = tempfile::tempdir().unwrap();
    profile(dir.path(), "before");
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    app.cmd("termProfileEditor").unwrap();
    let row = app
        .ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|r| r.label == PROFILE && matches!(r.action, Action::TerminalProfile(..)))
        .unwrap();
    app.act(row.action).unwrap();
    let cancelled = pending(&app);
    app.finish_review(cancelled, false).unwrap();
    app.finish_review(cancelled, true).unwrap();
    assert!(app.bottom.tabs.is_empty());
    app.cmd("termNewEditor").unwrap();
    let changed = pending(&app);
    profile(dir.path(), "changed");
    assert!(app.finish_review(changed, true).is_err());
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
    check_draft(&app, text);
}

#[test]
#[ignore = "starts the approved workspace profile directly in an editor"]
fn approved_profile_runs_in_the_editor_and_can_close_from_an_inactive_tab() {
    let dir = tempfile::tempdir().unwrap();
    profile(dir.path(), "EDITOR_APPROVED");
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    let text = draft(&mut app);
    app.cmd("termNewEditor").unwrap();
    let approval = pending(&app);
    app.finish_review(approval, true).unwrap();
    let id = app.terminal_editor_id().unwrap();
    check_editor(&app, id);
    assert!(app.ui.tools.sessions.get_untracked().is_empty());
    wait_prompt(&mut app, EDITOR_SIDE);
    if cfg!(windows) {
        app.term_write(b"Write-Output $env:DEVET_EDITOR_PROBE\r");
    } else {
        app.term_write(b"printf '%s\\n' \"$DEVET_EDITOR_PROBE\"\r");
    }
    output(&mut app, EDITOR_SIDE, "EDITOR_APPROVED");
    app.act(Action::Select(text)).unwrap();
    app.cmd(&format!("termEditorClose:{id}")).unwrap();
    assert!(app.bottom.tabs.is_empty());
    assert!(app.ui.tools.editor_sessions.get_untracked().is_empty());
    assert_eq!(app.focus, Focus::Code);
    check_draft(&app, text);
    app.kill_term();
}
