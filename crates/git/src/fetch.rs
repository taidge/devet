//! Fetches are scoped to one worktree. A network operation can only propose
//! removing stale tracking refs. Deletion requires a second reviewed plan.
use crate::RemoteSpec;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[path = "fetch_worker.rs"]
mod worker;
pub(super) use worker::{Branch, branch_tip, configuration, fetch_command};
pub use worker::{Plan, execute, prepare};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    All,
    Prune(RemoteSpec),
    /// Fetch a single branch into its own remote-tracking ref.
    Branch(RemoteSpec),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind {
    Fetched,
    Skipped,
    Failed,
    Cancelled,
    Pruned,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub remote: String,
    pub kind: ResultKind,
    pub detail: String,
}

#[derive(Default)]
pub struct Report {
    pub entries: Vec<Entry>,
    pub prune: Option<Plan>,
    /// Exact, fully qualified refs successfully removed in the local transaction.
    pub removed: Vec<String>,
}

#[derive(Clone, Default)]
pub struct Control {
    stop: Arc<AtomicBool>,
    notify: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

impl Control {
    pub fn new(notify: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self {
            notify: Some(Arc::new(notify)),
            ..Self::default()
        }
    }

    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub fn progress(&self, message: String) {
        if let Some(notify) = &self.notify {
            notify(message);
        }
    }
}
