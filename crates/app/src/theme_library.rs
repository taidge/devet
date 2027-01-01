//! Installed color themes are immutable per scan. Windows share parsed files,
//! but apply their own workspace and OS preferences to that snapshot.
use super::*;
use crate::terminal::theme::Themes;
use devet_config::theme::{
    Theme, configured_name,
    extensions::{Catalog, Entry, Source},
};
use devet_extensions::{Installed, Store};
use serde_json::{Map, Value};
use std::sync::OnceLock;

#[path = "icon_library.rs"]
mod icon_library;
#[path = "theme_monitor.rs"]
mod monitor;
pub(super) use monitor::Monitor;

#[derive(Default)]
struct Index {
    icons: icon_library::Cache<devet_config::theme::extensions::icons::IconTheme>,
    products: icon_library::Cache<devet_config::theme::extensions::product::ProductTheme>,
    roots: Vec<PathBuf>,
    catalog: Catalog,
    home: Option<PathBuf>,
    managed: Vec<Installed>,
    compiled: Vec<OnceLock<Result<Source, String>>>,
}

#[derive(Clone, Default)]
pub(super) struct Library(Arc<Index>);

impl Library {
    pub(super) fn installed(home: Option<PathBuf>) -> Self {
        // Only the launching user can select extension roots. Never scan
        // untrusted workspace trees as an implicit extension directory.
        let roots = if let Some(value) = std::env::var_os("DEVET_EXTENSIONS") {
            std::env::split_paths(&value)
                .filter(|p| p.is_absolute())
                .collect::<Vec<_>>()
        } else {
            let mut paths = Vec::new();
            if let Some(home) = std::env::home_dir() {
                for base in [".devet", ".rscode", ".vscode"] {
                    paths.push(home.join(base).join("extensions"));
                }
            }
            paths
        };
        Self::load(&roots, home.clone()).unwrap_or_else(|error| {
            eprintln!("Cannot read managed extensions: {error}");
            Self::snapshot(&roots, home, vec![])
        })
    }

    #[cfg(test)]
    pub(super) fn scan(roots: &[PathBuf]) -> Self {
        Self::snapshot(roots, None, vec![])
    }

    fn load(roots: &[PathBuf], home: Option<PathBuf>) -> Result<Self, String> {
        let packages = home
            .as_ref()
            .map(|p| Store::new(p.clone()).list())
            .transpose()?
            .unwrap_or_default();
        Ok(Self::snapshot(roots, home, packages))
    }

    fn snapshot(roots: &[PathBuf], home: Option<PathBuf>, managed: Vec<Installed>) -> Self {
        let mut catalog = Catalog::scan_with_managed(
            roots,
            managed.iter().map(|item| {
                (
                    item.manifest.id.as_str(),
                    item.enabled.then_some(item.directory.as_path()),
                )
            }),
        );
        catalog
            .products
            .sort_by_cached_key(|e| e.label.to_lowercase());
        catalog.icons.sort_by_cached_key(|e| e.label.to_lowercase());
        let compiled = catalog.entries.iter().map(|_| OnceLock::new()).collect();
        Self(Arc::new(Index {
            icons: Default::default(),
            products: Default::default(),
            roots: roots.to_vec(),
            catalog,
            home,
            managed,
            compiled,
        }))
    }

    pub(super) fn home(&self) -> Option<PathBuf> {
        self.0.home.clone()
    }

    pub(super) fn entries(&self) -> &[Entry] {
        &self.0.catalog.entries
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn position(&self, id: &str) -> Option<usize> {
        self.entries().iter().position(|entry| entry.id == id)
    }

    fn source(&self, index: usize) -> Result<&Source, String> {
        self.0.compiled[index]
            .get_or_init(|| self.entries()[index].compile())
            .as_ref()
            .map_err(Clone::clone)
    }

    // Recheck both the contributing package and the complete include graph.
    // Do not persist a choice whose label, file or precedence changed between
    // preview and click, even when a watcher notification is still pending.
    pub(super) fn validate(&self, id: &str) -> Result<(), String> {
        let changed = || format!("Color theme {id} changed. Select it again.");
        let i = self.position(id).ok_or_else(changed)?;
        let fresh = Self::load(&self.0.roots, self.0.home.clone())?;
        let j = fresh.position(id).ok_or_else(changed)?;
        if self.entries()[i] != fresh.entries()[j]
            || self.0.catalog.defaults != fresh.0.catalog.defaults
            || self.source(i)? != fresh.source(j)?
        {
            return Err(changed());
        }
        Ok(())
    }

    fn refresh(&self) -> Option<Self> {
        let next = Self::load(&self.0.roots, self.0.home.clone()).ok()?;
        let mut changed = self.0.catalog != next.0.catalog || self.0.managed != next.0.managed;
        // Recompile only themes already requested. A never-previewed theme
        // cannot invalidate an open editor or cancel a picker.
        for (index, cell) in self.0.compiled.iter().enumerate() {
            if let Some(prior) = cell.get()
                && let Some(i) = next.position(&self.entries()[index].id)
            {
                let fresh = next.0.compiled[i].get_or_init(|| next.entries()[i].compile());
                changed |= prior != fresh;
            }
        }
        changed |= self.refresh_icons(&next);
        changed.then_some(next)
    }

    fn theme(&self, effective: &Map<String, Value>) -> Result<Theme, String> {
        let source = configured_name(effective)
            .and_then(|id| self.position(id))
            .map(|i| {
                self.source(i)
                    .map_err(|e| format!("{} · {e}", self.entries()[i].label))
            })
            .transpose()?;
        Ok(Theme::compose(effective, Some(&self.0.catalog), source))
    }

    pub(super) fn terminal(&self, map: &Map<String, Value>) -> Result<Themes, String> {
        self.theme(map).map(|t| Themes::from_theme(map, &t))
    }
    pub(super) fn resolve(
        &self,
        effective: &Map<String, Value>,
    ) -> Result<(editor_options::Settings, Themes), String> {
        let theme = self.theme(effective)?;
        let terminal = Themes::from_theme(effective, &theme);
        Ok((
            editor_options::Settings::with_theme(effective, Arc::new(theme)),
            terminal,
        ))
    }
}

impl App {
    pub(super) fn extension_store(&self) -> Result<Store, String> {
        self.extension_home.clone().map(Store::new).ok_or_else(|| {
            "No extension home. Set DEVET_EXTENSION_HOME to an absolute local path.".into()
        })
    }
    pub(super) fn reload_extensions(&mut self) {
        match Library::load(&self.theme_library.0.roots, self.extension_home.clone()) {
            Ok(next) => {
                if next.0.home == self.theme_library.0.home
                    && next.0.managed == self.theme_library.0.managed
                    && next.0.catalog == self.theme_library.0.catalog
                {
                    return;
                }
                if self.theme_monitor.is_some() {
                    self.theme_monitor = Monitor::start(next.clone(), self.bus.clone());
                }
                self.replace_theme_library(next);
            }
            Err(error) => self.status(format!("Cannot refresh extensions · {error}")),
        }
    }

    // Desktop notifications can race a foreground install. Reject a stale
    // registry before a queued event can roll back the active package.
    pub(super) fn received_theme_library(&mut self, previous: Library, next: Library) {
        if self.theme_library.same(&previous) {
            self.replace_theme_library(next);
        }
    }
    pub(super) fn replace_theme_library(&mut self, next: Library) {
        if self.quit || next.same(&self.theme_library) {
            return;
        }
        self.dismiss_editor_theme();
        self.theme_library = next;
        self.reload_editor_settings();
    }
}

#[cfg(test)]
#[path = "theme_library_tests.rs"]
mod tests;
