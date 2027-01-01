//! Local extension packages. No JavaScript entry points are executed.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod store;
mod vsix;
pub use store::Store;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    /// Lowercase publisher.name, independent of localization.
    pub id: String,
    pub version: String,
    pub display_name: String,
    pub description: String,
    pub themes: Vec<String>,
    pub icon_themes: Vec<String>,
    pub product_icon_themes: Vec<String>,
    pub has_code: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Installed {
    pub manifest: Manifest,
    pub enabled: bool,
    pub directory: PathBuf,
    pub generation: String,
}

/// Read the display metadata without installing the package.
pub fn inspect(path: &Path) -> Result<Manifest, String> {
    vsix::inspect(path)
}
