//! A range occupies the lane above its anchor commit. Other incoming lanes
//! pass through the marker and the expanded files without consuming graph rows.
use super::*;
use crate::git::divergence::Direction;

pub(super) fn notice(message: Cage<String>) -> impl Widget {
    view()
        .name("History comparison details")
        .class(message.map(|s| {
            if s.trim().is_empty() {
                "hidden"
            } else {
                "history-notice"
            }
            .to_owned()
        }))
        .fill(
            text()
                .class("history-notice-text")
                .selectable(true)
                .content(message),
        )
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Tracks {
    lane: usize,
    through: [bool; VISIBLE_LANES],
}

fn slot(direction: Direction) -> usize {
    usize::from(direction == Direction::Outgoing)
}

// Evaluated once per projection, shared by both directions and all their files.
pub(super) fn tracks(rows: &[Item], graph: &[GraphRow]) -> [Tracks; 2] {
    let mut tracks = [Tracks::default(); 2];
    let mut anchor = None;
    for row in rows.iter().rev() {
        match &row.action {
            Action::Scm(Git::HistoryEntry(_, index)) => anchor = graph.get(*index),
            Action::Scm(Git::Divergence(_, direction)) => {
                let Some(graph) = anchor else { continue };
                let track = &mut tracks[slot(*direction)];
                track.lane = graph.node.min(VISIBLE_LANES);
                for &lane in &graph.incoming {
                    if lane != track.lane && lane < VISIBLE_LANES {
                        track.through[lane] = true;
                    }
                }
            }
            _ => {}
        }
    }
    tracks
}

impl ScmUi {
    pub(super) fn direction_lane(self, direction: Direction, marker: bool) -> glory::ui::View {
        let (class, arrow) = match direction {
            Direction::Incoming => ("history-direction incoming", "↓"),
            Direction::Outgoing => ("history-direction outgoing", "↑"),
        };
        let track = self.range_tracks.get_untracked()[slot(direction)];
        let left = |lane: usize| 12. * lane as f64;
        let mut last = track.lane;
        let mut group = view().class(class);
        for (lane, through) in track.through.into_iter().enumerate() {
            if through {
                last = last.max(lane);
                group = group.fill(
                    view()
                        .class(format!("history-lane direction-through lane-{lane}"))
                        .style(Style::new().left(Length::Px(7. + left(lane)))),
                );
            }
        }
        let focus = view()
            .class("direction-track")
            .style(Style::new().left(Length::Px(left(track.lane))));
        let focus = if marker {
            focus.name(format!("{} marker", direction.label())).fill((
                view().class("direction-stem above"),
                view()
                    .class("direction-ring")
                    .fill(text().class("direction-arrow").content(arrow)),
                view().class("direction-stem below"),
            ))
        } else {
            focus.fill(
                view()
                    .name(format!("{} continuation", direction.label()))
                    .class("direction-stem through"),
            )
        };
        group
            .style(Style::new().width(Length::Px(left(last) + 21.)))
            .fill(focus)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, Query, QueryValue, Rect};

    fn rows(id: u64) -> Vec<Item> {
        let row = |icon: &str, label: &str, detail: &str, action| Item {
            icon: icon.into(),
            label: label.into(),
            detail: detail.into(),
            depth: 0,
            active: icon == "commit",
            action: Action::Scm(action),
        };
        vec![
            row(
                "incoming",
                "Incoming Changes · 2",
                "origin/main · 12345678 → 23456789",
                Git::Divergence(id, Direction::Incoming),
            ),
            row(
                "outgoing",
                "Outgoing Changes · 13",
                "main · 12345678 → 34567890",
                Git::Divergence(id, Direction::Outgoing),
            ),
            row("commit", "Current", "34567890", Git::HistoryEntry(id, 0)),
            row("merge", "Merge", "abc45678", Git::HistoryEntry(id, 1)),
        ]
    }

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

    fn name(item: &Item) -> String {
        format!("{} · {}", item.label, item.detail)
    }

    fn range_file(direction: Direction, open: bool) -> Git {
        Git::RangeInline {
            view: 17,
            direction,
            token: if direction == Direction::Incoming {
                34
            } else {
                63
            },
            file: 13,
            open,
        }
    }

    fn expanded_rows() -> Vec<Item> {
        let mut items = rows(17);
        let child = |icon: &str, label: &str, action| Item {
            icon: icon.into(),
            label: label.into(),
            detail: "src/shared.rs".into(),
            depth: 1,
            active: false,
            action: Action::Scm(action),
        };
        items[0].icon = "incoming-open".into();
        items[1].icon = "outgoing-open".into();
        items.insert(
            2,
            child("M", "shared.rs", range_file(Direction::Outgoing, false)),
        );
        items.insert(
            1,
            child("D", "shared.rs", range_file(Direction::Incoming, true)),
        );
        items
    }

    #[test]
    fn range_tracks_preserve_live_branches_across_inserted_file_rows() {
        let mut items = expanded_rows();
        // Incoming sits above commit 0, outgoing above commit 1.
        let first_commit = items.remove(4);
        items.insert(2, first_commit);
        let graph = [
            GraphRow {
                node: 2,
                incoming: vec![0, 2, 5, 8],
                outgoing: vec![0, 5],
                parents: vec![0],
            },
            GraphRow {
                node: 0,
                incoming: vec![0, 5],
                outgoing: vec![5],
                parents: vec![],
            },
        ];
        let [incoming, outgoing] = tracks(&items, &graph);
        assert_eq!(incoming.lane, 2);
        assert_eq!(incoming.through, [true, false, false, false, false, true]);
        assert_eq!(outgoing.lane, 0);
        assert_eq!(outgoing.through, [false, false, false, false, false, true]);
    }

    #[test]
    fn range_buttons_keep_their_direction_and_snapshot_on_both_sides() {
        use Direction::*;
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        set(ui.history_rows, rows(17));
        app.mount(ui.history_items(move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let press = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        press("Expand Incoming Changes");
        press("Expand Outgoing Changes");
        let mut items = expanded_rows();
        let incoming = name(&items[0]);
        items.insert(
            2,
            Item {
                label: "More".into(),
                icon: "more".into(),
                action: Action::Scm(Git::RangeInlineMore(17, Incoming, 34)),
                ..items[1].clone()
            },
        );
        set(ui.history_rows, items);
        app.flush().unwrap();
        press(&incoming);
        press("Open read-only version before deletion · Incoming Changes · src/shared.rs");
        press("Diff · Incoming Changes · src/shared.rs");
        press("Load more files for Incoming Changes");
        press("Diff · Outgoing Changes · src/shared.rs");
        press("Open read-only history version · Outgoing Changes · src/shared.rs");
        press("Collapse Outgoing Changes");
        ui.history_rows.revise(|rows| {
            rows[1].action = Action::Scm(Git::RangeInlineNote(17, Incoming, 38));
            rows[1].icon = "loading".into();
            rows[1].label = "Loading".into();
        });
        app.flush().unwrap();
        let note = named(&app, "Loading · Incoming Changes");
        assert!(matches!(
            app.tree().node(note).unwrap().descriptor.view().props,
            glory::render::Props::View
        ));
        assert!(
            calls.get_untracked()
                == [
                    Git::RangeExpand(17, Incoming, true),
                    Git::RangeExpand(17, Outgoing, true),
                    Git::Divergence(17, Incoming),
                    range_file(Incoming, true),
                    range_file(Incoming, false),
                    Git::RangeInlineMore(17, Incoming, 34),
                    range_file(Outgoing, false),
                    range_file(Outgoing, true),
                    Git::RangeExpand(17, Outgoing, false),
                ]
                .map(Action::Scm)
        );
    }

    #[test]
    fn comparison_actions_and_commit_indexes_survive_refresh() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        let items = rows(8);
        set(ui.history_rows, items.clone());
        app.mount(ui.history_items(move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let activate_row = |item: &Item| {
            app.dispatch(named(&app, &name(item)), Event::Activate)
                .unwrap()
        };
        for item in &items {
            activate_row(item);
        }
        set(ui.history_rows, rows(9));
        app.flush().unwrap();
        activate_row(&items[0]);
        activate_row(&items[2]);
        assert!(
            calls.get_untracked()
                == [
                    Action::Scm(Git::Divergence(8, Direction::Incoming)),
                    Action::Scm(Git::Divergence(8, Direction::Outgoing)),
                    Action::Scm(Git::HistoryEntry(8, 0)),
                    Action::Scm(Git::HistoryEntry(8, 1)),
                    Action::Scm(Git::Divergence(9, Direction::Incoming)),
                    Action::Scm(Git::HistoryEntry(9, 0)),
                ]
        );
    }

    #[test]
    fn narrow_history_aligns_comparisons_and_preserves_the_commit_lanes() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            include_str!("../ui/scm.css"),
            include_str!("../ui/divergence.css"),
            include_str!("../ui/overview.css"),
            include_str!("../ui/history.css")
        ));
        let app = win.app();
        let ui = ScmUi::new(app.scope());
        let items = rows(17);
        set(
            ui.history_graph,
            vec![
                GraphRow {
                    node: 0,
                    incoming: vec![],
                    outgoing: vec![0],
                    parents: vec![0],
                },
                GraphRow {
                    node: 2,
                    incoming: vec![0, 2],
                    outgoing: vec![2],
                    parents: vec![0, 2],
                },
            ],
        );
        set(ui.history_rows, items.clone());
        win.mount(
            view().class("workbench scm").fill(
                view().class("body").fill(
                    view().class("sidebar").fill(
                        view().class("scm-pane history-mode").fill(
                            view()
                                .class("scm-working")
                                .fill(view().class("history-view").fill((
                                    view().class("scm-subhead"),
                                    notice(ui.history_notice),
                                    ui.history_items(|_| {}),
                                ))),
                        ),
                    ),
                ),
            ),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |name: &str| -> Rect {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |result| {
                    if let Ok(QueryValue::Bounds(rect)) = result {
                        let _ = tx.send(rect);
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        settle();
        let before = bounds(&name(&items[0]));
        set(ui.history_notice, "Comparing the merge base with origin/a-very-long-upstream-branch-name-that-needs-wrapping".into());
        settle();
        let notice = bounds("History comparison details");
        let incoming = bounds(&name(&items[0]));
        let outgoing = bounds(&name(&items[1]));
        let head = bounds(&name(&items[2]));
        let merge = bounds(&name(&items[3]));
        assert!((40. ..=81.).contains(&notice.height), "{notice:?}");
        assert!((incoming.y - before.y - notice.height).abs() < 1.);
        for (row, marker) in [
            (incoming, "Incoming Changes marker"),
            (outgoing, "Outgoing Changes marker"),
        ] {
            let icon = bounds(marker);
            assert!(
                icon.width >= 20. && icon.x + icon.width <= row.x + 1.,
                "{icon:?} {row:?}"
            );
            assert!(row.width > 190. && row.x + row.width <= 250., "{row:?}");
            assert!((icon.y - row.y).abs() < 1. && (icon.height - 48.).abs() < 1.);
        }
        assert!((outgoing.y - incoming.y - 48.).abs() < 1.);
        assert!((head.y - incoming.y - 96.).abs() < 1.);
        assert!((merge.x - head.x - 24.).abs() < 1., "{head:?} {merge:?}");
        set(ui.history_rows, expanded_rows());
        settle();
        for (direction, alternate, item) in [
            (
                "Incoming Changes",
                "Open read-only version before deletion",
                &items[0],
            ),
            (
                "Outgoing Changes",
                "Open read-only history version",
                &items[1],
            ),
        ] {
            let parent = bounds(&name(item));
            let marker = bounds(&format!("{direction} marker"));
            let disclosure = bounds(&format!("Collapse {direction}"));
            let stem = bounds(&format!("{direction} continuation"));
            let child = bounds(&format!("Diff · {direction} · src/shared.rs"));
            let open = bounds(&format!("{alternate} · {direction} · src/shared.rs"));
            assert!(disclosure.width >= 18. && disclosure.x + disclosure.width <= parent.x + 1.);
            assert!((parent.x - child.x.min(open.x)).abs() < 1.);
            assert!((child.y.min(open.y) - parent.y - 48.).abs() < 1.);
            assert!((stem.y - parent.y - 48.).abs() < 1. && (stem.height - 48.).abs() < 1.);
            assert!((marker.x + 7. - stem.x).abs() < 1.);
            let right = child.x.max(open.x);
            let left_end = if child.x < open.x {
                child.x + child.width
            } else {
                open.x + open.width
            };
            assert!(left_end <= right + 1.);
            assert!(open.x + open.width <= 250. && child.x + child.width <= 250.);
        }
        assert!((bounds(&name(&items[2])).y - head.y - 96.).abs() < 1.);
        set(ui.history_notice, String::new());
        settle();
        assert!((bounds(&name(&items[0])).y - before.y).abs() < 1.);
    }
}
