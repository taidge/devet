//! A workbench timer shared by terminal indicators, OSC notices and local
//! scrollback animation after the corresponding PTY worker has exited.
use super::*;
use std::{
    cell::{Cell, OnceCell},
    sync::mpsc::RecvTimeoutError,
};

#[derive(Default)]
pub(super) struct Timer {
    next: Cell<Option<Instant>>,
    dispatching: Cell<bool>,
    tx: OnceCell<Option<mpsc::Sender<Option<Instant>>>>,
}

// One cancellable timer for the entire workbench, including inactive tabs.
// A new message may bring the earliest expiry forward or push it back.
fn timer(bus: Bus) -> Option<mpsc::Sender<Option<Instant>>> {
    let (tx, rx) = mpsc::channel::<Option<Instant>>();
    thread::Builder::new()
        .name("devet-terminal-timer".into())
        .spawn(move || {
            let mut wake = None::<Instant>;
            loop {
                wake = if let Some(at) = wake {
                    match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Ok(next) => next,
                        Err(RecvTimeoutError::Timeout) => {
                            bus.post(Message::TerminalTimeout(at));
                            None
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    let Ok(next) = rx.recv() else { break };
                    next
                };
            }
        })
        .ok()?;
    Some(tx)
}

impl App {
    pub(super) fn schedule_terminal_timeout(&self) {
        let timer_state = &self.bottom.timer;
        if timer_state.dispatching.get() {
            // Expiring bells and notices can both request rescheduling.
            // Publish a single deadline after all consumers have run.
            return;
        }
        let next = self
            .bottom
            .notices
            .deadline
            .get()
            .into_iter()
            .chain(self.bottom.bell.wake.get())
            .chain(
                self.bottom
                    .tabs
                    .iter()
                    .filter(|tab| tab.exit.is_some())
                    .filter_map(|tab| tab.term.history_scroll_deadline()),
            )
            .min();
        if timer_state.next.get() == next {
            return;
        }
        let sender = timer_state.tx.get_or_init(|| timer(self.bus.clone()));
        if sender.as_ref().is_some_and(|s| s.send(next).is_ok()) {
            timer_state.next.set(next);
        } else {
            timer_state.next.set(None);
            // Without a timer, complete the short easing curve immediately.
            // A failed wake must never lose local wheel input or leave a
            // pending animation intercepting the next touchpad gesture.
            for tab in &self.bottom.tabs {
                if tab.exit.is_some()
                    && let Some(at) = tab.term.history_scroll_deadline()
                {
                    tab.term.tick_history_scroll(at + Duration::from_secs(1));
                }
            }
            self.status("Terminal timer is unavailable");
        }
    }

    pub(in crate::app) fn terminal_timeout(&mut self, at: Instant) {
        if self.bottom.timer.next.get() != Some(at) {
            return;
        }
        self.bottom.timer.next.set(None);
        self.bottom.timer.dispatching.set(true);
        let now = Instant::now();
        // A late callback can cover more than one deadline. Use the current
        // tabs and let each retained terminal check its own animation clock.
        for tab in &self.bottom.tabs {
            if tab.exit.is_some() {
                tab.term.tick_history_scroll(now);
            }
        }
        if let Some(deadline) = self.bottom.bell.wake.get().filter(|&t| t <= now) {
            self.expire_terminal_bells(deadline);
        }
        if let Some(deadline) = self.bottom.notices.deadline.get().filter(|&t| t <= now) {
            self.expire_terminal_notices(deadline);
        }
        self.bottom.timer.dispatching.set(false);
        self.schedule_terminal_timeout();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_timer_follows_earliest_deadline_and_ignores_replaced_wakes() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        let (tx, rx) = mpsc::channel();
        app.bottom.timer.tx.set(Some(tx)).unwrap();
        let now = Instant::now();
        let first = now + Duration::from_secs(3);
        let notice = now + Duration::from_secs(5);
        let second = now + Duration::from_secs(9);
        app.bottom.notices.deadline.set(Some(notice));
        app.schedule_terminal_timeout();
        assert_eq!(rx.try_recv().unwrap(), Some(notice));
        app.bottom.bell.wake.set(Some(first));
        app.schedule_terminal_timeout();
        assert_eq!(rx.try_recv().unwrap(), Some(first));
        app.bottom.bell.wake.set(Some(second));
        app.schedule_terminal_timeout();
        assert_eq!(rx.try_recv().unwrap(), Some(notice));
        app.terminal_timeout(first);
        assert_eq!(app.bottom.timer.next.get(), Some(notice));
        assert!(rx.try_recv().is_err());
        app.bottom.notices.deadline.set(None);
        app.schedule_terminal_timeout();
        assert_eq!(rx.try_recv().unwrap(), Some(second));
        app.bottom.bell.wake.set(None);
        app.schedule_terminal_timeout();
        assert_eq!(rx.try_recv().unwrap(), None);
        app.terminal_timeout(second);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn equal_deadlines_expire_in_one_callback_without_an_extra_wakeup() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        let (tx, rx) = mpsc::channel();
        app.bottom.timer.tx.set(Some(tx)).unwrap();
        let now = Instant::now();
        app.bottom.notices.deadline.set(Some(now));
        app.bottom.bell.wake.set(Some(now));
        app.schedule_terminal_timeout();
        assert_eq!(rx.try_recv().unwrap(), Some(now));
        app.terminal_timeout(now);
        assert!(app.bottom.notices.deadline.get().is_none());
        assert!(app.bottom.bell.wake.get().is_none());
        assert!(app.bottom.timer.next.get().is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn early_callback_rearms_once_and_a_late_wake_drains_all_due_timers() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        let (tx, rx) = mpsc::channel();
        app.bottom.timer.tx.set(Some(tx)).unwrap();
        let future = Instant::now() + Duration::from_secs(60);
        app.bottom.bell.wake.set(Some(future));
        app.schedule_terminal_timeout();
        assert_eq!(rx.try_recv().unwrap(), Some(future));
        app.terminal_timeout(future);
        assert_eq!(app.bottom.bell.wake.get(), Some(future));
        assert_eq!(rx.try_recv().unwrap(), Some(future));

        let now = Instant::now();
        let earlier = now - Duration::from_millis(5);
        app.bottom.bell.wake.set(Some(earlier));
        app.bottom.notices.deadline.set(Some(now));
        app.schedule_terminal_timeout();
        assert_eq!(rx.try_recv().unwrap(), Some(earlier));
        app.terminal_timeout(future);
        assert_eq!(app.bottom.bell.wake.get(), Some(earlier));
        assert_eq!(app.bottom.notices.deadline.get(), Some(now));
        app.terminal_timeout(earlier);
        assert_eq!(app.bottom.bell.wake.get(), None);
        assert_eq!(app.bottom.notices.deadline.get(), None);
        assert_eq!(app.bottom.timer.next.get(), None);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    #[ignore = "uses split PTYs, retained scrollback and a replacement shell"]
    fn exited_split_wheels_share_wakes_and_retired_sessions_ignore_them() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = history_tests::split(&win, dir.path());
        let [left, right] = app.bottom.pair().unwrap();
        let output = if cfg!(windows) {
            "1..96 | ForEach-Object { Write-Output $_ }; exit 0\r"
        } else {
            "seq 1 96; exit 0\r"
        };
        for side in 0..2 {
            app.bottom
                .at(side)
                .unwrap()
                .write(output.as_bytes())
                .unwrap();
        }
        let limit = Instant::now() + Duration::from_secs(35);
        while app.bottom.tabs.iter().any(|t| t.exit.is_none()) {
            app.poll();
            assert!(Instant::now() < limit, "waiting for both shells to exit");
            thread::sleep(Duration::from_millis(15));
        }
        for tab in &app.bottom.tabs {
            assert!(tab.term.scroll_viewport().unwrap().history >= 64);
            tab.term.scroll(isize::MIN);
        }

        let wheel = |app: &mut App, side, delta, smooth| {
            app.apply_term_wheel(side, (20., 113.), delta, Default::default(), smooth);
        };
        let pending = |app: &App, side| app.bottom.at(side).unwrap().history_scroll_deadline();
        let offset = |app: &App, side| app.bottom.at(side).unwrap().mouse_state().offset;
        // Keep control over dispatch even when the test runner is slow.
        app.bottom.timer = Timer::default();
        let (tx, rx) = mpsc::channel();
        app.bottom.timer.tx.set(Some(tx)).unwrap();
        wheel(&mut app, 0, 25., true);
        let first = pending(&app, 0).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Some(first));
        wheel(&mut app, 1, 37., true);
        assert!(pending(&app, 1).unwrap() >= first);
        assert!(rx.try_recv().is_err());
        thread::sleep(Duration::from_millis(180));
        app.terminal_timeout(first + Duration::from_secs(1));
        assert_eq!([offset(&app, 0), offset(&app, 1)], [0, 0]);
        app.terminal_timeout(first);
        assert_eq!([offset(&app, 0), offset(&app, 1)], [25, 37]);
        assert_eq!(app.bottom.timer.next.get(), None);
        assert!(rx.try_recv().is_err());

        wheel(&mut app, 0, 14., true);
        let cancelled = pending(&app, 0).unwrap();
        wheel(&mut app, 0, -0.2, false);
        assert_eq!(pending(&app, 0), None);
        assert_eq!(app.bottom.timer.next.get(), None);
        let interrupted = offset(&app, 0);
        app.terminal_timeout(cancelled);
        assert_eq!(offset(&app, 0), interrupted);

        wheel(&mut app, 0, 6., true);
        wheel(&mut app, 1, 6., true);
        let hidden = app.bottom.timer.next.get().unwrap();
        app.panel_command("newTerm").unwrap();
        app.terminal_timeout(hidden);
        assert_eq!(app.bottom.timer.next.get(), None);
        assert!(
            app.bottom
                .tabs
                .iter()
                .all(|tab| tab.term.history_scroll_deadline().is_none())
        );
        app.panel_command(&format!("termSelect:{left}")).unwrap();
        wheel(&mut app, 0, 6., true);
        let replaced = app.bottom.timer.next.get().unwrap();
        app.panel_command("restartTerm").unwrap();
        app.terminal_timeout(replaced);
        assert_ne!(app.bottom.current().unwrap().id, left);
        assert_eq!(app.bottom.timer.next.get(), None);

        // A disconnected timer must finish a pending movement, not drop it.
        app.panel_command(&format!("termSelect:{right}")).unwrap();
        drop(rx);
        let before = offset(&app, 1);
        wheel(&mut app, 1, 6., true);
        assert_eq!(offset(&app, 1), before + 6);
        assert_eq!(pending(&app, 1), None);
        assert_eq!(app.bottom.timer.next.get(), None);

        app.bottom.timer = Timer::default();
        let (tx, _rx) = mpsc::channel();
        app.bottom.timer.tx.set(Some(tx)).unwrap();
        wheel(&mut app, 1, 7., true);
        let closed = app.bottom.timer.next.get().unwrap();
        app.panel_command("killTerm").unwrap();
        app.terminal_timeout(closed);
        assert!(!app.bottom.tabs.iter().any(|tab| tab.id == right));
        assert_eq!(app.bottom.timer.next.get(), None);
        app.kill_term();
    }
}
