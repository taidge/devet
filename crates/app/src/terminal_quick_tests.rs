//! Terminal quick access must route by session ID, even when the visible
//! names collide or closing a split changes all subsequent labels.
use super::*;
use history_tests::{split, wait_prompt};
use std::fs;

const QUICK: &str = "termQuick";
const SAME: &str = "编译 Alpha";
const PROFILE: &str = "Quick access fixture";

fn rows(app: &App) -> Vec<(String, QuickPick)> {
    assert_eq!(app.ui.palette.get_untracked(), QUICK);
    let rows: Vec<_> = app
        .ui
        .choices
        .get_untracked()
        .into_iter()
        .map(|row| {
            let Action::TerminalQuick(pick, QuickOp::Open) = row.action else {
                panic!("unexpected non-terminal choice: {}", row.label);
            };
            (row.label, pick)
        })
        .collect();
    let [.., new, profile] = rows.as_slice() else {
        panic!("missing terminal creation actions");
    };
    assert_eq!(new.0, "Create New Terminal");
    assert_eq!(new.1.target, QuickTarget::New);
    assert_eq!(profile.0, "Create New Terminal With Profile…");
    assert_eq!(profile.1.target, QuickTarget::Profile);
    rows
}

fn action(app: &App, target: QuickTarget, op: QuickOp) -> Action {
    let (_, pick) = rows(app)
        .into_iter()
        .find(|(_, pick)| pick.target == target)
        .unwrap_or_else(|| panic!("no row for {target:?}"));
    Action::TerminalQuick(pick, op)
}

fn apply(app: &mut App, target: QuickTarget, op: QuickOp) {
    let event = action(app, target, op);
    app.act(event).unwrap();
}

fn filter(app: &mut App, value: &str) {
    app.act(Action::Filter(value.into())).unwrap();
}

#[test]
fn prefix_and_direct_search_do_not_launch_a_shell_or_consume_file_queries() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("terminal.txt");
    fs::write(&path, "a document").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, tmp.path());
    app.index = vec![path.clone()];
    app.cmd("quick").unwrap();
    filter(&mut app, "term");
    assert_eq!(app.ui.palette.get_untracked(), "quick");
    filter(&mut app, "term ");
    assert_eq!(rows(&app).len(), 2);
    let stale = action(&app, QuickTarget::New, QuickOp::Open);
    filter(&mut app, "term unknown");
    assert_eq!(rows(&app).len(), 2);
    filter(&mut app, "terminal.txt");
    assert_eq!(app.ui.palette.get_untracked(), "quick");
    assert!(app.ui.choices.get_untracked()[0].action == Action::Open(path, None));
    app.act(stale).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "quick");
    app.cmd("dismiss").unwrap();
    app.cmd(QUICK).unwrap();
    assert!(app.ui.filter.get_untracked().is_empty());
    filter(&mut app, "direct search");
    assert_eq!(rows(&app).len(), 2);
    app.cmd("dismiss").unwrap();
    assert!(app.bottom.tabs.is_empty() && app.review.is_none());
}

fn rename(app: &mut App, name: &str) {
    app.cmd("termRename").unwrap();
    filter(app, name);
    app.cmd("choose").unwrap();
    assert_eq!(app.bottom.current().unwrap().display_title(), name);
}

#[test]
#[ignore = "creates a real split pair and an independent terminal editor"]
fn quick_actions_distinguish_hidden_editors_and_identically_named_split_panes() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, tmp.path());
    let [left, right] = app.bottom.pair().unwrap();
    rename(&mut app, SAME);
    app.cmd("leftTerm").unwrap();
    rename(&mut app, SAME);
    // A location setting alone affects the built-in shell as well, and
    // must not make the existing split part of a profile approval.
    let folder = tmp.path().join(".vscode");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("settings.json"),
        r#"{"terminal.integrated.defaultLocation":"editor"}"#,
    )
    .unwrap();
    app.reload_terminal_settings();
    app.cmd("newTerm").unwrap();
    assert!(app.review.is_none());
    wait_prompt(&mut app, EDITOR_SIDE);
    let editor = app.terminal_editor_id().unwrap();
    rename(&mut app, SAME);
    app.cmd("new").unwrap();
    assert!(app.terminal_editor_id().is_none());

    app.cmd("quick").unwrap();
    filter(&mut app, "term 编aP");
    let matches = rows(&app);
    assert_eq!(matches.len(), 5);
    for (index, target, number, highlighted) in [
        (0, QuickTarget::Panel(left), "1.1", [5, 8, 10]),
        (1, QuickTarget::Panel(right), "1.2", [5, 8, 10]),
        (2, QuickTarget::Editor(editor), "1", [3, 6, 8]),
    ] {
        let (label, pick) = &matches[index];
        assert_eq!(label, &format!("{number}: {SAME}"));
        assert_eq!(pick.target, target);
        assert_eq!(pick.highlights, highlighted);
    }
    let stale = action(&app, QuickTarget::Panel(left), QuickOp::Kill);
    filter(&mut app, "term no-match");
    assert_eq!(rows(&app).len(), 2);
    filter(&mut app, "term 编aP");
    app.act(stale).unwrap();
    assert_eq!(rows(&app).len(), 5);
    assert_eq!(app.bottom.tabs.len(), 3);

    apply(&mut app, QuickTarget::Editor(editor), QuickOp::Background);
    assert_eq!(app.terminal_editor_id(), Some(editor));
    assert_eq!(app.ui.filter.get_untracked(), "term 编aP");
    apply(&mut app, QuickTarget::Panel(right), QuickOp::Background);
    assert_eq!(app.bottom.pair(), Some([left, right]));
    assert_eq!(app.bottom.side(), 1);
    assert!(
        app.ui
            .tools
            .title
            .with_untracked(|t| t.starts_with("2 / 2   "))
    );
    assert_eq!(app.focus, Focus::Palette);
    apply(&mut app, QuickTarget::Editor(editor), QuickOp::Rename);
    assert_eq!(app.ui.palette.get_untracked(), "termRename");
    assert_eq!(app.ui.filter.get_untracked(), SAME);
    filter(&mut app, "服务 β");
    app.cmd("choose").unwrap();
    assert_eq!(app.terminal_editor_id(), Some(editor));
    assert_eq!(app.bottom.current().unwrap().display_title(), "服务 β");

    app.cmd(QUICK).unwrap();
    filter(&mut app, "服务");
    assert_eq!(rows(&app).len(), 3);
    let old_editor = action(&app, QuickTarget::Editor(editor), QuickOp::Kill);
    app.cmd("choose").unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.terminal_editor_id(), Some(editor));
    app.cmd("restartTerm").unwrap();
    wait_prompt(&mut app, EDITOR_SIDE);
    let restarted = app.terminal_editor_id().unwrap();
    assert_ne!(restarted, editor);
    app.cmd(QUICK).unwrap();
    app.act(old_editor).unwrap();
    assert_eq!(app.terminal_editor_id(), Some(restarted));
    app.choice = 2;
    app.choices();
    assert_eq!(
        rows(&app)[app.choice].1.target,
        QuickTarget::Editor(restarted)
    );
    let late = action(&app, QuickTarget::Panel(left), QuickOp::Open);
    apply(&mut app, QuickTarget::Panel(left), QuickOp::Kill);
    assert_eq!(app.terminal_editor_id(), Some(restarted));
    app.act(late).unwrap();
    let remaining = rows(&app);
    assert_eq!(remaining.len(), 4);
    assert_eq!(remaining[0].0, format!("1: {SAME}"));
    assert_eq!(remaining[0].1.target, QuickTarget::Panel(right));
    assert_eq!(app.choice, 1);
    assert_eq!(
        remaining[app.choice].1.target,
        QuickTarget::Editor(restarted)
    );
    assert!(app.bottom.splits.is_empty());
    apply(&mut app, QuickTarget::Editor(restarted), QuickOp::Kill);
    assert_eq!(rows(&app).len(), 3);
    apply(&mut app, QuickTarget::Panel(right), QuickOp::Open);
    assert_eq!(app.focus, Focus::Terminal);
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.bottom.session_id(0), Some(right));
    assert_eq!(app.bottom.tabs.len(), 1);
    app.kill_term();
}

fn settings(root: &Path, location: &str) {
    #[cfg(windows)]
    let (platform, path, args) = (
        "windows",
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        vec!["-NoLogo", "-NoProfile"],
    );
    #[cfg(unix)]
    let (platform, path, args) = (
        if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        },
        PathBuf::from("/bin/sh"),
        vec!["-i"],
    );
    let config = serde_json::json!({
        "terminal.integrated.defaultLocation": location,
        (format!("terminal.integrated.defaultProfile.{platform}")): PROFILE,
        (format!("terminal.integrated.profiles.{platform}")): {
            (PROFILE): { "path": path, "args": args, "env": {"ENV": null} }
        }
    });
    let dir = root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), config.to_string()).unwrap();
}

fn profile_action(app: &App, mode: &str) -> Action {
    assert_eq!(app.ui.palette.get_untracked(), mode);
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|row| row.label == PROFILE && matches!(row.action, Action::TerminalProfile(..)))
        .expect("workspace profile")
        .action
}

fn pick_profile(app: &mut App, mode: &str) {
    let event = profile_action(app, mode);
    app.act(event).unwrap();
}

fn review(app: &App, location: &str) -> u64 {
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    assert_eq!(app.choice, 0);
    let body = app.ui.review.get_untracked();
    assert!(
        body.contains(PROFILE) && body.contains(&format!("Location: {location}")),
        "{body}"
    );
    app.review_id
}

#[test]
fn location_defaults_are_rechecked_before_launch_and_explicit_commands_override_them() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    settings(root, "editor");
    let win = WindowApp::new();
    let mut app = create(&win, root);
    app.cmd("termProfileNew").unwrap();
    let stale = profile_action(&app, "termProfileNew");
    settings(root, "panel");
    assert!(app.act(stale).is_err());
    assert!(app.review.is_none() && app.bottom.tabs.is_empty());
    for (location, cmd, expected) in [
        ("editor", "newTerm", "Editor"),
        ("editor", "termProfileNew", "Editor"),
        ("editor", "newPanelTerm", "Panel"),
        ("editor", "termProfilePanel", "Panel"),
        ("panel", "termNewEditor", "Editor"),
        ("panel", "termProfileEditor", "Editor"),
    ] {
        settings(root, location);
        app.reload_terminal_settings();
        app.cmd(cmd).unwrap();
        if cmd.starts_with("termProfile") {
            pick_profile(&mut app, cmd);
        }
        let id = review(&app, expected);
        if matches!(cmd, "newTerm" | "termProfileNew") {
            // A fresh disk read is required even without a reload event.
            settings(root, "panel");
            assert!(app.finish_review(id, true).is_err(), "{cmd}");
        } else {
            app.finish_review(id, false).unwrap();
        }
        assert!(app.review.is_none() && app.bottom.tabs.is_empty(), "{cmd}");
    }
}

#[test]
#[ignore = "launches a workspace shell in the editor and one in the panel"]
fn quick_creation_uses_the_default_location_but_explicit_panel_review_stays_bound() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    settings(root, "editor");
    let win = WindowApp::new();
    let mut app = create(&win, root);
    app.cmd(QUICK).unwrap();
    apply(&mut app, QuickTarget::Profile, QuickOp::Open);
    pick_profile(&mut app, "termProfileNew");
    let cancelled = review(&app, "Editor");
    app.finish_review(cancelled, false).unwrap();
    assert!(app.bottom.tabs.is_empty());

    app.cmd("quick").unwrap();
    filter(&mut app, "term no-match");
    apply(&mut app, QuickTarget::New, QuickOp::Open);
    let id = review(&app, "Editor");
    app.finish_review(id, true).unwrap();
    let editor = app.terminal_editor_id().unwrap();
    wait_prompt(&mut app, EDITOR_SIDE);
    assert!(app.ui.tools.sessions.get_untracked().is_empty());
    app.cmd("termProfilePanel").unwrap();
    pick_profile(&mut app, "termProfilePanel");
    let id = review(&app, "Panel");
    settings(root, "panel");
    app.finish_review(id, true).unwrap();
    wait_prompt(&mut app, 0);
    let panel = app.bottom.session_id(0).unwrap();
    assert_eq!(app.terminal_editor_id(), Some(editor));
    assert_eq!(app.bottom.side(), 0);
    assert_ne!(panel, editor);
    assert!(
        !app.ui
            .tools
            .title
            .with_untracked(|t| t.starts_with("2 / 2   "))
    );
    assert!(
        app.ui.tools.panes[0]
            .title
            .with_untracked(|t| t.starts_with("1   "))
    );
    assert_eq!(app.ui.tools.sessions.get_untracked().len(), 1);
    assert_eq!(app.ui.tools.editor_sessions.get_untracked().len(), 1);
    app.cmd(QUICK).unwrap();
    apply(&mut app, QuickTarget::Editor(editor), QuickOp::Open);
    assert_eq!(app.terminal_editor_id(), Some(editor));
    assert_eq!(app.bottom.tabs.len(), 2);
    app.kill_term();
}

#[test]
#[ignore = "checks focus restoration with a live split and a removed sibling"]
fn command_palette_switch_and_background_kill_keep_the_survivor_focused() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, tmp.path());
    let [left, right] = app.bottom.pair().unwrap();
    assert_eq!(app.bottom.session_id(1), Some(right));
    app.act(Action::Cmd("commands".into())).unwrap();
    filter(&mut app, "Switch Active Terminal");
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(app.focus, Focus::Palette);
    assert_eq!(rows(&app)[0].1.target, QuickTarget::Panel(left));
    app.terminal_quick_key(QuickOp::Kill).unwrap();
    assert_eq!(app.focus, Focus::Palette);
    assert!(!app.bottom.split());
    assert_eq!(app.bottom.session_id(0), Some(right));
    assert_eq!(rows(&app)[0].1.target, QuickTarget::Panel(right));
    assert!(
        !app.ui
            .tools
            .title
            .with_untracked(|t| t.starts_with("2 / 2   "))
    );
    assert!(
        app.ui.tools.panes[0]
            .title
            .with_untracked(|t| t.starts_with("1   "))
    );
    app.act(Action::Cmd("dismiss".into())).unwrap();
    assert_eq!(app.focus, Focus::Terminal);
    assert!(app.ui.palette.get_untracked().is_empty());
    app.kill_term();
}
