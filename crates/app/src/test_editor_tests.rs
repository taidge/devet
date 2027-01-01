use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};

fn wait(app: &mut App) {
    let start = Instant::now();
    while app.jobs.tests.pending.is_some() {
        app.poll();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{}",
            app.ui.status.get_untracked()
        );
        thread::sleep(Duration::from_millis(5));
    }
}
fn source(win: &WindowApp, root: &Path, body: &str) -> App {
    let root = dunce::canonicalize(root).unwrap();
    let path = root.join("src/lib.rs");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='test_peek'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    fs::write(&path, body).unwrap();
    let mut app = create(win, &root);
    app.bounds = Rect {
        x: 12.,
        y: 70.,
        width: 860.,
        height: 470.,
    };
    app.open(path, Some((1, 1))).unwrap();
    wait(&mut app);
    assert!(app.jobs.tests.ready);
    app
}
const SOURCE: &str = "#[test] fn first(){\n    assert_eq!(1, 2);\n}\n#[test] fn second(){\n    panic!(\"other\");\n}\n";

fn failure(app: &mut App, continuous: bool) {
    app.jobs.serial += 1;
    let id = app.jobs.serial;
    let s = &mut app.jobs.tests;
    s.begin(id, &[0, 1], continuous);
    for line in [
        "test first ... FAILED",
        "test second ... FAILED",
        "failures:",
        "---- first stdout ----",
        "thread 'first' panicked at src/lib.rs:2:5:",
        "assertion failed",
        "left: 1",
        "right: 2",
        "---- second stdout ----",
        "thread 'second' panicked at src/lib.rs:5:5:",
        "other",
        "test result: FAILED.",
    ] {
        s.history.line(0, false, line);
    }
    s.finish(false, false, None);
    app.test_rows();
    app.maybe_peek_failure(id, continuous);
}
fn peek(app: &App) -> Peek {
    app.ui.test_peek[app.panes.right as usize]
        .data
        .get_untracked()
        .expect("visible failure")
}

impl App {
    pub(in crate::app) fn setup_test_peek(win: &WindowApp, root: &Path) -> Self {
        let mut app = source(win, root, SOURCE);
        failure(&mut app, false);
        app.cmd("testing.nextTestFailure").unwrap();
        let token = peek(&app).token;
        assert!(app.resize_test_peek(token, 8));
        app
    }
}

#[test]
fn editor_gutter_review_and_same_line_targets_do_not_steal_breakpoints() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = source(
        &win,
        dir.path(),
        "#[test] fn first(){} #[test] fn second(){}\n#[test] fn other(){}\n",
    );
    let (command, point) = app.ui.viewport.painted_test(1, false).unwrap();
    assert!(app.ui.viewport.test_at(point.0, point.1));
    app.cmd(&command).unwrap();
    let review = app.ui.review.get_untracked();
    assert!(
        review.contains("first") && review.contains("second") && !review.contains("other"),
        "{review}"
    );
    app.finish_review(app.review_id, false).unwrap();
    app.editor_options.test_gutter_menu = true;
    app.cmd(&command).unwrap();
    let menu = app.ui.gutter.get_untracked().unwrap();
    assert_eq!(
        menu.entries[0],
        (GutterAction::TestRun, "Run All Tests on Line")
    );
    assert!(
        menu.entries
            .iter()
            .any(|(action, _)| *action == GutterAction::Add)
    );
    assert_eq!(
        menu.entries[1],
        (GutterAction::TestDebug, "Debug All Tests on Line")
    );
    app.gutter_action(menu.id, GutterAction::TestReveal)
        .unwrap();
    assert_eq!(app.panel, "testing");
    assert!(
        app.ui
            .tools
            .jobs
            .tests
            .get_untracked()
            .iter()
            .any(|r| r.revealed)
    );
    app.cmd("testing.runAtCursor").unwrap();
    app.finish_review(app.review_id, false).unwrap();
    app.cmd("testsRefresh").unwrap();
    wait(&mut app);
    assert!(app.cmd(&command).is_err());
    app.editor_options.no_test_gutter = true;
    app.render(false);
    assert!(app.ui.viewport.painted_test(1, false).is_none());
    assert!(app.open_gutter(false, 1, 20., 40.).is_ok());
    assert!(
        !app.ui
            .gutter
            .get_untracked()
            .unwrap()
            .entries
            .iter()
            .any(|(a, _)| *a == GutterAction::TestRun)
    );
}

#[test]
fn inline_peek_cycles_without_editing_and_rejects_previous_commands() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = source(&win, dir.path(), SOURCE);
    failure(&mut app, false);
    assert!(app.jobs.test_editor.peek.is_none());
    let (cmd, point) = app.ui.viewport.painted_test(2, true).unwrap();
    assert!(app.ui.viewport.test_at(point.0, point.1));
    app.cmd(&cmd).unwrap();
    let first = peek(&app);
    assert!(first.multiple && first.title.contains("first"));
    assert!(app.ui.cursor.get_untracked().starts_with("Ln 2, Col 5"));
    assert!(
        first
            .lines
            .iter()
            .any(|l| l.style == "left" && l.text.contains('1'))
    );
    assert!(app.over_preview((
        app.bounds.x + first.bounds.x + 2.,
        app.bounds.y + first.bounds.y + 2.
    )));
    app.cmd(&format!("testing.peek.next:{}", first.token))
        .unwrap();
    let second = peek(&app);
    assert!(second.title.contains("second"));
    assert!(app.ui.cursor.get_untracked().starts_with("Ln 5, Col 5"));
    assert!(
        app.cmd(&format!("testing.peek.run:{}", first.token))
            .is_err()
    );
    app.cmd(&format!("testing.peek.results:{}", second.token))
        .unwrap();
    assert!(
        app.ui
            .tools
            .jobs
            .results
            .panel
            .get_untracked()
            .title
            .contains("second")
    );
    assert!(app.jobs.test_editor.peek.is_none());
    app.cmd("testing.toggleInlineTestOutput").unwrap();
    assert!(app.ui.viewport.painted_test(2, true).is_none());
    assert!(app.ui.viewport.painted_test(1, false).is_some());
    assert!(app.cmd(&cmd).is_err());
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 1, 1, false);
    app.cmd("testing.openOutputPeek").unwrap();
    let p = peek(&app);
    app.cmd(&format!("testing.peek.run:{}", p.token)).unwrap();
    wait(&mut app);
    let review = app.ui.review.get_untracked();
    assert!(
        review.contains("first") && !review.contains("second"),
        "{review}"
    );
    app.finish_review(app.review_id, false).unwrap();
    app.cmd("testing.previousTestFailure").unwrap();
    assert!(peek(&app).title.contains("second"));
    app.cmd("testing.clearTestResults").unwrap();
    assert!(!app.close_test_peek());
    assert!(app.cmd("testing.nextTestFailure").is_err());
    assert_eq!(app.tabs.current().unwrap().text, SOURCE);
}

#[test]
fn mirrored_test_marks_target_the_physical_pane_and_expire_on_edit() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = source(&win, dir.path(), SOURCE);
    app.cmd("split").unwrap();
    app.panes.bounds = app.bounds;
    failure(&mut app, false);
    let (peer, _) = app.ui.peer.painted_test(2, true).unwrap();
    let (active, _) = app.ui.viewport.painted_test(2, true).unwrap();
    assert_ne!(peer, active);
    let side = app.panes.right;
    app.cmd(&peer).unwrap();
    assert_ne!(app.panes.right, side);
    assert!(
        app.ui.test_peek[side as usize]
            .data
            .get_untracked()
            .is_none()
    );
    assert!(peek(&app).title.contains("first"));
    assert!(app.active().unwrap().1.has_view_zones());
    assert!(!app.peer_editor().unwrap().1.has_view_zones());
    let id = app.tabs.active.unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.set_head(0, false);
    ed.insert(doc, "// edited\n");
    app.edited();
    app.render(false);
    assert!(!app.close_test_peek());
    assert!(!app.active().unwrap().1.has_view_zones());
    assert!(app.cmd(&active).is_err());
    assert!(app.ui.peer.painted_test(2, true).is_none());
    assert!(app.ui.viewport.painted_test(1, false).is_none());
    app.save(id, false).unwrap();
    wait(&mut app);
    assert!(app.ui.viewport.painted_test(2, false).is_some());
    assert!(app.ui.viewport.painted_test(3, true).is_none());
    assert_eq!(app.jobs.tests.history.runs().len(), 1);
}

#[test]
fn auto_peek_respects_visible_files_and_continuous_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = source(&win, dir.path(), SOURCE);
    let settings = serde_json::json!({"testing.automaticallyOpenPeekView":"failureInVisibleDocument","testing.defaultGutterClickAction":"contextMenu"});
    app.editor_options = editor_options::Settings::read(settings.as_object().unwrap());
    assert!(app.editor_options.test_gutter_menu);
    let debug = serde_json::json!({"testing.defaultGutterClickAction":"debug"});
    let options = editor_options::Settings::read(debug.as_object().unwrap());
    assert!(options.test_gutter_debug && !options.test_gutter_menu);
    failure(&mut app, true);
    assert!(!app.close_test_peek());
    app.editor_options.auto_run_peek = true;
    failure(&mut app, true);
    assert!(app.close_test_peek());
    let other = app.root.join("readme.txt");
    fs::write(&other, "other").unwrap();
    app.open(other.clone(), None).unwrap();
    failure(&mut app, false);
    assert_eq!(app.tabs.current().unwrap().path.as_ref(), Some(&other));
    assert!(!app.close_test_peek());
    app.editor_options.open_test_peek = OpenTestPeek::Anywhere;
    failure(&mut app, false);
    let p = peek(&app);
    assert!(p.title.contains("first"));
    app.reset_jobs();
    assert!(
        app.cmd(&format!("testing.peek.results:{}", p.token))
            .is_err()
    );
    assert!(app.ui.viewport.painted_test(2, true).is_none());
}

fn message_run(app: &mut App, extra: usize) -> u64 {
    app.jobs.serial += 1;
    let id = app.jobs.serial;
    let s = &mut app.jobs.tests;
    s.begin(id, &[0, 1], false);
    for line in [
        "test first ... FAILED",
        "test second ... ok",
        "successes:",
        "---- second stdout ----",
        "a passing test",
        "failures:",
        "---- first stdout ----",
        "first output",
        "thread 'first' panicked at src/lib.rs:1:4:",
        "earlier panic",
        "thread 'first' panicked at src/lib.rs:2:5:",
        "later panic",
    ] {
        s.history.line(0, false, line);
    }
    for i in 0..extra {
        s.history.line(0, false, &format!("long message {i}"));
    }
    s.history.line(0, false, "failures:");
    s.history.line(0, false, "test result: FAILED.");
    s.finish(false, false, None);
    app.test_rows();
    id
}

#[test]
fn message_peek_selects_the_exact_panic_and_roundtrips_to_earlier_output() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = source(&window, dir.path(), SOURCE);
    let old = message_run(&mut app, 190);
    let new = message_run(&mut app, 0);
    app.cmd("testing.nextTestFailure").unwrap();
    let initial = peek(&app);
    assert!(initial.messages && initial.lines.iter().any(|l| l.text == "later panic"));
    assert!(app.resize_test_peek(initial.token, 8));
    app.cmd("testing.goToPreviousMessage").unwrap();
    assert!(peek(&app).lines.iter().any(|l| l.text == "earlier panic"));
    app.cmd("testing.goToNextMessage").unwrap();
    assert!(peek(&app).lines.iter().any(|l| l.text == "later panic"));
    app.cmd("testing.toggleTestingPeekHistory").unwrap();
    let current = peek(&app);
    assert_eq!(current.full_height, 8. * viewport::LINE);
    assert!(!app.resize_test_peek(initial.token, 10));
    let rows = current.history.unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows.iter().find(|r| r.selected).unwrap().op,
        format!("pick.{new}.0")
    );
    let select = format!("testing.peek.pick.{old}.0:{}", current.token);
    app.cmd(&select).unwrap();
    assert!(app.cmd(&select).is_err());
    let p = peek(&app);
    assert!(p.next_page && !p.previous_page);
    assert!(p.detail.contains(&format!("Run #{old} · Message 3/3")));
    let next = format!("testing.peek.nextPage:{}", p.token);
    app.cmd(&next).unwrap();
    let p = peek(&app);
    assert_eq!(p.full_height, 8. * viewport::LINE);
    assert!(
        p.previous_page && !p.next_page && p.lines.iter().any(|l| l.text == "long message 189")
    );
    assert!(app.cmd(&next).is_err());
    app.cmd(&format!("testing.peek.results:{}", p.token))
        .unwrap();
    let s = &app.jobs.tests;
    assert_eq!(s.browser.selected_message(&s.history), Some((old, 0, 2, 1)));
    app.cmd(&format!("testing.results.peek:{old}:0:2:1"))
        .unwrap();
    assert!(peek(&app).previous_page);
    app.cmd("testing.goToNextMessage").unwrap();
    let p = peek(&app);
    assert!(p.title.contains("second") && p.lines.iter().any(|l| l.text == "a passing test"));
    app.cmd(&format!("testing.peek.results:{}", p.token))
        .unwrap();
    let s = &app.jobs.tests;
    assert_eq!(s.browser.selected_message(&s.history), Some((old, 1, 0, 0)));
    assert_eq!(s.history.runs().len(), 2);
    assert!(!app.job_running());
    app.cmd(&format!("testing.results.failure:{old}:0:1"))
        .unwrap();
    assert!(app.ui.cursor.get_untracked().starts_with("Ln 1,"));
    app.cmd(&format!("testing.results.failure:{old}:0:2"))
        .unwrap();
    assert!(app.ui.cursor.get_untracked().starts_with("Ln 2,"));
    assert!(
        app.cmd(&format!("testing.results.failure:{old}:0:0"))
            .is_err()
    );
    assert!(
        app.cmd(&format!("testing.results.peek:{old}:0:2:{}", usize::MAX))
            .is_err()
    );
}

#[test]
fn paged_peek_history_rejects_changed_sources_hidden_rows_and_cleared_results() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = source(&window, dir.path(), SOURCE);
    let oldest = message_run(&mut app, 0);
    for _ in 0..9 {
        message_run(&mut app, 0);
    }
    app.cmd("testing.toggleTestingPeekHistory").unwrap();
    let p = peek(&app);
    assert!(
        app.cmd(&format!("testing.peek.pick.{oldest}.0:{}", p.token))
            .is_err()
    );
    let older = p
        .history
        .unwrap()
        .into_iter()
        .find(|r| r.label == "Older Test Messages")
        .unwrap();
    app.cmd(&format!("testing.peek.{}:{}", older.op, p.token))
        .unwrap();
    let p = peek(&app);
    assert!(
        p.history
            .unwrap()
            .iter()
            .any(|r| r.label == "Newer Test Messages")
    );
    let select = format!("testing.peek.pick.{oldest}.1:{}", p.token);
    app.cmd(&select).unwrap();
    let message = format!("testing.results.peek:{oldest}:0:1:0");
    let path = app.tabs.current().unwrap().path.clone().unwrap();
    fs::write(&path, format!("// changed\n{SOURCE}")).unwrap();
    assert!(app.cmd(&message).is_err());
    assert!(
        app.cmd(&format!("testing.results.failure:{oldest}:0:1"))
            .is_err()
    );
    fs::write(&path, SOURCE).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "// unsaved\n");
    app.edited();
    assert!(app.cmd(&message).is_err());
    app.cmd("testing.clearTestResults").unwrap();
    assert!(app.cmd(&message).is_err());
    assert!(app.cmd("testing.goToNextMessage").is_err());
    assert!(!app.close_test_peek());
}

#[test]
fn peek_reserves_rows_and_releases_them_without_changing_source_or_focus() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = App::setup_test_peek(&win, root.path());
    let p = peek(&app);
    let y = app.ui.viewport.line_anchor(2).unwrap();
    assert_eq!(p.bounds.y, y + viewport::LINE);
    assert_eq!(
        app.ui.viewport.line_anchor(3),
        Some(y + 9. * viewport::LINE)
    );
    assert_eq!(p.offset, 0.);
    assert_eq!(p.full_height, p.bounds.height);
    let (token, sash, rows) = app.test_peek_sash().unwrap();
    assert_eq!((token, rows), (p.token, 8));
    assert_eq!(sash.height, 4.);
    assert_eq!(sash.x, app.bounds.x + p.bounds.x);
    assert_eq!(sash.width, p.bounds.width);
    assert_eq!(sash.y + 4., app.bounds.y + p.bounds.y + p.full_height);
    assert!(!app.resize_test_peek(token, 5));
    assert!(!app.resize_test_peek(token, 35));
    assert!(app.resize_test_peek(token, 6));
    assert_eq!(
        app.ui.viewport.line_anchor(3),
        Some(y + 7. * viewport::LINE)
    );
    assert_eq!(peek(&app).token, token);
    assert!(app.close_test_peek());
    assert_eq!(app.ui.viewport.line_anchor(3), Some(y + viewport::LINE));
    assert!(app.test_peek_sash().is_none());
    assert!(!app.resize_test_peek(token, 8));
    let (doc, editor) = app.active().unwrap();
    assert_eq!(editor.cursor(doc), (2, 5));
    assert!(!doc.dirty());
    assert_eq!(doc.text, SOURCE);
    assert!(!editor.has_view_zones());
}

#[test]
fn clipped_or_hidden_test_preview_keeps_its_subject_and_manual_height() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let text = format!("{SOURCE}{}", "// tail\n".repeat(80));
    let mut app = source(&win, root.path(), &text);
    failure(&mut app, false);
    app.cmd("testing.nextTestFailure").unwrap();
    let token = peek(&app).token;
    assert!(app.resize_test_peek(token, 8));
    let (doc, ed) = app.active().unwrap();
    let zone = ed.zone_rows(doc, Preview::Test as u64).unwrap();
    ed.top = zone.start + 2;
    app.render(false);
    let p = peek(&app);
    assert!(p.offset >= 2. * viewport::LINE);
    assert_eq!(p.offset + p.bounds.height, p.full_height);
    assert_eq!(app.test_peek_sash().unwrap().2, 8);
    app.active().unwrap().1.top = zone.end;
    app.render(false);
    assert!(app.test_peek_sash().is_none());
    assert!(
        app.ui
            .test_peek
            .iter()
            .all(|ui| ui.data.get_untracked().is_none())
    );
    assert!(app.cmd(&format!("testing.peek.history:{token}")).is_err());
    assert!(app.jobs.test_editor.peek.is_some());
    app.active().unwrap().1.top = 0;
    app.render(false);
    assert_eq!(peek(&app).token, token);
    let bounds = app.bounds;
    app.bounds.width = 80.;
    app.render(false);
    assert!(app.test_peek_sash().is_none());
    assert!(!app.active().unwrap().1.has_view_zones());
    assert!(
        app.ui
            .test_peek
            .iter()
            .all(|ui| ui.data.get_untracked().is_none())
    );
    app.bounds = bounds;
    app.render(false);
    assert_eq!(peek(&app).token, token);
    assert_eq!(app.test_peek_sash().unwrap().2, 8);
    app.cmd("testing.toggleTestingPeekHistory").unwrap();
    assert!(!app.resize_test_peek(token, 10));
    assert_eq!(app.test_peek_sash().unwrap().2, 8);
}

#[test]
fn bottom_clipping_disables_hit_testing_but_an_existing_drag_can_continue() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let text = format!("{}{}", "// prelude\n".repeat(11), SOURCE);
    let mut app = source(&win, root.path(), &text);
    app.jobs.serial += 1;
    let id = app.jobs.serial;
    let suite = &mut app.jobs.tests;
    suite.begin(id, &[0], false);
    for line in [
        "test first ... FAILED",
        "failures:",
        "---- first stdout ----",
        "thread 'first' panicked at src/lib.rs:13:5:",
        "test failed",
        "test result: FAILED.",
    ] {
        suite.history.line(0, false, line);
    }
    suite.finish(false, false, None);
    app.test_rows();
    app.cmd("testing.nextTestFailure").unwrap();
    let token = peek(&app).token;
    app.active().unwrap().1.top = 0;
    assert!(app.resize_test_peek(token, 12));
    let clipped = peek(&app);
    assert!(clipped.bounds.height < clipped.full_height);
    assert!(app.test_peek_sash().is_none());
    assert!(app.resize_test_peek(token, 6));
    assert_eq!(app.test_peek_sash().unwrap().2, 6);
    app.cmd("split").unwrap();
    assert!(!app.resize_test_peek(token, 9));
    assert!(!app.active().unwrap().1.has_view_zones());
    assert!(!app.peer_editor().unwrap().1.has_view_zones());
}

#[test]
fn test_tree_targets_exact_failures_and_never_revives_a_superseded_command() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = source(&win, dir.path(), SOURCE);
    failure(&mut app, false);
    let ui = app.ui.tools.jobs;
    let rows = ui.tests.get_untracked();
    let command = |label: &str| {
        rows.iter()
            .find(|r| r.title == label)
            .unwrap()
            .peek
            .clone()
            .unwrap()
    };
    let one = command("first");
    let two = command("second");
    assert_ne!(one, two);
    assert_eq!(rows[0].peek.as_deref(), Some(one.as_str()));
    app.act(rows[0].open.clone()).unwrap();
    let collapsed = ui.tests.get_untracked();
    assert_eq!(collapsed.len(), 1);
    app.cmd(collapsed[0].peek.as_ref().unwrap()).unwrap();
    assert!(peek(&app).title.contains("first"));
    app.cmd(&two).unwrap();
    assert!(peek(&app).title.contains("second"));
    assert_eq!(app.location().unwrap().line, 5);
    app.cmd("testing.toggleInlineTestOutput").unwrap();
    app.cmd(&one).unwrap();
    assert!(peek(&app).title.contains("first"));
    assert!(app.cmd(&format!("{one}:0")).is_err());
    failure(&mut app, false);
    assert!(app.cmd(&one).is_err());
    let current = ui.tests.get_untracked()[0].peek.clone().unwrap();
    assert_ne!(one, current);
    app.cmd(&current).unwrap();
    app.cmd("testing.clearTestResults").unwrap();
    assert!(app.cmd(&current).is_err());
    assert!(ui.tests.get_untracked().iter().all(|r| r.peek.is_none()));
}

#[test]
fn switching_between_marker_and_test_replaces_one_reservation_in_the_active_pane() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = App::setup_test_peek(&win, dir.path());
    let token = peek(&app).token;
    let path = app.tabs.current().unwrap().path.clone().unwrap();
    app.jobs.problems.push(devet_tasks::matcher::Problem {
        path,
        line: 2,
        column: 5,
        severity: 1,
        message: "task diagnostic".into(),
    });
    app.refresh_problems();
    app.cmd("nextProblem").unwrap();
    assert!(app.jobs.test_editor.peek.is_none());
    assert!(!app.resize_test_peek(token, 12));
    let marker = app.ui.marker[0].data.get_untracked().unwrap();
    let (doc, ed) = app.active().unwrap();
    assert!(ed.zone_rows(doc, Preview::Test as u64).is_none());
    assert_eq!(
        ed.row_count(doc),
        doc.line_count() + ed.zone_rows(doc, Preview::Marker as u64).unwrap().len()
    );
    app.cmd("testing.nextTestFailure").unwrap();
    assert!(app.ui.marker[0].data.get_untracked().is_none());
    assert!(
        app.cmd(&format!("problemPeek:{}:close", marker.token))
            .is_err()
    );
    let (doc, ed) = app.active().unwrap();
    assert!(ed.zone_rows(doc, Preview::Marker as u64).is_none());
    assert_eq!(
        ed.row_count(doc),
        doc.line_count() + ed.zone_rows(doc, Preview::Test as u64).unwrap().len()
    );
    app.cmd("split").unwrap();
    assert!(app.jobs.test_editor.peek.is_none());
    assert!(!app.active().unwrap().1.has_view_zones());
    assert!(!app.peer_editor().unwrap().1.has_view_zones());
    app.cmd("testing.nextTestFailure").unwrap();
    assert!(app.ui.test_peek[1].data.get_untracked().is_some());
    app.focus_pane(false);
    assert!(app.jobs.test_editor.peek.is_none());
    assert!(!app.active().unwrap().1.has_view_zones());
    assert!(!app.peer_editor().unwrap().1.has_view_zones());
    assert_eq!(app.tabs.current().unwrap().text, SOURCE);
}
