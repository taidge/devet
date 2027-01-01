use super::*;
use glory::render::{CheckMode, Event, Props};
use serde_json::json;
use wingy::keyboard::{Key, NamedKey as K};

fn open_review(app: &mut App, count: usize) {
    let path = app.root.join("sample.txt");
    std::fs::write(&path, "old\n".repeat(count)).unwrap();
    app.open(path.clone(), None).unwrap();
    let uri = url::Url::from_file_path(path).unwrap().to_string();
    let edits = (0..count)
        .map(|line| {
            json!({
                "range": {
                    "start": {"line":line, "character":0},
                    "end": {"line":line, "character":3}
                },
                "newText":format!("new-{line}")
            })
        })
        .collect::<Vec<_>>();
    let action = json!({"title":"Replace", "edit":{"changes":{(uri):edits}}});
    let (plan, body) = services::RefactorPreview::for_test(app, action).unwrap();
    app.review(Review::Refactor(Box::new(plan)), "Apply changes", body);
}

#[test]
fn toggles_reissue_confirm_and_apply_only_the_visible_subset() {
    let temp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &dunce::canonicalize(temp.path()).unwrap());
    open_review(&mut app, 2);
    let original = app.ui.choices.get_untracked();
    assert_eq!(original.len(), 6);
    assert!(original[0].active);
    let old = app.review_id;
    for _ in 0..4 {
        app.review_key(&Key::Named(K::ArrowDown), false);
    }
    app.review_key(&Key::Character(" ".into()), true);
    assert_eq!(app.review_id, old);
    app.review_key(&Key::Character(" ".into()), false);
    let partial = app.review_id;
    assert_ne!(old, partial);
    assert_eq!(app.choice, 4);
    let rows = app.ui.choices.get_untracked();
    assert!(rows[4].active);
    assert_eq!(rows[2].icon, "ref-mixed");
    assert_eq!(rows[3].icon, "ref-mixed");
    assert_eq!(rows[4].icon, "ref-off");
    assert_eq!(rows[5].icon, "ref-on");
    let diff = app.ui.review.get_untracked();
    assert!(diff.contains("+new-1") && !diff.contains("+new-0"));
    for i in [0, 1, 4] {
        app.act(original[i].action.clone()).unwrap();
    }
    assert_eq!(app.review_id, partial);
    assert_eq!(app.ui.review.get_untracked(), diff);
    assert_eq!(app.active().unwrap().0.text, "old\nold\n");
    app.act(rows[1].action.clone()).unwrap();
    assert!(app.review.is_none());
    assert_eq!(app.active().unwrap().0.text, "old\nnew-1\n");
    assert_eq!(
        std::fs::read_to_string(app.root.join("sample.txt")).unwrap(),
        "old\nold\n"
    );
}

#[test]
fn narrow_picker_mixed_controls_and_diff_scroll_independently() {
    let temp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    window.renderer().set_viewport(390, 400, 1.).unwrap();
    let mut app = create(&window, &dunce::canonicalize(temp.path()).unwrap());
    window
        .mount(ui::workbench(app.ui, app.bus.clone()))
        .unwrap();
    open_review(&mut app, 24);
    let host = window.app();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let choices = app.ui.choices_node.get_untracked().unwrap();
    let preview = app.ui.review_node.get_untracked().unwrap();
    let named = |name: &str| {
        let tree = host.tree();
        let mut stack = vec![choices];
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return id;
            }
            stack.extend_from_slice(&node.children);
        }
        panic!("missing {name}");
    };
    let metrics = |node| {
        let (tx, rx) = std::sync::mpsc::channel();
        host.scope()
            .request(Query::ScrollMetrics(node), move |result| {
                if let Ok(QueryValue::ScrollMetrics(value)) = result {
                    let _ = tx.send(value);
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    for node in [choices, preview] {
        let m = metrics(node);
        assert!(m.viewport_height > 64. && m.content_height > m.viewport_height);
    }
    assert!(matches!(
        host.tree().node(named("All edits")).unwrap().descriptor.view().props,
        Props::Check(c) if c.mode == CheckMode::Checkbox && c.checked
    ));
    app.review_key(&Key::Named(K::End), false);
    settle();
    assert!(metrics(preview).y > 0.);
    assert_eq!(metrics(choices).y, 0.);
    host.dispatch(named("All edits"), Event::CheckedChanged(false))
        .unwrap();
    app.poll();
    settle();
    assert_eq!(metrics(preview).y, 0.);
    assert!(matches!(
        host.tree().node(named("Apply changes")).unwrap().descriptor.view().props,
        Props::Button(b) if !b.enabled
    ));
    let empty = app.review_id;
    assert!(app.act(Action::Review(empty, true)).is_err());
    assert_eq!(app.ui.palette.get_untracked(), "review");
    // The active row stays on All edits. Up wraps from Cancel to the last edit.
    for _ in 0..3 {
        app.review_key(&Key::Named(K::ArrowUp), false);
        settle();
    }
    assert!(metrics(choices).y > 0.);
    app.review_key(&Key::Named(K::Enter), false);
    settle();
    assert_ne!(app.review_id, empty);
    assert!(app.ui.review.get_untracked().contains("+new-23"));
    assert!(metrics(choices).y > 0.);
    for name in ["All edits", "sample.txt"] {
        assert!(matches!(
            host.tree().node(named(name)).unwrap().descriptor.view().props,
            Props::Check(c) if c.mode == CheckMode::Mixed
        ));
    }
    assert!(matches!(
        host.tree().node(named("Apply changes")).unwrap().descriptor.view().props,
        Props::Button(b) if b.enabled
    ));
    let prior = app.review_id;
    app.review_key(&Key::Named(K::Escape), false);
    app.act(Action::ReviewEdit(prior, 0)).unwrap();
    assert!(app.review.is_none());
    assert_eq!(app.active().unwrap().0.text, "old\n".repeat(24));
}

#[test]
fn rename_and_code_actions_offer_independent_preview_commands() {
    let mut item = Item {
        label: "Rename".into(),
        detail: String::new(),
        icon: String::new(),
        depth: 0,
        active: false,
        action: Action::Cmd("applyRename".into()),
    };
    assert_eq!(
        ui::refactor_preview(&item),
        Some(("previewRename".into(), "Preview Rename".into()))
    );
    item.action = Action::Cmd("applyCodeAction:3".into());
    assert_eq!(
        ui::refactor_preview(&item).unwrap().0,
        "previewCodeAction:3"
    );
    item.action = Action::Cmd("rename".into());
    assert!(ui::refactor_preview(&item).is_none());
}
