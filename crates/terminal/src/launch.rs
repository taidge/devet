//! Terminal launch options resolved from workspace settings.
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

const ENV_SETTING: &str = if cfg!(windows) {
    "terminal.integrated.env.windows"
} else if cfg!(target_os = "macos") {
    "terminal.integrated.env.osx"
} else {
    "terminal.integrated.env.linux"
};
const MAX_BYTES: usize = 32768;
const MAX_KEYS: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    pub cwd: PathBuf,
    pub env: BTreeMap<String, Option<String>>,
    pub split: Split,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Split {
    #[default]
    Initial,
    Inherited,
    WorkspaceRoot,
}

pub fn resolve(root: &Path, settings: &Map<String, Value>) -> Options {
    let split = match settings
        .get("terminal.integrated.splitCwd")
        .and_then(Value::as_str)
    {
        Some("inherited") => Split::Inherited,
        Some("workspaceRoot") => Split::WorkspaceRoot,
        _ => Split::Initial,
    };
    let cwd = settings
        .get("terminal.integrated.cwd")
        .and_then(Value::as_str)
        .and_then(|raw| {
            expand(root, raw, std::env::home_dir, |name| {
                std::env::var(name).ok()
            })
        })
        .and_then(|resolved| directory(root, &resolved))
        .unwrap_or_else(|| root.to_owned());
    let mut env = BTreeMap::new();
    if let Some(vars) = settings.get(ENV_SETTING).and_then(Value::as_object) {
        for (key, value) in vars.iter().take(MAX_KEYS) {
            if !valid_key(key) {
                continue;
            }
            // Only explicit null removes inherited variables. In particular,
            // don't substitute host environment secrets into project values.
            let value = match value {
                Value::Null => None,
                Value::String(s) if plain(s) => Some(s.clone()),
                _ => continue,
            };
            insert(&mut env, key.clone(), value);
        }
    }
    Options { cwd, env, split }
}

impl Options {
    /// Launch-specific values and explicit removals override workspace values.
    /// Keep the winning spelling for review and for the PTY.
    pub fn merge_env(&self, profile: &mut BTreeMap<String, Option<String>>) {
        let original = std::mem::replace(profile, self.env.clone());
        for (key, value) in original {
            insert(profile, key, value);
        }
    }
}

fn insert(env: &mut BTreeMap<String, Option<String>>, key: String, value: Option<String>) {
    #[cfg(windows)]
    env.retain(|old, _| !old.eq_ignore_ascii_case(&key));
    env.insert(key, value);
}

fn valid_key(key: &str) -> bool {
    key.len() <= 256 && !key.trim().is_empty() && !key.contains('=') && plain(key)
}

fn plain(s: &str) -> bool {
    s.len() <= MAX_BYTES && !s.chars().any(|c| {
        c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn expand(
    root: &Path,
    raw: &str,
    home: impl Fn() -> Option<PathBuf>,
    env: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    if !plain(raw) || raw.trim().is_empty() {
        return None;
    }
    let mut result = String::new();
    let mut rest = raw;
    while let Some((literal, expression)) = rest.split_once("${") {
        let (key, tail) = expression.split_once('}')?;
        let value = match key {
            "workspaceFolder" => root.to_str()?.to_owned(),
            "workspaceFolderBasename" => root.file_name()?.to_str()?.to_owned(),
            "userHome" => home()?.into_os_string().into_string().ok()?,
            _ => {
                let name = key.strip_prefix("env:")?;
                if !valid_key(name) || name.contains("${") {
                    return None;
                }
                env(name)?
            }
        };
        if value.is_empty() || result.len() + literal.len() + value.len() > MAX_BYTES {
            return None;
        }
        result.push_str(literal);
        result.push_str(&value);
        rest = tail;
    }
    result.push_str(rest);
    if !plain(&result)
        || result.trim().is_empty()
        || result.contains("${")
        || result.contains("://")
    {
        return None;
    }
    Some(result)
}

#[cfg(not(windows))]
fn directory(root: &Path, expanded: &str) -> Option<PathBuf> {
    if expanded.starts_with("//") || expanded.starts_with(r"\\") {
        return None;
    }
    let path = root.join(expanded);
    if !path.is_absolute() || !path.is_dir() {
        return None;
    }
    // Preserve logical symlinks when possible. Resolving ".." must follow
    // actual filesystem traversal, not a lexical pop across a symlink.
    if path.components().any(|c| c == Component::ParentDir) {
        path.canonicalize().ok()
    } else {
        Some(path)
    }
}

#[cfg(windows)]
fn directory(root: &Path, expanded: &str) -> Option<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    use std::path::Prefix;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW};

    let expanded = expanded.replace('/', "\\");
    let raw = Path::new(&expanded);
    if !raw.is_absolute()
        && (raw.has_root() || matches!(raw.components().next(), Some(Component::Prefix(_))))
    {
        // Neither C:relative nor \rooted should inherit a process drive.
        return None;
    }
    let path = root.join(raw);
    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        // Reject UNC, verbatim UNC and device namespaces before any probe.
        return None;
    };
    if parts.next()? != Component::RootDir {
        return None;
    }
    let volume = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
    // SAFETY: volume is a live NUL-terminated "X:\" UTF-16 string.
    // Allow removable, fixed, optical and RAM disks, never mapped shares.
    if !matches!(unsafe { GetDriveTypeW(volume.as_ptr()) }, 2 | 3 | 5 | 6) {
        return None;
    }
    let mut result = PathBuf::from(format!("{}\\", prefix.as_os_str().to_str()?));
    for (i, part) in parts.enumerate() {
        if i >= 512 {
            return None;
        }
        match part {
            Component::Normal(name) if !name.to_string_lossy().contains(':') => result.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            _ => return None,
        }
    }
    // Check ancestors first so a local junction or symlink cannot turn the
    // next directory lookup into a network access.
    for parent in result.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let metadata = std::fs::symlink_metadata(parent).ok()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    Some(result)
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
