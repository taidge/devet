//! Coverage imported from local LCOV records. Lines are one-based.
use std::{
    collections::BTreeMap,
    ops::{
        AddAssign,
        Bound::{Excluded, Unbounded},
    },
    path::PathBuf,
    sync::Arc,
};

mod parse;
mod polyglot;
#[cfg(test)]
mod tests;
mod tree;
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Line {
    pub hits: u64,
    pub branches: Count,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Count {
    pub covered: u64,
    pub total: u64,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Stats {
    pub lines: Count,
    pub functions: Count,
    pub branches: Count,
}
#[derive(Default, Debug)]
pub struct File {
    pub source_key: u64,
    pub lines: Arc<BTreeMap<usize, Line>>,
    pub stats: Stats,
    pub functions: Vec<Function>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub label: String,
    pub line: usize,
    pub end: Option<usize>,
    pub hits: u64,
    pub stats: Stats,
}
#[derive(Default, Debug)]
pub struct Report {
    pub files: BTreeMap<PathBuf, File>,
    pub stats: Stats,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Location,
    Name,
    Coverage,
}
#[derive(Clone, Debug)]
pub struct Row {
    pub path: PathBuf,
    pub label: String,
    pub depth: usize,
    pub line: Option<usize>,
    pub folder: bool,
    pub expandable: bool,
    pub stats: Stats,
}

impl Count {
    pub fn percent(self) -> f64 {
        if self.total == 0 {
            100.
        } else {
            100. * (self.covered.min(self.total) as f64 / self.total as f64)
        }
    }

    fn event(&mut self, hit: bool) {
        self.total += 1;
        self.covered += u64::from(hit);
    }
}

impl AddAssign for Count {
    fn add_assign(&mut self, rhs: Self) {
        self.total = self.total.saturating_add(rhs.total);
        self.covered = self.covered.saturating_add(rhs.covered);
    }
}

impl AddAssign for Stats {
    fn add_assign(&mut self, rhs: Self) {
        self.lines += rhs.lines;
        self.functions += rhs.functions;
        self.branches += rhs.branches;
    }
}

impl Stats {
    pub fn total(self) -> Count {
        let mut count = self.lines;
        count += self.functions;
        count += self.branches;
        count
    }
}

impl Line {
    pub fn missed(self) -> bool {
        self.hits == 0 || self.branches.covered < self.branches.total
    }
}

impl File {
    pub fn missed(&self, from: usize, next: bool) -> Option<usize> {
        let missed = |(&number, line): (&usize, &Line)| line.missed().then_some(number);
        if next {
            self.lines
                .range((Excluded(from), Unbounded))
                .chain(self.lines.range(..=from))
                .find_map(missed)
        } else {
            self.lines
                .range(..from)
                .rev()
                .chain(self.lines.range(from..).rev())
                .find_map(missed)
        }
    }
}
