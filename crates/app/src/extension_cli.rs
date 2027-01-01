//! Extension management runs without initializing Glory, a shell or a workspace.
use devet_extensions::{Installed, Store};
use std::{ffi::OsString, io::Write, path::PathBuf};

enum Op {
    List,
    Inspect(PathBuf),
    Install(PathBuf),
    Locate(String),
    Enable(String, bool),
    Remove(String),
}
#[derive(Default)]
pub(crate) struct Request {
    pub paths: Vec<OsString>,
    pub home: Option<PathBuf>,
    commands: Vec<Op>,
    force: bool,
    versions: bool,
    json: bool,
}
fn default_home() -> Result<Option<PathBuf>, String> {
    match std::env::var_os("DEVET_EXTENSION_HOME").map(PathBuf::from) {
        Some(p) if !p.is_absolute() => Err("DEVET_EXTENSION_HOME must be an absolute path".into()),
        Some(p) => Ok(Some(p)),
        None => Ok(std::env::home_dir().map(|h| h.join(".devet").join("managed-extensions"))),
    }
}

impl Request {
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let mut result = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                result.paths.extend(args);
                break;
            }
            if !result.paths.is_empty() {
                result.paths.push(arg);
                continue;
            }
            let Some(text) = arg.to_str() else {
                result.paths.push(arg);
                continue;
            };
            let (key, inline) = text
                .split_once('=')
                .map_or((text, None), |(key, v)| (key, Some(v)));
            let mut value = || {
                inline
                    .map(OsString::from)
                    .or_else(|| args.next())
                    .filter(|s| !s.is_empty() && !s.to_string_lossy().starts_with("--"))
                    .ok_or_else(|| format!("Missing value for {key}"))
            };
            let id = |s: OsString| {
                s.into_string()
                    .map_err(|_| "Invalid extension identifier".to_owned())
            };
            let op = match key {
                "--extensions-dir" => {
                    if result.home.is_some() {
                        return Err("Duplicate --extensions-dir".into());
                    }
                    let path = PathBuf::from(value()?);
                    result.home = Some(std::path::absolute(path).map_err(|e| e.to_string())?);
                    continue;
                }
                "--show-versions" if inline.is_none() => {
                    result.versions = true;
                    continue;
                }
                "--force" if inline.is_none() => {
                    result.force = true;
                    continue;
                }
                "--json" if inline.is_none() => {
                    result.json = true;
                    continue;
                }
                "--list-extensions" if inline.is_none() => Op::List,
                "--install-extension" => Op::Install(PathBuf::from(value()?)),
                "--inspect-extension" => Op::Inspect(PathBuf::from(value()?)),
                "--locate-extension" => Op::Locate(id(value()?)?),
                "--enable-extension" => Op::Enable(id(value()?)?, true),
                "--disable-extension" => Op::Enable(id(value()?)?, false),
                "--uninstall-extension" => Op::Remove(id(value()?)?),
                _ if text.starts_with("--") => {
                    return Err(format!(
                        "Unknown option {text}. Use -- before a file named like an option."
                    ));
                }
                _ => {
                    result.paths.push(arg);
                    continue;
                }
            };
            result.commands.push(op);
        }
        if !result.commands.is_empty() && !result.paths.is_empty() {
            return Err("Use a separate invocation to open files or folders".into());
        }
        if result.versions && !result.commands.iter().any(|op| matches!(op, Op::List)) {
            return Err("Use --show-versions with --list-extensions".into());
        }
        if result.force
            && !result
                .commands
                .iter()
                .any(|op| matches!(op, Op::Install(_)))
        {
            return Err("Use --force with --install-extension to allow a downgrade".into());
        }
        if result.json && !matches!(result.commands.as_slice(), [Op::List] | [Op::Inspect(_)]) {
            return Err("Use --json with a single --list-extensions or --inspect-extension".into());
        }
        if result.home.is_none() {
            result.home = default_home()?;
        }
        Ok(result)
    }

    pub fn execute(&self, out: &mut impl Write) -> Result<bool, String> {
        if self.commands.is_empty() {
            return Ok(false);
        }
        let store = self.home.clone().map(Store::new);
        let mut errors = Vec::new();
        for command in &self.commands {
            match self.run(command, store.as_ref()) {
                Ok(lines) => {
                    for line in lines {
                        writeln!(out, "{line}").map_err(|e| e.to_string())?;
                    }
                }
                Err(error) => errors.push(error),
            }
        }
        if errors.is_empty() {
            Ok(true)
        } else {
            Err(errors.join("\n"))
        }
    }

    fn run(&self, command: &Op, store: Option<&Store>) -> Result<Vec<String>, String> {
        if let Op::Inspect(path) = command {
            let manifest = devet_extensions::inspect(path)?;
            return Ok(vec![if self.json {
                serde_json::to_string(&manifest).map_err(|e| e.to_string())?
            } else {
                format!(
                    "{}@{} · {} · {} color theme(s) · {} file icon theme(s) · {} product icon theme(s){}",
                    manifest.id,
                    manifest.version,
                    manifest.display_name,
                    manifest.themes.len(),
                    manifest.icon_themes.len(),
                    manifest.product_icon_themes.len(),
                    if manifest.has_code {
                        " · code will not run"
                    } else {
                        ""
                    }
                )
            }]);
        }
        let store = store.ok_or("No extension home. Specify --extensions-dir.")?;
        let lookup = |id: &str| -> Result<Installed, String> {
            store
                .list()?
                .into_iter()
                .find(|item| item.manifest.id.eq_ignore_ascii_case(id))
                .ok_or_else(|| format!("Extension {id} is not installed in this Devet profile"))
        };
        let line = match command {
            Op::Inspect(_) => unreachable!(),
            Op::List => {
                let mut entries = store.list()?;
                entries.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
                if self.json {
                    let rows = entries
                        .into_iter()
                        .map(|item| {
                            let m = item.manifest;
                            serde_json::json!({
                                "id":m.id, "version":m.version, "enabled":item.enabled,
                                "displayName":m.display_name, "description":m.description,
                                "themes":m.themes, "iconThemes":m.icon_themes, "productIconThemes":m.product_icon_themes,
                                "hasCode":m.has_code, "directory":item.directory
                            })
                        })
                        .collect::<Vec<_>>();
                    serde_json::to_string(&rows).map_err(|e| e.to_string())?
                } else {
                    return Ok(entries
                        .into_iter()
                        .map(|i| {
                            if self.versions {
                                format!("{}@{}", i.manifest.id, i.manifest.version)
                            } else {
                                i.manifest.id
                            }
                        })
                        .collect());
                }
            }
            Op::Install(path) => {
                let item = store
                    .install(path, self.force)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                format!(
                    "Installed {}@{}{}{}",
                    item.manifest.id,
                    item.manifest.version,
                    if item.enabled { "" } else { " (disabled)" },
                    if item.manifest.has_code {
                        " · extension code is inactive"
                    } else {
                        ""
                    }
                )
            }
            Op::Locate(id) => lookup(id)?.directory.display().to_string(),
            Op::Enable(id, enabled) => {
                let item = lookup(id)?;
                if item.enabled != *enabled {
                    store.set_enabled(&item, *enabled)?;
                }
                format!(
                    "{} {}",
                    if *enabled { "Enabled" } else { "Disabled" },
                    item.manifest.id
                )
            }
            Op::Remove(id) => {
                let item = lookup(id)?;
                store.uninstall(&item)?;
                format!("Uninstalled {}", item.manifest.id)
            }
        };
        Ok(vec![line])
    }
}
