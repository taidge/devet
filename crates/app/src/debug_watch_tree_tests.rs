use super::*;

#[test]
fn watch_tree_requires_target_and_key_from_the_same_current_row() {
    let temp = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, temp.path());
    let mut watch = Watch::new("record".into());
    watch.value = Some("resolved".into());
    watch.node = WatchNode {
        key: 31,
        target: 41,
        loaded: 2,
        expanded: true,
        ..Default::default()
    };
    for (key, target) in [(32, 42), (33, 43)] {
        watch.children.push(WatchChild {
            name: "item".into(),
            depth: 1,
            node: WatchNode {
                key,
                target,
                lazy: true,
                ..Default::default()
            },
            ..Default::default()
        });
    }
    app.debug.serial = 7;
    app.debug.state = dap::Snapshot {
        session_id: 7,
        phase: Phase::Paused,
        thread: Some(5),
        frame: Some(12),
        stop_id: 9,
        watch_version: 4,
        watches: vec![watch],
        ..Default::default()
    };
    let at = app.debug.state.paused_at().unwrap();
    for (version, target, key, op) in [
        (4, 42, 33, Op::Evaluate), // Same label but another child's key.
        (4, 42, 32, Op::Toggle),
        (4, 41, 31, Op::More),
        (3, 42, 32, Op::Evaluate),
    ] {
        let error = app
            .act(Action::WatchTree(7, at, version, target, key, op))
            .unwrap_err();
        assert!(error.contains("Watch list changed"), "{error}");
    }
}

// Standalone DAP fixture for both the protocol worker and manual UI checks.
// Launch with no arguments, watch "record", expand it and evaluate its first
// item. More deliberately repeats page one. Retry returns the six missing
// fields. Evaluating the other item defers its reply until the caller is picked.
const WATCH_ADAPTER: &str = r##"
use std::io::{self, BufRead, Read, Write};

fn number(req: &str, key: &str) -> usize {
    req.split_once(&format!(r#""{key}":"#)).unwrap().1
        .split([',', '}']).next().unwrap().parse().unwrap()
}
fn reply(id: usize, cmd: &str, body: &str) -> String {
    format!(r#""type":"response","request_seq":{id},"command":"{cmd}","success":true,"body":{body}"#)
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
    let mut delayed = None;
    let mut repeated = false;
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
        let mut release = false;
        let page;
        let body: &str = match cmd {
            "initialize" => r#"{"supportsConfigurationDoneRequest":true}"#,
            "threads" => r#"{"threads":[{"id":5,"name":"worker"}]}"#,
            "stackTrace" => r#"{"stackFrames":[{"id":42,"name":"inner","line":1,"column":1},{"id":43,"name":"outer","line":2,"column":1}],"totalFrames":2}"#,
            "scopes" => r#"{"scopes":[]}"#,
            "evaluate" if number(req,"frameId")==43 => {
                release = true;
                r#"{"result":"fresh-frame","variablesReference":0}"#
            }
            "evaluate" => r#"{"result":"deferred","presentationHint":{"lazy":true},"variablesReference":20}"#,
            "variables" => match number(req, "variablesReference") {
                20 => {
                    assert!(!req.contains("\"start\":"));
                    r#"{"variables":[{"name":"actual","value":"resolved-root","variablesReference":30,"namedVariables":2}]}"#
                }
                30 => {
                    assert_eq!(number(req, "start"), 0);
                    assert_eq!(number(req, "count"), 64);
                    r#"{"variables":[{"name":"item","value":"first","variablesReference":40,"presentationHint":{"lazy":true}},{"name":"item","value":"second","variablesReference":41,"presentationHint":{"lazy":true}}]}"#
                }
                40 => {
                    assert!(!req.contains("\"count\":"));
                    r#"{"variables":[{"name":"alias","value":"resolved-child","variablesReference":50,"indexedVariables":70}]}"#
                }
                41 => { delayed = Some(id); continue; }
                50 => {
                    let mut start = number(req, "start");
                    assert_eq!(number(req, "count"), 64);
                    assert!(matches!(start, 0 | 64));
                    if start == 64 && !repeated {
                        repeated = true;
                        start = 0;
                    }
                    let rows = (start..(start + 64).min(70)).map(|n|
                        format!(r#"{{"name":"[{n}]","value":"{n}","variablesReference":0}}"#)
                    ).collect::<Vec<_>>().join(",");
                    page = format!(r#"{{"variables":[{rows}]}}"#);
                    &page
                }
                _ => panic!("unexpected request: {req}"),
            }
            _ => "{}",
        };
        send(reply(id, cmd, body));
        match cmd {
            "launch" => send(r#""type":"event","event":"initialized","body":{}"#.into()),
            "configurationDone" => send(r#""type":"event","event":"stopped","body":{"reason":"entry","threadId":5,"allThreadsStopped":true}"#.into()),
            "disconnect" => return,
            _ if release => if let Some(old) = delayed.take() {
                send(reply(old, "variables", r#"{"variables":[{"name":"item","value":"late","variablesReference":0}]}"#));
                send(r#""type":"event","event":"output","body":{"output":"late watch reply sent\n"}"#.into());
            },
            _ => {}
        }
    }
}
"##;

fn wait_page(app: &mut App, loaded: usize, failed: bool) {
    wait(app, "watch child page", |s| {
        s.watches
            .first()
            .and_then(|w| w.children.first())
            .is_some_and(|row| {
                !row.node.loading
                    && row.node.loaded == loaded
                    && row.node.error.is_empty() != failed
            })
    });
    let watch = &app.debug.state.watches[0];
    assert_eq!(watch.node.loaded, 2);
    assert_eq!(watch.children.len(), loaded + 2);
    let first = &watch.children[0];
    assert_eq!(first.name, "item");
    assert_eq!(first.value, "resolved-child");
    assert!(first.node.expanded && !first.node.lazy);
    assert_eq!(first.node.total, Some(70));
    assert_eq!(first.node.allows(Op::Retry), failed);
    assert_eq!(first.node.allows(Op::More), !failed && loaded < 70);
    for (i, field) in watch.children[1..=loaded].iter().enumerate() {
        assert_eq!(field.depth, 2);
        assert_eq!(field.name, format!("[{i}]"));
        assert_eq!(field.value, i.to_string());
    }
    let second = watch.children.last().unwrap();
    assert_eq!(second.name, "item");
    assert_eq!(second.value, "second");
    assert!(second.node.allows(Op::Evaluate));
}

#[test]
#[ignore = "builds a temporary Rust DAP fixture for the real protocol worker"]
fn dap_worker_lazy_watch_handles_duplicate_pages_and_late_same_name_replies() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let adapter = super::super::variables_tests::compile(&root, "watch_adapter", WATCH_ADAPTER);
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    add(&mut app, "record");
    app.launch_debugger(dap::Launch {
        adapter,
        args: vec![],
        root,
        adapter_id: "watch-test".into(),
        arguments: json!({}),
        points: Default::default(),
    })
    .unwrap();
    wait(&mut app, "automatically resolve the lazy watch root", |s| {
        s.watches
            .first()
            .is_some_and(|w| w.value.as_deref() == Some("resolved-root"))
    });
    let root = &app.debug.state.watches[0];
    assert_eq!(root.expression, "record");
    assert!(root.children.is_empty() && !root.node.expanded && !root.node.lazy);
    assert_eq!(root.node.total, Some(2));
    let expand = tree_action(&app, &root.node, Op::Toggle);
    app.act(expand.clone()).unwrap();
    wait(&mut app, "two same-name deferred watch fields", |s| {
        s.watches[0].children.len() == 2 && !s.watches[0].node.loading
    });
    assert!(app.act(expand).is_err());
    let children = &app.debug.state.watches[0].children;
    let first = &children[0].node;
    let second = &children[1].node;
    assert_ne!(first.target, second.target);
    assert!(first.lazy && second.lazy && !first.allows(Op::Toggle));
    let first_id = first.target;
    let second_id = second.target;
    let evaluate = tree_action(&app, first, Op::Evaluate);
    app.act(evaluate.clone()).unwrap();
    wait_page(&mut app, 64, false);
    assert!(app.act(evaluate).is_err());
    let first = &app.debug.state.watches[0].children[0].node;
    assert_eq!(first.target, first_id);
    let more = tree_action(&app, first, Op::More);
    app.act(more.clone()).unwrap();
    wait_page(&mut app, 64, true);
    assert!(app.act(more).is_err());
    let retry = tree_action(
        &app,
        &app.debug.state.watches[0].children[0].node,
        Op::Retry,
    );
    app.act(retry.clone()).unwrap();
    wait_page(&mut app, 70, false);
    assert!(app.act(retry).is_err());
    let watch = &app.debug.state.watches[0];
    let second = &watch.children.last().unwrap().node;
    assert_eq!(second.target, second_id);
    let old = tree_action(&app, &watch.node, Op::Toggle);
    let delayed = tree_action(&app, second, Op::Evaluate);
    app.act(delayed.clone()).unwrap();
    wait(&mut app, "pending evaluation of the second item", |s| {
        s.watches[0].children.last().is_some_and(|c| c.node.loading)
    });
    assert!(app.act(delayed).is_err());
    app.cmd("debugStackNext").unwrap();
    wait(
        &mut app,
        "an obsolete watch reply after changing frames",
        |s| {
            s.frame == Some(43)
                && s.output
                    .iter()
                    .any(|line| line.contains("late watch reply sent"))
        },
    );
    let outer = &app.debug.state.watches[0];
    assert_eq!(outer.value.as_deref(), Some("fresh-frame"));
    assert!(outer.children.is_empty());
    assert!(app.act(old).is_err());
    app.cmd("debugStop").unwrap();
    wait(&mut app, "stop watch test adapter", |s| {
        s.phase == Phase::Ended
    });
    assert!(app.debug.client.is_none());
}
