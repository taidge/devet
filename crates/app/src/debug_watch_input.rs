//! Dispatch Watch actions against the active list and paused frame.
use super::watch_nav::Navigation;
use super::*;

impl App {
    pub(in crate::app) fn watch_visible(&self) -> bool {
        self.panel == "debugging"
            && self.ui.debug.watch_open()
            && self.ui.palette.with_untracked(String::is_empty)
            && !self.process_open()
    }

    pub(super) fn focus_watches(&mut self) -> Result<(), String> {
        if self.process_open() || !self.ui.palette.with_untracked(String::is_empty) {
            return Err("Close the current dialog before focusing Watch".into());
        }
        self.panel = "debugging";
        self.ui.debug.show_watches();
        self.layout();
        self.debug_sidebar();
        self.focus(Focus::Watch);
        let (root, child) = self.ui.debug.watch_selected().unwrap_or((0, None));
        self.ui.debug.reveal_watch(&self.scope, root, child);
        if self.debug.state.watches.is_empty() {
            self.status("Watch · Insert to add an expression");
        } else {
            self.status("Watch · Arrows to navigate · F2 to rename · Shift+F10 for actions");
        }
        Ok(())
    }

    pub(super) fn select_after_watch_removal(&self, index: usize) {
        if let Some(last) = self.debug.state.watches.len().checked_sub(1) {
            self.ui
                .debug
                .reveal_watch(&self.scope, index.min(last), None);
        }
    }

    pub(in crate::app) fn watch_input(&mut self, cmd: &str) -> Result<(), String> {
        if self.focus != Focus::Watch || !self.watch_visible() {
            return Err("Focus Watch first".into());
        }
        if cmd == "escape" {
            if !self.ui.debug.cancel_watch_drag() {
                self.focus(if self.diff_open() {
                    Focus::Diff
                } else {
                    Focus::Code
                });
            }
            return Ok(());
        }
        self.ui.debug.cancel_watch_drag();
        let selected = self.ui.debug.watch_selected();
        let s = &self.debug.state;
        let (session, version) = (s.session_id, s.watch_version);
        if session != self.debug.serial {
            return Err("Debug session changed".into());
        }
        match cmd {
            "add" => self.watch_action(session, version, String::new(), "add"),
            "menu" | "rename" | "remove" | "moveUp" | "moveDown" => {
                let (root, child) = selected.ok_or("Select a watch expression first")?;
                let w = s.watches.get(root).ok_or("Watch row changed")?;
                if cmd == "menu" {
                    let key = match child {
                        Some(i) => {
                            w.children
                                .get(i)
                                .filter(|_| w.node.expanded)
                                .ok_or("Watch row changed")?
                                .node
                                .key
                        }
                        None => w.node.key,
                    };
                    return self.watch_menu(session, s.paused_at(), version, root, key);
                }
                // Never fall back to editing a parent when a child has focus.
                if child.is_some() {
                    return Err("Select a root expression for this action".into());
                }
                let op = match cmd {
                    "rename" => "rename",
                    "remove" => "remove",
                    "moveUp" => "up",
                    "moveDown" => "down",
                    _ => unreachable!(),
                };
                self.watch_action(session, version, w.id.clone(), op)
            }
            _ => match watch_nav::navigate(s, selected, cmd)? {
                Navigation::Select(root, child) => {
                    self.ui.debug.reveal_watch(&self.scope, root, child);
                    Ok(())
                }
                Navigation::Act(target, key, action) => self.watch_tree(
                    session,
                    s.paused_at().ok_or("Pause the program first")?,
                    version,
                    target,
                    key,
                    action,
                ),
                Navigation::Stay => Ok(()),
            },
        }
    }

    pub(in crate::app) fn watch_drop(
        &mut self,
        session: u64,
        version: u64,
        source: &str,
        target: &str,
        after: bool,
    ) -> Result<(), String> {
        let s = &self.debug.state;
        if !self.watch_visible()
            || self.debug.serial != session
            || s.session_id != session
            || s.watch_version != version
        {
            return Err("Watch list changed. Drag the expression again.".into());
        }
        if self.debug.stopping || s.value_pending() || s.motion_pending || s.run_target.is_some() {
            return Err("Wait for the current debug operation to finish".into());
        }
        let Some(list) = watch_nav::reorder(&s.watches, source, target, after)? else {
            return Ok(());
        };
        let index = list
            .iter()
            .position(|w| w.id == source)
            .ok_or("Watch row changed")?;
        self.set_watches(list)?;
        self.focus(Focus::Watch);
        self.ui.debug.reveal_watch(&self.scope, index, None);
        self.status(format!("Watch moved to row {}", index + 1));
        Ok(())
    }

    // Use one timer per edge hover, with at most one outstanding wake-up.
    // Dropping the sender on cancel or session change releases the worker.
    pub(in crate::app) fn schedule_watch_scroll(&mut self) {
        if !self.watch_visible() || self.debug.watch_scroll.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.debug.watch_scroll = Some(tx);
        let serial = self.debug.serial;
        let bus = self.bus.clone();
        thread::spawn(move || {
            loop {
                thread::sleep(std::time::Duration::from_millis(80));
                bus.post(Message::WatchScrollDue(serial));
                if rx.recv().is_err() {
                    break;
                }
            }
        });
    }

    pub(in crate::app) fn watch_scroll_due(&mut self, serial: u64) {
        if serial != self.debug.serial {
            return;
        }
        if self.watch_visible()
            && self.ui.debug.tick_watch_drag()
            && let Some(tx) = &self.debug.watch_scroll
            && tx.send(()).is_ok()
        {
            return;
        }
        self.debug.watch_scroll = None;
    }
}
