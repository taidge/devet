//! A command action belongs to one occurrence, even for identical commands.
use super::*;
use crate::terminal::links::View;
use crate::terminal::quick_fix::BufferQuickFix;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Hit {
    side: usize,
    pub(super) bulb: bool,
    pub view: View,
    pub row: usize,
}

#[derive(Default)]
pub(super) struct State {
    // Snapshot is owned only while the command's menu is open.
    menu: std::cell::RefCell<Option<Snapshot>>,
}

struct Snapshot {
    id: u64,
    hit: Hit,
    buffer: crate::terminal::Buffer,
    entry: crate::terminal::history::Entry,
    root: PathBuf,
    prompt: u64,
}

impl State {
    pub(super) fn clear(&self) {
        self.menu.take();
    }
}

impl App {
    /// Resolve the painted gutter before checking the live grid. Even an
    /// outdated glyph owns the press, so a stale right click cannot paste.
    pub(super) fn finished_command_at(&self, side: usize, point: (f64, f64)) -> Option<Hit> {
        let pane = self.ui.tools.panes.get(side)?;
        let outer = self.bottom.bounds[side];
        let grid = self.bottom.grid_bounds(side);
        let (x, y) = point;
        if !(outer.x..outer.x + outer.width).contains(&x)
            || !(grid.x..grid.x + 14.).contains(&x)
            || !(grid.y + 6. ..grid.y + grid.height).contains(&y)
            || (self.bottom.side() == side && self.bottom.selection.is_some())
            || self.over_terminal_sticky(side, point)
        {
            return None;
        }
        let offset = ((y - grid.y - 6.) / self.bottom.metrics.rh) as usize;
        let view = pane.link_view();
        let bulb = pane.quick_fix_row() == Some(offset);
        if view.alternate || offset >= view.rows || (!bulb && !pane.has_finished_command(offset)) {
            return None;
        }
        let tab = &self.bottom.tabs[self.visible_terminal_index(side)?];
        if !tab.decorations.gutter
            || !pane
                .title_tab
                .with_untracked(|t| t.as_ref().is_some_and(|(id, _)| *id == tab.id))
        {
            return None;
        }
        let state = tab.term.mouse_state();
        if tab.exit.is_none() && state.reporting() && state.offset == 0 {
            return None;
        }
        Some(Hit {
            side,
            bulb,
            view,
            row: if bulb {
                tab.last_fix_row()?
            } else {
                view.top.checked_add(offset)?
            },
        })
    }

    pub(super) fn open_finished_command(&mut self, point: (f64, f64), hit: Hit, context: bool) {
        let Some(tab) = self.bottom.current() else {
            return;
        };
        if self.review.is_some() || !tab.term.matches_command_view(hit.view) {
            return;
        }
        if hit.bulb {
            if let Err(error) = self.show_terminal_fixes(Some((hit.view, hit.row))) {
                self.status(error);
            }
            return;
        }
        let buffer = tab.term.source().capture();
        let prompt = tab.term.prompt_generation();
        if buffer.revision() != hit.view.revision || !tab.term.matches_command_view(hit.view) {
            return;
        }
        let Some(entry) = buffer.finished_command(hit.row) else {
            self.status("Command unavailable. Its text may be hidden, incomplete or too long.");
            return;
        };
        let flags = ui::DecorationMenu {
            fixes: tab.exit.is_none() && !buffer.quick_fixes(hit.row).is_empty(),
            context,
            output: entry.output.is_some(),
            rerun: tab.exit.is_none(),
        };
        self.present_terminal_menu(point, false, false, Some(flags), None);
        if let Some(menu) = self
            .ui
            .tools
            .menu
            .get_untracked()
            .filter(|m| m.decoration.is_some())
        {
            self.bottom.command_actions.menu.replace(Some(Snapshot {
                id: menu.id,
                hit,
                entry,
                buffer,
                root: self.root.clone(),
                prompt,
            }));
        }
    }

    pub(super) fn command_menu_current(&self, menu: &ui::TerminalMenu) -> bool {
        let snapshot = self.bottom.command_actions.menu.borrow();
        let Some(source) = snapshot.as_ref() else {
            return false;
        };
        let side = self.bottom.side();
        source.id == menu.id
            && self.root == source.root
            && self.review.is_none()
            && self.finished_command_at(side, menu.point) == Some(source.hit)
            && self
                .bottom
                .term()
                .is_some_and(|term| term.matches_command_view(source.hit.view))
    }

    pub(super) fn decoration_copy_data(
        &self,
        id: u64,
        kind: TerminalCopy,
    ) -> Result<(String, Option<String>), String> {
        let stale = "Terminal command changed. Open its menu again.";
        let menu = self.ui.tools.menu.get_untracked().ok_or(stale)?;
        if menu.id != id || menu.decoration.is_none() || !self.terminal_menu_current(&menu) {
            return Err(stale.into());
        }
        let mut data = self.bottom.command_actions.menu.borrow_mut();
        let snapshot = data.as_mut().ok_or(stale)?;
        history::output_data(
            &mut snapshot.buffer,
            &snapshot.entry,
            kind,
            self.bottom.metrics,
            self.ui.tools.panes[0].font(),
        )
    }

    pub(super) fn run_command_menu_action(
        &mut self,
        menu: ui::TerminalMenu,
        cmd: &'static str,
    ) -> Result<(), String> {
        if !menu.entries().iter().any(|(key, _, _)| *key == cmd) {
            self.close_terminal_menu();
            return Ok(());
        }
        let copy = match cmd {
            "terminal.copyCommand" => Some(TerminalCopy::Command),
            "terminal.copyCommandAndOutput" => Some(TerminalCopy::CommandAndOutput),
            "terminal.copyOutput" => Some(TerminalCopy::Output),
            "terminal.copyOutputAsHtml" => Some(TerminalCopy::OutputAsHtml),
            _ => None,
        };
        if let Some(kind) = copy {
            let content = self.decoration_copy_data(menu.id, kind);
            self.close_terminal_menu();
            self.focus(Focus::Terminal);
            let (text, html) = content?;
            self.bottom.write_clipboard(text, html)?;
            self.status("Copied from terminal command");
            return Ok(());
        }
        let snapshot = self.bottom.command_actions.menu.take();
        self.close_terminal_menu();
        match cmd {
            "termShowQuickFixes" => {
                if let Some(source) = snapshot {
                    self.show_terminal_fixes(Some((source.hit.view, source.hit.row)))?;
                }
            }
            "terminal.rerunCommand" => {
                if let Some(source) = snapshot {
                    self.review_finished_command(source.buffer, source.entry, source.prompt)?;
                }
            }
            "terminal.toggleVisibility" => {
                if self
                    .bottom
                    .current()
                    .is_some_and(|tab| tab.root != self.root)
                {
                    return Err("Switch to the terminal’s workspace to change its settings".into());
                }
                self.show_terminal_decorations()?;
            }
            "termRecentCommand" | "termRecentDirectory" => self.show_terminal_recent(cmd)?,
            "terminal.learnShellIntegration" => {
                self.focus(Focus::Terminal);
                let url = services::checked_web_url(
                    "https://code.visualstudio.com/docs/terminal/shell-integration",
                )?;
                services::open_browser(&url)?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[test]
#[ignore = "mounts the full workbench and starts a real PTY"]
fn command_gutter_menu_routes_the_painted_occurrence_through_sapid() {
    use crate::terminal::mouse::Button;
    use glory::render::Event as UiEvent;
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1100, 700, 1.).unwrap();
    let mut app = create(&win, tmp.path());
    let (tx, rx) = mpsc::channel();
    app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
        tx.send((text, html)).unwrap();
        Ok(())
    }));
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let host = win.app();
    let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let paint = |label: &str| {
        settle();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        if let Some(dir) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
            std::fs::File::create_new(PathBuf::from(dir).join(format!("command-{label}.rgba")))
                .unwrap()
                .write_all(raster.pixels())
                .unwrap();
        }
    };
    settle();
    app.cmd("showTerminal").unwrap();
    for _ in 0..3 {
        settle();
        app.term_bounds();
        settle();
        app.poll();
    }
    history_tests::wait_prompt(&mut app, 0);
    let bounds = app.bottom.bounds[0];
    assert!(bounds.width > 400. && bounds.height > 100., "{bounds:?}");
    let command = history_tests::run(&mut app, 0, "echo WORKBENCH_CHECK");
    let frame = app.bottom.term().unwrap().frame();
    let index = command.row - frame.top;
    let p = (
        bounds.x + 8.,
        bounds.y + 6. + (index as f64 + 0.5) * app.bottom.metrics.rh,
    );
    app.hover_terminal_guide(Some((0, p)));
    paint("hover");
    assert!(app.ui.tools.panes[0].command_tooltip().is_some());
    let open = |app: &mut App| {
        let capture = app
            .term_mouse_down(0, p, Button::Right, Modifiers::default())
            .unwrap();
        app.term_mouse_up(capture, p, Modifiers::default());
        assert!(
            app.ui
                .tools
                .menu
                .get_untracked()
                .unwrap()
                .decoration
                .is_some()
        );
        settle();
    };
    let choose = |app: &mut App, label: &str| {
        let node = {
            let tree = host.tree();
            let mut pending = tree.roots().to_vec();
            loop {
                let id = pending.pop().unwrap_or_else(|| panic!("Missing {label}"));
                let node = tree.node(id).unwrap();
                if node.descriptor.view().name.as_deref() == Some(label) {
                    break id;
                }
                pending.extend_from_slice(&node.children);
            }
        };
        assert!(app.terminal_menu_current(&app.ui.tools.menu.get_untracked().unwrap()));
        host.dispatch(node, UiEvent::Activate).unwrap();
        settle();
        app.poll();
        settle();
        assert!(app.ui.tools.menu.get_untracked().is_none());
    };
    open(&mut app);
    paint("menu");
    choose(&mut app, "Copy Output as HTML");
    let (text, html) = rx.try_recv().unwrap_or_else(|e| {
        panic!(
            "Expected HTML delivery, {e:?}, status {:?}",
            app.ui.status.get_untracked()
        )
    });
    assert_eq!(text, "WORKBENCH_CHECK");
    let html = html.unwrap();
    assert!(html.contains("WORKBENCH_CHECK") && !html.contains("echo "));
    assert!(rx.try_recv().is_err());
    assert!(app.bottom.clipboard.is_none());
    app.terminal_recent_limit(0);
    open(&mut app);
    choose(&mut app, "Rerun Command");
    paint("review");
    assert_eq!(app.ui.review.get_untracked(), "echo WORKBENCH_CHECK");
    assert_eq!(app.ui.choices.get_untracked()[app.choice].label, "Cancel");
    app.cmd("dismiss").unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    app.kill_term();
}
