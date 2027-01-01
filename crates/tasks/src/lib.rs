//! Explicitly planned executions. Parsing a workspace never runs a command.
use std::{collections::BTreeMap, path::PathBuf};
pub mod config;
pub mod debug;
pub mod lifecycle;
pub mod matcher;
pub mod restart;
pub mod runner;

/// Output boundaries for a background task. The reviewed plan keeps the
/// original patterns so that changes invalidate a pending launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Background {
    pub active_on_start: bool,
    pub begins: String,
    pub ends: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub label: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub matchers: Vec<String>,
    pub background: Option<Background>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub label: String,
    pub steps: Vec<Step>,
}
