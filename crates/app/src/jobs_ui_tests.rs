use super::*;
use glory::render::{Event, NodeId, Props};

fn sample(title: &str, coverage: Coverage, command: &str) -> TestRow {
    TestRow {
        revealed: false,
        debug: Some("testing.debug:9:2".into()),
        coverage: Some("testing.coverage:9:2".into()),
        title: title.into(),
        detail: "crate::module::tests · src/lib.rs:47".into(),
        mark: "×".into(),
        style: "failed".into(),
        open: Action::Cmd("open".into()),
        run: "testsOne:9:2".into(),
        failure: Some(Action::Cmd("testsJump:9:2".into())),
        peek: None,
        watch: Some((command.into(), coverage)),
    }
}

fn find_named(app: &glory::App, name: &str) -> Option<NodeId> {
    let tree = app.tree();
    let mut queue = tree.roots().to_vec();
    while let Some(id) = queue.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().name.as_deref() == Some(name) {
            return Some(id);
        }
        queue.extend_from_slice(&node.children);
    }
    None
}

fn named(app: &glory::App, name: &str) -> NodeId {
    find_named(app, name).unwrap_or_else(|| panic!("Missing {name}"))
}

const DISCOVER: &str = "Discover Compiled Tests";
const CHOOSE: &str = "Choose Test Profile";

#[test]
fn profile_text_changes_without_dispatching_or_rebinding_discovery() {
    let app = glory::App::memory();
    let jobs = JobUi::new(app.scope());
    let icons = app.scope().cage(product::Style::default());
    let events = app.scope().cage(Vec::new());
    let send = move |action| events.revise(|out| out.push(action));
    app.mount(view().fill((jobs.profile_controls(icons, send), run_controls(send))))
        .unwrap();
    let picker = named(&app, CHOOSE);
    let discover = named(&app, DISCOVER);
    let shows = |name: &str| {
        let tree = app.tree();
        let mut pending = vec![picker];
        while let Some(id) = pending.pop() {
            let node = tree.node(id).unwrap();
            if let Props::Text(t) = node.descriptor.view().props
                && t.content == name
            {
                return true;
            }
            pending.extend_from_slice(&node.children);
        }
        false
    };
    assert!(shows("Default"));
    assert!(app.dispatch(picker, Event::Activate).unwrap());
    set(jobs.profile, "发布 · 网络".into());
    app.flush().unwrap();
    assert!(shows("发布 · 网络") && !shows("Default"));
    assert_eq!(named(&app, CHOOSE), picker);
    assert_eq!(named(&app, DISCOVER), discover);
    assert!(app.dispatch(discover, Event::Activate).unwrap());
    assert!(
        app.dispatch(named(&app, "Run All"), Event::Activate)
            .unwrap()
    );
    assert!(
        events.get_untracked()
            == [
                "testing.selectProfile",
                "testing.discoverCompiled",
                "testsRun"
            ]
            .map(|cmd| Action::Cmd(cmd.into()))
    );
}

#[test]
fn watching_does_not_replace_run_or_retarget_an_old_row() {
    let app = glory::App::memory();
    let ui = JobUi::new(app.scope());
    let icons = app.scope().cage(product::Style::default());
    let events = app.scope().cage(Vec::new());
    let send = move |action| events.revise(|out| out.push(action));
    let mut group = sample("file", Coverage::Partial, "watchGroup:9:0");
    group.style = "test-group".into();
    group.debug = Some("testing.debugGroup:9:0".into());
    let mut more = sample("Show more tests", Coverage::Off, "");
    more.style = "more".into();
    more.failure = None;
    more.watch = None;
    more.debug = None;
    more.coverage = None;
    set(
        ui.tests,
        vec![
            sample("alpha", Coverage::Off, "watch:9:2"),
            sample("beta", Coverage::Direct, "watch:9:7"),
            sample("child", Coverage::Inherited, "watch:9:3"),
            group,
            more,
        ],
    );
    app.mount(
        view().fill((
            run_controls(send),
            ui.continuous_controls(icons, send),
            each(ui.tests)
                .key(Clone::clone)
                .seed(move |r| row(r, icons, send)),
        )),
    )
    .unwrap();
    let start = named(&app, "Start Continuous Run");
    let stop = named(&app, "Stop Continuous Run");
    let old = named(&app, "Start Continuous Run for alpha");
    let old_debug = named(&app, "Debug alpha");
    let press_control = |id| app.dispatch(id, Event::Activate).unwrap();
    assert!(find_named(&app, "Debug Show more tests").is_none());
    assert!(press_control(named(&app, "Debug All")));
    assert!(press_control(named(&app, "Debug file")));
    assert!(!press_control(stop));
    assert!(press_control(start));
    set(ui.continuous, "Watching 2 tests".into());
    app.flush().unwrap();
    assert_eq!(named(&app, "Stop Continuous Run"), stop);
    assert!(press_control(old));
    assert!(press_control(named(&app, "Run alpha")));
    assert!(press_control(old_debug));
    assert!(press_control(named(&app, "Stop Continuous Run for beta")));
    assert!(!press_control(named(
        &app,
        "Continuous Run inherited by child"
    )));
    assert!(press_control(named(&app, "Watch all tests in file")));
    assert!(press_control(stop));

    // Same label and coverage, different discovery version and target.
    let mut newer = sample("alpha", Coverage::Off, "watch:10:1");
    newer.debug = Some("testing.debug:10:1".into());
    set(ui.tests, vec![newer]);
    app.flush().unwrap();
    assert!(!press_control(old));
    assert!(!press_control(old_debug));
    assert!(press_control(named(&app, "Debug alpha")));
    assert!(press_control(named(&app, "Start Continuous Run for alpha")));
    let expected = [
        "testing.debugAll",
        "testing.debugGroup:9:0",
        START,
        "watch:9:2",
        "testsOne:9:2",
        "testing.debug:9:2",
        "watch:9:7",
        "watchGroup:9:0",
        STOP,
        "testing.debug:10:1",
        "watch:10:1",
    ];
    assert!(events.get_untracked() == expected.map(|cmd| Action::Cmd(cmd.into())));
}

#[test]
fn continuous_actions_and_idle_badge_fit_a_native_sidebar() {
    use crate::file_icon_ui::{Provider, resource_limits};
    use devet_config::theme::extensions::product::{Glyph, ProductTheme, registered};
    use glory::apace::{Config, shell::WindowApp};
    use glory::render::{Query, QueryValue};
    use std::sync::{Arc, mpsc};

    let win = WindowApp::with_config(Config {
        provider: Some(Arc::new(Provider)),
        resources: resource_limits(),
        ..Default::default()
    });
    win.renderer().set_viewport(680, 630, 1.).unwrap();
    win.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/jobs.css")
    ));
    let app = win.app();
    let ui = Ui::new(app.scope());
    let jobs = ui.tools.jobs;
    let bus = Bus::for_ui_tests();
    let long = "finds_a_very_long_name::without_hiding_status_or_the_failure_and_watch_buttons";
    set(ui.layout, "workbench testing".into());
    set(jobs.profile, "very long · 测试配置".repeat(4));
    set(
        jobs.tests,
        vec![sample(long, Coverage::Direct, "watch:8:3")],
    );
    set(
        jobs.continuous,
        "Watching 1 test · Waiting for changes".into(),
    );
    set(ui.activity.tests, TestBadge::Watching);
    win.mount(
        view().class(ui.layout).fill(
            view().class("body").fill((
                activity_bar(ui, &bus),
                view()
                    .class("sidebar")
                    .fill(jobs.sidebar(&bus, ui.product_icons)),
            )),
        ),
    )
    .unwrap();
    let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let target = named(app, "Testing");
    let discover = named(app, DISCOVER);
    let picker = named(app, CHOOSE);
    let stop = named(app, "Stop Continuous Run");
    let debug = named(app, &format!("Debug {long}"));
    let eye = |themed: bool| {
        let mut stack = vec![named(app, "Continuous Run is active")];
        let tree = app.tree();
        let mut found = (false, false);
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            let d = node.descriptor.view();
            found.0 |= d.classes.iter().any(|c| c == "pi-eye");
            if let Props::Text(t) = d.props {
                found.1 |= t.content.as_str() == "ON";
            }
            stack.extend_from_slice(&node.children);
        }
        assert_eq!(found, (themed, !themed));
    };
    eye(false);

    let ids = [
        "package",
        "testing-update-profiles",
        "chevron-down",
        "eye",
        "testing-continuous-is-on",
        "testing-debug-icon",
        "testing-debug-all-icon",
        product::tool_id("", START, false),
        product::tool_id("", STOP, false),
    ];
    assert!(ids.iter().all(|id| registered(id)));
    if let Some(path) = std::env::var_os("DEVET_TEST_ICON_WOFF2") {
        let mut theme = ProductTheme::default();
        theme.fonts.push(vec![std::fs::read(path).unwrap().into()]);
        for id in ids {
            theme.definitions.insert(
                id.into(),
                Glyph {
                    font: 0,
                    character: '\u{eb59}',
                },
            );
        }
        set(
            ui.product_icons,
            product::Style {
                theme: Some(Arc::new(theme)),
                foreground: [255; 4],
                badge: [255; 4],
                ..Default::default()
            },
        );
        settle();
        eye(true);
    }
    let bounds = |name: &str| {
        let (tx, rx) = mpsc::channel();
        app.scope()
            .request(Query::Bounds(named(app, name)), move |answer| {
                if let Ok(QueryValue::Bounds(rect)) = answer {
                    let _ = tx.send(rect);
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    let testing = bounds("Testing");
    let discover_rect = bounds(DISCOVER);
    let profile_rect = bounds(CHOOSE);
    assert!(discover_rect.y >= bounds("Refresh Tests").y + 20.);
    assert!(profile_rect.y + profile_rect.height <= bounds("Run All").y + 1.);
    assert!(discover_rect.width >= 90. && profile_rect.width >= 95.);
    for controls in [
        vec![DISCOVER.into(), CHOOSE.into()],
        vec!["Run All".into(), "Debug All".into(), "Run Failed".into()],
        vec!["Start Continuous Run".into(), "Stop Continuous Run".into()],
        vec![
            long.to_owned(),
            "Go to failure".into(),
            format!("Run {long}"),
            format!("Debug {long}"),
            format!("Run with Coverage {long}"),
            format!("Stop Continuous Run for {long}"),
        ],
    ] {
        let mut edge = testing.x + testing.width;
        for label in controls {
            let rect = bounds(&label);
            assert!(
                rect.x >= edge - 1. && rect.width >= 20. && rect.height >= 20.,
                "{label} {rect:?}"
            );
            edge = rect.x + rect.width;
        }
        assert!(edge <= testing.x + testing.width + 250.);
    }
    set(jobs.profile, "Release".into());
    settle();
    assert_eq!(named(app, DISCOVER), discover);
    assert_eq!(named(app, CHOOSE), picker);
    assert_eq!(bounds(CHOOSE), profile_rect);
    assert_eq!(named(app, "Stop Continuous Run"), stop);
    assert_eq!(named(app, &format!("Debug {long}")), debug);
    for state in [
        TestBadge::Running,
        TestBadge::Count(2, "failed tests"),
        TestBadge::Watching,
        TestBadge::None,
    ] {
        set(ui.activity.tests, state);
        settle();
        assert_eq!(named(app, "Testing"), target);
    }
    assert!(app.dispatch(target, Event::Activate).unwrap());
}

#[test]
fn peek_actions_keep_their_run_separate_from_open_and_jump() {
    let app = glory::App::memory();
    let ui = JobUi::new(app.scope());
    let icons = app.scope().cage(product::Style::default());
    let events = app.scope().cage(Vec::new());
    let mut case = sample("needle", Coverage::Off, "watch:1");
    case.peek = Some("vscode.peekTestError:4:9:0".into());
    let mut group = sample("file", Coverage::Off, "watch:2");
    group.style = "test-group".into();
    group.failure = None;
    group.peek = Some("vscode.peekTestError:3:9:2".into());
    set(ui.tests, vec![group, case.clone()]);
    app.mount(
        view().fill(
            each(ui.tests)
                .key(Clone::clone)
                .seed(move |r| row(r, icons, move |a| events.revise(|out| out.push(a)))),
        ),
    )
    .unwrap();
    let old = named(&app, "Peek Test Error · needle");
    for id in [
        named(&app, "Peek First Failure · file"),
        old,
        named(&app, "Go to failure"),
        named(&app, "needle"),
    ] {
        assert!(app.dispatch(id, Event::Activate).unwrap());
    }
    assert!(
        events.get_untracked()
            == [
                "vscode.peekTestError:3:9:2",
                "vscode.peekTestError:4:9:0",
                "testsJump:9:2",
                "open"
            ]
            .map(|op| Action::Cmd(op.into()))
    );
    case.peek = None;
    set(ui.tests, vec![case]);
    app.flush().unwrap();
    assert!(find_named(&app, "Peek Test Error · needle").is_none());
    assert!(!app.dispatch(old, Event::Activate).unwrap());
}
