use super::*;
use glory::render::{Action as Host, ScrollMetrics};

fn long_repo(count: usize) -> tempfile::TempDir {
    repo_with(|version| {
        let mut text = String::from("start\n");
        for i in 0..count {
            text.push_str(&format!("{version} {i:04} {}\n", "abcdef".repeat(21)));
        }
        text.push_str(&format!("common\nmore\nunchanged\n{version} end\nend\n"));
        text
    })
}

#[test]
fn native_scroll_propagates_both_ways_without_resetting_peer_x_or_bouncing() {
    let tmp = long_repo(62);
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1240, 780, 1.).unwrap();
    let mut app = create(&win, &root);
    app.merge.layout.show_base = true;
    app.merge.layout.columns = true;
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    loaded(&mut app);
    settle();
    let ui = app.ui.merge;
    let [left, base, right] = ui.source_nodes.map(|n| n.get_untracked().unwrap());
    let result = ui.result_node.get_untracked().unwrap();
    let scope = win.app().scope().clone();
    let metrics = |node| -> ScrollMetrics {
        let (tx, rx) = mpsc::channel();
        scope
            .request(Query::ScrollMetrics(node), move |reply| {
                if let Ok(QueryValue::ScrollMetrics(m)) = reply {
                    tx.send(m).unwrap();
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    let scroll = |node, x, y| {
        scope.action(Host::ScrollTo { node, x, y }).unwrap();
        settle();
    };
    scroll(right, 130., 0.);
    assert!(metrics(right).x > 100.);
    scroll(left, 22., 282.);
    for pane in [left, base, right, result] {
        let m = metrics(pane);
        assert!((m.y - 282.).abs() < 1., "{pane:?}: {m:?}");
    }
    assert!((metrics(right).x - 130.).abs() < 1.);
    assert_eq!(metrics(result).x, 0.);
    scroll(result, 0., 492.);
    assert!((metrics(left).y - 492.).abs() < 1.);
    assert!((metrics(left).x - 22.).abs() < 1.);
    scroll(base, 0., 9999.);
    let bottom = metrics(base);
    assert!(bottom.y > 500.);
    for pane in [left, right, result] {
        let m = metrics(pane);
        assert!(
            (m.y - bottom.y.min(m.content_height - m.viewport_height)).abs() < 1.,
            "{bottom:?} -> {m:?}"
        );
    }
    app.cmd("mergeMixed").unwrap();
    settle();
    scroll(result, 0., 330.);
    // The opening marker is only in Result. The inputs have one fewer row.
    for pane in [left, base, right] {
        assert!((metrics(pane).y - 308.).abs() < 1., "{:?}", metrics(pane));
    }
    scroll(right, 110., 440.);
    assert!((metrics(result).y - 462.).abs() < 1.);
    assert!((metrics(base).y - 440.).abs() < 1.);
    let before = app.merge.draft.as_ref().unwrap().buffer.text().to_owned();
    app.cmd("mergeOpenBase").unwrap();
    settle();
    app.cmd("mergeReturn").unwrap();
    settle();
    assert_eq!(ui.result_node.get_untracked(), Some(result));
    assert_eq!(app.merge.draft.as_ref().unwrap().buffer.text(), before);
    app.cmd("mergeColumns").unwrap();
    app.cmd("mergeNext").unwrap();
    settle();
    scroll(result, 0., 9999.);
    let old = metrics(result);
    app.cmd("mergeSelect").unwrap();
    settle();
    app.merge_input("insert", "short\n", false, false).unwrap();
    settle();
    let after = metrics(result);
    assert!(after.content_height < old.content_height);
    assert!(
        after.y <= (after.content_height - after.viewport_height).max(0.) + 1.,
        "{after:?}"
    );
    for pane in [left, right, base] {
        let peer = metrics(pane);
        assert!(
            (peer.y
                - after
                    .y
                    .min((peer.content_height - peer.viewport_height).max(0.)))
            .abs()
                < 1.,
            "{after:?} vs {peer:?}"
        );
    }
    app.cmd("mergeUndo").unwrap();
    settle();
    assert_eq!(app.merge.draft.as_ref().unwrap().buffer.text(), before);
    assert_eq!(fs::read_to_string(root.join("demo.txt")).unwrap(), before);
}

#[test]
fn page_controls_and_undo_keep_conflict_and_original_offsets() {
    let tmp = long_repo(245);
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    loaded(&mut app);
    let current = |app: &App| {
        let d = app.merge.draft.as_ref().unwrap();
        (d.active, d.source_page, d.result_page)
    };
    let path = root.join("demo.txt");
    let original = fs::read_to_string(&path).unwrap();
    let stages = git(&root, &["ls-files", "-u"]);
    assert_eq!(current(&app), (0, 0, 0));
    app.cmd("mergePageNext").unwrap();
    assert_eq!(current(&app), (0, 1, 1));
    app.cmd("mergeSourceNext").unwrap();
    assert_eq!(current(&app), (0, 2, 2));
    app.cmd("mergeSourcePrev").unwrap();
    assert_eq!(current(&app), (0, 1, 1));
    app.cmd("mergePagePrev").unwrap();
    assert_eq!(current(&app), (0, 0, 0));
    app.cmd("mergeColumns").unwrap();
    app.cmd("mergeSelect").unwrap();
    assert!(app.merge_selected().unwrap().contains("incoming 0244"));
    app.merge_input("insert", "手改\n", false, false).unwrap();
    assert_eq!(app.ui.merge.source_pages.get_untracked(), 3);
    app.cmd("mergeUndo").unwrap();
    assert_eq!(app.merge.draft.as_ref().unwrap().buffer.text(), original);
    app.cmd("mergeNext").unwrap();
    assert_eq!(current(&app), (1, 0, 7));
    app.cmd("mergePagePrev").unwrap();
    assert_eq!(current(&app), (0, 1, 6));
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert_eq!(git(&root, &["ls-files", "-u"]), stages);
}
