use super::*;
use glory::apace::shell::WindowApp;
use glory::render::{CheckMode, Event, Props, Query, QueryValue};
use std::cell::RefCell;
use std::rc::Rc;

fn row(label: &str, action: Action, depth: usize) -> Item {
    Item {
        label: label.into(),
        detail: "1/2 selected".into(),
        action,
        icon: "ref-mixed".into(),
        depth,
        active: false,
    }
}

fn window() -> WindowApp {
    let win = WindowApp::new();
    win.renderer().set_viewport(390, 560, 1.).unwrap();
    win.renderer().set_css(include_str!("../ui/workbench.css"));
    win
}

fn named(win: &WindowApp, root: NodeId, label: &str) -> NodeId {
    let tree = win.app().tree();
    let mut nodes = vec![root];
    while let Some(id) = nodes.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().name.as_deref() == Some(label) {
            return id;
        }
        nodes.extend_from_slice(&node.children);
    }
    panic!("missing {label}");
}

#[test]
fn each_tree_action_sends_its_own_ticket_and_fold_direction() {
    let win = window();
    let host = win.app();
    let root = host.scope().cage(None);
    let commands = Rc::new(RefCell::new(Vec::new()));
    let capture = commands.clone();
    let send = move |action| capture.borrow_mut().push(action);
    win.mount(view().class("workbench").node_ref(root).fill((
        edit_toggle(
            row("src/main.rs", Action::ReviewEdit(12, 5), 2),
            Some(true),
            true,
            send.clone(),
        ),
        edit_toggle(
            row("Updates", Action::ReviewEdit(12, 9), 1),
            Some(false),
            false,
            send,
        ),
    )))
    .unwrap();
    host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let node = |s: &str| named(&win, root.get_untracked().unwrap(), s);
    host.dispatch(node("Collapse src/main.rs"), Event::Activate)
        .unwrap();
    host.dispatch(node("Open Diff for src/main.rs"), Event::Activate)
        .unwrap();
    host.dispatch(node("src/main.rs"), Event::CheckedChanged(true))
        .unwrap();
    host.dispatch(node("Expand Updates"), Event::Activate)
        .unwrap();
    host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    assert!(matches!(
        commands.borrow().as_slice(),
        [
            Action::ReviewFold(12, 5, false),
            Action::ReviewDiff(12, 5),
            Action::ReviewEdit(12, 5),
            Action::ReviewFold(12, 9, true)
        ]
    ));
}

#[test]
fn narrow_review_keeps_the_file_buttons_and_expands_only_the_single_diff() {
    let win = window();
    let host = win.app();
    let ui = Ui::new(host.scope());
    let file = "src/很长的目录名/a-long-component-name/another-directory/main.rs";
    let review = |id: u64, expanded: bool| {
        set(ui.review_tree, [(1, (Some(expanded), true))].into());
        set(
            ui.choices,
            vec![
                row("Cancel", Action::Review(id, false), 0),
                row("Apply", Action::Review(id, true), 0),
                row("All edits", Action::ReviewEdit(id, 0), 0),
                row(file, Action::ReviewEdit(id, 1), 1),
                row("Group Changes By Type", Action::ReviewGroup(id, true), 0),
            ],
        );
    };
    set(ui.palette, "review".into());
    set(ui.review, "@@ -1 +1 @@\n-old\n+new\n".repeat(60));
    review(11, true);
    win.mount(
        view()
            .class("workbench")
            .fill(palette(ui, &Bus::for_ui_tests())),
    )
    .unwrap();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let choices = ui.choices_node.get_untracked().unwrap();
    let body = ui.review_node.get_untracked().unwrap();
    let node = |s: &str| named(&win, choices, s);
    let bounds = |node| {
        let (tx, rx) = std::sync::mpsc::channel();
        host.scope()
            .request(Query::Bounds(node), move |result| {
                if let Ok(QueryValue::Bounds(r)) = result {
                    tx.send(r).unwrap();
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    let original = bounds(body);
    let list = bounds(choices);
    let fold = bounds(node(&format!("Collapse {file}")));
    let toggle = bounds(node(file));
    let diff = bounds(node(&format!("Open Diff for {file}")));
    assert!(matches!(
        host.tree().node(node(file)).unwrap().descriptor.view().props,
        Props::Check(c) if c.mode == CheckMode::Mixed
    ));
    assert!(fold.width >= 20. && toggle.width > 120. && diff.width >= 36.);
    assert!(fold.x >= list.x && fold.x + fold.width <= toggle.x + 1.);
    assert!(toggle.x + toggle.width <= diff.x + 1.);
    assert!(diff.x + diff.width <= (list.x + list.width + 1.).min(391.));
    assert!((fold.y - diff.y).abs() <= 1. && diff.y + diff.height <= list.y + list.height + 1.);
    assert!(bounds(node("Group Changes By Type")).height >= 31.);

    // The palette stays in review mode. Only the rows switch, so the overlay
    // and heading must depend on the action type as well as the palette name.
    set(ui.review_tree, Default::default());
    set(
        ui.choices,
        vec![row("Back to Refactor Preview", Action::ReviewBack(12), 0)],
    );
    settle();
    let enlarged = bounds(body);
    let back = bounds(node("Back to Refactor Preview"));
    assert!(
        enlarged.height > original.height + 80.,
        "{original:?} {enlarged:?}"
    );
    assert!(back.height >= 31. && back.y + back.height <= 561.);
    assert!(back.y >= enlarged.y + enlarged.height - 1.);
    let (tx, rx) = std::sync::mpsc::channel();
    host.scope()
        .request(Query::ScrollMetrics(body), move |reply| {
            if let Ok(QueryValue::ScrollMetrics(m)) = reply {
                tx.send(m.content_height > m.viewport_height).unwrap();
            }
        })
        .unwrap();
    settle();
    assert!(rx.try_recv().unwrap());
    review(13, false);
    settle();
    assert!(bounds(node(&format!("Expand {file}"))).width >= 20.);
    assert!((bounds(body).height - original.height).abs() <= 1.);
}

#[test]
fn narrow_workspace_review_keeps_the_warning_and_a_scrollable_tree_when_empty() {
    let win = window();
    win.renderer().set_viewport(360, 400, 1.).unwrap();
    let host = win.app();
    let ui = Ui::new(host.scope());
    let title = "Apply Workspace Changes";
    let populate = |id, enabled| {
        let mut confirm = row(title, Action::Review(id, true), 0);
        confirm.icon = if enabled {
            "workspace-edit"
        } else {
            "workspace-edit-disabled"
        }
        .into();
        confirm.detail = if enabled {
            "Confirm file operations"
        } else {
            "No changes selected"
        }
        .into();
        let mut rows = vec![row("Cancel", Action::Review(id, false), 0), confirm];
        let mut controls = std::collections::BTreeMap::new();
        for key in 0..20 {
            let label = if key == 0 {
                "All edits".to_owned()
            } else {
                format!("file-{key}.rs")
            };
            let mut item = row(&label, Action::ReviewEdit(id, key), usize::from(key != 0));
            item.icon = if enabled { "ref-on" } else { "ref-off" }.into();
            controls.insert(key, ((key != 0).then_some(false), key != 0));
            rows.push(item);
        }
        rows.push(row(
            "Group Changes By Type",
            Action::ReviewGroup(id, true),
            0,
        ));
        set(ui.review_tree, controls);
        set(ui.choices, rows);
    };
    set(ui.palette, "review".into());
    set(ui.review, "Create file\n".repeat(40));
    populate(14, true);
    win.mount(
        view()
            .class("workbench")
            .fill(palette(ui, &Bus::for_ui_tests())),
    )
    .unwrap();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let choices = ui.choices_node.get_untracked().unwrap();
    let node = |s: &str| named(&win, choices, s);
    for enabled in [true, false] {
        if !enabled {
            set(ui.review, "No effective changes selected.".into());
            populate(15, false);
            settle();
        }
        assert!(workspace_review(ui));
        let heading = edit_instructions(ui);
        assert!(heading.contains("disk") && heading.contains("G Group"));
        assert!(matches!(
            host.tree().node(node(title)).unwrap().descriptor.view().props,
            Props::Button(b) if b.enabled == enabled
        ));
        assert!(matches!(
            host.tree().node(node("All edits")).unwrap().descriptor.view().props,
            Props::Check(c) if c.enabled && c.checked == enabled
        ));
        let (tx, rx) = std::sync::mpsc::channel();
        host.scope()
            .request(Query::ScrollMetrics(choices), move |reply| {
                if let Ok(QueryValue::ScrollMetrics(m)) = reply {
                    tx.send(m).unwrap();
                }
            })
            .unwrap();
        settle();
        let m = rx.try_recv().unwrap();
        assert!(m.viewport_height >= 96. && m.content_height > m.viewport_height);
    }
}

fn diff_tabs(id: u64, active: Option<usize>) -> Vec<ReviewTab> {
    (0..8)
        .map(|file| ReviewTab {
            id,
            file,
            label: format!("src/module-{file}/lib.rs"),
            active: Some(file) == active,
        })
        .collect()
}

#[test]
fn diff_tab_and_hunk_buttons_refresh_tickets_even_when_labels_stay_the_same() {
    let win = window();
    let host = win.app();
    let ui = Ui::new(host.scope());
    let root = host.scope().cage(None);
    let commands = Rc::new(RefCell::new(Vec::new()));
    let capture = commands.clone();
    let send = move |action| capture.borrow_mut().push(action);
    let publish = |id| {
        set(ui.review_tabs, diff_tabs(id, Some(1)));
        set(ui.review_hunks, Some((id, 1, 3)));
    };
    publish(50);
    win.mount(view().class("workbench").node_ref(root).fill((
        review_diff_tabs(ui, send.clone()),
        review_diff_hunks(ui, send),
    )))
    .unwrap();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let press = |label| {
        let id = named(&win, root.get_untracked().unwrap(), label);
        host.dispatch(id, Event::Activate).unwrap();
        settle();
    };
    settle();
    press("Show Diff Tab src/module-0/lib.rs");
    publish(51);
    settle();
    press("Show Diff Tab src/module-0/lib.rs");
    press("Close Diff Tab src/module-1/lib.rs");
    press("Previous Change");
    press("Next Change");
    press("Show All Changes");
    assert!(matches!(
        commands.borrow().as_slice(),
        [
            Action::ReviewTab(50, 0, false),
            Action::ReviewTab(51, 0, false),
            Action::ReviewTab(51, 1, true),
            Action::ReviewHunk(51, -1),
            Action::ReviewHunk(51, 1),
            Action::ReviewHunk(51, 0)
        ]
    ));
}

#[test]
fn narrow_diff_tabs_scroll_independently_above_the_tree_and_the_full_patch() {
    let win = window();
    let host = win.app();
    let ui = Ui::new(host.scope());
    let root = host.scope().cage(None);
    let tree = |id| {
        set(ui.review_tabs, diff_tabs(id, None));
        set(ui.review_hunks, None);
        set(
            ui.choices,
            vec![
                row("Cancel", Action::Review(id, false), 0),
                row("Apply", Action::Review(id, true), 0),
                row("All edits", Action::ReviewEdit(id, 0), 0),
            ],
        );
    };
    set(ui.palette, "review".into());
    set(ui.review, "@@ -2 +2 @@\n-a\n+b\n".repeat(64));
    tree(78);
    win.mount(
        view()
            .class("workbench")
            .node_ref(root)
            .fill(palette(ui, &Bus::for_ui_tests())),
    )
    .unwrap();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let node = |label| named(&win, root.get_untracked().unwrap(), label);
    let bounds = |node| {
        let (tx, rx) = std::sync::mpsc::channel();
        host.scope()
            .request(Query::Bounds(node), move |reply| {
                if let Ok(QueryValue::Bounds(r)) = reply {
                    tx.send(r).unwrap();
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    let metrics = |node| {
        let (tx, rx) = std::sync::mpsc::channel();
        host.scope()
            .request(Query::ScrollMetrics(node), move |reply| {
                if let Ok(QueryValue::ScrollMetrics(m)) = reply {
                    tx.send(m).unwrap();
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    let strip = node("Review Diff Tabs");
    let body = ui.review_node.get_untracked().unwrap();
    let tabs = metrics(strip);
    assert!(tabs.content_width > tabs.viewport_width && tabs.viewport_width > 300.);
    assert!(bounds(node("All edits")).height > 20.);
    host.scope()
        .action(glory::render::Action::ScrollTo {
            node: strip,
            x: 120.,
            y: 0.,
        })
        .unwrap();
    settle();
    assert!(metrics(strip).x > 0.);
    assert_eq!(metrics(body).y, 0.);

    set(ui.review_tabs, diff_tabs(79, Some(7)));
    set(ui.review_hunks, Some((79, 0, 64)));
    set(
        ui.choices,
        vec![row("Back to Refactor Preview", Action::ReviewBack(79), 0)],
    );
    settle();
    let current = bounds(ui.active_review_tab.get_untracked().unwrap());
    let bar = bounds(strip);
    assert!(current.x >= bar.x - 1. && current.x + current.width <= bar.x + bar.width + 1.);
    let patch = bounds(body);
    assert!(patch.width > 300. && patch.height > 250.);
    let mut edge = 0.;
    for label in ["Previous Change", "Next Change", "Show All Changes"] {
        let r = bounds(node(label));
        assert!(r.width > 30. && r.height > 20. && r.x >= edge && r.x + r.width <= 390.);
        assert!(r.y >= bar.y + bar.height - 1. && r.y + r.height <= patch.y + 1.);
        edge = r.x + r.width - 1.;
    }
    let back = bounds(node("Back to Refactor Preview"));
    assert!(back.y >= patch.y + patch.height - 1. && back.y + back.height <= 561.);
    let before = metrics(strip).x;
    host.scope()
        .action(glory::render::Action::ScrollTo {
            node: body,
            x: 0.,
            y: 100.,
        })
        .unwrap();
    settle();
    assert!(metrics(body).y > 0.);
    assert_eq!(metrics(strip).x, before);
    tree(80);
    settle();
    assert!(bounds(strip).height > 20. && bounds(node("All edits")).height > 20.);
    let with_tabs = bounds(body).height;
    set(ui.review_tabs, Vec::new());
    settle();
    assert!(bounds(body).height > with_tabs);
}
