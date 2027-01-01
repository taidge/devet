use super::*;
use std::path::Component;

// Reject nonlocal roots before doing any filesystem I/O. On Windows this
// excludes UNC, device paths and junctions, including parent junctions.
pub(in crate::theme::extensions) fn root(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() || path.to_string_lossy().starts_with("//") {
        return Err("Expected an absolute local extension directory".into());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err("Expected a local drive".into());
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return Err("Network and device paths are not allowed".into());
        }
        let mut current = PathBuf::from(prefix.as_os_str());
        for part in components {
            if let Component::Normal(name) = part {
                validate(name)?;
                current.push(name);
                metadata(&current)?;
            } else if part == Component::RootDir {
                current.push(part);
            } else {
                return Err("Expected a normalized extension directory".into());
            }
        }
    }
    if !metadata(path)?.is_dir() {
        return Err("Expected an extension directory".into());
    }
    dunce::canonicalize(path).map_err(|e| e.to_string())
}

pub(in crate::theme::extensions) fn import(
    root: &Path,
    base: &Path,
    name: &str,
) -> Result<PathBuf, String> {
    if name.len() > 4096 || name.trim().is_empty() || name.contains(':') {
        return Err("Invalid relative theme path".into());
    }
    resolve(root, base, Path::new(&name.replace('\\', "/")))
}

pub(in crate::theme::extensions) fn resolve(
    root: &Path,
    base: &Path,
    relative: &Path,
) -> Result<PathBuf, String> {
    probe(root, base, relative)?
        .ok_or_else(|| format!("Missing theme file {}", base.join(relative).display()))
}

// A missing source may have a local fallback. Still validate every remaining
// component so "missing/../../outside" cannot disguise an escaping reference.
pub(in crate::theme::extensions) fn probe(
    root: &Path,
    base: &Path,
    relative: &Path,
) -> Result<Option<PathBuf>, String> {
    let mut path = base.to_path_buf();
    if !path.starts_with(root) || relative.as_os_str().len() > 4096 {
        return Err("Invalid extension resource path".into());
    }
    for part in relative.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if path != root => {
                path.pop();
            }
            Component::Normal(name) => {
                validate(name)?;
                path.push(name);
                // Check each segment before resolving the next, not just the
                // final destination of a potentially external symlink.
                let _ = optional_metadata(&path)?;
            }
            _ => return Err("Theme references must stay inside the extension".into()),
        }
    }
    let Some(meta) = optional_metadata(&path)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("Expected a regular theme file".into());
    }
    let canonical = dunce::canonicalize(&path).map_err(|e| e.to_string())?;
    if !canonical.starts_with(root) {
        return Err("Theme file is outside its extension".into());
    }
    Ok(Some(canonical))
}

fn metadata(path: &Path) -> Result<fs::Metadata, String> {
    optional_metadata(path)?.ok_or_else(|| format!("Missing theme resource {}", path.display()))
}

fn optional_metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    #[cfg(windows)]
    let link = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let link = meta.is_symlink();
    if link {
        return Err("Linked theme resources are not allowed".into());
    }
    Ok(Some(meta))
}

pub(in crate::theme::extensions) fn validate(name: &std::ffi::OsStr) -> Result<(), String> {
    let name = name.to_string_lossy();
    if name.contains([':', '\\', '/']) || name.chars().any(char::is_control) {
        return Err("Invalid theme file name".into());
    }
    #[cfg(windows)]
    {
        // Windows also resolves reserved DOS device names inside directories.
        let stem = name
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        if name.ends_with([' ', '.'])
            || matches!(
                stem.as_str(),
                "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|n| {
                    matches!(
                        n,
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
        {
            return Err("Invalid Windows theme file name".into());
        }
    }
    Ok(())
}
