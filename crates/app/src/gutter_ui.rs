//! The editor has already resolved the pointer or keyboard invocation. A
//! one-pixel anchor gives the native menu a point without a second trigger.
use super::*;
use crate::app::{GutterAction, GutterMenu};
use glory::render::AnchorPlacement;
use std::{cell::Cell, rc::Rc};

pub(super) fn widget(menu: Cage<Option<GutterMenu>>, bus: Bus) -> impl Widget {
    menus(menu, move |action| bus.send(action))
}

fn menus(menu: Cage<Option<GutterMenu>>, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    each(menu.map(|state| state.iter().cloned().collect::<Vec<_>>()))
        .key(|request| request.id)
        .seed(move |request| {
            let id = request.id;
            let send = send.clone();
            // Selecting an item also closes its menu. Publish exactly one
            // outcome, ignoring events racing a replacement on another line.
            let finished = Rc::new(Cell::new(false));
            let notify = move |action| {
                if !finished.replace(true)
                    && menu.with_untracked(|state| state.as_ref().is_some_and(|m| m.id == id))
                {
                    send(Action::Gutter(id, action));
                }
            };
            popup(request, notify)
        })
}

fn icon(action: GutterAction) -> (&'static str, &'static str) {
    use GutterAction::*;
    match action {
        Column(_) => ("point", "◉"),
        Add => ("point", "●"),
        Remove => ("glyph point", glyph("trash")),
        Disable => ("point", "○"),
        Enable => ("point", "●"),
        Condition => ("glyph", glyph("config")),
        Hits => ("count", "#"),
        Log => ("glyph", glyph("file")),
        Trigger => ("glyph trigger", glyph("references")),
        TestCoverage => ("point", "◴"),
        TestDebug => ("glyph run", "\u{e7e8}"),
        TestRun => ("glyph run", glyph("testing")),
        TestPeek => ("point", "!"),
        TestReveal => ("glyph", glyph("search")),
        Run => ("glyph run", "\u{e768}"),
        Dismiss => ("glyph", glyph("close")),
    }
}

fn popup(request: GutterMenu, notify: impl Fn(GutterAction) + Clone + 'static) -> impl Widget {
    let anchor_id = SemanticId::new(format!("gutter-anchor-{}", request.id)).unwrap();
    let anchor = view()
        .style(
            Style::new()
                .position(Position::Absolute)
                .left(Length::Px(request.x.max(0.)))
                .top(Length::Px(request.y.max(0.)))
                .width(Length::Px(1.))
                .height(Length::Px(1.)),
        )
        .semantics(Some(Box::new(Semantics {
            id: Some(anchor_id.clone()),
            ..Default::default()
        })));
    let caption = request.column.map_or_else(
        || format!("Line {}", request.line),
        |c| format!("Line {} · Column {c}", request.line),
    );
    let close = notify.clone();
    let mut panel = sapid::menu(format!("gutter-{}", request.id))
        .unstyled()
        .class("gutter-menu")
        .name(format!("Breakpoint actions for line {}", request.line))
        .anchor(anchor_id)
        .position(AnchorPlacement::default().gap(0.))
        .default_open(true)
        .on_open_change(move |open| {
            if !open {
                close(GutterAction::Dismiss);
            }
        })
        .item(sapid::menu_label("line", caption).class("gutter-caption"));
    for (index, (action, label)) in request.entries.into_iter().enumerate() {
        if action == GutterAction::Run && index > 0 {
            panel = panel.separator("execution");
        }
        let label = match action {
            GutterAction::Column(c) => format!("Inline Breakpoint · Column {c}…"),
            _ => label.to_owned(),
        };
        let (class, symbol) = icon(action);
        let select = notify.clone();
        panel = panel.item(
            sapid::menu_item(format!("action-{index}"))
                .unstyled()
                .class("gutter-action")
                .name(label.clone())
                .label(label)
                .left_section(
                    text()
                        .class(format!("gutter-symbol {class}"))
                        .content(symbol),
                )
                .on_activate(move || select(action)),
        );
    }
    glory::ui::fragment((anchor, panel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{DismissReason, Event, FocusMode, Navigation, Query, QueryValue};

    fn request(id: u64, x: f64, y: f64) -> Option<GutterMenu> {
        Some(GutterMenu {
            id,
            x,
            y,
            line: 42,
            column: None,
            entries: vec![
                (GutterAction::Add, "Add Breakpoint"),
                (GutterAction::Condition, "Add Conditional Breakpoint…"),
                (GutterAction::Trigger, "Add Triggered Breakpoint…"),
                (GutterAction::Run, "Run to Line"),
            ],
        })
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
        panic!("missing {name}")
    }

    #[test]
    fn opening_focuses_first_action_and_selection_emits_no_dismissal() {
        let app = glory::App::memory();
        let state = app.scope().cage(None);
        let events = app.scope().cage(Vec::new());
        app.mount(view().fill(menus(state, move |action| {
            events.revise(|v| v.push(action))
        })))
        .unwrap();
        set(state, request(5, 240., 140.));
        app.flush().unwrap();
        let menu = named(&app, "Breakpoint actions for line 42");
        let first = named(&app, "Add Breakpoint");
        let next = named(&app, "Add Conditional Breakpoint…");
        assert!(app.tree().layer_anchor_live(menu));
        assert!(
            !app.tree()
                .node(menu)
                .unwrap()
                .descriptor
                .view()
                .semantics
                .as_ref()
                .unwrap()
                .hidden
        );
        let tab_stop =
            |id| app.tree().node(id).unwrap().descriptor.view().focus == FocusMode::TabStop;
        assert!(tab_stop(first));
        app.dispatch(
            first,
            Event::Navigate {
                from: first,
                command: Navigation::Next,
            },
        )
        .unwrap();
        app.flush().unwrap();
        assert!(tab_stop(next));
        app.dispatch(next, Event::Activate).unwrap();
        app.flush().unwrap();
        assert!(events.get_untracked() == [Action::Gutter(5, GutterAction::Condition)]);
        set(state, None);
        app.flush().unwrap();
        assert!(app.tree().node(menu).is_err());
        set(state, request(6, 240., 140.));
        app.flush().unwrap();
        app.dispatch(named(&app, "Add Triggered Breakpoint…"), Event::Activate)
            .unwrap();
        assert!(
            events.get_untracked()
                == [
                    Action::Gutter(5, GutterAction::Condition),
                    Action::Gutter(6, GutterAction::Trigger),
                ]
        );
    }

    #[test]
    fn replacing_a_popup_retires_its_controls_and_dismisses_only_the_active_id() {
        let app = glory::App::memory();
        let state = app.scope().cage(request(7, 20., 30.));
        let events = app.scope().cage(Vec::new());
        app.mount(view().fill(menus(state, move |action| {
            events.revise(|v| v.push(action))
        })))
        .unwrap();
        let stale = named(&app, "Run to Line");
        for (id, reason) in [(8, DismissReason::Escape), (9, DismissReason::Outside)] {
            set(state, request(id, 40., 50.));
            app.flush().unwrap();
            assert!(!app.dispatch(stale, Event::Activate).unwrap());
            let panel = named(&app, "Breakpoint actions for line 42");
            app.dispatch(panel, Event::Dismiss(reason)).unwrap();
            app.flush().unwrap();
        }
        assert!(
            events.get_untracked()
                == [
                    Action::Gutter(8, GutterAction::Dismiss),
                    Action::Gutter(9, GutterAction::Dismiss),
                ]
        );
    }

    #[test]
    fn native_popup_uses_the_window_point_and_flips_at_the_bottom_edge() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(480, 320, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            include_str!("../ui/gutter.css")
        ));
        let app = win.app();
        let state = app.scope().cage(None);
        win.mount(view().class("workbench").fill(menus(state, |_| {})))
            .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = || {
            settle();
            let panel = named(app, "Breakpoint actions for line 42");
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(panel), move |result| {
                    if let Ok(QueryValue::Bounds(rect)) = result {
                        tx.send(rect).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        settle();
        set(state, request(10, 85., 34.));
        let normal = bounds();
        assert!(
            (normal.x - 85.).abs() < 2. && (normal.y - 35.).abs() < 2.,
            "{normal:?}"
        );
        assert!(normal.width >= 220. && normal.height >= 100., "{normal:?}");
        set(state, request(11, 477., 318.));
        let flipped = bounds();
        assert!(
            flipped.x >= 0.
                && flipped.y >= 0.
                && flipped.x + flipped.width <= 480.
                && flipped.y + flipped.height <= 320.
                && flipped.y < 220.,
            "{flipped:?}"
        );
    }
}
