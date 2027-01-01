//! Shared types for a workspace's visible repository groups.
use crate::{Change, Group, Status};
use std::{collections::BTreeMap, path::PathBuf};

#[path = "status_batch.rs"]
mod status_batch;
#[path = "visibility.rs"]
mod visibility;
pub use status_batch::read;
pub use visibility::Visibility;

pub type Batch = BTreeMap<PathBuf, Result<Status, String>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Only,
    Toggle,
    Range,
    Activate,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Entry {
    Repository {
        visible: bool,
        active: bool,
        expanded: bool,
    },
    Group(Group, bool),
    File(Change),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Row {
    pub root: PathBuf,
    pub entry: Entry,
    pub label: String,
    pub detail: String,
    pub count: usize,
    pub selected: bool,
}
