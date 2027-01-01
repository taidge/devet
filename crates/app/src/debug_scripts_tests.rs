use super::*;

#[test]
fn script_picker_keeps_original_indices_and_expires_on_revision_or_session_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    let files = ["main", "vendor"].map(|dir| root.join(dir).join("shared.rs"));
    for (i, path) in files.iter().enumerate() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("// source {i}\n")).unwrap();
    }
    let session = 8;
    let revision = 3;
    app.debug.serial = session;
    app.debug.state = dap::Snapshot {
        session_id: session,
        phase: Phase::Running,
        scripts: dap::Scripts {
            revision,
            items: std::sync::Arc::new(
                files
                    .iter()
                    .zip(["project", "Dependency"])
                    .map(|(path, origin)| dap::Script {
                        name: "shared.rs".into(),
                        path: Some(path.clone()),
                        origin: origin.into(),
                        ..Default::default()
                    })
                    .collect(),
            ),
            ..Default::default()
        },
        ..Default::default()
    };
    app.debug_sidebar();
    // An adapter may send loadedSource events without supporting a full list.
    assert!(
        app.cmd("debugScriptsRefresh")
            .unwrap_err()
            .contains("support")
    );
    app.cmd("debugScriptPick").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugScriptPick");
    for query in ["SHARED.rs", "vendor", "dependency"] {
        app.act(Action::Filter(query.into())).unwrap();
        let choices = app.ui.choices.get_untracked();
        let indices: Vec<_> = choices
            .iter()
            .filter_map(|row| match &row.action {
                Action::DebugScript(id, rev, Some(index)) => {
                    assert_eq!((*id, *rev), (session, revision));
                    Some(*index)
                }
                _ => None,
            })
            .collect();
        if query == "SHARED.rs" {
            assert_eq!(indices.len(), 2);
            assert!(indices.contains(&0) && indices.contains(&1));
        } else {
            assert_eq!(indices, [1]);
        }
    }
    let choose = app
        .ui
        .choices
        .get_untracked()
        .iter()
        .find(|row| row.action == Action::DebugScript(session, revision, Some(1)))
        .unwrap()
        .action
        .clone();
    app.act(choose.clone()).unwrap();
    assert!(!app.script_snapshot_open());
    assert_eq!(app.active().unwrap().0.path.as_ref(), Some(&files[1]));
    app.debug_script(session, revision, Some(0)).unwrap();
    assert_eq!(app.active().unwrap().0.path.as_ref(), Some(&files[0]));
    assert!(app.debug_script(session, revision, Some(2)).is_err());
    app.debug.state.scripts.revision += 1;
    assert!(app.act(choose.clone()).is_err());
    app.debug.serial += 1;
    app.debug.state.session_id = app.debug.serial;
    app.debug.state.scripts.revision = revision;
    assert!(app.act(choose).is_err());
    assert_eq!(app.active().unwrap().0.path.as_ref(), Some(&files[0]));
}

// A standalone std-only adapter: libtest's banner would corrupt the first
// Content-Length header if we used the current test binary as the worker.
// Only consume fields from our own DAP client's compact request envelope.
const ADAPTER: &str = r##"
use std::io::{self, BufRead, Read, Write};

fn main() {
    let shadow = std::env::args().nth(1).unwrap();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut seq = 0u64;
    let mut send = |message: String| {
        seq += 1;
        let json = format!(r#"{{"seq":{seq},{message}}}"#);
        write!(output, "Content-Length: {}\r\n\r\n{}", json.len(), json).unwrap();
        output.flush().unwrap();
    };
    let mut lists = 0;
    let mut reads = 0;
    loop {
        let mut header = String::new();
        if input.read_line(&mut header).unwrap() == 0 { return; }
        let size = header.strip_prefix("Content-Length: ").unwrap().trim().parse().unwrap();
        let mut data = vec![0u8; size];
        header.clear();
        input.read_line(&mut header).unwrap();
        input.read_exact(&mut data).unwrap();
        let req = std::str::from_utf8(&data).unwrap();
        let id: u64 = req.split_once("\"seq\":").unwrap().1.split([',','}']).next().unwrap().parse().unwrap();
        let cmd = req.split_once("\"command\":\"").unwrap().1.split('"').next().unwrap();
        let body = match cmd {
            "initialize" => r#"{"supportsConfigurationDoneRequest":true,"supportsLoadedSourcesRequest":true}"#,
            "loadedSources" => {
                lists += 1;
                if lists == 1 {
                    r#"{"sources":[{"name":"shadow.rs","path":"shadow.rs","origin":"engine","sourceReference":71}]}"#
                } else {
                    r#"{"sources":[{"name":"shadow.rs","path":"shadow.rs","origin":"engine","sourceReference":71},{"name":"added.rs","sourceReference":73}]}"#
                }
            }
            "threads" => r#"{"threads":[{"id":5,"name":"worker"}]}"#,
            "stackTrace" => r#"{"stackFrames":[{"id":42,"name":"generated","line":2,"column":4,"source":{"name":"shadow.rs","path":"shadow.rs","origin":"engine","sourceReference":71}}],"totalFrames":1}"#,
            "source" if req.contains("\"sourceReference\":74") => {
                r#"{"content":"// from console\n   message\n"}"#
            }
            "source" => {
                assert!(req.contains("\"sourceReference\":71"));
                reads += 1;
                if reads == 1 {
                    r#"{"content":"// generated\r\n🧪中target\n","mimeType":"text/plain"}"#
                } else {
                    r#"{"content":"// reloaded\nsecond version\n","mimeType":"text/plain"}"#
                }
            }
            "scopes" => r#"{"scopes":[]}"#,
            _ => "{}",
        };
        let body = body.replace(r#""path":"shadow.rs""#, &format!(r#""path":{shadow}"#));
        send(format!(r#""type":"response","command":"{cmd}","request_seq":{id},"success":true,"body":{body}"#));
        match cmd {
            "launch" => send(r#""type":"event","event":"initialized","body":{}"#.into()),
            "loadedSources" if lists == 1 => {
                send(r#""type":"event","event":"output","body":{"output":"generated message\n","source":{"path":"shadow.rs","sourceReference":74},"line":2,"column":4}"#.into());
                send(r#""type":"event","event":"loadedSource","body":{"reason":"new","source":{"name":"dynamic.rs","sourceReference":72}}"#.into());
                send(r#""type":"event","event":"stopped","body":{"reason":"entry","threadId":5,"allThreadsStopped":true}"#.into());
            }
            "disconnect" => return,
            _ => {}
        }
    }
}
"##;

#[test]
#[ignore = "builds a temporary std-only DAP adapter and launches the real protocol worker"]
fn dap_worker_resolves_frame_reference_and_refreshes_virtual_source_without_opening_disk() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let src = root.join("scripts_adapter.rs");
    let adapter = root.join(format!("scripts_adapter{}", env::consts::EXE_SUFFIX));
    std::fs::write(&src, ADAPTER).unwrap();
    let built = std::process::Command::new("rustc")
        .current_dir(&root)
        .arg("--edition=2021")
        .arg(&src)
        .arg("-o")
        .arg(&adapter)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let original = root.join("main.rs");
    let local = root.join("shadow.rs");
    std::fs::write(&original, "fn main() {}\n").unwrap();
    std::fs::write(&local, "// local file\n").unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.open(original.clone(), None).unwrap();
    app.launch_debugger(dap::Launch {
        adapter,
        args: vec![serde_json::to_string(&local).unwrap()],
        root: root.clone(),
        adapter_id: "scripts-test".into(),
        arguments: json!({}),
        points: Default::default(),
    })
    .unwrap();
    wait(
        &mut app,
        "virtual source at the selected stack frame",
        |s| s.scripts.reply.as_ref().is_some_and(|r| r.reference == 71),
    );
    let session = app.debug.serial;
    let scripts = &app.debug.state.scripts;
    assert!(scripts.supported);
    assert!(scripts.items.iter().any(|s| s.reference == 72));
    let revision = scripts.revision;
    let index = scripts
        .items
        .iter()
        .position(|s| s.reference == 71)
        .unwrap();
    assert_eq!(scripts.items[index].path.as_ref(), Some(&local));
    let old = Action::DebugScript(session, revision, Some(index));
    assert!(app.script_snapshot_open());
    assert!(app.script_execution_open());
    assert!(app.tabs.find_path(&local).is_none());
    let buffer = app.script_preview().unwrap().buffer();
    assert_eq!(buffer.text(), "// generated\r\n🧪中target\n");
    assert_eq!(buffer.cursor().head, buffer.text().find("target").unwrap());
    assert_eq!(buffer.cursor().anchor, buffer.cursor().head);
    app.cmd("closeDiff").unwrap();
    assert!(!app.script_snapshot_open());
    assert_eq!(app.active().unwrap().0.path.as_ref(), Some(&original));

    app.cmd("debugScriptsRefresh").unwrap();
    wait(&mut app, "refreshed source inventory", |s| {
        !s.scripts.pending && s.scripts.items.iter().any(|item| item.reference == 73)
    });
    assert!(app.act(old).is_err());
    let scripts = &app.debug.state.scripts;
    assert!(!scripts.items.iter().any(|s| s.reference == 72));
    let current = scripts
        .items
        .iter()
        .position(|s| s.reference == 71)
        .unwrap();
    app.act(Action::DebugScript(
        session,
        scripts.revision,
        Some(current),
    ))
    .unwrap();
    wait(
        &mut app,
        "a fresh copy of the same positive source reference",
        |s| {
            s.scripts.reply.as_ref().is_some_and(|r| {
                r.content
                    .as_deref()
                    .is_ok_and(|text| text.contains("reloaded"))
            })
        },
    );
    assert_eq!(
        app.script_preview().unwrap().buffer().text(),
        "// reloaded\nsecond version\n"
    );
    assert!(!app.script_execution_open());
    assert!(app.tabs.find_path(&local).is_none());
    app.cmd("closeDiff").unwrap();
    assert_eq!(app.active().unwrap().0.path.as_ref(), Some(&original));
    assert_eq!(std::fs::read_to_string(local).unwrap(), "// local file\n");
    // This source exists only on an output event. Its relative path also
    // resolves to the on-disk file, but the adapter reference wins.
    use wingy::keyboard::{Key, ModifiersState, NamedKey};
    set(app.ui.debug.console.query, "generated message".into());
    app.cmd("debugConsoleFind").unwrap();
    assert!(app.console_key(&Key::Named(NamedKey::Enter), ModifiersState::CONTROL, false));
    wait(&mut app, "console-only source", |s| {
        s.scripts.reply.as_ref().is_some_and(|r| r.reference == 74)
    });
    let buffer = app.script_preview().unwrap().buffer();
    assert!(buffer.text().starts_with("// from console"));
    assert_eq!(buffer.cursor().head, buffer.text().find("message").unwrap());
    assert!(!app.script_execution_open());
    assert_eq!(app.tabs.docs.len(), 1);
    app.cmd("debugStop").unwrap();
    wait(&mut app, "mock adapter disconnect", |s| {
        s.phase == Phase::Ended
    });
    assert!(app.debug.client.is_none());
    assert!(!app.script_snapshot_open());
}
