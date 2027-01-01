use crate::terminal::bell::Signal;

#[derive(Default)]
pub(super) struct Output {
    player: devet_signals::BellPlayer,
    #[cfg(test)]
    pub(super) recorded: Vec<(u64, Signal)>,
}

impl Output {
    pub(super) fn cancel(&mut self, session: Option<u64>) {
        self.player
            .retain(|id| session.is_some_and(|retired| id != retired));
    }

    pub(super) fn emit(&mut self, session: u64, signal: Signal) {
        if signal == Signal::default() {
            return;
        }
        #[cfg(test)]
        self.recorded.push((session, signal));
        #[cfg(not(test))]
        if let Some(volume) = signal.volume {
            self.player.ring(session, volume);
        }
    }
}
