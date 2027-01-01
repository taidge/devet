use super::super::tests::{button_command, case};
use super::*;

fn traced() -> History {
    let mut history = History::default();
    history.begin(77, vec![case("lib", "probe")], false);
    for line in [
        "test probe ... FAILED",
        "---- probe stdout ----",
        "captured before panic",
        "thread 'probe' panicked at src/lib.rs:7:1:",
        "\x1b[31massertion `left == right` failed\x1b[0m",
    ] {
        history.line(0, false, line);
    }
    let prefix = (0..PAGE).map(|i| format!("row {i}\\n")).collect::<String>();
    history.line(0, false, &format!("  left: \"{prefix}值一\""));
    history.line(0, false, &format!(" right: \"{prefix}值二\""));
    history.line(0, false, "stack backtrace:");
    for i in 0..PAGE + 1 {
        history.line(0, false, &format!("   {i}: sample::symbol_{i}"));
        let location = match i {
            0 => "at /outside/other.rs:1:2",
            1 => "at ../other.rs:5:3",
            _ => "at src/lib.rs:7:1",
        };
        history.line(0, false, location);
    }
    for i in 0..20 {
        history.line(0, false, &format!("tail {i}"));
    }
    history.finish(false, false, None);
    history
}

fn click(browser: &mut Browser, history: &History, panel: &Panel, label: &str) -> Panel {
    browser
        .apply(history, button_command(panel, label))
        .unwrap();
    browser.panel(history)
}

#[test]
fn inspect_one_message_preserves_text_page_and_rejects_cross_mode_commands() {
    let mut history = traced();
    let mut browser = Browser::default();
    let text = browser.panel(&history);
    assert!(text.inspection.is_none());
    assert!(!text.tools.iter().any(|b| b.label == "Rerun with Backtrace"));
    assert!(
        text.lines
            .iter()
            .any(|l| l.text == "assertion `left == right` failed")
    );
    assert_eq!(
        button_command(&text, "Open Test Message in Editor"),
        "testing.results.inspect:77:0:1:text"
    );
    let page = click(&mut browser, &history, &text, "Next Message Page");
    assert!(page.lines.iter().any(|l| l.text == "tail 19"));
    let old_diff = button_command(&text, "Compare Assertion Values");
    assert!(browser.apply(&history, old_diff).is_err());
    let stack = click(&mut browser, &history, &page, "Show Test Call Stack");
    assert_eq!(browser.selected_message(&history), Some((77, 0, 1, 1)));
    assert!(stack.lines.is_empty());
    assert_eq!(
        button_command(&stack, "Peek Test Message"),
        "testing.results.peek:77:0:1:1"
    );
    let Some(InspectionView::Stack(rows)) = &stack.inspection else {
        panic!()
    };
    assert_eq!(rows.len(), PAGE);
    for row in &rows[..2] {
        assert!(row.open.is_none() && row.preview.is_none());
    }
    assert_eq!(rows[2].detail, "src/lib.rs:7:1");
    assert_eq!(
        rows[2].preview.as_deref(),
        Some("testing.results.inspect:77:0:1:preview:2")
    );
    let last = click(&mut browser, &history, &stack, "Next Stack Page");
    assert!(
        browser
            .apply(&history, button_command(&stack, "Show Test Message"))
            .is_err()
    );
    let Some(InspectionView::Stack(rows)) = &last.inspection else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, format!("sample::symbol_{PAGE}"));
    assert_eq!(
        rows[0].open,
        Some(format!("testing.results.inspect:77:0:1:frame:{PAGE}"))
    );
    assert!(
        browser
            .apply(&history, button_command(&page, "Compare Assertion Values"))
            .is_err()
    );
    let diff = click(&mut browser, &history, &last, "Compare Assertion Values");
    assert!(diff.lines.is_empty());
    assert!(
        browser
            .apply(&history, button_command(&page, "Previous Message Page"))
            .is_err()
    );
    assert!(
        browser
            .apply(&history, button_command(&last, "Previous Test Message"))
            .is_err()
    );
    for (label, op) in [
        ("Open Left Value", "left"),
        ("Open Right Value", "right"),
        ("Copy Left Value", "copyLeft"),
        ("Copy Right Value", "copyRight"),
    ] {
        assert_eq!(
            button_command(&diff, label),
            format!("testing.results.inspect:77:0:1:{op}")
        );
    }
    let end = click(&mut browser, &history, &diff, "Next Diff Page");
    let Some(InspectionView::Diff(rows)) = &end.inspection else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
    let left = rows[0].left.as_ref().unwrap();
    assert_eq!((left.number, left.text.as_str()), (PAGE + 1, "值一"));
    assert_eq!(left.changed, Some(3..6));
    assert!(
        browser
            .apply(&history, button_command(&diff, "Next Diff Page"))
            .is_err()
    );
    assert_eq!(
        click(&mut browser, &history, &end, "Show Test Message"),
        page
    );
    let peek = message_detail(&history, 77, 0, 1, 1).unwrap().0;
    assert_eq!(peek.lines, page.lines);
    let diff = click(&mut browser, &history, &page, "Compare Assertion Values");
    let output = click(&mut browser, &history, &diff, "Previous Test Message");
    assert!(output.inspection.is_none());
    assert_eq!(browser.selected_message(&history), Some((77, 0, 0, 0)));
    assert!(
        !output
            .tools
            .iter()
            .any(|b| b.label == "Compare Assertion Values"
                || b.label == "Show Test Call Stack"
                || b.label == "Rerun with Backtrace")
    );
    assert!(
        browser
            .apply(&history, button_command(&diff, "Show Test Message"))
            .is_err()
    );
    browser.select_message(&history, 77, 0, 1, 1).unwrap();
    assert_eq!(browser.panel(&history), page);
    click(&mut browser, &history, &page, "Compare Assertion Values");
    history.clear();
    assert!(browser.panel(&history).inspection.is_none());
    assert!(
        browser
            .apply(&history, button_command(&diff, "Next Diff Page"))
            .is_err()
    );
}

#[test]
fn aligned_values_preserve_blank_lines_insertion_points_and_utf8_edges() {
    let values = Assertion {
        left: "start\nα好Ω\nanchor\nlast".into(),
        right: "start\nα很美Ω\nanchor\ninserted\nlast\n".into(),
    };
    let rows = align(&values);
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0].left.as_ref().unwrap().changed, None);
    assert_eq!(rows[1].left.as_ref().unwrap().changed, Some(2..5));
    assert_eq!(rows[1].right.as_ref().unwrap().changed, Some(2..8));
    assert_eq!(rows[3].left, None);
    assert_eq!(rows[3].right.as_ref().unwrap().changed, Some(0..8));
    assert_eq!(rows[4].left.as_ref().unwrap().number, 4);
    assert_eq!(rows[4].right.as_ref().unwrap().number, 5);
    assert_eq!(rows[5].right.as_ref().unwrap().changed, Some(0..0));
    let prefix = "λ".repeat(WIDTH / 2);
    let values = Assertion {
        left: format!("{prefix}終"),
        right: format!("{prefix}{}終", "猫".repeat(WIDTH)),
    };
    let rows = align(&values);
    assert_eq!(rows[0].left.as_ref().unwrap().changed, None);
    assert_eq!(rows[1].left.as_ref().unwrap().changed, Some(0..0));
    let mut full = String::new();
    let mut changes = String::new();
    for cell in rows.iter().filter_map(|r| r.right.as_ref()) {
        assert_eq!(cell.number, 1);
        assert!(cell.text.len() <= WIDTH);
        if let Some(range) = &cell.changed {
            changes.push_str(&cell.text[range.clone()]);
        }
        full.push_str(&cell.text);
    }
    assert_eq!(full, values.right);
    assert_eq!(changes, "猫".repeat(WIDTH));
}

#[test]
fn frame_actions_lexically_exclude_other_roots_and_invalid_coordinates() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let frame = |path, row| {
        frame_row(
            &root,
            &Frame {
                label: "function".into(),
                location: Some((path, row, 1)),
            },
            "view",
            3,
        )
    };
    let local = frame(root.join("src").join("lib.rs"), 9);
    assert_eq!(local.open.as_deref(), Some("view:frame:3"));
    for row in [
        frame(root.parent().unwrap().join("outside.rs"), 9),
        frame("..\\secret.rs".into(), 9),
        frame("file.rs".into(), 0),
        frame("https://example.org".into(), 1),
    ] {
        assert!(row.preview.is_none() && row.open.is_none());
    }
}
