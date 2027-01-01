//! Send the OSC from the child process. Replies are captured by the test
//! workbench before they can reach an interactive shell's line editor.
use super::*;
use crate::terminal::osc99::Priority;
use history_tests::{split, wait, wait_prompt};
use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use ui::{Notice, NoticeOp};

const SETTING: &str = "terminal.integrated.enableNotifications";
const BUTTONS: &str = "SW5zcGVjdOKAqExhdGVy"; // Inspect, U+2028, Later

fn send(app: &mut App, side: usize, parts: &[&str]) {
    // The fence occurs only in the output, never in echoed shell input.
    // This also synchronizes negative assertions such as disabled delivery.
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let fence = format!("#notice-{n}#");
    let mut body = String::new();
    for part in parts {
        assert!(part.is_ascii() && !part.contains(['$', '"', '\'', '\\', '%']));
        if cfg!(windows) {
            body.push_str(&format!("$([char]27)]99;{part}$([char]7)"));
        } else {
            body.push_str(&format!("\\033]99;{part}\\007"));
        }
    }
    let command = if cfg!(windows) {
        format!("[Console]::WriteLine(\"{body}$([char]35)notice-{n}#\")\r")
    } else {
        format!("printf '{body}\\043notice-{n}#\\n'\r")
    };
    app.bottom
        .at(side)
        .unwrap()
        .write(command.as_bytes())
        .unwrap();
    wait(app, side, &fence, |frame| {
        frame.lines.iter().any(|line| {
            line.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
                .contains(&fence)
        })
    });
    app.poll();
}

fn notice(app: &App, session: u64, id: &str) -> Notice {
    let rows = app.ui.notices.rows.get_untracked();
    let mut matches = rows
        .iter()
        .filter(|row| row.session == session && row.shown.id.as_deref() == Some(id));
    let result = matches
        .next()
        .unwrap_or_else(|| panic!("missing {session}/{id}: {rows:?}"));
    assert!(
        matches.next().is_none(),
        "duplicate {session}/{id}: {rows:?}"
    );
    result.clone()
}

fn act(app: &mut App, notice: &Notice, op: NoticeOp) {
    app.act(Action::TerminalNotice(notice.token, op)).unwrap();
}

fn replies(app: &mut App, expected: &[(u64, &str)]) {
    let received = std::mem::take(&mut app.bottom.notices.replies);
    let actual: Vec<_> = received
        .iter()
        .map(|(id, data)| (*id, data.as_str()))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
#[ignore = "uses two real shells in an isolated workspace and restarts one"]
fn updates_buttons_close_and_disable_are_scoped_to_the_current_session_and_token() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, dir.path());
    let [left, right] = app.bottom.pair().unwrap();
    app.reload_terminal_settings();
    app.cmd("termDisableNotifications").unwrap();
    send(&mut app, 0, &["i=build;Disabled", "i=q:p=alive;"]);
    assert!(app.ui.notices.rows.get_untracked().is_empty());
    replies(&mut app, &[]);

    app.cmd("termEnableNotifications").unwrap();
    send(
        &mut app,
        0,
        &["i=build:d=0:a=report;Building", "i=build:p=buttons;Stop"],
    );
    let old = notice(&app, left, "build");
    assert_eq!(old.shown.buttons, ["Stop"]);
    send(&mut app, 1, &["i=build:a=report:c=1;Indexing"]);
    let peer = notice(&app, right, "build");
    assert_eq!(peer.shown.message, "Indexing");
    assert_ne!(old.token, peer.token);
    send(
        &mut app,
        0,
        &[
            "i=build:d=0:a=report;Finished",
            &format!("i=build:p=buttons:e=1;{BUTTONS}"),
        ],
    );
    let updated = notice(&app, left, "build");
    assert_eq!(updated.shown.key, old.shown.key);
    assert_ne!(updated.token, old.token);
    assert_eq!(updated.shown.message, "Finished");
    assert_eq!(updated.shown.buttons, ["Inspect", "Later"]);
    assert_eq!(app.ui.notices.rows.get_untracked().len(), 2);
    act(&mut app, &old, NoticeOp::Button(1));
    act(&mut app, &old, NoticeOp::Close);
    assert_eq!(app.bottom.side(), 1);
    assert_eq!(notice(&app, left, "build"), updated);
    replies(&mut app, &[]);

    act(&mut app, &updated, NoticeOp::Button(2));
    act(&mut app, &updated, NoticeOp::Button(2));
    assert_eq!(app.bottom.side(), 0);
    assert_eq!(app.ui.notices.rows.get_untracked(), [peer.clone()]);
    replies(&mut app, &[(left, "\x1b]99;i=build;2\x1b\\")]);
    act(&mut app, &peer, NoticeOp::Close);
    assert_eq!(app.bottom.side(), 1);
    assert!(app.ui.notices.rows.get_untracked().is_empty());
    replies(
        &mut app,
        &[
            (right, "\x1b]99;i=build;\x1b\\"),
            (right, "\x1b]99;i=build:p=close;\x1b\\"),
        ],
    );

    send(&mut app, 0, &["i=build:a=report:c=1;Left task"]);
    let left_task = notice(&app, left, "build");
    send(&mut app, 1, &["i=build:a=report;Right task"]);
    let retired = notice(&app, right, "build");
    app.cmd("restartTerm").unwrap();
    wait_prompt(&mut app, 1);
    let restart = app.bottom.session_id(1).unwrap();
    assert_ne!(restart, right);
    assert_eq!(app.ui.notices.rows.get_untracked(), [left_task.clone()]);
    send(&mut app, 1, &["i=build:a=report:c=1;Restarted"]);
    let live = notice(&app, restart, "build");
    act(&mut app, &retired, NoticeOp::Disable);
    act(&mut app, &retired, NoticeOp::Close);
    assert_eq!(notice(&app, restart, "build"), live);
    replies(&mut app, &[]);
    act(&mut app, &left_task, NoticeOp::Dismiss);
    assert_eq!(app.bottom.side(), 1);
    replies(&mut app, &[(left, "\x1b]99;i=build:p=close;\x1b\\")]);

    send(&mut app, 0, &["i=build:a=report:c=1;Other active task"]);
    act(&mut app, &live, NoticeOp::Disable);
    assert_eq!(
        devet_config::settings::load(dir.path()).unwrap()[SETTING],
        false
    );
    assert!(app.ui.notices.rows.get_untracked().is_empty());
    replies(&mut app, &[(restart, "\x1b]99;i=build:p=close;\x1b\\")]);
    app.reload_terminal_settings();
    send(&mut app, 0, &["i=build;Still disabled", "i=q:p=alive;"]);
    assert!(app.ui.notices.rows.get_untracked().is_empty());
    replies(&mut app, &[]);
    app.kill_term();
}

#[test]
#[ignore = "uses the mounted workbench, a real PTY and the auto-close timer"]
fn notification_card_uses_the_latest_deadline_and_protocol_close_does_not_activate() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1200, 740, 1.).unwrap();
    let mut app = create(&win, dir.path());
    app.reload_terminal_settings();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let host = win.app();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    app.cmd("showTerminal").unwrap();
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    wait_prompt(&mut app, 0);
    let id = app.bottom.session_id(0).unwrap();
    send(&mut app, 0, &["i=test:d=0:p=title;Test run"]);
    assert!(app.ui.notices.rows.get_untracked().is_empty());
    send(
        &mut app,
        0,
        &[
            "i=test:d=0:p=body;One test needs attention",
            &format!("i=test:p=buttons:u=2:c=1:a=report:e=1;{BUTTONS}"),
        ],
    );
    let shown = notice(&app, id, "test");
    assert!(!shown.source.is_empty());
    assert!(shown.shown.warning);
    assert_eq!(shown.shown.priority, Some(Priority::Urgent));
    assert_eq!(shown.shown.message, "Test run: One test needs attention");
    assert_eq!(shown.shown.buttons, ["Inspect", "Later"]);
    settle();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        fs::File::create_new(PathBuf::from(folder).join("notice-ui.rgba"))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }
    send(&mut app, 0, &["i=test:p=close;"]);
    assert!(app.ui.notices.rows.get_untracked().is_empty());
    act(&mut app, &shown, NoticeOp::Close);
    replies(&mut app, &[(id, "\x1b]99;i=test:p=close;\x1b\\")]);

    // The first and second revisions are delivered together. The first
    // timer must not close its replacement, even while the shell is idle.
    send(
        &mut app,
        0,
        &[
            "i=job:w=200:c=1;Working",
            "i=job:c=1;Complete",
            "i=temp:w=800:c=1:a=report;Temporary",
        ],
    );
    let job = notice(&app, id, "job");
    assert_eq!(job.shown.message, "Complete");
    assert_eq!(job.shown.auto_close_ms, None);
    let temporary = notice(&app, id, "temp");
    assert_eq!(temporary.shown.auto_close_ms, Some(800));
    let deadline = Instant::now() + Duration::from_secs(6);
    while app
        .ui
        .notices
        .rows
        .get_untracked()
        .iter()
        .any(|row| row.token == temporary.token)
    {
        app.poll();
        settle();
        assert!(
            Instant::now() < deadline,
            "auto-close did not wake the workbench"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    act(&mut app, &temporary, NoticeOp::Close);
    assert_eq!(app.ui.notices.rows.get_untracked(), [job]);
    replies(&mut app, &[(id, "\x1b]99;i=temp:p=close;\x1b\\")]);
    app.kill_term();
}
