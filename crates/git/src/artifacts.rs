//! One repository's branch and tag snapshots. Leaf IDs are full ref names.
use crate::{
    Branch,
    history::{RefKind, Reference},
};

#[path = "artifact_reader.rs"]
pub(crate) mod reader;
#[path = "artifact_tree.rs"]
mod tree;
pub use reader::read;
pub use tree::Tree;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub reference: Reference,
    pub branch: Option<Branch>,
    pub current: bool,
    pub timestamp: i64,
    pub tracking: String,
    pub subject: String,
}
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub entries: Vec<Artifact>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Row {
    pub id: String,
    pub kind: RefKind,
    pub depth: usize,
    pub label: String,
    pub detail: String,
    pub expanded: Option<bool>,
    pub current: bool,
    pub selected: bool,
    pub can_switch: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Movement {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
}
