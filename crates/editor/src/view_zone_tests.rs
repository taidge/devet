use super::*;
use crate::{
    kernel::{Inlay, Motion::*, Rectangle},
    model::Tabs,
};
use std::sync::Arc;

fn zone(id: u64, line: usize, before: bool, rows: usize) -> ViewZone {
    ViewZone {
        id,
        line,
        before,
        rows,
    }
}

fn fixture(text: &str) -> (Editor, Document) {
    let mut tabs = Tabs::default();
    tabs.open("sample.rs".into(), text.into());
    (Editor::default(), tabs.docs.pop().unwrap())
}

fn check_projection(ed: &Editor, doc: &Document) {
    let mut previous = 0;
    for screen in 0..ed.row_count(doc) {
        let row = ed.screen_row(doc, screen).unwrap();
        let owner = ed.row_at(doc, row.start);
        assert!(owner >= previous);
        previous = owner;
        assert_eq!(ed.screen_row(doc, owner), Some(row));
        if let Some(hit) = ed.zone_at(doc, screen) {
            assert_eq!(ed.lens_line(doc, screen), None);
            let range = ed.zone_rows(doc, hit.id).unwrap();
            assert_eq!(range.len(), hit.rows);
            assert_eq!(range.start + hit.offset, screen);
        } else if let Some(line) = ed.lens_line(doc, screen) {
            assert_eq!(line, row.line);
            assert_eq!(owner, screen + 1);
        } else {
            assert_eq!(owner, screen);
        }
    }
    for outside in [ed.row_count(doc), usize::MAX] {
        assert_eq!(ed.screen_row(doc, outside), None);
        assert_eq!(ed.zone_at(doc, outside), None);
        assert_eq!(ed.lens_line(doc, outside), None);
    }
}

#[test]
fn before_lens_after_last_segment_and_adjacent_intervals() {
    let (mut ed, doc) = fixture("abcdefgh\nxy\n");
    ed.set_wrap(&doc, Some(4));
    ed.set_lens_lines(&doc, Some(Arc::new(vec![0, 1])));
    let zones = [
        zone(7, 1, true, 2),
        zone(4, 0, true, 2),
        zone(3, 0, true, 1),
        zone(2, 0, false, 3),
        zone(1, 2, false, 2),
    ];
    ed.set_view_zones(&doc, &zones);
    assert_eq!(ed.top, 0);
    assert_eq!(ed.zone_rows(&doc, 4), Some(0..2));
    assert_eq!(ed.zone_rows(&doc, 3), Some(2..3));
    assert_eq!(ed.lens_line(&doc, 3), Some(0));
    assert_eq!(ed.row_at(&doc, 0), 4);
    assert_eq!(ed.row_at(&doc, 4), 5);
    assert_eq!(ed.zone_rows(&doc, 2), Some(6..9));
    assert_eq!(ed.screen_row(&doc, 7).unwrap().start, 4);
    assert_eq!(ed.zone_rows(&doc, 7), Some(9..11));
    assert_eq!(ed.lens_line(&doc, 11), Some(1));
    assert_eq!(ed.row_at(&doc, doc.text.len()), 13);
    assert_eq!(ed.zone_rows(&doc, 1), Some(14..16));
    assert_eq!(ed.row_count(&doc), 16);
    check_projection(&ed, &doc);
    let key = ed.layout_key();
    ed.set_view_zones(&doc, &zones);
    assert_eq!(ed.layout_key(), key);
    ed.set_lens_lines(&doc, None);
    assert_eq!(ed.zone_rows(&doc, 7), Some(8..10));
    check_projection(&ed, &doc);
    assert!(!doc.dirty());
}

#[test]
fn identical_height_different_location_invalidates_layout_and_preserves_top() {
    let (mut ed, doc) = fixture("a\nb\nc\nd");
    ed.resync(&doc);
    ed.top = 2;
    ed.set_view_zones(&doc, &[zone(0, 0, false, 3)]);
    let key = ed.layout_key();
    assert_eq!(ed.top, 5);
    ed.set_view_zones(&doc, &[zone(0, 3, false, 3)]);
    assert_ne!(ed.layout_key(), key);
    assert_eq!(ed.top, 2);
    ed.set_view_zones(
        &doc,
        &[
            zone(2, 4, false, 1),
            zone(2, 1, false, 0),
            zone(2, 1, true, 3),
            zone(2, 0, true, 1),
            zone(9, 1, false, usize::MAX),
        ],
    );
    assert_eq!(ed.zone_rows(&doc, 2), Some(1..4));
    assert_eq!(ed.zone_rows(&doc, 9), None);
    assert_eq!(ed.top, 5);
    ed.top = 3;
    ed.set_view_zones(&doc, &[zone(2, 1, true, 2)]);
    assert_eq!(ed.top, 2);
    ed.set_view_zones(&doc, &[]);
    assert_eq!(ed.top, 1);
    assert!(!ed.has_view_zones());
    assert_eq!(ed.row_count(&doc), 4);
}

#[test]
fn scrolling_inside_a_zone_tracks_inlays_lenses_and_rewrapping() {
    let (mut ed, doc) = fixture("abcdef\nxyz");
    ed.set_wrap(&doc, Some(6));
    ed.set_view_zones(&doc, &[zone(1, 0, false, 5)]);
    ed.top = 3;
    ed.set_inlays(
        &doc,
        Some(Arc::new(vec![Inlay {
            byte: 2,
            label: "xx".into(),
            kind: 1,
            tooltip: String::new(),
            pieces: vec![],
        }])),
    );
    assert_eq!(ed.top, 4);
    ed.set_lens_lines(&doc, Some(Arc::new(vec![0, 1])));
    assert_eq!(ed.top, 5);
    assert_eq!(ed.zone_at(&doc, ed.top).unwrap().offset, 2);
    ed.set_wrap(&doc, Some(12));
    assert_eq!(ed.top, 4);
    check_projection(&ed, &doc);
    ed.top = 7;
    assert_eq!(ed.lens_line(&doc, ed.top), Some(1));
    ed.set_view_zones(&doc, &[zone(1, 0, false, 2)]);
    assert_eq!(ed.top, 4);
    assert_eq!(ed.lens_line(&doc, ed.top), Some(1));
}

#[test]
fn collapsed_descendants_take_no_room_then_reappear_on_reveal() {
    let (mut ed, doc) = fixture("fn f() {\n  foo();\n}\ntail");
    ed.set_wrap(&doc, Some(5));
    ed.set_view_zones(&doc, &[zone(1, 1, false, 4), zone(2, 0, false, 1)]);
    ed.top = ed.row_count(&doc) - 1;
    assert!(ed.fold_at(&doc, 0, "fold"));
    assert!(ed.has_view_zones());
    assert_eq!(ed.zone_rows(&doc, 1), None);
    assert!(ed.zone_rows(&doc, 2).is_some());
    assert_eq!(ed.top, ed.row_count(&doc) - 1);
    check_projection(&ed, &doc);
    ed.jump(&doc, 2, 1, false);
    assert_eq!(ed.zone_rows(&doc, 1).unwrap().len(), 4);
    assert_eq!(ed.top, ed.row_count(&doc) - 1);
    check_projection(&ed, &doc);
}

#[test]
fn arrows_pages_and_rectangles_skip_entire_intervals_in_both_directions() {
    let (mut ed, doc) = fixture("aaa\nbbb\nccc");
    ed.set_view_zones(
        &doc,
        &[
            zone(1, 0, true, 20),
            zone(2, 0, false, 1_000_000),
            zone(3, 1, true, 7),
            zone(4, 2, false, 20),
        ],
    );
    for (motion, rows, byte) in [
        (Up, 1, 0),
        (Down, 1, 4),
        (Up, 1, 0),
        (PageDown, 8, 4),
        (PageUp, 3, 0),
        (PageDown, usize::MAX, 8),
        (Down, 1, 8),
        (PageUp, usize::MAX, 0),
    ] {
        ed.move_cursor(&doc, motion, false, rows);
        assert_eq!(ed.head, byte);
    }
    ed.set_lens_lines(&doc, Some(Arc::new(vec![0, 1, 2])));
    ed.move_cursor(&doc, Down, false, 1);
    assert_eq!(ed.head, 4);
    ed.move_cursor(&doc, Up, false, 1);
    assert_eq!(ed.head, 0);
    let mut rect = Rectangle::default();
    rect.extend(&mut ed, &doc, 1, 2);
    assert_eq!(ed.selection_count(), 3);
    assert_eq!(ed.head, 9);
    rect.extend(&mut ed, &doc, 0, -2);
    assert_eq!(ed.selection_count(), 1);
    ed.column_select(&doc, (usize::MAX, 1), (0, 2));
    assert_eq!(ed.selection_count(), 3);
    assert_eq!(ed.head, 2);
}

#[test]
fn per_pane_ranges_are_invalidated_by_fast_edits_undo_and_line_changes() {
    let (mut ed, mut doc) = fixture("abc\nxyz\nend");
    let mut peer = Editor::default();
    ed.set_view_zones(&doc, &[zone(1, 0, false, 2)]);
    peer.set_wrap(&doc, Some(3));
    peer.set_view_zones(&doc, &[zone(2, 1, true, 3)]);
    ed.top = 4;
    peer.top = 3;
    ed.swap_view(&mut peer);
    assert_eq!(ed.zone_at(&doc, ed.top).unwrap().id, 2);
    assert_eq!(peer.zone_rows(&doc, 1), Some(1..3));
    ed.set_head(1, false);
    ed.insert(&mut doc, "z");
    assert!(!ed.has_view_zones());
    assert_eq!(ed.top, 2);
    assert_eq!(peer.zone_at(&doc, 1), None);
    assert_eq!(peer.zone_rows(&doc, 1), None);
    assert_eq!(peer.row_count(&doc), 3);
    peer.resync(&doc);
    assert_eq!(peer.top, 2);
    assert!(!peer.has_view_zones());
    ed.set_view_zones(&doc, &[zone(3, 0, true, 2)]);
    ed.undo(&mut doc);
    assert!(!ed.has_view_zones());
    assert_eq!(doc.text, "abc\nxyz\nend");
    peer.set_view_zones(&doc, &[zone(4, 0, false, 1)]);
    peer.insert(&mut doc, "\n");
    assert!(!peer.has_view_zones());
    peer.set_view_zones(&doc, &[zone(5, 1, true, 1)]);
    peer.insert(&mut doc, "x");
    assert!(!peer.has_view_zones());
}
