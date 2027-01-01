use super::*;
use glory::apace::shell::WindowApp;
use glory::render::{Action as HostAction, Event, Props, Query, QueryValue, Rect};
use std::sync::mpsc;

fn named(app: &glory::App, name: &str) -> NodeId {
    let tree = app.tree();
    let mut stack = tree.roots().to_vec();
    while let Some(id) = stack.pop() {
        let node = tree.node(id).unwrap();
        if node.descriptor.view().name.as_deref() == Some(name) {
            return id;
        }
        stack.extend_from_slice(&node.children);
    }
    panic!("missing {name}");
}

#[test]
fn context_is_bounded_and_uses_each_snapshots_own_line_numbers() {
    let body = "内容\r\n".repeat(MERGE_PAGE + 1);
    let source = Source {
        line: Some(6),
        before: "outside\none\rtwo\r\nthree\nfour\n",
        body: &body,
        after: "a\rb\nc\r\nd\routside\n",
    };
    let first = source_rows(&source, 0, 0, &[]);
    assert_eq!(first.len(), MERGE_PAGE + 4);
    assert_eq!(first[0], Row::new(2, "one", "context"));
    assert_eq!(first[4], Row::new(6, "内容", ""));
    let last = source_rows(&source, 0, 1, &[]);
    assert_eq!(last.len(), 5);
    assert_eq!(last[0], Row::new(6 + MERGE_PAGE, "内容", ""));
    assert_eq!(last[4], Row::new(10 + MERGE_PAGE, "d", "context"));
    let other = Source {
        line: Some(12),
        body: "\na\rb",
        ..source
    };
    let rows = source_rows(&other, 2, 0, &[]);
    assert_eq!(rows[4], Row::new(12, "", ""));
    assert_eq!(rows[6], Row::new(14, "b", ""));
}

#[test]
fn unlocated_inputs_preserve_repeated_lines_without_made_up_numbers() {
    let source = Source {
        line: None,
        before: "before\n",
        body: "same\r\nsame\n",
        after: "after",
    };
    let rows = source_rows(&source, 2, 0, &[]);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].mark, "merge-unmapped");
    assert_eq!(rows[1], rows[2]);
    assert!(rows.iter().all(|row| row.number == 0));
    let app = glory::App::memory();
    let ui = MergeUi::new(app.scope());
    set(ui.inputs[2].rows, rows);
    app.mount(ui.panel(|_| {})).unwrap();
    app.flush().unwrap();
    let source = Source {
        line: Some(1),
        before: "",
        body: "",
        after: "tail",
    };
    let rows = source_rows(&source, 1, 0, &[]);
    assert_eq!(rows[0].mark, "merge-empty");
    assert_eq!(rows[1], Row::new(1, "tail", "context"));
}

#[test]
fn nonconflicting_highlights_use_base_or_side_ranges_and_preserve_gaps() {
    let source = Source {
        line: Some(4),
        before: "a\nb\nc\n",
        body: "conflict\n",
        after: "d\ne\n",
    };
    let changes = [
        Automatic {
            side: 0,
            range: 1..2,
            base: 2..4,
            other: 2..4,
            original: Some(1..2),
        },
        Automatic {
            side: 2,
            range: 5..5,
            base: 5..6,
            other: 5..6,
            original: None,
        },
    ];
    let current = source_rows(&source, 0, 0, &changes);
    assert_eq!(current[0], Row::new(1, "a", "merge-auto"));
    assert_eq!(current[1].mark, "context");
    let base = source_rows(&source, 1, 0, &changes);
    assert_eq!(base[0].mark, "context");
    assert_eq!(base[1].mark, "merge-auto-base");
    assert_eq!(base[2].mark, "merge-auto-base");
    assert_eq!(base[3].mark, "");
    let incoming = source_rows(&source, 2, 0, &changes);
    assert_eq!(incoming[0].mark, "context");
    assert_eq!(incoming[4], Row::new(5, "d", "merge-auto-seam"));
    assert_eq!(incoming[5].mark, "context");
}

#[test]
fn toolbar_sends_merge_commands_with_the_current_draft_generation() {
    let app = glory::App::memory();
    let ui = MergeUi::new(app.scope());
    let calls = app.scope().cage(Vec::new());
    set(ui.has_base, true);
    ui.availability(true, true);
    set(ui.automatic, 3);
    set(ui.epoch, 20);
    app.mount(ui.panel(move |a| calls.revise(|list| list.push(a))))
        .unwrap();
    let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
    press("Merge actions");
    press("Toggle merge layout");
    set(ui.epoch, 21);
    ui.layout(MergeLayout {
        columns: true,
        ..Default::default()
    });
    app.flush().unwrap();
    press("Toggle Base pane");
    press("Previous unresolved conflict");
    press("List unresolved conflicts");
    press("Next unresolved conflict");
    press("Toggle automatic changes");
    press("List automatic changes");
    press("Open Current preview");
    press("Open Incoming preview");
    press("Open Base preview");
    press("Open Result preview");
    assert!(
        calls.get_untracked()
            == [
                Action::Merge(20, "mergeActions"),
                Action::Merge(20, "mergeToggleLayout"),
                Action::Merge(21, "mergeToggleBase"),
                Action::Merge(21, "mergePrevUnresolved"),
                Action::Merge(21, "mergeListUnresolved"),
                Action::Merge(21, "mergeNextUnresolved"),
                Action::Merge(21, "mergeToggleAutomatic"),
                Action::Merge(21, "mergeListAutomatic"),
                Action::Merge(21, "mergeOpenCurrent"),
                Action::Merge(21, "mergeOpenIncoming"),
                Action::Merge(21, "mergeOpenBase"),
                Action::Merge(21, "mergeOpenResult"),
            ]
    );
}

#[test]
fn comparison_and_smart_buttons_have_independent_availability() {
    let app = glory::App::memory();
    let ui = MergeUi::new(app.scope());
    let calls = app.scope().cage(Vec::new());
    set(ui.epoch, 31);
    app.mount(ui.panel(move |a| calls.revise(|list| list.push(a))))
        .unwrap();
    let current = "Compare Current with Base";
    let incoming = "Compare Incoming with Base";
    let smart = "Smart merge";
    let press = |name, expected| {
        let node = named(&app, name);
        let enabled = matches!(app.tree().node(node).unwrap().descriptor.view().props, Props::Button(b) if b.enabled);
        assert_eq!(enabled, expected, "{name}");
        app.dispatch(node, Event::Activate).unwrap();
    };
    press(current, false);
    press(incoming, false);
    press(smart, false);
    // A whole-file snapshot may exist without a usable Base hunk.
    ui.availability(false, true);
    app.flush().unwrap();
    press(current, true);
    press(incoming, true);
    press(smart, false);
    set(ui.epoch, 32);
    set(
        ui.block,
        blocks::Block {
            epoch: 32,
            index: 1,
            line: 2,
            base: true,
            ..Default::default()
        },
    );
    ui.availability(true, true);
    app.flush().unwrap();
    press(smart, true);
    set(ui.checking, true);
    app.flush().unwrap();
    press(smart, false);
    press(current, false);
    press(incoming, false);
    ui.clear(33);
    app.flush().unwrap();
    press(smart, false);
    press(current, false);
    assert!(
        calls.get_untracked()
            == [
                Action::Merge(31, "mergeCompareCurrent"),
                Action::Merge(31, "mergeCompareIncoming"),
                Action::MergeBlock(32, 1, "mergeSmart"),
            ]
    );
}

#[test]
fn conflict_actions_retain_the_rendered_identity_and_only_allow_meaningful_edits() {
    let app = glory::App::memory();
    let ui = MergeUi::new(app.scope());
    let calls = app.scope().cage(Vec::new());
    let mut block = blocks::Block {
        epoch: 80,
        index: 2,
        line: 15,
        ..Default::default()
    };
    set(ui.block, block);
    set(
        ui.neighbours,
        vec![blocks::Block {
            index: 4,
            line: 36,
            ..block
        }],
    );
    app.mount(ui.panel(move |a| calls.revise(|v| v.push(a))))
        .unwrap();
    let press = |name, enabled| {
        let node = named(&app, name);
        assert_eq!(
            matches!(app.tree().node(node).unwrap().descriptor.view().props, Props::Button(b) if b.enabled),
            enabled,
            "{name}"
        );
        app.dispatch(node, Event::Activate).unwrap();
    };
    // The epoch cage may already be ahead while the prior nodes are mounted.
    set(ui.epoch, 81);
    press("Ignore Current", true);
    press("Ignore Incoming", true);
    press("Accept Current", true);
    press("Restore Base", false);
    press("Reveal conflict 5", true);
    press("Accept Incoming for conflict 5", true);
    block.epoch = 81;
    block.handled = [true, true];
    block.accepted = [true, false];
    set(ui.block, block);
    app.flush().unwrap();
    press("Remove Current", false);
    press("Incoming · reviewed", false);
    block.accepted = [true, true];
    set(ui.block, block);
    app.flush().unwrap();
    press("Remove Current", true);
    press("Remove Incoming", true);
    block.base = true;
    block.manual = true;
    block.accepted = [false, false];
    set(ui.block, block);
    app.flush().unwrap();
    press("Restore Base", true);
    set(ui.checking, true);
    app.flush().unwrap();
    press("Restore Base", false);
    press("Reveal conflict 5", false);
    assert!(
        calls.get_untracked()
            == [
                Action::MergeBlock(80, 2, "mergeIgnoreCurrent"),
                Action::MergeBlock(80, 2, "mergeIgnoreIncoming"),
                Action::MergeBlock(80, 2, "mergeCurrent"),
                Action::MergeBlock(80, 4, "mergeFocusBlock"),
                Action::MergeBlock(80, 4, "mergeIncoming"),
                Action::MergeBlock(81, 2, "mergeRemoveCurrent"),
                Action::MergeBlock(81, 2, "mergeRemoveIncoming"),
                Action::MergeBlock(81, 2, "mergeRestoreBase"),
            ]
    );
}

#[test]
fn page_markers_skip_alignment_gaps_and_bound_coincident_empty_conflicts() {
    use crate::git::merge_ranges::{Ranges, Resolution};
    let app = glory::App::memory();
    let ui = MergeUi::new(app.scope());
    let data = ResultBuffer::new("a\nb\nc".to_owned());
    let empty = Resolution {
        range: 2..2,
        choice: None,
        manual: false,
        handled: [false; 2],
        resolved: false,
    };
    let mut spans = Ranges(vec![empty.clone(); 1024]);
    spans.0.push(Resolution {
        range: 4..5,
        ..empty
    });
    let mut slots = [
        Slot::default(),
        Slot {
            row: Some(0),
            ..Default::default()
        },
        Slot {
            row: Some(1),
            ..Default::default()
        },
    ];
    ui.mark_blocks(&spans, 340, &data, 2, &mut slots);
    assert!(slots[0].badge.is_none());
    let badge = slots[1].badge.unwrap();
    assert!(badge.active);
    assert_eq!(badge.index, 340);
    assert_eq!(slots[2].badge.unwrap().index, 1024);
    assert_eq!(ui.neighbours.get_untracked().len(), 4);
}

#[test]
fn smart_order_is_explicit_and_both_inputs_are_selected() {
    let app = glory::App::memory();
    let ui = MergeUi::new(app.scope());
    let buffer = ResultBuffer::new("combined\n".into());
    for (choice, label) in [
        (Choice::Smart, "Smart · Current first"),
        (Choice::SmartIncomingFirst, "Smart · Incoming first"),
    ] {
        ui.show_choice(Some(choice));
        ui.preview(&buffer, 1..2, &mut 0, None, false, true);
        assert_eq!(
            ui.inputs.map(|c| c.selected.get_untracked()),
            [true, false, true]
        );
        assert_eq!(ui.resolution.get_untracked(), label);
    }
    ui.preview(&buffer, 1..2, &mut 0, None, true, true);
    assert_eq!(ui.inputs.map(|c| c.selected.get_untracked()), [false; 3]);
    assert_eq!(ui.resolution.get_untracked(), "Manual");
}

#[test]
fn reset_to_base_is_not_an_acceptance() {
    let app = glory::App::memory();
    let ui = MergeUi::new(app.scope());
    let data = ResultBuffer::new("original\r\n".into());
    set(ui.inputs[1].selected, true);
    set(ui.resolution, "Base".into());
    ui.preview(&data, 1..2, &mut 0, None, false, false);
    assert!(!ui.inputs[1].selected.get_untracked());
    assert!(!ui.resolved.get_untracked());
    assert_eq!(ui.resolution.get_untracked(), "Unresolved");
}

#[test]
fn narrow_editor_reorders_all_panes_without_replacing_the_focused_result() {
    let window = WindowApp::new();
    window.renderer().set_viewport(510, 520, 1.).unwrap();
    window.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/merge.css")
    ));
    let app = window.app();
    let ui = MergeUi::new(app.scope());
    set(ui.has_base, true);
    set(
        ui.block,
        blocks::Block {
            epoch: 90,
            line: 1,
            base: true,
            ..Default::default()
        },
    );
    ui.availability(true, true);
    for (column, title) in ui.inputs.into_iter().zip(["Current", "Base", "Incoming"]) {
        set(
            column.caption,
            format!("{title} · a-very-long-revision-name"),
        );
        set(column.rows, vec![Row::new(1, "File content", "")]);
    }
    let data = ResultBuffer::new(format!("{}{}", "line\n".repeat(30), "x".repeat(75)));
    let head = data.text().len();
    let cursor = Cursor {
        anchor: head - 3,
        head,
    };
    let mut page = 0;
    ui.preview(&data, 31..32, &mut page, Some(cursor), true, false);
    window
        .mount(view().class("workbench merging").fill(ui.panel(|_| {})))
        .unwrap();
    let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let query = |q| {
        let (tx, rx) = mpsc::channel();
        app.scope()
            .request(q, move |value| {
                let _ = tx.send(value.unwrap());
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    let bounds = |node| -> Rect {
        let QueryValue::Bounds(r) = query(Query::Bounds(node)) else {
            panic!("missing bounds")
        };
        r
    };
    settle();
    let input = ui.ime.get_untracked().unwrap();
    let result = ui.result_node.get_untracked().unwrap();
    let [ours, base, theirs] = ui.source_nodes.map(|node| node.get_untracked().unwrap());
    let start = bounds(ours);
    assert!((start.width - 254.).abs() < 2., "{start:?}");
    assert!(bounds(theirs).x >= start.x + start.width - 1.);
    assert!(bounds(result).width > 500.);
    for name in [
        "Merge actions",
        "Toggle merge layout",
        "Toggle Base pane",
        "Smart merge",
        "Toggle automatic changes",
        "List automatic changes",
        "Open Result preview",
        "Ignore Current",
        "Ignore Incoming",
        "Restore Base",
    ] {
        let rect = bounds(named(app, name));
        assert!(
            rect.width > 20. && rect.x + rect.width <= 510.,
            "{name} {rect:?}"
        );
    }
    // Moving to a conflict that cannot be auto-combined must not move
    // subsequent buttons under the pointer.
    let list_x = bounds(named(app, "List automatic changes")).x;
    ui.availability(false, true);
    settle();
    assert!((bounds(named(app, "List automatic changes")).x - list_x).abs() < 1.);
    ui.availability(true, true);
    settle();
    app.scope().action(HostAction::Focus(input)).unwrap();
    settle();
    for (side, node) in [(0, ours), (2, theirs)] {
        ui.focus_input(app.scope(), Some(side));
        settle();
        assert!(matches!(query(Query::Focus(node)), QueryValue::Focus(true)));
        assert_eq!(ui.focused.get_untracked(), Some(side));
    }
    ui.focus_input(app.scope(), None);
    settle();
    assert_eq!(ui.focused.get_untracked(), None);
    ui.show_choice(Some(Choice::SmartIncomingFirst));
    ui.preview(&data, 31..32, &mut page, Some(cursor), false, true);
    let arrange = |columns, show_base, base_center| {
        ui.layout(MergeLayout {
            columns,
            show_base,
            base_center,
            show_automatic: false,
        });
        ui.scroll(app.scope(), None);
        settle();
        assert_eq!(ui.ime.get_untracked(), Some(input));
        assert_eq!(ui.result_node.get_untracked(), Some(result));
        assert!(matches!(
            query(Query::Focus(input)),
            QueryValue::Focus(true)
        ));
        for (pane, side) in [(ours, "Current"), (theirs, "Incoming")] {
            let body = bounds(pane);
            let open = bounds(named(app, &format!("Open {side} preview")));
            let compare = bounds(named(app, &format!("Compare {side} with Base")));
            let accept = bounds(named(app, &format!("Accept {side}")));
            assert!(
                open.width > 35. && open.x + open.width <= compare.x + 1.,
                "{open:?} {compare:?}"
            );
            assert!(
                compare.width > 34. && compare.x >= body.x + 42.,
                "{side} {compare:?} {body:?}"
            );
            assert!(
                compare.x + compare.width <= accept.x + 1.,
                "{compare:?} {accept:?}"
            );
            assert!(
                accept.x + accept.width <= body.x + body.width + 1.
                    && accept.y + accept.height <= body.y + 1.,
                "{accept:?} {body:?}"
            );
        }
        let output = bounds(result);
        let caret = bounds(named(app, "Merge result caret"));
        assert!(
            caret.x >= output.x - 1. && caret.x + caret.width <= output.x + output.width + 1.,
            "{caret:?} {output:?}"
        );
        assert!(
            caret.y >= output.y - 1. && caret.y + caret.height <= output.y + output.height + 1.,
            "{caret:?} {output:?}"
        );
        (bounds(ours), output, bounds(theirs))
    };

    let (left, output, right) = arrange(false, true, true);
    let middle = bounds(base);
    assert!(left.x + left.width <= middle.x + 1. && middle.x + middle.width <= right.x + 1.);
    assert!(left.y + left.height <= output.y && middle.width > 150.);
    let (left, output, _) = arrange(false, true, false);
    let top = bounds(base);
    assert!(top.width > 500. && top.y + top.height <= left.y);
    assert!(left.y + left.height <= output.y && left.height > 55. && output.width > 500.);
    let (left, output, right) = arrange(true, true, true);
    let top = bounds(base);
    assert!(top.width > 500. && top.y + top.height <= output.y);
    assert!(left.x + left.width <= output.x + 1. && output.x + output.width <= right.x + 1.);
    assert!((left.y - output.y).abs() < 2. && output.width > 150.);
    let (_, tall, _) = arrange(true, false, false);
    assert!(tall.height > output.height + 100.);
    set(ui.has_base, false);
    let (fallback, _, _) = arrange(false, true, true);
    assert!((fallback.width - start.width).abs() < 1.);
}
