//! Use the integrated test shell and the actual PSReadLine input buffer.
//! Only the policy test submits commands, all of them harmless echo markers.
#![cfg(windows)]

use super::*;
use crate::terminal::completion::Kind as CandidateKind;
use std::fs;
use wingy::keyboard::{Key, NamedKey as K};

const TRIGGER: &str = "termTriggerSuggest";
const FILE: &str = "alpha beta.txt";

fn configure(app: &mut App, enabled: bool) {
    let directory = app.root.join(".vscode");
    fs::create_dir_all(&directory).unwrap();
    let settings = serde_json::json!({
        "terminal.integrated.suggest.enabled": enabled,
        "terminal.integrated.suggest.runOnEnter": "always",
        "terminal.integrated.suggest.selectionMode": "always",
        "terminal.integrated.suggest.quickSuggestions": {"commands": "on"}
    });
    fs::write(directory.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
}

fn prompt(app: &mut App, side: usize, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut stable = None;
    loop {
        app.poll();
        let term = app.bottom.at(side).unwrap();
        let current = term.completion_prompt();
        let revision = current
            .as_ref()
            .and_then(|p| (p.text == expected && p.cursor == expected.len()).then_some(p.revision));
        if revision.is_some() && revision == stable && revision == Some(term.frame().revision) {
            app.term_frame();
            return;
        }
        stable = revision;
        assert!(
            Instant::now() < deadline,
            "pane {side}: expected {expected:?} at end of input, got {current:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn candidate(app: &mut App, input: &str, label: &str, kind: CandidateKind) -> (u64, usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.poll();
        let state = &app.bottom.suggest;
        if let Some(shown) = app.ui.term_suggest.get_untracked()
            && shown.serial == state.serial
            && state.prompt.as_ref().is_some_and(|p| p.text == input)
            && let Some(index) = state
                .items
                .iter()
                .position(|i| i.label == label && i.kind == kind)
        {
            assert_eq!(shown.total, state.items.len());
            return (state.serial, index);
        }
        assert!(
            Instant::now() < deadline,
            "missing {label:?} for {input:?}, prompt {:?}, candidates {:?}",
            state.prompt,
            state
                .items
                .iter()
                .take(12)
                .map(|i| &i.label)
                .collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn key(app: &mut App, named: K) {
    assert!(app.term_suggest_key(&Key::Named(named), false));
}

fn command_and_file(app: &mut App) {
    app.term_write(b"Get-Con");
    prompt(app, 1, "Get-Con");
    assert!(app.ui.term_suggest.get_untracked().is_none());
    app.cmd(TRIGGER).unwrap();
    let (old, index) = candidate(app, "Get-Con", "Get-Content", CandidateKind::Command);
    key(app, K::Escape);
    assert!(app.ui.term_suggest.get_untracked().is_none());
    prompt(app, 1, "Get-Con");

    app.cmd(TRIGGER).unwrap();
    let (serial, target) = candidate(app, "Get-Con", "Get-Content", CandidateKind::Command);
    assert_ne!(serial, old);
    app.act(Action::TermSuggest(old, index)).unwrap();
    assert_eq!(app.ui.term_suggest.get_untracked().unwrap().serial, serial);
    assert_eq!(app.bottom.suggest.selected, Some(0));
    for _ in 0..target {
        key(app, K::ArrowDown);
    }
    assert_eq!(app.bottom.suggest.selected, Some(target));
    key(app, K::Enter);
    assert!(app.ui.term_suggest.get_untracked().is_none());
    prompt(app, 1, "Get-Content");

    app.term_write(b" al");
    prompt(app, 1, "Get-Content al");
    app.cmd(TRIGGER).unwrap();
    let (old, index) = candidate(app, "Get-Content al", FILE, CandidateKind::File);
    key(app, K::ArrowDown);
    assert_eq!(app.bottom.suggest.selected, Some(1));
    key(app, K::ArrowUp);
    assert_eq!(app.bottom.suggest.selected, Some(0));

    // Change the PTY directly so the stale action cannot rely on an input
    // notification invalidating its serial before the prompt check.
    app.bottom.at(1).unwrap().write(b"p").unwrap();
    prompt(app, 1, "Get-Content alp");
    app.act(Action::TermSuggest(old, index)).unwrap();
    app.term_write(b"h");
    prompt(app, 1, "Get-Content alph");
    app.cmd(TRIGGER).unwrap();
    let (old, index) = candidate(app, "Get-Content alph", FILE, CandidateKind::File);
    app.cmd("leftTerm").unwrap();
    assert!(app.ui.term_suggest.get_untracked().is_none());
    app.act(Action::TermSuggest(old, index)).unwrap();
    assert_eq!(app.bottom.side(), 0);
    app.term_write(b"Get-C");
    prompt(app, 0, "Get-C");

    app.cmd("rightTerm").unwrap();
    app.term_write(b"a");
    prompt(app, 1, "Get-Content alpha");
    app.cmd(TRIGGER).unwrap();
    let (serial, index) = candidate(app, "Get-Content alpha", FILE, CandidateKind::File);
    let file = &app.bottom.suggest.items[index];
    assert_eq!(
        file.replace,
        "Get-Content ".len().."Get-Content alpha".len()
    );
    assert_eq!(file.insert, "'alpha beta.txt'");
    app.act(Action::TermSuggest(serial, index)).unwrap();
    prompt(app, 1, "Get-Content 'alpha beta.txt'");
    assert!(app.ui.term_suggest.get_untracked().is_none());
}

fn automatic_and_disabled(app: &mut App) {
    app.cmd("leftTerm").unwrap();
    configure(app, true);
    app.term_write(b"o");
    prompt(app, 0, "Get-Co");
    let (old, index) = candidate(app, "Get-Co", "Get-Content", CandidateKind::Command);
    // Project-controlled preselection alone cannot advertise or execute a
    // command. Navigating to a candidate arms Enter for this batch only.
    assert!(!app.ui.term_suggest.get_untracked().unwrap().run_on_enter);
    key(app, K::ArrowDown);
    assert!(app.ui.term_suggest.get_untracked().unwrap().run_on_enter);
    app.term_write(b"n");
    prompt(app, 0, "Get-Con");
    let (serial, target) = candidate(app, "Get-Con", "Get-Content", CandidateKind::Command);
    assert_ne!(old, serial);
    app.act(Action::TermSuggest(old, index)).unwrap();
    assert_eq!(app.ui.term_suggest.get_untracked().unwrap().serial, serial);
    assert!(!app.ui.term_suggest.get_untracked().unwrap().run_on_enter);

    configure(app, false);
    assert!(app.ui.term_suggest.get_untracked().is_none());
    assert!(app.cmd(TRIGGER).is_err());
    app.act(Action::TermSuggest(serial, target)).unwrap();
    app.term_write(b"t");
    prompt(app, 0, "Get-Cont");
    assert!(app.ui.term_suggest.get_untracked().is_none());
    prompt(app, 1, "Get-Content 'alpha beta.txt'");
}

#[test]
#[ignore = "starts two integrated Windows PowerShell sessions in temporary ConPTYs"]
fn command_and_quoted_file_completions_are_bound_to_the_live_input_and_pane() {
    let dir = tempfile::tempdir().unwrap();
    for file in [FILE, "alpha gamma.txt"] {
        fs::write(dir.path().join(file), "should never be printed\n").unwrap();
    }
    let win = WindowApp::new();
    let mut app = history_tests::split(&win, dir.path());
    let initial = [0, 1].map(|side| {
        app.bottom
            .at(side)
            .unwrap()
            .frame()
            .marks
            .last()
            .unwrap()
            .row
    });
    command_and_file(&mut app);
    automatic_and_disabled(&mut app);
    for (side, row) in initial.into_iter().enumerate() {
        let frame = app.bottom.at(side).unwrap().frame();
        let mark = frame.marks.last().unwrap();
        assert_eq!(mark.row, row);
        assert!(mark.executed.is_none() && mark.end.is_none());
    }
    app.kill_term();
}

fn policy(app: &mut App, mode: Option<&str>) {
    // Keep the fixture deterministic across different versions of PSReadLine.
    // The completion being accepted is always a local, temporary file.
    let mut settings = serde_json::json!({
        "terminal.integrated.suggest.providers": {"history": false, "commands": false},
        "terminal.integrated.suggest.inlineSuggestion": "off"
    });
    if let Some(mode) = mode {
        settings["terminal.integrated.suggest.runOnEnter"] = mode.into();
    }
    let folder = app.root.join(".vscode");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
}

fn settle(win: &WindowApp, app: &mut App) {
    for _ in 0..3 {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        app.poll();
    }
}

fn activate_file(win: &WindowApp, app: &mut App, file: &str) {
    let button = {
        let tree = win.app().tree();
        let mut pending = tree.roots().to_vec();
        loop {
            let id = pending
                .pop()
                .unwrap_or_else(|| panic!("missing mounted file candidate {file}"));
            let node = tree.node(id).unwrap();
            let view = node.descriptor.view();
            if view.classes.iter().any(|c| c == "ts-row")
                && view.name.as_deref().is_some_and(|name| name.contains(file))
            {
                break id;
            }
            pending.extend_from_slice(&node.children);
        }
    };
    win.app()
        .dispatch(button, glory::render::Event::Activate)
        .unwrap();
    app.poll();
}

#[derive(Clone, Copy, Debug)]
enum Accept {
    Enter,
    Tab,
    Click,
}

#[test]
#[ignore = "mounts the workbench and exercises runOnEnter on a real Windows ConPTY"]
fn only_an_explicit_nonrepeating_enter_may_submit_a_runnable_completion() {
    use Accept::*;
    // The last column says whether the selected row should advertise Enter
    // as Run. Tab and button activation must not consume that permission.
    let cases = [
        (None, "defa", "default.txt", Enter, false),
        (Some("never"), "neve", "never.txt", Enter, false),
        (Some("always"), "alw", "always.txt", Enter, true),
        (Some("always"), "tab", "tabbed.txt", Tab, true),
        (Some("always"), "clic", "clicked.txt", Click, true),
        (Some("exactMatch"), "exact.txt", "exact.txt", Enter, true),
        (Some("exactMatch"), "missing", "missing.txt", Enter, false),
        (
            Some("exactMatchIgnoreExtension"),
            "stem",
            "stem.txt",
            Enter,
            true,
        ),
        (
            Some("exactMatchIgnoreExtension"),
            "pref",
            "prefix.txt",
            Enter,
            false,
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (_, _, file, _, _) in cases {
        fs::write(dir.path().join(file), b"").unwrap();
    }
    let win = WindowApp::new();
    win.renderer().set_viewport(1380, 980, 1.).unwrap();
    let mut app = create(&win, dir.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    app.cmd("newTerm").unwrap();
    settle(&win, &mut app);
    history_tests::wait_prompt(&mut app, 0);
    settle(&win, &mut app);

    for (mode, prefix, file, accept, runnable) in cases {
        policy(&mut app, mode);
        let input = format!("echo {prefix}");
        let full = format!("echo {file}");
        app.term_write(input.as_bytes());
        prompt(&mut app, 0, &input);
        let row = app.bottom.term().unwrap().frame().marks.last().unwrap().row;
        app.cmd(TRIGGER).unwrap();
        let (_, index) = candidate(&mut app, &input, file, CandidateKind::File);
        settle(&win, &mut app);
        let shown = app.ui.term_suggest.get_untracked().unwrap();
        assert_eq!(shown.selected, Some(index));
        assert_eq!(shown.run_on_enter, runnable, "{mode:?}, {input}");
        assert_eq!(app.bottom.suggest.items[index].insert, file);

        // Repeats are consumed without dismissing or applying the row.
        for named in [K::Enter, K::Tab] {
            assert!(app.term_suggest_key(&Key::Named(named), true));
            assert_eq!(
                app.ui.term_suggest.get_untracked().unwrap().serial,
                shown.serial
            );
        }
        match accept {
            Enter => key(&mut app, K::Enter),
            Tab => key(&mut app, K::Tab),
            Click => activate_file(&win, &mut app, file),
        }
        assert!(app.ui.term_suggest.get_untracked().is_none());
        if !runnable || !matches!(accept, Enter) {
            prompt(&mut app, 0, &full);
            let live = app.bottom.term().unwrap().frame();
            let mark = live.marks.last().unwrap();
            assert_eq!(mark.row, row, "{mode:?}, {accept:?}");
            assert!(mark.executed.is_none() && mark.end.is_none());
            // Submit the echo ourselves only after checking it was left editable.
            app.term_write(b"\r");
        }
        history_tests::wait(&mut app, 0, file, |f| {
            f.marks.iter().any(|m| m.row == row && m.exit.is_some())
                && f.marks
                    .last()
                    .is_some_and(|m| m.row > row && m.command.is_some() && m.end.is_none())
        });
        let mut buffer = app.bottom.term().unwrap().source().capture();
        let entries = buffer.recent_commands();
        let latest = &entries[0];
        assert_eq!(latest.row, row);
        assert_eq!(latest.command, full);
        assert_eq!(latest.exit, Some(0));
        assert_eq!(buffer.command_output(latest).trim(), file);
    }

    // Replacing a PTY in the same visible slot invalidates its old button.
    app.term_write(b"echo clic");
    prompt(&mut app, 0, "echo clic");
    app.cmd(TRIGGER).unwrap();
    let (serial, index) = candidate(&mut app, "echo clic", "clicked.txt", CandidateKind::File);
    let old = app.bottom.session_id(0).unwrap();
    app.cmd("restartTerm").unwrap();
    assert_ne!(app.bottom.session_id(0), Some(old));
    history_tests::wait_prompt(&mut app, 0);
    assert!(app.ui.term_suggest.get_untracked().is_none());
    app.act(Action::TermSuggest(serial, index)).unwrap();
    app.term_write(b"echo untouched");
    prompt(&mut app, 0, "echo untouched");
    assert!(
        app.bottom
            .term()
            .unwrap()
            .source()
            .capture()
            .recent_commands()
            .is_empty()
    );
    app.kill_term();
}
