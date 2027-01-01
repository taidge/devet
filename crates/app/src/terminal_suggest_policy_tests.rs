use super::*;
use serde_json::json;

#[test]
fn setting_defaults_and_unknown_values_never_enable_execution() {
    let defaults = Settings::default();
    assert_eq!(defaults.inline, Inline::Always);
    assert_eq!(defaults.run, RunOnEnter::Never);
    let settings = |inline: Value, run: Value| {
        Settings::load(
            json!({
                "terminal.integrated.suggest.inlineSuggestion": inline,
                "terminal.integrated.suggest.runOnEnter": run,
            })
            .as_object()
            .unwrap(),
        )
    };
    for invalid in [json!(true), json!("on"), json!("ALWAYS"), json!(["always"])] {
        assert_eq!(settings(invalid.clone(), invalid), defaults);
    }
    for (value, expected) in [
        ("off", Inline::Off),
        ("alwaysOnTopExceptExactMatch", Inline::ExceptExact),
        ("alwaysOnTop", Inline::Always),
    ] {
        assert_eq!(settings(json!(value), json!("never")).inline, expected);
    }
    for (value, expected) in [
        ("never", RunOnEnter::Never),
        ("always", RunOnEnter::Always),
        ("exactMatch", RunOnEnter::Exact),
        (
            "exactMatchIgnoreExtension",
            RunOnEnter::ExactIgnoreExtension,
        ),
    ] {
        assert_eq!(settings(json!("off"), json!(value)).run, expected);
    }
}

fn pair(typed: &str, label: &str, insert: &str, kind: Kind) -> (Prompt, Candidate) {
    let prefix = "echo ";
    let text = format!("{prefix}{typed}");
    let replace = prefix.len()..text.len();
    let prompt = Prompt {
        generation: 1,
        revision: 4,
        cursor: text.len(),
        text,
        prediction: None,
        row: 1,
        col: 10,
    };
    let item = Candidate {
        label: label.into(),
        kind,
        insert: insert.into(),
        detail: String::new(),
        replace,
    };
    (prompt, item)
}

#[test]
fn exact_modes_compare_the_inserted_shell_word_and_only_strip_a_file_extension() {
    for (typed, label, insert, kind, exact, stem) in [
        ("Résumé", "RÉSUMÉ", "RÉSUMÉ", Kind::Command, true, true),
        ("git", "git", "git", Kind::Inline, false, false),
        ("git", "git.exe", "git.exe", Kind::Command, false, false),
        ("logs", "logs.dir", "logs.dir/", Kind::Folder, false, false),
        ("", ".env", ".env", Kind::File, false, false),
        (
            "package",
            "package.tar.gz",
            "package.tar.gz",
            Kind::File,
            false,
            false,
        ),
        (
            "package.tar",
            "package.tar.gz",
            "package.tar.gz",
            Kind::File,
            false,
            true,
        ),
        ("src/例", "例.rs", "src/例.rs", Kind::File, false, true),
        ("例.rs", "例.rs", "src/例.rs", Kind::File, false, false),
        (
            "'My file'",
            "My file.txt",
            "'My file.txt'",
            Kind::File,
            false,
            true,
        ),
        (
            "'My file.txt'",
            "My file.txt",
            "'My file.txt'",
            Kind::File,
            true,
            true,
        ),
        ("run", "run.exe", r".\run.exe", Kind::File, false, false),
    ] {
        let (p, c) = pair(typed, label, insert, kind);
        assert!(!RunOnEnter::Never.matches(&p, &c));
        assert_eq!(RunOnEnter::Always.matches(&p, &c), kind != Kind::Inline);
        assert_eq!(
            RunOnEnter::Exact.matches(&p, &c),
            exact,
            "{typed:?} -> {insert:?}"
        );
        assert_eq!(
            RunOnEnter::ExactIgnoreExtension.matches(&p, &c),
            stem,
            "{typed:?} -> {insert:?}"
        );
    }
}

#[test]
fn exact_modes_stop_at_the_caret_and_check_utf8_ranges() {
    let (mut p, mut c) = pair("文档.txt", "文档.txt", "文档.txt", Kind::File);
    p.cursor -= 4;
    assert!(!RunOnEnter::Exact.matches(&p, &c));
    assert!(RunOnEnter::ExactIgnoreExtension.matches(&p, &c));
    c.replace.start += 1;
    assert!(!RunOnEnter::Always.matches(&p, &c));
    c.replace = 0..usize::MAX;
    assert!(!RunOnEnter::Always.matches(&p, &c));
}

/// Use the live ConsoleHost reader hook to paint a deterministic prediction.
/// This works on Windows PowerShell versions predating predictive PSReadLine.
#[cfg(windows)]
#[test]
#[ignore = "uses an isolated Windows ConsoleHost reader and a real ConPTY"]
fn inline_accept_reaches_the_shell_as_one_right_key_even_with_execution_enabled() {
    use super::super::history_tests;
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = history_tests::split(&win, dir.path());
    app.term_suggest_settings(json!({
        "terminal.integrated.suggest.runOnEnter": "always",
        "terminal.integrated.suggest.insertTrailingSpace": true,
        "terminal.integrated.suggest.providers": {"commands":false, "history":false, "files":false}
    }).as_object().unwrap());
    // Display the first two keys received by the reader. No received
    // text is evaluated, and the fixture disappears with this process.
    app.term_write(
        concat!(
            "$global:__GlittyShell.Reader={ $e=[char]27; ",
            "[Console]::Write(\"Get-Con${e}[90mtent${e}[0m${e}[4D\"); ",
            "1..2|%{[Console]::Write(('['+[Console]::ReadKey($true).Key.ToString()+']'))}; ",
            "$null=[Console]::ReadKey($true) }\r"
        )
        .as_bytes(),
    );
    history_tests::wait(&mut app, 1, "painted prediction", |frame| {
        frame.lines.iter().any(|line| {
            line.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
                .contains("Get-Content")
        })
    });
    let current = app.bottom.term().unwrap().completion_prompt().unwrap();
    assert_eq!(current.text, "Get-Con");
    assert_eq!(current.prediction.as_deref(), Some("tent"));
    app.trigger_term_suggest().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll();
        if let Some(view) = app.ui.term_suggest.get_untracked() {
            assert!(!view.run_on_enter);
            assert_eq!(view.rows[0].kind, Kind::Inline);
            break;
        }
        assert!(Instant::now() < deadline, "missing inline popup");
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(app.term_suggest_key(&Key::Named(K::Enter), false));
    assert!(app.ui.term_suggest.get_untracked().is_none());
    app.term_write(b"x");
    history_tests::wait(&mut app, 1, "one right arrow then the sentinel", |frame| {
        frame.lines.iter().any(|line| {
            line.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
                .contains("[RightArrow][X]")
        })
    });
    app.kill_term();
}

#[cfg(windows)]
#[test]
#[ignore = "pauses an isolated ConPTY reader during a multi-frame redraw"]
fn automatic_suggestions_wait_for_visible_input_after_a_cursor_only_repaint() {
    use super::super::history_tests;
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = history_tests::split(&win, dir.path());
    app.term_write(concat!(
        "$global:__GlittyShell.Reader={ ",
        "[Console]::Write(('Get-'+'Co')); $null=[Console]::ReadKey($true); ",
        "[Console]::CursorVisible=$false; $null=[Console]::ReadKey($true); ",
        "[Console]::Write('n'); [Console]::CursorVisible=$true; $null=[Console]::ReadKey($true) }\r"
    ).as_bytes());
    history_tests::wait(&mut app, 1, "initial input", |f| {
        f.cursor.is_some()
            && f.lines
                .iter()
                .any(|row| row.iter().any(|s| s.text.contains("Get-Co")))
    });
    app.term_suggest_settings(
        json!({
            "terminal.integrated.suggest.quickSuggestions": {"commands":"on"},
            "terminal.integrated.suggest.inlineSuggestion": "off",
        })
        .as_object()
        .unwrap(),
    );
    app.term_write(b"n");
    history_tests::wait(&mut app, 1, "cursor hidden", |f| f.cursor.is_none());
    app.sync_term_suggest();
    assert!(app.ui.term_suggest.get_untracked().is_none());
    assert!(app.bottom.suggest.awaiting.is_some());
    // Release the test reader without causing a second workbench edit.
    app.bottom.term().unwrap().write(b"x").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll();
        if let Some(view) = app.ui.term_suggest.get_untracked() {
            assert!(view.partial);
            assert_eq!(app.bottom.suggest.prompt.as_ref().unwrap().text, "Get-Con");
            assert!(
                app.bottom
                    .suggest
                    .items
                    .iter()
                    .any(|i| i.label == "Get-Content")
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "missing suggestions after redraw"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    app.kill_term();
}
