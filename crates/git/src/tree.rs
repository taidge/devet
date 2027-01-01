//! Data exchanged between the change sorter, view state and native controls.
use super::{Change, Group};
use std::path::PathBuf;
#[path = "tree_rows.rs"]
mod tree_rows;
#[path = "tree_state.rs"]
mod tree_state;
pub use tree_rows::{build, build_history};
pub use tree_state::State;

pub const PAGE: usize = 150;
pub const GROUPS: [Group; 3] = [Group::Staged, Group::Changes, Group::Untracked];
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sort {
    #[default]
    Path,
    Name,
    Status,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Mode {
    pub tree: bool,
    pub compact: bool,
    pub sort: Sort,
}
impl Default for Mode {
    fn default() -> Self {
        Self {
            tree: false,
            compact: true,
            sort: Sort::Path,
        }
    }
}

/// Includes all descendants regardless of collapse state. File index is in Status.changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Folder {
        path: PathBuf,
        label: String,
        depth: usize,
        count: usize,
    },
    File {
        index: usize,
        depth: usize,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Entry {
    Folder {
        path: PathBuf,
        label: String,
        count: usize,
        collapsed: bool,
    },
    File(Change),
}
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Row {
    pub depth: usize,
    pub active: bool,
    pub entry: Entry,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Page {
    pub rows: Vec<Row>,
    pub total: usize,
    pub more: bool,
    pub collapsed: bool,
}
