use super::*;

fn features(enabled: bool) -> Event {
    Event::Features {
        navigation: Default::default(),
        hover: false,
        inlay: false,
        inlay_resolve: false,
        lenses: false,
        lens_resolve: false,
        links: false,
        link_resolve: false,
        pull_diagnostics: true,
        workspace_diagnostics: enabled,
        inter_file: true,
        outline: false,
        semantic: None,
    }
}

fn fixture(win: &WindowApp, root: &Path) -> (App, PathBuf, PathBuf, u64) {
    let mut app = create(win, root);
    let a = root.join("open.rs");
    let b = root.join("other file.rs");
    for file in [&a, &b] {
        std::fs::write(file, "first\nsecond\n").unwrap();
    }
    app.open(a.clone(), None).unwrap();
    let id = app.tabs.active.unwrap();
    let mut server = controlled(root, 42);
    server.state = "Starting".into();
    app.services.servers.insert("rust".into(), server);
    app.services.enabled = true;
    app.sync_documents();
    app.language_event(42, features(true));
    assert!(app.services.reports.workspaces.is_empty());
    app.language_event(42, Event::Ready);
    assert!(app.services.reports.workspaces[&42].previous.is_empty());
    (app, a, b, id)
}

fn full(path: &Path, version: Option<i64>, result: &str, items: Value) -> Value {
    json!({"uri":Url::from_file_path(path).unwrap().as_str(), "kind":"full",
        "version":version, "resultId":result, "items":items})
}

fn unchanged(path: &Path, result: &str) -> Value {
    json!({"uri":Url::from_file_path(path).unwrap().as_str(), "kind":"unchanged",
        "version":null, "resultId":result})
}

fn reply(app: &mut App, token: u64, data: Value) {
    app.language_event(
        42,
        Event::Reply {
            token,
            result: Ok(data),
        },
    )
}

fn workspace_reply(app: &mut App, items: Value) {
    let token = app.services.reports.workspaces[&42].token;
    reply(app, token, json!({"items":items}));
}

fn refresh(app: &mut App) -> u64 {
    app.language_event(42, Event::RefreshDiagnostics);
    app.services.reports.workspaces[&42].token
}

#[test]
fn versioned_workspace_reports_require_the_original_private_preview() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, id, path) = semantic::preview_fixture(&win, tmp.path());
    let version = app.services.tracked[&id].version;
    workspace_reply(
        &mut app,
        json!([full(&path, Some(version), "preview", json!([marker(0)]))]),
    );
    assert_eq!(app.services.action_issues[&id][0]["data"]["fix"], 88);
    assert!(app.tabs.find_path(&path).is_none());
    let stale = refresh(&mut app);
    app.close_reference();
    app.sync_documents();
    assert!(!app.services.tracked.contains_key(&id));
    reply(
        &mut app,
        stale,
        json!({"items":[full(&path, Some(version), "stale", json!([marker(1)]))]}),
    );
    assert!(!app.services.issues.contains_key(&path));
    assert!(!app.services.action_issues.contains_key(&id));
}

#[test]
fn incremental_snapshots_keep_omitted_files_and_deduplicate_all_language_channels() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let (mut app, a, b, id) = fixture(&win, &root);
    let outside = tempfile::NamedTempFile::new().unwrap();
    let other = root.join("with-version.rs");
    std::fs::write(&other, "first\nsecond\n").unwrap();
    workspace_reply(
        &mut app,
        json!([
            full(&a, Some(1), "a1", json!([marker(0)])),
            full(&b, None, "b1", json!([marker(1)])),
            full(&other, Some(1), "stale", json!([marker(1)])),
            full(&root.join("gone.rs"), None, "missing", json!([marker(1)])),
            full(
                &dunce::canonicalize(outside.path()).unwrap(),
                None,
                "external",
                json!([marker(1)])
            )
        ]),
    );
    assert_eq!(app.reported_issues().len(), 2);
    assert_eq!(app.services.action_issues[&id][0]["data"]["fix"], 88);
    assert_eq!(app.tabs.find_path(&b), None);
    assert_eq!(
        app.reported_issues()
            .iter()
            .find(|i| i.at.path == b)
            .unwrap()
            .end,
        (2, 5)
    );
    let doc = app.services.reports.pending[&id].token;
    let mut separate = marker(0);
    separate["data"] = json!({"provider":"document"});
    reply(
        &mut app,
        doc,
        json!({"kind":"full","resultId":"doc","items":[separate]}),
    );
    app.pushed_report(42, a.clone(), Some(1), json!([marker(0)]));
    assert_eq!(app.reported_issues().len(), 2);
    assert_eq!(app.services.action_issues[&id].as_array().unwrap().len(), 1);
    assert_eq!(
        app.services.action_issues[&id][0]["data"]["provider"],
        "document"
    );
    refresh(&mut app);
    let pending = &app.services.reports;
    assert_eq!(pending.pending[&id].previous.as_deref(), Some("doc"));
    assert_eq!(pending.workspaces[&42].previous.len(), 2);
    assert_eq!(pending.workspaces[&42].previous[&a], "a1");
    assert_eq!(pending.workspaces[&42].previous[&b], "b1");
    workspace_reply(&mut app, json!([unchanged(&b, "b2")]));
    app.pushed_report(42, a.clone(), Some(1), json!([]));
    let doc = app.services.reports.pending[&id].token;
    reply(&mut app, doc, json!({"kind":"full","items":[]}));
    assert_eq!(app.reported_issues().len(), 2);
    refresh(&mut app);
    assert_eq!(app.services.reports.workspaces[&42].previous[&b], "b2");
    workspace_reply(&mut app, json!([]));
    assert_eq!(app.reported_issues().len(), 2);
    refresh(&mut app);
    workspace_reply(&mut app, json!([full(&a, Some(1), "a2", json!([]))]));
    assert!(app.services.action_issues.is_empty());
    assert_eq!(app.reported_issues().len(), 1);
    assert_eq!(app.reported_issues()[0].at.path, b);
    app.open(b.clone(), None).unwrap();
    let opened = app.tabs.active.unwrap();
    assert!(app.services.issues.contains_key(&b));
    workspace_reply(&mut app, json!([unchanged(&b, "b3")]));
    assert_eq!(app.services.action_issues[&opened][0]["data"]["fix"], 88);
    app.pushed_report(42, b.clone(), Some(1), json!([marker(0)]));
    app.language_event(42, features(false));
    assert!(!app.services.reports.workspaces.contains_key(&42));
    assert_eq!(app.reported_issues().len(), 1);
    assert_eq!(app.reported_issues()[0].at.line, 1);
}

#[test]
fn editing_defers_one_refresh_and_close_move_and_restart_reject_old_replies() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let (mut app, a, b, id) = fixture(&win, &root);
    workspace_reply(
        &mut app,
        json!([full(&a, Some(1), "v1", json!([marker(0)]))]),
    );
    let stale = refresh(&mut app);
    for _ in 0..2 {
        let (doc, editor) = app.active().unwrap();
        editor.insert(doc, "x");
        app.sync_documents();
        assert!(app.services.reports.workspaces.is_empty());
        assert!(app.services.reports.deferred.contains(&42));
    }
    reply(
        &mut app,
        stale,
        json!({"items":[full(&a, Some(1), "old", json!([marker(1)]))]}),
    );
    assert!(app.reported_issues().is_empty());
    let doc = app.services.reports.pending[&id].token;
    reply(&mut app, doc, json!({"kind":"full","items":[]}));
    assert!(app.services.reports.deferred.is_empty());
    assert!(app.services.reports.workspaces[&42].previous.is_empty());
    workspace_reply(
        &mut app,
        json!([full(&a, None, "disk", json!([marker(0)]))]),
    );
    assert!(app.reported_issues().is_empty());
    refresh(&mut app);
    workspace_reply(
        &mut app,
        json!([full(&a, Some(2), "behind", json!([marker(0)]))]),
    );
    assert!(app.reported_issues().is_empty());
    app.did_save(id);
    workspace_reply(
        &mut app,
        json!([full(&a, Some(3), "current", json!([marker(1)]))]),
    );
    assert_eq!(app.reported_issues().len(), 1);
    let stale = refresh(&mut app);
    app.tabs.close(id);
    app.sync_documents();
    reply(
        &mut app,
        stale,
        json!({"items":[full(&a, Some(3), "old", json!([marker(0)]))]}),
    );
    assert!(app.reported_issues().is_empty());
    workspace_reply(
        &mut app,
        json!([full(&b, None, "disk", json!([marker(1)]))]),
    );
    let renamed = refresh(&mut app);
    let new = root.join("new.rs");
    std::fs::rename(&b, &new).unwrap();
    app.relocate_history(&b, Some(&new));
    reply(
        &mut app,
        renamed,
        json!({"items":[full(&b, None, "old", json!([marker(0)]))]}),
    );
    assert!(app.reported_issues().is_empty());
    workspace_reply(
        &mut app,
        json!([full(&new, None, "moved", json!([marker(0)]))]),
    );
    let old_server = refresh(&mut app);
    app.language_event(42, Event::Stopped("closed".into()));
    assert!(app.reported_issues().is_empty());
    app.services
        .servers
        .insert("rust".into(), controlled(&root, 43));
    app.language_event(43, features(true));
    assert!(app.services.reports.workspaces[&43].previous.is_empty());
    reply(
        &mut app,
        old_server,
        json!({"items":[full(&new, None, "old", json!([marker(0)]))]}),
    );
    assert!(app.reported_issues().is_empty());
}

#[test]
fn errors_retain_the_last_snapshot_and_missing_ids_retry_without_a_baseline_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let (mut app, _, b, _) = fixture(&win, &root);
    workspace_reply(&mut app, json!([full(&b, None, "one", json!([marker(0)]))]));
    let late = refresh(&mut app);
    let current = refresh(&mut app);
    reply(
        &mut app,
        late,
        json!({"items":[full(&b, None, "empty", json!([]))]}),
    );
    app.language_event(
        42,
        Event::Reply {
            token: current,
            result: Err("Cancelled".into()),
        },
    );
    assert_eq!(app.reported_issues().len(), 1);
    refresh(&mut app);
    workspace_reply(
        &mut app,
        json!([
            full(&b, None, "empty", json!([])),
            {"uri":"../bad.rs","version":null,"kind":"full","items":[]}
        ]),
    );
    assert_eq!(app.reported_issues().len(), 1);
    refresh(&mut app);
    app.services.reports.invalidate_workspace_path(&b);
    app.rebuild_reports();
    workspace_reply(&mut app, json!([unchanged(&b, "two")]));
    assert!(app.services.reports.workspaces[&42].previous.is_empty());
    workspace_reply(&mut app, json!([unchanged(&b, "three")]));
    assert!(app.services.reports.workspaces.is_empty());
    assert!(app.reported_issues().is_empty());
    refresh(&mut app);
    workspace_reply(
        &mut app,
        json!([full(&b, None, "four", json!([marker(1)]))]),
    );
    app.pull_reports(None, true);
    assert!(app.services.reports.workspaces[&42].previous.is_empty());
}

#[cfg(unix)]
#[test]
fn redirected_files_do_not_publish_outside_the_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let (mut app, _, _, _) = fixture(&win, &root);
    let external = tempfile::NamedTempFile::new().unwrap();
    let path = root.join("linked.rs");
    std::os::unix::fs::symlink(external.path(), &path).unwrap();
    workspace_reply(
        &mut app,
        json!([full(&path, None, "linked", json!([marker(0)]))]),
    );
    assert!(app.reported_issues().is_empty());
}
