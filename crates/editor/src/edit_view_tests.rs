use super::*;
use crate::model::Tabs;

fn fixture(text: &str) -> (Document, Editor, Editor) {
    let doc = Tabs::default().preview("file.rs".into(), text.into());
    (doc, Editor::default(), Editor::default())
}

#[test]
fn reserved_buffers_can_be_adopted_out_of_order_without_selecting_them() {
    let mut tabs = Tabs::default();
    let mut a = tabs.preview("file.rs".into(), "\u{feff}x\r\ny".into());
    let duplicate = tabs.preview("file.rs".into(), "stale".into());
    assert!(tabs.current().is_none() && tabs.docs.is_empty());
    let selected = tabs.new_file();
    assert!(a.id < duplicate.id && duplicate.id < selected);
    let mut ed = Editor::default();
    ed.insert(&mut a, "猫");
    let id = a.id;
    assert_eq!(tabs.adopt_preview(a).unwrap(), id);
    assert_eq!(tabs.active, Some(selected));
    assert_eq!(tabs.docs[1].disk_text(), "\u{feff}猫x\r\ny");
    ed.undo(&mut tabs.docs[1]);
    assert!(!tabs.docs[1].dirty());
    let mut conflict = tabs.adopt_preview(duplicate).unwrap_err();
    assert_eq!(conflict.text, "stale");
    conflict.set_path("another.rs".into());
    conflict.id = selected;
    assert!(tabs.adopt_preview(conflict).is_err());
    assert_eq!(tabs.active, Some(selected));
    assert_eq!(tabs.docs.len(), 2);
}

#[test]
fn separate_view_tracks_nested_unsorted_ranges_and_preserves_the_existing_tracker() {
    let (mut doc, mut owner, mut view) = fixture("ab猫cd");
    owner.set_head(5, false);
    owner.set_head(2, true);
    owner.secondary.push(Cursor::new(7, 7));
    let tracker = RangeTracker::new(&mut owner, &doc, vec![2..5]).unwrap();
    let mut marks = [5..7, 2..5, 0..7, 2..5, 1..5, 2..2, 3..4];
    let original = marks.clone();
    let result = owner.edit_in_view(&mut doc, &mut view, &mut marks, |d, e| {
        e.set_head(5, false);
        e.insert(d, "!");
        e.set_head(2, false);
        e.insert(d, "🙂");
        e.cursor(d)
    });
    assert_eq!(result, (1, 5));
    assert_eq!(doc.text, "ab🙂猫!cd");
    assert_eq!(marks, [10..12, 6..9, 0..12, 6..9, 1..9, 6..6, 3..4]);
    assert_eq!(owner.primary(), Cursor::new(9, 6));
    assert_eq!(owner.secondary(), &[Cursor::new(12, 12)]);
    assert_eq!(view.head, 6);
    assert_eq!(&*tracker.get(&owner, &doc).unwrap(), &[2..10]);
    assert_eq!(owner.undo.len(), 2);
    assert!(view.undo.is_empty());
    owner.edit_in_view(&mut doc, &mut view, &mut marks, |d, e| {
        e.undo(d);
        e.undo(d);
    });
    assert_eq!(marks, original);
    assert_eq!(&*tracker.get(&owner, &doc).unwrap(), &[2..5]);
    assert_eq!(owner.primary(), Cursor::new(5, 2));
    assert_eq!(owner.secondary(), &[Cursor::new(7, 7)]);
    assert!(!doc.dirty());
}

#[test]
fn deleted_references_and_reversed_selections_recover_only_in_the_same_view() {
    let (mut doc, mut owner, mut view) = fixture("abc word end");
    owner.set_head(8, false);
    owner.set_head(4, true);
    let mut marks = [4..8, 5..7, 2..6];
    let original = marks.clone();
    owner.edit_in_view(&mut doc, &mut view, &mut marks, |d, e| {
        e.set_head(4, false);
        e.set_head(8, true);
        e.delete(d);
    });
    assert_eq!(marks, [4..4, 4..4, 2..4]);
    assert_eq!(owner.primary(), Cursor::new(4, 4));
    owner.edit_in_view(&mut doc, &mut view, &mut marks, |d, e| e.undo(d));
    assert_eq!(marks, original);
    assert_eq!(owner.primary(), Cursor::new(8, 4));
    owner.edit_in_view(&mut doc, &mut view, &mut marks, |d, e| e.redo(d));
    assert_eq!(marks, [4..4, 4..4, 2..4]);
    let mut fresh = Editor::default();
    owner.edit_in_view(&mut doc, &mut fresh, &mut marks, |d, e| e.undo(d));
    assert_eq!(marks, [8..8, 8..8, 2..4]);
}

#[test]
fn disjoint_edits_leave_intervening_references_intact_across_undo_and_redo() {
    let (mut doc, mut owner, mut view) = fixture("a 猫 a");
    let mut refs = [6..7, 2..5, 0..1, 0..7];
    let original = refs.clone();
    let tracker = RangeTracker::new(&mut owner, &doc, vec![2..5]).unwrap();
    owner.edit_in_view(&mut doc, &mut view, &mut refs, |d, e| {
        e.toggle_cursor(d, 6);
        e.insert(d, "zz");
    });
    assert_eq!(doc.text, "zza 猫 zza");
    assert_eq!(refs, [10..11, 4..7, 2..3, 2..11]);
    assert_eq!(&*tracker.get(&owner, &doc).unwrap(), &[4..7]);
    owner.edit_in_view(&mut doc, &mut view, &mut refs, |d, e| e.undo(d));
    assert_eq!(refs, original);
    owner.edit_in_view(&mut doc, &mut view, &mut refs, |d, e| {
        e.redo(d);
        assert_eq!(e.replace_all(d, "zza", "语言"), 2);
    });
    assert_eq!(refs[1], 7..10);
    assert_eq!(&doc.text[refs[1].clone()], "猫");
    assert_eq!(&*tracker.get(&owner, &doc).unwrap(), &[7..10]);
    owner.edit_in_view(&mut doc, &mut view, &mut refs, |d, e| {
        e.undo(d);
        e.undo(d);
    });
    assert_eq!(refs, original);
}

#[test]
fn folds_scroll_and_breakpoint_notifications_stay_with_the_document() {
    let (mut doc, mut owner, mut view) = fixture("top\nfn f() {\n    hello();\n}\ntail");
    doc.track_columns(true);
    assert!(owner.fold_at(&doc, 1, "fold"));
    owner.top = 2;
    owner.left = 7;
    let old = owner.screen_row(&doc, owner.top).unwrap();
    let mut refs = [old.start..old.end];
    owner.edit_in_view(&mut doc, &mut view, &mut refs, |d, e| e.insert(d, "line\n"));
    assert_eq!(owner.top, 3);
    assert_eq!(owner.left, 7);
    assert_eq!(
        owner.screen_row(&doc, owner.top).unwrap().start,
        refs[0].start
    );
    assert!(owner.folds().hidden(3));
    assert!(!view.folds().hidden(3));
    assert_eq!(doc.take_line_edits(), [(1, 0, 1)]);
    assert_eq!(doc.take_anchor_edits()[0].map((2, 4)), (3, 4));
    owner.edit_in_view(&mut doc, &mut view, &mut refs, |d, e| e.undo(d));
    assert_eq!(owner.top, 2);
    assert!(owner.folds().hidden(2));
    assert_eq!(doc.take_line_edits(), [(1, 1, 0)]);
    assert_eq!(doc.take_anchor_edits()[0].map((3, 4)), (2, 4));
}

#[test]
fn line_batches_use_normalized_bytes_and_do_not_consume_the_original_mixed_endings() {
    let (mut doc, mut owner, mut view) = fixture("\u{feff}a\r\n猫\rb\n");
    let mut refs = [2..5, 0..1];
    owner.edit_in_view(&mut doc, &mut view, &mut refs, |d, e| {
        let revision = d.revision;
        e.replace_disk_lines(
            d,
            revision,
            vec![(3..6, "xx\r\n".into()), (10..12, "z".into())],
        )
        .unwrap();
    });
    assert_eq!(doc.text, "xx\n猫\nz");
    assert_eq!(refs[0], 3..6);
    owner.edit_in_view(&mut doc, &mut view, &mut refs, |d, e| e.undo(d));
    assert_eq!(refs, [2..5, 0..1]);
    assert_eq!(doc.disk_text(), "\u{feff}a\r\n猫\rb\n");
}
