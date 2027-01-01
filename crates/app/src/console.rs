//! Debug Console presentation shared by the panel and the dispatcher.
use crate::dap::ConsoleEntry;
use std::ops::Range;
#[path = "console_find.rs"]
mod find;
pub use find::search;
#[path = "console_filter.rs"]
mod filter;
#[path = "console_paint.rs"]
pub mod paint;
pub use filter::{filter_entries, source_label};
#[path = "console_suggest.rs"]
pub mod suggest;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SuggestRow {
    pub epoch: u64,
    pub index: usize,
    pub label: String,
    pub detail: String,
    pub history: bool,
    pub selected: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Category {
    #[default]
    All,
    Stdout,
    Stderr,
    Console,
    Repl,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Options {
    pub category: Category,
    pub case: bool,
    pub regex: bool,
    pub fuzzy: bool,
    pub source: bool,
    pub filter: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Row {
    pub entry: ConsoleEntry,
    /// UTF-8 byte ranges into entry.text
    pub highlights: Vec<Range<usize>>,
    pub current: Option<Range<usize>>,
    /// UTF-8 offsets into the visible file name. For fuzzy matches current
    /// spans the first to last hit, while highlights only paint matched runs.
    pub source_label: String,
    pub source_highlights: Vec<Range<usize>>,
    pub source_current: Option<Range<usize>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Results {
    pub rows: Vec<Row>,
    /// (entry id, offset). Text uses its original offsets, the source label
    /// starts at entry.text.len()+1. The source link is painted separately.
    pub hits: Vec<(u64, usize)>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct View {
    pub epoch: u64,
    pub rows: Vec<Row>,
    pub options: Options,
    pub message: String,
    pub error: bool,
    pub can_eval: bool,
    pub can_navigate: bool,
    pub follow: bool,
    pub older: bool,
    pub newer: bool,
}
