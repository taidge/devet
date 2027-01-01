use super::*;
use wingy::keyboard::{Key, ModifiersState as Mods, NamedKey as K};
fn fixture(win: &WindowApp, root: &Path) -> App {
    let mut app = create(win, root);
    let path = root.join("shapes.rs");
    std::fs::write(&path,"mod shapes {\n    fn zebra() {\n        let a = 3;\n    }\n    fn alpha() {\n        let b = 2;\n    }\n}\n").unwrap();
    app.open(path, Some((3, 10))).unwrap();
    app.cmd("outlineFocus").unwrap();
    app
}
fn input(app: &mut App, query: &str) {
    set(app.ui.outline.query, query.into());
    app.act(Action::FieldChanged(Focus::Outline)).unwrap();
}
fn key(app: &mut App, key: K, mods: Mods) {
    let cmd = native::outline_key(&Key::Named(key), mods).unwrap();
    app.act(Action::Cmd(cmd.into())).unwrap();
}
fn rows(app: &App) -> Vec<OutlineRow> {
    app.ui.outline.rows.get_untracked()
}

#[test]
fn query_expands_hidden_paths_and_restores_state_after_edit_and_tab_change() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, tmp.path());
    let before = app.location().unwrap();
    assert_eq!(rows(&app).len(), 3);
    assert!(rows(&app)[1].current);
    assert!(app.outline.local);
    let stale = rows(&app)[2].clone();
    key(&mut app, K::ArrowLeft, Mods::ALT);
    assert_eq!(rows(&app).len(), 1);
    input(&mut app, "aph");
    let result = rows(&app);
    assert_eq!(result.len(), 2);
    assert!(result[1].name.contains("alpha") && result[1].matched && result[1].active);
    assert_eq!(app.location().unwrap(), before);
    assert!(
        app.act(Action::Outline(stale.epoch, stale.index, "open"))
            .is_err()
    );
    app.cmd("outlineFuzzy").unwrap();
    assert!(rows(&app).is_empty());
    key(&mut app, K::Escape, Mods::empty());
    assert_eq!(rows(&app).len(), 1);
    let old = rows(&app)[0].clone();
    let (doc, ed) = app.active().unwrap();
    ed.jump(doc, 1, 1, false);
    ed.insert(doc, "// unrelated comment\n");
    app.edited();
    assert_eq!(rows(&app).len(), 1);
    assert_eq!(rows(&app)[0].line, 2);
    assert!(
        app.act(Action::Outline(old.epoch, old.index, "toggle"))
            .is_err()
    );
    let id = app.tabs.active.unwrap();
    app.tabs.new_file();
    app.show(None);
    assert!(rows(&app).is_empty());
    app.act(Action::Select(id)).unwrap();
    assert_eq!(rows(&app).len(), 1);
    app.cmd("outlineFollow").unwrap();
    app.show(Some((7, 10)));
    let result = rows(&app);
    assert!(result[2].active && result[2].current && result[2].name.contains("alpha"));
    app.cmd("outlineName").unwrap();
    assert!(rows(&app)[1].active);
    app.cmd("outlineFilter").unwrap();
    input(&mut app, "fn ");
    key(&mut app, K::F3, Mods::empty());
    assert!(rows(&app)[2].active);
    key(&mut app, K::F3, Mods::SHIFT);
    assert!(rows(&app)[1].active);
}

#[test]
fn split_navigation_and_diagnostic_badges_track_the_right_buffer() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = fixture(&win, tmp.path());
    let source = app.tabs.active.unwrap();
    let file = tmp.path().join("shapes.rs");
    for (line, severity) in [(3, 2), (6, 1), (6, 2)] {
        app.jobs.problems.push(devet_tasks::matcher::Problem {
            path: file.clone(),
            line,
            column: 9,
            severity,
            message: "task marker".into(),
        });
    }
    app.refresh_problems();
    app.render(false);
    let r = rows(&app);
    assert_eq!((r[0].errors, r[0].warnings), (1, 2));
    assert_eq!((r[1].errors, r[1].warnings), (0, 1));
    assert_eq!((r[2].errors, r[2].warnings), (1, 1));
    app.cmd("split").unwrap();
    let other = tmp.path().join("other.rs");
    std::fs::write(&other, "fn other() {\n}\n").unwrap();
    app.open(other, None).unwrap();
    assert!(
        app.act(Action::Outline(r[1].epoch, r[1].index, "open"))
            .is_err()
    );
    app.focus_pane(false);
    app.cmd("outlineFocus").unwrap();
    key(&mut app, K::End, Mods::CONTROL);
    let saved = rows(&app)[2].clone();
    key(&mut app, K::Enter, Mods::CONTROL);
    assert!(app.panes.right);
    assert_eq!(
        (app.tabs.active, app.panes.other),
        (Some(source), Some(source))
    );
    assert_eq!(app.location().unwrap().line, 5);
    assert!(
        app.act(Action::Outline(saved.epoch, saved.index, "open"))
            .is_err()
    );
    app.focus_pane(false);
    assert_eq!(app.location().unwrap().line, 3);
    app.reset_jobs();
    app.render(false);
    assert!(rows(&app).iter().all(|r| r.errors + r.warnings == 0));
}

#[test]
fn untracked_document_can_jump_across_outline_pages() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = create(&win, tmp.path());
    app.tabs.new_file();
    app.show(None);
    let (doc, ed) = app.active().unwrap();
    let body = (0..PAGE + 4)
        .map(|i| format!("fn item{i}() {{\n    println!();\n}}\n"))
        .collect::<String>();
    ed.insert(doc, &body);
    app.edited();
    app.cmd("outlineFocus").unwrap();
    let page = rows(&app).pop().unwrap();
    assert_eq!(page.kind, 100);
    app.act(Action::Outline(page.epoch, page.index, "page"))
        .unwrap();
    assert_eq!(rows(&app).len(), 5);
    key(&mut app, K::End, Mods::CONTROL);
    key(&mut app, K::Enter, Mods::empty());
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(doc), (3 * (PAGE + 3) + 1, 1));
    assert!(doc.path.is_none());
}

#[test]
fn explorer_mounts_both_trees_and_handles_real_control_events() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    win.renderer().set_viewport(1280, 800, 1.).unwrap();
    let mut app = fixture(&win, tmp.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let ui = app.ui.outline;
    let (tx, rx) = mpsc::channel();
    for node in [ui.node, ui.list, app.ui.code] {
        let tx = tx.clone();
        app.scope
            .request(Query::Bounds(node.get_untracked().unwrap()), move |r| {
                if let Ok(QueryValue::Bounds(rect)) = r {
                    let _ = tx.send(rect);
                }
            })
            .unwrap();
    }
    settle();
    let input = rx.try_recv().unwrap();
    let list = rx.try_recv().unwrap();
    let code = rx.try_recv().unwrap();
    eprintln!("Explorer outline: search {input:?} list {list:?} editor {code:?}");
    assert!(list.width > 210. && list.height > 100. && input.width > 55. && input.height > 20.);
    assert!(list.y >= input.y + input.height && list.x + list.width <= code.x + 1.);
    let click = |app: &mut App, name: &str| {
        let node = {
            let tree = win.app().tree();
            let mut queue = tree.roots().to_vec();
            let mut found = None;
            while let Some(i) = queue.pop() {
                let n = tree.node(i).unwrap();
                if n.descriptor.view().name.as_deref() == Some(name) {
                    found = Some(i);
                    break;
                }
                queue.extend_from_slice(&n.children);
            }
            found.unwrap_or_else(|| panic!("Missing control {name}"))
        };
        win.app()
            .dispatch(node, glory::render::Event::Activate)
            .unwrap();
        app.poll();
        settle();
    };
    click(&mut app, "Collapse mod shapes {");
    assert_eq!(rows(&app).len(), 1);
    click(&mut app, "Expand mod shapes {");
    click(&mut app, "Cycle symbol sort order");
    assert!(rows(&app)[1].name.contains("alpha"));
    click(&mut app, "Open fn alpha() { to the side");
    assert_eq!(app.location().unwrap().line, 5);
    assert!(app.panes.other.is_some());
}

pub(in crate::app) fn verify_live(app: &mut App) {
    let original = app.location().unwrap();
    app.cmd("outlineFocus").unwrap();
    assert!(!app.outline.local);
    input(app, "area");
    let r = rows(app);
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(r[0].name == "measures" && r[0].expanded);
    assert!(r[1].name == "area" && r[1].active && r[1].matched && r[1].depth == 1);
    key(app, K::Enter, Mods::empty());
    let (doc, ed) = app.active().unwrap();
    assert_eq!(ed.head, doc.text.rfind("area").unwrap());
    app.cmd("back").unwrap();
    assert_eq!(app.location().unwrap(), original);
    app.cmd("outlineClear").unwrap();
    app.cmd("outlineToggle").unwrap();
    eprintln!("Verified rust-analyzer Explorer outline, parent path, symbol target and Back");
}
