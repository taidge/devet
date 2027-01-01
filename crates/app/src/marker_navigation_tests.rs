use super::*;
use std::fs;

fn project(win: &WindowApp) -> (tempfile::TempDir, App, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let one = root.join("alpha.txt");
    let two = root.join("beta.txt");
    fs::write(&one, "α🦀 sample\nsecond line\nthird line\n").unwrap();
    fs::write(&two, "more\ntext\n").unwrap();
    let mut app = create(win, &root);
    app.bounds = Rect {
        x: 30.,
        y: 72.,
        width: 840.,
        height: 470.,
    };
    app.open(one.clone(), Some((1, 5))).unwrap();
    (temp, app, one, two)
}
fn issue(path: &Path, line: usize, col: usize, severity: u8, message: &str) -> Issue {
    Issue {
        at: Location {
            path: path.to_owned(),
            line,
            column: col,
        },
        end: (line, col + 2),
        severity,
        source: "Checker".into(),
        code: message.into(),
        message: message.into(),
        related: vec![],
    }
}
fn inject(app: &mut App, rows: Vec<Issue>) {
    app.problems.rows = rows;
    app.filter_problems(None, false);
}
fn card(app: &App) -> Marker {
    app.ui.marker[app.panes.right as usize]
        .data
        .get_untracked()
        .expect("active preview")
}
fn invoke(app: &mut App, card: &Marker, op: &str) -> Result<(), String> {
    app.act(Action::Cmd(format!("problemPeek:{}:{op}", card.token)))
}

#[test]
fn scope_sort_and_duplicate_ranges_cycle_without_skipping_rows() {
    let win = WindowApp::new();
    let (_tmp, mut app, a, b) = project(&win);
    inject(
        &mut app,
        vec![
            issue(&b, 2, 1, 1, "other"),
            issue(&a, 1, 5, 2, "warning"),
            issue(&a, 2, 1, 1, "later"),
            issue(&a, 1, 5, 1, "one"),
            issue(&a, 1, 5, 1, "two"),
            issue(&a, 1, 5, 4, "hint"),
        ],
    );
    app.cmd("editor.action.marker.next").unwrap();
    let first = card(&app);
    assert_eq!(
        (first.title.as_str(), first.message.as_str()),
        ("Error · 1 of 4", "one")
    );
    invoke(&mut app, &first, "next").unwrap();
    assert_eq!(card(&app).message, "two");
    assert!(invoke(&mut app, &first, "close").is_err());
    app.cmd("editor.action.marker.next").unwrap();
    assert_eq!(card(&app).message, "later");
    app.cmd("editor.action.marker.next").unwrap();
    assert_eq!(card(&app).message, "warning");
    app.cmd("editor.action.marker.next").unwrap();
    app.cmd("editor.action.marker.prev").unwrap();
    assert_eq!(card(&app).message, "warning");
    assert_eq!(app.tabs.current().unwrap().path.as_ref(), Some(&a));
    app.cmd("closeMarkersNavigation").unwrap();
    assert!(!app.close_marker());
    app.problems.filter.by_position = true;
    app.filter_problems(None, false);
    app.cmd("editor.action.marker.nextInFiles").unwrap();
    assert_eq!(card(&app).title, "Error · 1 of 5");
    app.cmd("editor.action.marker.prevInFiles").unwrap();
    assert_eq!(card(&app).message, "other");
    assert_eq!(app.location().unwrap().path, b);
    let shown = card(&app);
    invoke(&mut app, &shown, "panel").unwrap();
    assert!(
        app.ui
            .marker
            .iter()
            .all(|p| p.data.get_untracked().is_none())
    );
    assert_eq!(app.focus, Focus::Problems);
    assert!(
        app.ui
            .tools
            .problems
            .detail
            .get_untracked()
            .contains("other")
    );
}

#[test]
fn stale_reports_cannot_open_replaced_links_or_invoke_old_fixes() {
    let win = WindowApp::new();
    let (_tmp, mut app, a, b) = project(&win);
    let mut d = issue(&a, 1, 5, 1, "wrong value");
    d.related.push((
        Location {
            path: b.clone(),
            line: 2,
            column: 2,
        },
        "definition".to_owned(),
    ));
    inject(&mut app, vec![d.clone()]);
    app.cmd("editor.action.marker.next").unwrap();
    let old = card(&app);
    assert_eq!(old.related[0].0, "beta.txt:2:2");
    d.message = "different diagnostic\nfull detail".into();
    inject(&mut app, vec![d.clone()]);
    assert!(invoke(&mut app, &old, "related:0").is_err());
    let current = card(&app);
    assert_eq!(current.message, d.message);
    assert!(!current.stale);
    inject(&mut app, vec![]);
    let expired = card(&app);
    assert!(expired.stale);
    for op in ["fix", "related:0", "panel"] {
        assert!(invoke(&mut app, &expired, op).is_err());
    }
    inject(&mut app, vec![d]);
    let live = card(&app);
    invoke(&mut app, &live, "related:0").unwrap();
    assert_eq!(
        app.location().unwrap(),
        Location {
            path: b,
            line: 2,
            column: 2
        }
    );
    assert!(!app.close_marker());
}

#[test]
fn filtered_task_navigation_tracks_active_pane_and_expires_on_edit() {
    let win = WindowApp::new();
    let (_tmp, mut app, a, b) = project(&win);
    app.jobs.problems = vec![
        devet_tasks::matcher::Problem {
            path: a.clone(),
            line: 2,
            column: 2,
            severity: 1,
            message: "first".into(),
        },
        devet_tasks::matcher::Problem {
            path: a.clone(),
            line: 2,
            column: 2,
            severity: 1,
            message: "second".into(),
        },
        devet_tasks::matcher::Problem {
            path: b,
            line: 1,
            column: 1,
            severity: 2,
            message: "excluded".into(),
        },
    ];
    app.refresh_problems();
    app.problems.filter.warnings = false;
    app.filter_problems(None, false);
    app.cmd("nextProblem").unwrap();
    let first = card(&app);
    assert_eq!(first.message, "first");
    assert!(!first.can_fix);
    assert!(invoke(&mut app, &first, "fix").is_err());
    app.cmd("nextProblem").unwrap();
    assert_eq!(card(&app).message, "second");
    app.cmd("prevProblem").unwrap();
    assert_eq!(card(&app).message, "first");
    app.cmd("editor.action.marker.show").unwrap();
    let old = card(&app);
    let id = app.tabs.active.unwrap();
    app.tabs.reload(id, "changed\ntext".into());
    app.render(false);
    assert!(invoke(&mut app, &old, "next").is_err());
    assert!(!app.close_marker());
}

#[test]
fn workspace_settings_and_empty_word_ranges_use_utf16_columns() {
    let win = WindowApp::new();
    let (_tmp, mut app, a, _) = project(&win);
    fs::create_dir(app.root.join(".vscode")).unwrap();
    fs::write(
        app.root.join(".vscode/settings.json"),
        r#"{"problems.sortOrder":"position"}"#,
    )
    .unwrap();
    app.reload_editor_settings();
    assert!(app.problems.filter.by_position);
    let mut d = issue(&a, 1, 5, 2, "at word");
    d.end = (1, 5);
    app.open(a.clone(), Some((1, 8))).unwrap();
    inject(&mut app, vec![d, issue(&a, 2, 1, 1, "next")]);
    app.cmd("editor.action.marker.next").unwrap();
    assert_eq!(card(&app).title, "Warning · 1 of 2");
    assert_eq!(app.location().unwrap().column, 8);
    app.cmd("editor.action.marker.next").unwrap();
    assert_eq!(app.location().unwrap().line, 2);
    app.reset_problem_panel();
    assert!(!app.close_marker());
}

#[test]
fn zone_reserves_source_rows_and_remeasures_on_refresh_and_resize() {
    let win = WindowApp::new();
    let (_tmp, mut app, a, _) = project(&win);
    let anchor = app.ui.viewport.line_anchor(2).unwrap();
    let next = app.ui.viewport.line_anchor(3).unwrap();
    let before = app.tabs.current().unwrap().revision;
    let mut d = issue(&a, 2, 2, 1, "missing");
    inject(&mut app, vec![d.clone()]);
    app.preview_problem(0).unwrap();
    let first = card(&app);
    assert_eq!(first.bounds.y, next);
    assert_eq!(first.bounds.height, first.full_height);
    assert_eq!(app.ui.viewport.line_anchor(2), Some(anchor));
    assert_eq!(
        app.ui.viewport.line_anchor(3),
        Some(next + first.full_height)
    );
    assert!(app.over_preview((app.bounds.x + 2., app.bounds.y + next)));
    assert!(!app.over_preview((app.bounds.x + 2., app.bounds.y + next + first.full_height)));
    assert!(!app.over_preview((app.bounds.x + app.bounds.width - 2., app.bounds.y + next)));
    assert!(
        app.text_drop_point((app.bounds.x + viewport::x(0), app.bounds.y + next + 1.))
            .is_none()
    );
    d.message = "check the selected value\n".repeat(8);
    inject(&mut app, vec![d]);
    let revised = card(&app);
    assert!(revised.full_height > first.full_height);
    assert_eq!(
        app.ui.viewport.line_anchor(3),
        Some(next + revised.full_height)
    );
    app.bounds.width = 100.;
    app.render(false);
    assert!(app.ui.marker[0].data.get_untracked().is_none());
    assert_eq!(app.ui.viewport.line_anchor(3), Some(next));
    app.bounds.width = 840.;
    app.render(false);
    assert_eq!(card(&app).full_height, revised.full_height);
    assert!(app.close_marker());
    assert_eq!(app.ui.viewport.line_anchor(3), Some(next));
    let (doc, ed) = app.active().unwrap();
    assert_eq!(doc.revision, before);
    assert!(!doc.dirty());
    assert_eq!(ed.cursor(doc), (2, 2));
    assert!(!ed.has_view_zones());
    assert_eq!(ed.row_count(doc), doc.line_count());
}

#[test]
fn zone_scrolling_clips_the_card_without_moving_the_reader_or_the_anchor() {
    let win = WindowApp::new();
    let (_tmp, mut app, a, _) = project(&win);
    let id = app.tabs.active.unwrap();
    app.tabs.reload(id, &"same line\n".repeat(100));
    app.show(Some((1, 1)));
    app.bounds.height = viewport::TOP + viewport::LINE * 10.;
    let mut d = issue(&a, 40, 2, 1, "wrong");
    inject(&mut app, vec![d.clone()]);
    app.preview_problem(0).unwrap();
    let first = card(&app);
    assert_eq!(first.bounds.height, first.full_height);
    assert!(app.ui.viewport.line_anchor(40).is_some());
    let range = {
        let (doc, ed) = app.active().unwrap();
        ed.zone_rows(doc, Preview::Marker as u64).unwrap()
    };
    app.active().unwrap().1.top = range.start + 1;
    app.render(false);
    let clipped = card(&app);
    assert_eq!(clipped.offset, viewport::LINE);
    assert_eq!(clipped.bounds.y, viewport::TOP);
    assert_eq!(clipped.bounds.height, first.full_height - viewport::LINE);
    assert_eq!(app.ui.viewport.line_anchor(40), None);
    assert_eq!(
        app.ui.viewport.line_anchor(41),
        Some(viewport::TOP + clipped.bounds.height)
    );
    app.active().unwrap().1.top = range.end + 5;
    app.render(false);
    assert!(app.ui.marker[0].data.get_untracked().is_none());
    assert_eq!(app.ui.viewport.line_anchor(46), Some(viewport::TOP));
    d.message = "more lines\n".repeat(40);
    inject(&mut app, vec![d]);
    assert_eq!(app.ui.viewport.line_anchor(46), Some(viewport::TOP));
    assert!(app.ui.marker[0].data.get_untracked().is_none());
    assert!(app.close_marker());
    assert_eq!(app.ui.viewport.line_anchor(46), Some(viewport::TOP));
    assert_eq!(app.location().unwrap().line, 40);
}

#[test]
fn zone_is_retired_before_a_mirror_swap_tab_change_or_edit() {
    let win = WindowApp::new();
    let (_tmp, mut app, a, b) = project(&win);
    let id = app.tabs.active.unwrap();
    inject(&mut app, vec![issue(&a, 1, 5, 1, "here")]);
    app.preview_problem(0).unwrap();
    app.cmd("split").unwrap();
    assert!(!app.active().unwrap().1.has_view_zones());
    assert!(!app.peer_editor().unwrap().1.has_view_zones());
    app.preview_problem(0).unwrap();
    assert!(app.ui.marker[1].data.get_untracked().is_some());
    assert!(app.ui.marker[0].data.get_untracked().is_none());
    let next = app.ui.peer.line_anchor(2).unwrap();
    assert_eq!(
        app.ui.viewport.line_anchor(2),
        Some(next + card(&app).full_height)
    );
    app.focus_pane(false);
    assert!(!app.active().unwrap().1.has_view_zones());
    assert!(!app.peer_editor().unwrap().1.has_view_zones());
    assert_eq!(app.ui.peer.line_anchor(2), Some(next));
    app.cmd("join").unwrap();
    app.preview_problem(0).unwrap();
    app.open(b, None).unwrap();
    assert!(!app.editors[&id].has_view_zones());
    app.open(a, Some((1, 5))).unwrap();
    app.preview_problem(0).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "x");
    app.edited();
    assert!(!app.active().unwrap().1.has_view_zones());
    assert_eq!(app.ui.viewport.line_anchor(2), Some(next));
    assert!(!app.close_marker());
}
