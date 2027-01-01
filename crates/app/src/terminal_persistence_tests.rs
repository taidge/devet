//! Reopening a workspace recreates shells. Saved output is never shell input.
use super::*;
use coexist_tests::{HEIGHT, WIDTH};
use devet_storage::{
    Store,
    terminal::{Layout, Place, Tab},
};
use editor_tests::settle;
use history_tests::{input_prompt, wait, wait_prompt};
use std::{fs, io::Write};

const PROFILE: &str = "Restore fixture";
const MARKERS: [&str; TERM_SIDES] = [
    "INDEX_COMPLETE",
    "CHECK_COMPLETE",
    "BUILD_COMPLETE",
    "CLIENT_COMPLETE",
];

fn workspace(parent: &Path) -> (PathBuf, Store) {
    let root = parent.join("workspace");
    fs::create_dir_all(root.join(".vscode")).unwrap();
    (
        dunce::canonicalize(root).unwrap(),
        Store::at(parent.join("local")),
    )
}

fn open(win: &WindowApp, root: &Path, store: &Store) -> App {
    let mut app = create(win, root);
    app.store = Some(store.clone());
    app
}

fn saved(root: &Path) -> Layout {
    Layout {
        tabs: vec![Tab {
            id: 45,
            place: Place::Panel,
            cwd: root.to_owned(),
            profile: Some(PROFILE.into()),
            name: Some("Saved profile".into()),
            icon: None,
            color: None,
            rows: 16,
            cols: 90,
            fixed_cols: None,
            replay: "prior output\r\n".into(),
        }],
        mru: vec![45],
        panel_open: true,
        focused: true,
        ..Default::default()
    }
}

fn configure_profile(root: &Path, value: &str) {
    #[cfg(windows)]
    let (os, program, args) = (
        "windows",
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        vec!["-NoLogo", "-NoProfile"],
    );
    #[cfg(unix)]
    let (os, program, args) = (
        if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        },
        PathBuf::from("/bin/sh"),
        vec!["-i"],
    );
    let settings = serde_json::json!({
        (format!("terminal.integrated.defaultProfile.{os}")): PROFILE,
        (format!("terminal.integrated.profiles.{os}")): {
            (PROFILE): {"path":program, "args":args, "env":{"DEVET_REOPEN":value,"ENV":null}}
        }
    });
    fs::write(root.join(".vscode/settings.json"), settings.to_string()).unwrap();
}

fn review(app: &App) -> u64 {
    assert!(matches!(
        app.review.as_ref(),
        Some(Review::TerminalProfile(_))
    ));
    assert_eq!(app.choice, 0);
    assert!(app.ui.review.get_untracked().contains(PROFILE));
    assert!(app.bottom.tabs.is_empty());
    app.review_id
}

#[test]
fn invalid_disabled_or_cross_workspace_snapshots_do_not_request_a_process() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, store) = workspace(tmp.path());
    let layout = saved(&root);
    store.save_terminals(&root, &layout).unwrap();
    let other = tmp.path().join("elsewhere");
    fs::create_dir(&other).unwrap();
    let win = WindowApp::new();
    let mut app = open(&win, &other, &store);
    app.revive_terminals().unwrap();
    assert!(app.bottom.tabs.is_empty() && app.review.is_none());
    assert_eq!(store.load_terminals(&root), Some(layout.clone()));

    let path = fs::read_dir(tmp.path().join("local"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with(".terminals.json"))
        .unwrap();
    fs::write(path, br#"{"version":1,"layout":{"tabs":["#).unwrap();
    let win = WindowApp::new();
    let mut app = open(&win, &root, &store);
    app.revive_terminals().unwrap();
    assert!(app.bottom.tabs.is_empty() && app.review.is_none());
    assert!(store.load_terminals(&root).is_none());

    for config in [
        r#"{"terminal.integrated.enablePersistentSessions":false}"#,
        r#"{"terminal.integrated.persistentSessionReviveProcess":"never"}"#,
    ] {
        fs::write(root.join(".vscode/settings.json"), config).unwrap();
        store.save_terminals(&root, &layout).unwrap();
        let win = WindowApp::new();
        let mut app = open(&win, &root, &store);
        app.revive_terminals().unwrap();
        assert!(app.bottom.tabs.is_empty() && app.review.is_none());
        assert!(store.load_terminals(&root).is_none(), "{config}");
    }
}

#[test]
fn restore_does_not_substitute_a_missing_profile_or_trust_a_changed_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, store) = workspace(tmp.path());
    let layout = saved(&root);
    store.save_terminals(&root, &layout).unwrap();
    let win = WindowApp::new();
    let mut app = open(&win, &root, &store);
    app.revive_terminals().unwrap();
    assert!(app.bottom.tabs.is_empty() && app.review.is_none());
    for change in [false, true] {
        configure_profile(&root, "expected");
        store.save_terminals(&root, &layout).unwrap();
        let win = WindowApp::new();
        let mut app = open(&win, &root, &store);
        app.revive_terminals().unwrap();
        let id = review(&app);
        if change {
            configure_profile(&root, "changed after review");
            assert!(app.finish_review(id, true).is_err());
        } else {
            app.finish_review(id, false).unwrap();
            app.finish_review(id, true).unwrap();
        }
        assert!(app.bottom.tabs.is_empty() && app.review.is_none());
    }
}

#[test]
fn opening_a_file_does_not_overwrite_workspace_history() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, store) = workspace(tmp.path());
    let layout = saved(&root);
    store.save_terminals(&root, &layout).unwrap();
    let win = WindowApp::new();
    let mut app = open(&win, &root, &store);
    app.bottom.preserve_saved = true;
    app.persist_terminals().unwrap();
    assert_eq!(store.load_terminals(&root), Some(layout));
    app.bottom.preserve_saved = false;
    app.persist_terminals().unwrap();
    assert!(store.load_terminals(&root).is_none());
}

#[test]
#[ignore = "starts the surviving half of a saved split"]
fn declining_a_profile_advances_review_and_drops_the_orphan_pair() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, store) = workspace(tmp.path());
    configure_profile(&root, "approved");
    let mut layout = saved(&root);
    let mut next = layout.tabs[0].clone();
    next.id += 1;
    next.cwd = root.join("removed");
    layout.mru.push(next.id);
    layout.pairs.push([layout.tabs[0].id, next.id]);
    layout.tabs.push(next);
    store.save_terminals(&root, &layout).unwrap();
    let win = WindowApp::new();
    let mut app = open(&win, &root, &store);
    app.revive_terminals().unwrap();
    let first = review(&app);
    app.finish_review(first, false).unwrap();
    let second = review(&app);
    assert_ne!(first, second);
    app.persist_terminals().unwrap();
    assert_eq!(store.load_terminals(&root), Some(layout));
    app.finish_review(second, true).unwrap();
    wait_prompt(&mut app, 0);
    app.revive_terminals().unwrap();
    assert_eq!(app.bottom.tabs.len(), 1);
    assert_eq!(app.bottom.tabs[0].launch_dir, root);
    assert!(app.bottom.splits.is_empty() && app.review.is_none());
    app.kill_term();
}

fn screen(app: &App, side: usize) -> String {
    let mut buf = app.bottom.at(side).unwrap().source().capture();
    let cols = buf.frame(buf.base()).cols;
    buf.text((buf.base(), 0), (buf.bottom(), cols))
}

fn output(app: &mut App, side: usize, marker: &str) {
    wait(app, side, marker, |frame| {
        (!cfg!(windows) || input_prompt(frame))
            && frame.lines.iter().any(|line| {
                line.iter()
                    .map(|s| s.text.as_str())
                    .collect::<String>()
                    .trim()
                    == marker
            })
    });
}

#[test]
#[ignore = "starts two separately approved workspace shells with different environments"]
fn profile_restore_reloads_current_settings_and_only_stores_the_name() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, store) = workspace(tmp.path());
    configure_profile(&root, "old-environment");
    {
        let win = WindowApp::new();
        let mut app = open(&win, &root, &store);
        app.cmd("newTerm").unwrap();
        let id = review(&app);
        app.finish_review(id, true).unwrap();
        wait_prompt(&mut app, 0);
        app.persist_terminals().unwrap();
        let saved = store.load_terminals(&root).unwrap();
        assert_eq!(saved.tabs[0].profile.as_deref(), Some(PROFILE));
        let json = serde_json::to_string(&saved).unwrap();
        for key in [
            "DEVET_REOPEN",
            "old-environment",
            "\"args\"",
            "\"env\"",
            "-NoProfile",
        ] {
            assert!(!json.contains(key), "{key}");
        }
        app.kill_term();
    }
    configure_profile(&root, "FRESH_ENVIRONMENT");
    let win = WindowApp::new();
    let mut app = open(&win, &root, &store);
    app.revive_terminals().unwrap();
    let id = review(&app);
    app.finish_review(id, true).unwrap();
    wait_prompt(&mut app, 0);
    app.term_write(if cfg!(windows) {
        b"Write-Output $env:DEVET_REOPEN\r"
    } else {
        b"echo \"$DEVET_REOPEN\"\r"
    });
    output(&mut app, 0, "FRESH_ENVIRONMENT");
    app.kill_term();
}

fn select(app: &mut App, side: usize) {
    let id = app.bottom.session_id(side).unwrap();
    let command = if side < EDITOR_SIDE {
        "termSelect"
    } else {
        "termEditorSelect"
    };
    app.cmd(&format!("{command}:{id}")).unwrap();
    assert_eq!(app.bottom.side(), side);
}

fn mount(win: &WindowApp, app: &App) {
    win.renderer()
        .set_viewport(WIDTH as u32, HEIGHT as u32, 1.)
        .unwrap();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
}

fn populate(app: &mut App, side: usize) {
    select(app, side);
    let file = format!("report-{side}.txt");
    let report = (1..=12)
        .map(|n| format!("  batch {n:02}   ok\n"))
        .collect::<String>();
    let mut folder = app.root.clone();
    let mut input = String::new();
    if side == SIDE_EDITOR {
        folder.push("client");
        input.push_str(if cfg!(windows) {
            "Set-Location client; Add-Content once.log FIRST; "
        } else {
            // Not every Unix shell in the test environment reports its cwd.
            "cd client; printf '\\033]633;P;Cwd=%s\\007\\n' \"$PWD\"; echo FIRST >>once.log; "
        });
    }
    fs::write(folder.join(&file), format!("{report}{}\n", MARKERS[side])).unwrap();
    let read = if cfg!(windows) { "Get-Content" } else { "cat" };
    input.push_str(&format!("{read} {file}\r"));
    app.term_write(input.as_bytes());
    output(app, side, MARKERS[side]);
    let style = &mut app.bottom.tabs[app.bottom.active].style;
    style.name = Some(["Index", "Validation", "Builder", "Client · 终端"][side].into());
    if side == EDITOR_SIDE {
        style.icon = Some("vendor-shell".into());
    }
    if side == SIDE_EDITOR {
        style.icon = Some("rust".into());
        style.color = Some("Blue");
    }
    app.terminal_tabs();
}

fn history_raster(win: &WindowApp, app: &mut App) {
    for side in [1, EDITOR_SIDE, 0, SIDE_EDITOR] {
        select(app, side);
        app.cmd("termScrollToTop").unwrap();
        wait(app, side, "restored scrollback", |f| {
            f.top == f.base && f.scrollback > 0
        });
    }
    settle(win, app);
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    assert_eq!(raster.pixels().len(), WIDTH * HEIGHT * 4);
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("persistence.rgba"))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }
}

#[test]
#[ignore = "opens the same workspace twice with a saved file and four real PTYs"]
fn reopen_mints_new_sessions_and_restores_grids_without_replaying_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, store) = workspace(tmp.path());
    let source = root.join("saved.txt");
    fs::write(&source, "first line\nsaved document\n").unwrap();
    let client = root.join("client");
    fs::create_dir(&client).unwrap();
    let log = client.join("once.log");
    let (old_ids, original) = {
        let win = WindowApp::new();
        let mut app = open(&win, &root, &store);
        app.open(source.clone(), Some((2, 3))).unwrap();
        mount(&win, &app);
        for cmd in ["splitTerm", "termNewEditor", "splitTerm"] {
            app.cmd(cmd).unwrap();
        }
        settle(&win, &mut app);
        for side in 0..TERM_SIDES {
            wait_prompt(&mut app, side);
        }
        settle(&win, &mut app);
        // Different from creation order, including the selected panel half.
        for side in [1, EDITOR_SIDE, 0, SIDE_EDITOR] {
            populate(&mut app, side);
        }
        let ids = app.bottom.visible_ids().map(Option::unwrap);
        let bytes = fs::read(&log).unwrap();
        assert!(!bytes.is_empty());
        app.persist_terminals().unwrap();
        app.remember_checked().unwrap();
        let saved = store.load_terminals(&root).unwrap();
        assert_eq!(saved.tabs.len(), TERM_SIDES);
        assert_eq!(saved.pairs, [[ids[0], ids[1]]]);
        assert_eq!(
            saved.mru,
            [ids[1], ids[EDITOR_SIDE], ids[0], ids[SIDE_EDITOR]]
        );
        assert!(saved.panel_open && saved.left_open && saved.right_open && saved.focused);
        let right = saved
            .tabs
            .iter()
            .find(|t| t.id == ids[SIDE_EDITOR])
            .unwrap();
        assert_eq!(right.place, Place::Right);
        assert_eq!(dunce::canonicalize(&right.cwd).unwrap(), client);
        assert_eq!(right.icon.as_deref(), Some("rust"));
        assert_eq!(
            saved
                .tabs
                .iter()
                .find(|t| t.id == ids[EDITOR_SIDE])
                .unwrap()
                .icon
                .as_deref(),
            Some("vendor-shell")
        );
        assert_eq!(right.color.as_deref(), Some("Blue"));
        app.kill_term();
        (ids, bytes)
    };

    let win = WindowApp::new();
    let mut app = open(&win, &root, &store);
    assert!(app.restore(true));
    assert_eq!(
        app.tabs.current().unwrap().path.as_deref(),
        Some(source.as_path())
    );
    mount(&win, &app);
    app.revive_terminals().unwrap();
    assert!(app.review.is_none());
    settle(&win, &mut app);
    let ids = app.bottom.visible_ids().map(Option::unwrap);
    assert_eq!(app.bottom.tabs.len(), TERM_SIDES);
    let last_generation = old_ids.into_iter().max().unwrap();
    assert!(ids.iter().all(|id| *id > last_generation));
    assert_eq!(app.bottom.panel_pair(), Some([ids[0], ids[1]]));
    assert_eq!(
        app.bottom.locations.order().collect::<Vec<_>>(),
        [ids[1], ids[EDITOR_SIDE], ids[0], ids[SIDE_EDITOR]]
    );
    assert_eq!(
        app.bottom.tabs[app.bottom.panel_index().unwrap()].id,
        ids[0]
    );
    assert_eq!(app.terminal_editor_id(), Some(ids[EDITOR_SIDE]));
    assert_eq!(app.side_terminal_editor_id(), Some(ids[SIDE_EDITOR]));
    assert_eq!(app.bottom.side(), SIDE_EDITOR);
    assert_eq!(app.focus, Focus::Terminal);
    let right = app.bottom.current().unwrap();
    assert_eq!(right.display_title(), "Client · 终端");
    assert_eq!(right.style.icon.as_deref(), Some("rust"));
    assert_eq!(
        app.bottom
            .tabs
            .iter()
            .find(|t| t.id == ids[EDITOR_SIDE])
            .unwrap()
            .style
            .icon
            .as_deref(),
        Some("vendor-shell")
    );
    assert_eq!(right.style.color, Some("Blue"));
    assert_eq!(dunce::canonicalize(&right.launch_dir).unwrap(), client);
    for (side, id) in old_ids.into_iter().enumerate() {
        wait_prompt(&mut app, side);
        app.term_event(
            id,
            Event::Exit("late exit from a previous generation".into()),
        );
        assert!(
            app.bottom.tabs[app.bottom.visible(side).unwrap()]
                .exit
                .is_none()
        );
        let history = screen(&app, side);
        assert!(
            history.contains("History restored"),
            "pane {side}: {history:?}"
        );
        for (i, marker) in MARKERS.iter().enumerate() {
            assert_eq!(
                history.contains(marker),
                i == side,
                "pane {side}: {history:?}"
            );
        }
    }
    history_raster(&win, &mut app);
    // A file created after reopening can only be read by the new shell in
    // its restored subdirectory. No old command should append to once.log.
    app.cmd("termScrollToBottom").unwrap();
    fs::write(client.join("fresh.txt"), "FRESH_INPUT_OK\n").unwrap();
    app.term_write(if cfg!(windows) {
        b"Get-Content fresh.txt\r"
    } else {
        b"cat fresh.txt\r"
    });
    output(&mut app, SIDE_EDITOR, "FRESH_INPUT_OK");
    assert_eq!(fs::read(&log).unwrap(), original);
    assert!(!root.join("once.log").exists());
    let text = app.tabs.active.unwrap();
    app.act(Action::Select(text)).unwrap();
    assert_eq!(app.location().unwrap().path, source);
    assert_eq!(app.side_terminal_editor_id(), Some(ids[SIDE_EDITOR]));
    assert_eq!(app.bottom.panel_pair(), Some([ids[0], ids[1]]));
    app.kill_term();
}

#[test]
#[ignore = "two real shells with independent native workbench sessions"]
fn exit_merges_child_grids_even_when_window_local_ids_coincide() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, store) = workspace(tmp.path());
    let main_win = WindowApp::new();
    let mut main = open(&main_win, &root, &store);
    main.cmd("newTerm").unwrap();
    let (_win, mut child) = main
        .prepare_terminal_window(WindowAction::New, main.bus.clone())
        .unwrap();
    wait_prompt(&mut main, 0);
    wait_prompt(&mut child, EDITOR_SIDE);
    assert_eq!(main.window_terminal_id(), child.window_terminal_id());
    main.persist_terminal_windows([&child].into_iter()).unwrap();
    let saved = store.load_terminals(&root).unwrap();
    assert_eq!(saved.tabs.len(), 2);
    assert_eq!(saved.tabs[0].place, Place::Panel);
    assert_eq!(saved.tabs[1].place, Place::Left);
    assert_ne!(saved.tabs[0].id, saved.tabs[1].id);
    assert_eq!(saved.mru.last(), main.window_terminal_id().as_ref());
    assert!(saved.panel_open && !saved.left_open);

    // Opening a link in a compact terminal targets the main document area.
    let link = root.join("output.txt");
    fs::write(&link, "terminal link").unwrap();
    child.open(link.clone(), Some((0, 1))).unwrap();
    main.poll();
    assert!(child.tabs.docs.is_empty());
    assert_eq!(main.location().unwrap().path, link);
    main.kill_term();
    main.persist_terminal_windows([&child].into_iter()).unwrap();
    let only = store.load_terminals(&root).unwrap();
    assert!(only.left_open && !only.panel_open);
    assert_eq!(only.tabs.len(), 1);
    child.kill_term();
}

#[test]
fn compact_window_reviews_workspace_shell_before_start_and_limits_its_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, store) = workspace(tmp.path());
    configure_profile(&root, "review-required");
    let main_win = WindowApp::new();
    let mut main = open(&main_win, &root, &store);
    let (win, mut child) = main
        .prepare_terminal_window(WindowAction::New, main.bus.clone())
        .unwrap();
    assert!(child.auxiliary && child.store.is_none());
    assert!(main.review.is_none() && main.bottom.tabs.is_empty());
    let token = review(&child);
    child.finish_review(token, false).unwrap();
    assert!(child.review.is_none() && child.bottom.tabs.is_empty());
    assert!(child.cmd("folder").is_err());
    child.cmd("commands").unwrap();
    let items = child.ui.choices.get_untracked();
    assert!(
        items
            .iter()
            .any(|it| matches!(&it.action, Action::Cmd(s) if s == "termNewWindow"))
    );
    assert!(
        !items
            .iter()
            .any(|it| matches!(&it.action, Action::Cmd(s) if s == "new" || s == "folder"))
    );
    drop(child);
    drop(win);
}
