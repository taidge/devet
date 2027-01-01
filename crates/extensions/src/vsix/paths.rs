use super::{MAX_ENTRIES, error};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

pub(super) fn local(path: &Path, directory: bool) -> Result<PathBuf, String> {
    let path = dunce::simplified(path);
    let text = path.to_string_lossy();
    if text.is_empty() || text.starts_with("//") || text.starts_with("\\\\") {
        return Err("Expected a local VSIX path".into());
    }
    let path = std::path::absolute(path).map_err(error)?;
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        {
            return Err("Only local drives are allowed".into());
        }
        let mut current = PathBuf::new();
        for part in path.components() {
            if let Component::Normal(name) = part {
                validate(&name.to_string_lossy())?;
            }
            current.push(part);
            if let Component::Normal(_) = part
                && linked(&fs::symlink_metadata(&current).map_err(error)?)
            {
                return Err("Linked VSIX paths are not allowed".into());
            }
        }
    }
    let meta = fs::symlink_metadata(&path).map_err(error)?;
    if linked(&meta)
        || if directory {
            !meta.is_dir()
        } else {
            !meta.is_file()
        }
    {
        return Err("Expected an unlinked local directory or regular file".into());
    }
    dunce::canonicalize(path).map_err(error)
}

pub(super) fn destination(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    let dest = root.join(relative);
    let parent = dest.parent().ok_or("Invalid VSIX destination")?;
    if !parent.starts_with(root)
        || linked(&fs::symlink_metadata(parent).map_err(error)?)
        || dunce::canonicalize(parent).map_err(error)? != parent
    {
        return Err("Unsafe VSIX destination".into());
    }
    Ok(dest)
}

struct Node {
    id: usize,
    name: String,
    directory: bool,
    explicit: bool,
}

#[derive(Default)]
pub(super) struct Layout {
    // Include implicit parent directories: 'Code/a' and 'code/b' must not
    // silently merge on case-insensitive systems.
    nodes: HashMap<(usize, String), Node>,
    pub(super) directories: Vec<PathBuf>,
}

impl Layout {
    pub(super) fn register(
        &mut self,
        name: &str,
        directory: bool,
    ) -> Result<Option<PathBuf>, String> {
        if name.len() > 1024 || name.contains('\\') {
            return Err("Invalid or overlong VSIX path".into());
        }
        let name = name.strip_suffix('/').unwrap_or(name);
        let mut parts = name.split('/').peekable();
        let mut parent = 0;
        let mut depth = 0;
        let mut install = false;
        let mut relative = PathBuf::new();
        while let Some(part) = parts.next() {
            validate(part)?;
            depth += 1;
            if depth > 32 {
                return Err("VSIX directory nesting limit exceeded".into());
            }
            if depth == 1 {
                install = part == "extension";
            } else if install {
                if depth == 2 {
                    if part.eq_ignore_ascii_case(".devet-managed.json")
                        || part.eq_ignore_ascii_case(".obsolete")
                    {
                        return Err("Reserved extension metadata path".into());
                    }
                    if part.eq_ignore_ascii_case("package.nls.json")
                        && (part != "package.nls.json" || directory || parts.peek().is_some())
                    {
                        return Err("Expected a regular package.nls.json file".into());
                    }
                }
                relative.push(part);
            }
            let last = parts.peek().is_none();
            let dir = !last || directory;
            let key = (parent, part.to_lowercase());
            if let Some(node) = self.nodes.get_mut(&key) {
                if node.name != part || !dir || !node.directory || (last && node.explicit) {
                    return Err("Duplicate, case-ambiguous or conflicting VSIX paths".into());
                }
                node.explicit |= last;
                parent = node.id;
            } else {
                parent = self.nodes.len() + 1;
                if parent > MAX_ENTRIES * 2 {
                    return Err("Too many VSIX directories and files".into());
                }
                self.nodes.insert(
                    key,
                    Node {
                        id: parent,
                        name: part.into(),
                        directory: dir,
                        explicit: last,
                    },
                );
                if install && depth > 1 && dir {
                    self.directories.push(relative.clone());
                }
            }
        }
        Ok((install && depth > 1 && !directory).then_some(relative))
    }
}

pub(crate) fn validate(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 255
        || name.ends_with([' ', '.'])
        || name.contains([':', '/', '\\', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err("Invalid VSIX path component".into());
    }
    // Apply the same restrictions on every platform, including for metadata
    // that won't be installed. DOS device names are reserved with any suffix.
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    {
        return Err("Reserved device name in VSIX".into());
    }
    Ok(())
}
