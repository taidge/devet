use super::*;
use crate::terminal::bell::Signal;
use history_tests::{input_prompt, split, wait_prompt};
use std::fs;

fn configure(
    app: &mut App,
    reader: &str,
    sound: &str,
    announcement: &str,
    volume: u8,
    visual: bool,
) {
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let settings = serde_json::json!({
        "editor.accessibilitySupport": reader,
        "accessibility.signals.terminalBell": {
            "sound": sound,
            "announcement": announcement,
        },
        "accessibility.signalOptions.volume": volume,
        "terminal.integrated.enableVisualBell": visual,
        "terminal.integrated.bellDuration": 30000,
    });
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
}

// A complete marker only appears in output, not in the echoed command. Wait
// for the child without polling the app so a configuration or generation
// change can race a real queued event without relying on timing.
fn produce(app: &App, side: usize, marker: &str, title: bool) {
    let command = if cfg!(windows) {
        let start = if title {
            "$([char]27)]2;Signal test"
        } else {
            ""
        };
        format!("[Console]::WriteLine(\"{start}$([char]7)Signal $('{marker}')\")\r")
    } else {
        let start = if title { "\\033]2;Signal test" } else { "" };
        format!("printf '{start}\\007Signal %s\\n' '{marker}'\r")
    };
    let output = format!("Signal {marker}");
    let term = app.bottom.at(side).unwrap();
    term.write(command.as_bytes()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let frame = term.frame();
        if frame
            .lines
            .iter()
            .flatten()
            .any(|s| s.text.contains(&output))
            && (!cfg!(windows) || input_prompt(&frame))
        {
            // The frame snapshot is replaced just before the worker posts
            // Changed. Synchronize on the display lock held through publish.
            let _ = term.mouse_state();
            break;
        }
        assert!(Instant::now() < deadline, "missing output {output:?}");
        thread::sleep(Duration::from_millis(15));
    }
}

fn check(app: &mut App, expected: &[(u64, Signal)]) {
    app.poll();
    // Coalesced paint events or repeated redraws must not replay a BEL.
    app.term_frame();
    app.poll();
    assert_eq!(
        std::mem::take(&mut app.bottom.signal_output.recorded),
        expected
    );
}

fn alerts(win: &WindowApp) -> Vec<glory::render::NodeId> {
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let tree = win.app().tree();
    let mut nodes = tree.roots().to_vec();
    let mut alerts = Vec::new();
    while let Some(id) = nodes.pop() {
        let node = tree.node(id).unwrap();
        let view = node.descriptor.view();
        if view.classes.iter().any(|c| c == "terminal-announcement") {
            assert_eq!(view.role, Some(glory::render::Role::Alert));
            assert_eq!(view.name.as_deref(), Some("Terminal Bell"));
            alerts.push(id);
        }
        nodes.extend_from_slice(&node.children);
    }
    alerts
}

#[test]
fn repeated_announcements_mount_distinct_alerts_without_changing_the_status_line() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1200, 800, 1.).unwrap();
    let app = create(&win, tmp.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let status = app.ui.status.get_untracked();
    assert!(alerts(&win).is_empty());
    let now = Instant::now();
    set(app.ui.terminal_announcements, vec![(1, now)]);
    let first = alerts(&win);
    assert_eq!(first.len(), 1);
    set(
        app.ui.terminal_announcements,
        vec![(1, now + Duration::from_millis(1)), (2, now)],
    );
    let next = alerts(&win);
    assert_eq!(next.len(), 2);
    assert!(!next.contains(&first[0]));
    set(app.ui.terminal_announcements, Vec::new());
    assert!(alerts(&win).is_empty());
    assert_eq!(app.ui.status.get_untracked(), status);
}

#[test]
#[ignore = "two real shells with a recording-only accessibility signal sink"]
fn split_bells_follow_their_session_and_live_preferences_independently_of_visual_bells() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, tmp.path());
    let [left, right] = app.bottom.pair().unwrap();
    let sound = Signal {
        volume: Some(35.),
        announcement: false,
    };
    let both = Signal {
        volume: Some(35.),
        announcement: true,
    };
    let speech = Signal {
        volume: None,
        announcement: true,
    };

    configure(&mut app, "off", "on", "off", 35, false);
    // The BEL that terminates an OSC title is not a separate alert. The
    // real shell also emits its own integration OSCs around this command.
    produce(&app, 0, "title", true);
    check(&mut app, &[]);
    produce(&app, 0, "left", false);
    check(&mut app, &[(left, sound)]);
    assert!(app.ui.terminal_announcements.get_untracked().is_empty());
    produce(&app, 0, "again", false);
    check(&mut app, &[(left, sound)]);
    // Two more commands without giving the workbench a chance to consume
    // the first signal share the parser's pending BEL.
    produce(&app, 1, "queued", false);
    produce(&app, 1, "merged", false);
    check(&mut app, &[(right, sound)]);
    assert_eq!(app.bottom.current().unwrap().id, right);
    assert!(app.ui.tools.bells.get_untracked().is_empty());

    configure(&mut app, "off", "auto", "auto", 35, true);
    produce(&app, 1, "visual", false);
    check(&mut app, &[]);
    assert_eq!(app.ui.tools.bells.get_untracked(), [right]);
    configure(&mut app, "on", "auto", "auto", 35, true);
    produce(&app, 0, "reader", false);
    check(&mut app, &[(left, both)]);
    assert_eq!(app.ui.tools.bells.get_untracked(), [left, right]);
    // Make the visual timeout win the race with a pending Changed, without
    // sleeping for thirty seconds or changing the signal preferences.
    produce(&app, 1, "expiry", false);
    let wake = app.bottom.bell.wake.get().unwrap();
    app.bottom.bell.settings.duration = Duration::ZERO;
    app.expire_terminal_bells(wake);
    assert_eq!(app.bottom.signal_output.recorded, [(right, both)]);
    check(&mut app, &[(right, both)]);
    configure(&mut app, "on", "on", "auto", 0, false);
    produce(&app, 1, "silent", false);
    check(&mut app, &[(right, speech)]);
    assert!(app.ui.tools.bells.get_untracked().is_empty());
    let live = app.ui.terminal_announcements.get_untracked();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].0, right);
    let deadline = app.bottom.bell.wake.get().unwrap();
    assert_eq!(deadline, live[0].1 + Duration::from_secs(2));
    // Dispatch real timer messages with no more terminal output.
    while app.bottom.bell.wake.get().is_some() {
        assert!(Instant::now() < deadline + Duration::from_secs(10));
        thread::sleep(Duration::from_millis(15));
        app.poll();
    }
    assert!(Instant::now() >= deadline);
    assert!(app.ui.terminal_announcements.get_untracked().is_empty());
    assert!(app.bottom.bell.wake.get().is_none());
    check(&mut app, &[]);
    produce(&app, 1, "renew", false);
    check(&mut app, &[(right, speech)]);
    assert_eq!(app.ui.terminal_announcements.get_untracked().len(), 1);

    // Changing from disabled to enabled must not revive a prior BEL, even
    // when its queued Changed notification is still waiting in the bus.
    configure(&mut app, "auto", "off", "off", 35, false);
    assert!(app.ui.terminal_announcements.get_untracked().is_empty());
    produce(&app, 1, "disabled", false);
    check(&mut app, &[]);
    produce(&app, 0, "before", false);
    configure(&mut app, "off", "on", "off", 35, false);
    check(&mut app, &[]);
    produce(&app, 0, "after", false);
    check(&mut app, &[(left, sound)]);

    // A restart keeps the peer and retires all callbacks to the old ID.
    produce(&app, 1, "retired", false);
    app.cmd("restartTerm").unwrap();
    let [peer, replacement] = app.bottom.pair().unwrap();
    assert_eq!(peer, left);
    assert_ne!(replacement, right);
    wait_prompt(&mut app, 1);
    app.term_event(right, Event::Changed);
    check(&mut app, &[]);
    produce(&app, 1, "replacement", false);
    check(&mut app, &[(replacement, sound)]);
    assert_eq!(app.bottom.current().unwrap().id, replacement);
    app.kill_term();
}
