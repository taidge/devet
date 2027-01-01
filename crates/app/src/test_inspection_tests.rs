use super::*;
use devet_testing::results_view::InspectionView;
use std::{
    fs,
    time::{Duration, Instant},
};

const BODY: &str = "#[test]\nfn broken() {\n    assert_eq!(17,42);\n}\n#[test]\nfn other() {}\n";

fn pump(app: &mut App, until: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !until(app) {
        app.poll();
        assert!(
            start.elapsed() < Duration::from_secs(65),
            "{}",
            app.ui.status.get_untracked()
        );
        thread::sleep(Duration::from_millis(10));
    }
}
fn fixture(win: &WindowApp, dir: &Path) -> App {
    let root = dunce::canonicalize(dir).unwrap().join("inspection project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='inspection_fixture'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), BODY).unwrap();
    let mut app = create(win, &root);
    app.bounds = Rect {
        x: 0.,
        y: 0.,
        width: 960.,
        height: 490.,
    };
    app.open(root.join("src/lib.rs"), Some((1, 1))).unwrap();
    app.cmd("testsView").unwrap();
    pump(&mut app, |a| a.jobs.tests.ready);
    app.jobs.serial += 1;
    let id = app.jobs.serial;
    let s = &mut app.jobs.tests;
    s.begin(id, &[0, 1], false);
    for line in [
        "test broken ... FAILED",
        "test other ... ok",
        "successes:",
        "---- other stdout ----",
        "ordinary test output",
        "failures:",
        "---- broken stdout ----",
        "thread 'broken' panicked at src/lib.rs:3:5:",
        "assertion `left == right` failed",
        "  left: \"one\\n二\"",
        " right: \"one\\nthree\"",
        "stack backtrace:",
        "   0: inspection_fixture::broken",
        "             at ./src/lib.rs:3:5",
        "   1: std::panicking",
        "             at /rustc/internal.rs:20:1",
        "failures:",
        "test result: FAILED.",
    ] {
        s.history.line(0, false, line);
    }
    s.finish(false, false, None);
    app.test_rows();
    app.show_results();
    app
}
fn button(app: &mut App, name: &str) {
    let panel = app.ui.tools.jobs.results.panel.get_untracked();
    let action = panel
        .tools
        .iter()
        .find(|t| t.label == name)
        .unwrap_or_else(|| panic!("Missing {name} among {:?}", panel.tools));
    app.cmd(&action.command).unwrap();
}

#[test]
fn standalone_editor_and_both_values_preserve_the_document_and_expire_with_history() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = fixture(&window, dir.path());
    let run = app.jobs.serial;
    let original = app.tabs.active;
    app.cmd("testing.openTestMessage").unwrap();
    assert_eq!(app.test_snapshot_run(), Some(run));
    assert!(
        app.test_snapshot()
            .unwrap()
            .buffer()
            .text()
            .contains("stack backtrace:")
    );
    app.cmd("find").unwrap();
    set(app.ui.snapshot.query, "backtrace".into());
    app.snapshot_query().unwrap();
    assert_eq!(app.test_snapshot().unwrap().matches().1, 1);
    assert!(app.cmd("save").is_err());
    app.cmd("closeDiff").unwrap();
    assert!(!app.snapshot_open());
    button(&mut app, "Compare Assertion Values");
    assert!(matches!(
        app.ui.tools.jobs.results.panel.get_untracked().inspection,
        Some(InspectionView::Diff(_))
    ));
    for (op, expected) in [
        ("Open Left Value", "one\n二"),
        ("Open Right Value", "one\nthree"),
    ] {
        button(&mut app, op);
        assert_eq!(app.test_snapshot().unwrap().buffer().text(), expected);
        assert_eq!(app.tabs.active, original);
        assert_eq!(app.tabs.current().unwrap().text, BODY);
        assert!(!app.tabs.current().unwrap().dirty());
    }
    app.cmd("testing.clearTestResults").unwrap();
    assert!(!app.snapshot_open());
    assert!(
        app.cmd(&format!("testing.results.inspect:{run}:0:0:text"))
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(app.root.join("src/lib.rs")).unwrap(),
        BODY
    );
}

#[test]
fn stack_preview_and_jump_recheck_the_selected_message_and_source() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = fixture(&window, dir.path());
    let run = app.jobs.serial;
    button(&mut app, "Show Test Call Stack");
    let Some(InspectionView::Stack(rows)) =
        app.ui.tools.jobs.results.panel.get_untracked().inspection
    else {
        panic!("missing stack")
    };
    let preview = rows[0].preview.as_ref().unwrap();
    let open = rows[0].open.as_ref().unwrap();
    app.cmd(preview).unwrap();
    let buf = app.test_snapshot().unwrap().buffer();
    assert_eq!(buf.line(buf.cursor().head), 3);
    assert_eq!(buf.text(), BODY);
    app.cmd(open).unwrap();
    assert!(!app.snapshot_open());
    assert!(app.ui.cursor.get_untracked().starts_with("Ln 3, Col 5"));
    for action in [
        "frame:1",
        "preview:1",
        "preview:0:0",
        "frame:99999",
        "preview:../../file",
        "invalid",
    ] {
        assert!(
            app.cmd(&format!("testing.results.inspect:{run}:0:0:{action}"))
                .is_err(),
            "{action}"
        );
    }
    fs::write(app.root.join("src/lib.rs"), format!("// changed\n{BODY}")).unwrap();
    assert!(app.cmd(open).is_err());
    assert!(app.cmd(preview).is_err());
    app.cmd(&format!("testing.results.view:{run}:case:1"))
        .unwrap();
    assert!(app.cmd(preview).is_err());
    button(&mut app, "Open Test Message in Editor");
    assert_eq!(
        app.test_snapshot().unwrap().buffer().text(),
        "ordinary test output"
    );
    app.reset_jobs();
    assert!(!app.snapshot_open());
}

#[test]
fn backtrace_retest_is_scoped_reviewed_and_revalidated() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = fixture(&window, dir.path());
    for approve in [false, true] {
        app.cmd("testing.rerunWithBacktrace").unwrap();
        pump(&mut app, |a| a.jobs.tests.pending.is_none());
        let text = app.ui.review.get_untracked();
        assert!(
            text.contains("RUST_BACKTRACE=1")
                && text.contains("broken")
                && !text.contains("\"other\""),
            "{text}"
        );
        assert_eq!(app.choice, 0);
        if approve {
            fs::write(app.root.join("src/lib.rs"), "// changed\n").unwrap();
        }
        assert_eq!(app.finish_review(app.review_id, approve).is_err(), approve);
        assert_eq!(app.jobs.tests.history.runs().len(), 1);
        assert!(!app.job_running());
    }
}

#[test]
#[ignore = "executes a reviewed local Rust test and reads actual symbolized backtrace frames"]
fn real_test_trace_locates_the_failure_in_the_current_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = fixture(&window, dir.path());
    app.cmd("testing.rerunWithBacktrace").unwrap();
    pump(&mut app, |a| a.jobs.tests.pending.is_none());
    app.finish_review(app.review_id, true).unwrap();
    pump(&mut app, |a| !a.job_running());
    let run = app.jobs.tests.history.runs().front().unwrap();
    assert_eq!(run.cases.len(), 1);
    let messages = app.jobs.tests.history.messages(run.id, 0);
    let info = inspect_test(messages.last().unwrap(), &run.cases[0]);
    let pair = info.assertion.unwrap();
    assert_eq!((pair.left.as_str(), pair.right.as_str()), ("17", "42"));
    let frame = info
        .frames
        .iter()
        .position(|f| {
            f.location
                .as_ref()
                .is_some_and(|(path, line, _)| path.ends_with("lib.rs") && *line == 3)
        })
        .unwrap_or_else(|| panic!("{}", info.text));
    app.cmd(&format!(
        "testing.results.inspect:{}:0:{}:preview:{frame}",
        run.id,
        messages.len() - 1
    ))
    .unwrap();
    assert_eq!(app.test_snapshot().unwrap().buffer().text(), BODY);
}

#[test]
fn missing_symbol_line_uses_only_the_panicking_test_and_labels_the_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let app = fixture(&win, dir.path());
    let case = &app.jobs.tests.history.runs()[0].cases[0];
    let mut message=devet_testing::messages::Message{
        text:"stack backtrace:\n   0: foreign::broken\n   1: inspection_fixture::broken\n   2: inspection_fixture::broken::{closure#0}".into(),
        error:true,location:Some((case.path.clone(),3,5)),
    };
    let stack = inspect_test(&message, case).frames;
    assert_eq!(stack[1].location, message.location);
    assert!(stack[1].label.contains("Panic location"));
    assert!(stack[0].location.is_none() && stack[2].location.is_none());
    message.location = Some((app.root.join("src/helper.rs"), 1, 1));
    assert!(
        inspect_test(&message, case)
            .frames
            .iter()
            .all(|f| f.location.is_none())
    );
}
