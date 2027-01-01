//! Branch tracking and immutable comparison endpoints for the history graph.
use crate::history::Reference;

#[path = "tracking.rs"]
mod tracking;
pub use tracking::read;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Incoming,
    Outgoing,
}

impl Direction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Incoming => "Incoming Changes",
            Self::Outgoing => "Outgoing Changes",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tracking {
    Unborn,
    Detached,
    NoUpstream,
    Gone(String),
    Unrelated,
    Tracked(Snapshot),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub local: Reference,
    pub upstream: Reference,
    pub base: String,
    pub incoming: usize,
    pub outgoing: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub direction: Direction,
    pub base: String,
    pub target: Reference,
    pub count: usize,
}

impl Snapshot {
    pub fn comparison(&self, direction: Direction) -> Comparison {
        let (target, count) = match direction {
            Direction::Incoming => (&self.upstream, self.incoming),
            Direction::Outgoing => (&self.local, self.outgoing),
        };
        Comparison {
            direction,
            base: self.base.clone(),
            target: target.clone(),
            count,
        }
    }
}
