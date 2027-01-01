//! Explorer operations. Targets are relative to a canonical workspace root.
//! Revalidate the source and destination on the worker before changing disk.
#[path = "journal.rs"]
pub mod journal;
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    File,
    Folder,
    Move,
    Copy,
    Trash,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub dir: bool,
    len: u64,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
}
fn stat(path: &Path) -> Result<Stamp, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{} · {e}", path.display()))?;
    stamp(&meta)
}

fn stamp(meta: &fs::Metadata) -> Result<Stamp, String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Cannot change a reparse point".into());
        }
    }
    if !(meta.is_dir() || meta.is_file()) {
        return Err("Only regular files and directories are supported".into());
    }
    Ok(Stamp {
        dir: meta.is_dir(),
        len: meta.len(),
        created: meta.created().ok(),
        modified: meta.modified().ok(),
        #[cfg(unix)]
        identity: {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        },
    })
}

// A dangling link is still an occupied destination.
fn present(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{} · {e}", path.display())),
    }
}

fn validate_name(part: &str) -> Result<(), String> {
    if part.is_empty()
        || part.ends_with(['.', ' '])
        || part
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return Err(format!("Invalid name · {part}"));
    }
    let lower = part.to_ascii_lowercase();
    if super::excluded(lower.as_ref()) {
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

/// Validate a workspace resource for a read or a prospective write. The
/// terminal component can be absent when restoring a deleted resource.
pub fn check_resource(root: &Path, path: &Path) -> Result<(), String> {
    safe(root, path)
}

fn safe(root: &Path, path: &Path) -> Result<(), String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| "Path is outside the workspace")?;
    if rel.as_os_str().is_empty() {
        return Err("Choose a file or subfolder".into());
    }
    if !root.is_absolute()
        || !stat(root)?.dir
        || dunce::canonicalize(root).ok().as_deref() != Some(root)
    {
        return Err("Workspace folder changed".into());
    }
    let mut p = root.to_owned();
    for component in rel.components() {
        let Component::Normal(part) = component else {
            return Err("Invalid relative path".into());
        };
        validate_name(part.to_str().ok_or("Path is not UTF-8")?)?;
        p.push(part);
        if present(&p)? {
            let meta = stat(&p)?;
            if meta.dir && present(&p.join(".git"))? {
                return Err("Cannot change a nested repository".into());
            }
            if dunce::canonicalize(&p).ok().as_deref() != Some(p.as_path()) {
                return Err(format!("Linked or aliased path · {}", p.display()));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Operation {
    pub kind: Kind,
    pub source: Option<PathBuf>,
    pub target: Option<PathBuf>,
    pub directory: bool,
    root: PathBuf,
    stamp: Option<Stamp>,
}

impl Operation {
    pub fn prepare(
        root: &Path,
        kind: Kind,
        source: Option<&Path>,
        name: &str,
    ) -> Result<Self, String> {
        let source = if matches!(kind, Kind::File | Kind::Folder) {
            None
        } else {
            let source = source.ok_or("Select a file or folder")?;
            safe(root, source)?;
            Some(source.to_owned())
        };
        let stamp = source.as_deref().map(stat).transpose()?;
        let directory = stamp.as_ref().map_or(kind == Kind::Folder, |s| s.dir);
        let target = if kind == Kind::Trash {
            None
        } else {
            Some(destination(root, name)?)
        };
        let operation = Self {
            kind,
            source,
            target,
            root: root.to_owned(),
            stamp,
            directory,
        };
        operation.validate()?;
        Ok(operation)
    }
    fn validate(&self) -> Result<(), String> {
        self.validate_paths()?;
        if let Some(path) = &self.source
            && self.stamp.as_ref() != Some(&stat(path)?)
        {
            return Err("Source changed · try again".into());
        }
        Ok(())
    }
    fn validate_paths(&self) -> Result<(), String> {
        if self.source.is_some() != matches!(self.kind, Kind::Move | Kind::Copy | Kind::Trash)
            || self.source.is_some() != self.stamp.is_some()
            || self.target.is_some() != (self.kind != Kind::Trash)
            || self.directory
                != self
                    .stamp
                    .as_ref()
                    .map_or(self.kind == Kind::Folder, |s| s.dir)
        {
            return Err("Invalid file operation".into());
        }
        if let Some(path) = &self.source {
            safe(&self.root, path)?;
        }
        if let Some(path) = &self.target {
            safe(&self.root, path)?;
            if present(path)? {
                return Err("The destination already exists".into());
            }
            if self
                .source
                .as_ref()
                .is_some_and(|source| path.starts_with(source))
            {
                return Err("Cannot place a folder inside itself".into());
            }
            if matches!(self.kind, Kind::Move | Kind::Copy)
                && !path.parent().is_some_and(Path::is_dir)
            {
                return Err("Choose an existing parent folder".into());
            }
        }
        Ok(())
    }
    pub fn apply(&self) -> Result<(), String> {
        journal::apply(vec![self.clone()]).map(drop)
    }
}

// std::fs::rename replaces a concurrently created target. Use the platform's
// no-clobber operation, even after checking the path in the picker.
#[cfg(windows)]
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let from = wide(from);
    let to = wide(to);
    // SAFETY: both buffers are validated, NUL-terminated and live through the call.
    if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(from.as_ptr(), to.as_ptr()) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "android"))]
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(Into::into)
}
#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "macos",
    target_os = "android"
)))]
fn rename(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "No exclusive rename on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn create_duplicate_and_move_nested_tree_without_replacing() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let op = |kind, source: Option<&Path>, target| {
            Operation::prepare(&root, kind, source, target).unwrap()
        };
        op(Kind::File, None, "目录/test.rs").apply().unwrap();
        let src = root.join("目录");
        fs::write(src.join("test.rs"), b"abc").unwrap();
        op(Kind::Copy, Some(&src), "copy").apply().unwrap();
        let planned = op(Kind::Move, Some(&src), "moved");
        fs::create_dir(root.join("moved")).unwrap();
        assert!(planned.apply().is_err());
        op(Kind::Move, Some(&src), "renamed").apply().unwrap();
        assert_eq!(fs::read(root.join("copy/test.rs")).unwrap(), b"abc");
        assert_eq!(fs::read(root.join("renamed/test.rs")).unwrap(), b"abc");
        assert!(!src.exists());
    }
    #[test]
    fn rejects_traversal_reserved_and_stale_sources() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        for path in [
            "",
            "/abc",
            "../abc",
            "abc/..",
            "x\\..\\y",
            "a///b",
            "Nul.txt",
            "foo:stream",
            ".GiT/HEAD",
            "x. ",
            "x/",
            r"C:\file",
        ] {
            assert!(destination(&root, path).is_err(), "{path}");
        }
        let src = root.join("x");
        fs::write(&src, "before").unwrap();
        let op = Operation::prepare(&root, Kind::Trash, Some(&src), "").unwrap();
        fs::write(&src, "updated externally").unwrap();
        assert!(op.apply().is_err());
        assert!(src.is_file());
        assert!(Operation::prepare(&root, Kind::Move, Some(&root), "other").is_err());
        assert!(Operation::prepare(&root, Kind::Move, Some(&src), "x/child").is_err());
    }
    #[cfg(unix)]
    #[test]
    fn links_cannot_escape_workspace() {
        let dest = tempfile::tempdir().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        std::os::unix::fs::symlink(dest.path(), root.join("link")).unwrap();
        assert!(Operation::prepare(&root, Kind::File, None, "link/file").is_err());
    }
}
