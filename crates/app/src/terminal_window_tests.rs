//! Cross-window ownership must move the running shell, including events
//! already queued when the user clicks the window toolbar.
use super::*;
use editor_tests::{check_draft, draft, settle};
use history_tests::wait_prompt;
use std::fs;

#[test]
fn new_window_requests_are_deferred_and_stale_transfers_are_harmless() {
    let dir = tempfile::tempdir().unwrap();
    let main_win = WindowApp::new();
    let aux_win = WindowApp::new();
    let mut main = create(&main_win, dir.path());
    let mut aux = create(&aux_win, dir.path());
    aux.auxiliary = true;
    let text = draft(&mut main);
    assert!(main.cmd("termToWindow").is_err());
    for command in ["termNewWindow", "workbench.action.terminal.newInNewWindow"] {
        main.cmd(command).unwrap();
        assert!(main.cmd("termNewWindow").is_err());
        assert_eq!(main.window_action.take(), Some(WindowAction::New));
        assert!(main.bottom.tabs.is_empty());
    }
    assert!(main.transfer_terminal(&mut aux, 77, true).is_err());
    assert!(aux.transfer_terminal(&mut main, 77, false).is_err());
    assert_eq!(main.window_terminal_id(), None);
    assert_eq!(aux.window_terminal_id(), None);
    check_draft(&main, text);
}

fn transcript(app: &App, side: usize) -> String {
    // A source snapshot does not acknowledge pending Changed messages.
    let mut buf = app.bottom.at(side).unwrap().source().capture();
    let cols = buf.frame(buf.base()).cols;
    buf.text((buf.base(), 0), (buf.bottom(), cols))
}

fn wait_for(app: &mut App, reason: &str, ready: impl Fn(&App) -> bool) {
    let limit = Instant::now() + Duration::from_secs(25);
    loop {
        app.poll();
        if ready(app) {
            return;
        }
        assert!(
            Instant::now() < limit,
            "{reason}: {}",
            app.ui.status.get_untracked()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn painted(app: &App, side: usize, expected: &str) -> bool {
    app.ui.tools.panes[side].painted_spans().iter().any(|line| {
        line.iter()
            .map(|s| s.text.as_str())
            .collect::<String>()
            .trim()
            == expected
    })
}

fn probe(app: &mut App, phase: &str, init: bool) {
    let cmd = if cfg!(windows) {
        let prefix = if init {
            "$global:DevetTag='EMBER'; Set-Location client; "
        } else {
            ""
        };
        format!("{prefix}Write-Output ('{phase}:' + $PID + ':' + $DevetTag)\r")
    } else {
        let prefix = if init {
            "devet_tag=EMBER; cd client; "
        } else {
            ""
        };
        format!("{prefix}printf '{phase}:%s:%s\\n' \"$$\" \"$devet_tag\"\r")
    };
    app.term_write(cmd.as_bytes());
}

fn shell_pid(app: &App, side: usize) -> Option<u32> {
    transcript(app, side).lines().find_map(|s| {
        s.trim()
            .strip_prefix("initial:")?
            .strip_suffix(":EMBER")?
            .parse()
            .ok()
    })
}

fn check_grid(app: &App, side: usize) {
    let bounds = app.bottom.bounds[side];
    let (rows, cols) = app.bottom.metrics.grid(bounds);
    let state = app.bottom.at(side).unwrap().mouse_state();
    assert!(bounds.width > 100. && bounds.height > 60.);
    assert_eq!(
        (state.rows, state.cols),
        (usize::from(rows), usize::from(cols))
    );
}

#[test]
#[ignore = "moves a real PTY between two mounted native window trees and back"]
fn round_trip_keeps_the_shell_pid_variables_history_and_event_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("client")).unwrap();
    let main_win = WindowApp::new();
    main_win.renderer().set_viewport(1440, 900, 1.).unwrap();
    let mut main = create(&main_win, &root);
    let text = draft(&mut main);
    main_win
        .mount(ui::workbench(main.ui, main.bus.clone()))
        .unwrap();
    main.cmd("splitTerm").unwrap();
    settle(&main_win, &mut main);
    let [left, original] = main.bottom.pair().unwrap();
    for side in 0..2 {
        wait_prompt(&mut main, side);
    }
    let aux_win = WindowApp::new();
    aux_win.renderer().set_viewport(940, 620, 1.).unwrap();
    let mut aux = create(&aux_win, &root);
    aux.auxiliary = true;
    aux.main_bus = Some(main.bus.clone());
    aux.open_terminal_settings();
    aux_win
        .mount(ui::terminal_window(aux.ui, aux.bus.clone()))
        .unwrap();
    assert_eq!(main.window_terminal_id(), Some(original));
    main.cmd("workbench.action.terminal.moveIntoNewWindow")
        .unwrap();
    assert_eq!(
        main.window_action.take(),
        Some(WindowAction::Move(original))
    );
    assert!(main.transfer_terminal(&mut aux, u64::MAX, true).is_err());
    assert!(main.transfer_terminal(&mut aux, original, false).is_err());
    assert_eq!(main.bottom.pair(), Some([left, original]));
    assert!(aux.bottom.tabs.is_empty());

    main.bottom.tabs[main.bottom.active].style.name = Some("Build · 项目".into());
    probe(&mut main, "initial", true);
    wait_for(&mut main, "initial interactive shell identity", |app| {
        shell_pid(app, 1).is_some()
    });
    let pid = shell_pid(&main, 1).unwrap();
    assert_ne!(pid, 0);
    wait_prompt(&mut main, 1);
    main.cmd("termPanelAction:termToWindow").unwrap();
    assert_eq!(
        main.window_action.take(),
        Some(WindowAction::Move(original))
    );
    probe(&mut main, "pending", false);
    let pending = format!("pending:{pid}:EMBER");
    let limit = Instant::now() + Duration::from_secs(20);
    while !transcript(&main, 1)
        .lines()
        .any(|line| line.trim() == pending)
    {
        assert!(
            Instant::now() < limit,
            "shell did not emit the queued output"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    // Do not poll the old owner before transferring the terminal.
    let moved = main.transfer_terminal(&mut aux, original, true).unwrap();
    assert!(moved > original);
    assert!(main.transfer_terminal(&mut aux, original, true).is_err());
    assert_eq!(main.bottom.session_id(0), Some(left));
    assert_eq!(main.bottom.session_id(1), None);
    assert!(main.bottom.splits.is_empty());
    assert_eq!(main.bottom.tabs.len(), 1);
    assert_eq!(aux.window_terminal_id(), Some(moved));
    assert_eq!(aux.terminal_editor_id(), Some(moved));
    assert_eq!(aux.bottom.side(), EDITOR_SIDE);
    assert_eq!(
        aux.bottom.current().unwrap().display_title(),
        "Build · 项目"
    );
    settle(&aux_win, &mut aux);
    settle(&main_win, &mut main);
    check_grid(&aux, EDITOR_SIDE);
    check_grid(&main, 0);
    wait_for(&mut aux, "pending output in the new editor", |app| {
        painted(app, EDITOR_SIDE, &pending)
    });
    main.term_event(original, Event::Exit("old window".into()));
    assert!(!main.term_exited() && !aux.term_exited());
    assert_eq!(shell_pid(&aux, EDITOR_SIDE), Some(pid));
    assert!(!transcript(&main, 0).contains(&pending));

    // Neither app is driven by the other's poll loop. Both shells still
    // deliver fresh output to their own widgets after the move.
    fs::write(root.join("client/marker.txt"), "CLIENT_DIRECTORY_OK\n").unwrap();
    aux.term_write(if cfg!(windows) {
        b"Get-Content marker.txt\r"
    } else {
        b"cat marker.txt\r"
    });
    wait_for(&mut aux, "working directory after transfer", |app| {
        painted(app, EDITOR_SIDE, "CLIENT_DIRECTORY_OK")
    });
    probe(&mut aux, "window", false);
    let in_window = format!("window:{pid}:EMBER");
    wait_for(&mut aux, "auxiliary shell identity", |app| {
        painted(app, EDITOR_SIDE, &in_window)
    });
    if let Some(folder) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        use std::io::Write;
        settle(&aux_win, &mut aux);
        aux_win
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        let mut raster = glory::apace::Raster::new();
        raster.draw(aux_win.renderer()).unwrap();
        assert_eq!(raster.pixels().len(), 940 * 620 * 4);
        fs::File::create_new(PathBuf::from(folder).join("detached.rgba"))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }
    fs::write(root.join("marker.txt"), "ORIGINAL_PANEL_OK\n").unwrap();
    main.term_write(if cfg!(windows) {
        b"Get-Content marker.txt\r"
    } else {
        b"cat marker.txt\r"
    });
    wait_for(&mut main, "independent original pane", |app| {
        painted(app, 0, "ORIGINAL_PANEL_OK")
    });
    assert!(!transcript(&aux, EDITOR_SIDE).contains("ORIGINAL_PANEL_OK"));
    assert!(!transcript(&main, 0).contains(&in_window));
    aux.cmd("termEditorAction:termToPanel").unwrap();
    assert_eq!(aux.window_action.take(), Some(WindowAction::Return(moved)));
    assert!(aux.transfer_terminal(&mut main, moved, true).is_err());
    assert_eq!(aux.window_terminal_id(), Some(moved));
    assert_eq!(main.window_terminal_id(), Some(left));
    let returned = aux.transfer_terminal(&mut main, moved, false).unwrap();
    assert!(returned > moved);
    assert!(aux.bottom.tabs.is_empty());
    assert_eq!(aux.window_terminal_id(), None);
    assert_eq!(main.window_terminal_id(), Some(returned));
    assert_eq!(main.bottom.tabs.len(), 2);
    assert_eq!(main.bottom.session_id(0), Some(returned));
    assert_eq!(
        main.bottom.current().unwrap().display_title(),
        "Build · 项目"
    );
    settle(&main_win, &mut main);
    check_grid(&main, 0);
    aux.term_event(moved, Event::Exit("retired auxiliary".into()));
    main.term_event(original, Event::Exit("retired panel".into()));
    assert!(!main.term_exited());
    assert!(transcript(&main, 0).contains(&in_window));
    probe(&mut main, "returned", false);
    let message = format!("returned:{pid}:EMBER");
    wait_for(&mut main, "returned shell identity", |app| {
        painted(app, 0, &message)
    });

    // Empty writes only query liveness. Wait for the worker to exit while
    // keeping its Exit notification pending on the old window's route.
    main.term_write(b"exit 7\r");
    let limit = Instant::now() + Duration::from_secs(20);
    while main.bottom.term().unwrap().write(&[]).is_ok() {
        assert!(Instant::now() < limit, "shell failed to exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    let retired = main.transfer_terminal(&mut aux, returned, true).unwrap();
    wait_for(&mut aux, "transferred exit", |app| app.term_exited());
    assert!(
        aux.bottom
            .current()
            .unwrap()
            .exit
            .as_deref()
            .unwrap()
            .contains("code 7")
    );
    assert_eq!(aux.window_terminal_id(), Some(retired));
    assert!(transcript(&aux, EDITOR_SIDE).contains(&message));
    main.poll();
    assert_eq!(main.window_terminal_id(), Some(left));
    assert!(!main.term_exited());
    check_draft(&main, text);
    aux.kill_term();
    main.kill_term();
}
