use super::*;

fn prompt(s: &str) -> Prompt {
    Prompt {
        generation: 1,
        revision: 10,
        text: s.into(),
        prediction: None,
        cursor: s.len(),
        row: 0,
        col: 0,
    }
}

fn predicted(text: &str, suffix: &str) -> Job {
    let mut request = job(text, None);
    request.prompt.prediction = Some(suffix.into());
    request.settings.inline = Inline::Always;
    request.settings.commands = false;
    request.settings.files = false;
    request.settings.history = false;
    request
}

#[test]
fn inline_prediction_can_stand_alone_and_honors_shell_and_cancellation() {
    let mut programs = Programs::default();
    for shell in ["pwsh", "bash", "zsh", "fish", "gitbash", "git-bash"] {
        let mut request = predicted("echo 中", "文 选项");
        request.shell = shell.into();
        let expected = request.prompt.inline_item().unwrap();
        assert_eq!(request.collect(&mut programs, || true), [expected]);
    }
    assert!(programs.refreshed.is_none());
    for shell in ["cmd", "sh", "not-bash"] {
        let mut request = predicted("echo 中", "文");
        request.shell = shell.into();
        assert!(request.collect(&mut programs, || true).is_empty());
    }
    let mut off = predicted("echo 中", "文");
    off.settings.inline = Inline::Off;
    assert!(off.collect(&mut programs, || true).is_empty());
    assert!(
        predicted("echo 中", "文")
            .collect(&mut programs, || false)
            .is_empty()
    );
}

#[test]
fn prediction_keeps_shell_edit_while_combining_command_and_history_metadata() {
    let mut request = predicted("Get-Con", "tent");
    request.settings.commands = true;
    request.settings.history = true;
    request.history = vec!["Get-Content".into(), "Get-Content foo".into()];
    let mut programs = Programs {
        refreshed: Some(Instant::now()),
        names: vec![],
    };
    let list = request.collect(&mut programs, || true);
    assert_eq!(list[0].kind, Kind::Inline);
    assert_eq!(list[0].label, "Get-Content");
    assert!(list[0].detail.contains("built-in") && list[0].detail.contains("Recent command"));
    assert_eq!(list.iter().filter(|i| i.insert == "Get-Content").count(), 1);
    assert!(
        list.iter()
            .any(|i| i.label == "Get-Content foo" && i.kind == Kind::History)
    );
}

#[test]
fn quoted_path_and_history_replace_different_ranges_but_complete_the_same_input() {
    let tmp = tempfile::tempdir().unwrap();
    let sub = tmp.path().join("my files");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("测试.txt"), b"").unwrap();
    let mut request = predicted("cat 'my files/测", "试.txt'");
    request.directory = Some(tmp.path().to_owned());
    request.settings.files = true;
    request.settings.history = true;
    request.history = vec!["cat 'my files/测试.txt'".into()];
    let expected = request.prompt.inline_item().unwrap();
    let list = request.collect(&mut Programs::default(), || true);
    assert_eq!(list.len(), 1);
    let item = &list[0];
    assert_eq!(item.kind, Kind::Inline);
    assert_eq!(item.label, expected.label);
    assert_eq!(item.insert, expected.insert);
    assert_eq!(item.replace, expected.replace);
    assert!(item.detail.contains("my files") && item.detail.contains("Recent command"));
}

#[test]
fn exact_commands_lead_only_in_except_exact_mode_and_predictions_obey_the_limit() {
    let mut programs = Programs {
        refreshed: Some(Instant::now()),
        names: (0..MAX_ITEMS + 50)
            .map(|n| (format!("echo{n}"), "bin".into()))
            .collect(),
    };
    for (mode, position) in [(Inline::Always, 0), (Inline::ExceptExact, 1)] {
        let mut request = predicted("echo", " world");
        request.settings.commands = true;
        request.settings.inline = mode;
        let list = request.collect(&mut programs, || true);
        assert_eq!(list.len(), MAX_ITEMS);
        assert_eq!(list[position].kind, Kind::Inline);
        assert_eq!(list[position].insert, "echo world");
        assert_eq!(list[1 - position].label, "echo");
    }
    let mut request = predicted("ec", "ho test");
    request.settings.commands = true;
    request.settings.inline = Inline::ExceptExact;
    let list = request.collect(&mut programs, || true);
    assert_eq!(list[0].kind, Kind::Inline);
}

fn job(s: &str, dir: Option<PathBuf>) -> Job {
    let prompt = prompt(s);
    Job {
        serial: 1,
        shell: "pwsh".into(),
        directory: dir,
        word: word(&prompt, "pwsh"),
        prompt,
        history: vec![],
        explicit: true,
        settings: Settings::default(),
    }
}

#[test]
fn quoted_word_in_the_middle_includes_the_suffix_but_not_the_next_argument() {
    let mut p = prompt("cat 'two words/中文 file.txt' -Raw");
    p.cursor = p.text.find(" file").unwrap();
    let w = word(&p, "pwsh");
    assert_eq!(w.prefix, "two words/中文");
    assert_eq!(&p.text[w.range], "'two words/中文 file.txt'");
    assert!(!w.command);
    assert_eq!(word(&prompt("cat a\\ b/file"), "bash").prefix, "a b/file");
    assert_eq!(
        word(&prompt("cat 'a''s folder/x"), "pwsh").prefix,
        "a's folder/x"
    );
    assert!(word(&prompt("cat foo |   Get-Co"), "pwsh").command);
    assert!(!word(&prompt("echo 'A | B'  "), "pwsh").command);
    assert_eq!(literal("a'b;$", "pwsh", false), "'a''b;$'");
    assert_eq!(literal("a'b;$", "bash", false), "'a'\\''b;$'");
    assert_eq!(literal("a\\b'c", "fish", false), "'a\\\\b\\'c'");
}

#[test]
fn files_are_relative_to_the_shell_and_preserve_the_typed_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("a b");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("it's #1.txt"), "").unwrap();
    fs::write(dir.join(".hidden"), "").unwrap();
    fs::create_dir(dir.join("inner")).unwrap();
    let list =
        job("cat 'a b/i", Some(tmp.path().into())).collect(&mut Programs::default(), || true);
    assert_eq!(list.len(), 2);
    let file = list.iter().find(|c| c.kind == Kind::File).unwrap();
    assert_eq!(file.insert, "'a b/it''s #1.txt'");
    assert_eq!(file.replace, 4..10);
    let folder = list.iter().find(|c| c.kind == Kind::Folder).unwrap();
    assert_eq!(folder.insert, "'a b/inner/'");
    assert!(
        job("cat anything", None)
            .collect(&mut Programs::default(), || true)
            .is_empty()
    );
    assert!(!local(Path::new(r"\\server\share")));
    assert!(!local(Path::new("//server/share")));
    assert!(!local(Path::new("relative")));
}

#[test]
fn providers_merge_history_and_commands_without_running_path_programs() {
    let mut programs = Programs {
        refreshed: Some(Instant::now()),
        names: vec![
            ("Get-Content".into(), "duplicate".into()),
            ("Get-Contact.exe".into(), "test".into()),
        ],
    };
    let mut request = job("Get-Con", None);
    request.history = vec![
        "Get-Content".into(),
        "Get-Content file".into(),
        "foo".into(),
    ];
    let list = request.collect(&mut programs, || true);
    assert_eq!(list.iter().filter(|i| i.insert == "Get-Content").count(), 1);
    assert!(
        list.iter()
            .any(|i| i.label == "Get-Contact.exe" && i.detail == "PATH · test")
    );
    assert!(
        list.iter().any(|i| i.label == "Get-Content file"
            && i.kind == Kind::History
            && i.replace == (0..7))
    );
    assert!(!list.iter().any(|i| i.label == "foo"));
    let mut request = job("Get-Con", None);
    request.settings.commands = false;
    assert!(request.collect(&mut programs, || true).is_empty());
    assert!(
        job("Get-Con", None)
            .collect(&mut programs, || false)
            .is_empty()
    );
}

#[test]
fn settings_only_enable_requested_sources_and_leave_automatic_triggering_off_by_default() {
    let default = Settings::default();
    assert!(
        default.enabled
            && default.select == Select::Partial
            && !default.quick_command
            && !default.quick_argument
            && !default.triggers
            && !default.trailing
    );
    let values = serde_json::json!({
        "terminal.integrated.suggest.providers":{"commands":false,"history":false},
        "terminal.integrated.suggest.quickSuggestions":{"arguments":"on","commands":"off"},
        "terminal.integrated.suggest.selectionMode":"never",
        "terminal.integrated.suggest.suggestOnTriggerCharacters":true,
        "terminal.integrated.suggest.insertTrailingSpace":true
    });
    let settings = Settings::load(values.as_object().unwrap());
    assert!(!settings.commands && settings.files && !settings.history);
    assert!(
        !settings.quick_command
            && settings.quick_argument
            && settings.triggers
            && settings.trailing
    );
    assert_eq!(settings.select, Select::Never);
}
