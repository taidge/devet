//! Devet-specific launch policy and foreground tracking for Glitty sessions.
//! Model, PTY, parser, input and snapshots live exclusively in glitty-core.
pub use glitty_core::GridCursorShape as CursorShape;
use glitty_core::default_shell as shell;
pub use glitty_core::*;
use std::{path::Path, sync::mpsc::Receiver};

pub mod bell;
pub mod commands;
pub mod completion;
pub mod external;
pub mod guidance;
pub mod launch;
#[path = "foreground.rs"]
mod monitor;
pub mod profiles;
pub mod quick_fix;
pub mod settings;
pub mod shell_history;
pub mod theme;

/// Install the editor's process sampler without coupling the shared PTY to
/// the process explorer or retaining an application object in the grid.
pub struct Terminal(glitty_core::Terminal);

impl std::ops::Deref for Terminal {
    type Target = glitty_core::Terminal;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Terminal {
    pub fn spawn_with_options(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
        mut options: SpawnOptions,
    ) -> Result<Self, String> {
        // Preserve Devet's per-profile opt-out even when the variable is
        // explicitly removed in the child. Never change the parent environment.
        let disabled = options
            .profile
            .as_ref()
            .and_then(|p| {
                p.env.iter().find(|(k, _)| {
                    if cfg!(windows) {
                        k.eq_ignore_ascii_case("DEVET_SHELL_INTEGRATION")
                    } else {
                        k.as_str() == "DEVET_SHELL_INTEGRATION"
                    }
                })
            })
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| std::env::var("DEVET_SHELL_INTEGRATION").ok())
            .is_some_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "off" | "false" | "no"
                )
            });
        options.shell_integration &= !disabled;
        glitty_core::Terminal::spawn_monitored(
            root,
            rows,
            cols,
            notify,
            options,
            Some(monitor::Monitor::start),
        )
        .map(Self)
    }

    pub fn spawn(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::spawn_configured(root, rows, cols, notify, None, cfg!(test), true)
    }

    #[doc(hidden)]
    pub fn spawn_for_test(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::spawn_configured(root, rows, cols, notify, None, true, true)
    }

    pub fn spawn_profile(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
        profile: profiles::Profile,
        fixture: bool,
    ) -> Result<Self, String> {
        Self::spawn_configured(root, rows, cols, notify, Some(profile), fixture, true)
    }

    pub fn spawn_configured(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
        profile: Option<profiles::Profile>,
        fixture: bool,
        shell_integration: bool,
    ) -> Result<Self, String> {
        Self::spawn_with_options(
            root,
            rows,
            cols,
            notify,
            SpawnOptions {
                profile,
                fixture,
                shell_integration,
                ..Default::default()
            },
        )
    }

    pub fn close(self) -> Receiver<()> {
        self.0.close()
    }
}
