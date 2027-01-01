//! Sapid rows for terminal quick access.
use super::*;
use crate::app::{QuickOp, QuickTarget};
use unicode_segmentation::UnicodeSegmentation;

/// Picks store character positions, not byte offsets. Keep a combined glyph
/// together if a match covers only part of it, and coalesce adjacent runs.
fn runs<'a>(label: &'a str, positions: &[usize]) -> Vec<(&'a str, bool)> {
    let mut matches = positions.iter().copied().peekable();
    let mut parts = Vec::new();
    let mut chars = 0;
    let mut start = 0;
    let mut matched = false;
    for (offset, grapheme) in label.grapheme_indices(true) {
        chars += grapheme.chars().count();
        let mut hit = false;
        while matches.next_if(|i| *i < chars).is_some() {
            hit = true;
        }
        if matched != hit {
            if offset > start {
                parts.push((&label[start..offset], matched));
            }
            matched = hit;
            start = offset;
        }
    }
    if start < label.len() {
        parts.push((&label[start..], matched));
    }
    parts
}

pub(super) fn row(
    icons: ProductIcons,
    item: Item,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let Action::TerminalQuick(pick, _) = item.action else {
        unreachable!("terminal quick access row without a pick");
    };
    let (section, tone, session) = match pick.target {
        QuickTarget::Panel(_) => ("Panel", "panel", true),
        QuickTarget::Editor(_) => ("Editor", "editor", true),
        QuickTarget::New | QuickTarget::Profile => ("Create", "create", false),
    };
    let fallback = if session {
        crate::terminal_style::fallback_icon(&item.icon)
    } else {
        match item.icon.as_str() {
            "new" => "new",
            "config" => "config",
            _ => "terminal",
        }
    };
    let symbol = tools_ui::terminal_symbol(icons, item.icon, pick.color, fallback, true);
    let mut content = Vec::new();
    for (part, hit) in runs(&item.label, &pick.highlights) {
        content.push(
            text()
                .class(if hit { "tq-part matched" } else { "tq-part" })
                .selectable(false)
                .content(part.to_owned()),
        );
    }
    let compact = item.detail.is_empty();
    if !compact {
        content.push(text().class("tq-description").content(item.detail));
    }
    let action = |op| {
        let send = send.clone();
        let pick = pick.clone();
        move || send(Action::TerminalQuick(pick.clone(), op))
    };
    let mut row = view()
        .class(if item.active {
            "tq-row current"
        } else {
            "tq-row"
        })
        .fill(
            sapid::button()
                .unstyled()
                .class(if compact { "tq-open single" } else { "tq-open" })
                .name(item.label.clone())
                .fill((
                    text().class(format!("tq-badge tq-{tone}")).content(section),
                    symbol,
                    glory::ui::fragment(content),
                ))
                .on_press(action(QuickOp::Open)),
        );
    if session {
        for (name, icon, op) in [
            ("Rename", "rename", QuickOp::Rename),
            ("Kill", "trash", QuickOp::Kill),
        ] {
            row = row.fill(
                sapid::button()
                    .unstyled()
                    .class(format!("tq-op glyph i-{icon}"))
                    .name(format!("{name} Terminal: {}", item.label))
                    .label(glyph(icon))
                    .on_press(action(op)),
            );
        }
    }
    row
}

pub(super) fn shortcuts(ui: Ui) -> impl Widget {
    view()
        .class(ui.palette.map(|mode| {
            if mode == "termQuick" {
                "tq-help"
            } else {
                "hidden"
            }
            .to_owned()
        }))
        .fill((
            text().content("Enter   Open"),
            text().content("Ctrl+Enter   Show in background"),
            text().content("F2   Rename"),
            text().content("Ctrl+Shift+Delete   Kill"),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::QuickPick;
    use glory::apace::shell::WindowApp;
    use glory::render::{Event, Query, QueryValue, Rect};

    fn item(target: QuickTarget, label: &str) -> Item {
        Item {
            label: label.to_owned(),
            detail: "工作区/engine · Running".into(),
            icon: "terminal".into(),
            action: Action::TerminalQuick(
                QuickPick {
                    serial: 21,
                    target,
                    highlights: vec![5, 6],
                    color: Some("Cyan"),
                },
                QuickOp::Open,
            ),
            active: matches!(target, QuickTarget::Panel(_)),
            depth: 0,
        }
    }

    fn named(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut nodes = tree.roots().to_vec();
        while let Some(id) = nodes.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return Some(id);
            }
            nodes.extend_from_slice(&node.children);
        }
        None
    }

    #[test]
    fn positions_are_char_indices_and_composed_glyphs_are_not_split() {
        assert_eq!(
            runs("1.2: 编译 e\u{301}xt", &[5, 6, 9, 99]),
            [
                ("1.2: ", false),
                ("编译", true),
                (" ", false),
                ("e\u{301}", true),
                ("xt", false)
            ]
        );
        assert_eq!(
            runs("🛠任务", &[1]),
            [("🛠", false), ("任", true), ("务", false)]
        );
        assert_eq!(runs("Start", &[]), [("Start", false)]);
    }

    #[test]
    fn buttons_keep_the_original_pick_and_create_rows_only_open() {
        let app = glory::App::memory();
        let actions = app.scope().cage(Vec::new());
        let send = move |a| actions.revise(|v| v.push(a));
        let session = item(QuickTarget::Editor(82), "3: 编译");
        let Action::TerminalQuick(pick, _) = session.action.clone() else {
            unreachable!();
        };
        let new = item(QuickTarget::New, "New Terminal");
        let profile = item(QuickTarget::Profile, "New With Profile…");
        let expected = [
            Action::TerminalQuick(pick.clone(), QuickOp::Open),
            Action::TerminalQuick(pick.clone(), QuickOp::Rename),
            Action::TerminalQuick(pick, QuickOp::Kill),
            new.action.clone(),
            profile.action.clone(),
        ];
        let icons = app.scope().cage(Default::default());
        app.mount(view().fill((
            row(icons, session, send),
            row(icons, new, send),
            row(icons, profile, send),
        )))
        .unwrap();
        for label in [
            "3: 编译",
            "Rename Terminal: 3: 编译",
            "Kill Terminal: 3: 编译",
            "New Terminal",
            "New With Profile…",
        ] {
            app.dispatch(named(&app, label).unwrap(), Event::Activate)
                .unwrap();
        }
        assert!(named(&app, "Rename Terminal: New Terminal").is_none());
        assert!(named(&app, "Kill Terminal: New With Profile…").is_none());
        assert!(actions.get_untracked() == expected);
    }

    fn bounds(app: &glory::App, label: &str) -> Rect {
        let id = named(app, label).unwrap_or_else(|| panic!("missing {label}"));
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(id), move |r| {
                if let Ok(QueryValue::Bounds(rect)) = r {
                    tx.send(rect).unwrap();
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    }

    #[test]
    fn narrow_quick_picker_preserves_row_offsets_and_exposes_both_actions() {
        let win = WindowApp::new();
        win.renderer().set_viewport(340, 410, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let ui = Ui::new(app.scope());
        let long = format!("1.1: {}", "编译 release ".repeat(24));
        let bus = Bus::for_ui_tests();
        set(ui.palette, "termQuick".into());
        set(
            ui.choices,
            vec![
                item(QuickTarget::Panel(7), &long),
                item(QuickTarget::Editor(12), "2: PowerShell"),
                item(QuickTarget::New, "New Terminal"),
                item(QuickTarget::Profile, "New With Profile…"),
            ],
        );
        win.mount(view().class("workbench").fill(palette(ui, &bus)))
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert!(bounds(app, "Filter terminals by name or number…").width > 90.);
        let open = bounds(app, &long);
        let rename = bounds(app, &format!("Rename Terminal: {long}"));
        let kill = bounds(app, &format!("Kill Terminal: {long}"));
        let next = bounds(app, "2: PowerShell");
        let create = bounds(app, "New Terminal");
        assert!(
            (open.height - 32.).abs() <= 1. && open.width > 130.,
            "{open:?}"
        );
        assert!(rename.x >= open.x + open.width - 1. && rename.width >= 20.);
        assert!(kill.x >= rename.x + rename.width - 1. && kill.x + kill.width <= 341.);
        assert!((next.y - open.y - 32.).abs() <= 1., "{next:?}");
        assert!((create.y - open.y - 64.).abs() <= 1. && create.width > open.width);
        set(ui.palette, "termProfilePanel".into());
        set(ui.choices, Vec::new());
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert!(bounds(app, "Filter profiles by name or path…").width > 90.);
        assert!(named(app, &long).is_none());
    }
}
