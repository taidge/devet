use super::*;

// The tab occupies one UTF-16 unit and the crab occupies two. The starts of
// first() and second() are columns 9 and 18, independent of cell or byte width.
const SOURCE: &str = "fn demo() {\n\t/*🦀*/ first(); second();\n}\n";

fn sample(window: &WindowApp, root: &Path) -> (App, PathBuf) {
    let root = dunce::canonicalize(root).unwrap();
    let path = root.join("demo.rs");
    std::fs::write(&path, SOURCE).unwrap();
    let mut app = create(window, &root);
    app.open(path.clone(), Some((2, 9))).unwrap();
    let (doc, ed) = app.active().unwrap();
    assert!(doc.text[ed.head..].starts_with("first()"));
    app.cmd("debugInline").unwrap();
    app.toggle_inline(path.clone(), 2, 18).unwrap();
    (app, path)
}

fn columns(app: &App, path: &Path) -> Vec<(usize, usize)> {
    app.debug.settings.inline[path].keys().copied().collect()
}

#[test]
fn split_view_marks_hit_the_same_utf16_columns_without_touching_the_buffer() {
    use crate::viewport::InlineKind;

    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let (mut app, path) = sample(&win, tmp.path());
    app.cmd("split").unwrap();
    app.bounds = Rect {
        x: 0.,
        y: 0.,
        width: 560.,
        height: 320.,
    };
    app.panes.bounds = Rect {
        x: 560.,
        ..app.bounds
    };
    app.set_inline_enabled(path.clone(), 2, 18, false).unwrap();
    // Hiding adapter suggestions must keep real user breakpoints interactive.
    app.cmd("debugInlineCandidates").unwrap();
    for view in [app.ui.viewport, app.ui.peer] {
        for (column, kind) in [(9, InlineKind::Active), (18, InlineKind::Disabled)] {
            let (x, y) = view.painted_inline_point(2, column).unwrap();
            let mark = view.inline_point_at(x, y).unwrap();
            assert_eq!((mark.line, mark.column, mark.kind), (2, column, kind));
        }
    }
    let peer = app.ui.peer;
    let (x, y) = peer.painted_inline_point(2, 18).unwrap();
    app.press_inline(true, peer.inline_point_at(x, y).unwrap())
        .unwrap();
    assert!(!app.debug.settings.inline[&path][&(2, 18)].disabled);
    let active = peer.inline_point_at(x, y).unwrap();
    assert_eq!(active.kind, InlineKind::Active);
    app.press_inline(true, active).unwrap();
    assert_eq!(columns(&app, &path), [(2, 9)]);
    assert!(peer.painted_inline_point(2, 18).is_none());
    assert_eq!(app.tabs.current().unwrap().text, SOURCE);
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(doc), (2, 9));
}

#[test]
fn toggling_one_column_leaves_the_other_and_the_line_breakpoint_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, path) = sample(&window, tmp.path());
    assert!(app.debug.points.is_empty());
    assert!(app.toggle_inline(path.clone(), 2, 0).is_err());
    assert!(app.toggle_inline(path.clone(), 2, 5).is_err()); // inside the crab's surrogate pair
    assert!(app.toggle_inline(path.clone(), 2, 100).is_err());
    assert_eq!(columns(&app, &path), [(2, 9), (2, 18)]);
    // Default options are still real entries, even with no line breakpoints.
    let saved = app.saved_point_settings();
    assert_eq!(
        saved.iter().map(|p| p.column).collect::<Vec<_>>(),
        [Some(9), Some(18)]
    );
    app.cmd("debugBreak").unwrap();
    assert_eq!(app.debug.points[&path], [2]);
    let old_remove = Action::InlinePoint(
        app.debug.serial,
        path.clone(),
        2,
        18,
        app.debug.settings.inline[&path][&(2, 18)].clone(),
        None,
    );
    app.set_inline_enabled(path.clone(), 2, 18, false).unwrap();
    assert!(app.act(old_remove).is_err());
    assert!(app.debug.settings.inline[&path][&(2, 18)].disabled);
    assert!(!app.debug.settings.inline[&path][&(2, 9)].disabled);
    assert!(!app.debug.options(&path, 2).disabled);
    app.cmd("debugInline").unwrap();
    assert_eq!(columns(&app, &path), [(2, 18)]);
    assert!(app.set_inline_enabled(path.clone(), 2, 9, false).is_err());
    assert_eq!(app.debug.points[&path], [2]);
    app.cmd("debugMute").unwrap();
    app.set_inline_enabled(path.clone(), 2, 18, true).unwrap();
    assert!(!app.debug.muted);
    app.cmd("debugDisableAll").unwrap();
    assert!(app.debug.options(&path, 2).disabled);
    assert!(app.debug.settings.inline[&path][&(2, 18)].disabled);
    app.cmd("debugEnableAll").unwrap();
    assert!(!app.debug.options(&path, 2).disabled);
    assert_eq!(
        app.debug.settings.inline[&path][&(2, 18)],
        PointOptions::default()
    );
    app.cmd("debugBreak").unwrap();
    assert!(app.debug.points.is_empty());
    assert_eq!(columns(&app, &path), [(2, 18)]);
    app.cmd("debugClear").unwrap();
    assert!(app.debug.settings.is_empty());
    assert_eq!(app.tabs.current().unwrap().text, SOURCE);
}

#[test]
fn inline_only_anchors_follow_utf16_edits_newlines_undo_and_file_moves() {
    let tmp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, path) = sample(&window, tmp.path());
    app.set_inline_enabled(path.clone(), 2, 18, false).unwrap();
    let original = app.debug.settings.clone();
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 2, 17, false);
    assert!(doc.text[ed.head..].starts_with(" second()"));
    ed.insert(doc, "🧭");
    app.edited();
    assert_eq!(columns(&app, &path), [(2, 9), (2, 20)]);
    assert!(app.debug.settings.inline[&path][&(2, 20)].disabled);

    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 2, 17, false);
    ed.insert(doc, "\nΩ");
    app.edited();
    // Line 3 now begins with "Ω🧭 second()".
    assert_eq!(columns(&app, &path), [(2, 9), (3, 5)]);
    assert!(app.debug.settings.inline[&path][&(3, 5)].disabled);
    app.cmd("undo").unwrap();
    assert_eq!(columns(&app, &path), [(2, 9), (2, 20)]);
    app.cmd("undo").unwrap();
    assert_eq!(app.debug.settings, original);
    let moved = path.with_file_name("moved.rs");
    app.move_points(&path, &moved);
    assert!(!app.debug.settings.inline.contains_key(&path));
    assert_eq!(app.debug.settings.inline[&moved], original.inline[&path]);
    app.relocate_points(&moved, None);
    assert!(app.debug.settings.is_empty());
}

#[test]
fn same_line_trigger_chain_survives_storage_and_removal_uses_the_full_position() {
    let tmp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let (mut app, path) = sample(&window, tmp.path());
    app.cmd("debugBreak").unwrap();
    let at = |column| Some((path.clone(), 2, column));
    app.set_source_trigger(path.clone(), 2, Some(9), at(None))
        .unwrap();
    app.set_source_trigger(path.clone(), 2, Some(18), at(Some(9)))
        .unwrap();
    let line = app.debug.options(&path, 2).point_id;
    let first = &app.debug.settings.inline[&path][&(2, 9)];
    let second = &app.debug.settings.inline[&path][&(2, 18)];
    assert!(line != 0 && first.point_id != 0 && second.point_id != 0);
    assert_ne!(first.point_id, line);
    assert_ne!(second.point_id, first.point_id);
    assert_ne!(second.point_id, line);
    assert_eq!(first.triggered_by, Some(line));
    assert_eq!(second.triggered_by, Some(first.point_id));
    let linked = app.debug.settings.clone();
    assert!(
        app.set_source_trigger(path.clone(), 2, None, at(Some(18)))
            .is_err()
    );
    assert_eq!(app.debug.settings, linked);
    app.set_inline_enabled(path.clone(), 2, 9, false).unwrap();
    let store = devet_storage::Store::at(tmp.path().join("state"));
    app.store = Some(store.clone());
    app.remember_checked().unwrap();
    let next = WindowApp::new();
    let mut restored = create(&next, &app.root);
    restored.store = Some(store);
    restored.restore(false);
    assert_eq!(restored.debug.settings, app.debug.settings);
    assert_eq!(restored.debug.points[&path], [2]);
    restored.open(path.clone(), Some((2, 9))).unwrap();
    restored.toggle_inline(path.clone(), 2, 9).unwrap();
    assert_eq!(restored.debug.options(&path, 2).point_id, line);
    assert_eq!(columns(&restored, &path), [(2, 18)]);
    let remaining = &restored.debug.settings.inline[&path][&(2, 18)];
    assert!(remaining.disabled && remaining.triggered_by.is_none());
}

/// Start a fresh session with only the column breakpoint. The second call
/// must finish without a stop after this specific column has been disabled.
pub(super) fn verify_real_inline(app: &mut App, source: &Path) {
    app.cmd("debugClear").unwrap();
    app.open(source.to_owned(), Some((4, 18))).unwrap();
    let (doc, ed) = app.active().unwrap();
    assert!(doc.text[ed.head..].starts_with("subtotal * 2"));
    app.cmd("debugInline").unwrap();
    assert!(app.debug.points.is_empty());
    assert_eq!(columns(app, source), [(4, 18)]);
    app.cmd("debugStart").unwrap();
    wait(app, "inline breakpoint in adjust", |s| {
        s.phase == Phase::Paused && selected(s).is_some()
    });
    let frame = selected(&app.debug.state).unwrap();
    assert_eq!(frame.line, 4, "{frame:?}");
    let actual = frame.column;
    wait(app, "verified column and first invocation", |s| {
        s.verified_inline
            .get(source)
            .is_some_and(|v| v.as_slice() == [(4, 18)])
            && s.variables
                .iter()
                .any(|v| v.name == "subtotal" && v.value.contains('5'))
    });
    let state = &app.debug.state;
    assert!(locate(&state.verified, source).is_empty());
    let stop = state.stop_id;
    eprintln!(
        "LLDB inline breakpoint verified 4:18 · paused at 4:{actual} · supportsBreakpointLocationsRequest={} · candidates={:?}",
        state.supports_breakpoint_locations,
        state.breakpoint_locations.get(source)
    );
    app.set_inline_enabled(source.to_owned(), 4, 18, false)
        .unwrap();
    wait(app, "remove disabled column from LLDB", |s| {
        s.verified_inline.get(source).is_none_or(Vec::is_empty)
    });
    app.cmd("debugStart").unwrap();
    wait(app, "second call skipped disabled column", |s| {
        s.phase == Phase::Ended || s.stop_id > stop
    });
    assert_eq!(app.debug.state.phase, Phase::Ended);
    assert!(app.debug.settings.inline[source][&(4, 18)].disabled);
}
