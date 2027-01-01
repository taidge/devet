use super::*;
use crate::terminal::links::Target;
use crate::terminal_metrics::Spacing;
use glory::apace::shell::WindowApp;
use glory::render::{Query, QueryValue};

fn frame(top: usize, rows: usize, cols: usize) -> Frame {
    Frame {
        top,
        cols,
        lines: vec![vec![]; rows],
        revision: 8,
        ..Default::default()
    }
}

#[test]
fn wrapped_file_uses_frozen_cells_and_clips_to_scrollback() {
    let win = WindowApp::new();
    let pane = TerminalPane::new(win.app().scope());
    let bounds = Rect {
        x: 37.,
        y: 21.,
        width: 28. + CW * 10.,
        height: 12. + 3. * RH,
    };
    let buffer = Buffer::from_ansi(
        3,
        10,
        32,
        b"warning\r\nsrc/price.rs:3:5\r\none\r\ntwo",
        17,
        8,
    );
    let mut frozen = TerminalSelection::new(buffer, bounds, (51., 27.));
    let label = "Ctrl+Click to open · price.rs:3:5";
    let hit = Hit {
        start: (18, 0),
        end: (19, 6),
    };
    for offset in [0, 2] {
        if offset == 2 {
            assert!(frozen.scroll(2, (51., 27.)));
        }
        pane.frame(frozen.frame.clone(), false, Some(&frozen));
        assert_eq!(pane.link_hit(), None);
        let y = 27. + RH * offset as f64;
        let (view, point) = pane.link_cell(bounds, (51. + 1.9 * CW, y)).unwrap();
        assert_eq!(point, (19, 1));
        let link = frozen.link_at(view, point).unwrap();
        assert_eq!(link.hit, hit);
        assert_eq!(
            link.target,
            Target::File {
                path: "src/price.rs".into(),
                line: 3,
                column: 5
            }
        );
        assert!(frozen.link_at(view, (19, 9)).is_none());
        pane.show_link(Some((hit, point, label.into())));
        assert_eq!(pane.link_hint().as_deref(), Some(label));
        let lines = pane.underlines.get_untracked();
        assert_eq!(
            lines.last(),
            Some(&Underline {
                row: offset,
                start: 0,
                end: 6
            })
        );
        assert_eq!(lines.len(), if offset == 0 { 1 } else { 2 });
        let tip = pane.hint.get_untracked().unwrap();
        assert_eq!(tip.row, if offset == 0 { 1 } else { 0 });
        assert_eq!(tip.text, "Ctrl+Click");
    }
}

#[test]
fn only_the_painted_grid_hits_and_view_identity_invalidates_the_link() {
    let app = glory::App::memory();
    let pane = TerminalPane::new(app.scope());
    let bounds = Rect {
        x: 7.,
        y: 8.,
        width: 28. + 14. * CW + 0.5,
        height: 12. + RH * 3. + 4.,
    };
    let original = frame(56, 3, 14);
    let hit = Hit {
        start: (56, 0),
        end: (56, 5),
    };
    pane.frame(original.clone(), true, None);
    assert_eq!(pane.link_cell(bounds, (21., 14.)).unwrap().1, (56, 0));
    for p in [
        (20.9, 14.),
        (21., 13.9),
        (21. + 14. * CW, 14.),
        (21., 14. + 3. * RH),
        (f64::NAN, 14.),
    ] {
        assert!(pane.link_cell(bounds, p).is_none(), "{p:?}");
    }
    for changed in [
        Frame {
            base: 1,
            ..original.clone()
        },
        Frame {
            revision: 9,
            ..original.clone()
        },
        Frame {
            alternate: true,
            ..original.clone()
        },
        frame(55, 3, 14),
        frame(56, 2, 14),
        frame(56, 3, 16),
    ] {
        pane.frame(original.clone(), true, None);
        pane.show_link(Some((hit, hit.start, "Ctrl+Click".into())));
        pane.decorated_frame(original.clone(), false, None, &[hit], Some(0), Some(56));
        assert_eq!(pane.link_hit(), Some(hit));
        assert_eq!(pane.rows.get_untracked()[0].hits, [(0, 5, true)]);
        pane.frame(changed, false, None);
        assert!(pane.link_hit().is_none() && pane.hint.get_untracked().is_none());
        assert!(pane.underlines.get_untracked().is_empty());
    }
}

#[test]
fn pane_filling_link_keeps_its_cells_visible() {
    let app = glory::App::memory();
    let pane = TerminalPane::new(app.scope());
    pane.frame(frame(5, 3, 42), false, None);
    let label = "Ctrl+Click to open · 日记📖.rs";
    let hit = Hit {
        start: (4, 20),
        end: (7, 10),
    };
    pane.show_link(Some((hit, (6, 1), label.into())));
    let hint = pane.hint.get_untracked().unwrap();
    assert_eq!((hint.row, hint.col), (2, 10));
    assert!(hint.cells + hint.col <= 42);
    let full = Hit {
        start: hit.start,
        end: (8, 1),
    };
    pane.show_link(Some((full, (6, 1), label.into())));
    assert!(pane.hint.get_untracked().is_none());
    assert_eq!(pane.underlines.get_untracked().len(), 3);
    assert_eq!(pane.link_hit(), Some(full));
}

#[test]
fn link_labels_use_unspaced_advances_but_reserve_complete_grid_cells() {
    let lines = [Underline {
        row: 0,
        start: 0,
        end: 4,
    }];
    let grid = LinkGrid {
        rows: 3,
        cols: 64,
        first: 4,
        end: 56,
    };
    let label = "Ctrl+Click to open · e\u{301}界.rs";
    for spacing in [-3., 0., 3., 12.] {
        let m = Metrics::with_spacing(
            14.,
            Spacing {
                line_height: 1.5,
                letter_spacing: spacing,
            },
        );
        let hint = LinkHint::place(&lines, grid, label, m).unwrap();
        assert_eq!(hint.text, label);
        let natural = (label.width() + 2) as f64 * Metrics::new(14.).cw;
        let actual = hint.cells as f64 * m.cw;
        assert!(actual >= natural && actual < natural + m.cw);
        assert_eq!(hint.anchor(0), grid.first);
        assert_eq!(hint.anchor(63) + hint.cells, grid.end);
    }
    let narrow = Metrics::with_spacing(
        14.,
        Spacing {
            line_height: 1.,
            letter_spacing: -4.,
        },
    );
    let margin = LinkGrid {
        end: grid.first + 10,
        ..grid
    };
    assert!(LinkHint::place(&lines, margin, label, narrow).is_none());
    let h = LinkHint::place(&lines, grid, label, narrow).unwrap();
    assert!(h.text.starts_with("Ctrl+Click") && h.text.ends_with('…'));
    assert!(h.cells + h.col <= grid.end);
}

fn bounds(app: &glory::App, id: NodeId) -> Rect {
    let (tx, rx) = std::sync::mpsc::channel();
    app.scope()
        .request(Query::Bounds(id), move |result| {
            if let Ok(QueryValue::Bounds(r)) = result {
                let _ = tx.send(r);
            }
        })
        .unwrap();
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    rx.try_recv().unwrap()
}

fn tip(app: &glory::App, name: &str) -> Rect {
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let id = {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        loop {
            let id = stack.pop().expect("missing terminal hint");
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                break id;
            }
            stack.extend_from_slice(&node.children);
        }
    };
    bounds(app, id)
}

fn class_bounds(app: &glory::App, class: &str) -> Rect {
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let id = {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        loop {
            let id = stack.pop().unwrap_or_else(|| panic!("missing {class}"));
            let node = tree.node(id).unwrap();
            if node.descriptor.view().classes.iter().any(|c| c == class) {
                break id;
            }
            stack.extend_from_slice(&node.children);
        }
    };
    bounds(app, id)
}

#[test]
fn zoom_repaints_the_same_frame_and_keeps_the_grid_overlays_aligned() {
    let win = WindowApp::new();
    win.renderer().set_viewport(680, 240, 1.).unwrap();
    win.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/terminal.css")
    ));
    let app = win.app();
    let pane = TerminalPane::new(app.scope());
    let other = TerminalPane::new(app.scope());
    win.mount(
        view()
            .class("terminal term-pane")
            .style(at(0., 0.).width(Length::Px(680.)).height(Length::Px(240.)))
            .fill(pane.grid_widget("Terminal input", || {})),
    )
    .unwrap();
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let rect = bounds(app, pane.grid.get_untracked().unwrap());
    let mut painted = frame(71, 4, 32);
    painted.lines[1].push(Span {
        col: 3,
        text: "test".into(),
        color: "#abcdef".into(),
        background: "#004466".into(),
        ink: None,
        bold: false,
    });
    painted.cursor = Some((1, 3));
    let hit = Hit {
        start: (72, 3),
        end: (72, 7),
    };
    let buffer = Buffer::from_ansi(4, 32, 10, b"\r\n   test", 71, 8);
    let mut selection =
        TerminalSelection::new(buffer, rect, (rect.x + 14. + 3. * CW, rect.y + 6. + RH));
    selection.extend((rect.x + 14. + 7. * CW, rect.y + 6. + RH));
    assert_eq!(selection.text(), "test");
    pane.decorated_frame(painted, true, Some(&selection), &[hit], Some(0), Some(72));

    // Neither a new frame nor a PTY revision is required to invalidate rows.
    for m in [
        Metrics::new(14.),
        Metrics::new(28.),
        Metrics::new(8.),
        Metrics::with_spacing(
            14.,
            Spacing {
                line_height: 1.5,
                letter_spacing: 3.,
            },
        ),
        Metrics::with_spacing(
            14.,
            Spacing {
                line_height: 1.25,
                letter_spacing: -3.,
            },
        ),
    ] {
        pane.set_metrics(m);
        assert_eq!(other.metrics(), Metrics::default());
        assert_eq!(pane.metrics(), m);
        assert_eq!(pane.link_hit(), None);
        let x = rect.x + 14. + 3. * m.cw;
        let y = rect.y + 6. + m.rh;
        assert_eq!(pane.menu_point(rect), (x, y + m.rh));
        assert_eq!(
            pane.link_cell(rect, (x + 0.5 * m.cw, y + 0.5 * m.rh))
                .unwrap()
                .1,
            hit.start
        );
        pane.show_link(Some((hit, hit.start, "Ctrl+Click".into())));
        for class in ["term-run", "term-hit", "term-selection"] {
            // Custom tracking splits a run into individually positioned glyphs.
            if class == "term-run" && m.cw != Metrics::new(m.font).cw {
                continue;
            }
            let r = class_bounds(app, class);
            assert!(
                (r.x - x).abs() <= 1. && (r.y - y).abs() <= 1.,
                "{class} {r:?}"
            );
            assert!(
                (r.width - 4. * m.cw).abs() <= 1. && (r.height - m.rh).abs() <= 1.,
                "{class} {r:?}"
            );
        }
        let line = class_bounds(app, "term-link-underline");
        assert!((line.x - x).abs() <= 1. && (line.y + line.height - (y + m.rh - 1.)).abs() <= 1.);
        assert!((line.width - 4. * m.cw).abs() <= 1.);
        let tip = tip(app, "Ctrl+Click");
        assert!((tip.height - m.rh).abs() <= 1. && tip.y + tip.height <= y + 1.);
        let natural = 12. * Metrics::new(m.font).cw;
        assert!(tip.width >= natural - 1. && tip.width <= natural + m.cw + 1.);
        let caret = class_bounds(app, "term-caret");
        assert!(
            (caret.x - x).abs() <= 1. && caret.y >= y && caret.y + caret.height <= y + m.rh + 1.
        );
        let flash = class_bounds(app, "term-flash");
        assert!((flash.height - m.rh).abs() <= 1.);
        let ime = bounds(app, pane.ime.get_untracked().unwrap());
        assert!(
            (ime.x - x).abs() <= 1. && (ime.y - y).abs() <= 1. && (ime.height - m.rh).abs() <= 1.
        );
    }
}

#[test]
fn split_grids_mount_independent_hints_within_their_own_edges() {
    let win = WindowApp::new();
    win.renderer().set_viewport(820, 200, 1.).unwrap();
    win.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/terminal.css")
    ));
    let app = win.app();
    let a = TerminalPane::new(app.scope());
    let b = TerminalPane::new(app.scope());
    win.mount(
        view().class("terminal").fill(
            view()
                .class("term-body")
                .style(at(0., 0.).width(Length::Px(820.)).height(Length::Px(200.)))
                .fill((
                    view()
                        .class("term-pane paired")
                        .fill(a.grid_widget("Left", || {})),
                    view()
                        .class("term-pane paired")
                        .fill(b.grid_widget("Right", || {})),
                )),
        ),
    )
    .unwrap();
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let left = bounds(app, a.grid.get_untracked().unwrap());
    let right = bounds(app, b.grid.get_untracked().unwrap());
    assert!(
        left.width > 380. && right.x >= left.x + left.width - 1.,
        "{left:?} {right:?}"
    );
    let left_label = "Ctrl+Click to open · a.rs:2:3";
    let right_label = "Ctrl+Click to open · https://example.org/very/long/path/to/content";
    for (pane, rect, label, start) in [(a, left, left_label, 0), (b, right, right_label, 99)] {
        let (rows, cols) = Metrics::default().grid(rect);
        let (rows, cols) = (usize::from(rows), usize::from(cols));
        pane.frame(frame(start, rows, cols), false, None);
        let row = if start == 0 { 0 } else { rows - 1 };
        let hit = Hit {
            start: (start + row, 0),
            end: (start + row, cols),
        };
        pane.show_link(Some((hit, (start + row, cols - 1), label.into())));
        let r = tip(app, label);
        assert!(
            r.x >= rect.x && r.x + r.width <= rect.x + rect.width + 1. && r.width > 60.,
            "{rect:?} {r:?}"
        );
        assert!(
            r.y >= rect.y && r.y + r.height <= rect.y + rect.height + 1. && r.height >= 18.,
            "{rect:?} {r:?}"
        );
        let link_y = rect.y + 6. + RH * row as f64;
        assert!(
            r.y + r.height <= link_y + 1. || r.y >= link_y + RH - 1.,
            "{rect:?} {r:?}"
        );
    }
    let before = tip(app, left_label);
    a.link_cell(left, (left.x + 15., left.y + 7.)).unwrap();
    assert!(tip(app, left_label).x + CW < before.x);
    b.show_link(None);
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    assert!(a.link_hit().is_some() && b.link_hit().is_none());
}
