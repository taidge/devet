//! Filesystem-independent explorer operations for local and remote hosts.
//! Hosts must separately authorize and revalidate resources before writing.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub mod selection;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    File,
    Folder,
    Move,
    Copy,
    Trash,
}

pub fn excluded(name: &OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(".git" | ".hg" | ".svn" | "node_modules" | "target" | "__pycache__" | ".venv")
    )
}

pub fn validate_name(part: &str) -> Result<(), String> {
    if part.is_empty()
        || part.ends_with(['.', ' '])
        || part
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return Err(format!("Invalid name · {part}"));
    }
    let lower = part.to_ascii_lowercase();
    if excluded(lower.as_ref()) {
        return Err(format!("Excluded path · {part}"));
    }
    let stem = lower.split('.').next().unwrap().trim_end();
    if matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || ["com", "lpt"].iter().any(|p| {
            stem.strip_prefix(p).is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
    {
        return Err(format!("Reserved name · {part}"));
    }
    Ok(())
}

pub fn destination(root: &Path, name: &str) -> Result<PathBuf, String> {
    let mut path = root.to_owned();
    for part in name.split(['/', '\\']) {
        validate_name(part)?;
        path.push(part);
    }
    Ok(path)
}

pub fn relocated(path: &Path, from: &Path, to: &Path) -> PathBuf {
    match path.strip_prefix(from) {
        Ok(rel) if rel.as_os_str().is_empty() => to.to_owned(),
        Ok(rel) => to.join(rel),
        Err(_) => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_unsafe_components() {
        for name in [
            "", ".", "..", "a/b", "a\\b", "NUL.txt", ".git", "a.", "bad:",
        ] {
            assert!(validate_name(name).is_err());
        }
        assert!(validate_name("文档.rs").is_ok());
    }

    #[test]
    fn relocation_matches_components() {
        let from = Path::new("src");
        let to = Path::new("lib");
        assert_eq!(relocated(from, from, to), to);
        assert_eq!(relocated(Path::new("src/a"), from, to), to.join("a"));
        assert_eq!(
            relocated(Path::new("src2/a"), from, to),
            Path::new("src2/a")
        );
    }
}
