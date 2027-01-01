//! Only the explicitly supplied, disposable PSReadLine files may be read.
#![cfg(windows)]

use super::*;
use history_tests::{run, wait_prompt};
use std::fs;

const LIST: &str = "termRecentCommand";
const FIRST: &str = "Get-Content first.txt";
const SECOND: &str = "Get-Content second.txt";
const FILE_ONLY: &str = "Add-Content -Encoding ascii -Path touched.txt -Value FILE_ONLY";

fn start(win: &WindowApp, root: &Path, file: &Path, split: bool) -> App {
    let mut app = create(win, root);
    app.bottom.recent.history_path = Some(file.to_owned());
    app.bottom.bounds = [0., 1530., 0., 0.].map(|x| Rect {
        x,
        y: 100.,
        width: 1520.,
        height: 332.,
    });
    app.cmd(if split { "splitTerm" } else { "showTerminal" })
        .unwrap();
    wait_prompt(&mut app, 0);
    if split {
        wait_prompt(&mut app, 1);
    }
    app
}

fn entries(app: &App) -> Vec<ui::Item> {
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .filter(|row| matches!(row.action, Action::TermRecent(_, _, RecentOp::Edit)))
        .collect()
}

fn action(app: &App, op: RecentOp) -> Action {
    app.ui
        .choices
        .get_untracked()
        .into_iter()
        .map(|row| row.action)
        .find(|a| matches!(a, Action::TermRecent(_, _, actual) if *actual == op))
        .unwrap_or_else(|| panic!("missing recent command action {op:?}"))
}

fn apply(app: &mut App, op: RecentOp) {
    let event = action(app, op);
    app.act(event).unwrap();
}

fn open_list(app: &mut App, path: &Path) {
    app.bottom.recent.history_path = Some(path.to_owned());
    app.cmd(LIST).unwrap();
    assert_eq!(app.ui.recent_file.get_untracked(), "Load History");
}

fn shell_file(app: &mut App) {
    // Never reach a native file dialog from a test.
    assert!(matches!(
        app.ui.recent_file.get_untracked().as_str(),
        "Load History" | "View Source"
    ));
    app.terminal_recent_shortcut(RecentOp::ShellFile).unwrap();
}

fn select_file(app: &mut App, path: &Path) {
    let token = app.ui.recent_token.get_untracked();
    app.select_recent_file(token, Some(path.to_owned()))
        .unwrap();
    assert_eq!(app.ui.recent_file.get_untracked(), "Loading…");
}

fn wait_for_file(app: &mut App, label: &str) {
    // Completion is posted to the app queue even for an immediate I/O
    // error. A failure must really finish, not just leave the initial label.
    assert_eq!(app.ui.recent_file.get_untracked(), "Loading…");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll();
        assert_eq!(app.ui.palette.get_untracked(), LIST);
        let state = app.ui.recent_file.get_untracked();
        if state == label {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected {label}, got {state}: {}",
            app.ui.status.get_untracked()
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn inspect_file_entries(app: &mut App) {
    let rows = entries(app);
    let duplicates: Vec<_> = rows.iter().filter(|row| row.label == FIRST).collect();
    assert_eq!(duplicates.len(), 1);
    assert!(duplicates[0].detail.contains("Current session"));
    let file: Vec<_> = rows.iter().filter(|row| row.label == FILE_ONLY).collect();
    assert_eq!(file.len(), 1);
    assert!(file[0].detail.contains("Shell history file"));
    app.act(file[0].action.clone()).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentEdit");
    assert_eq!(app.ui.filter.get_untracked(), FILE_ONLY);
    let stale = action(app, RecentOp::Run);
    app.act(Action::Filter("Write-Output EDIT-WITHOUT-RUN".into()))
        .unwrap();
    app.cmd("dismiss").unwrap();
    app.act(stale).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), LIST);
    app.act(Action::Filter("multi-one".into())).unwrap();
    let rows = entries(app);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].detail.contains("Multiline"));
    app.act(rows[0].action.clone()).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentMultiline");
    let text = app.ui.review.get_untracked();
    assert!(text.contains("MULTI-ONE") && text.contains("MULTI-TWO"));
    assert_eq!(app.choice, 0);
    let first = &app.ui.choices.get_untracked()[0];
    assert!(first.active && matches!(first.action, Action::TermRecent(_, _, RecentOp::Back)));
    let stale_run = action(app, RecentOp::Run);
    app.cmd("choose").unwrap();
    app.act(stale_run).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), LIST);
    assert_eq!(app.ui.filter.get_untracked(), "multi-one");
    app.act(Action::Filter(String::new())).unwrap();
}

fn inspect_output(app: &mut App) {
    let current = app.bottom.term().unwrap().frame();
    let first = current
        .marks
        .iter()
        .find(|mark| mark.exit == Some(0))
        .unwrap()
        .row;
    assert!(first < current.top);
    let (tx, rx) = mpsc::channel();
    app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
        tx.send((text, html)).unwrap();
        Ok(())
    }));
    let query = "gEt-CoNtEnT";
    app.act(Action::Filter(query.into())).unwrap();
    let rows = entries(app);
    assert_eq!(rows.len(), 2);
    let index = rows.iter().position(|row| row.label == FIRST).unwrap();
    assert_ne!(index, 0);
    app.choice = index;
    app.choices();
    let preview = app.ui.tools.panes[0].link_view();
    assert!((preview.top..preview.top + preview.rows).contains(&first));
    assert_eq!(app.bottom.term().unwrap().frame().top, current.top);
    app.terminal_recent_shortcut(RecentOp::Output).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentOutput");
    let review = app.ui.review.get_untracked();
    for part in [FIRST, "Exit 0", "FIRST-OUTPUT"] {
        assert!(review.contains(part), "{review}");
    }
    assert!(!review.contains("SECOND-OUTPUT"));
    let copy = action(app, RecentOp::Copy(TerminalCopy::Output));
    app.act(copy.clone()).unwrap();
    assert_eq!(rx.try_recv().unwrap(), ("FIRST-OUTPUT".into(), None));
    apply(app, RecentOp::Copy(TerminalCopy::OutputAsHtml));
    let (plain, rich) = rx.try_recv().unwrap();
    assert_eq!(plain, "FIRST-OUTPUT");
    assert!(rich.unwrap().contains("FIRST-OUTPUT"));
    app.cmd("dismiss").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), LIST);
    assert_eq!(app.ui.filter.get_untracked(), query);
    assert_eq!(app.choice, index);
    assert_eq!(entries(app)[index].label, FIRST);
    app.act(copy).unwrap();
    assert!(rx.try_recv().is_err() && app.bottom.clipboard.is_none());
    app.terminal_recent_shortcut(RecentOp::Output).unwrap();
    apply(app, RecentOp::Open);
    assert!(app.standalone_snapshot_open());
    assert!(app.ui.snapshot.title.get_untracked().contains(FIRST));
    assert_eq!(app.ui.tools.panes[0].link_view().top, current.top);
    app.cmd("closeDiff").unwrap();
}

#[test]
#[ignore = "uses a private PowerShell session and a disposable history file"]
fn shell_file_is_opt_in_read_only_and_local_output_wins_over_identical_history() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("PSReadLine history.txt");
    let original = format!(
        "{FILE_ONLY}\r\n{FIRST}\r\nWrite-Output 'MULTI-ONE'\x60\r\n'MULTI-TWO'\r\n{FILE_ONLY}\r\n"
    );
    fs::write(&path, &original).unwrap();
    fs::write(root.join("first.txt"), "FIRST-OUTPUT\n").unwrap();
    fs::write(root.join("second.txt"), "SECOND-OUTPUT\n".repeat(52)).unwrap();
    let win = WindowApp::new();
    let mut app = start(&win, &root, &path, false);
    run(&mut app, 0, FIRST);
    run(&mut app, 0, SECOND);
    let prompt = app.bottom.term().unwrap().frame().marks.last().unwrap().row;
    open_list(&mut app, &path);
    assert_eq!(entries(&app).len(), 2);
    shell_file(&mut app);
    wait_for_file(&mut app, "View Source");
    inspect_file_entries(&mut app);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    shell_file(&mut app);
    assert_eq!(app.ui.palette.get_untracked(), "termRecentSource");
    let review = app.ui.review.get_untracked();
    assert!(review.contains(&*path.to_string_lossy()));
    assert!(review.contains(FILE_ONLY) && review.contains("MULTI-TWO"));
    let replacement = format!("{original}Write-Output RELOADED\r\n");
    fs::write(&path, &replacement).unwrap();
    assert_eq!(app.ui.review.get_untracked(), review);
    apply(&mut app, RecentOp::Reload);
    wait_for_file(&mut app, "View Source");
    assert!(
        entries(&app)
            .iter()
            .any(|row| row.label.contains("RELOADED"))
    );
    shell_file(&mut app);
    assert!(app.ui.review.get_untracked().contains("RELOADED"));
    apply(&mut app, RecentOp::Open);
    assert!(app.standalone_snapshot_open());
    assert!(
        app.ui
            .snapshot
            .title
            .get_untracked()
            .contains("PSReadLine history.txt")
    );
    app.cmd("closeDiff").unwrap();
    open_list(&mut app, &path);
    assert_eq!(entries(&app).len(), 2);
    inspect_output(&mut app);
    assert_eq!(
        app.bottom.term().unwrap().frame().marks.last().unwrap().row,
        prompt
    );
    assert!(!root.join("touched.txt").exists());
    assert_eq!(fs::read_to_string(&path).unwrap(), replacement);
    // Leave an edited draft open while the same command finishes again.
    // Viewing the earlier output should preserve both snapshot and draft.
    open_list(&mut app, &path);
    app.act(Action::Filter("first.txt".into())).unwrap();
    apply(&mut app, RecentOp::Edit);
    let draft = "Write-Output 'only a draft'";
    app.act(Action::Filter(draft.into())).unwrap();
    fs::write(root.join("first.txt"), "UPDATED-OUTPUT\n").unwrap();
    run(&mut app, 0, FIRST);
    apply(&mut app, RecentOp::Output);
    let frozen = app.ui.review.get_untracked();
    assert!(frozen.contains("FIRST-OUTPUT") && !frozen.contains("UPDATED-OUTPUT"));
    app.act(Action::Filter("ignored".into())).unwrap();
    app.cmd("dismiss").unwrap();
    assert_eq!(app.ui.filter.get_untracked(), draft);
    app.cmd("dismiss").unwrap();
    app.cmd("dismiss").unwrap();
    open_list(&mut app, &path);
    app.terminal_recent_shortcut(RecentOp::Output).unwrap();
    assert!(app.ui.review.get_untracked().contains("UPDATED-OUTPUT"));
    app.kill_term();
}

#[test]
#[ignore = "chooses only temporary PSReadLine files for one real PowerShell session"]
fn choosing_and_reloading_a_file_replaces_only_the_active_pickers_file_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let default = root.join("default.txt");
    let alternate = root.join("其他 history.txt");
    let first = "Write-Output DEFAULT";
    let second = "Write-Output ALTERNATE";
    let third = "Write-Output REPLACED";
    let session = "Write-Output SESSION";
    fs::write(&default, first).unwrap();
    fs::write(&alternate, second).unwrap();
    let win = WindowApp::new();
    let mut app = start(&win, root, &default, false);
    run(&mut app, 0, session);
    let labels = |app: &App| {
        entries(app)
            .into_iter()
            .map(|r| r.label)
            .collect::<Vec<_>>()
    };
    open_list(&mut app, &default);
    shell_file(&mut app);
    wait_for_file(&mut app, "View Source");
    assert_eq!(labels(&app), [session, first]);
    let original = app.ui.recent_token.get_untracked();
    app.select_recent_file(original, None).unwrap();
    assert!(
        app.select_recent_file(original, Some("relative.txt".into()))
            .is_err()
    );
    assert_eq!(labels(&app), [session, first]);
    assert_eq!(app.ui.recent_file.get_untracked(), "View Source");
    let stale_row = entries(&app)[1].action.clone();
    app.act(Action::Filter("SESSION".into())).unwrap();
    app.select_recent_file(original, Some(alternate.clone()))
        .unwrap();
    assert_eq!(app.ui.recent_file.get_untracked(), "View Source");
    app.act(Action::Filter(String::new())).unwrap();
    assert_eq!(labels(&app), [session, first]);

    // Force the two reads to overlap in the app queue, irrespective of I/O speed.
    select_file(&mut app, &default);
    assert_eq!(labels(&app), [session]);
    select_file(&mut app, &alternate);
    wait_for_file(&mut app, "View Source");
    app.act(stale_row).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), LIST);
    assert_eq!(labels(&app), [session, second]);
    assert_eq!(
        app.ui.recent_path.get_untracked(),
        alternate.to_string_lossy()
    );
    assert!(
        app.ui
            .status
            .get_untracked()
            .starts_with("1 additional command ·")
    );
    shell_file(&mut app);
    let source = app.ui.review.get_untracked();
    assert!(source.contains(&*alternate.to_string_lossy()) && source.contains(second));
    fs::write(&alternate, third).unwrap();
    apply(&mut app, RecentOp::Reload);
    assert_eq!(labels(&app), [session]);
    wait_for_file(&mut app, "View Source");
    assert_eq!(labels(&app), [session, third]);
    let late = app.ui.recent_token.get_untracked();
    app.cmd("dismiss").unwrap();
    app.cmd(LIST).unwrap();
    app.select_recent_file(late, Some(alternate.clone()))
        .unwrap();
    assert_eq!(app.ui.recent_file.get_untracked(), "Load History");
    shell_file(&mut app);
    wait_for_file(&mut app, "View Source");
    assert_eq!(labels(&app), [session, first]);
    app.cmd("dismiss").unwrap();

    let settings = root.join(".vscode");
    fs::create_dir_all(&settings).unwrap();
    fs::write(
        settings.join("settings.json"),
        r#"{"terminal.integrated.shellIntegration.history":0}"#,
    )
    .unwrap();
    app.reload_terminal_settings();
    app.cmd(LIST).unwrap();
    let token = app.ui.recent_token.get_untracked();
    app.select_recent_file(token, Some(alternate.clone()))
        .unwrap();
    assert!(app.ui.recent_file.get_untracked().is_empty());
    assert!(entries(&app).is_empty());
    assert_eq!(fs::read_to_string(default).unwrap(), first);
    assert_eq!(fs::read_to_string(alternate).unwrap(), third);
    app.kill_term();
}

#[test]
#[ignore = "reviews and explicitly runs two harmless lines in an isolated PowerShell PTY"]
fn a_multiline_record_can_be_edited_independently_or_explicitly_run_in_full() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("two lines.txt");
    let command = "Write-Output ('LINE_' + 'FIRST')\nWrite-Output ('LINE_' + 'SECOND')";
    let original = command.replace('\n', "\x60\r\n") + "\r\n";
    fs::write(&file, &original).unwrap();
    let win = WindowApp::new();
    let mut app = start(&win, tmp.path(), &file, false);
    app.bottom.recent.history_path = None;
    let open = |app: &mut App| {
        app.cmd(LIST).unwrap();
        assert_eq!(app.ui.recent_file.get_untracked(), "Choose File…");
        select_file(app, &file);
        wait_for_file(app, "View Source");
        assert_eq!(entries(app).len(), 1);
        apply(app, RecentOp::Edit);
        assert_eq!(app.ui.palette.get_untracked(), "termRecentMultiline");
        assert_eq!(app.ui.review.get_untracked(), command);
    };
    let prompt = app.bottom.term().unwrap().prompt_generation();
    open(&mut app);
    if !app.bottom.term().unwrap().bracketed_paste() {
        let insert = action(&app, RecentOp::Insert);
        assert!(app.act(insert).is_err());
        assert_eq!(app.ui.palette.get_untracked(), "termRecentMultiline");
    }
    let stale_run = action(&app, RecentOp::Run);
    apply(&mut app, RecentOp::EditCopy);
    assert!(app.ui.palette.get_untracked().is_empty());
    assert!(!app.standalone_snapshot_open());
    let (doc, ed) = app.active().unwrap();
    assert!(doc.path.is_none() && doc.dirty());
    assert_eq!(doc.text, command);
    ed.insert(doc, "# local edit");
    assert!(doc.text.contains("# local edit"));
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    open(&mut app);
    app.act(stale_run).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRecentMultiline");
    assert_eq!(app.bottom.term().unwrap().prompt_generation(), prompt);
    apply(&mut app, RecentOp::Run);
    assert!(app.ui.palette.get_untracked().is_empty());
    history_tests::wait(&mut app, 0, "output from both reviewed lines", |frame| {
        let lines = frame.lines.iter().map(|line| {
            line.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        });
        let output: Vec<_> = lines
            .filter(|line| matches!(line.trim(), "LINE_FIRST" | "LINE_SECOND"))
            .map(|line| line.trim().to_owned())
            .collect();
        output == ["LINE_FIRST", "LINE_SECOND"]
            && frame
                .marks
                .last()
                .is_some_and(|m| m.command.is_some() && m.end.is_none())
    });
    assert_ne!(app.bottom.term().unwrap().prompt_generation(), prompt);
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    app.kill_term();
}

#[test]
#[ignore = "switches two real PowerShell sessions during background history reads"]
fn failed_reads_can_retry_and_cancelled_requests_do_not_populate_another_picker() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("local.txt");
    let huge = root.join("too-big.txt");
    let peer = root.join("peer.txt");
    fs::write(&file, [0xff, 0xfe, 0xfd]).unwrap();
    fs::write(&peer, "Write-Output PRIVATE-LEFT\n").unwrap();
    fs::File::create(&huge)
        .unwrap()
        .set_len(crate::terminal::shell_history::MAX_BYTES as u64 + 1)
        .unwrap();
    let win = WindowApp::new();
    let mut app = start(&win, root, &file, true);
    for invalid in [root, huge.as_path()] {
        open_list(&mut app, invalid);
        shell_file(&mut app);
        wait_for_file(&mut app, "Load History");
        assert!(entries(&app).is_empty());
        app.cmd("dismiss").unwrap();
    }
    open_list(&mut app, &file);
    shell_file(&mut app);
    wait_for_file(&mut app, "Load History");
    assert!(entries(&app).is_empty());
    fs::write(&file, "Write-Output PRIVATE-RIGHT\n").unwrap();
    shell_file(&mut app);
    app.cmd("dismiss").unwrap();
    open_list(&mut app, &file);
    assert!(entries(&app).is_empty());
    shell_file(&mut app);
    wait_for_file(&mut app, "View Source");
    let late = entries(&app)[0].action.clone();
    shell_file(&mut app);
    let old_open = action(&app, RecentOp::Open);
    apply(&mut app, RecentOp::Reload);
    let pending_selection = app.ui.recent_token.get_untracked();
    app.panel_command("leftTerm").unwrap();
    open_list(&mut app, &peer);
    app.select_recent_file(pending_selection, Some(file.clone()))
        .unwrap();
    assert_eq!(app.ui.recent_file.get_untracked(), "Load History");
    shell_file(&mut app);
    wait_for_file(&mut app, "View Source");
    app.act(late).unwrap();
    app.act(old_open).unwrap();
    assert!(!app.standalone_snapshot_open());
    assert_eq!(app.ui.palette.get_untracked(), LIST);
    let rows = entries(&app);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "Write-Output PRIVATE-LEFT");
    assert_eq!(app.bottom.side(), 0);
    app.cmd("dismiss").unwrap();
    app.kill_term();
}
