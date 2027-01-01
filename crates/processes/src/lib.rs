//! Process explorer data shared by the native workbench and debugger.
mod model;
pub mod ports;
mod system;
pub mod terminal;
pub use model::Model;
pub use system::{Sampler, verify};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub struct Identity {
    pub pid: u32,
    /// OS creation stamp. Zero means the process could not be identified reliably.
    pub started: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Process {
    pub id: Identity,
    pub parent: u32,
    pub name: String,
    /// Resident bytes.
    pub memory: Option<u64>,
    /// Tenths of a percent.
    pub cpu: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Sort {
    #[default]
    Name,
    Pid,
    Cpu,
    Memory,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Row {
    pub id: Identity,
    pub parent: u32,
    pub name: String,
    pub memory: Option<u64>,
    pub cpu: Option<u32>,
    pub depth: usize,
    pub branch: bool,
    pub collapsed: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct View {
    pub epoch: u64,
    pub rows: Vec<Row>,
    pub total: usize,
    pub status: String,
    pub busy: bool,
    pub own: bool,
    pub sort: Sort,
    pub can_attach: bool,
}
