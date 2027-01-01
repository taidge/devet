use super::*;
use crate::model::Tabs;
use devet_editor::kernel::{ViewZone, WrapRules};

fn zone(id: u64, line: usize, rows: usize) -> ViewZone {
    ViewZone {
        id,
        line,
        before: false,
        rows,
    }
}

#[test]
fn reservations_are_blank_keyed_slots_and_never_interactive_source() {
    let app = glory::App::memory();
    let v = Viewport::new(app.scope());
    app.mount(v.widget_with(|_| {})).unwrap();
    let mut tabs = Tabs::default();
    tabs.open("main.rs".into(), "fn f() {\n    run();\n}\nend".into());
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    ed.set_lens_lines(doc, Some(Arc::new(vec![0])));
    ed.set_view_zones(
        doc,
        &[
            ViewZone {
                before: true,
                ..zone(1, 0, 1)
            },
            zone(2, 0, 3),
        ],
    );
    v.debug_marks(&[1], &[1], &[], &[], Some(1), None, true);
    v.render_scoped(doc, &mut ed, 640., 300., true, true, true, &[0..3], &[0..4]);
    app.flush().unwrap();
    let lines = v.lines.get_untracked();
    assert_eq!(lines.len(), 9);
    assert!(v.in_zone(TOP));
    assert!(!v.in_zone(TOP - 1.) && !v.in_zone(f64::NAN));
    assert!(v.is_lens(TOP + LINE));
    assert!(lines[2].debug.current && lines[2].debug.point);
    assert_eq!(v.line_anchor(1), Some(TOP + 2. * LINE));
    assert_eq!(v.line_anchor(2), Some(TOP + 6. * LINE));
    assert_eq!(v.caret(), Some((x(0), TOP + 2. * LINE)));
    assert_eq!(
        v.zone_area(2),
        Some(ZoneArea {
            y: TOP + 3. * LINE,
            height: 3. * LINE,
            offset: 0.,
            full_height: 3. * LINE,
        })
    );
    for i in [0, 3, 4, 5] {
        let y = TOP + LINE * i as f64 + 0.5;
        assert!(v.in_zone(y));
        assert!(!v.is_lens(y));
        assert_eq!(v.gutter_line(11., y), None);
        assert_eq!(break_hit(doc, &mut ed, 9., y), None);
        assert!(!fold_hit(doc, &mut ed, 62., y));
        assert_eq!(glyph_at(doc, &ed, x(1), y), None);
        assert_eq!(drop_point(doc, &ed, x(1), y), None);
        assert_eq!(
            selection_byte(doc, &ed, x(3), y),
            if i == 0 { 0 } else { 8 }
        );
        assert_eq!(
            lines[i],
            Line {
                zone: lines[i].zone,
                ..Line::default()
            }
        );
    }
    assert!(!v.in_zone(TOP + 6. * LINE));
    v.drop_marker(Some((3, 2, true)));
    assert_eq!(v.drop_target.get_untracked(), None);
    let mut keys = std::collections::HashSet::new();
    assert!(lines.iter().all(|line| keys.insert(line)));
    let mut other = Editor::default();
    let peer = Viewport::new(app.scope());
    peer.render(doc, &mut other, 470., 300., false, true, true);
    assert!(peer.zone_area(2).is_none());
    assert_eq!(peer.line_anchor(2), Some(TOP + LINE));
    assert!(v.in_zone(TOP));
    ed.set_view_zones(doc, &[]);
    v.render(doc, &mut ed, 640., 300., false, true, true);
    app.flush().unwrap();
    assert!(!v.in_zone(TOP) && v.zone_area(2).is_none());
    assert!(v.is_lens(TOP));
}

#[test]
fn wrapped_anchor_reveals_the_last_segment_and_clips_the_zone_at_both_edges() {
    let app = glory::App::memory();
    let view = Viewport::new(app.scope());
    let mut tabs = Tabs::default();
    tabs.open(
        "wrapped.txt".into(),
        "one\ntwo\nthree\nabcdefghij界klmnop\ntail".into(),
    );
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    ed.configure_wrap(
        doc,
        Some(10),
        WrapRules {
            fixed: true,
            ..Default::default()
        },
    );
    ed.set_view_zones(doc, &[zone(9, 3, 3)]);
    ed.set_head(doc.text.find("abc").unwrap(), false);
    let height = TOP + LINE * 5.;
    view.scopes(false, None);
    view.render(doc, &mut ed, 600., height, true, true, false);
    assert_eq!(ed.top, 3);
    assert_eq!(view.caret(), Some((x(0), TOP)));
    assert_eq!(
        view.zone_area(9),
        Some(ZoneArea {
            y: TOP + 2. * LINE,
            height: 3. * LINE,
            offset: 0.,
            full_height: 3. * LINE,
        })
    );
    assert_eq!(
        hit(doc, &ed, x(1), TOP + 2. * LINE),
        doc.text.find("\ntail").unwrap()
    );
    ed.top = 4;
    view.render(doc, &mut ed, 600., TOP + LINE * 2. + 9., false, true, false);
    assert_eq!(view.zone_area(9).unwrap().height, LINE);
    assert!(!view.in_zone(TOP + LINE * 2.));
    ed.top = 6;
    view.render(doc, &mut ed, 600., TOP + LINE * 2., false, true, false);
    assert_eq!(
        view.zone_area(9),
        Some(ZoneArea {
            y: TOP,
            height: 2. * LINE,
            offset: LINE,
            full_height: 3. * LINE,
        })
    );
    assert_eq!(view.caret(), None);
    view.clear();
    assert!(view.zone_area(9).is_none());
}

#[test]
fn sticky_yields_to_reveal_but_occludes_the_top_of_a_scrolled_zone() {
    let app = glory::App::memory();
    let view = Viewport::new(app.scope());
    let mut tabs = Tabs::default();
    tabs.open(
        "main.rs".into(),
        format!("fn f() {{\n{}}}", "    run();\n".repeat(20)),
    );
    let doc = tabs.current().unwrap();
    let mut ed = Editor::default();
    ed.set_view_zones(doc, &[zone(7, 6, 3)]);
    ed.set_head(ed.folds().start(6).unwrap(), false);
    let height = TOP + 4. * LINE;
    view.render(doc, &mut ed, 510., height, true, true, false);
    assert_eq!(ed.top, 6);
    assert_eq!(view.pinned(TOP), None);
    assert_eq!(view.caret(), Some((x(0), TOP)));
    assert_eq!(view.zone_area(7).unwrap().height, 3. * LINE);
    ed.top = 7;
    view.render(doc, &mut ed, 510., height, false, true, false);
    assert_eq!(view.pinned(TOP), Some(0));
    assert!(!view.in_zone(TOP));
    assert_eq!(
        view.zone_area(7),
        Some(ZoneArea {
            y: TOP + LINE,
            height: LINE * 2.,
            offset: LINE,
            full_height: LINE * 3.,
        })
    );
    ed.top = 12;
    view.render(doc, &mut ed, 510., height, false, true, false);
    assert!(view.zone_area(7).is_none());
    view.render(doc, &mut ed, 510., TOP + 2. * LINE, true, true, false);
    assert_eq!(view.caret(), Some((x(0), TOP)));
    assert_eq!(view.zone_area(7).unwrap().height, LINE);
}
