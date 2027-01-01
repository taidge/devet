use super::*;
use std::fs;
const SESSION: u64 = 410;

impl App {
    pub(in crate::app) fn setup_definition_test(win: &WindowApp, dir: &Path) -> Self {
        let root = dunce::canonicalize(dir).unwrap();
        let path = root.join("main.rs");
        fs::write(&path, "alpha beta\nlast_line\n").unwrap();
        let mut app = create(win, &root);
        app.bounds = Rect {
            x: 40.,
            y: 70.,
            width: 860.,
            height: 504.,
        };
        app.open(path, Some((1, 1))).unwrap();
        let mut server = controlled(&root, SESSION);
        server.navigation.definition = true;
        server.can_pull = false;
        server.inter_file = false;
        app.services.servers.insert("rust".into(), server);
        app.services.enabled = true;
        app.sync_documents();
        app.render(true);
        app
    }

    pub(in crate::app) fn definition_requested(&self) -> Option<u64> {
        self.services.definition.as_ref().map(|q| q.request)
    }
}

fn point(app: &App, cell: usize) -> (f64, f64) {
    (
        app.bounds.x + viewport::x(cell) + 1.,
        app.bounds.y + viewport::TOP + 5.,
    )
}
fn location(path: &Path, from: usize, to: usize) -> Value {
    json!({"uri":Url::from_file_path(path).unwrap().as_str(),"range":{
        "start":{"line":0,"character":from},"end":{"line":0,"character":to}
    }})
}
fn reply(app: &mut App, token: u64, value: Value) {
    app.language_event(
        SESSION,
        Event::Reply {
            token,
            result: Ok(value),
        },
    );
}

#[test]
fn lookup_coalesces_motion_ignores_late_replies_and_keeps_completion_independent() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_definition_test(&win, tmp.path());
    let start = app.location().unwrap();
    app.suggest(false);
    let completion = app.services.pending.as_ref().unwrap().token;
    assert!(app.definition_move(false, point(&app, 0)));
    let alpha = app.definition_requested().unwrap();
    assert!(app.definition_move(false, point(&app, 3)));
    assert_eq!(app.definition_requested(), Some(alpha));
    assert!(app.definition_move(false, point(&app, 6)));
    let beta = app.definition_requested().unwrap();
    assert_ne!(alpha, beta);
    reply(&mut app, alpha, location(&start.path, 6, 10));
    let view = app.ui.viewport;
    assert!(view.painted_definition().is_empty());
    assert!(!view.hover.visible());
    reply(&mut app, beta, location(&start.path, 0, 5));
    assert_eq!(view.painted_definition(), vec![(1, 6, 10)]);
    assert!(view.hover.visible());
    assert_eq!(app.location().unwrap(), start);
    assert_eq!(app.services.pending.as_ref().unwrap().token, completion);
    assert!(app.cancel_definition());
    assert!(view.painted_definition().is_empty() && !view.hover.visible());
    assert!(!app.definition_move(false, point(&app, 5)));
    assert!(!app.definition_move(false, point(&app, 12)));
}

#[test]
fn keyboard_preview_stays_bound_to_caret_capability_and_live_document() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_definition_test(&win, tmp.path());
    let path = app.location().unwrap().path;
    let view = app.ui.viewport;
    let command = "editor.action.showDefinitionPreviewHover";
    app.cmd(command).unwrap();
    assert!(app.keyboard_definition());
    let token = app.definition_requested().unwrap();
    let targets = json!([location(&path, 0, 5), location(&path, 6, 10)]);
    reply(&mut app, token, targets.clone());
    assert!(view.hover.visible());
    assert_eq!(view.painted_definition(), vec![(1, 0, 5)]);
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 1, 2, false);
    app.render(false);
    assert!(!app.keyboard_definition());
    assert!(view.painted_definition().is_empty() && !view.hover.visible());
    app.cmd(command).unwrap();
    let token = app.definition_requested().unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "X");
    app.edited();
    reply(&mut app, token, targets);
    assert!(app.definition_requested().is_none() && !view.hover.visible());
    app.services
        .servers
        .get_mut("rust")
        .unwrap()
        .navigation
        .definition = false;
    assert!(app.cmd(command).is_err());
    assert!(!app.definition_move(false, point(&app, 2)));
}

#[test]
fn async_definition_source_never_opens_the_target_and_late_reads_are_inert() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_definition_test(&win, tmp.path());
    let path = app.root.join("other.rs");
    fs::write(&path, "value").unwrap();
    let view = app.ui.viewport;
    let origin = app.location().unwrap();
    assert!(app.definition_move(false, point(&app, 1)));
    let token = app.definition_requested().unwrap();
    reply(&mut app, token, location(&path, 0, 5));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(6);
    while !view.hover.visible() && std::time::Instant::now() < until {
        app.poll();
        thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(view.hover.visible());
    assert_eq!(app.tabs.docs.len(), 1);
    assert_eq!(app.location().unwrap(), origin);
    app.cancel_definition();
    assert!(app.definition_move(false, point(&app, 6)));
    let current = app.definition_requested().unwrap();
    app.definition_source(token, Ok("stale".into()));
    assert!(!view.hover.visible());
    reply(&mut app, current, location(&path, 0, 5));
    app.definition_source(current, Err("missing".into()));
    assert!(view.painted_definition().is_empty());
    app.cancel_definition();
}

#[test]
fn modifier_click_uses_the_indicated_glyph_without_replacing_the_users_caret() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_definition_test(&win, tmp.path());
    let config = app.root.join(".vscode");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("settings.json"), r#"{"[rust]":{"editor.multiCursorModifier":"ctrlCmd","editor.definitionLinkOpensInPeek":true}}"#).unwrap();
    app.reload_editor_settings();
    assert!(app.multi_cursor_ctrl(false) && !app.multi_cursor_ctrl(true));
    let from = app.location().unwrap();
    let p = (
        app.bounds.x + viewport::x(3) + 1.,
        app.bounds.y + viewport::TOP + viewport::LINE + 1.,
    );
    assert!(app.definition_click(p, false));
    assert_eq!(app.pending_definition(), Some(((2, 4), false)));
    assert_eq!(app.location().unwrap(), from);
    let token = app.services.pending.as_ref().unwrap().token;
    reply(&mut app, token, location(&from.path, 6, 10));
    assert_eq!(app.location().unwrap(), from);
    assert!(app.reference_visible());
    let card = app.ui.references[0].data.get_untracked().unwrap();
    assert_eq!(card.frame.bounds.y, viewport::TOP + 2. * viewport::LINE);
    app.close_reference();
    assert!(app.definition_click(p, true));
    let token = app.services.pending.as_ref().unwrap().token;
    reply(&mut app, token, location(&from.path, 6, 10));
    assert!(app.panes.right && !app.reference_visible());
    assert_eq!(app.location().unwrap().column, 7);
    let (doc, ed) = app.peer_editor().unwrap();
    assert_eq!(ed.cursor(doc), (1, 1));
}

#[test]
fn mirrored_panes_keep_the_decoration_local_and_scroll_retires_the_lookup() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_definition_test(&win, tmp.path());
    app.cmd("split").unwrap();
    app.panes.bounds = Rect {
        x: 940.,
        y: 70.,
        width: 860.,
        height: 504.,
    };
    app.render(false);
    let r = app.panes.bounds;
    let peer = (r.x + viewport::x(1) + 1., r.y + viewport::TOP + 4.);
    let origin = app.location().unwrap();
    assert!(app.definition_move(true, peer));
    let token = app.definition_requested().unwrap();
    reply(&mut app, token, location(&origin.path, 6, 10));
    assert!(app.ui.peer.hover.visible());
    assert!(app.ui.viewport.painted_definition().is_empty());
    assert_eq!(app.ui.peer.painted_definition(), vec![(1, 0, 5)]);
    assert_eq!(app.location().unwrap(), origin);
    app.peer_editor().unwrap().1.left = 2;
    app.validate_definition();
    assert!(app.definition_requested().is_none());
    assert!(!app.ui.peer.hover.visible());
    app.render(false);
    assert!(app.ui.peer.painted_definition().is_empty());
}

#[test]
fn unsaved_target_beats_disk_and_a_new_session_cannot_finish_an_old_request() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::setup_definition_test(&win, tmp.path());
    let path = app.root.join("in-memory.rs");
    let main = app.location().unwrap().path;
    let id = app.tabs.open(path.clone(), "source".into());
    app.show(None);
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "unsaved ");
    app.edited();
    app.open(main, Some((1, 1))).unwrap();
    assert!(!path.exists());
    app.cmd("editor.action.showDefinitionPreviewHover").unwrap();
    let token = app.definition_requested().unwrap();
    let target = location(&path, 0, 7);
    assert!(!app.definition_reply(SESSION + 1, token, &Ok(target.clone())));
    assert!(app.services.definition.as_ref().unwrap().pending);
    reply(&mut app, token, target);
    assert!(app.ui.viewport.hover.visible());
    assert_eq!(
        app.services
            .definition
            .as_ref()
            .unwrap()
            .target_doc
            .unwrap()
            .0,
        id
    );
    app.services.servers.get_mut("rust").unwrap().id += 1;
    app.render(false);
    assert!(!app.ui.viewport.hover.visible());
    assert!(app.ui.viewport.painted_definition().is_empty());
    assert!(app.definition_requested().is_none());
}
