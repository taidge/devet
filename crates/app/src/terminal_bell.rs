//! A bell belongs to a terminal generation and is independent of unread output.
use super::*;
use crate::terminal::bell::{Settings, Signal, SignalSettings};

#[derive(Default)]
pub(super) struct State {
    pub(super) settings: Settings,
    pub(super) wake: std::cell::Cell<Option<Instant>>,
    enabled_since: Option<Instant>,
    signals: SignalSettings,
    signals_since: Option<Instant>,
}

impl State {
    fn signal(&self, event: Option<Instant>) -> Option<Signal> {
        let at = event?;
        if self.signals_since.is_some_and(|start| at < start) {
            return None;
        }
        Some(
            self.signals
                .resolve(crate::app::accessibility::screen_reader()),
        )
    }

    fn receive(&self, tab: &mut Session, output: &mut signal_output::Output) -> bool {
        // Take the coalesced parser event once, whether Changed or the
        // previous visual bell's expiry reaches the workbench first. Never
        // replay the timestamp retained for a still-visible indicator.
        let event = tab.term.take_bell();
        let previous = tab.bell_since;
        let announcement = tab.announcement_since;
        if event.is_none() && previous.is_none() && announcement.is_none() {
            return false;
        }
        let now = Instant::now();
        if tab.exit.is_some()
            || self
                .announcement_deadline(announcement)
                .is_none_or(|t| t <= now)
        {
            tab.announcement_since = None;
        }
        tab.bell_since = if tab.exit.is_some() {
            None
        } else {
            if let Some(signal) = self.signal(event) {
                if signal.announcement {
                    tab.announcement_since = event;
                }
                output.emit(tab.id, signal);
            }
            self.live(event.or(previous), now)
        };
        previous != tab.bell_since || announcement != tab.announcement_since
    }

    // Live alerts need a finite lifetime independent of the visual setting.
    fn announcement_deadline(&self, since: Option<Instant>) -> Option<Instant> {
        let start = since?;
        if self.signals_since.is_some_and(|at| start < at) {
            return None;
        }
        start.checked_add(Duration::from_secs(2))
    }

    fn deadline(&self, since: Option<Instant>) -> Option<Instant> {
        let start = since?;
        if start < self.enabled_since? {
            return None;
        }
        start.checked_add(self.settings.duration)
    }

    fn live(&self, since: Option<Instant>, now: Instant) -> Option<Instant> {
        since.filter(|_| self.deadline(since).is_some_and(|at| at > now))
    }
}

impl App {
    pub(super) fn configure_terminal_signals(
        &mut self,
        settings: SignalSettings,
        new_workspace: bool,
    ) {
        if new_workspace || self.bottom.bell.signals != settings {
            self.bottom.signal_output.cancel(None);
            // Pending Changed events can predate permission to play sound.
            self.bottom.bell.signals_since = Some(Instant::now());
            self.bottom.bell.signals = settings;
            for tab in &mut self.bottom.tabs {
                tab.announcement_since = None;
            }
            self.sync_terminal_bells();
        }
    }

    pub(super) fn configure_terminal_bells(&mut self, settings: Settings) {
        let state = &mut self.bottom.bell;
        if state.settings == settings {
            return;
        }
        let now = Instant::now();
        // Never revive an expired bell when the duration is increased, even
        // if the corresponding timer message has not been dispatched yet.
        for tab in &mut self.bottom.tabs {
            tab.bell_since = state.live(tab.bell_since, now);
        }
        if settings.enabled != state.settings.enabled || state.settings.duration.is_zero() {
            state.enabled_since = settings.enabled.then_some(now);
        }
        state.settings = settings;
        for tab in &mut self.bottom.tabs {
            tab.bell_since = state.live(tab.bell_since, now);
        }
        self.sync_terminal_bells();
    }

    pub(super) fn receive_terminal_bell(&mut self, index: usize) {
        if self
            .bottom
            .bell
            .receive(&mut self.bottom.tabs[index], &mut self.bottom.signal_output)
        {
            self.sync_terminal_bells();
        }
    }

    pub(super) fn sync_terminal_bells(&self) {
        let state = &self.bottom.bell;
        let mut active = Vec::new();
        let mut announcements = Vec::new();
        let mut next = None;
        for tab in &self.bottom.tabs {
            if let Some(since) = tab.announcement_since
                && let Some(at) = state.announcement_deadline(Some(since))
            {
                announcements.push((tab.id, since));
                next = Some(next.map_or(at, |old: Instant| old.min(at)));
            }
            if let Some(at) = state.deadline(tab.bell_since) {
                active.push(tab.id);
                next = Some(next.map_or(at, |old: Instant| old.min(at)));
            }
        }
        set(self.ui.tools.bells, active);
        set(self.ui.terminal_announcements, announcements);
        if state.wake.replace(next) != next {
            self.schedule_terminal_timeout();
        }
    }

    pub(super) fn expire_terminal_bells(&mut self, at: Instant) {
        let state = &self.bottom.bell;
        if state.wake.get() != Some(at) {
            return;
        }
        let now = Instant::now();
        for tab in &mut self.bottom.tabs {
            if state.deadline(tab.bell_since).is_some_and(|t| t <= now)
                || state
                    .announcement_deadline(tab.announcement_since)
                    .is_some_and(|t| t <= now)
            {
                // A new BEL can be in the parser before its coalesced
                // Changed message. Consume it without a frame of flicker.
                state.receive(tab, &mut self.bottom.signal_output);
            }
        }
        self.sync_terminal_bells();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_follow_workspace_settings_but_not_visual_expiry_or_partial_saves() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let file = first.path().join(".vscode/settings.json");
        let other = second.path().join(".vscode/settings.json");
        std::fs::create_dir(file.parent().unwrap()).unwrap();
        std::fs::create_dir(other.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            r#"{
                "editor.accessibilitySupport": "off",
                "accessibility.signals.terminalBell": {"sound":"on","announcement":"on"},
                "accessibility.signalOptions.volume": 37,
                "terminal.integrated.enableVisualBell": true,
                "terminal.integrated.bellDuration": 0,
            }"#,
        )
        .unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, first.path());
        app.open_terminal_settings();
        let state = &app.bottom.bell;
        let start = state.signals_since.unwrap();
        let expected = Some(Signal {
            volume: Some(37.),
            announcement: true,
        });
        assert_eq!(state.signal(None), None);
        assert_eq!(state.signal(Some(start - Duration::from_millis(1))), None);
        assert_eq!(state.signal(Some(start)), expected);
        let now = Instant::now();
        assert_eq!(state.live(Some(now), now), None);
        assert_eq!(state.signal(Some(now)), expected);

        // A visual-only change or an incomplete save must not discard
        // a pending accessibility signal from the same configuration.
        app.configure_terminal_bells(Settings::default());
        app.reload_terminal_settings();
        assert_eq!(app.bottom.bell.signals_since, Some(start));
        std::fs::write(&file, "{").unwrap();
        app.reload_terminal_settings();
        assert_eq!(app.bottom.bell.signal(Some(start)), expected);

        std::fs::write(&other, "{").unwrap();
        app.root = second.path().to_owned();
        app.open_terminal_settings();
        assert_eq!(app.bottom.bell.signals, SignalSettings::default());
        assert!(!app.bottom.bell.settings.enabled);
        assert!(app.bottom.signal_output.recorded.is_empty());
    }

    #[test]
    fn bell_time_is_measured_from_parser_output_and_not_from_the_next_repaint() {
        let now = Instant::now();
        let start = now + Duration::from_millis(300);
        let state = State {
            enabled_since: Some(start),
            settings: Settings {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(state.live(Some(now), start), None);
        let deadline = start + Duration::from_secs(1);
        assert_eq!(state.deadline(Some(start)), Some(deadline));
        assert_eq!(
            state.live(Some(start), deadline - Duration::from_millis(1)),
            Some(start)
        );
        assert_eq!(state.live(Some(start), deadline), None);
        assert_eq!(
            state.live(Some(start), deadline + Duration::from_millis(1)),
            None
        );
        assert_eq!(state.live(Some(deadline), deadline), Some(deadline));
        assert_eq!(State::default().live(Some(start), start), None);
    }
}
