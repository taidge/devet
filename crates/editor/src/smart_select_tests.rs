use super::*;
use crate::model::Tabs;

fn fixture(source: &str, head: usize) -> (Editor, Document) {
    let mut tabs = Tabs::default();
    tabs.open("selection.rs".into(), source.into());
    let doc = tabs.docs.pop().unwrap();
    let mut ed = Editor::default();
    ed.set_head(head, false);
    ed.resync(&doc);
    (ed, doc)
}

fn selections(ed: &Editor) -> Vec<Cursor> {
    std::iter::once(ed.primary())
        .chain(ed.secondary().iter().copied())
        .collect()
}

#[test]
fn nested_words_brackets_line_whitespace_and_block_header_are_reversible() {
    let source = "  fn run() {\n    let n = call(fooBar, other);  \n  }\n";
    let (mut ed, doc) = fixture(source, source.find("foo").unwrap() + 1);
    let levels = [
        "foo",
        "fooBar",
        "fooBar, other",
        "(fooBar, other)",
        "let n = call(fooBar, other);",
        "    let n = call(fooBar, other);  ",
        "\n    let n = call(fooBar, other);  \n  ",
        "{\n    let n = call(fooBar, other);  \n  }",
        "fn run() {\n    let n = call(fooBar, other);  \n  }",
        "  fn run() {\n    let n = call(fooBar, other);  \n  }",
        source,
    ];
    let origin = ed.primary();
    for expected in levels {
        assert!(ed.smart_select(&doc, true, None), "{expected:?}");
        assert_eq!(ed.selected(&doc), expected);
        assert!(ed.smart_valid(&doc));
    }
    assert!(!ed.smart_select(&doc, true, None));
    for expected in levels.iter().rev().skip(1) {
        assert!(ed.smart_select(&doc, false, None));
        assert_eq!(ed.selected(&doc), *expected);
    }
    assert!(ed.smart_select(&doc, false, None));
    assert_eq!(ed.primary(), origin);
    assert!(!ed.smart_select(&doc, false, None));
    assert!(!doc.dirty());
}

#[test]
fn hump_separators_acronyms_and_combining_graphemes() {
    for (value, expected) in [
        ("get|User", "User"),
        ("HT|TPServer", "HTTP"),
        ("HTTP|Server", "Server"),
        ("get|_user", "get"),
        ("get_|user", "user"),
        ("get-u|ser", "user"),
        ("foo_e\u{301}|lan", "e\u{301}lan"),
        ("foo_|中文", "中文"),
        ("foo_|👨‍👩‍👧‍👦", "👨‍👩‍👧‍👦"),
    ] {
        let (mut ed, doc) = fixture(&value.replace('|', ""), value.find('|').unwrap());
        assert!(ed.smart_select(&doc, true, None));
        assert_eq!(ed.selected(&doc), expected, "{value}");
        assert!(ed.smart_select(&doc, true, None));
        assert_eq!(ed.selected(&doc), doc.text);
    }
}

#[test]
fn options_and_reset_rebuild_only_from_the_live_selection() {
    let source = "first\n  fooBar  \nlast";
    let (mut ed, doc) = fixture(source, 9);
    assert!(ed.smart_select_with_options(&doc, true, None, false, false));
    assert_eq!(ed.selected(&doc), "fooBar");
    assert!(ed.smart_select_with_options(&doc, true, None, false, false));
    assert_eq!(ed.selected(&doc), source);
    assert!(ed.smart_select_with_options(&doc, false, None, false, false));
    assert_eq!(ed.selected(&doc), "fooBar");
    assert!(ed.smart_select_with_options(&doc, true, None, false, true));
    assert_eq!(ed.selected(&doc), "  fooBar  ");
    assert!(ed.smart_select_with_options(&doc, false, None, false, true));
    assert_eq!(ed.selected(&doc), "fooBar");
    assert!(!ed.smart_select_with_options(&doc, false, None, false, true));
    ed.reset_smart();
    assert!(!ed.smart_valid(&doc));
    assert!(!ed.smart_select(&doc, false, None));
}

#[test]
fn hidden_endpoints_are_revealed_and_the_original_cursor_can_be_restored() {
    let source = "fn run() {\n    call();\n}\n";
    let (mut ed, doc) = fixture(source, 4);
    assert!(ed.fold_at(&doc, 0, "fold"));
    assert!(ed.folds.hidden(1));
    let target = source.find("call").unwrap() + 4;
    let ranges = [vec![0..target]];
    assert!(ed.smart_select_with_options(&doc, true, Some(&ranges), true, false));
    assert_eq!(ed.selected(&doc), "run");
    assert!(ed.smart_select_with_options(&doc, true, None, true, false));
    assert_eq!(ed.range(), 0..target);
    assert!(!ed.folds.hidden(1));
    assert!(ed.smart_select_with_options(&doc, false, None, true, false));
    assert!(ed.smart_select_with_options(&doc, false, None, true, false));
    assert_eq!(ed.range(), 4..4);
}

#[test]
fn merged_reverse_selections_recover_original_direction_and_primary() {
    let (mut ed, doc) = fixture("[aa, bb] tail", 6);
    ed.use_primary(Cursor::new(7, 6));
    ed.secondary = vec![Cursor::new(1, 2)];
    let mut snapshots = vec![selections(&ed)];
    for (count, selected) in [
        (2, "bb"),
        (1, "aa, bb"),
        (1, "[aa, bb]"),
        (1, "[aa, bb] tail"),
    ] {
        assert!(ed.smart_select(&doc, true, None));
        assert_eq!(ed.selection_count(), count);
        assert_eq!(ed.selected(&doc), selected);
        assert!(ed.anchor > ed.head);
        snapshots.push(selections(&ed));
    }
    assert!(!ed.smart_select(&doc, true, None));
    for expected in snapshots.iter().rev().skip(1) {
        assert!(ed.smart_select(&doc, false, None));
        assert_eq!(&selections(&ed), expected);
    }
    assert!(!ed.smart_select(&doc, false, None));
}

#[test]
fn different_chain_lengths_undo_a_merge_in_one_step() {
    let (mut ed, doc) = fixture("fooBar zz", 1);
    ed.toggle_cursor(&doc, 8);
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selected(&doc), "zz");
    assert_eq!(ed.secondary()[0].range(), 0..3);
    let before = selections(&ed);
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selection_count(), 1);
    assert_eq!(ed.selected(&doc), doc.text);
    assert!(!ed.smart_select(&doc, true, None));
    assert!(ed.smart_select(&doc, false, None));
    assert_eq!(selections(&ed), before);
}

#[test]
fn adjacent_subwords_stay_distinct_until_the_shared_word_is_selected() {
    let (mut ed, doc) = fixture("fooBar()", 1);
    ed.toggle_cursor(&doc, 4);
    let original = selections(&ed);
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.range(), 3..6);
    assert_eq!(ed.secondary()[0].range(), 0..3);
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selection_count(), 1);
    assert_eq!(ed.selected(&doc), "fooBar");
    assert!(ed.smart_select(&doc, false, None));
    assert_eq!(ed.selection_count(), 2);
    assert!(ed.smart_select(&doc, false, None));
    assert_eq!(selections(&ed), original);
}

#[test]
fn renamed_document_and_changed_secondary_selection_cannot_reuse_ranges() {
    let (mut ed, mut doc) = fixture("one two", 0);
    ed.toggle_cursor(&doc, 4);
    assert!(ed.smart_select(&doc, true, None));
    ed.clear_secondary();
    assert!(!ed.smart_valid(&doc));
    assert!(!ed.smart_select(&doc, false, None));
    assert!(ed.smart_select(&doc, true, None));
    doc.set_path("renamed.rs".into());
    assert!(!ed.smart_valid(&doc));
    assert!(!ed.smart_select(&doc, false, None));
}

#[test]
fn semantic_ranges_are_primary_first_and_replace_local_brackets() {
    let (mut ed, doc) = fixture("left(a) right(b)", 5);
    ed.toggle_cursor(&doc, 14);
    let ranges = [vec![0..16, 8..16, 8..16], vec![0..7, 0..16]];
    assert!(ed.smart_select(&doc, true, Some(&ranges)));
    assert_eq!(ed.selected(&doc), "b");
    assert_eq!(ed.secondary()[0].range(), 5..6);
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selected(&doc), "right(b)");
    assert_eq!(ed.secondary()[0].range(), 0..7);
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selection_count(), 1);
    assert!(ed.smart_select(&doc, false, None));
    assert_eq!(ed.selected(&doc), "right(b)");
    ed.set_head(5, false);
    let mismatched = [vec![0..7], vec![8..16]];
    assert!(ed.smart_select(&doc, true, Some(&mismatched)));
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selected(&doc), "(a)");
}

#[test]
fn malformed_semantic_positions_and_quoted_brackets_do_not_corrupt_selection() {
    let source = "f(éx, \"ignored )\", e\u{301})";
    let (mut ed, doc) = fixture(source, 2);
    let accent = source.find('\u{301}').unwrap();
    let ranges = [vec![0..3, 0..accent, 0..usize::MAX, 4..6, 2..2]];
    assert!(ed.smart_select(&doc, true, Some(&ranges)));
    assert_eq!(ed.selected(&doc), "éx");
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selected(&doc), "éx, \"ignored )\", e\u{301}");
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selected(&doc), &source[1..]);
}

#[test]
fn empty_pairs_blank_lines_and_empty_documents() {
    let (mut ed, doc) = fixture("f()\n   \n", 2);
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selected(&doc), "()");
    ed.set_head(5, false);
    assert!(ed.smart_select(&doc, true, None));
    assert_eq!(ed.selected(&doc), "   ");
    let (mut ed, doc) = fixture("", 0);
    assert!(!ed.smart_select(&doc, true, None));
    assert!(!ed.smart_select(&doc, false, None));
}

#[test]
fn swapping_views_keeps_history_local_and_edits_invalidate_after_undo() {
    let (mut ed, mut doc) = fixture("fooBar other", 1);
    let mut peer = Editor::default();
    peer.set_head(9, false);
    assert!(ed.smart_select(&doc, true, None));
    ed.swap_view(&mut peer);
    assert!(!ed.smart_valid(&doc));
    assert!(peer.smart_valid(&doc));
    assert!(peer.smart_select(&doc, false, None));
    assert_eq!(peer.range(), 1..1);
    ed.swap_view(&mut peer);
    assert!(ed.smart_select(&doc, true, None));
    ed.insert(&mut doc, "x");
    ed.undo(&mut doc);
    assert!(!ed.smart_valid(&doc));
    assert!(!ed.smart_select(&doc, false, None));
    assert!(ed.smart_select(&doc, true, None));
    ed.set_head(9, false);
    assert!(!ed.smart_valid(&doc));
    assert!(!ed.smart_select(&doc, false, None));
}
