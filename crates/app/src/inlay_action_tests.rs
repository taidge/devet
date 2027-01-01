use super::*;

fn range(a: usize, b: usize) -> Value {
    json!({"start":{"line":0,"character":a},"end":{"line":0,"character":b}})
}

fn fixture(app: &mut App, root: &Path) -> (u64, Key) {
    let path = root.join("main.rs");
    let doc = app.tabs.open(path.clone(), "let n = 7;\r\n".into());
    app.show(Some((1, 6)));
    let mut cache = Cache::default();
    cache.touch(0);
    let page = &mut cache.recent[0];
    page.pending = None;
    page.hints = decode(
        &app.tabs.current().unwrap().text,
        0,
        0,
        &[
            json!({"position":{"line":0,"character":5},"kind":1,"label":": Count","data":{"item":7}}),
            json!({"position":{"line":0,"character":5},"label":" test","data":{"item":8}}),
        ],
    );
    let key = (page.hints[0].id, 0);
    cache.merge();
    app.services.tracked.insert(
        doc,
        Synced {
            path,
            revision: app.tabs.current().unwrap().revision,
            language: "rust".into(),
            version: 1,
            inlays: cache,
            lenses: Default::default(),
            outline: Default::default(),
            semantic: Default::default(),
        },
    );
    (doc, key)
}

#[test]
fn resolved_segment_targets_use_local_navigation_and_expire_old_buttons() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let (doc, key) = fixture(&mut app, &root);
    let path = root.join("count.rs");
    std::fs::write(&path, "type Count = i32;").unwrap();
    let cache = &mut app.services.tracked.get_mut(&doc).unwrap().inlays;
    let resolved=cache.finish(key,&Ok(json!({"label":[
        {"value":": "},{"value":"Count","tooltip":"User type","location":{"uri":Url::from_file_path(&path).unwrap().as_str(),"range":range(5,10)}}
    ]}))).unwrap();
    assert_ne!(resolved.0, key.0);
    assert_eq!(resolved.1, 1);
    assert!(cache.entry(key).is_none());
    assert_eq!(cache.entry(resolved).unwrap().raw["data"]["item"], 7);
    let rows = cache.rows(resolved);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].label, "Count");
    assert_eq!(
        browser::source_context("let n = 7;", cache.entry(resolved).unwrap()),
        "let n: Count = 7;"
    );
    let hints = cache.hints.as_ref().unwrap();
    let piece = &hints[0].pieces[1];
    assert!(piece.link);
    assert_eq!((piece.start, piece.end), (2, 7));
    assert_ne!(piece.id, hints[1].pieces[0].id);
    assert!(
        app.hint_hover(doc, resolved)
            .unwrap()
            .1
            .contains("User type")
    );
    let saved = app.location().unwrap();
    app.finish_hint(doc, resolved, Intent::Open).unwrap();
    assert_eq!(
        app.location().unwrap(),
        Location {
            path,
            line: 1,
            column: 6
        }
    );
    app.back();
    assert_eq!(app.location().unwrap(), saved);
}

#[test]
fn hint_edits_form_one_undo_transaction_and_expire_before_a_second_use() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, temp.path());
    let (doc, key) = fixture(&mut app, temp.path());
    let cache = &mut app.services.tracked.get_mut(&doc).unwrap().inlays;
    let key = cache
        .finish(
            key,
            &Ok(json!({"textEdits":[
                {"range":range(5,5),"newText":": Count"},
                {"range":range(0,0),"newText":"use types::Count;\n"}
            ]})),
        )
        .unwrap();
    app.finish_hint(doc, key, Intent::Apply).unwrap();
    assert_eq!(
        app.tabs.current().unwrap().disk_text(),
        "use types::Count;\r\nlet n: Count = 7;\r\n"
    );
    assert!(app.finish_hint(doc, key, Intent::Apply).is_err());
    app.cmd("undo").unwrap();
    assert_eq!(app.tabs.current().unwrap().text, "let n = 7;\n");
    assert_eq!(app.location().unwrap().column, 6);
    assert!(!app.tabs.current().unwrap().dirty());
    app.cmd("redo").unwrap();
    assert!(app.tabs.current().unwrap().text.contains("n: Count"));
}

#[test]
fn rejected_resolve_or_conflicting_edits_cannot_partially_modify_text() {
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, temp.path());
    let (doc, key) = fixture(&mut app, temp.path());
    let cache = &mut app.services.tracked.get_mut(&doc).unwrap().inlays;
    assert!(
        cache
            .finish(key, &Ok(json!({"position":{"line":1,"character":5}})))
            .is_err()
    );
    assert!(cache.entry(key).unwrap().error.is_some());
    let key = cache
        .finish(
            key,
            &Ok(json!({"textEdits":[
                {"range":range(2,7),"newText":"x"},{"range":range(3,4),"newText":"y"}
            ]})),
        )
        .unwrap();
    assert!(app.finish_hint(doc, key, Intent::Apply).is_err());
    let d = app.tabs.current().unwrap();
    assert_eq!(d.text, "let n = 7;\n");
    assert!(!d.dirty());
}

#[test]
fn non_executable_command_is_descriptive_and_truncated_text_is_not_a_link() {
    let raw = json!({"position":{"line":0,"character":0},"paddingLeft":true,"paddingRight":true,
        "label":[{"value":"中文","command":{"title":"Untrusted","command":"exit"}},
            {"value":"X".repeat(50),"command":{"title":"Suggest","command":"editor.action.triggerSuggest"}}]});
    let h = hint(&raw, 0).unwrap();
    assert!(!h.parts[0].actionable());
    assert!(h.description(0).contains("Unsupported server command"));
    assert_eq!(h.parts[1].local_command(), Some("complete"));
    assert_eq!(h.pieces[0].start, 1);
    assert_eq!(h.pieces[1].start, 5);
    assert_eq!(h.pieces[1].end, LABEL_CELLS - 2);
    assert_eq!(h.cells(), LABEL_CELLS);
}

#[test]
fn resolved_inlay_uses_location_arguments_and_keeps_unrelated_commands_inert() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let (doc, key) = fixture(&mut app, &root);
    let uri = Url::from_file_path(root.join("main.rs")).unwrap();
    let args = json!([uri.as_str(), {"line":0,"character":1},
        [{"uri":uri.as_str(),"range":range(8,9)}]]);
    let replacement = json!({"label":[
        {"value":": ","command":{"title":"No","command":"exit","arguments":args}},
        {"value":"Count","command":{"title":"Go","command":"editor.action.goToLocations","arguments":args}}
    ]});
    let cache = &mut app.services.tracked.get_mut(&doc).unwrap().inlays;
    let k = cache.finish(key, &Ok(replacement)).unwrap();
    assert_eq!(k.1, 1);
    assert!(!cache.entry(k).unwrap().parts[0].actionable());
    assert!(cache.entry(k).unwrap().parts[1].actionable());
    assert!(app.finish_hint(doc, key, Intent::Open).is_err());
    assert!(app.finish_hint(doc, (k.0, 0), Intent::Open).is_err());
    app.finish_hint(doc, k, Intent::Open).unwrap();
    assert_eq!(app.location().unwrap().column, 9);
    app.back();
    assert_eq!(app.location().unwrap().column, 2);
}

#[test]
fn resolved_payloads_are_evicted_independently_of_the_original_page() {
    let mut cache = Cache::default();
    cache.touch(0);
    let original = json!({"position":{"line":0,"character":0},"label":"n"});
    cache.recent[0].hints = (0..70).map(|_| hint(&original, 0).unwrap()).collect();
    let keys: Vec<_> = cache.recent[0].hints.iter().map(|h| (h.id, 0)).collect();
    for &key in &keys {
        cache
            .finish(key, &Ok(json!({"tooltip":"details"})))
            .unwrap();
    }
    assert_eq!(cache.originals.len(), 64);
    assert_eq!(cache.hints.as_ref().unwrap().len(), 70);
    assert!(cache.entry(keys[0]).is_none());
    assert_eq!(cache.recent[0].hints[0].raw, original);
    assert!(cache.entry(keys[69]).unwrap().resolved);
}
