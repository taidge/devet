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

/// Target path dialect for local and remote (SSH, SFTP, WSL) workspaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PathFlavor {
    /// Conservative rules accepted on both Windows and POSIX filesystems.
    #[default]
    Portable,
    /// Remote or local POSIX paths where `/` is the sole directory separator.
    Posix,
    /// Windows paths where both `/` and `\` separate components and device names are reserved.
    Windows,
}

impl PathFlavor {
    pub const fn host() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Posix
        }
    }

    pub const fn separator(self) -> char {
        match self {
            Self::Portable | Self::Posix => '/',
            Self::Windows => '\\',
        }
    }

    fn is_separator(self, ch: char) -> bool {
        match self {
            Self::Posix => ch == '/',
            Self::Portable | Self::Windows => matches!(ch, '/' | '\\'),
        }
    }
}

const EXCLUDED: [&str; 7] = [
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "__pycache__",
    ".venv",
];

pub fn excluded(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|s| excluded_for(s, PathFlavor::Posix))
}

pub fn excluded_for(name: &str, flavor: PathFlavor) -> bool {
    match flavor {
        PathFlavor::Posix => EXCLUDED.contains(&name),
        PathFlavor::Portable | PathFlavor::Windows => {
            EXCLUDED.iter().any(|item| name.eq_ignore_ascii_case(item))
        }
    }
}

pub fn validate_name(part: &str) -> Result<(), String> {
    validate_name_for(part, PathFlavor::Portable)
}

pub fn validate_name_for(part: &str, flavor: PathFlavor) -> Result<(), String> {
    if part.is_empty()
        || matches!(part, "." | "..")
        || part
            .chars()
            .any(|c| c.is_control() || flavor.is_separator(c))
    {
        return Err(format!("Invalid name · {part}"));
    }
    if matches!(flavor, PathFlavor::Portable | PathFlavor::Windows)
        && (part.ends_with(['.', ' ']) || part.chars().any(|c| r#"<>:"/\|?*"#.contains(c)))
    {
        return Err(format!("Invalid name · {part}"));
    }
    if excluded_for(part, flavor) {
        return Err(format!("Excluded path · {part}"));
    }
    if matches!(flavor, PathFlavor::Portable | PathFlavor::Windows) {
        let lower = part.to_ascii_lowercase();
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

/// Validate a single- or multi-segment relative name and join it onto a virtual
/// workspace directory without invoking host `PathBuf` separator conversion.
pub fn destination_virtual(root: &str, name: &str, flavor: PathFlavor) -> Result<String, String> {
    if root.chars().any(char::is_control) {
        return Err("Invalid workspace root".into());
    }
    let sep = flavor.separator();
    let mut out = root.to_owned();
    for part in name.split(|c| flavor.is_separator(c)) {
        validate_name_for(part, flavor)?;
        if !out.is_empty() && !out.ends_with(|c| flavor.is_separator(c)) {
            out.push(sep);
        }
        out.push_str(part);
    }
    Ok(out)
}

pub fn relocated(path: &Path, from: &Path, to: &Path) -> PathBuf {
    match path.strip_prefix(from) {
        Ok(rel) if rel.as_os_str().is_empty() => to.to_owned(),
        Ok(rel) => to.join(rel),
        Err(_) => path.to_owned(),
    }
}

fn trim_trailing_separators(path: &str, flavor: PathFlavor) -> &str {
    let trimmed = path.trim_end_matches(|c| flavor.is_separator(c));
    if trimmed.is_empty() && !path.is_empty() {
        &path[..path.chars().next().unwrap().len_utf8()]
    } else {
        trimmed
    }
}

fn strip_virtual_prefix<'a>(path: &'a str, from: &str, flavor: PathFlavor) -> Option<&'a str> {
    let from = trim_trailing_separators(from, flavor);
    if from.is_empty() {
        return None;
    }
    let path_trimmed = trim_trailing_separators(path, flavor);
    match flavor {
        PathFlavor::Posix => {
            if path_trimmed == from {
                return Some("");
            }
            if from == "/" {
                return path_trimmed.strip_prefix('/');
            }
            let rest = path_trimmed.strip_prefix(from)?;
            rest.strip_prefix('/')
        }
        PathFlavor::Portable | PathFlavor::Windows => {
            let mut rem = path_trimmed.trim_start_matches(|c| flavor.is_separator(c));
            for expected in from
                .split(|c| flavor.is_separator(c))
                .filter(|s| !s.is_empty())
            {
                let part_len = rem.find(|c| flavor.is_separator(c)).unwrap_or(rem.len());
                if &rem[..part_len] != expected {
                    return None;
                }
                rem = rem[part_len..].trim_start_matches(|c| flavor.is_separator(c));
            }
            Some(rem)
        }
    }
}

/// Relocate a virtual path across a file or folder move using the target's
/// separator semantics rather than the local host OS `Path` implementation.
pub fn relocated_virtual(path: &str, from: &str, to: &str, flavor: PathFlavor) -> String {
    if from.is_empty() || to.is_empty() || from == to {
        return path.to_owned();
    }
    let Some(rest) = strip_virtual_prefix(path, from, flavor) else {
        return path.to_owned();
    };
    let base = trim_trailing_separators(to, flavor);
    if rest.is_empty() {
        return base.to_owned();
    }
    let sep = flavor.separator();
    let suffix = match flavor {
        PathFlavor::Posix => rest.to_owned(),
        PathFlavor::Portable | PathFlavor::Windows => rest
            .split(|c| flavor.is_separator(c))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(&sep.to_string()),
    };
    if base.ends_with(|c| flavor.is_separator(c)) {
        format!("{base}{suffix}")
    } else {
        format!("{base}{sep}{suffix}")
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
    fn posix_flavor_permits_unix_filenames_while_blocking_traversal_and_excludes() {
        for valid in [
            "aux.conf",
            "NUL.txt",
            "systemd:timer.service",
            "trailing.",
            r"back\slash.rs",
            ".GIT",
        ] {
            assert!(
                validate_name_for(valid, PathFlavor::Posix).is_ok(),
                "{valid}"
            );
        }
        for invalid in ["", ".", "..", "a/b", ".git", "node_modules", "bad\0name"] {
            assert!(
                validate_name_for(invalid, PathFlavor::Posix).is_err(),
                "{invalid}"
            );
        }
        assert!(validate_name_for(".GIT", PathFlavor::Windows).is_err());
        assert!(validate_name_for("com¹.log", PathFlavor::Windows).is_err());
    }

    #[test]
    fn virtual_destinations_preserve_remote_separators_and_validate_every_segment() {
        assert_eq!(
            destination_virtual("/etc/nginx", "conf.d/aux:80.conf", PathFlavor::Posix).unwrap(),
            "/etc/nginx/conf.d/aux:80.conf"
        );
        assert_eq!(
            destination_virtual("/", "srv/a\\b.txt", PathFlavor::Posix).unwrap(),
            "/srv/a\\b.txt"
        );
        assert_eq!(
            destination_virtual(r"C:\work", "src/bin/app.rs", PathFlavor::Windows).unwrap(),
            r"C:\work\src\bin\app.rs"
        );
        assert!(destination_virtual("/etc", "a//b", PathFlavor::Posix).is_err());
        assert!(destination_virtual("/etc", "../passwd", PathFlavor::Posix).is_err());
        assert!(destination_virtual("/etc\0bad", "a.txt", PathFlavor::Posix).is_err());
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

    #[test]
    fn virtual_relocation_keeps_posix_backslashes_and_component_boundaries() {
        assert_eq!(
            relocated_virtual(
                "/srv/app/a\\b/main.rs",
                "/srv/app",
                "/srv/renamed",
                PathFlavor::Posix
            ),
            "/srv/renamed/a\\b/main.rs"
        );
        assert_eq!(
            relocated_virtual("/srv/app", "/srv/app/", "/srv/renamed/", PathFlavor::Posix),
            "/srv/renamed"
        );
        assert_eq!(
            relocated_virtual(
                "/srv/app2/main.rs",
                "/srv/app",
                "/srv/lib",
                PathFlavor::Posix
            ),
            "/srv/app2/main.rs"
        );
        assert_eq!(
            relocated_virtual("/a/b.txt", "/", "/archive", PathFlavor::Posix),
            "/archive/a/b.txt"
        );
        assert_eq!(
            relocated_virtual(
                r"C:\repo\src\a/b.rs",
                r"C:\repo\src",
                r"C:\repo\crates",
                PathFlavor::Windows
            ),
            r"C:\repo\crates\a\b.rs"
        );
    }
}
