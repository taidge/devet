//! End-to-end command fixes with a real PTY and strictly local Git fixtures.
use super::*;
use crate::terminal::mouse::Button;
use history_tests::{run, split, wait, wait_prompt};
use std::{fs, process::Command};

const MODE: &str = "termShowQuickFixes";
const ALIAS: &str = "workbench.action.terminal.showQuickFixes";
const INVALID: &str = "git status -short";
const FIXED: &str = "git status --short";
const URL: &str = "https://github.com/test-org/fixture/pull/new/test";

fn git(root: &Path, args: &[&str]) {
    let mut child = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        child.creation_flags(0x08000000);
    }
    for name in [
        "GIT_DIR",
        "GIT_INDEX_FILE",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG_COUNT",
    ] {
        child.env_remove(name);
    }
    let result = child
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=.git/disabled",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn repo(parent: &Path) -> PathBuf {
    let root = parent.join("work");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "--template=", "-b", "main"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "fixture"]);
    fs::write(root.join("pending.txt"), "local\n").unwrap();
    dunce::canonicalize(root).unwrap()
}

fn prepare(app: &mut App, side: usize) {
    // Scope these settings to the fixture shell. Never change the test
    // runner's environment or load URL rewriting rules from user config.
    let command = if cfg!(windows) {
        "$env:GIT_ALLOW_PROTOCOL='file'; $env:GIT_CONFIG_NOSYSTEM='1'; $env:GIT_CONFIG_GLOBAL='NUL'; $env:LANGUAGE='C'"
    } else {
        "export GIT_ALLOW_PROTOCOL=file GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null LC_ALL=C"
    };
    run(app, side, command);
}

fn execute(app: &mut App, side: usize, command: &str, success: bool) -> usize {
    let term = app.bottom.at(side).unwrap();
    let previous = term
        .frame()
        .marks
        .iter()
        .rev()
        .find(|m| m.exit.is_some())
        .map(|m| m.row);
    let input = if cfg!(windows) {
        // The PowerShell integration supplies both the exit code and prompt.
        format!("{command}\r")
    } else {
        // Follow the history fixture on Unix and include a fresh prompt.
        // Git itself supplies the output and the actual exit status.
        assert!(!command.contains('\''));
        format!(
            "printf '\\033]633;A\\007$ \\033]633;B\\007%s\\n\\033]633;C\\007' '{command}'; {command}; printf '\\033]633;D;%s\\007\\033]633;A\\007$ \\033]633;B\\007' $?\r"
        )
    };
    term.write(input.as_bytes()).unwrap();
    let frame = wait(app, side, command, |f| {
        f.marks
            .iter()
            .any(|m| m.exit.is_some() && previous.is_none_or(|r| m.row > r))
            && f.marks
                .last()
                .is_some_and(|m| m.command.is_some() && m.end.is_none())
    });
    let mark = frame.marks.iter().rev().find(|m| m.exit.is_some()).unwrap();
    assert_eq!(
        mark.exit == Some(0),
        success,
        "{command}: {:?}",
        frame.lines
    );
    let buffer = app.bottom.at(side).unwrap().source().capture();
    let entry = buffer.finished_command(mark.row).unwrap();
    assert_eq!(entry.command, command);
    mark.row
}

fn click(app: &mut App, side: usize, row: usize) {
    let pane = app.bottom.bounds[side];
    let p = (
        pane.x + 8.,
        pane.y + 6. + (row as f64 + 0.5) * app.bottom.metrics.rh,
    );
    let mods = Modifiers::default();
    let press = app
        .term_mouse_down(side, p, Button::Left, mods)
        .expect("gutter click");
    assert!(app.ui.palette.get_untracked().is_empty());
    app.term_mouse_up(press, p, mods);
    assert_eq!(app.bottom.side(), side);
}

fn resolve(app: &App, label: &str) -> Action {
    assert_eq!(app.ui.palette.get_untracked(), MODE);
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .find(|row| row.label.contains(label) && matches!(row.action, Action::TerminalFix(..)))
        .unwrap_or_else(|| panic!("missing quick fix for {label}"))
        .action
}

fn via_mark(app: &mut App, side: usize, absolute: usize) -> Action {
    let frame = app.bottom.at(side).unwrap().frame();
    assert!((frame.top..frame.top + frame.lines.len()).contains(&absolute));
    click(app, side, absolute - frame.top);
    let menu = app.ui.tools.menu.get_untracked().expect("command menu");
    assert!(menu.entries().iter().any(|(key, _, _)| *key == MODE));
    app.act(Action::TerminalMenu(menu.id, MODE)).unwrap();
    resolve(app, FIXED)
}

fn review(app: &mut App, action: Action) -> Action {
    app.act(action).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentEdit");
    assert_eq!(app.ui.filter.get_untracked(), FIXED);
    let choices = app.ui.choices.get_untracked();
    assert!(matches!(
        choices[app.choice].action,
        Action::TermRecent(_, _, RecentOp::Back)
    ));
    choices
        .into_iter()
        .find(|row| matches!(row.action, Action::TermRecent(_, _, RecentOp::Run)))
        .expect("Run must be explicit")
        .action
}

#[test]
#[ignore = "real Git diagnostics, two local shell sessions and command review"]
fn fixes_are_bound_to_a_specific_failure_and_execute_only_after_review() {
    let tmp = tempfile::tempdir().unwrap();
    let root = repo(tmp.path());
    let win = WindowApp::new();
    let mut app = split(&win, &root);
    prepare(&mut app, 0);
    let panes = app.ui.tools.panes;
    let failed = execute(&mut app, 0, INVALID, false);
    let frame = app.bottom.at(0).unwrap().frame();
    let prompt = frame.marks.last().unwrap().row;
    let bulb = panes[0]
        .quick_fix_row()
        .expect("fix beside the next shell prompt");
    assert_eq!(frame.top + bulb, prompt);
    assert_ne!(prompt, failed);
    assert_eq!(app.bottom.side(), 1);
    assert!(panes[1].quick_fix_row().is_none());
    let peer = app
        .bottom
        .at(1)
        .unwrap()
        .source()
        .capture()
        .recent_commands();
    click(&mut app, 0, bulb);
    let action = resolve(&app, FIXED);
    let cancelled = review(&mut app, action);
    app.cmd("choose").unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    app.act(cancelled).unwrap();
    assert_eq!(
        app.bottom.term().unwrap().frame().marks.last().unwrap().row,
        prompt
    );

    app.cmd(ALIAS).unwrap();
    let stale = resolve(&app, FIXED);
    app.act(Action::Filter("status dashes".into())).unwrap();
    app.act(stale).unwrap();
    let other_session = resolve(&app, FIXED);
    app.panel_command("rightTerm").unwrap();
    app.act(other_session).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.bottom.side(), 1);
    app.cmd("leftTerm").unwrap();
    app.cmd(MODE).unwrap();
    let stale = resolve(&app, FIXED);
    app.cmd("dismiss").unwrap();
    let action = via_mark(&mut app, 0, failed);
    app.act(stale).unwrap();
    assert!(resolve(&app, FIXED) == action);
    let approved = review(&mut app, action);
    #[cfg(windows)]
    {
        app.act(approved).unwrap();
        assert!(app.ui.palette.get_untracked().is_empty());
        wait(&mut app, 0, "the explicitly approved status command", |f| {
            f.marks
                .last()
                .is_some_and(|m| m.row > prompt && m.command.is_some() && m.end.is_none())
        });
        let mut buffer = app.bottom.term().unwrap().source().capture();
        let latest = buffer.recent_commands().remove(0);
        assert_eq!(latest.command, FIXED);
        assert_eq!(latest.exit, Some(0));
        assert!(buffer.command_output(&latest).contains("pending.txt"));
    }
    #[cfg(unix)]
    {
        // The simulated Unix prompt is not an authenticated input target.
        drop(approved);
        app.cmd("dismiss").unwrap();
        execute(&mut app, 0, FIXED, true);
    }
    assert!(panes[0].quick_fix_row().is_none());
    app.cmd(MODE).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    // The previous error still has its own fix, independent of the latest
    // successful command. A new PTY write invalidates that open picker.
    let prior = via_mark(&mut app, 0, failed);
    let clean = execute(&mut app, 0, "git --version", true);
    app.act(prior).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    let terminal = app.bottom.term().unwrap().frame();
    click(&mut app, 0, clean - terminal.top);
    let menu = app.ui.tools.menu.get_untracked().unwrap();
    assert!(!menu.entries().iter().any(|(key, _, _)| *key == MODE));
    app.act(Action::TerminalMenu(menu.id, "dismiss")).unwrap();
    execute(
        &mut app,
        0,
        "git rev-parse --verify refs/heads/missing",
        false,
    );
    assert!(panes[0].quick_fix_row().is_none());
    app.cmd(ALIAS).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(
        app.bottom
            .at(1)
            .unwrap()
            .source()
            .capture()
            .recent_commands(),
        peer
    );
    app.kill_term();
}

#[test]
#[ignore = "local-only bare repository supplies a pull request hint; cancel without opening it"]
fn successful_local_push_offers_a_link_but_never_skips_the_review() {
    let tmp = tempfile::tempdir().unwrap();
    let root = repo(tmp.path());
    let bare = tmp.path().join("origin.git");
    fs::create_dir(&bare).unwrap();
    git(
        &bare,
        &["init", "--bare", "--template=", "-q", "-b", "main"],
    );
    // Only the generated local receiver has a hook. Git supplies the
    // "remote: " prefix when it transports the hook's output back to us.
    let hook = bare.join("hooks/post-receive");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, format!(
        "#!/bin/sh\ncat >/dev/null\necho '{URL}'\nfor i in 1 2 3 4 5; do echo trailer-$i; done\n"
    )).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.bottom.bounds[0] = Rect {
        x: 60.,
        y: 100.,
        width: 1800.,
        height: 680.,
    };
    app.cmd("showTerminal").unwrap();
    wait_prompt(&mut app, 0);
    prepare(&mut app, 0);
    execute(
        &mut app,
        0,
        "git push ../origin.git HEAD:refs/heads/test",
        true,
    );
    git(&bare, &["rev-parse", "--verify", "refs/heads/test"]);
    assert!(app.ui.tools.panes[0].quick_fix_row().is_some());
    app.cmd(MODE).unwrap();
    let link = resolve(&app, URL);
    assert!(app.review.is_none());
    app.act(link).unwrap();
    assert!(app.review.is_some());
    assert!(app.ui.review.get_untracked().contains(URL));
    let id = app.review_id;
    app.act(Action::Review(id, false)).unwrap();
    assert!(app.review.is_none());
    assert!(app.ui.palette.get_untracked().is_empty());
    app.kill_term();
}
#[cfg(windows)]
#[path = "terminal_fix_port_tests.rs"]
mod port_tests;

#[test]
#[ignore = "renders an actual Git failure in the mounted workbench"]
fn workbench_bulb_and_picker_keep_focus_until_review() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let root = repo(tmp.path());
    let win = WindowApp::new();
    win.renderer().set_viewport(1100, 700, 1.).unwrap();
    let mut app = create(&win, &root);
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let host = win.app();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let paint = |stage: &str| {
        settle();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        if let Some(dir) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
            fs::File::create_new(PathBuf::from(dir).join(format!("command-{stage}.rgba")))
                .unwrap()
                .write_all(raster.pixels())
                .unwrap();
        }
    };
    settle();
    app.cmd("showTerminal").unwrap();
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    wait_prompt(&mut app, 0);
    prepare(&mut app, 0);
    execute(&mut app, 0, INVALID, false);
    paint("bulb");
    let bulb = app.ui.tools.panes[0].quick_fix_row().unwrap();
    click(&mut app, 0, bulb);
    paint("fixes");
    app.poll();
    resolve(&app, FIXED);
    app.cmd("choose").unwrap();
    paint("fixed");
    app.poll();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentEdit");
    assert_eq!(app.ui.filter.get_untracked(), FIXED);
    assert_eq!(app.ui.choices.get_untracked()[app.choice].label, "Cancel");
    app.cmd("dismiss").unwrap();
    app.kill_term();
}
