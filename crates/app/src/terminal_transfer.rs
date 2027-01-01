//! Move the session itself between workbenches on the UI thread. The PTY
//! workers keep one mailbox for their entire lifetime, including handoffs.
use super::*;
use std::sync::Mutex;

struct Owner {
    bus: Bus,
    id: u64,
    pending: Vec<Event>,
}

#[derive(Clone)]
pub(super) struct Events(Arc<Mutex<Owner>>);

impl Events {
    pub(super) fn new(bus: Bus, id: u64) -> Self {
        Self(Arc::new(Mutex::new(Owner {
            bus,
            id,
            pending: Vec::new(),
        })))
    }

    pub(super) fn push(&self, event: Event) {
        let wake = {
            let mut owner = self.0.lock().unwrap();
            let empty = owner.pending.is_empty();
            // Changed is a notification about shared state, not a chunk
            // of output. Keep at most one of each kind, including the last
            // foreground process and the final exit status.
            let kind = std::mem::discriminant(&event);
            owner
                .pending
                .retain(|old| std::mem::discriminant(old) != kind);
            owner.pending.push(event);
            empty.then(|| (owner.bus.clone(), owner.id))
        };
        if let Some((bus, id)) = wake {
            bus.post(Message::Term(id, Event::Changed));
        }
    }

    pub(super) fn take(&self) -> Vec<Event> {
        std::mem::take(&mut self.0.lock().unwrap().pending)
    }

    fn redirect(&self, bus: &Bus, id: u64) {
        let pending = {
            let mut owner = self.0.lock().unwrap();
            owner.bus = bus.clone();
            owner.id = id;
            !owner.pending.is_empty()
        };
        // A wake already queued to the old window may never be read. If the
        // worker raced this handoff, one of these two paths always wakes us.
        if pending {
            bus.post(Message::Term(id, Event::Changed));
        }
    }
}

impl App {
    pub(in crate::app) fn window_terminal_id(&self) -> Option<u64> {
        self.bottom.current().map(|tab| tab.id)
    }

    pub(in crate::app) fn window_terminal_root(&self, id: u64) -> Option<PathBuf> {
        self.bottom
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| tab.root.clone())
    }

    pub(in crate::app) fn transfer_terminal(
        &mut self,
        dest: &mut App,
        id: u64,
        editor: bool,
    ) -> Result<u64, String> {
        // Validate before changing either workbench. A delayed command still
        // awaiting the first prompt belongs to its original document/window.
        if dest.auxiliary != editor {
            return Err("The terminal destination has changed".into());
        }
        let index = self
            .bottom
            .tabs
            .iter()
            .position(|tab| tab.id == id)
            .ok_or("The selected terminal is no longer available")?;
        if self.bottom.tabs[index].pending_run.is_some() {
            return Err("Wait for the pending terminal command before moving this session".into());
        }
        let new_id = self
            .bottom
            .serial
            .max(dest.bottom.serial)
            .max(id)
            .checked_add(1)
            .ok_or("No terminal session IDs left")?;
        let active = index == self.bottom.active;
        let refocus = active && matches!(self.focus, Focus::Terminal | Focus::TermFind);
        self.drain_terminal_activity();
        self.close_terminal_menu();
        if active {
            self.hide_term_suggest();
            self.dismiss_terminal_profiles();
            self.dismiss_terminal_send();
            self.dismiss_terminal_history();
            self.dismiss_terminal_appearance();
            self.clear_terminal_hint();
        }
        let mut session = self.bottom.detach_session(index);
        self.bottom.serial = new_id;
        dest.bottom.serial = new_id;

        // Preserve the program, grid, scrollback, directory and tab metadata.
        // Gesture, flash and find callbacks carry the old session generation.
        session.id = new_id;
        session.in_editor = editor;
        session.side_editor = false;
        session.mouse = Default::default();
        session.zoom_remainder = 0.;
        session.flash = None;
        session.find.window_changed();
        session.notices = Default::default();
        session.term.cancel_smooth_scroll();
        session.term.set_palette(dest.bottom.themes.at(editor));
        session
            .term
            .enable_notifications(dest.bottom.notices.enabled && session.root == dest.root);
        if session.root == dest.root {
            dest.bottom.preserve_saved = false;
        }
        session.events.redirect(&dest.bus, new_id);
        dest.bottom.tabs.push(session);
        dest.bottom.select(dest.bottom.tabs.len() - 1);

        if !self.any_terminal_visible() {
            self.clear_grids();
            if self
                .ui
                .tools
                .panel_kind
                .with_untracked(|kind| kind == "terminal")
            {
                set(self.ui.tools.panel_kind, String::new());
            }
        }
        self.terminal_tabs();
        self.sync_term_find();
        if refocus {
            let focus = if !self.active_terminal_visible() {
                Focus::Code
            } else if self.ui.tools.find.open.get_untracked() {
                Focus::TermFind
            } else {
                Focus::Terminal
            };
            self.focus(focus);
        }
        self.term_bounds();
        self.term_frame();
        self.render(false);

        // The selected tab already exists, so reveal cannot request a new
        // launch. Do not report an ownership failure after a completed move.
        if let Err(error) = dest.panel_command("revealTerm") {
            dest.status(error);
        }
        Ok(new_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bus() -> (Bus, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        (
            Bus {
                tx,
                wake: Default::default(),
            },
            rx,
        )
    }

    #[test]
    fn queued_exit_survives_multiple_moves_and_immediate_source_drop() {
        let (old, first) = bus();
        let (middle, second) = bus();
        let (new, last) = bus();
        let events = Events::new(old, 6);
        let notify = events.clone();
        for _ in 0..256 {
            notify.push(Event::Changed);
        }
        assert!(matches!(
            first.try_recv(),
            Ok(Message::Term(6, Event::Changed))
        ));
        assert!(first.try_recv().is_err());
        drop(first);
        events.redirect(&middle, 7);
        notify.push(Event::AutoRepliesStopped);
        notify.push(Event::Exit("exit 7".into()));
        drop(second);
        events.redirect(&new, 8);
        assert!(matches!(
            last.try_recv(),
            Ok(Message::Term(8, Event::Changed))
        ));
        let pending = events.take();
        assert!(matches!(
            pending.as_slice(),
            [Event::Changed, Event::AutoRepliesStopped, Event::Exit(message)] if message == "exit 7"
        ));
        assert!(events.take().is_empty());
        assert!(last.try_recv().is_err());
    }

    #[test]
    fn after_drain_only_the_new_owner_receives_future_events() {
        let (src, first) = bus();
        let (dest, last) = bus();
        let events = Events::new(src, 1);
        events.push(Event::Changed);
        assert!(first.try_recv().is_ok());
        assert_eq!(events.take().len(), 1);
        events.redirect(&dest, 9);
        assert!(last.try_recv().is_err());
        events.push(Event::Changed);
        events.push(Event::Exit("closed".into()));
        assert!(first.try_recv().is_err());
        assert!(matches!(
            last.try_recv(),
            Ok(Message::Term(9, Event::Changed))
        ));
        assert!(matches!(
            events.take().as_slice(),
            [Event::Changed, Event::Exit(_)]
        ));
        assert!(last.try_recv().is_err());
    }
}
