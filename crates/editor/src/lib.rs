//! Rust text model, editing commands and syntax support, independent of the UI.
pub mod brackets;
pub mod debug_values;
pub mod folding;
pub mod ghost;
pub mod kernel;
pub mod links;
pub mod merge_buffer;
pub mod merge_inline;
pub mod merge_preview;
pub mod model;
pub mod outline;
pub mod outline_tree;
pub mod sticky;
pub mod syntax;
mod syntax_cache;
pub use syntax_cache::LineSyntax;
