//! The popup must not run a command against a newly selected or restarted PTY.
use super::*;
use ui::TerminalMenu;

impl App {
    pub(super) fn terminal_right_click(&mut self, side: usize, point: (f64, f64), shift: bool) {
        let behavior = paste::Settings::load(&self.root).right_click;
        if behavior == Some("nothing") && !shift {
            return;
        }
        if !shift && matches!(behavior, Some("copyPaste" | "termPaste")) {
            let result = if behavior == Some("copyPaste") && self.bottom.has_selection() {
                self.term_selection_command("termCopyAndClear")
            } else {
                self.paste_terminal_clipboard()
            };
            if let Err(error) = result {
                self.status(error);
            }
            return;
        }
        if behavior == Some("selectWord") && !self.bottom.has_selection() {
            self.start_term_selection(side, point, 2, Modifiers::default());
            // Opening a menu is not a completed left-button selection.
            self.finish_term_selection();
        }
        self.open_terminal_menu(point, false, false);
    }

    pub(in crate::app) fn terminal_menu_at_cursor(&mut self) {
        let side = self.bottom.side();
        let point = self.ui.tools.panes[side].menu_point(self.bottom.bounds[side]);
        self.open_terminal_menu(point, false, false);
    }

    pub(in crate::app) fn terminal_tab_menu(
        &mut self,
        session: u64,
        point: (f64, f64),
    ) -> Result<(), String> {
        if !self.ui.palette.get_untracked().is_empty() {
            return Ok(());
        }
        let Some(index) = self.bottom.tabs.iter().position(|tab| tab.id == session) else {
            return Ok(());
        };
        let editor = self.bottom.tabs[index].in_editor;
        if !editor && !self.terminal_panel_visible() {
            return Ok(());
        }
        let displayed = if self.bottom.tabs[index].side_editor {
            self.side_terminal_editor_id()
        } else {
            self.terminal_editor_id()
        };
        if self.bottom.active != index || (editor && displayed != Some(session)) {
            // Select the target without queuing a native focus request. Otherwise
            // the PTY input takes focus back as soon as Sapid opens the menu.
            self.clear_term_selection();
            if editor && self.ui.tools.panel_kind.with_untracked(String::is_empty) {
                self.bottom.panel_open = false;
                set(self.ui.tools.panel_kind, "terminal".into());
            }
            self.bottom.select(index);
            self.sync_term_find();
            self.terminal_tabs();
            self.labels();
            self.term_bounds();
            self.term_frame();
        }
        self.open_terminal_menu(point, true, false);
        Ok(())
    }

    pub(super) fn open_sticky_menu(&mut self, point: (f64, f64)) {
        self.open_terminal_menu(point, false, true);
    }

    fn open_terminal_menu(&mut self, point: (f64, f64), is_tab: bool, sticky: bool) {
        self.present_terminal_menu(point, is_tab, sticky, None, None);
    }

    pub(super) fn present_terminal_menu(
        &mut self,
        point: (f64, f64),
        is_tab: bool,
        sticky: bool,
        decoration: Option<ui::DecorationMenu>,
        initial: Option<crate::terminal::links::View>,
    ) {
        self.hide_term_suggest();
        if !self.active_terminal_visible() || !self.ui.palette.get_untracked().is_empty() {
            return;
        }
        self.hover_terminal_link(None);
        self.hover_terminal_guide(None);
        self.close_terminal_menu();
        self.bottom.menu_serial += 1;
        let Some(tab) = self.bottom.current() else {
            return;
        };
        set(
            self.ui.tools.menu,
            Some(TerminalMenu {
                decoration,
                initial,
                tab: is_tab,
                editor: tab.in_editor,
                sticky,
                id: self.bottom.menu_serial,
                session: tab.id,
                point,
                selected: self.bottom.has_selection(),
                exited: tab.exit.is_some(),
                split: self.bottom.split(),
                alternate: tab.term.mouse_state().alternate(),
            }),
        );
    }

    pub(super) fn terminal_menu_current(&self, menu: &TerminalMenu) -> bool {
        self.active_terminal_visible()
            && self.ui.palette.get_untracked().is_empty()
            && !self.process_open()
            && self.bottom.current().is_some_and(|tab| {
                tab.id == menu.session
                    && tab.in_editor == menu.editor
                    && tab.exit.is_some() == menu.exited
                    && (menu.tab || tab.term.mouse_state().alternate() == menu.alternate)
            })
            && (menu.tab || self.bottom.has_selection() == menu.selected)
            && self.bottom.split() == menu.split
            && (menu.decoration.is_none() || self.command_menu_current(menu))
            && menu
                .initial
                .is_none_or(|view| self.initial_hint_current(self.bottom.side(), menu.point, view))
            && (!menu.sticky
                || (self.over_terminal_sticky(self.bottom.side(), menu.point)
                    && self.sticky_target(self.bottom.side()).is_some()))
    }

    pub(in crate::app) fn close_terminal_menu(&self) {
        self.bottom.command_actions.clear();
        set(self.ui.tools.menu, None);
    }

    pub(in crate::app) fn check_terminal_menu(&self) {
        if let Some(menu) = self.ui.tools.menu.get_untracked()
            && !self.terminal_menu_current(&menu)
        {
            self.close_terminal_menu();
        }
    }

    pub(in crate::app) fn terminal_menu_action(
        &mut self,
        id: u64,
        cmd: &'static str,
    ) -> Result<(), String> {
        let Some(menu) = self
            .ui
            .tools
            .menu
            .get_untracked()
            .filter(|menu| menu.id == id)
        else {
            return Ok(());
        };
        if !self.terminal_menu_current(&menu) {
            self.close_terminal_menu();
            return Ok(());
        }
        if menu.decoration.is_some() && cmd != "dismiss" {
            return self.run_command_menu_action(menu, cmd);
        }
        self.close_terminal_menu();
        if cmd == "dismiss" {
            self.focus(if menu.tab && self.ui.tools.find.open.get_untracked() {
                Focus::TermFind
            } else {
                Focus::Terminal
            });
        } else if menu.entries().iter().any(|(key, _, _)| *key == cmd) {
            self.cmd(cmd)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::mouse::Button;
    use glory::render::{DismissReason, Event as UiEvent};

    #[test]
    fn only_the_two_endpoints_are_in_the_menu_and_the_alternate_screen_has_neither() {
        let mut menu = TerminalMenu {
            decoration: None,
            tab: false,
            editor: false,
            initial: None,
            sticky: false,
            id: 1,
            session: 1,
            point: (10., 10.),
            selected: true,
            exited: false,
            split: true,
            alternate: false,
        };
        let scroll = |menu: &TerminalMenu| {
            menu.entries()
                .into_iter()
                .filter_map(|(cmd, _, _)| cmd.starts_with("termScroll").then_some(cmd))
                .collect::<Vec<_>>()
        };
        assert_eq!(scroll(&menu), ["termScrollToTop", "termScrollToBottom"]);
        menu.alternate = true;
        assert!(scroll(&menu).is_empty());
        menu.alternate = false;
        menu.exited = true;
        assert_eq!(scroll(&menu), ["termScrollToTop", "termScrollToBottom"]);
    }

    #[test]
    #[ignore = "opens two real PTYs for right-click menu ownership"]
    fn right_click_obeys_settings_and_copy_is_bound_to_one_pane() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let (mut app, rows) = selection_tests::split(&win, dir.path());
        let (tx, rx) = mpsc::channel();
        app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
            tx.send((text, html)).unwrap();
            Ok(())
        }));
        let path = dir.path().join(".vscode/settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let behavior = |s: &str| {
            std::fs::write(&path, format!(r#"{{"terminal.integrated.rightClickBehavior":"{s}", "terminal.integrated.copyOnSelection":true}}"#)).unwrap()
        };
        let click = |app: &mut App, side: usize, shift: bool| {
            let bounds = app.bottom.bounds[side];
            let p = (bounds.x + 28., bounds.y + 7. + rows[side] as f64 * 20.);
            let mods = Modifiers {
                shift,
                ..Default::default()
            };
            let capture = app.term_mouse_down(side, p, Button::Right, mods).unwrap();
            app.term_mouse_up(capture, p, mods);
            app.ui.tools.menu.get_untracked()
        };
        behavior("nothing");
        assert!(click(&mut app, 0, false).is_none());
        let pending = app
            .term_mouse_down(
                0,
                (50., 118.),
                Button::Right,
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
            )
            .unwrap();
        app.term_mouse_up(pending, (758., 118.), Modifiers::default());
        assert!(app.ui.tools.menu.get_untracked().is_none());
        let first = click(&mut app, 0, true).unwrap();
        assert!(!first.selected);
        app.act(Action::TerminalMenu(first.id, "termCopySelectionAsHtml"))
            .unwrap();
        assert!(rx.try_recv().is_err());
        behavior("selectWord");
        let word = click(&mut app, 0, false).unwrap();
        assert_eq!(app.term_selected_text().as_deref(), Some("abcdef"));
        assert!(rx.try_recv().is_err());
        app.terminal_menu_at_cursor();
        let second = app.ui.tools.menu.get_untracked().unwrap();
        app.act(Action::TerminalMenu(word.id, "termCopySelection"))
            .unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(app.ui.tools.menu.get_untracked().unwrap().id, second.id);
        app.act(Action::TerminalMenu(second.id, "termCopySelectionAsHtml"))
            .unwrap();
        let (text, html) = rx.try_recv().unwrap();
        assert_eq!(text, "abcdef");
        assert!(html.unwrap().contains("abcdef"));
        behavior("copyPaste");
        assert!(click(&mut app, 0, false).is_none());
        assert_eq!(rx.try_recv().unwrap(), ("abcdef".into(), None));
        assert!(app.term_selected_text().is_none());
        behavior("selectWord");
        let right = click(&mut app, 1, false).unwrap();
        assert_eq!(app.term_selected_text().as_deref(), Some("uvwxyz"));
        app.cmd("leftTerm").unwrap();
        app.cmd("termSelectAll").unwrap();
        app.act(Action::TerminalMenu(right.id, "termCopySelection"))
            .unwrap();
        assert!(rx.try_recv().is_err() && app.bottom.clipboard.is_none());
        app.kill_term();
    }

    #[test]
    fn sapid_terminal_menu_fits_bottom_edge_and_emits_one_scoped_action() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(700, 420, 1.).unwrap();
        let app = create(&win, dir.path());
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let host = win.app();
        let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let named = |target: &str| {
            let tree = host.tree();
            let mut stack = tree.roots().to_vec();
            while let Some(id) = stack.pop() {
                let node = tree.node(id).unwrap();
                if node.descriptor.view().name.as_deref() == Some(target) {
                    return id;
                }
                stack.extend_from_slice(&node.children);
            }
            panic!("Missing {target}")
        };
        let show = |id| {
            set(
                app.ui.tools.menu,
                Some(TerminalMenu {
                    decoration: None,
                    tab: false,
                    editor: false,
                    initial: None,
                    sticky: false,
                    id,
                    session: 1,
                    point: (688., 396.),
                    selected: true,
                    exited: false,
                    split: false,
                    alternate: false,
                }),
            );
            settle();
        };
        show(1);
        let popup = named("Terminal actions");
        assert!(host.tree().layer_anchor_live(popup));
        let (tx, rx) = mpsc::channel();
        app.scope
            .request(Query::Bounds(popup), move |value| {
                if let Ok(QueryValue::Bounds(rect)) = value {
                    tx.send(rect).unwrap()
                }
            })
            .unwrap();
        settle();
        let rect = rx.try_recv().unwrap();
        assert!(
            rect.x >= 0.
                && rect.x + rect.width <= 701.
                && rect.y >= 0.
                && rect.y + rect.height <= 397.
                && rect.height > 190.,
            "{rect:?}"
        );
        host.dispatch(named("Copy Selection as HTML"), UiEvent::Activate)
            .unwrap();
        settle();
        show(2);
        host.dispatch(
            named("Terminal actions"),
            UiEvent::Dismiss(DismissReason::Escape),
        )
        .unwrap();
        settle();
        for (id, label) in [
            (3, "Scroll to Top"),
            (4, "Scroll to Bottom"),
            (5, "Toggle Size to Content Width"),
        ] {
            show(id);
            host.dispatch(named(label), UiEvent::Activate).unwrap();
            settle();
        }
        let events: Vec<_> = app
            .rx
            .try_iter()
            .filter_map(|m| match m {
                Message::Action(Action::TerminalMenu(id, cmd)) => Some((id, cmd)),
                _ => None,
            })
            .collect();
        assert_eq!(
            events,
            [
                (1, "termCopySelectionAsHtml"),
                (2, "dismiss"),
                (3, "termScrollToTop"),
                (4, "termScrollToBottom"),
                (5, "termSizeToContentWidth")
            ]
        );
    }
}
