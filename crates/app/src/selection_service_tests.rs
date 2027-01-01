use super::*;

fn span(a: usize, b: usize) -> Value {
    json!({"start":{"line":0,"character":a},"end":{"line":0,"character":b}})
}

#[test]
fn provider_ranges_require_all_endpoints_and_preserve_the_primary_cursor() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, root.path());
    app.tabs
        .open(root.path().join("fields.txt"), "😀 name other name".into());
    app.show(Some((1, 5)));
    let (d, ed) = app.active().unwrap();
    ed.toggle_cursor(d, 16);
    let snapshot = Snapshot::new(&app).unwrap();
    let (d, ed) = app.active().unwrap();
    let positions = snapshot.positions(d, ed);
    assert_eq!(positions, [(0, 14), (0, 4)]);
    let answer = json!([{"range":span(14,18)},{"range":span(3,7)}]);
    let chains = semantic_ranges(d, ed, &answer, &positions).unwrap();
    assert_eq!(chains, [vec![16..20], vec![5..9]]);
    let bad = json!([{"range":span(14,18)},{"range":span(1,7)}]);
    assert!(semantic_ranges(d, ed, &bad, &positions).is_none());
    ed.clear_secondary();
    assert!(!snapshot.current(&app));
    let (d, ed) = app.active().unwrap();
    assert!(apply_links(d, ed, &json!({"ranges":[span(1,5),span(14,18)]})).is_err());
    assert!(ed.linked_ranges(d).is_empty());
    apply_links(
        d,
        ed,
        &json!({"ranges":[span(3,7),span(14,18)],"wordPattern":"[a-z]+"}),
    )
    .unwrap();
    ed.type_text(d, "a");
    assert_eq!(d.text, "😀 aname other aname");
    ed.undo(d);
    assert_eq!(d.text, "😀 name other name");
}

#[test]
fn expand_and_shrink_use_the_same_chain_until_a_move_or_option_change() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, root.path());
    app.tabs.open(
        root.path().join("demo.rs"),
        "  print(invoiceTotal);  \n".into(),
    );
    app.show(Some((1, 18)));
    let initial = Snapshot::new(&app).unwrap();
    for expected in ["Total", "invoiceTotal"] {
        app.act(Action::Cmd("expandSelection".into())).unwrap();
        let (d, ed) = app.active().unwrap();
        assert_eq!(ed.selected(d), expected);
    }
    app.cmd("shrinkSelection").unwrap();
    app.cmd("shrinkSelection").unwrap();
    assert!(initial.current(&app));
    app.cmd("toggleSelectSubwords").unwrap();
    app.cmd("expandSelection").unwrap();
    let (d, ed) = app.active().unwrap();
    assert_eq!(ed.selected(d), "invoiceTotal");
    ed.jump(d, 1, 4, false);
    app.render(false);
    app.cmd("shrinkSelection").unwrap();
    let (d, ed) = app.active().unwrap();
    assert_eq!(ed.cursor(d), (1, 4));
    assert_eq!(ed.selected(d), "");
}

#[test]
fn automatic_link_debounces_and_escape_suppresses_reopening_until_a_move() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, root.path());
    app.tabs
        .open(root.path().join("invoice.html"), "<card>fee</card>".into());
    app.show(Some((1, 3)));
    app.cmd("toggleLinkedEditing").unwrap();
    let token = app.services.selection.wake.unwrap();
    app.active().unwrap().1.set_head(3, false);
    app.render(true);
    assert_eq!(app.services.selection.wake, Some(token));
    app.auto_link_tick(token - 1);
    let (d, e) = app.active().unwrap();
    assert!(e.linked_ranges(d).is_empty());
    app.services.selection.deadline = Some(Instant::now());
    app.auto_link_tick(token);
    assert!(app.ui.cursor.get_untracked().contains("Linked ×2"));
    assert!(app.cancel_range_action());
    app.render(false);
    assert!(app.services.selection.deadline.is_none());
    app.active().unwrap().1.set_head(4, false);
    app.render(false);
    assert!(app.services.selection.deadline.is_some());
    app.cmd("toggleLinkedEditing").unwrap();
    app.auto_link_tick(app.services.selection.wake.unwrap());
    assert!(!app.ui.cursor.get_untracked().contains("Linked"));
}

#[test]
fn mirrored_pane_edit_invalidates_links_and_old_smart_ranges() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1320, 820, 1.).unwrap();
    let mut app = create(&win, root.path());
    app.tabs
        .open(root.path().join("invoice.html"), "<card>fee</card>".into());
    app.show(Some((1, 3)));
    app.cmd("split").unwrap();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    app.cmd("linkedEditing").unwrap();
    let snapshot = Snapshot::new(&app).unwrap();
    let first = app.panes.right;
    app.focus_pane(!first);
    assert!(!snapshot.current(&app));
    let (doc, ed) = app.active().unwrap();
    assert!(ed.linked_ranges(doc).is_empty());
    ed.jump(doc, 1, 7, false);
    ed.insert(doc, "extra ");
    app.edited();
    app.focus_pane(first);
    let (doc, ed) = app.active().unwrap();
    assert!(ed.linked_ranges(doc).is_empty());
    ed.jump(doc, 1, 6, false);
    app.cmd("linkedEditing").unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.type_text(doc, "s");
    app.edited();
    let (peer, _) = app.peer_editor().unwrap();
    assert_eq!(peer.text, "<cards>extra fee</cards>");
    app.cmd("undo").unwrap();
    assert_eq!(app.tabs.current().unwrap().text, "<card>extra fee</card>");
    assert!(!app.ui.cursor.get_untracked().contains("Linked"));
}
