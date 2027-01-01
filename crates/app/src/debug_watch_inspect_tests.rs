use super::*;

fn menu(app: &App, key: u64) -> Action {
    let s = &app.debug.state;
    Action::WatchMenu(s.session_id, s.paused_at(), s.watch_version, 0, key)
}

fn command(app: &App, op: &str) -> Option<Action> {
    app.ui
        .choices
        .get_untracked()
        .iter()
        .find_map(|item| match &item.action {
            Action::WatchCommand(_, name) if *name == op => Some(item.action.clone()),
            _ => None,
        })
}

fn inspect_row(app: &mut App, key: u64, op: &str) {
    app.act(menu(app, key)).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "debugWatchMenu");
    let request =
        command(app, op).unwrap_or_else(|| panic!("missing Watch menu action {op} for {key}"));
    app.act(request).unwrap();
}

#[test]
fn watch_inspection_actions_require_current_version_and_visible_ready_values() {
    let dir = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, dir.path());
    let mut root = Watch::new("record".into());
    root.value = Some("Record".into());
    root.node = WatchNode {
        key: 41,
        has_memory: true,
        has_data: true,
        ..Default::default()
    };
    app.debug.serial = 8;
    app.debug.state = dap::Snapshot {
        session_id: 8,
        phase: Phase::Paused,
        stop_id: 9,
        thread: Some(1),
        frame: Some(42),
        watch_version: 4,
        watches: vec![root],
        ..Default::default()
    };
    let open = menu(&app, 41);
    app.act(open.clone()).unwrap();
    assert!(command(&app, "memory").is_none() && command(&app, "data").is_none());
    app.cmd("dismiss").unwrap();
    app.debug.state.supports_memory = true;
    app.debug.state.supports_data = true;
    app.debug.state.watches[0].node.loading = true;
    app.act(open.clone()).unwrap();
    assert!(command(&app, "memory").is_none() && command(&app, "data").is_none());
    app.cmd("dismiss").unwrap();
    app.debug.state.watches[0].node.loading = false;
    app.act(open.clone()).unwrap();
    let read = command(&app, "memory").unwrap();
    let data = command(&app, "data").unwrap();
    app.debug.state.watch_version += 1;
    for expired in [open, read, data] {
        assert!(app.act(expired).is_err());
    }
    assert!(app.debug.inspection.is_none());
}

fn wait_memory(app: &mut App, key: u64, offset: usize) -> Option<&dap::MemoryPage> {
    wait(app, "watch memory page", |s| {
        s.memory
            .as_ref()
            .is_some_and(|page| page.target == key && page.offset == offset)
            || s.memory_error
                .as_ref()
                .is_some_and(|(k, pos, _)| *k == key && *pos == offset)
    });
    app.debug.state.memory.as_ref()
}

fn data_info(app: &mut App, key: u64) -> Option<dap::DataInfo> {
    inspect_row(app, key, "data");
    assert_eq!(app.ui.palette.get_untracked(), "debugDataAccess");
    wait(app, "watch data breakpoint info", |s| {
        s.data_info.as_ref().is_some_and(|info| info.target == key)
            || s.data_error.as_ref().is_some_and(|(k, _)| *k == key)
    });
    app.debug.state.data_info.clone()
}

fn install_and_remove(app: &mut App, info: &dap::DataInfo, mock: bool) {
    let command = format!("debugAddData:{}:write", info.token);
    let choices = app.ui.choices.get_untracked();
    assert!(choices[0].action == Action::Cmd(command.clone()));
    app.cmd("choose").unwrap();
    wait(app, "watch data breakpoint acknowledgement", |s| {
        s.data_breakpoints
            .iter()
            .any(|bp| bp.token == info.token && (bp.verified || bp.message != "Pending"))
            || s.info.starts_with("setDataBreakpoints:")
    });
    let point = app
        .debug
        .state
        .data_breakpoints
        .iter()
        .find(|p| p.token == info.token)
        .cloned();
    if point.is_some() {
        app.cmd(&format!("debugDataRemove:{}", info.token)).unwrap();
        wait(app, "remove watch data breakpoint before continuing", |s| {
            s.data_breakpoints.is_empty() && s.info == "0 data breakpoints"
        });
    }
    assert!(app.debug.state.data_breakpoints.is_empty());
    if let Some(point) = point {
        assert_eq!(point.access_type, "write");
        assert_eq!(point.name, info.name);
        assert!(point.verified || !point.message.is_empty());
        if mock {
            assert!(point.verified, "{point:?}");
            assert_eq!(point.message, info.description);
        } else {
            eprintln!(
                "LLDB Watch {} data breakpoint verified={}, message={:?}, removed",
                point.name, point.verified, point.message
            );
        }
    } else {
        assert!(!mock, "{}", app.debug.state.info);
        eprintln!(
            "LLDB declined Watch data breakpoint: {}",
            app.debug.state.info
        );
    }
    assert!(app.cmd(&command).is_err());
}

/// Only the enclosing LLDB test's local record is inspected. Install at most
/// one write watchpoint on its integer field and remove it while still paused.
pub(super) fn verify_lldb_watch_inspection(app: &mut App) {
    let s = &app.debug.state;
    let at = s.paused_at().unwrap();
    let root = &s.watches[0];
    let count = root
        .children
        .iter()
        .find(|c| c.depth == 1 && c.name == "count")
        .unwrap();
    let nodes = [
        ("record", root.node.clone()),
        ("record.count", count.node.clone()),
    ];
    let memory = s.supports_memory;
    let data = s.supports_data;
    for (label, node) in nodes {
        eprintln!(
            "LLDB Watch {label}: readMemory={memory}, reference={}, data capability={data}, data context={}",
            node.has_memory, node.has_data
        );
        if memory && node.inspectable(true) {
            inspect_row(app, node.key, "memory");
            if let Some(page) = wait_memory(app, node.key, 0) {
                assert_eq!(page.target, node.key);
                assert!(page.bytes.len() + page.unreadable <= dap::MEMORY_PAGE);
                eprintln!(
                    "LLDB Watch {label}: {} bytes read, {} unreadable",
                    page.bytes.len(),
                    page.unreadable
                );
            } else {
                eprintln!(
                    "LLDB Watch {label} memory unavailable: {:?}",
                    app.debug.state.memory_error
                );
            }
            app.cmd("debugInspectClose").unwrap();
        }
        if data && node.inspectable(false) {
            if let Some(info) = data_info(app, node.key) {
                eprintln!("LLDB Watch {label} data access: {:?}", info.access_types);
                if label == "record.count" && info.access_types.iter().any(|v| v == "write") {
                    install_and_remove(app, &info, false);
                    continue;
                }
            } else {
                eprintln!(
                    "LLDB Watch {label} data unavailable: {:?}",
                    app.debug.state.data_error
                );
            }
            app.cmd("dismiss").unwrap();
        }
    }
    assert_eq!(app.debug.state.paused_at(), Some(at));
    assert!(app.debug.state.data_breakpoints.is_empty());
}

// Standalone DAP fixture. Start without arguments, watch "record". Both item
// fields are leaves. The first has an evaluateName, the second uses parent 20.
// "slow" intentionally replies only after the selected frame changes.
const WATCH_INSPECT_ADAPTER: &str = r##"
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
        let acknowledgements;
        let body: &str = match cmd {
            "initialize" => r#"{"supportsConfigurationDoneRequest":true,"supportsDataBreakpoints":true,"supportsReadMemoryRequest":true}"#,
            "threads" => r#"{"threads":[{"id":5,"name":"worker"}]}"#,
            "stackTrace" => r#"{"stackFrames":[{"id":42,"name":"inner","line":1,"column":1},{"id":43,"name":"caller","line":2,"column":1}],"totalFrames":2}"#,
            "scopes" => r#"{"scopes":[{"name":"Locals","variablesReference":10}]}"#,
            "variables" if number(req,"variablesReference")==10 =>
                r#"{"variables":[{"name":"item","value":"99","variablesReference":0,"memoryReference":"local"}]}"#,
            "variables" if number(req,"variablesReference")==20 => r#"{"variables":[
                {"name":"item","evaluateName":"slots[1].count","value":"11","memoryReference":"first","variablesReference":0},
                {"name":"item","value":"20","memoryReference":"second","variablesReference":0},
                {"name":"slow","value":"pending","memoryReference":"slow","variablesReference":0},
                {"name":"scalar","value":"33","variablesReference":0}
            ]}"#,
            "evaluate" if number(req,"frameId")==43 => {
                release=true;
                r#"{"result":"caller","variablesReference":0}"#
            }
            "evaluate" => r#"{"result":"Record","variablesReference":20,"memoryReference":"record-memory","namedVariables":4}"#,
            "readMemory" => {
                assert_eq!(number(req, "count"),64);
                let offset = number(req,"offset");
                if req.contains(r#""memoryReference":"slow""#) {
                    delayed = Some(id);
                    send(r#""type":"event","event":"output","body":{"output":"holding watch page\n"}"#.into());
                    continue;
                } else if offset == 64 {
                    r#"{"address":"0x1040","data":"BQYHCA==","unreadableBytes":60}"#
                } else if offset != 0 {
                    r#"{"address":"0x1080","unreadableBytes":64}"#
                } else if req.contains(r#""memoryReference":"record-memory""#) {
                    r#"{"address":"0x1000","data":"AQIDBA==","unreadableBytes":60}"#
                } else if req.contains(r#""memoryReference":"first""#) {
                    r#"{"address":"0x2000","data":"CwwN"}"#
                } else if req.contains(r#""memoryReference":"second""#) {
                    r#"{"address":"0x3000","data":"FBUW"}"#
                } else {
                    r#"{"address":"0x4000","data":"Yw=="}"#
                }
            }
            "dataBreakpointInfo" => {
                assert_eq!(number(req,"frameId"),42);
                if req.contains(r#""name":"record""#) {
                    assert!(!req.contains("\"variablesReference\""));
                    r#"{"description":"root expression","dataId":"root-id","accessTypes":["write","read"]}"#
                } else if req.contains(r#""name":"slots[1].count""#) {
                    assert!(!req.contains("\"variablesReference\""));
                    r#"{"description":"exact expression","dataId":"first-id","accessTypes":["write","readWrite"]}"#
                } else if req.contains(r#""name":"item""#) && number(req,"variablesReference")==20 {
                    r#"{"description":"parent and name","dataId":"second-id","accessTypes":["write"]}"#
                } else {
                    r#"{"description":"no data location","dataId":null}"#
                }
            }
            "setDataBreakpoints" => {
                let entries = req.split(r#""dataId":""#).skip(1).map(|part| {
                    match part.split('"').next().unwrap() {
                        "root-id" => r#"{"id":7,"verified":true,"message":"root expression"}"#,
                        "first-id" => r#"{"id":8,"verified":true,"message":"exact expression"}"#,
                        "second-id" => r#"{"id":9,"verified":true,"message":"parent and name"}"#,
                        _ => r#"{"verified":false,"message":"unexpected dataId"}"#,
                    }
                }).collect::<Vec<_>>().join(",");
                acknowledgements = format!(r#"{{"breakpoints":[{entries}]}}"#);
                &acknowledgements
            }
            "writeMemory" => panic!("unexpected write"),
            _ => "{}",
        };
        send(reply(id,cmd,body));
        match cmd {
            "launch" => send(r#""type":"event","event":"initialized","body":{}"#.into()),
            "configurationDone" => send(r#""type":"event","event":"stopped","body":{"reason":"entry","threadId":5,"allThreadsStopped":true}"#.into()),
            "disconnect" => return,
            _ if release => if let Some(old) = delayed.take() {
                send(reply(old, "readMemory", r#"{"address":"0x5000","data":"Qg=="}"#));
                send(r#""type":"event","event":"output","body":{"output":"late watch page sent\n"}"#.into());
            },
            _ => {}
        }
    }
}
"##;

fn expand_record(app: &mut App) {
    let node = &app.debug.state.watches[0].node;
    app.act(tree_action(app, node, Op::Toggle)).unwrap();
    wait(app, "four watch fields", |s| {
        s.watches[0].children.len() == 4 && !s.watches[0].node.loading
    });
}

#[test]
#[ignore = "builds a temporary DAP adapter for Watch memory and data breakpoint inspection"]
fn dap_worker_watch_inspects_distinct_rows_and_rejects_old_pages() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let adapter =
        super::super::variables_tests::compile(&root, "watch_inspect", WATCH_INSPECT_ADAPTER);
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    add(&mut app, "record");
    app.launch_debugger(dap::Launch {
        adapter,
        args: vec![],
        root,
        adapter_id: "watch-inspect-test".into(),
        arguments: json!({}),
        points: Default::default(),
    })
    .unwrap();
    wait(
        &mut app,
        "watch result and a local with the same name as its fields",
        |s| {
            s.variables.iter().any(|v| v.name == "item")
                && s.watches
                    .first()
                    .is_some_and(|w| w.value.as_deref() == Some("Record"))
        },
    );
    let root_key = app.debug.state.watches[0].node.key;
    let stale_root = menu(&app, root_key);
    inspect_row(&mut app, root_key, "memory");
    let first = wait_memory(&mut app, root_key, 0).unwrap();
    assert_eq!(first.bytes, [1, 2, 3, 4]);
    assert_eq!(first.unreadable, 60);
    assert!(app.cmd("debugInspectPrev").is_err());
    app.cmd("debugInspectNext").unwrap();
    let next = wait_memory(&mut app, root_key, dap::MEMORY_PAGE).unwrap();
    assert_eq!(next.bytes, [5, 6, 7, 8]);
    app.cmd("debugInspectPrev").unwrap();
    assert_eq!(
        wait_memory(&mut app, root_key, 0).unwrap().address,
        "0x1000"
    );
    app.cmd("debugInspectClose").unwrap();
    let info = data_info(&mut app, root_key).unwrap();
    assert_eq!(info.description, "root expression");
    assert!(info.access_types.iter().any(|kind| kind == "read"));
    install_and_remove(&mut app, &info, true);

    expand_record(&mut app);
    assert!(app.act(stale_root).is_err());
    let s = &app.debug.state;
    let fields = &s.watches[0].children;
    let local = s
        .variables
        .iter()
        .find(|v| v.name == "item")
        .unwrap()
        .target;
    let a = fields[0].node.key;
    let b = fields[1].node.key;
    let scalar = fields[3].node.key;
    assert_eq!(fields[0].name, fields[1].name);
    assert_eq!(fields[0].evaluate_name(), Some("slots[1].count"));
    assert_eq!(fields[1].evaluate_name(), None);
    assert_eq!(fields[0].node.target, 0);
    assert!(a != b && a != local && b != local);
    app.act(menu(&app, scalar)).unwrap();
    assert!(command(&app, "memory").is_none());
    app.cmd("dismiss").unwrap();
    assert!(app.cmd(&format!("debugMemory:{scalar}")).is_err());

    inspect_row(&mut app, a, "memory");
    assert_eq!(wait_memory(&mut app, a, 0).unwrap().bytes, [11, 12, 13]);
    app.cmd("debugInspectClose").unwrap();
    let info = data_info(&mut app, a).unwrap();
    assert_eq!(info.description, "exact expression");
    assert_eq!(info.access_types, ["write", "readWrite"]);
    assert!(
        app.cmd(&format!("debugAddData:{}:read", info.token))
            .is_err()
    );
    install_and_remove(&mut app, &info, true);
    inspect_row(&mut app, b, "memory");
    assert_eq!(wait_memory(&mut app, b, 0).unwrap().bytes, [20, 21, 22]);
    let info = data_info(&mut app, b).unwrap();
    assert_eq!(info.description, "parent and name");
    assert_eq!(info.access_types, ["write"]);
    install_and_remove(&mut app, &info, true);
    let info = data_info(&mut app, b).unwrap();
    app.cmd("dismiss").unwrap();
    let expired = menu(&app, b);
    let collapse = tree_action(&app, &app.debug.state.watches[0].node, Op::Toggle);
    app.act(collapse).unwrap();
    wait(
        &mut app,
        "collapse invalidates both inspection results",
        |s| s.watches[0].children.is_empty() && s.memory.is_none() && s.data_info.is_none(),
    );
    assert!(
        app.cmd(&format!("debugAddData:{}:write", info.token))
            .is_err()
    );
    assert!(app.cmd("debugInspectRefresh").is_err());
    expand_record(&mut app);
    assert!(app.act(expired).is_err());
    assert!(app.cmd(&format!("debugMemory:{b}")).is_err());
    assert!(app.cmd(&format!("debugDataBreak:{a}")).is_err());
    let slow = app.debug.state.watches[0].children[2].node.key;
    let old_menu = menu(&app, slow);
    inspect_row(&mut app, slow, "memory");
    wait(&mut app, "pending watch page", |s| {
        s.output
            .iter()
            .any(|line| line.contains("holding watch page"))
    });
    app.cmd("debugStackNext").unwrap();
    wait(&mut app, "watch reply after returning to caller", |s| {
        s.frame == Some(43)
            && s.output
                .iter()
                .any(|line| line.contains("late watch page sent"))
    });
    assert_eq!(app.debug.state.watches[0].value.as_deref(), Some("caller"));
    assert!(app.debug.state.memory.is_none());
    assert!(app.act(old_menu).is_err());
    assert!(app.cmd("debugInspectNext").is_err());
    assert!(app.debug.state.data_breakpoints.is_empty());
    app.cmd("debugStop").unwrap();
    wait(&mut app, "watch inspection adapter exit", |s| {
        s.phase == Phase::Ended
    });
    assert!(app.debug.client.is_none());
}
