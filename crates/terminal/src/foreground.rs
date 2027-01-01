//! Shared worker for foreground name changes across all open terminals.
//! Only the PTY loop publishes events. A slow sample never stalls I/O,
//! outlives the session's Exit event, or changes the unread-output flag.
use super::Foreground;
use devet_processes::{Identity, terminal};
use glitty_core::foreground::{Monitor as Observer, Publisher};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU32, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_millis(450);
#[cfg(test)]
#[path = "foreground_tests.rs"]
mod tests;
static SAMPLER: Mutex<Weak<Sender<Entry>>> = Mutex::new(Weak::new());

struct Target {
    root: Identity,
    group: AtomicU32,
    notify: Box<dyn Fn(Foreground) + Send + Sync>,
}

struct Entry {
    target: Weak<Target>,
    last: Foreground,
}

pub(super) struct Monitor {
    // Disconnect the receiver as soon as the last live PTY goes away.
    _queue: Arc<Sender<Entry>>,
    _target: Arc<Target>,
}

impl Monitor {
    pub(super) fn start(pid: u32, publisher: Publisher) -> Option<Box<dyn Observer>> {
        let root = terminal::identify(pid)?;
        let target = Arc::new(Target {
            root,
            group: AtomicU32::new(0),
            notify: Box::new(move |state| publisher.publish(state)),
        });
        let mut global = SAMPLER.lock().ok()?;
        let queue = if let Some(q) = global.upgrade() {
            q
        } else {
            let (tx, rx) = mpsc::channel();
            thread::Builder::new()
                .name("devet-terminal-processes".into())
                .spawn(move || run(rx))
                .ok()?;
            let tx = Arc::new(tx);
            *global = Arc::downgrade(&tx);
            tx
        };
        queue
            .send(Entry {
                target: Arc::downgrade(&target),
                last: Default::default(),
            })
            .ok()?;
        Some(Box::new(Self {
            _queue: queue,
            _target: target,
        }))
    }
}

impl Observer for Monitor {
    fn group(&mut self, group: Option<u32>) {
        self._target
            .group
            .store(group.unwrap_or(0), Ordering::Release);
    }
}

impl Target {
    fn group(&self) -> Option<u32> {
        let pgid = self.group.load(Ordering::Acquire);
        (pgid != 0).then_some(pgid)
    }
}

fn run(rx: Receiver<Entry>) {
    let mut entries = Vec::new();
    let mut deadline = Instant::now() + INTERVAL;
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            match rx.recv_timeout(wait) {
                Ok(entry) => {
                    entries.push(entry);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        sample(&mut entries, |roots| {
            terminal::query(roots)
                .into_iter()
                .map(|item| {
                    item.map(|v| Foreground {
                        name: v.name,
                        pid: v.pid,
                        has_children: v.has_children,
                    })
                })
                .collect()
        });
        deadline = Instant::now() + INTERVAL;
    }
}

fn sample(
    entries: &mut Vec<Entry>,
    query: impl FnOnce(&[(Identity, Option<u32>)]) -> Vec<Option<Foreground>>,
) {
    let mut roots = Vec::with_capacity(entries.len());
    entries.retain(|entry| {
        let Some(target) = entry.target.upgrade() else {
            return false;
        };
        roots.push((target.root, target.group()));
        true
    });
    if roots.is_empty() {
        return;
    }
    let results = query(&roots);
    for ((entry, (_, group)), result) in entries.iter_mut().zip(roots).zip(results) {
        let Some(target) = entry.target.upgrade() else {
            continue;
        };
        if target.group() != group {
            continue;
        }
        let mut current = result.unwrap_or_default();
        current.name = current.name.as_deref().and_then(crate::clean_title);
        if entry.last != current {
            entry.last = current.clone();
            (target.notify)(current);
        }
    }
}
