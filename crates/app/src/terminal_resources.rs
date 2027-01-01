//! Shared Explorer, active-file and source control terminal dispatch.
use super::*;

use crate::terminal::external;

// Bind a review to both the original selection and the directories shown to
// the user. A renamed file or redirected folder must not retarget approval.
pub(super) struct Directories {
    resources: Vec<PathBuf>,
    pub(super) paths: Vec<PathBuf>,
    repository: Option<u64>,
}

impl Directories {
    fn resolve(resources: Vec<PathBuf>, repository: Option<u64>) -> Result<Self, String> {
        let paths = external::folders(resources.clone());
        if paths.is_empty() {
            let name = resources
                .first()
                .map_or_else(String::new, |p| folder_label(p));
            return Err(format!(
                "No accessible local folder for this terminal · {name}"
            ));
        }
        Ok(Self {
            resources,
            paths,
            repository,
        })
    }

    fn validate(&self, app: &App) -> Result<(), String> {
        if external::folders(self.resources.clone()) != self.paths {
            return Err("Terminal folders changed. Choose the resources again.".into());
        }
        if let Some(epoch) = self.repository {
            let root = &self.paths[0];
            if !app.terminal_repository_valid(epoch, root) {
                return Err("Repository list changed. Choose the repository again.".into());
            }
            crate::git::discovery::checked_root(root)?;
        }
        Ok(())
    }
}

pub(super) fn folder_label(path: &Path) -> String {
    // Keep native path separators while escaping line breaks and direction
    // controls which could change the apparent contents of a launch review.
    let mut shown = String::new();
    for ch in path.to_string_lossy().chars() {
        if ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            shown.extend(ch.escape_unicode());
        } else {
            shown.push(ch);
        }
    }
    shown
}

#[cfg(windows)]
const EXEC: &str = "terminal.external.windowsExec";
#[cfg(target_os = "macos")]
const EXEC: &str = "terminal.external.osxExec";
#[cfg(all(unix, not(target_os = "macos")))]
const EXEC: &str = "terminal.external.linuxExec";

impl App {
    pub(in crate::app) fn resource_terminal_command(
        &mut self,
        command: &str,
    ) -> Result<(), String> {
        match command {
            "workbench.action.terminal.openNativeConsole" => {
                self.open_resource_terminals(vec![self.root.clone()], false)
            }
            "openInIntegratedTerminal" | "openInTerminal" => {
                let mut paths = self.tree_context();
                if paths.is_empty() {
                    paths.push(
                        self.tabs
                            .current()
                            .and_then(|doc| doc.path.clone())
                            .unwrap_or_else(|| self.root.clone()),
                    );
                }
                self.open_resource_terminals(paths, command == "openInIntegratedTerminal")
            }
            "scm.openInIntegratedTerminal" | "scm.openInTerminal" => {
                let (epoch, root) = self
                    .terminal_repository()
                    .ok_or("Select a Git repository first")?;
                self.open_repository_terminal(
                    epoch,
                    root,
                    command == "scm.openInIntegratedTerminal",
                )
            }
            _ => Err("Unknown directory terminal command".into()),
        }
    }

    pub(in crate::app) fn open_resource_terminals(
        &mut self,
        resources: Vec<PathBuf>,
        integrated: bool,
    ) -> Result<(), String> {
        self.open_directories(Directories::resolve(resources, None)?, integrated)
    }

    pub(in crate::app) fn open_repository_terminal(
        &mut self,
        epoch: u64,
        root: PathBuf,
        integrated: bool,
    ) -> Result<(), String> {
        if !self.terminal_repository_valid(epoch, &root) {
            return Err("Repository list changed. Choose the repository again.".into());
        }
        let targets = Directories::resolve(vec![root.clone()], Some(epoch))?;
        if targets.paths != [root] {
            return Err("The repository folder changed. Refresh Source Control.".into());
        }
        self.open_directories(targets, integrated)
    }

    fn open_directories(&mut self, targets: Directories, integrated: bool) -> Result<(), String> {
        if self.review.is_some() || self.quit {
            return Err("Finish the current action before opening terminals.".into());
        }
        if !integrated {
            targets.validate(self)?;
            return self.start_external_terminals(targets.paths);
        }
        if let Some(profile) = self.default_terminal_profile()? {
            return self.request_profile_for(
                profile,
                false,
                profiles::Location::Panel,
                profiles::Origin::Resources(targets),
            );
        }
        self.launch_directory_terminals(targets, None)
    }

    pub(super) fn launch_directory_terminals(
        &mut self,
        targets: Directories,
        launch: Option<profiles::Approved>,
    ) -> Result<(), String> {
        targets.validate(self)?;
        let mut failures = Vec::new();
        let mut started = false;
        for cwd in targets.paths {
            match self.start_term(
                false,
                false,
                launch.clone(),
                profiles::Location::Panel,
                None,
                Some(&cwd),
            ) {
                Ok(()) => started = true,
                Err(error) => failures.push(format!("{} · {error}", folder_label(&cwd))),
            }
        }
        if started {
            self.panel_command("revealTerm")?;
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }

    // Executables are application settings. Never look up this key in the
    // workspace file or interpolate project variables in the program name.
    pub(in crate::app) fn external_terminal_program(&self) -> Result<Option<String>, String> {
        let Some(path) = &self.user_settings else {
            return Ok(None);
        };
        let settings = devet_config::settings::load_file(path)?;
        match settings.get(EXEC) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(s)) if s.is_empty() => Ok(None),
            Some(serde_json::Value::String(s)) if !s.chars().any(char::is_control) => {
                Ok(Some(s.clone()))
            }
            _ => Err(format!("Invalid {EXEC} in {}", path.display())),
        }
    }

    fn start_external_terminals(&mut self, paths: Vec<PathBuf>) -> Result<(), String> {
        let program = self.external_terminal_program()?;
        let bus = self.bus.clone();
        let root = self.root.clone();
        thread::Builder::new()
            .name("external-terminal".into())
            .spawn(move || {
                let count = paths.len();
                let errors: Vec<_> = paths
                    .iter()
                    .filter_map(|cwd| {
                        external::launch(program.clone(), cwd).err().map(|error| {
                            format!(
                                "Cannot open an external terminal in {} · {error}",
                                folder_label(cwd)
                            )
                        })
                    })
                    .collect();
                let result = if errors.is_empty() {
                    Ok(count)
                } else {
                    Err(errors.join("\n"))
                };
                bus.post(Message::ExternalTerminal(root, result));
            })
            .map_err(|e| format!("Cannot start the terminal launcher · {e}"))?;
        self.status("Opening external terminal…");
        Ok(())
    }
}
