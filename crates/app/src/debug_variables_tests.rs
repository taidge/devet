use super::*;
use dap::{Variable, VariableAction as Op, VariableTree};

fn action(app: &App, variable: &Variable, op: Op) -> Action {
    Action::DebugVariable(
        app.debug.serial,
        app.debug.state.paused_at().unwrap(),
        variable.tree.key,
        op,
    )
}

#[test]
fn variable_actions_validate_owner_frame_row_and_operation_before_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, dir.path());
    app.debug.serial = 9;
    app.debug.state = dap::Snapshot {
        session_id: 9,
        phase: Phase::Paused,
        thread: Some(3),
        stop_id: 12,
        frame: Some(42),
        variables: vec![Variable {
            target: 16,
            name: "deferred".into(),
            tree: VariableTree {
                key: 25,
                lazy: true,
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    };
    let at = app.debug.state.paused_at().unwrap();
    let previous = dap::PausedAt {
        frame: Some(41),
        ..at
    };
    for (session, context, key, op) in [
        (8, at, 25, Op::Evaluate),
        (9, previous, 25, Op::Evaluate),
        (9, at, 16, Op::Evaluate), // A variable target is not a row key.
        (9, at, 25, Op::Toggle),
        (9, at, 25, Op::Retry),
        (9, at, 25, Op::More),
    ] {
        let error = app
            .act(Action::DebugVariable(session, context, key, op))
            .unwrap_err();
        assert!(error.contains("Variables changed"), "{error}");
    }
}

pub(super) fn compile(root: &Path, stem: &str, code: &str) -> PathBuf {
    let source = root.join(format!("{stem}.rs"));
    let binary = root.join(format!("{stem}{}", env::consts::EXE_SUFFIX));
    std::fs::write(&source, code).unwrap();
    let output = std::process::Command::new("rustc")
        .current_dir(root)
        .args(["--edition=2021", "-g", "-C", "opt-level=0"])
        .arg(source)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    binary
}

// The adapter speaks to the real DAP worker through stdin/stdout. It deliberately
// holds one evaluation until the new frame's locals have already been sent.
const MOCK: &str = r##"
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
    let mut failed = false;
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
            "scopes" if number(req, "frameId") == 42 => r#"{"scopes":[{"name":"Locals","variablesReference":10}]}"#,
            "scopes" => r#"{"scopes":[{"name":"Locals","variablesReference":11}]}"#,
            "variables" => match number(req, "variablesReference") {
                10 => r#"{"variables":[{"name":"item","value":"first","variablesReference":20,"presentationHint":{"lazy":true}},{"name":"item","value":"second","variablesReference":21,"presentationHint":{"lazy":true}}]}"#,
                11 => {
                    release = true;
                    r#"{"variables":[{"name":"item","value":"outer","variablesReference":0}]}"#
                }
                20 => r#"{"variables":[{"name":"alias","value":"resolved","variablesReference":40,"indexedVariables":405}]}"#,
                21 => { delayed = Some(id); continue; }
                40 => {
                    let start = number(req, "start");
                    assert_eq!(number(req, "count"), 200);
                    assert!(matches!(start, 0 | 200 | 400));
                    if start == 200 && !failed {
                        failed = true;
                        send(format!(r#""type":"response","request_seq":{id},"command":"variables","success":false,"message":"retry page""#));
                        continue;
                    }
                    let rows = (start..(start+200).min(405)).map(|n|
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
            _ if release => {
                send(reply(delayed.take().unwrap(), "variables",
                    r#"{"variables":[{"name":"item","value":"late","variablesReference":0}]}"#));
                send(r#""type":"event","event":"output","body":{"output":"late reply sent\n"}"#.into());
            }
            _ => {}
        }
    }
}
"##;

fn resolved(s: &dap::Snapshot) -> Option<&Variable> {
    s.variables.iter().find(|v| v.value == "resolved")
}

fn page(app: &mut App, count: usize, error: bool) {
    wait(app, &format!("variables page, {count} children"), |s| {
        resolved(s).is_some_and(|v| {
            !v.tree.loading
                && !v.tree.lazy
                && v.tree.loaded == count
                && v.tree.error.is_empty() != error
        })
    });
    let rows = &app.debug.state.variables;
    let parent = resolved(&app.debug.state).unwrap();
    assert!(parent.expanded && !parent.tree.lazy);
    assert_eq!(parent.name, "item");
    assert_eq!(parent.tree.indexed, Some(405));
    assert_eq!(parent.tree.loaded, count);
    assert_eq!(!parent.tree.error.is_empty(), error);
    assert_eq!(parent.allows(Op::Retry), error);
    assert_eq!(parent.allows(Op::More), !error && count < 405);
    let children: Vec<_> = rows
        .iter()
        .filter(|v| v.depth == parent.depth + 1)
        .collect();
    assert_eq!(children.len(), count);
    for (n, child) in children.iter().enumerate() {
        assert_eq!(child.name, format!("[{n}]"));
        assert_eq!(child.value, n.to_string());
    }
    assert!(
        rows.iter()
            .any(|v| v.name == "item" && v.value == "second" && v.tree.lazy)
    );
}

#[test]
#[ignore = "builds a temporary std-only DAP adapter and starts the protocol worker"]
fn dap_worker_lazy_variables_retries_pages_and_discards_old_frame_replies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let adapter = compile(&root, "variables_adapter", MOCK);
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.launch_debugger(dap::Launch {
        adapter,
        args: vec![],
        root: root.clone(),
        adapter_id: "variables-test".into(),
        arguments: json!({}),
        points: Default::default(),
    })
    .unwrap();
    wait(&mut app, "two lazy variables with identical names", |s| {
        s.variables
            .iter()
            .filter(|v| v.name == "item" && v.tree.lazy)
            .count()
            == 2
    });
    let initial = &app.debug.state.variables;
    let first = initial.iter().find(|v| v.value == "first").unwrap();
    let second = initial.iter().find(|v| v.value == "second").unwrap();
    assert_ne!(first.tree.key, second.tree.key);
    assert_ne!(first.target, second.target);
    assert!(!first.allows(Op::Toggle));
    let evaluate = action(&app, first, Op::Evaluate);
    app.act(evaluate.clone()).unwrap();
    page(&mut app, 200, false);
    assert!(app.act(evaluate).is_err());
    let parent = resolved(&app.debug.state).unwrap();
    let target = parent.target;
    let more = action(&app, parent, Op::More);
    app.act(more.clone()).unwrap();
    page(&mut app, 200, true);
    assert!(app.act(more).is_err());
    let retry = action(&app, resolved(&app.debug.state).unwrap(), Op::Retry);
    app.act(retry.clone()).unwrap();
    page(&mut app, 400, false);
    assert!(app.act(retry).is_err());
    let final_page = action(&app, resolved(&app.debug.state).unwrap(), Op::More);
    app.act(final_page).unwrap();
    page(&mut app, 405, false);
    let parent = resolved(&app.debug.state).unwrap();
    assert_eq!(parent.target, target);
    let collapse = action(&app, parent, Op::Toggle);
    let pending = app
        .debug
        .state
        .variables
        .iter()
        .find(|v| v.value == "second")
        .unwrap();
    let delayed = action(&app, pending, Op::Evaluate);
    app.act(delayed.clone()).unwrap();
    wait(&mut app, "second evaluation in flight", |s| {
        s.variables
            .iter()
            .any(|v| v.value == "second" && v.tree.loading)
    });
    assert!(app.act(delayed).is_err());
    app.cmd("debugStackNext").unwrap();
    wait(
        &mut app,
        "new frame followed by old evaluation response",
        |s| s.frame == Some(43) && s.output.iter().any(|line| line.contains("late reply sent")),
    );
    let rows = &app.debug.state.variables;
    assert_eq!(rows.iter().filter(|v| v.name == "item").count(), 1);
    assert!(rows.iter().any(|v| v.name == "item" && v.value == "outer"));
    assert!(!rows.iter().any(|v| v.value == "late" || v.depth > 1));
    assert!(app.act(collapse).is_err());
    app.cmd("debugStop").unwrap();
    wait(&mut app, "mock adapter exit", |s| s.phase == Phase::Ended);
    assert!(app.debug.client.is_none());
}

fn samples(s: &dap::Snapshot) -> Option<&Variable> {
    s.variables
        .iter()
        .find(|v| v.name == "samples" && v.depth == 1)
}

fn wait_marker(app: &mut App, expected: &str) {
    let matches = |value: &str| value.split_whitespace().next_back() == Some(expected);
    wait(
        app,
        &format!("local marker and watch = {expected}"),
        |state| {
            state
                .variables
                .iter()
                .any(|v| v.name == "marker" && matches(&v.value))
                && state.watches.iter().any(|w| {
                    w.expression == "marker" && !w.error && w.value.as_deref().is_some_and(matches)
                })
        },
    );
}

#[test]
#[ignore = "launches lldb-dap on a temporary Rust program with an array larger than two pages"]
fn real_lldb_large_array_pages_and_frame_watches() {
    let (adapter, args) = adapter().expect("install lldb-dap or set DEVET_DAP_ADAPTER");
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let code = r#"#[inline(never)]
fn calculate(marker: i32) -> i32 {
    let mut samples = [0i32; 405];
    for i in 0..samples.len() {
        samples[i] = marker + i as i32;
    }
    let sum = samples[1] + samples[404];
    std::hint::black_box(sum)
}
fn main() {
    let marker = std::hint::black_box(81);
    let mut samples = [0i32; 405];
    for i in 0..samples.len() {
        samples[i] = marker + i as i32;
    }
    let result = calculate(marker + 1);
    std::hint::black_box(&samples);
    println!("{result}");
}
"#;
    let source = root.join("array_probe.rs");
    let line = code.lines().position(|s| s.contains("let sum =")).unwrap() + 1;
    let program = compile(&root, "array_probe", code);
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    app.open(source.clone(), Some((line, 1))).unwrap();
    app.cmd("debugBreak").unwrap();
    app.cmd("debug").unwrap();
    app.set_watches(vec![Watch::new("marker".into())]).unwrap();
    app.debug.program = Some(program.clone());
    app.launch_debugger(dap::Launch {
        adapter, args, root: root.clone(), adapter_id: "lldb".into(),
        arguments: json!({"program":program,"cwd":root,"stopOnEntry":false,"console":"internalConsole","args":[]}),
        points: app.debug.points.clone(),
    }).unwrap();
    wait_marker(&mut app, "82");
    let state = &app.debug.state;
    assert_eq!(selected(state).unwrap().line, line);
    let at = state.paused_at().unwrap();
    let watch = state.watches.clone();
    let array = samples(state).expect("samples in the local variables");
    let op = if array.tree.lazy {
        Op::Evaluate
    } else {
        Op::Toggle
    };
    assert!(array.allows(op), "{array:?}");
    let expand = action(&app, array, op);
    app.act(expand.clone()).unwrap();

    // Some adapters omit indexedVariables, or send the entire array despite
    // count. In both cases the user must be able to inspect element 200.
    let mut loaded = 0;
    for _ in 0..3 {
        wait(&mut app, "LLDB array page", |s| {
            samples(s).is_some_and(|v| {
                !v.tree.loading && (v.tree.loaded > loaded || !v.tree.error.is_empty())
            })
        });
        let state = &app.debug.state;
        let array = samples(state).unwrap();
        let tree = &array.tree;
        eprintln!(
            "LLDB samples indexed={:?}, named={:?}, loaded={}, more={}, error={:?}",
            tree.indexed, tree.named, tree.loaded, tree.more, tree.error
        );
        assert!(tree.error.is_empty(), "{array:?}");
        assert_eq!(state.paused_at(), Some(at));
        assert_eq!(state.watches, watch);
        loaded = tree.loaded;
        if loaded >= 405 || !array.allows(Op::More) {
            break;
        }
        let more = action(&app, array, Op::More);
        app.act(more).unwrap();
    }
    assert!(loaded > 200, "LLDB returned only {loaded} array children");
    let state = &app.debug.state;
    let children: Vec<_> = state
        .variables
        .iter()
        .skip_while(|v| v.name != "samples")
        .skip(1)
        .take_while(|v| v.depth > 1)
        .filter(|v| v.depth == 2)
        .collect();
    assert_eq!(children.len(), loaded);
    for i in [0, 199, 200, loaded.min(405) - 1] {
        let value = (82 + i).to_string();
        assert_eq!(
            children[i].value.split_whitespace().next_back(),
            Some(value.as_str()),
            "{:?}",
            children[i]
        );
    }
    let collapse = action(&app, samples(state).unwrap(), Op::Toggle);
    let original_target = samples(state).unwrap().target;
    assert!(app.act(expand).is_err());
    let old_watch = super::watch_tests::load_array(&mut app);
    app.cmd("debugStackNext").unwrap();
    wait_marker(&mut app, "81");
    assert_ne!(app.debug.state.frame, at.frame);
    // The caller has its own array with the same name but different values.
    let caller = samples(&app.debug.state).unwrap();
    assert_ne!(caller.target, original_target);
    assert!(!caller.expanded);
    super::watch_tests::check_array(&mut app, 81);
    assert!(app.act(old_watch.clone()).is_err());
    assert!(app.act(collapse.clone()).is_err());
    app.cmd("debugStackTop").unwrap();
    wait_marker(&mut app, "82");
    assert_eq!(app.debug.state.paused_at(), Some(at));
    assert!(samples(&app.debug.state).is_some());
    super::watch_tests::check_array(&mut app, 82);
    assert!(app.act(old_watch).is_err());
    assert!(app.act(collapse).is_err());
    app.cmd("debugClear").unwrap();
    wait(&mut app, "remove array breakpoint", |s| {
        locate(&s.verified, &source).is_empty()
    });
    app.cmd("debugStart").unwrap();
    wait(&mut app, "array probe exit", |s| s.phase == Phase::Ended);
    assert!(app.debug.client.is_none());
}
