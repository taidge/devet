use super::super::tests::wait_for;
use super::*;

fn raw(line: usize) -> Value {
    json!({"range":{"start":{"line":line,"character":0},"end":{"line":line,"character":2}},"data":line})
}

fn reference(path: &Path) -> Value {
    let uri = Url::from_file_path(path).unwrap();
    let mut value = raw(0);
    value["command"] = json!({"title":"1 reference","command":"editor.action.showReferences",
      "arguments":[uri.as_str(),{"line":0,"character":0},[{"uri":uri.as_str(),"range":raw(1)["range"]}]]});
    value
}

fn fixture(app: &mut App, path: &Path, values: Vec<Value>) -> u64 {
    std::fs::write(path, "#[test] fn main() {}\n#[test] fn second() {}\n").unwrap();
    app.open(path.to_owned(), None).unwrap();
    let doc = app.tabs.current().unwrap();
    let mut cache = Cache {
        requested: true,
        ..Cache::default()
    };
    cache.install(&doc.text, values, true);
    app.services.tracked.insert(
        doc.id,
        Synced {
            path: path.to_owned(),
            language: "rust".into(),
            version: 1,
            revision: doc.revision,
            inlays: Default::default(),
            semantic: Default::default(),
            outline: Default::default(),
            lenses: cache,
        },
    );
    doc.id
}

#[test]
fn line_picker_disambiguates_actions_and_rejects_edited_documents() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let path = root.join("main.rs");
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.bounds.width = 860.;
    app.bounds.height = 504.;
    let mut unknown = raw(0);
    unknown["command"] =
        json!({"title":"External","command":"other.run","arguments":["not supported"]});
    let doc = fixture(&mut app, &path, vec![unknown, reference(&path)]);
    let groups = app.services.tracked[&doc].lenses.groups.clone().unwrap();
    let first = groups[&0][0].id;
    let second = groups[&0][1].id;
    assert!(app.act(Action::Lens(first)).is_err());
    app.act(Action::LensMenu(first)).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 2);
    app.act(Action::Filter("refer".into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 1);
    app.act(Action::Cmd("choose".into())).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert!(app.reference_visible());
    assert_eq!(app.location().unwrap().line, 1);
    app.run_reference_command("openReference").unwrap();
    assert!(!app.reference_visible());
    assert_eq!(app.location().unwrap().line, 2);
    app.back();
    assert_eq!(app.location().unwrap().line, 1);
    let (d, e) = app.active().unwrap();
    e.insert(d, "// ");
    assert!(app.act(Action::Lens(second)).is_err());
    assert!(app.act(Action::LensMenu(first)).is_err());
    assert!(app.ui.palette.get_untracked().is_empty());
}

#[test]
fn analyzer_lens_keeps_its_supplied_origin_until_open_and_back() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let path = root.join("main.rs");
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.bounds.width = 860.;
    app.bounds.height = 504.;
    let mut lens = reference(&path);
    lens["command"]["command"] = json!("rust-analyzer.showReferences");
    lens["command"]["arguments"][1]["character"] = json!(11);
    let mut invalid = lens.clone();
    invalid["command"]["arguments"][0] = json!("command:workbench.action.closeWindow");
    let doc = fixture(&mut app, &path, vec![invalid, lens]);
    let groups = app.services.tracked[&doc].lenses.groups.clone().unwrap();
    app.show(Some((2, 3)));
    assert!(app.execute_lens(groups[&0][0].id).is_err());
    assert_eq!(app.location().unwrap().line, 2);
    app.execute_lens(groups[&0][1].id).unwrap();
    assert!(app.reference_visible());
    let from = app.location().unwrap();
    assert_eq!((from.line, from.column), (1, 12));
    app.run_reference_command("openReference").unwrap();
    assert_eq!(app.location().unwrap().line, 2);
    app.back();
    assert_eq!(app.location(), Some(from));
}

#[test]
fn location_actions_accept_only_the_local_command_set() {
    let mut value = reference(Path::new(env!("CARGO_MANIFEST_DIR")));
    for id in [
        "editor.action.goToLocations",
        "editor.action.peekLocations",
        "editor.action.showReferences",
        "editor.action.findReferences",
        "rust-analyzer.showReferences",
    ] {
        value["command"]["command"] = json!(id);
        assert_eq!(command(&value), Command::References);
    }
    for id in [
        "workbench.action.files.save",
        "editor.action.peekLocations ",
        "exit",
    ] {
        value["command"]["command"] = json!(id);
        assert_eq!(command(&value), Command::Disabled);
    }
}

#[test]
fn resolution_preserves_group_identity_and_bounds_utf16_offsets() {
    let mut cache = Cache::default();
    let mut split = raw(0);
    split["range"]["end"]["character"] = json!(1);
    cache.install("😀\nabc", vec![split, raw(0), raw(0), raw(1), raw(2)], true);
    assert_eq!(&**cache.lines.as_ref().unwrap(), &[0, 1]);
    let before = cache.groups.clone().unwrap();
    assert_eq!(before[&0].len(), 2);
    let first = before[&0][0].id;
    let second = before[&0][1].id;
    let mut changed = raw(1);
    changed["command"] = json!({"title":"Ignored","command":"rust-analyzer.showReferences"});
    cache.finish(first, &Ok(changed));
    cache.finish(
        second,
        &Ok(json!({"command":{"title":"3 references","command":"rust-analyzer.showReferences"}})),
    );
    let after = &cache.groups.as_ref().unwrap()[&0];
    assert_eq!(after[0].id, first);
    assert!(!after[0].enabled && !cache.entries[&first].unresolved);
    assert_eq!(after[1].id, second);
    assert!(after[1].enabled && !before[&0][1].enabled);
    let mut unsupported = Cache::default();
    unsupported.install("abc", vec![raw(0)], false);
    assert!(unsupported.lines.is_none());
}

#[test]
fn a_test_lens_only_reviews_the_exact_locally_discovered_target() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let src = root.join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='lenses'\nversion='0.1.0'\n[workspace]\n",
    )
    .unwrap();
    let path = src.join("main.rs");
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    let mut runnable = raw(0);
    runnable["command"] = json!({"title":"Run test","command":"rust-analyzer.runSingle","arguments":[{
        "kind":"cargo","args":{"cargoArgs":["test","--custom-flag"],"executableArgs":["main","--extra-flag"]}}]});
    let mut debug = runnable.clone();
    debug["command"]["title"] = json!("Debug test");
    debug["command"]["command"] = json!("rust-analyzer.debugSingle");
    assert_eq!(command(&debug), Command::DebugTest);
    let mut invalid = debug.clone();
    invalid["command"]["arguments"][0]["args"]["cargoArgs"][0] = json!("run");
    assert_eq!(command(&invalid), Command::Disabled);
    let mut wrong = runnable.clone();
    wrong["range"] = raw(1)["range"].clone();
    let doc = fixture(&mut app, &path, vec![runnable, wrong, debug]);
    let groups = app.services.tracked[&doc].lenses.groups.clone().unwrap();
    // The second lens puts the correct test name on the wrong source line.
    app.act(Action::Lens(groups[&1][0].id)).unwrap();
    wait_for(&mut app, 5, |a| {
        a.ui.status
            .get_untracked()
            .contains("No matching local test")
    });
    assert!(app.review.is_none());
    app.act(Action::Lens(groups[&0][0].id)).unwrap();
    wait_for(&mut app, 5, |a| a.review.is_some());
    let text = app.ui.review.get_untracked();
    assert!(text.contains("--exact") && text.contains("main") && !text.contains("second"));
    assert!(!text.contains("--custom-flag") && !text.contains("--extra-flag"));
    assert_eq!(app.choice, 0);
    app.finish_review(app.review_id, false).unwrap();
    let debug = groups[&0]
        .iter()
        .find(|item| item.title == "Debug test")
        .unwrap();
    assert_eq!(
        app.lens_test_target(debug.id).unwrap(),
        (path, 1, "main".into(), true)
    );
    if debugger::adapter().is_ok() {
        app.act(Action::Lens(debug.id)).unwrap();
        wait_for(&mut app, 5, |a| a.review.is_some());
        let review = app.ui.review.get_untracked();
        assert!(
            review.contains("--no-run")
                && review.contains("--exact")
                && !review.contains("--custom-flag")
                && !review.contains("--extra-flag"),
            "{review}"
        );
        app.finish_review(app.review_id, false).unwrap();
    }
}

pub(in crate::app::services) fn verify_rust_analyzer(app: &mut App, session: u64) {
    let (doc, ed) = app.active().unwrap();
    let id = doc.id;
    ed.select_all(doc);
    ed.insert(doc,"struct Count(i32);\nfn main() { assert_eq!(Count(2).0, 2); }\n#[test]\nfn counts() { main(); }\n");
    ed.jump(doc, 4, 5, false);
    app.edited();
    app.cmd("save").unwrap();
    app.cmd("toggleCodeLens").unwrap();
    assert!(app.services.session(id).unwrap().can_lens);
    wait_for(app, 35, |a| {
        let c = &a.services.tracked[&id].lenses;
        c.listing.is_none() && c.resolving.is_empty()
    });
    let cache = &app.services.tracked[&id].lenses;
    eprintln!(
        "rust-analyzer CodeLens · {:?} · {:?}",
        cache.groups, cache.failure
    );
    let (&test_id, entry) = cache
        .entries
        .iter()
        .find(|(_, e)| command(&e.raw) == Command::Test)
        .unwrap_or_else(|| {
            panic!(
                "Expected a runnable test: {:?}",
                cache.entries.values().map(|e| &e.raw).collect::<Vec<_>>()
            )
        });
    assert_eq!(test_name(&entry.raw), Some("counts"));
    assert_eq!(entry.line, 3);
    let (doc, ed) = app.active().unwrap();
    let row = ed.row_at(doc, ed.head);
    assert_eq!(ed.lens_line(doc, row - 1), Some(3));
    assert!(
        app.ui
            .viewport
            .is_lens(viewport::TOP + (row - 1) as f64 * viewport::LINE + 2.)
    );
    app.act(Action::Cmd("showCodeLens".into())).unwrap();
    app.choice = app
        .ui
        .choices
        .get_untracked()
        .iter()
        .position(|i| matches!(i.action,Action::Lens(n) if n==test_id))
        .unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    wait_for(app, 10, |a| a.review.is_some());
    let review = app.ui.review.get_untracked();
    assert!(
        review.contains("--exact") && review.contains("counts"),
        "{review}"
    );
    app.finish_review(app.review_id, true).unwrap();
    wait_for(app, 75, |a| !a.ui.tools.jobs.running.get_untracked());
    assert!(
        app.ui
            .tools
            .jobs
            .tests
            .get_untracked()
            .iter()
            .any(|r| r.title == "counts" && r.style == "passed"),
        "{review}"
    );
    app.language_event(session, Event::RefreshCodeLens);
    assert!(app.act(Action::Lens(test_id)).is_err());
    wait_for(app, 35, |a| {
        a.services.tracked[&id].lenses.listing.is_none()
    });
    assert!(app.services.tracked[&id].lenses.groups.is_some());
    app.cmd("toggleCodeLens").unwrap();
    let (doc, ed) = app.active().unwrap();
    assert!(ed.lens_line(doc, row - 1).is_none());
    eprintln!("CodeLens · actual Rust test passed, refreshed, stale click rejected, hidden");
}
