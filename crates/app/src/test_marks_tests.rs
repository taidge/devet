use super::*;
use crate::model::Tabs;
use devet_testing::decorations::{File, Mark, Subject};
use glory::render::{Event, NodeId, Query, QueryValue, Rect};

fn projection(doc: &Document, number: usize) -> Projection {
    let mark = Mark {
        ids: vec![2, 5],
        label: "2 tests: test_a, test_b".into(),
        state: Some(State::Failed),
        messages: vec![Subject { run: 7, case: 2 }],
        message: "断言失败，检查返回值".into(),
        ..Mark::default()
    };
    Projection {
        doc: doc.id,
        revision: doc.revision,
        generation: 42,
        file: Arc::new(File {
            lines: [(number, mark)].into(),
        }),
        gutter: true,
        inline: true,
    }
}

fn named(app: &glory::App, name: &str) -> NodeId {
    let tree = app.tree();
    let mut pending = tree.roots().to_vec();
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().name.as_deref() == Some(name) {
            return id;
        }
        pending.extend_from_slice(&node.children);
    }
    panic!("Missing {name}")
}

const RUN: &str = "Run Test · 2 tests: test_a, test_b";

#[test]
fn actions_keep_the_painted_generation_and_ignore_recycled_targets() {
    let app = glory::App::memory();
    let vp = Viewport::new(app.scope());
    vp.test_icons(app.scope().cage(Default::default()));
    let mut tabs = Tabs::default();
    tabs.open("file.rs".into(), "fn demo() {}".into());
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    let mut p = projection(doc, 1);
    vp.test_marks(Some(p.clone()));
    let draw = |ed: &mut Editor| vp.render(doc, ed, 640., 240., false, true, false);
    draw(&mut ed);
    let calls = app.scope().cage(Vec::new());
    app.mount(vp.widget_with(move |a| calls.revise(|v| v.push(a))))
        .unwrap();
    let run = named(&app, RUN);
    let peek = named(&app, "Peek Test Error · Line 1");
    let press_item = |id| app.dispatch(id, Event::Activate).unwrap();
    assert!(press_item(run) && press_item(peek));
    let suffix = format!("{}:{}:42:1", doc.id, doc.revision);
    assert!(
        calls.get_untracked()
            == [
                Action::Cmd(format!("testing.editor.run:{suffix}")),
                Action::Cmd(format!("testing.editor.peek:{suffix}")),
            ]
    );
    let (_, (px, py)) = vp.painted_test(1, false).unwrap();
    assert!(vp.test_at(px, py));
    p.generation += 1;
    vp.test_marks(Some(p.clone()));
    assert!(!vp.test_at(px, py));
    press_item(run);
    press_item(peek);
    assert_eq!(calls.get_untracked().len(), 2);
    draw(&mut ed);
    app.flush().unwrap();
    assert_ne!(named(&app, RUN), run);
    assert!(vp.painted_test(1, false).unwrap().0.ends_with(":43:1"));
    p.inline = false;
    vp.test_marks(Some(p.clone()));
    draw(&mut ed);
    assert!(vp.painted_test(1, false).is_some() && vp.painted_test(1, true).is_none());
    p.revision += 1;
    vp.test_marks(Some(p));
    draw(&mut ed);
    assert!(vp.painted_test(1, false).is_none());
    vp.clear();
    assert_eq!(vp.line_anchor(1), None);
}

#[test]
fn actual_button_bounds_leave_breakpoints_diagnostics_line_numbers_and_values_accessible() {
    use glory::apace::shell::WindowApp;
    let win = WindowApp::new();
    win.renderer().set_viewport(640, 240, 1.).unwrap();
    win.renderer().set_css(CSS);
    let app = win.app();
    let vp = Viewport::new(app.scope());
    let mut tabs = Tabs::default();
    tabs.open(
        "file.rs".into(),
        format!("{}fn demo() {{}}\n{}", "\n".repeat(99), "\n".repeat(15)),
    );
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    ed.top = 99;
    vp.test_marks(Some(projection(doc, 100)));
    vp.debug_marks(&[100], &[100], &[], &[], Some(100), None, true);
    vp.inline_values(Some(Arc::new(vec![devet_editor::debug_values::Inline {
        line: 100,
        text: "x = 21".into(),
        targets: vec![(0, 16)],
    }])));
    vp.mark(&[Diagnostic {
        line: 100,
        column: 1,
        end_line: 100,
        end_column: 3,
        severity: 1,
        message: "error".into(),
        source: "test".into(),
    }]);
    vp.render(doc, &mut ed, 640., 240., false, true, false);
    win.mount(vp.widget_with(|_| {})).unwrap();
    let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    for (inline, name) in [(false, RUN), (true, "Peek Test Error · Line 100")] {
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(named(app, name)), move |answer| {
                if let Ok(QueryValue::Bounds(rect)) = answer {
                    tx.send(rect).unwrap();
                }
            })
            .unwrap();
        settle();
        let rect: Rect = rx.try_recv().unwrap();
        let (_, (px, py)) = vp.painted_test(100, inline).unwrap();
        assert!((rect.x..rect.x + rect.width).contains(&px));
        assert!((rect.y..rect.y + rect.height).contains(&py));
        assert!(vp.test_at(px, py));
    }
    let y = vp.line_anchor(100).unwrap();
    for px in [8., 29.99, 44., 58., 66.] {
        assert!(!vp.test_at(px, y + 6.));
    }
    assert!(!vp.test_at(37., y + 18.));
    assert_eq!(vp.gutter_line(8., y + 6.), Some(100));
    let (_, point) = vp.painted_value(100).unwrap();
    assert_eq!(vp.inline_at(point), Some((100, 16)));
    assert!(!vp.test_at(point.0, point.1));
    let rows = vp.lines.get_untracked();
    let row = rows.iter().find(|r| r.number == 100).unwrap();
    assert!(row.debug.point && row.debug.current && !row.marks.is_empty());
    let (col, value) = row.value.as_ref().unwrap();
    assert!(row.tests.as_ref().unwrap().failure.as_ref().unwrap().col > col + value.width());
}

#[test]
fn wrapped_failure_uses_only_the_last_segment_and_skips_virtual_rows() {
    let app = glory::App::memory();
    let vp = Viewport::new(app.scope());
    let mut tabs = Tabs::default();
    tabs.open("file.rs".into(), "abcdefghijAB\nnext".into());
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    ed.set_lens_lines(doc, Some(Arc::new(vec![0])));
    ed.set_wrap(doc, Some(10));
    vp.test_marks(Some(projection(doc, 1)));
    vp.render(doc, &mut ed, x(10) + 12.5, 240., false, true, false);
    assert!(vp.is_lens(TOP) && !vp.test_at(37., TOP + 10.));
    assert_eq!(vp.line_anchor(1), Some(TOP + LINE));
    assert!(vp.test_at(37., TOP + LINE + 10.));
    assert!(!vp.test_at(37., TOP + 2. * LINE + 10.));
    let rows = vp.lines.get_untracked();
    assert!(rows[1].tests.as_ref().unwrap().failure.is_none());
    let error = rows[2].tests.as_ref().unwrap().failure.as_ref().unwrap();
    assert!(error.text.ends_with('…') && error.col + error.cells <= 10);
    ed.set_wrap(doc, None);
    vp.render(doc, &mut ed, x(10) + 12.5, 240., false, true, false);
    assert!(vp.painted_test(1, true).is_none());
}

#[test]
fn pinned_declaration_replaces_a_lens_without_showing_an_inline_failure() {
    let app = glory::App::memory();
    let vp = Viewport::new(app.scope());
    let mut tabs = Tabs::default();
    tabs.open(
        "file.rs".into(),
        format!(
            "mod m {{\n    fn f() {{\n{}    }}\n}}",
            "        call();\n".repeat(20)
        ),
    );
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    ed.set_lens_lines(doc, Some(Arc::new(vec![1])));
    ed.top = 1;
    vp.test_marks(Some(projection(doc, 1)));
    vp.render(doc, &mut ed, 640., 240., false, true, false);
    assert_eq!(vp.pinned(TOP), Some(0));
    assert_eq!(vp.line_anchor(1), Some(TOP));
    assert!(vp.test_at(37., TOP + 10.));
    assert!(vp.painted_test(1, true).is_none());
    vp.scopes(false, None);
    vp.render(doc, &mut ed, 640., 240., false, true, false);
    assert!(vp.is_lens(TOP));
    assert!(!vp.test_at(37., TOP + 10.));
    assert_eq!(vp.line_anchor(1), None);
}

#[test]
fn folding_never_promotes_a_hidden_test_or_obscures_the_fold_summary() {
    let app = glory::App::memory();
    let vp = Viewport::new(app.scope());
    let mut tabs = Tabs::default();
    tabs.open(
        "test.rs".into(),
        "start\nfn f() {\n  a\n  b\n}\ntail".into(),
    );
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    ed.top = 1;
    assert!(fold_hit(doc, &mut ed, 66., TOP));
    let mut p = projection(doc, 2);
    let mut other = projection(doc, 3);
    Arc::make_mut(&mut p.file)
        .lines
        .append(&mut Arc::make_mut(&mut other.file).lines);
    vp.test_marks(Some(p));
    vp.render(doc, &mut ed, 640., 240., false, true, false);
    assert!(vp.painted_test(2, false).is_some());
    assert!(vp.painted_test(2, true).is_none());
    assert!(vp.line_anchor(3).is_none() && vp.painted_test(3, false).is_none());
}

#[test]
fn status_changes_preserve_registered_actions_and_theme_ink() {
    let settings =
        serde_json::json!({"workbench.colorCustomizations":{"testing.iconFailed":"#123456"}});
    let theme = Theme::read(settings.as_object().unwrap());
    assert_eq!(glyph(None, false, &theme).0, "testing-run-icon");
    assert_eq!(glyph(None, true, &theme).0, "testing-run-all-icon");
    assert_eq!(
        glyph(Some(State::Failed), false, &theme).2,
        [0x12, 0x34, 0x56, 255]
    );
    for state in [
        State::Passed,
        State::Failed,
        State::Skipped,
        State::Cancelled,
        State::Errored,
        State::Running,
        State::Queued,
    ] {
        let (icon, fallback, _) = glyph(Some(state), false, &theme);
        assert!(
            devet_config::theme::extensions::product::registered(icon),
            "{icon}"
        );
        assert!(!fallback.is_empty());
    }
}
