//! The graph, expanded files and path tree share one fixed-pitch scroll owner.
use super::*;
use glory::render::{Change, Patch};
use glory::ui::list::ListStats;

pub(super) const PITCH: f64 = 48.;
const TOP: f64 = 4.;

impl ScmUi {
    pub(super) fn history_items(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        HistoryList { ui: self, send }
    }
}

struct HistoryList<F> {
    ui: ScmUi,
    send: F,
}

fn tail_visible(stats: &ListStats) -> bool {
    // range includes overscan. The initial estimated viewport has no width,
    // and hidden sidebars can have a zero-sized viewport after a real layout.
    stats.viewport.width > 0.
        && stats.viewport.height > TOP
        && stats.total >= PITCH
        && stats.logical + stats.viewport.height > TOP + stats.total - PITCH
}

impl<F: Fn(Action) + Clone + 'static> Widget for HistoryList<F> {
    fn build(&mut self, scope: &Scope) -> glory::ui::Result {
        let ui = self.ui;
        let render = self.send.clone();
        let notify = self.send.clone();
        let mut notified = None;
        // Also observe paging eligibility when neither row count nor keys
        // change (manual loading toggled off, Git becoming idle).
        let count = scope.bond(move || {
            let _ = ui.history_page.get();
            ui.history_rows.with(Vec::len)
        });
        let mounted = glory::ui::list(
            count,
            // Keep the first visible slot anchored when its chevron, label
            // or selection changes. Using the whole Item as the scroll key
            // would advance to the next surviving commit on expansion.
            |i| i,
            move |_, slot| {
                let send = render.clone();
                // Reconcile the slot contents separately, including action
                // tokens, so recycled rows never dispatch an old file ID.
                each(
                    ui.history_rows
                        .map(move |rows| rows.get(slot).cloned().into_iter().collect::<Vec<_>>()),
                )
                .key(Clone::clone)
                .seed(move |item| ui.history_context_row(item, send.clone()))
            },
        )
        .name("Git history rows")
        .row_height(PITCH)
        // Apace hit-tests offscreen absolute rows even outside a scroll
        // container. Keep only the visible range under the fixed toolbar.
        .overscan(0)
        .position(ui.history_position)
        .on_scroll(move |position| set(ui.history_position, position))
        .inspect(move |stats| {
            let visible = ui
                .history_page
                .get_untracked()
                .filter(|_| tail_visible(&stats));
            if visible != notified {
                notified = visible;
                if let Some((view, loaded)) = visible {
                    notify(Action::HistoryEnd(view, loaded));
                }
            }
        })
        .mount(scope)?;
        // Keep the native List root as the only scroll container. The list's
        // fallback height still seeds the first window before layout arrives.
        let root = mounted.roots()[0];
        let style = Style::new()
            .height(Length::Px(0.))
            .grow(1.)
            .min_height(Length::Px(0.))
            .overflow_y(Overflow::Auto)
            .scroll_anchor(false)
            .padding(Edges {
                top: TOP,
                ..Edges::default()
            });
        scope.patch(root, Patch::Style(Change::Set(style)))?;
        let reference = ui.history_node;
        reference.try_revise(|value| *value = Some(root))?;
        scope.on_cleanup(move || {
            let _ = reference.try_revise(|value| {
                if *value == Some(root) {
                    *value = None;
                }
            });
        })?;
        scope.retain(mounted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{Event, Rect};

    fn rows(count: usize) -> Vec<Item> {
        (0..count)
            .map(|i| Item {
                label: format!("file-{i}"),
                detail: "src".into(),
                icon: "M".into(),
                action: Action::Scm(Git::HistoryEntry(7, i)),
                depth: 0,
                active: false,
            })
            .collect()
    }

    fn resize(app: &glory::App, root: NodeId, height: f64) {
        let viewport = Rect {
            width: 250.,
            height,
            ..Rect::default()
        };
        app.dispatch(
            root,
            Event::Resize {
                size: viewport,
                viewport,
            },
        )
        .unwrap();
        app.flush().unwrap();
    }

    fn mounted_rows(app: &glory::App, root: NodeId) -> usize {
        let tree = app.tree();
        let surface = tree.node(root).unwrap().children[0];
        tree.node(surface).unwrap().children.len()
    }

    #[test]
    fn paging_requires_real_tail_visibility_and_observes_idle_transitions() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        set(ui.history_rows, rows(5));
        set(ui.history_page, Some((7, 4)));
        app.mount(ui.history_items(move |a| events.revise(|calls| calls.push(a))))
            .unwrap();
        let root = ui.history_node.get_untracked().unwrap();
        // Estimated height, hidden panel and an exact boundary
        // must not request another page.
        assert!(events.get_untracked().is_empty());
        resize(&app, root, 0.);
        resize(&app, root, TOP + 4. * PITCH);
        assert!(mounted_rows(&app, root) >= 4);
        assert!(events.get_untracked().is_empty());

        set(ui.history_position, 1.);
        app.flush().unwrap();
        resize(&app, root, TOP + 4. * PITCH + 2.);
        assert!(matches!(
            events.get_untracked().as_slice(),
            [Action::HistoryEnd(7, 4)]
        ));
        set(ui.history_page, None);
        app.flush().unwrap();
        set(ui.history_page, Some((7, 4)));
        app.flush().unwrap();
        set(ui.history_page, Some((9, 4)));
        app.flush().unwrap();
        assert!(matches!(
            events.get_untracked().as_slice(),
            [
                Action::HistoryEnd(7, 4),
                Action::HistoryEnd(7, 4),
                Action::HistoryEnd(9, 4),
            ]
        ));
    }

    #[test]
    fn far_seek_keeps_native_host_and_mounts_only_window_with_live_actions() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        const COUNT: usize = 25_000; // Exceeds Glory's default million-pixel scroll surface.
        set(ui.history_rows, rows(COUNT));
        app.mount(ui.history_items(move |a| events.revise(|calls| calls.push(a))))
            .unwrap();
        let root = ui.history_node.get_untracked().unwrap();
        resize(&app, root, 240.);
        set(ui.history_position, COUNT as f64 * PITCH);
        app.flush().unwrap();
        assert!(ui.history_position.get_untracked() > 1_000_000.);
        assert!(mounted_rows(&app, root) <= 14);
        let last = || {
            let tree = app.tree();
            let mut nodes = vec![root];
            while let Some(id) = nodes.pop() {
                let node = tree.node(id).unwrap();
                if node.descriptor.view().name.as_deref() == Some("file-24999 · src") {
                    return id;
                }
                nodes.extend_from_slice(&node.children);
            }
            panic!("missing last history entry")
        };
        app.dispatch(last(), Event::Activate).unwrap();
        ui.history_rows.revise(|v| {
            v[COUNT - 1].action = Action::Scm(Git::HistoryEntry(8, 31));
        });
        app.flush().unwrap();
        app.dispatch(last(), Event::Activate).unwrap();
        assert!(matches!(
            events.get_untracked().as_slice(),
            [
                Action::Scm(Git::HistoryEntry(7, 24999)),
                Action::Scm(Git::HistoryEntry(8, 31)),
            ]
        ));
        set(ui.history_position, 0.);
        app.flush().unwrap();
        let viewport = Rect {
            width: 250.,
            height: 240.,
            ..Rect::default()
        };
        app.dispatch(
            root,
            Event::Scroll {
                x: 0.,
                y: 96.,
                viewport,
                ack: None,
            },
        )
        .unwrap();
        app.flush().unwrap();
        assert_eq!(ui.history_position.get_untracked(), 96.);
        set(ui.history_rows, vec![]);
        app.flush().unwrap();
        assert_eq!(mounted_rows(&app, root), 0);
        assert_eq!(ui.history_node.get_untracked(), Some(root));
    }
}
