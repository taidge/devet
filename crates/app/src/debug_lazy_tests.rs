//! A single stand-alone DAP fixture exercises the real launch, settings and
//! worker paths. For a manual run, launch without arguments and watch "record".
use super::*;
use dap::{Snapshot, VariableAction as Op, WatchNode};

const LAZY_ADAPTER: &str = r##"
use std::io::{self, BufRead, Read, Write};

fn number(req: &str, key: &str) -> usize {
    req.split_once(&format!(r#""{key}":"#)).unwrap().1
        .split([',', '}']).next().unwrap().parse().unwrap()
}
fn reply(id: usize, cmd: &str, body: &str) -> String {
    format!(r#""type":"response","request_seq":{id},"command":"{cmd}","success":true,"body":{body}"#)
}
fn row(name: &str, value: &str, reference: usize, lazy: bool) -> String {
    format!(r#"{{"name":"{name}","value":"{value}","variablesReference":{reference},"presentationHint":{{"lazy":{lazy}}}}}"#)
}
fn vars(rows: Vec<String>) -> String {
    format!(r#"{{"variables":[{}]}}"#,rows.join(","))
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
    let mut delayed = vec![];
    let mut failed = [false; 2];
    let mut outer_locals = false;
    let mut outer_watch = false;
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
        let body: String = match cmd {
            "initialize" => r#"{"supportsConfigurationDoneRequest":true}"#.into(),
            "threads" => r#"{"threads":[{"id":5,"name":"worker"}]}"#.into(),
            "stackTrace" => r#"{"stackFrames":[{"id":42,"name":"inner","line":1,"column":1},{"id":43,"name":"outer","line":2,"column":1}],"totalFrames":2}"#.into(),
            "scopes" if number(req,"frameId")==42 => r#"{"scopes":[{"name":"Locals","variablesReference":10}]}"#.into(),
            "scopes" => r#"{"scopes":[{"name":"Locals","variablesReference":40}]}"#.into(),
            "evaluate" if number(req,"frameId")==43 => {
                outer_watch = true;
                r#"{"result":"outer-watch","variablesReference":0}"#.into()
            }
            "evaluate" => r#"{"result":"deferred","presentationHint":{"lazy":true},"variablesReference":20}"#.into(),
            "variables" => {
                let reference = number(req, "variablesReference");
                let (base, prefix, page) = if (30..40).contains(&reference) { (30, "watch", 64) } else { (10, "local", 200) };
                if matches!(reference, 10 | 14 | 15 | 30 | 34 | 35 | 40) {
                    assert_eq!(number(req, "count"), page);
                } else {
                    assert!(!req.contains("\"start\":") && !req.contains("\"count\":"));
                }
                match reference {
                    10 | 30 => vars(vec![
                        row("item", "first", base+1, true),
                        row("item", "second", base+2, true),
                        row("retry", "pending", base+3, true),
                        format!(r#"{{"name":"batch","value":"array","variablesReference":{},"indexedVariables":{}}}"#,base+4,page+2),
                    ]),
                    11 | 31 => vars(vec![row("alias", &format!("{prefix}-A"), base+5, false)]),
                    12 | 32 => vars(vec![row("alias", &format!("{prefix}-B"), 0, false)]),
                    13 | 33 => {
                        if !std::mem::replace(&mut failed[(base-10)/20], true) {
                            send(format!(r#""type":"response","request_seq":{id},"command":"variables","success":false,"message":"retry this lazy value""#));
                            continue;
                        }
                        vars(vec![row("alias", &format!("{prefix}-ok"), 0, false)])
                    }
                    14 | 34 => {
                        let start = number(req,"start");
                        if start == 0 {
                            let mut rows = vec![row("head", "unresolved", base+6, true)];
                            rows.extend((1..page).map(|i| row(&format!("[{i}]"), &i.to_string(), 0, false)));
                            vars(rows)
                        } else {
                            assert_eq!(start, page);
                            vars(vec![row("tail", "unresolved", base+7, true), row("delayed", "waiting", base+8, true)])
                        }
                    }
                    15 | 35 => vars(vec![row("leaf", "nested", 0, false)]),
                    16 | 36 => vars(vec![row("alias", &format!("{prefix}-head"), 0, false)]),
                    17 | 37 => vars(vec![row("alias", &format!("{prefix}-tail"), 0, false)]),
                    18 | 38 => {
                        delayed.push(id);
                        if delayed.len() == 2 {
                            send(r#""type":"event","event":"output","body":{"output":"two lazy requests held\n"}"#.into());
                        }
                        continue;
                    }
                    20 => vars(vec![row("actual", "resolved-root", 30, false)]),
                    40 => {
                        outer_locals = true;
                        vars(vec![row("item", "outer-local", 0, false)])
                    }
                    _ => panic!("unexpected request {req}"),
                }
            }
            _ => "{}".into(),
        };
        send(reply(id, cmd, &body));
        match cmd {
            "launch" => send(r#""type":"event","event":"initialized","body":{}"#.into()),
            "configurationDone" => send(r#""type":"event","event":"stopped","body":{"reason":"entry","threadId":5,"allThreadsStopped":true}"#.into()),
            "disconnect" => return,
            _ if outer_locals && outer_watch && !delayed.is_empty() => {
                for old in delayed.drain(..).rev() {
                    send(reply(old, "variables", &vars(vec![row("alias","late",0,false)])));
                }
                send(r#""type":"event","event":"output","body":{"output":"old replies delivered\n"}"#.into());
            }
            _ => {}
        }
    }
}
"##;

fn settings(root: &Path, mode: &str, accessibility: &str) {
    let config = root.join(".vscode");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.json"),
        json!({
            "debug.autoExpandLazyVariables": mode,
            "editor.accessibilitySupport": accessibility,
        })
        .to_string(),
    )
    .unwrap();
}

fn local<'a>(s: &'a Snapshot, name: &str) -> Option<&'a dap::Variable> {
    s.variables.iter().find(|v| v.name == name)
}

fn child<'a>(s: &'a Snapshot, name: &str) -> Option<&'a dap::WatchChild> {
    s.watches.first()?.children.iter().find(|v| v.name == name)
}

fn watch_action(app: &App, node: &WatchNode, op: Op) -> Action {
    let s = &app.debug.state;
    Action::WatchTree(
        app.debug.serial,
        s.paused_at().unwrap(),
        s.watch_version,
        node.target,
        node.key,
        op,
    )
}

fn actions(app: &App, name: &str, op: Op) -> [Action; 2] {
    let s = &app.debug.state;
    let variable = local(s, name).unwrap();
    let watch = child(s, name).unwrap();
    assert!(
        variable.allows(op) && watch.node.allows(op),
        "{name}: {op:?}"
    );
    [
        Action::DebugVariable(
            app.debug.serial,
            s.paused_at().unwrap(),
            variable.tree.key,
            op,
        ),
        watch_action(app, &watch.node, op),
    ]
}

fn both(app: &mut App, name: &str, op: Op) {
    for action in actions(app, name, op) {
        app.act(action).unwrap();
    }
}

fn launch(app: &mut App, root: &Path, adapter: &Path, enabled: bool) {
    app.set_watches(vec![Watch::new("record".into())]).unwrap();
    app.launch_debugger(dap::Launch {
        adapter: adapter.to_owned(),
        args: vec![],
        root: root.to_owned(),
        adapter_id: "lazy-test".into(),
        arguments: json!({}),
        points: Default::default(),
    })
    .unwrap();
    wait(app, "lazy watch root and locals", |s| {
        local(s, "item").is_some()
            && s.watches.first().and_then(|w| w.value.as_deref()) == Some("resolved-root")
    });
    let s = &app.debug.state;
    assert_eq!(s.auto_expand_lazy, enabled);
    let watch = &s.watches[0];
    assert!(!watch.node.lazy && !watch.node.expanded && watch.children.is_empty());
    app.act(watch_action(app, &watch.node, Op::Toggle)).unwrap();
    wait(app, "visible watch children", |s| {
        child(s, "batch").is_some()
    });
}

fn mode(app: &mut App, command: &str, enabled: bool) {
    app.cmd(command).unwrap();
    wait(app, command, |s| s.auto_expand_lazy == enabled);
}

fn stop(app: &mut App) {
    app.cmd("debugStop").unwrap();
    wait(app, "lazy adapter exit", |s| s.phase == Phase::Ended);
    assert!(app.debug.client.is_none());
}

fn manual_then_auto(root: &Path, adapter: &Path) {
    // Explicit off overrides accessibility. Only the watch root is evaluated.
    settings(root, "off", "on");
    let win = WindowApp::new();
    let mut app = create(&win, root);
    launch(&mut app, root, adapter, false);
    let s = &app.debug.state;
    assert_eq!(s.variables.iter().filter(|v| v.tree.lazy).count(), 3);
    assert_eq!(
        s.watches[0].children.iter().filter(|v| v.node.lazy).count(),
        3
    );
    both(&mut app, "item", Op::Evaluate);
    wait(&mut app, "manual evaluation opens both child lists", |s| {
        local(s, "leaf").is_some() && child(s, "leaf").is_some()
    });
    let s = &app.debug.state;
    assert!(local(s, "item").unwrap().expanded);
    assert!(child(s, "item").unwrap().node.expanded);
    assert!(
        s.variables
            .iter()
            .any(|v| v.value == "second" && v.allows(Op::Evaluate))
    );
    assert!(
        s.watches[0]
            .children
            .iter()
            .any(|v| v.value == "second" && v.node.allows(Op::Evaluate))
    );
    mode(&mut app, "debugLazyAuto", true);
    wait(
        &mut app,
        "accessibility enables the other deferred values",
        |s| {
            s.variables.iter().any(|v| v.value == "local-B")
                && s.watches[0].children.iter().any(|v| v.value == "watch-B")
        },
    );
    settings(root, "auto", "off");
    mode(&mut app, "debugLazyReload", false);
    both(&mut app, "batch", Op::Toggle);
    wait(
        &mut app,
        "pages loaded under the reloaded preference",
        |s| local(s, "head").is_some() && child(s, "head").is_some(),
    );
    let s = &app.debug.state;
    assert!(local(s, "head").unwrap().allows(Op::Evaluate));
    assert!(child(s, "head").unwrap().node.allows(Op::Evaluate));
    stop(&mut app);
}

fn automatic_pages(root: &Path, adapter: &Path) {
    settings(root, "on", "off");
    let win = WindowApp::new();
    let mut app = create(&win, root);
    launch(&mut app, root, adapter, true);
    wait(
        &mut app,
        "independent automatic evaluations and failures",
        |s| {
            local(s, "retry").is_some_and(|v| v.allows(Op::Retry))
                && child(s, "retry").is_some_and(|v| v.node.allows(Op::Retry))
                && s.variables
                    .iter()
                    .filter(|v| v.name == "item" && !v.tree.lazy)
                    .count()
                    == 2
                && s.watches[0]
                    .children
                    .iter()
                    .filter(|v| v.name == "item" && !v.node.lazy)
                    .count()
                    == 2
        },
    );
    let s = &app.debug.state;
    let locals: Vec<_> = s.variables.iter().filter(|v| v.name == "item").collect();
    let fields = &s.watches[0].children;
    assert_eq!(
        [locals[0].value.as_str(), locals[1].value.as_str()],
        ["local-A", "local-B"]
    );
    assert_eq!(
        [fields[0].value.as_str(), fields[1].value.as_str()],
        ["watch-A", "watch-B"]
    );
    assert_ne!(locals[0].tree.key, locals[1].tree.key);
    assert_ne!(fields[0].node.key, fields[1].node.key);
    assert!(locals[0].allows(Op::Toggle) && !locals[0].expanded);
    assert!(fields[0].node.allows(Op::Toggle) && !fields[0].node.expanded);
    assert!(local(s, "leaf").is_none() && child(s, "leaf").is_none());
    let retry = actions(&app, "retry", Op::Retry);
    for action in &retry {
        app.act(action.clone()).unwrap();
    }
    wait(&mut app, "manual retry resolves the two errors", |s| {
        local(s, "retry").is_some_and(|v| v.value == "local-ok")
            && child(s, "retry").is_some_and(|v| v.value == "watch-ok")
    });
    for action in retry {
        assert!(app.act(action).is_err());
    }

    mode(&mut app, "debugLazyOff", false);
    both(&mut app, "batch", Op::Toggle);
    wait(&mut app, "manual first pages", |s| {
        local(s, "head").is_some() && child(s, "head").is_some()
    });
    let s = &app.debug.state;
    assert_eq!(local(s, "batch").unwrap().tree.loaded, 200);
    assert_eq!(child(s, "batch").unwrap().node.loaded, 64);
    assert!(local(s, "tail").is_none() && child(s, "tail").is_none());
    let stale = actions(&app, "head", Op::Evaluate);
    mode(&mut app, "debugLazyOn", true);
    wait(&mut app, "resolve the already loaded page", |s| {
        local(s, "head").is_some_and(|v| v.value == "local-head")
            && child(s, "head").is_some_and(|v| v.value == "watch-head")
    });
    for action in stale {
        assert!(app.act(action).is_err());
    }
    both(&mut app, "batch", Op::More);
    wait(
        &mut app,
        "resolve new pages with two replies in flight",
        |s| {
            local(s, "tail").is_some_and(|v| v.value == "local-tail")
                && child(s, "tail").is_some_and(|v| v.value == "watch-tail")
                && s.output
                    .iter()
                    .any(|line| line.contains("two lazy requests held"))
        },
    );
    let s = &app.debug.state;
    assert_eq!(local(s, "batch").unwrap().tree.loaded, 202);
    assert_eq!(child(s, "batch").unwrap().node.loaded, 66);
    assert!(local(s, "delayed").unwrap().tree.loading);
    assert!(child(s, "delayed").unwrap().node.loading);
    let old = actions(&app, "batch", Op::Toggle);
    app.cmd("debugStackNext").unwrap();
    wait(
        &mut app,
        "old lazy responses after both new frame values",
        |s| {
            s.frame == Some(43)
                && s.output
                    .iter()
                    .any(|line| line.contains("old replies delivered"))
        },
    );
    let s = &app.debug.state;
    assert_eq!(local(s, "item").unwrap().value, "outer-local");
    assert!(s.variables.iter().all(|v| v.value != "late" && v.depth < 2));
    assert_eq!(s.watches[0].value.as_deref(), Some("outer-watch"));
    assert!(s.watches[0].children.is_empty());
    for action in old {
        assert!(app.act(action).is_err());
    }
    stop(&mut app);
}

#[test]
#[ignore = "builds a temporary Rust DAP adapter and exercises two real worker sessions"]
fn lazy_variables_and_watch_follow_settings_and_ignore_old_frame_replies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let adapter = super::variables_tests::compile(&root, "lazy_adapter", LAZY_ADAPTER);
    manual_then_auto(&root, &adapter);
    automatic_pages(&root, &adapter);
}
