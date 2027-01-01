use super::*;

fn point(start: (usize, usize), end: (usize, usize), usage: Usage) -> Highlight {
    Highlight {
        range: navigation::Range { start, end },
        usage,
    }
}

#[test]
fn utf16_endpoints_respect_clusters_deduplicate_and_recover_after_invalid_ranges() {
    let mut tabs = Tabs::default();
    tabs.open("a.rs".into(), "😀 x=e\u{301};\nβ x".into());
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    ed.resync(doc);
    let rows = decode(
        doc,
        &ed,
        vec![
            point((1, 2), (1, 3), Usage::Read),
            point((0, 3), (0, 4), Usage::Text),
            point((0, 1), (0, 3), Usage::Read),
            point((0, 3), (0, 4), Usage::Write),
            point((0, 5), (0, 6), Usage::Read),
            point((0, 5), (0, 7), Usage::Read),
            point((0, 8), (1, 1), Usage::Text),
            point((0, 65), (1, 2), Usage::Write),
            point((99, 0), (99, 2), Usage::Text),
        ],
    );
    assert_eq!(
        rows,
        vec![
            Span {
                bytes: 5..6,
                usage: Usage::Write
            },
            Span {
                bytes: 7..10,
                usage: Usage::Read
            },
            Span {
                bytes: 11..14,
                usage: Usage::Text
            },
            Span {
                bytes: 15..16,
                usage: Usage::Read
            },
        ]
    );
}

#[test]
fn fallback_keeps_unicode_boundaries_case_and_exact_selection() {
    let text = "πa πax πa_ πA 甲πa πa";
    let needle = Source::Word("πa".into());
    let first = word(text, 0).unwrap();
    let last = word(text, text.len()).unwrap();
    assert_eq!(&text[first.clone()], "πa");
    assert_eq!(needle.next(text, &first, false), Some(last.start));
    assert_eq!(needle.next(text, &first, true), Some(last.start));
    assert_eq!(needle.next(text, &last, false), Some(0));
    assert_eq!(word("e\u{301}", 1), Some(0..3));
    assert_eq!(word("a  b", 2), None);
    assert_eq!(word("πa", 1), None);
    assert_eq!(word(&"a".repeat(1_000_000), 500_000), None);
}

#[test]
fn shared_views_reuse_ranges_and_jumping_reveals_hidden_words() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1280, 720, 1.).unwrap();
    let mut app = create(&win, root.path());
    let text = "key\nfn example() {\n    let key_suffix = key;\n}\n";
    let id = app.tabs.open(root.path().join("a.rs"), text.into());
    app.show(Some((1, 1)));
    app.cmd("split").unwrap();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let initial = app.ui.viewport.occurrence_source().unwrap();
    assert!(Arc::ptr_eq(
        &initial,
        &app.ui.peer.occurrence_source().unwrap()
    ));
    {
        let (doc, ed) = app.active().unwrap();
        assert!(ed.fold_at(doc, 1, "fold"));
        assert!(ed.folds().hidden(2));
    }
    app.jump_highlight(false).unwrap();
    assert_eq!(app.editors[&id].head, text.rfind("key").unwrap());
    assert!(!app.editors[&id].folds().hidden(2));
    assert!(Arc::ptr_eq(
        &initial,
        &app.ui.viewport.occurrence_source().unwrap()
    ));
    app.jump_highlight(true).unwrap();
    assert_eq!(app.editors[&id].head, 0);
    app.active().unwrap().1.set_head(1, true);
    app.render(false);
    assert!(app.ui.viewport.occurrence_source().is_none());
    assert!(app.ui.peer.occurrence_source().is_none());
    app.active().unwrap().1.set_head(3, true);
    app.render(false);
    assert!(app.ui.peer.occurrence_source().is_some());
    app.tabs.open(root.path().join("b.rs"), "other".into());
    app.show(Some((1, 1)));
    assert!(app.ui.peer.occurrence_source().is_none());
}

#[test]
fn provider_navigation_uses_only_the_reported_references_and_ignores_late_replies() {
    let root = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, root.path());
    let id = app
        .tabs
        .open(root.path().join("a.rs"), "abc abc abc".into());
    app.show(Some((1, 1)));
    // Stand in for the pending transport. No language server is launched.
    app.services.highlights.pending = Some((17, 4));
    app.services.highlights.shown = None;
    let answer = Ok(json!([
        {"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":3}},"kind":3},
        {"range":{"start":{"line":0,"character":8},"end":{"line":0,"character":11}},"kind":2}
    ]));
    assert!(!app.highlight_reply(18, 4, &answer));
    assert!(!app.highlight_reply(17, 3, &answer));
    assert!(app.highlight_reply(17, 4, &answer));
    app.jump_highlight(false).unwrap();
    assert_eq!(app.editors[&id].head, 8);
    app.jump_highlight(false).unwrap();
    assert_eq!(app.editors[&id].head, 0);

    app.services.highlights.pending = Some((17, 5));
    app.services.highlights.shown = None;
    app.active().unwrap().1.set_head(4, false);
    assert!(app.highlight_reply(17, 5, &answer));
    assert!(matches!(
        &app.services.highlights.shown.as_ref().unwrap().source,
        Source::Word(_)
    ));

    app.services.highlights.pending = Some((17, 6));
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "z");
    assert!(app.highlight_reply(17, 6, &answer));
    assert!(
        matches!(&app.services.highlights.shown.as_ref().unwrap().source,Source::Word(s) if s=="zabc")
    );
    assert!(!app.highlight_reply(17, 6, &answer));

    app.services.highlights.pending = Some((17, 7));
    assert!(app.highlight_reply(17, 7, &Ok(json!([]))));
    assert!(app.jump_highlight(true).is_err());
    app.services.highlights.pending = Some((17, 8));
    assert!(app.highlight_reply(17, 8, &Ok(Value::Null)));
    assert!(matches!(
        &app.services.highlights.shown.as_ref().unwrap().source,
        Source::Word(_)
    ));
}
