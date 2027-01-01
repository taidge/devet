use super::*;
use dap::ValueTarget;

fn edit_child(app: &App, key: u64) -> Action {
    let state = &app.debug.state;
    Action::EditDebugValue(
        app.debug.serial,
        state.paused_at().unwrap(),
        ValueTarget::WatchChild {
            version: state.watch_version,
            key,
        },
    )
}

fn menu(app: &App, key: u64) -> Action {
    let state = &app.debug.state;
    Action::WatchMenu(
        app.debug.serial,
        state.paused_at(),
        state.watch_version,
        0,
        key,
    )
}

fn command(app: &App, label: &str) -> Option<Action> {
    app.ui
        .choices
        .get_untracked()
        .iter()
        .find(|row| row.label == label)
        .map(|row| row.action.clone())
}

/// Use the temporary record owned by verify_real_watch. A missing evaluateName
/// must never cause the editor to synthesize "record.position.x" from labels.
pub(super) fn verify_lldb_child(app: &mut App) {
    let state = &app.debug.state;
    let at = state.paused_at().unwrap();
    let child = state.watches[0]
        .children
        .iter()
        .find(|c| c.depth == 2 && c.name == "x")
        .unwrap();
    let key = child.node.key;
    let target = ValueTarget::WatchChild {
        version: state.watch_version,
        key,
    };
    let edit = edit_child(app, key);
    if !state.can_set_value(&target) {
        eprintln!(
            "LLDB Watch record.position.x is not writable: supportsSetExpression={}, evaluateName={:?}, readOnly={}, lazy={}, loading={}",
            state.supports_set_expression,
            child.evaluate_name(),
            child.read_only,
            child.node.lazy,
            child.node.loading
        );
        assert!(app.act(edit).is_err());
        return;
    }
    eprintln!("LLDB Watch setExpression for {:?}", child.evaluate_name());
    app.act(edit.clone()).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugValue");
    submit(app, "47").unwrap();
    wait(app, "set the nested watch value", |s| {
        s.value_write
            .as_ref()
            .is_some_and(|w| w.target == target && w.result.is_some())
    });
    let write = app.debug.state.value_write.as_ref().unwrap();
    if let Some(Err(error)) = &write.result {
        eprintln!("LLDB rejected the supplied child expression: {error}");
        assert_eq!(app.ui.filter.get_untracked(), "47");
        app.cmd("dismiss").unwrap();
        return;
    }
    wait(app, "restore nested fields after setExpression", |s| {
        s.watches[0]
            .children
            .iter()
            .any(|c| c.depth == 2 && c.name == "x" && c.node.key != key)
    });
    let state = &app.debug.state;
    assert_eq!(state.paused_at(), Some(at));
    for (name, expected) in [("x", "47"), ("y", "42")] {
        let field = state.watches[0]
            .children
            .iter()
            .find(|c| c.depth == 2 && c.name == name)
            .unwrap();
        assert_eq!(field.value.split_whitespace().next_back(), Some(expected));
    }
    assert!(app.act(edit).is_err());
    eprintln!("LLDB Watch refreshed record.position.x 31 → 47, sibling y remained 42");
}

// Manual fixture: launch without arguments, watch record, expand and edit the
// second "item" (22). "invalid" is rejected, "97" changes both views.
const WATCH_EDIT_ADAPTER: &str = r##"
use std::io::{self, BufRead, Read, Write};

fn number(req: &str, key: &str) -> usize {
    req.split_once(&format!(r#""{key}":"#)).unwrap().1
        .split([',', '}']).next().unwrap().parse().unwrap()
}
fn main() {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut seq = 0u64;
    let mut send = |message: String| {
        seq += 1;
        let json = format!(r#"{{"seq":{seq},{message}}}"#);
        write!(output, "Content-Length: {}\r\n\r\n{}", json.len(), json).unwrap();
        output.flush().unwrap();
    };
    let mut right = "22";
    loop {
        let mut header = String::new();
        if input.read_line(&mut header).unwrap() == 0 { return; }
        let size = header.strip_prefix("Content-Length: ").unwrap().trim().parse().unwrap();
        let mut data = vec![0u8; size];
        header.clear();
        input.read_line(&mut header).unwrap();
        input.read_exact(&mut data).unwrap();
        let req = std::str::from_utf8(&data).unwrap();
        let id = number(req, "seq");
        let cmd = req.split_once("\"command\":\"").unwrap().1.split('"').next().unwrap();
        let body = match cmd {
            "initialize" => r#"{"supportsConfigurationDoneRequest":true,"supportsSetVariable":true,"supportsSetExpression":true,"supportsClipboardContext":true}"#,
            "threads" => r#"{"threads":[{"id":5,"name":"worker"}]}"#,
            "stackTrace" => r#"{"stackFrames":[{"id":42,"name":"inner","line":1,"column":1}],"totalFrames":1}"#,
            "scopes" => r#"{"scopes":[{"name":"Locals","variablesReference":10}]}"#,
            "variables" if number(req,"variablesReference")==10 =>
                r#"{"variables":[{"name":"mirror","value":"@right@","variablesReference":0}]}"#,
            "variables" if number(req,"variablesReference")==20 => r#"{"variables":[
                {"name":"item","evaluateName":"table[4].left","value":"11","variablesReference":0},
                {"name":"item","evaluateName":"table[4].right","value":"@right@","variablesReference":0},
                {"name":"unresolved","value":"33","variablesReference":0},
                {"name":"frozen","evaluateName":"table[4].frozen","value":"44","presentationHint":{"attributes":["readOnly"]},"variablesReference":0}
            ]}"#,
            "evaluate" if req.contains(r#""context":"clipboard""#) => {
                assert_eq!(number(req,"frameId"),42);
                if req.contains(r#""expression":"table[4].right""#) {
                    r#"{"result":"precise right @right@","variablesReference":0}"#
                } else {
                    r#"{"result":"other row","variablesReference":0}"#
                }
            }
            "evaluate" if req.contains(r#""expression":"table[4].right""#) =>
                r#"{"result":"@right@","variablesReference":0}"#,
            "evaluate" => r#"{"result":"Record","variablesReference":20,"namedVariables":4}"#,
            "setVariable" => panic!("a watch child must not use setVariable"),
            "setExpression" => {
                assert_eq!(number(req,"frameId"),42);
                if !req.contains(r#""expression":"table[4].right""#) || !req.contains(r#""value":"97""#) {
                    send(format!(r#""type":"response","request_seq":{id},"command":"setExpression","success":false,"message":"expected 97 for table[4].right""#));
                    continue;
                }
                right = "97";
                r#"{"value":"@right@","variablesReference":0}"#
            }
            _ => "{}",
        };
        let body = body.replace("@right@", right);
        send(format!(r#""type":"response","request_seq":{id},"command":"{cmd}","success":true,"body":{body}"#));
        match cmd {
            "launch" => send(r#""type":"event","event":"initialized","body":{}"#.into()),
            "configurationDone" => send(r#""type":"event","event":"stopped","body":{"reason":"entry","threadId":5,"allThreadsStopped":true}"#.into()),
            "disconnect" => return,
            _ => {}
        }
    }
}
"##;

fn ready(s: &dap::Snapshot, value: &str) -> bool {
    s.variables
        .iter()
        .any(|v| v.name == "mirror" && v.value == value)
        && s.watches
            .first()
            .is_some_and(|w| w.children.len() == 4 && w.children[1].value == value)
}

#[test]
#[ignore = "builds a temporary DAP adapter for the Workbench and real protocol worker"]
fn dap_worker_sets_only_the_advertised_watch_child_and_keeps_rejected_draft() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let adapter =
        super::super::variables_tests::compile(&root, "watch_edit_adapter", WATCH_EDIT_ADAPTER);
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    add(&mut app, "record");
    app.launch_debugger(dap::Launch {
        adapter,
        args: vec![],
        root,
        adapter_id: "watch-edit-test".into(),
        arguments: json!({}),
        points: Default::default(),
    })
    .unwrap();
    wait(&mut app, "record watch", |s| {
        s.watches.first().is_some_and(|w| w.node.allows(Op::Toggle))
    });
    let expand = tree_action(&app, &app.debug.state.watches[0].node, Op::Toggle);
    app.act(expand).unwrap();
    wait(&mut app, "record fields and locals", |s| ready(s, "22"));
    let state = &app.debug.state;
    let version = state.watch_version;
    let at = state.paused_at().unwrap();
    let fields = &state.watches[0].children;
    assert_eq!(fields[0].name, fields[1].name);
    assert_eq!(fields[0].evaluate_name(), Some("table[4].left"));
    assert_eq!(fields[1].evaluate_name(), Some("table[4].right"));
    assert_eq!(fields[2].evaluate_name(), None);
    assert!(fields[3].read_only);
    let keys: Vec<_> = fields.iter().map(|c| c.node.key).collect();
    assert_ne!(keys[0], keys[1]);
    for &key in &keys[2..] {
        assert!(app.act(edit_child(&app, key)).is_err());
        app.act(menu(&app, key)).unwrap();
        assert!(command(&app, "Set Value").is_none());
        if key == keys[2] {
            assert!(command(&app, "Add to Watch").is_none());
            assert!(command(&app, "Copy Expression").is_none());
        }
        app.cmd("dismiss").unwrap();
    }
    // Send directly to the worker, leaving the workbench's native clipboard
    // request slot empty. Only examine the protocol snapshot.
    let key = keys[1];
    let token = 1234;
    app.debug
        .client
        .as_ref()
        .unwrap()
        .send(Control::CopyWatch {
            at,
            version,
            key,
            token,
        })
        .unwrap();
    wait(&mut app, "clipboard-context evaluate reply", |s| {
        s.copied_value.as_ref().is_some_and(|v| v.token == token)
    });
    let copied = app.debug.state.copied_value.as_ref().unwrap();
    assert_eq!(copied.watch_version, Some(version));
    assert_eq!((copied.at, copied.key), (at, key));
    assert_eq!(copied.text.as_deref(), Some("precise right 22"));
    let old_menu = menu(&app, key);
    let old_edit = edit_child(&app, key);
    app.act(old_menu.clone()).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugWatchMenu");
    for label in ["Copy Value", "Copy Expression", "Add to Watch"] {
        assert!(command(&app, label).is_some(), "missing {label}");
    }
    let set = command(&app, "Set Value").unwrap();
    app.act(set.clone()).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugValue");
    assert_eq!(app.ui.filter.get_untracked(), "22");
    submit(&mut app, "invalid").unwrap();
    wait(&mut app, "adapter refuses invalid expression value", |s| {
        s.value_write.as_ref().is_some_and(|w| w.result.is_some())
    });
    let write = app.debug.state.value_write.as_ref().unwrap();
    assert_eq!(write.target, ValueTarget::WatchChild { version, key });
    assert!(
        write
            .result
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap_err()
            .contains("expected 97")
    );
    let rejected = write.token;
    assert!(ready(&app.debug.state, "22"));
    assert_eq!(app.ui.palette.get_untracked(), "debugValue");
    assert_eq!(app.ui.filter.get_untracked(), "invalid");
    submit(&mut app, "97").unwrap();
    wait(
        &mut app,
        "setExpression and restored Watch and Locals",
        |s| {
            ready(s, "97")
                && s.value_write
                    .as_ref()
                    .is_some_and(|w| w.token != rejected && w.result == Some(Ok(())))
        },
    );
    assert!(app.ui.palette.get_untracked().is_empty());
    let refreshed = &app.debug.state.watches[0].children;
    assert_eq!(refreshed[0].value, "11");
    assert_ne!(refreshed[1].node.key, key);
    let new_key = refreshed[1].node.key;
    for stale in [old_menu, old_edit, set] {
        assert!(app.act(stale).is_err());
    }
    app.act(menu(&app, new_key)).unwrap();
    app.act(command(&app, "Add to Watch").unwrap()).unwrap();
    wait(&mut app, "add the exact child expression", |s| {
        s.watches
            .iter()
            .any(|w| w.expression == "table[4].right" && w.value.as_deref() == Some("97"))
    });
    assert_eq!(names(&app), ["record", "table[4].right"]);
    app.cmd("debugStop").unwrap();
    wait(&mut app, "watch assignment fixture exit", |s| {
        s.phase == Phase::Ended
    });
    assert!(app.debug.client.is_none());
}
