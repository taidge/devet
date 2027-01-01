use super::*;
use std::fs;

fn loc(path: &Path, line: usize) -> Value {
    json!({"uri":Url::from_file_path(path).unwrap().as_str(),"range":{
        "start":{"line":line,"character":0},"end":{"line":line,"character":4}}})
}

fn fixture(win: &WindowApp, dir: &Path) -> App {
    let root = dunce::canonicalize(dir).unwrap();
    let path = root.join("alpha.txt");
    fs::write(&path, "here goes\nhere too\nlast\n").unwrap();
    fs::write(root.join("beta.txt"), "into beta\n").unwrap();
    let mut app = create(win, &root);
    app.bounds = Rect {
        x: 40.,
        y: 70.,
        width: 860.,
        height: 504.,
    };
    app.open(path, Some((1, 1))).unwrap();
    app.services.reference_layout = Some((8, 620));
    app
}

impl App {
    pub(in crate::app) fn pending_definition(&self) -> Option<((usize, usize), bool)> {
        let Request::Lookup(lookup) = &self.services.pending.as_ref()?.request else {
            return None;
        };
        Some((lookup.at?, lookup.mode == Mode::Side))
    }

    pub(in crate::app) fn setup_reference_peek(win: &WindowApp, dir: &Path) -> Self {
        let mut app = fixture(win, dir);
        let a = app.root.join("alpha.txt");
        let b = app.root.join("beta.txt");
        app.reference_reply(
            Lookup::new(Kind::References, Mode::Peek, false),
            &json!([loc(&a, 0), loc(&b, 0), loc(&a, 1)]),
        )
        .unwrap();
        app
    }
}

fn card(app: &App) -> Card {
    app.ui.references[app.panes.right as usize]
        .data
        .get_untracked()
        .unwrap()
}

#[test]
fn preview_location_tree_does_not_navigate_until_requested_and_discards_late_reads() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_reference_peek(&win, tmp.path());
    let a = app.location().unwrap();
    let first = card(&app);
    assert_eq!(first.frame.bounds.y, viewport::TOP + viewport::LINE);
    assert!(
        app.reference_editor_model()
            .unwrap()
            .0
            .text
            .starts_with("here")
    );
    assert_eq!(first.rows.len(), 4);
    app.run_reference_command("referenceEnd").unwrap();
    app.cmd("referenceRight").unwrap();
    app.cmd("referenceRight").unwrap();
    let p = app.services.references.as_ref().unwrap();
    let ticket = p.read.load(Ordering::Acquire);
    assert_eq!(p.selected, 2);
    assert_eq!(app.location().unwrap(), a);
    assert_eq!(app.tabs.docs.len(), 1);
    let cmd = format!("referencePeek:{}:open", first.token);
    assert!(app.cmd(&cmd).is_err());
    app.cmd("referenceHome").unwrap();
    app.cmd("referenceRight").unwrap();
    app.reference_source(ticket, 2, Ok("late response".into()));
    assert!(
        app.reference_editor_model()
            .unwrap()
            .0
            .text
            .starts_with("here")
    );
    app.cmd("referenceDown").unwrap();
    assert!(card(&app).location.ends_with("alpha.txt:2:1"));
    app.cmd("openReference").unwrap();
    assert!(!app.reference_visible());
    assert_eq!(app.location().unwrap().line, 2);
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.selected(doc), "here");
    assert!(!ed.has_view_zones());
    app.back();
    assert_eq!(app.location().unwrap(), a);
}

#[test]
fn cross_file_reference_cycle_migrates_preview_and_side_open_keeps_source_pane() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_reference_peek(&win, tmp.path());
    let old = app.tabs.active.unwrap();
    app.cmd("goToPreviousReference").unwrap();
    assert!(app.location().unwrap().path.ends_with("beta.txt"));
    assert!(!app.editors[&old].has_view_zones());
    assert!(
        app.reference_editor_model()
            .unwrap()
            .0
            .text
            .starts_with("into")
    );
    app.cmd("goToNextReferenceFromEmbeddedEditor").unwrap();
    assert_eq!(app.tabs.active, Some(old));
    app.cmd("referenceEnd").unwrap();
    app.cmd("openReferenceToSide").unwrap();
    assert_eq!(app.tabs.active, Some(old));
    assert!(app.reference_visible());
    let (doc, ed) = app.peer_editor().unwrap();
    assert!(doc.path.as_ref().unwrap().ends_with("beta.txt"));
    assert!(!ed.has_view_zones());
    assert_eq!(ed.selected(doc), "into");
    app.cmd("closeReferenceSearchEditor").unwrap();
    assert!(!app.reference_visible());
}

#[test]
fn preview_reads_unsaved_targets_and_retires_on_anchor_edits() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = fixture(&win, tmp.path());
    let a = app.root.join("alpha.txt");
    let b = app.root.join("beta.txt");
    app.open(b.clone(), None).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "live");
    app.edited();
    app.open(a, Some((1, 1))).unwrap();
    app.reference_reply(Lookup::new(Kind::Type, Mode::Peek, false), &loc(&b, 0))
        .unwrap();
    assert!(
        app.reference_editor_model()
            .unwrap()
            .0
            .text
            .starts_with("live")
    );
    let token = card(&app).token;
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "X");
    app.edited();
    assert!(!app.reference_visible());
    assert!(!app.active().unwrap().1.has_view_zones());
    assert!(!app.resize_reference(token, Some(7), None));
}

#[test]
fn single_go_collapses_at_utf16_start_and_larger_result_sets_page_without_losing_locations() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = fixture(&win, tmp.path());
    let b = app.root.join("beta.txt");
    fs::write(&b, "🦀here\n").unwrap();
    let mut value = loc(&b, 0);
    value["range"]["start"]["character"] = json!(2);
    value["range"]["end"]["character"] = json!(6);
    app.reference_reply(Lookup::new(Kind::Declaration, Mode::Go, false), &value)
        .unwrap();
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.selected(doc), "");
    assert_eq!(ed.cursor(doc), (1, 3));
    assert!(!app.reference_visible());
    let a = app.root.join("many.txt");
    fs::write(&a, "many\n".repeat(PAGE + 3)).unwrap();
    app.open(a.clone(), Some((1, 1))).unwrap();
    let data = Value::Array((0..PAGE + 3).map(|i| loc(&a, i)).collect());
    app.reference_reply(Lookup::new(Kind::Implementation, Mode::Go, false), &data)
        .unwrap();
    let p = card(&app);
    assert!(p.next_page && !p.previous_page && p.rows.len() == PAGE);
    app.cmd(&format!("referencePeek:{}:pageNext", p.token))
        .unwrap();
    let last = card(&app);
    assert_eq!(last.rows.len(), 3);
    assert!(last.previous_page && !last.next_page);
    app.cmd("referenceEnd").unwrap();
    app.cmd("revealReference").unwrap();
    assert_eq!(app.location().unwrap().line, PAGE + 3);
    assert!(!app.reference_visible());
}

#[test]
fn preview_layout_restores_but_results_and_focus_do_not() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_reference_peek(&win, tmp.path());
    let store = devet_storage::Store::at(app.root.join("state"));
    app.store = Some(store.clone());
    let token = card(&app).token;
    assert!(app.resize_reference(token, Some(10), None));
    assert!(app.resize_reference(token, None, Some(0.51)));
    let layout = app.services.reference_layout.unwrap();
    assert_eq!(layout.0, 10);
    assert!((509..=511).contains(&layout.1));
    app.remember_checked().unwrap();
    let other = WindowApp::new();
    let mut restored = create(&other, &app.root);
    restored.store = Some(store);
    restored.restore(true);
    assert_eq!(restored.services.reference_layout, Some(layout));
    assert!(restored.services.references.is_none());
    assert!(!restored.reference_tree_focused());
}

fn results(app: &App) -> Value {
    let a = app.root.join("alpha.txt");
    let b = app.root.join("beta.txt");
    json!([loc(&b, 0), loc(&a, 1), loc(&a, 0), loc(&b, 0)])
}

fn settings(app: &mut App, data: Value) {
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), data.to_string()).unwrap();
    app.reload_editor_settings();
}

#[test]
fn goto_chains_follow_provider_first_then_sorted_order_and_retire_on_motion_or_edit() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = fixture(&win, tmp.path());
    settings(
        &mut app,
        json!({"editor.gotoLocation.multipleDefinitions":"goto"}),
    );
    let lookup = Lookup::new(Kind::Definition, Mode::Go, false);
    let data = results(&app);
    app.reference_reply(lookup, &data).unwrap();
    assert!(app.location().unwrap().path.ends_with("beta.txt"));
    assert_eq!(app.ui.status.get_untracked(), "Symbol 3 of 3, F12 for next");
    assert!(!app.reference_visible());
    assert!(!app.ui.viewport.painted_symbol().is_empty());
    app.cmd("editor.gotoNextSymbolFromResult").unwrap();
    assert!(app.location().unwrap().path.ends_with("alpha.txt"));
    assert_eq!(app.location().unwrap().line, 1);
    assert!(app.ui.viewport.painted_symbol().is_empty());
    app.cmd("editor.gotoNextSymbolFromResult").unwrap();
    assert_eq!(app.location().unwrap().line, 2);
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 2, 5, false);
    app.render(false);
    assert!(app.has_symbol_navigation(), "right boundary is inclusive");
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 2, 6, false);
    app.render(false);
    assert!(!app.has_symbol_navigation());
    assert!(!app.ui.status.get_untracked().starts_with("Symbol "));
    app.reference_reply(lookup, &data).unwrap();
    app.status("Newer status");
    app.cmd("editor.gotoNextSymbolFromResult.cancel").unwrap();
    assert!(!app.has_symbol_navigation());
    assert_eq!(app.ui.status.get_untracked(), "Newer status");
    app.reference_reply(lookup, &data).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "a");
    app.edited();
    assert!(!app.has_symbol_navigation());
    assert!(
        app.tabs.current().unwrap().text.starts_with("ainto beta"),
        "a jump must not leave the symbol selected"
    );
}

#[test]
fn goto_and_peek_reanchors_at_provider_first_while_explicit_peek_stays_at_origin() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = fixture(&win, tmp.path());
    settings(
        &mut app,
        json!({"editor.gotoLocation.multipleTypeDefinitions":"gotoAndPeek","editor.gotoLocation.multipleReferences":"goto"}),
    );
    let data = results(&app);
    let origin = app.location().unwrap();
    app.reference_reply(Lookup::new(Kind::Type, Mode::Peek, false), &data)
        .unwrap();
    assert_eq!(app.location().unwrap(), origin);
    assert!(card(&app).location.ends_with("beta.txt:1:1"));
    app.close_reference();
    app.reference_reply(Lookup::new(Kind::Type, Mode::Go, false), &data)
        .unwrap();
    assert!(app.location().unwrap().path.ends_with("beta.txt"));
    assert_eq!(card(&app).detail, "3 of 3 · 2 files");
    assert!(!app.has_symbol_navigation());
    assert!(app.ui.viewport.painted_symbol().is_empty());
    app.cmd("revealReference").unwrap();
    assert!(!app.reference_visible());
    app.open(origin.path.clone(), Some((1, 1))).unwrap();
    app.show_locations(&data, true, None).unwrap();
    assert_eq!(app.location().unwrap(), origin);
    assert_eq!(card(&app).title, "Locations");
    app.show_locations(&data, false, None).unwrap();
    assert!(app.has_symbol_navigation());
    assert!(!app.reference_visible());
    app.show_locations(&data, false, Some("peek")).unwrap();
    assert!(app.reference_visible());
    assert!(!app.has_symbol_navigation());
}

#[test]
fn side_goto_and_peek_attaches_to_destination_and_preserves_source() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = fixture(&win, tmp.path());
    settings(
        &mut app,
        json!({"editor.gotoLocation.multipleDefinitions":"gotoAndPeek"}),
    );
    let data = results(&app);
    app.reference_reply(Lookup::new(Kind::Definition, Mode::Side, false), &data)
        .unwrap();
    assert!(app.panes.right && app.reference_visible());
    assert!(app.location().unwrap().path.ends_with("beta.txt"));
    let (doc, ed) = app.peer_editor().unwrap();
    assert!(doc.path.as_ref().unwrap().ends_with("alpha.txt"));
    assert!(!ed.has_view_zones());
    app.close_reference();
    assert!(app.panes.right);
}

#[test]
fn compact_only_replaces_the_original_pair_for_one_valid_use() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = fixture(&win, tmp.path());
    let a = app.root.join("alpha.txt");
    let pair = json!([loc(&a, 0), loc(&a, 1)]);
    let lookup = Lookup::new(Kind::References, Mode::Go, false);
    for response in [
        None,
        Some(json!([])),
        Some(json!([{}])),
        Some(json!([loc(&a, 1), loc(&a, 1)])),
        Some(pair.clone()),
    ] {
        app.compact_reply(
            lookup,
            reference_model::parse(&pair).unwrap(),
            response.as_ref(),
        )
        .unwrap();
        assert_eq!(card(&app).detail, "1 of 2 · 1 file");
        app.close_reference();
    }
    app.compact_reply(
        lookup,
        reference_model::parse(&pair).unwrap(),
        Some(&json!([loc(&a, 1)])),
    )
    .unwrap();
    assert_eq!(app.location().unwrap().line, 2);
    assert!(!app.reference_visible());
}

#[test]
fn alternative_chain_rejects_recursion_across_responses_and_unknown_commands() {
    let lookup = Lookup::new(Kind::Definition, Mode::Go, false);
    let refs = lookup.alternative("editor.action.goToReferences").unwrap();
    assert!(refs.alternative("editor.action.revealDefinition").is_none());
    assert!(refs.alternative("editor.action.goToReferences").is_none());
    let peek = refs.alternative("editor.action.peekDefinition").unwrap();
    assert!(peek.alternative("editor.action.goToDeclaration").is_none());
    assert!(peek.alternative("editor.action.goToReferences").is_none());
    assert!(peek.alternative("gitPush").is_none());
    assert!(lookup.alternative("editor.action.goToReferences").is_some());
}

fn hidden_target(win: &WindowApp, dir: &Path) -> (App, u64, PathBuf) {
    let mut app = fixture(win, dir);
    let file = app.root.join("beta.txt");
    app.reference_reply(
        Lookup::new(Kind::Definition, Mode::Peek, false),
        &loc(&file, 0),
    )
    .unwrap();
    let ticket = app
        .services
        .references
        .as_ref()
        .unwrap()
        .read
        .load(Ordering::Acquire);
    assert_ne!(ticket, 0);
    app.cmd("togglePeekWidgetFocus").unwrap();
    assert!(app.reference_editing());
    assert!(app.reference_edit(|d, e| e.insert(d, "never")).is_none());
    assert_eq!(
        app.tabs.current().unwrap().text,
        "here goes\nhere too\nlast\n"
    );
    (app, ticket, file)
}

#[test]
fn preview_promotes_only_on_edit_without_stealing_focus_and_preserves_history() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ticket, path) = hidden_target(&win, tmp.path());
    let origin = app.location().unwrap();
    app.reference_source(ticket, 0, Ok(workspace::read(&path).unwrap()));
    let id = app.reference_editor_model().unwrap().0.id;
    app.reference_edit(|d, e| e.jump(d, 1, 5, false)).unwrap();
    assert!(app.tabs.find_path(&path).is_none());
    assert!(!app.editors.contains_key(&id));
    app.reference_edit(|d, e| e.insert(d, "!")).unwrap();
    assert_eq!(app.tabs.find_path(&path), Some(id));
    assert_eq!(app.location().unwrap(), origin);
    assert_eq!(app.tabs.docs.len(), 2);
    assert!(card(&app).location.starts_with("● "));
    assert_eq!(card(&app).rows[0].detail, "into! beta");
    assert_eq!(fs::read_to_string(&path).unwrap(), "into beta\n");
    app.cmd("undo").unwrap();
    assert_eq!(app.reference_editor_model().unwrap().0.text, "into beta\n");
    app.cmd("redo").unwrap();
    app.close_reference();
    assert_eq!(app.location().unwrap(), origin);
    app.open(path.clone(), None).unwrap();
    assert_eq!(app.tabs.current().unwrap().text, "into! beta\n");
    app.cmd("undo").unwrap();
    assert!(!app.tabs.current().unwrap().dirty());
    app.cmd("redo").unwrap();
    app.cmd("save").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "into! beta\n");
}

#[test]
fn same_file_tracks_anchor_utf16_and_each_range_while_sharing_undo() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_reference_peek(&win, tmp.path());
    app.cmd("togglePeekWidgetFocus").unwrap();
    app.reference_edit(|d, e| e.insert(d, "new\n🦀")).unwrap();
    let c = card(&app);
    assert!(c.location.ends_with("alpha.txt:2:3"));
    assert_eq!(c.rows[1].label, "2:3");
    assert_eq!(c.rows[2].label, "3:1");
    assert_eq!(c.rows[1].detail, "🦀here goes");
    assert_eq!(c.frame.bounds.y, viewport::TOP + 2. * viewport::LINE);
    let (doc, ed) = app.reference_editor_model().unwrap();
    assert_eq!(ed.cursor(doc), (2, 3));
    assert!(!ed.has_view_zones());
    assert_eq!(app.tabs.docs.len(), 1);
    app.cmd("undo").unwrap();
    assert!(card(&app).location.ends_with("alpha.txt:1:1"));
    assert_eq!(card(&app).rows[2].label, "2:1");
    app.cmd("redo").unwrap();
    app.cmd("openReference").unwrap();
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.selected(doc), "here");
    assert_eq!(ed.cursor(doc), (2, 3));
    app.cmd("undo").unwrap();
    assert_eq!(
        app.tabs.current().unwrap().text,
        "here goes\nhere too\nlast\n"
    );
}

#[test]
fn save_in_preview_uses_target_snapshot_and_protects_external_changes() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ticket, path) = hidden_target(&win, tmp.path());
    fs::write(&path, "\u{feff}into beta\r\n").unwrap();
    app.reference_source(ticket, 0, Ok(workspace::read(&path).unwrap()));
    app.reference_edit(|d, e| e.insert(d, "a")).unwrap();
    app.cmd("save").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}ainto beta\r\n");
    assert!(!card(&app).location.starts_with("● "));
    app.reference_edit(|d, e| e.insert(d, "b")).unwrap();
    fs::write(&path, "external\n").unwrap();
    assert!(app.save_reference_editor().is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "external\n");
    assert!(app.reference_editor_model().unwrap().0.dirty());
    assert_eq!(
        app.tabs.current().unwrap().text,
        "here goes\nhere too\nlast\n"
    );
}

#[test]
fn late_disk_result_cannot_overwrite_a_newly_opened_dirty_model() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ticket, path) = hidden_target(&win, tmp.path());
    let id = app.tabs.preview(path.clone(), "into beta\n".into());
    let id = app.tabs.adopt_preview(id).ok().unwrap();
    let d = app.tabs.docs.iter_mut().find(|d| d.id == id).unwrap();
    let e = app.editors.entry(id).or_default();
    e.insert(d, "live");
    app.reference_source(ticket, 0, Ok("stale disk version".into()));
    app.reference_source(ticket, 0, Err("duplicate".into()));
    let (doc, ed) = app.reference_editor_model().unwrap();
    assert_eq!(doc.id, id);
    assert_eq!(doc.text, "liveinto beta\n");
    assert_eq!(ed.cursor(doc), (1, 1));
    app.cmd("undo").unwrap();
    assert_eq!(app.reference_editor_model().unwrap().0.text, "into beta\n");
    assert_eq!(app.tabs.docs.len(), 2);
    app.close_reference();
    app.open(path, None).unwrap();
    app.cmd("redo").unwrap();
    assert_eq!(app.tabs.current().unwrap().text, "liveinto beta\n");
}

#[test]
fn preview_scroll_and_caret_are_independent_and_stable_peek_keeps_double_click_local() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = fixture(&win, tmp.path());
    let path = app.root.join("many.txt");
    fs::write(&path, "here\n".repeat(120)).unwrap();
    app.open(path.clone(), Some((2, 3))).unwrap();
    app.reference_reply(Lookup::new(Kind::Type, Mode::Peek, false), &loc(&path, 60))
        .unwrap();
    let r = app.reference_editor_rect().unwrap();
    assert!(app.over_reference_editor((r.x + 15., r.y + 4.)));
    assert!(!app.over_reference_editor((r.x + 15., r.y - 1.)));
    assert!(app.focus_reference_editor(true));
    let (doc, view) = app.reference_editor_model().unwrap();
    assert_eq!(view.cursor(doc), (61, 1));
    assert!(view.top > 45 && view.top <= 60);
    let before = view.top;
    app.reference_scroll(-7, 0);
    assert_eq!(app.reference_editor_model().unwrap().1.top, before - 7);
    assert_eq!(app.location().unwrap().line, 2);
    assert_eq!(app.location().unwrap().column, 3);
    app.editor_options.stable_peek = true;
    app.open_reference_cursor(false).unwrap();
    assert!(app.reference_editing());
    app.editor_options.stable_peek = false;
    app.open_reference_cursor(false).unwrap();
    assert!(!app.reference_visible());
    assert_eq!(app.location().unwrap().line, 61);
}

#[test]
fn malformed_target_has_no_editable_fallback_or_persistent_tab() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ticket, _) = hidden_target(&win, tmp.path());
    app.reference_source(ticket, 0, Ok("x".into()));
    assert!(card(&app).message.contains("range"));
    assert!(app.reference_editor_rect().is_none());
    assert!(
        app.reference_edit(|d, e| e.insert(d, "wrong buffer"))
            .is_none()
    );
    app.close_reference();
    assert_eq!(app.tabs.docs.len(), 1);
    assert!(!app.tabs.current().unwrap().dirty());
    assert!(!app.reference_editing());
}
