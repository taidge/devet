//! Suggestion lists share the main editor's item controls and colours. All
//! geometry is local to the embedded grid, even when only a slice is visible.
use super::*;
use crate::viewport::LINE;
use glory::render::{Rect, Role};

const MAX_ROWS: usize = 8;
const ROW: f64 = 28.;
const CHROME: f64 = 10.; // 4px padding and a 1px border on each edge.
const GAP: f64 = 2.;

#[derive(Clone, Copy)]
pub(crate) struct EmbeddedPopup {
    pub rows: Cage<Vec<Item>>,
    pub bounds: Cage<Rect>,
}

impl EmbeddedPopup {
    pub(crate) fn new(s: &Scope) -> Self {
        Self {
            rows: s.cage(Vec::new()),
            bounds: s.cage(Rect::default()),
        }
    }

    pub(crate) fn capacity(area: Rect, y: f64) -> usize {
        if ![area.x, area.y, area.width, area.height, y]
            .into_iter()
            .all(f64::is_finite)
            || area.width < 60.
            || area.height < ROW + CHROME
            || y >= area.y + area.height
            || y + LINE <= area.y
        {
            return 0;
        }
        let above = y - GAP - area.y;
        let below = area.y + area.height - (y + LINE + GAP);
        // A one-row popup can overlap the caret in very short editors.
        (((above.max(below) - CHROME) / ROW) as usize).clamp(1, MAX_ROWS)
    }

    pub(crate) fn place(self, area: Rect, x: f64, y: f64, count: usize) {
        let count = count.min(Self::capacity(area, y));
        if count == 0 || !x.is_finite() {
            set(self.bounds, Rect::default());
            return;
        }
        let width = (area.width - 8.).min(430.);
        let height = ROW * count as f64 + CHROME;
        let below = y + LINE + GAP;
        let above = y - GAP - height;
        let max_y = area.y + (area.height - height);
        let top = if below <= max_y {
            below
        } else if above >= area.y {
            above
        } else if below - max_y <= area.y - above {
            max_y
        } else {
            area.y
        };
        set(
            self.bounds,
            Rect {
                x: area.x + 4. + (x - area.x - 4.).clamp(0., area.width - 8. - width),
                y: top,
                width,
                height,
            },
        );
    }

    pub(super) fn widget(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let rows = each(self.rows.map(move |items| {
            // Resizing can temporarily reduce capacity before the next
            // candidate window arrives. Keep the active row and its real id.
            let height = self.bounds.get().height;
            let count = (((height - CHROME) / ROW) as usize).min(items.len());
            let active = items.iter().position(|i| i.active).unwrap_or_default();
            let start = active.saturating_sub(count / 2).min(items.len() - count);
            items[start..start + count].to_vec()
        }))
        .key(Clone::clone)
        .seed(move |item| {
            let send = send.clone();
            let (button, action) = item_control(item, None);
            button.on_press(move || send(action.clone()))
        });
        view()
            .role(Role::Group)
            .name("Embedded Suggestions")
            .class(self.rows.map(move |items| {
                if items.is_empty() || self.bounds.get().height == 0. {
                    "hidden"
                } else {
                    "suggest"
                }
                .to_owned()
            }))
            .style(self.bounds.map(|r| {
                Style::new()
                    .position(Position::Absolute)
                    .left(Length::Px(r.x))
                    .top(Length::Px(r.y))
                    .width(Length::Px(r.width))
                    .height(Length::Px(r.height))
            }))
            .fill(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, NodeId};

    #[test]
    fn capacity_and_placement_use_the_visible_slice_of_the_grid() {
        let app = glory::App::memory();
        let popup = EmbeddedPopup::new(app.scope());
        let mut area = Rect {
            x: 10.,
            y: 70.,
            width: 600.,
            height: 300.,
        };
        assert_eq!(EmbeddedPopup::capacity(area, 80.), 8);
        popup.place(area, 590., 80., 12);
        assert_eq!(
            popup.bounds.get_untracked(),
            Rect {
                x: 176.,
                y: 106.,
                width: 430.,
                height: 234.,
            }
        );
        popup.place(area, 0., 340., 3);
        assert_eq!(
            popup.bounds.get_untracked(),
            Rect {
                x: 14.,
                y: 244.,
                width: 430.,
                height: 94.,
            }
        );
        area.width = 135.;
        area.height = 98.;
        assert_eq!(EmbeddedPopup::capacity(area, 76.), 2);
        popup.place(area, 150., 76., 3);
        assert_eq!(
            popup.bounds.get_untracked(),
            Rect {
                x: 14.,
                y: 102.,
                width: 127.,
                height: 66.,
            }
        );
        area.height = 38.;
        assert_eq!(EmbeddedPopup::capacity(area, 74.), 1);
        popup.place(area, 100., 74., 1);
        assert_eq!(popup.bounds.get_untracked().y, area.y);
        for y in [46., 108., f64::NAN] {
            assert_eq!(EmbeddedPopup::capacity(area, y), 0);
        }
        area.height = 37.;
        popup.place(area, 100., 74., 1);
        assert_eq!(popup.bounds.get_untracked(), Rect::default());
    }

    fn named(app: &glory::App, label: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut queue = tree.roots().to_vec();
        while let Some(id) = queue.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(label) {
                return Some(id);
            }
            queue.extend_from_slice(&node.children);
        }
        None
    }

    #[test]
    fn shrinking_the_window_keeps_absolute_pick_indexes_and_retires_reused_labels() {
        let app = glory::App::memory();
        let popup = EmbeddedPopup::new(app.scope());
        let log = app.scope().cage(Vec::new());
        app.mount(view().fill(popup.widget(move |a| log.revise(|v| v.push(a)))))
            .unwrap();
        let rows = |token| {
            (10..14)
                .map(|i| Item {
                    label: format!("option{i}"),
                    detail: "fn".into(),
                    icon: "symbol".into(),
                    depth: 0,
                    active: i == 12,
                    action: Action::Pick(token, i),
                })
                .collect()
        };
        let area = Rect {
            x: 0.,
            y: 0.,
            width: 220.,
            height: 180.,
        };
        popup.place(area, 60., 8., 4);
        set(popup.rows, rows(45));
        app.flush().unwrap();
        let old = named(&app, "option10").unwrap();
        assert!(app.dispatch(old, Event::Activate).unwrap());
        popup.place(
            Rect {
                height: 76.,
                ..area
            },
            60.,
            8.,
            4,
        );
        app.flush().unwrap();
        assert!(!app.dispatch(old, Event::Activate).unwrap());
        let current = named(&app, "option12").unwrap();
        assert!(app.dispatch(current, Event::Activate).unwrap());
        set(popup.rows, rows(99));
        app.flush().unwrap();
        assert!(!app.dispatch(current, Event::Activate).unwrap());
        let replacement = named(&app, "option12").unwrap();
        assert!(app.dispatch(replacement, Event::Activate).unwrap());
        set(popup.rows, vec![]);
        app.flush().unwrap();
        assert!(!app.dispatch(replacement, Event::Activate).unwrap());
        assert!(
            log.get_untracked()
                == [
                    Action::Pick(45, 10),
                    Action::Pick(45, 12),
                    Action::Pick(99, 12),
                ]
        );
    }
}
