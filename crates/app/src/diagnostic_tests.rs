use super::*;

fn marker(line: usize) -> Value {
    json!({"range":{"start":{"line":line,"character":1},"end":{"line":line,"character":4}},
        "severity":1,"message":"missing variable\nuse a local","source":"rustc","code":"E0425","data":{"fix":88}})
}

fn inject(app: &mut App, path: &Path, items: Value) {
    app.services
        .reports
        .sources
        .entry(path.into())
        .or_default()
        .entry(42)
        .or_default()
        .push = Some(Batch::new(items, None));
    app.rebuild_reports();
}

#[test]
fn groups_filter_related_side_and_late_row_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = root.join("one.rs");
    let b = root.join("two.rs");
    for file in [&a, &b] {
        std::fs::write(file, "first\nsecond\n").unwrap();
    }
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(a.clone(), None).unwrap();
    let mut d = marker(1);
    d["relatedInformation"] = json!([{"location":{"uri":Url::from_file_path(&b).unwrap().as_str(),
         "range":marker(0)["range"]},"message":"declared here"}]);
    inject(&mut app, &a, json!([d]));
    app.cmd("showProblems").unwrap();
    let ui = app.ui.tools.problems;
    let rows = ui.rows.get_untracked();
    assert_eq!(rows.len(), 2);
    assert!(rows[1].detail.contains("rustc E0425"));
    let stale = rows[1].action.clone();
    for (q, count) in [
        ("@source:other", "0 / 1"),
        ("@source:rustc E0425", "1 / 1"),
        ("@source:rustc *.rs", "1 / 1"),
    ] {
        set(ui.query, q.into());
        app.act(Action::FieldChanged(Focus::Problems)).unwrap();
        assert_eq!(ui.count.get_untracked(), count);
    }
    assert!(app.act(stale).is_err());
    app.cmd("problemActive").unwrap();
    app.cmd("problemExpand").unwrap();
    assert_eq!(ui.rows.get_untracked().len(), 3);
    app.cmd("problemDown").unwrap();
    assert!(ui.detail.get_untracked().contains("declared here"));
    app.cmd("problemSide").unwrap();
    assert_eq!(app.panes.other, app.tabs.find_path(&a));
    assert_eq!(
        app.location().unwrap(),
        Location {
            path: b,
            line: 1,
            column: 2
        }
    );
    assert!(ui.rows.get_untracked().is_empty());
    app.cmd("problemClear").unwrap();
    app.cmd("problemCollapse").unwrap();
    assert_eq!(ui.rows.get_untracked().len(), 1);
    app.cmd("nextProblem").unwrap();
    assert_eq!(
        app.location().unwrap(),
        Location {
            path: a,
            line: 2,
            column: 2
        }
    );
    assert_eq!(ui.rows.get_untracked().len(), 2);
}

#[test]
fn clearing_tasks_preserves_language_markers_and_paging() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = root.join("one.rs");
    std::fs::write(&a, "first\nsecond\n").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(a.clone(), None).unwrap();
    app.jobs.problems.push(devet_tasks::matcher::Problem {
        path: a.clone(),
        line: 1,
        column: 1,
        severity: 2,
        message: "task".into(),
    });
    inject(&mut app, &a, json!([marker(1)]));
    let ui = app.ui.tools.problems;
    assert_eq!(ui.count.get_untracked(), "2 / 2");
    assert_eq!(app.ui.viewport.diagnostic_at(1, 1).unwrap().source, "Task");
    app.reset_jobs();
    assert!(app.ui.viewport.diagnostic_at(1, 1).is_none());
    assert!(app.ui.viewport.diagnostic_at(2, 2).is_some());
    inject(&mut app, &a, Value::Array((0..502).map(marker).collect()));
    app.cmd("problemTable").unwrap();
    assert_eq!(ui.rows.get_untracked().len(), 501);
    app.cmd("problemLast").unwrap();
    let rows = ui.rows.get_untracked();
    assert_eq!(rows.len(), 3);
    assert!(rows[2].active && rows[2].detail.contains(":502:2"));
    app.act(rows[0].action.clone()).unwrap();
    assert_eq!(ui.rows.get_untracked().len(), 501);
}

#[test]
fn full_unchanged_empty_and_late_diagnostics_are_versioned_per_channel() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = root.join("one.rs");
    std::fs::write(&a, "first\nsecond\n").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.open(a.clone(), None).unwrap();
    let id = app.tabs.active.unwrap();
    app.services
        .servers
        .insert("rust".into(), controlled(&root, 42));
    app.services.tracked.insert(
        id,
        Synced {
            path: a.clone(),
            revision: app.tabs.current().unwrap().revision,
            version: 1,
            language: "rust".into(),
            semantic: Default::default(),
            inlays: Default::default(),
            lenses: Default::default(),
            outline: Default::default(),
        },
    );
    let refresh = |app: &mut App| {
        app.language_event(42, Event::RefreshDiagnostics);
        app.services.reports.pending[&id].token
    };
    let reply = |app: &mut App, token, result| {
        app.language_event(
            42,
            Event::Reply {
                token,
                result: Ok(result),
            },
        )
    };
    let first = refresh(&mut app);
    let second = refresh(&mut app);
    let full = json!({"kind":"full","resultId":"a","items":[marker(0)]});
    reply(&mut app, first, full.clone());
    assert!(app.services.issues.is_empty());
    reply(&mut app, second, full.clone());
    assert_eq!(app.services.action_issues[&id][0]["data"]["fix"], 88);
    let third = refresh(&mut app);
    assert_eq!(
        app.services.reports.pending[&id].previous.as_deref(),
        Some("a")
    );
    reply(&mut app, third, json!({"kind":"unchanged","resultId":"b"}));
    app.pushed_report(42, a.clone(), Some(1), json!([marker(0), marker(1)]));
    assert_eq!(app.reported_issues().len(), 2);
    assert_eq!(app.services.action_issues[&id].as_array().unwrap().len(), 2);
    app.pushed_report(42, a.clone(), Some(0), json!([]));
    assert_eq!(app.reported_issues().len(), 2);
    app.pushed_report(42, a.clone(), Some(1), json!([]));
    assert_eq!(app.reported_issues().len(), 1);
    let fourth = refresh(&mut app);
    assert_eq!(
        app.services.reports.pending[&id].previous.as_deref(),
        Some("b")
    );
    reply(&mut app, fourth, json!({"kind":"full","items":[]}));
    assert!(app.services.issues.is_empty() && app.services.action_issues.is_empty());
    let old = refresh(&mut app);
    app.services.tracked.get_mut(&id).unwrap().version = 2;
    reply(&mut app, old, full);
    assert!(app.services.issues.is_empty());
    app.pushed_report(42, a, Some(2), json!([marker(0)]));
    app.language_event(42, Event::Stopped("closed".into()));
    assert!(app.reported_issues().is_empty());
}

#[path = "workspace_diagnostic_tests.rs"]
mod workspace_tests;

#[test]
fn preview_reports_are_versioned_independently_of_main_and_task_marks() {
    let win = WindowApp::new();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, id, path) = semantic::preview_fixture(&win, tmp.path());
    let view = app.ui.references[app.panes.right as usize].editor;
    let version = app.services.tracked[&id].version;
    let token = app.services.reports.pending[&id].token;
    let full = json!({"kind":"full","resultId":"private","items":[marker(0)]});
    assert!(app.diagnostic_reply(42, token, &Ok(full)));
    assert_eq!(view.diagnostic_at(1, 2).unwrap().source, "rustc");
    assert!(app.ui.viewport.diagnostic_at(1, 2).is_none());
    assert_eq!(app.services.action_issues[&id][0]["data"]["fix"], 88);

    app.pull_one(id, false);
    let stale = app.services.reports.pending[&id].token;
    assert!(app.focus_reference_editor(true));
    app.reference_edit(|d, e| e.insert(d, "changed")).unwrap();
    assert_eq!(app.tabs.find_path(&path), Some(id));
    let current = app.services.tracked[&id].version;
    assert_ne!(current, version);
    assert!(view.diagnostic_at(1, 2).is_none());
    app.diagnostic_reply(42, stale, &Ok(json!({"kind":"unchanged","resultId":"old"})));
    app.pushed_report(42, path.clone(), Some(version), json!([marker(0)]));
    assert!(view.diagnostic_at(1, 2).is_none());
    app.pushed_report(42, path.clone(), Some(current), json!([marker(1)]));
    // The old pull is retained by Problems until replaced, but its positions
    // must not leak into the new preview via the current push.
    assert!(view.diagnostic_at(1, 2).is_none());
    assert!(view.diagnostic_at(2, 2).is_some());
    app.jobs.problems.push(devet_tasks::matcher::Problem {
        path,
        line: 1,
        column: 1,
        severity: 2,
        message: "task".into(),
    });
    app.refresh_problems();
    app.mark_embedded(view, Some(id));
    assert_eq!(view.diagnostic_at(1, 1).unwrap().source, "Task");
    assert!(view.diagnostic_at(2, 2).is_some());
    app.mark_embedded(view, None);
    assert!(view.diagnostic_at(1, 1).is_none() && view.diagnostic_at(2, 2).is_none());
}

#[test]
#[ignore = "requires clangd configured with DEVET_LSP_CPP"]
fn clangd_problems_workbench_controls_and_keyboard() {
    use glory::render::Event as UiEvent;
    use wingy::keyboard::{Key, KeyCode, ModifiersState as Mods, NamedKey as K, PhysicalKey};
    server("cpp").expect("Set DEVET_LSP_CPP to clangd");
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let a = root.join("invoice.cpp");
    std::fs::write(
        &a,
        "int invoice(int units) {
    return units * price;
}

int main() {
    int total = invoice(3);
    return total + tax;
}",
    )
    .unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1280, 800, 1.).unwrap();
    let mut app = create(&win, &root);
    app.services.enabled = true;
    app.open(a, None).unwrap();
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    super::super::tests::wait_for(&mut app, 25, |a| {
        [2, 7]
            .iter()
            .all(|&line| a.reported_issues().iter().any(|i| i.at.line == line))
    });
    app.act(Action::Cmd("problems".into())).unwrap();
    settle();
    let named = |prefix: &str| {
        let tree = win.app().tree();
        let mut pending = tree.roots().to_vec();
        while let Some(id) = pending.pop() {
            let node = tree.node(id).unwrap();
            if node
                .descriptor
                .view()
                .name
                .as_deref()
                .is_some_and(|s| s.starts_with(prefix))
            {
                return id;
            }
            pending.extend_from_slice(&node.children);
        }
        panic!("No control matching {prefix}")
    };
    let pb = app.ui.tools.problems;
    assert_eq!(app.focus, Focus::Problems);
    let bounds = |id| {
        let (tx, rx) = mpsc::channel();
        win.app()
            .scope()
            .request(Query::Bounds(id), move |result| {
                if let Ok(QueryValue::Bounds(rect)) = result {
                    let _ = tx.send(rect);
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    let input = bounds(pb.node.get_untracked().unwrap());
    let row = bounds(named("Error selected,"));
    let detail = bounds(named("Problem details"));
    eprintln!("clangd native Problems: input {input:?} row {row:?} details {detail:?}");
    assert!(
        input.width > 100.
            && input.height >= 20.
            && row.y >= input.y + input.height
            && row.width > 160.
            && row.height >= 20.
    );
    assert!(detail.width > 100. && detail.height > 30. && detail.x >= row.x + row.width - 1.);
    win.app()
        .dispatch(
            named("Switch between file tree and table"),
            UiEvent::Activate,
        )
        .unwrap();
    app.poll();
    settle();
    assert!(pb.options.get_untracked().table);
    let key = |app: &mut App, key, code, mods| {
        let cmd = native::problem_key(&Key::Named(key), PhysicalKey::Code(code), mods, "").unwrap();
        app.act(Action::Cmd(cmd.into())).unwrap();
        settle();
    };
    set(pb.query, "tax".into());
    app.act(Action::FieldChanged(Focus::Problems)).unwrap();
    settle();
    assert_eq!(pb.rows.get_untracked().len(), 1);
    assert!(pb.detail.get_untracked().contains("invoice.cpp:7:"));
    key(&mut app, K::Escape, KeyCode::Escape, Mods::empty());
    assert!(pb.query.get_untracked().is_empty());
    key(&mut app, K::ArrowDown, KeyCode::ArrowDown, Mods::empty());
    assert!(pb.detail.get_untracked().contains("invoice.cpp:7:"));
    key(&mut app, K::Enter, KeyCode::Enter, Mods::CONTROL);
    assert!(app.panes.other.is_some());
    assert_eq!(app.location().unwrap().line, 7);
    app.cmd("problemFocus").unwrap();
    key(&mut app, K::F8, KeyCode::F8, Mods::SHIFT);
    assert_eq!(app.location().unwrap().line, 2);
    app.services.shutdown();
}

pub(in crate::app::services) fn verify_live(app: &mut App) {
    let id = app.tabs.active.unwrap();
    let server = app.services.session(id).unwrap();
    let (session, pull) = (server.id, server.can_pull);
    let before = app.location().unwrap();
    app.cmd("showProblems").unwrap();
    if pull {
        app.language_event(session, Event::RefreshDiagnostics);
        super::super::tests::wait_for(app, 32, |app| {
            !app.services.reports.pending.contains_key(&id)
        });
        assert!(
            app.services.reports.sources[&before.path][&session]
                .pull
                .is_some()
        );
    }
    let ui = app.ui.tools.problems;
    assert!(
        ui.rows
            .get_untracked()
            .iter()
            .any(|r| r.icon == "error" && r.detail.contains("main.rs:5:"))
    );
    app.cmd("problemErrors").unwrap();
    assert!(!ui.rows.get_untracked().iter().any(|r| r.icon == "error"));
    app.cmd("problemClear").unwrap();
    app.cmd("hidePanel").unwrap();
    assert_eq!(app.location().unwrap(), before);
    eprintln!(
        "Verified rust-analyzer Problems panel and severity filters, pull supported = {pull}"
    );
}
