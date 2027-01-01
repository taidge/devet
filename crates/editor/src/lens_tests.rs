use super::*;
use crate::model::Tabs;
use Motion::*;

fn fixture(text: &str, lines: &[usize]) -> (Editor, Document) {
    let mut tabs = Tabs::default();
    tabs.open("sample.rs".into(), text.into());
    let doc = tabs.docs.pop().unwrap();
    let mut editor = Editor::default();
    editor.set_lens_lines(&doc, Some(Arc::new(lines.to_vec())));
    (editor, doc)
}

fn check_rows(editor: &Editor, doc: &Document) -> Vec<usize> {
    let mut lines = vec![];
    let count = editor.row_count(doc);
    for row in 0..count {
        let segment = editor.screen_row(doc, row).unwrap();
        if let Some(line) = editor.lens_line(doc, row) {
            lines.push(line);
            assert_eq!(segment.line, line);
            assert!(segment.first);
            assert_eq!(editor.screen_row(doc, row + 1), Some(segment));
            assert_eq!(editor.row_at(doc, segment.start), row + 1);
        } else {
            assert_eq!(editor.row_at(doc, segment.start), row);
        }
    }
    for out in [count, usize::MAX] {
        assert_eq!(editor.screen_row(doc, out), None);
        assert_eq!(editor.lens_line(doc, out), None);
    }
    lines
}

#[test]
fn one_lens_per_valid_line_including_empty_last_line() {
    let (mut editor, doc) = fixture("abc\ndef\n", &[2, 0, 2, 99]);
    assert_eq!(editor.row_count(&doc), 5);
    assert_eq!(check_rows(&editor, &doc), [0, 2]);
    assert_eq!(editor.row_at(&doc, doc.text.len()), 4);
    assert_eq!(editor.top, 0);
    let key = editor.layout_key();
    editor.set_lens_lines(&doc, Some(Arc::new(vec![0, 2])));
    assert_eq!(editor.layout_key(), key);
    editor.top = 2;
    editor.set_lens_lines(&doc, Some(Arc::new(vec![0, 1, 2])));
    assert_ne!(editor.layout_key(), key);
    assert_eq!(editor.top, 3);
    assert_eq!(editor.lens_line(&doc, 2), Some(1));
    editor.set_lens_lines(&doc, None);
    assert_eq!(editor.top, 1);
    assert_eq!(editor.row_count(&doc), 3);
    assert!(check_rows(&editor, &doc).is_empty());
    assert!(!doc.dirty());
}

#[test]
fn arrow_keys_skip_lenses_but_pages_count_their_height() {
    let (mut editor, doc) = fixture("abcdefgh\n123\nxyz", &[0, 1]);
    editor.set_wrap(&doc, Some(4));
    assert_eq!(editor.row_count(&doc), 6);
    assert_eq!(check_rows(&editor, &doc), [0, 1]);
    for (motion, step, row) in [
        (Up, 1, 1),
        (Down, 1, 2),
        (Down, 1, 4),
        (Up, 1, 2),
        (Up, 1, 1),
        (PageDown, 2, 4),
        (PageUp, 1, 2),
        (PageUp, 20, 1),
        (PageDown, 20, 5),
    ] {
        editor.move_cursor(&doc, motion, false, step);
        assert_eq!(editor.row_at(&doc, editor.head), row);
    }
    editor.set_wrap(&doc, None);
    editor.jump(&doc, 1, 1, false);
    editor.move_cursor(&doc, PageDown, false, 2);
    assert_eq!(editor.row_at(&doc, editor.head), 3);
    editor.move_cursor(&doc, Up, false, 1);
    assert_eq!(editor.row_at(&doc, editor.head), 1);
}

#[test]
fn folding_hides_descendant_lenses_and_preserves_tail_anchor() {
    let (mut editor, doc) = fixture("fn f() {\n  value();\n}\ntail", &[0, 1, 3]);
    editor.set_wrap(&doc, Some(5));
    editor.top = editor.row_count(&doc) - 1;
    assert!(editor.fold_at(&doc, 0, "fold"));
    assert_eq!(check_rows(&editor, &doc), [0, 3]);
    assert_eq!(editor.top, editor.row_count(&doc) - 1);
    editor.jump(&doc, 2, 1, false);
    assert_eq!(check_rows(&editor, &doc), [0, 1, 3]);
    assert_eq!(editor.top, editor.row_count(&doc) - 1);
    assert_eq!(editor.screen_row(&doc, editor.top).unwrap().line, 3);
}

#[test]
fn inlays_rewrap_above_scrolled_lens_and_removing_it_reveals_owner() {
    let (mut editor, doc) = fixture("abcdef\nxy", &[1]);
    editor.set_wrap(&doc, Some(6));
    editor.top = 1;
    editor.set_inlays(
        &doc,
        Some(Arc::new(vec![Inlay {
            byte: 2,
            label: "xx".into(),
            kind: 1,
            tooltip: String::new(),
            pieces: vec![],
        }])),
    );
    assert_eq!(editor.top, 2);
    assert_eq!(editor.lens_line(&doc, editor.top), Some(1));
    assert_eq!(check_rows(&editor, &doc), [1]);
    editor.set_wrap(&doc, Some(12));
    assert_eq!(editor.top, 1);
    assert_eq!(editor.lens_line(&doc, editor.top), Some(1));
    editor.set_lens_lines(&doc, None);
    assert_eq!(editor.top, 1);
    assert_eq!(editor.row_at(&doc, 7), 1);
}

#[test]
fn stale_split_cannot_expose_old_lenses_after_typing_or_undo() {
    let (mut editor, mut doc) = fixture("a\nb\nc", &[0, 1]);
    editor.top = 4;
    let mut peer = Editor::default();
    peer.set_wrap(&doc, Some(5));
    peer.set_lens_lines(&doc, Some(Arc::new(vec![2])));
    peer.top = 2;
    editor.swap_view(&mut peer);
    assert_eq!(check_rows(&editor, &doc), [2]);
    assert_eq!(check_rows(&peer, &doc), [0, 1]);
    editor.jump(&doc, 1, 2, false);
    editor.insert(&mut doc, "z");
    assert_eq!(editor.top, 2);
    assert!(check_rows(&editor, &doc).is_empty());
    assert!(check_rows(&peer, &doc).is_empty());
    peer.resync(&doc);
    assert_eq!(peer.top, 2);
    editor.set_lens_lines(&doc, Some(Arc::new(vec![1])));
    editor.undo(&mut doc);
    assert_eq!(doc.text, "a\nb\nc");
    assert!(check_rows(&editor, &doc).is_empty());
    editor.redo(&mut doc);
    assert!(check_rows(&editor, &doc).is_empty());
    peer.set_lens_lines(&doc, Some(Arc::new(vec![0, 1])));
    peer.insert(&mut doc, "\n");
    assert!(check_rows(&peer, &doc).is_empty());
}

#[test]
fn rectangles_only_create_carets_on_code_rows() {
    let (mut editor, doc) = fixture("aaa\nbbb\nccc", &[0, 1, 2]);
    editor.column_select(&doc, (5, 0), (0, 2));
    assert_eq!(editor.selection_count(), 3);
    assert_eq!(editor.head, 2);
    editor.column_select(&doc, (0, 8), (5, 9));
    assert_eq!(editor.selection_count(), 3);
    editor.jump(&doc, 1, 1, false);
    let mut rect = Rectangle::default();
    rect.extend(&mut editor, &doc, 1, 1);
    assert_eq!(editor.selection_count(), 2);
    assert_eq!(editor.head, 5);
    rect.extend(&mut editor, &doc, 0, 1);
    assert_eq!(editor.selection_count(), 3);
    assert_eq!(editor.head, 9);
    rect.extend(&mut editor, &doc, 0, -2);
    assert_eq!(editor.selection_count(), 1);
    assert_eq!(editor.head, 1);
}

#[test]
fn sparse_zones_round_trip_across_projection_blocks() {
    let body = "界\te\u{301}abcdef\n".repeat(3 * BLOCK + 10);
    let lines: Vec<_> = (0..3 * BLOCK + 10).step_by(7).collect();
    let (mut editor, doc) = fixture(&body, &lines);
    for width in [Some(8), Some(4), None] {
        editor.set_wrap(&doc, width);
        assert_eq!(check_rows(&editor, &doc), lines);
    }
}
