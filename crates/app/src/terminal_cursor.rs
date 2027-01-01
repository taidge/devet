//! A single one-shot timer per workbench. A new cursor invalidates any queued
//! tick, and a stalled UI can never accumulate a backlog of missed phases.
use super::*;
use crate::terminal::settings::InteractionSettings;
use crate::terminal::{CursorShape, CursorStyle, Frame, Interaction};
use std::cell::{Cell, OnceCell};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

const INTERVAL: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Target {
    session: u64,
    side: usize,
    position: (usize, usize),
    style: CursorStyle,
    alternate: bool,
}

impl Target {
    pub(super) fn new(session: u64, side: usize, frame: &Frame) -> Option<Self> {
        let style = frame.cursor_style;
        if !style.blinking || style.shape == CursorShape::Hidden {
            return None;
        }
        Some(Self {
            session,
            side,
            position: frame.cursor?,
            style,
            alternate: frame.alternate,
        })
    }
}

fn timer(bus: Bus, interval: Duration) -> Option<mpsc::Sender<Option<u64>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("terminal-cursor".into())
        .spawn(move || {
            let mut pending = None;
            loop {
                pending = if let Some(token) = pending {
                    match rx.recv_timeout(interval) {
                        Ok(request) => request,
                        Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            bus.post(Message::TermBlink(token));
                            None
                        }
                    }
                } else {
                    let Ok(request) = rx.recv() else { break };
                    request
                };
            }
        })
        .ok()?;
    Some(tx)
}

#[derive(Default)]
pub(super) struct State {
    blurred: Cell<bool>,
    target: Cell<Option<Target>>,
    hidden: Cell<bool>,
    generation: Cell<u64>,
    timer: OnceCell<Option<mpsc::Sender<Option<u64>>>>,
}

impl State {
    pub(super) fn stop(&self) {
        if self.target.take().is_some() {
            self.hidden.set(false);
            if let Some(Some(tx)) = self.timer.get() {
                let _ = tx.send(None);
            }
        }
    }

    fn arm(&self, bus: &Bus) {
        let token = self.generation.get().wrapping_add(1);
        self.generation.set(token);
        let timer = self.timer.get_or_init(|| timer(bus.clone(), INTERVAL));
        if timer
            .as_ref()
            .is_none_or(|tx| tx.send(Some(token)).is_err())
        {
            // Retain a steady, visible cursor if the host cannot start a timer.
            self.hidden.set(false);
        }
    }

    fn track(&self, target: Option<Target>, bus: &Bus) {
        if self.target.get() == target {
            return;
        }
        if target.is_none() {
            self.stop();
            return;
        }
        self.target.set(target);
        self.hidden.set(false);
        self.arm(bus);
    }

    fn tick(&self, token: u64, bus: &Bus) -> Option<(usize, bool)> {
        let target = self.target.get()?;
        if token != self.generation.get() {
            return None;
        }
        self.hidden.set(!self.hidden.get());
        self.arm(bus);
        Some((target.side, !self.hidden.get()))
    }
}

impl App {
    pub(super) fn configure_terminal_interaction(
        &self,
        settings: &serde_json::Map<String, serde_json::Value>,
    ) {
        let options = Interaction::from_settings(settings);
        let mut repaint = false;
        for tab in &self.bottom.tabs {
            if tab.root == self.root {
                repaint |= tab.term.set_interaction(options.clone());
            }
        }
        if repaint {
            self.term_frame();
        }
    }

    pub(in crate::app) fn terminal_window_focus(&self, focused: bool) {
        let blurred = !focused;
        if self.bottom.cursor.blurred.replace(blurred) != blurred && !self.bottom.tabs.is_empty() {
            self.term_frame();
        }
    }

    pub(super) fn terminal_window_focused(&self) -> bool {
        !self.bottom.cursor.blurred.get()
    }

    pub(super) fn terminal_has_focus(&self) -> bool {
        self.focus == Focus::Terminal && !self.bottom.cursor.blurred.get()
    }

    pub(super) fn sync_terminal_blink(&self, target: Option<Target>) {
        let state = &self.bottom.cursor;
        state.track(target, &self.bus);
        for (side, pane) in self.ui.tools.panes.into_iter().enumerate() {
            pane.set_cursor_phase(!state.hidden.get() || target.is_none_or(|t| t.side != side));
        }
    }

    pub(in crate::app) fn terminal_blink(&self, token: u64) -> bool {
        let state = &self.bottom.cursor;
        let Some(target) = state.target.get() else {
            return false;
        };
        if !self.terminal_has_focus()
            || !self.active_terminal_visible()
            || self.bottom.selection.is_some()
            || self
                .bottom
                .current()
                .is_none_or(|tab| tab.id != target.session || tab.exit.is_some())
            || self.bottom.side() != target.side
        {
            state.stop();
            return false;
        }
        let Some((side, visible)) = state.tick(token, &self.bus) else {
            return false;
        };
        self.ui.tools.panes[side].set_cursor_phase(visible);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel() -> (Bus, mpsc::Receiver<Message>) {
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
    fn cursor_blink_only_arms_on_demand_and_ticks_once_until_acknowledged() {
        let (bus, rx) = channel();
        let timer = timer(bus, Duration::from_millis(12)).unwrap();
        timer.send(Some(42)).unwrap();
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(3)),
            Ok(Message::TermBlink(42))
        ));
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(50)),
            Err(RecvTimeoutError::Timeout)
        ));
        drop(timer);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(3)),
            Err(RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn cursor_blink_ignores_duplicate_and_late_ticks_across_moves_splits_and_restarts() {
        let (bus, _rx) = channel();
        let state = State::default();
        let mut frame = Frame {
            cursor: Some((0, 3)),
            ..Default::default()
        };
        state.track(Target::new(1, 0, &frame), &bus);
        assert!(state.timer.get().is_none());
        frame.cursor_style.blinking = true;
        let first = Target::new(1, 0, &frame);
        state.track(first, &bus);
        let token = state.generation.get();
        assert_eq!(state.tick(token, &bus), Some((0, false)));
        assert_eq!(state.tick(token, &bus), None);
        state.track(first, &bus);
        assert!(state.hidden.get());
        frame.cursor = Some((0, 4));
        for next in [
            Target::new(1, 0, &frame),
            Target::new(2, 1, &frame),
            Target::new(3, 1, &frame),
        ] {
            let stale = state.generation.get();
            state.track(next, &bus);
            assert_eq!(state.tick(stale, &bus), None);
            assert!(!state.hidden.get());
            let side = next.unwrap().side;
            assert_eq!(
                state.tick(state.generation.get(), &bus),
                Some((side, false))
            );
            assert_eq!(state.tick(state.generation.get(), &bus), Some((side, true)));
        }
        let pending = state.generation.get();
        frame.cursor = None;
        state.track(Target::new(3, 1, &frame), &bus);
        assert_eq!(state.tick(pending, &bus), None);
        assert!(!state.hidden.get());
    }
}
