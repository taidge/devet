//! Workbench sound output. Only fixed, local cues cross the worker boundary.
use std::{
    sync::{Arc, Weak, mpsc},
    thread,
    time::{Duration, Instant},
};

mod platform;
#[cfg(any(windows, target_os = "linux", test))]
mod tone;

struct Cue {
    created: Instant,
    volume: f64,
    valid: Weak<()>,
}

/// One lazy, bounded worker per window. A burst of BELs must not queue a
/// long sequence of sounds, or stall the UI while an audio device opens.
#[derive(Default)]
pub struct BellPlayer {
    tx: Option<mpsc::SyncSender<Cue>>,
    current: Option<(u64, Arc<()>)>,
}

impl BellPlayer {
    pub fn ring(&mut self, session: u64, percent: f64) {
        self.submit(session, percent, platform::play);
    }

    /// Retire queued sound when its source disappears or settings change.
    pub fn retain(&mut self, live: impl FnOnce(u64) -> bool) {
        if self.current.as_ref().is_some_and(|(id, _)| !live(*id)) {
            self.current = None;
        }
    }

    fn submit(&mut self, session: u64, percent: f64, play: impl Fn(f64) + Send + 'static) {
        if !percent.is_finite() || percent <= 0. {
            return;
        }
        if self.tx.is_none() {
            let (tx, rx) = mpsc::sync_channel::<Cue>(1);
            if thread::Builder::new()
                .name("devet-bell".into())
                .spawn(move || {
                    for cue in rx {
                        if cue.valid.upgrade().is_some()
                            && cue.created.elapsed() < Duration::from_millis(250)
                        {
                            play(cue.volume);
                        }
                    }
                })
                .is_err()
            {
                return;
            }
            self.tx = Some(tx);
        }
        let valid = Arc::new(());
        let cue = Cue {
            created: Instant::now(),
            volume: percent.min(100.) / 100.,
            valid: Arc::downgrade(&valid),
        };
        match self.tx.as_ref().unwrap().try_send(cue) {
            Ok(()) => self.current = Some((session, valid)),
            Err(mpsc::TrySendError::Full(_)) => {}
            Err(mpsc::TrySendError::Disconnected(_)) => self.tx = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_device_never_blocks_the_caller_or_replays_retired_requests() {
        let mut player = BellPlayer::default();
        player.ring(1, 0.);
        player.ring(1, f64::NAN);
        assert!(player.tx.is_none());
        let (events, output) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let limit = Duration::from_secs(5);
        player.submit(1, 150., move |level| {
            events.send(level).unwrap();
            wait.recv_timeout(limit).unwrap();
        });
        assert_eq!(output.recv_timeout(limit).unwrap(), 1.);
        player.ring(2, 28.);
        for _ in 0..128 {
            player.ring(3, 20.);
        }
        assert_eq!(player.current.as_ref().unwrap().0, 2);
        player.retain(|id| id != 2);
        assert!(player.current.is_none());
        resume.send(()).unwrap();
        drop(player);
        assert_eq!(
            output.recv_timeout(limit),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
