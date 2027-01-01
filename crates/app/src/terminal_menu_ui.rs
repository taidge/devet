//! Terminal actions are anchored to the clicked grid or the active cursor.
use super::*;
use glory::render::AnchorPlacement;
use std::{cell::Cell, rc::Rc};

pub(crate) fn terminal_fix_rows(
    fixes: &[crate::terminal::quick_fix::QuickFix],
    filter: &str,
    token: u64,
) -> Vec<Item> {
    use crate::terminal::quick_fix::Fix;
    let query = filter.to_lowercase();
    fixes.iter().enumerate().filter_map(|(index, candidate)| {
        let (label, kind, icon) = match &candidate.fix {
            Fix::Command(cmd) => (format!("Run: {cmd}"), "command", "terminal"),
            Fix::Open(url) => (format!("Open: {url}"), "link", "open"),
            Fix::FreePort(port) => (format!("Free port {port}"), "port", "term-port"),
        };
        let words = format!("{label} {kind} {}", candidate.source).to_lowercase();
        if !query.split_whitespace().all(|word| words.contains(word)) {
            return None;
        }
        // A fix originates in PTY output. Keep it on a single line and
        // expose directional controls instead of letting them reorder text.
        let mut display = String::with_capacity(label.len());
        for c in label.chars() {
            if c.is_control()
                || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                display.extend(c.escape_debug());
            } else {
                display.push(c);
            }
        }
        Some(Item {
            label: display,
            detail: candidate.source.into(),
            icon: icon.into(),
            action: Action::TerminalFix(token, index),
            depth: 0,
            active: false,
        })
    }).collect()
}

/// Presentation flags only. The controller retains the source snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecorationMenu {
    pub fixes: bool,
    pub context: bool,
    pub output: bool,
    pub rerun: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalMenu {
    pub decoration: Option<DecorationMenu>,
    pub initial: Option<crate::terminal::links::View>,
    pub tab: bool,
    pub editor: bool,
    pub sticky: bool,
    pub id: u64,
    pub session: u64,
    pub point: (f64, f64),
    pub selected: bool,
    pub exited: bool,
    pub split: bool,
    pub alternate: bool,
}

impl TerminalMenu {
    pub fn entries(&self) -> Vec<(&'static str, &'static str, &'static str)> {
        if self.initial.is_some() {
            return vec![("termDisableInitialHint", "Disable Initial Hint", "config")];
        }
        if let Some(mark) = self.decoration {
            let mut entries = Vec::new();
            if mark.context {
                entries.push(("terminal.toggleVisibility", "Toggle Visibility", "config"));
            }
            if mark.fixes {
                entries.push(("termShowQuickFixes", "Show Quick Fixes…", "term-fix"));
            }
            if mark.rerun && !self.exited {
                entries.push(("terminal.rerunCommand", "Rerun Command", "refresh"));
            }
            entries.push(("terminal.copyCommand", "Copy Command", "term-copy"));
            if mark.output {
                entries.extend([
                    (
                        "terminal.copyCommandAndOutput",
                        "Copy Command and Output",
                        "term-copy",
                    ),
                    ("terminal.copyOutput", "Copy Output", "term-copy"),
                    ("terminal.copyOutputAsHtml", "Copy Output as HTML", "html"),
                ]);
            }
            if !self.exited {
                entries.push(("termRecentCommand", "Run Recent Command…", "terminal"));
                entries.push(("termRecentDirectory", "Go to Recent Directory…", "folder"));
            }
            entries.push((
                "terminal.learnShellIntegration",
                "Learn About Shell Integration",
                "info",
            ));
            return entries;
        }
        if self.sticky {
            return vec![(
                "termToggleStickyScroll",
                "Disable Sticky Scroll",
                "term-unpin",
            )];
        }
        let content_width = (
            "termSizeToContentWidth",
            "Toggle Size to Content Width",
            "terminal",
        );
        let location = if self.editor {
            ("termToPanel", "Move Terminal into Panel", "terminal")
        } else {
            ("termToEditor", "Move Terminal into Editor Area", "terminal")
        };
        let window = (
            "termToWindow",
            "Move Terminal into New Window",
            "term-to-window",
        );
        let to_side = (
            "termToEditorSide",
            "Move Terminal into Side Editor",
            "term-side",
        );
        let split = if self.editor {
            ("splitTerm", "Split Terminal Editor", "split")
        } else if self.split {
            ("joinTerm", "Unsplit Terminals", "join")
        } else {
            ("splitTerm", "Split Terminal", "split")
        };
        if self.tab {
            let mut entries = vec![
                ("termRename", "Rename…", "rename"),
                ("termResetName", "Reset Name", "back"),
                ("termChangeIcon", "Change Icon…", "symbol"),
                ("termChangeColor", "Change Color…", "photo"),
            ];
            if !self.exited {
                entries.push((
                    "termApplyAutoReplies",
                    "Review Auto Replies…",
                    "term-history",
                ));
                entries.push(("termDisableAutoReplies", "Disable Auto Replies", "close"));
            }
            entries.push(split);
            if !self.editor {
                entries.push(to_side);
            }
            entries.extend([
                content_width,
                location,
                window,
                ("restartTerm", "Restart Terminal", "refresh"),
                ("killTerm", "Kill Terminal", "trash"),
            ]);
            return entries;
        }
        let mut rows = Vec::new();
        if self.selected {
            rows.push(("termCopySelection", "Copy", "term-copy"));
            rows.push(("termCopySelectionAsHtml", "Copy Selection as HTML", "html"));
        }
        if !self.exited {
            rows.push(("termPaste", "Paste", "term-paste"));
            #[cfg(target_os = "linux")]
            rows.push(("termPasteSelection", "Paste Selection", "term-paste"));
        }
        rows.push(("termSelectAll", "Select All", "term-select-all"));
        rows.push(("termFind", "Find in Terminal", "search"));
        rows.push(("termHistory", "Command History", "term-history"));
        if !self.exited {
            rows.push(("termRecentCommand", "Run Recent Command…", "terminal"));
            rows.push(("termRecentDirectory", "Go to Recent Directory…", "folder"));
        }
        if !self.alternate {
            rows.push(("termScrollToTop", "Scroll to Top", "prev"));
            rows.push(("termScrollToBottom", "Scroll to Bottom", "next"));
        }
        rows.push(split);
        if !self.editor {
            rows.push(to_side);
        }
        rows.push(content_width);
        rows.push(location);
        rows.push(window);
        rows.push(("clearTerm", "Clear Terminal", "clear"));
        rows
    }
}

pub(super) fn widget(menu: Cage<Option<TerminalMenu>>, bus: Bus) -> impl Widget {
    each(menu.map(|value| value.iter().cloned().collect::<Vec<_>>()))
        .key(|request| request.id)
        .seed(move |request| {
            let id = request.id;
            let bus = bus.clone();
            let finished = Rc::new(Cell::new(false));
            let notify = move |command| {
                if !finished.replace(true)
                    && menu.with_untracked(|m| m.as_ref().is_some_and(|m| m.id == id))
                {
                    bus.send(Action::TerminalMenu(id, command));
                }
            };
            let anchor_id = SemanticId::new(format!("term-anchor-{id}")).unwrap();
            let anchor = view()
                .style(
                    Style::new()
                        .position(Position::Absolute)
                        .left(Length::Px(request.point.0.max(0.)))
                        .top(Length::Px(request.point.1.max(0.)))
                        .width(Length::Px(1.))
                        .height(Length::Px(1.)),
                )
                .semantics(Some(Box::new(Semantics {
                    id: Some(anchor_id.clone()),
                    ..Default::default()
                })));
            let close = notify.clone();
            let mut panel = sapid::menu(format!("term-menu-{id}"))
                .unstyled()
                .class("gutter-menu terminal-menu")
                .name(if request.initial.is_some() {
                    "Terminal initial hint actions"
                } else if request.decoration.is_some() {
                    "Terminal command actions"
                } else if request.sticky {
                    "Terminal sticky scroll actions"
                } else if request.tab {
                    "Terminal tab actions"
                } else {
                    "Terminal actions"
                })
                .anchor(anchor_id)
                .position(AnchorPlacement::default().gap(0.))
                .default_open(true)
                .on_open_change(move |open| {
                    if !open {
                        close("dismiss");
                    }
                });
            for (index, (cmd, label, icon)) in request.entries().into_iter().enumerate() {
                if matches!(cmd, "termFind" | "splitTerm" | "joinTerm")
                    || (cmd == "terminal.rerunCommand"
                        && request.decoration.is_some_and(|mark| mark.fixes))
                    || (request.decoration.is_some()
                        && index > 0
                        && matches!(
                            cmd,
                            "terminal.copyCommand"
                                | "termRecentCommand"
                                | "terminal.learnShellIntegration"
                        ))
                {
                    panel = panel.separator(format!("before-{index}"));
                }
                let send = notify.clone();
                let font = if matches!(icon, "split" | "join" | "html") {
                    "gutter-symbol"
                } else {
                    "gutter-symbol glyph"
                };
                // Command identifiers contain dots, which Glory does not
                // accept in semantic IDs. Keep them in the callback only.
                panel = panel.item(
                    sapid::menu_item(format!("action-{index}"))
                        .unstyled()
                        .class("gutter-action")
                        .name(label)
                        .label(label)
                        .left_section(text().class(font).content(glyph(icon)))
                        .on_activate(move || send(cmd)),
                );
            }
            glory::ui::fragment((anchor, panel))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::quick_fix::{Fix, QuickFix};

    #[test]
    fn quick_fix_filter_preserves_source_indices_and_hides_direction_controls() {
        let fixes = [
            QuickFix {
                source: "Git",
                fix: Fix::Command("git switch 文档".into()),
            },
            QuickFix {
                source: "GitHub",
                fix: Fix::Open("https://example.org/pr/1".into()),
            },
            QuickFix {
                source: "Server",
                fix: Fix::FreePort(3000),
            },
            QuickFix {
                source: "Git",
                fix: Fix::Command("git log\u{202e}\n".into()),
            },
        ];
        let filtered = |q| terminal_fix_rows(&fixes, q, 73);
        let rows = filtered("");
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].label, "Run: git switch 文档");
        assert_eq!(rows[1].label, "Open: https://example.org/pr/1");
        assert_eq!(rows[2].label, "Free port 3000");
        assert_eq!(rows[3].label, r"Run: git log\u{202e}\n");
        assert!(!rows.iter().any(|r| r.active));
        assert_eq!(filtered("文档 COMMAND").len(), 1);
        let link = filtered("link GITHUB /pr/");
        assert_eq!(link.len(), 1);
        assert!(matches!(link[0].action, Action::TerminalFix(73, 1)));
        assert!(matches!(
            filtered("Server 3000")[0].action,
            Action::TerminalFix(73, 2)
        ));
        assert!(filtered("git 3000").is_empty());
    }

    #[test]
    fn quick_fix_palette_fits_a_narrow_window_with_a_long_link() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};
        let win = WindowApp::new();
        win.renderer().set_viewport(340, 390, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let ui = Ui::new(app.scope());
        let long = format!("https://example.org/{}", "feature/".repeat(50));
        let mut rows = terminal_fix_rows(
            &[
                QuickFix {
                    source: "GitHub",
                    fix: Fix::Open(long.clone()),
                },
                QuickFix {
                    source: "Server",
                    fix: Fix::FreePort(8080),
                },
            ],
            "",
            71,
        );
        rows[0].active = true;
        set(ui.palette, "termShowQuickFixes".into());
        set(ui.choices, rows);
        win.mount(
            view()
                .class("workbench")
                .fill(palette(ui, &Bus::for_ui_tests())),
        )
        .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |name: &str| {
            let id = {
                let tree = app.tree();
                let mut stack = tree.roots().to_vec();
                loop {
                    let id = stack.pop().unwrap_or_else(|| panic!("missing {name}"));
                    let node = tree.node(id).unwrap();
                    if node.descriptor.view().name.as_deref() == Some(name) {
                        break id;
                    }
                    stack.extend_from_slice(&node.children);
                }
            };
            let (tx, rx) = std::sync::mpsc::channel();
            app.scope()
                .request(Query::Bounds(id), move |reply| {
                    if let Ok(QueryValue::Bounds(rect)) = reply {
                        tx.send(rect).unwrap();
                    }
                })
                .unwrap();
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            rx.try_recv().unwrap()
        };
        let field = bounds("Filter commands, links or ports…");
        let first = bounds(&format!("Open: {long}"));
        let second = bounds("Free port 8080");
        for rect in [field, first, second] {
            assert!(
                rect.width > 120. && rect.x >= 0. && rect.x + rect.width <= 341.,
                "{rect:?}"
            );
        }
        assert!((second.y - first.y - 32.).abs() <= 1.);
        assert!(second.y + second.height <= 390.);
    }

    #[test]
    fn decoration_menu_gates_actions_on_the_captured_command() {
        let mut menu = TerminalMenu {
            decoration: Some(DecorationMenu {
                fixes: true,
                context: true,
                output: true,
                rerun: true,
            }),
            tab: false,
            editor: true,
            initial: None,
            sticky: false,
            id: 19,
            session: 7,
            point: (12., 24.),
            selected: false,
            exited: false,
            split: false,
            alternate: false,
        };
        let keys = |m: &TerminalMenu| {
            m.entries()
                .into_iter()
                .map(|(k, _, _)| k)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(&menu),
            [
                "terminal.toggleVisibility",
                "termShowQuickFixes",
                "terminal.rerunCommand",
                "terminal.copyCommand",
                "terminal.copyCommandAndOutput",
                "terminal.copyOutput",
                "terminal.copyOutputAsHtml",
                "termRecentCommand",
                "termRecentDirectory",
                "terminal.learnShellIntegration",
            ]
        );
        menu.exited = true;
        assert_eq!(
            keys(&menu),
            [
                "terminal.toggleVisibility",
                "termShowQuickFixes",
                "terminal.copyCommand",
                "terminal.copyCommandAndOutput",
                "terminal.copyOutput",
                "terminal.copyOutputAsHtml",
                "terminal.learnShellIntegration",
            ]
        );
        menu.exited = false;
        menu.decoration = Some(DecorationMenu {
            fixes: true,
            context: false,
            output: false,
            rerun: false,
        });
        assert_eq!(menu.entries()[0].1, "Show Quick Fixes…");
        menu.decoration.as_mut().unwrap().fixes = false;
        assert_eq!(
            keys(&menu),
            [
                "terminal.copyCommand",
                "termRecentCommand",
                "termRecentDirectory",
                "terminal.learnShellIntegration",
            ]
        );
    }

    #[test]
    fn terminal_tab_actions_stay_separate_from_grid_actions() {
        let mut menu = TerminalMenu {
            decoration: None,
            tab: true,
            editor: false,
            initial: None,
            sticky: false,
            id: 3,
            session: 5,
            point: (10., 20.),
            selected: true,
            exited: false,
            split: false,
            alternate: false,
        };
        let commands = |menu: &TerminalMenu| {
            menu.entries()
                .into_iter()
                .map(|(cmd, _, _)| cmd)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            commands(&menu),
            [
                "termRename",
                "termResetName",
                "termChangeIcon",
                "termChangeColor",
                "termApplyAutoReplies",
                "termDisableAutoReplies",
                "splitTerm",
                "termToEditorSide",
                "termSizeToContentWidth",
                "termToEditor",
                "termToWindow",
                "restartTerm",
                "killTerm",
            ]
        );
        menu.split = true;
        menu.exited = true;
        assert!(!commands(&menu).contains(&"termApplyAutoReplies"));
        assert!(!commands(&menu).contains(&"termDisableAutoReplies"));
        assert!(commands(&menu).contains(&"joinTerm"));
        assert!(!commands(&menu).contains(&"splitTerm"));
        menu.editor = true;
        assert!(commands(&menu).contains(&"termToPanel"));
        assert!(commands(&menu).contains(&"termToWindow"));
        assert!(commands(&menu).contains(&"splitTerm"));
        assert!(!commands(&menu).contains(&"termToEditorSide"));
        assert!(!commands(&menu).contains(&"joinTerm"));
        menu.editor = false;
        menu.tab = false;
        assert!(commands(&menu).contains(&"termCopySelection"));
        assert!(!commands(&menu).contains(&"termRename"));
        assert!(!commands(&menu).contains(&"termRecentCommand"));
        menu.exited = false;
        let live = commands(&menu);
        assert!(live.contains(&"termHistory"));
        assert!(live.contains(&"termToWindow"));
        assert!(live.contains(&"termSizeToContentWidth"));
        assert!(live.contains(&"termRecentCommand"));
        assert!(live.contains(&"termRecentDirectory"));
        assert!(!live.contains(&"termToggleStickyScroll"));
        menu.sticky = true;
        assert_eq!(commands(&menu), ["termToggleStickyScroll"]);
        assert_eq!(menu.entries()[0].1, "Disable Sticky Scroll");
    }
}
