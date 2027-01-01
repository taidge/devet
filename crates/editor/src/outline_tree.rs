//! Presentation-independent outline view. All indexes refer to document-order
//! symbols. Display order changes never rewrite parent links.
use crate::outline::Symbol;
use std::collections::HashSet;
#[path = "outline_find.rs"]
mod find;
#[path = "outline_order.rs"]
mod order;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Position,
    Name,
    Kind,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Badge {
    pub errors: usize,
    pub warnings: usize,
}
#[derive(Clone, Debug, Default)]
pub struct Tree {
    /// Pre-order with siblings sorted. Index into the source symbol list.
    pub order: Vec<usize>,
    /// All other fields are indexed by source symbol index.
    pub depth: Vec<usize>,
    pub branch: Vec<bool>,
    pub badges: Vec<Badge>,
    pub keys: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub sort: Sort,
    pub follow: bool,
    pub filter: bool,
    pub fuzzy: bool,
    pub open: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            sort: Sort::Position,
            follow: false,
            filter: true,
            fuzzy: true,
            open: false,
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct View {
    pub rows: Vec<usize>,
    /// Matches in display order. Empty query has no matches.
    pub matches: Vec<usize>,
    pub expanded: HashSet<usize>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    First,
    Last,
    PageUp,
    PageDown,
    Parent,
    Child,
    NextMatch,
    PrevMatch,
}
