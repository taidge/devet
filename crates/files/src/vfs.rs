//! Transport-agnostic workspace filesystem (`WorkspaceFs`) and reversible
//! Explorer operation journal (`VfsJournal` / `VfsStep`).
//!
//! All paths are workspace-relative forward-slash strings (`"src/main.rs"`),
//! validated component-by-component with `devet_explorer::validate_name` so
//! operations work identically against a local canonical worktree
//! (`LocalWorkspaceFs`) or a remote POSIX SFTP / sudo backend in `arcnix`.
use devet_explorer::{Kind, validate_name};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::UNIX_EPOCH,
};

pub const VFS_UNDO_DATA_LIMIT: usize = 16 * 1024 * 1024;
pub const VFS_NODE_LIMIT: usize = 10_000;
const MAX_DEPTH: usize = 256;
const CHANGED: &str = "Files changed outside this operation · refresh the Explorer";

/// Metadata fingerprint for a regular file or directory inside a `WorkspaceFs`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VfsStamp {
    pub dir: bool,
    pub len: u64,
    pub modified_nanos: Option<u128>,
    pub identity: Option<(u64, u64)>,
}

/// Policy when deleting (`Kind::Trash`) on a remote `WorkspaceFs` that has no
/// OS recycle bin and the target exceeds `VFS_UNDO_DATA_LIMIT` (16 MiB).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrashPolicy {
    /// Fail closed rather than permanently deleting >16 MiB without undo backup.
    #[default]
    RequireReversibleOrSystemTrash,
    /// Allow permanent deletion even when the undo byte budget is exceeded.
    AllowPermanentOverLimit,
}

/// Normalize and validate a non-empty workspace-relative path (`"dir/file.rs"`).
/// Rejects empty paths, leading/trailing slashes, `.` or `..`, backslashes,
/// `.git` segments, control bytes, and Windows reserved device names.
pub fn normalize_vfs_rel_path(input: &str) -> Result<String, String> {
    if input.is_empty()
        || input.starts_with('/')
        || input.ends_with('/')
        || input.contains('\\')
        || input.contains('\0')
    {
        return Err("Invalid workspace-relative path".into());
    }
    let mut parts = Vec::new();
    for segment in input.split('/') {
        if segment.is_empty() || matches!(segment, "." | "..") {
            return Err("Invalid workspace-relative path".into());
        }
        if segment.eq_ignore_ascii_case(".git") {
            return Err("Cannot change a Git metadata directory".into());
        }
        validate_name(segment)?;
        parts.push(segment);
    }
    if parts.is_empty() || parts.len() > MAX_DEPTH {
        return Err("Invalid workspace-relative path".into());
    }
    Ok(parts.join("/"))
}

fn parent_rel(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn join_rel(base: &str, child: &str) -> String {
    if base.is_empty() {
        child.to_owned()
    } else if child.is_empty() {
        base.to_owned()
    } else {
        format!("{base}/{child}")
    }
}

fn is_same_or_descendant(candidate: &str, ancestor: &str) -> bool {
    candidate == ancestor
        || (candidate.len() > ancestor.len()
            && candidate.starts_with(ancestor)
            && candidate.as_bytes()[ancestor.len()] == b'/')
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Pluggable workspace filesystem rooted at a single local or remote folder.
///
/// Implementations must never follow symlinks or reparse points outside the
/// workspace root, and must enforce no-clobber semantics on `create_file_new`,
/// `create_dir_new`, and `rename_exclusive`.
pub trait WorkspaceFs {
    /// Query metadata for `rel` (`""` denotes the workspace root directory).
    /// Returns `Ok(None)` when `rel` does not exist, or `Err` on symlink / IO error.
    fn stat(&self, rel: &str) -> Result<Option<VfsStamp>, String>;

    /// List direct entry names inside directory `rel` (`""` for workspace root).
    fn list_dir(&self, rel: &str) -> Result<Vec<String>, String>;

    /// Read regular file `rel` up to `max_bytes`. Fails if the file exceeds `max_bytes`.
    fn read_file(&self, rel: &str, max_bytes: usize) -> Result<Vec<u8>, String>;

    /// Atomically create a new regular file `rel` with `contents`, failing if `rel` exists.
    fn create_file_new(&self, rel: &str, contents: &[u8]) -> Result<VfsStamp, String>;

    /// Create a new directory `rel`, failing if `rel` already exists.
    fn create_dir_new(&self, rel: &str) -> Result<VfsStamp, String>;

    /// Move `from` to `to` without overwriting an existing destination.
    fn rename_exclusive(&self, from: &str, to: &str) -> Result<VfsStamp, String>;

    /// Remove regular file `rel`.
    fn remove_file(&self, rel: &str) -> Result<(), String>;

    /// Remove empty directory `rel` (non-recursive).
    fn remove_dir_empty(&self, rel: &str) -> Result<(), String>;

    /// Whether `system_trash` moves entries to a recoverable host recycle bin.
    fn supports_system_trash(&self) -> bool {
        false
    }

    /// Move `rel` to the host recycle bin when `supports_system_trash()` is `true`.
    fn system_trash(&self, _rel: &str) -> Result<(), String> {
        Err("System Trash is not supported by this filesystem".into())
    }
}

/// Canonical local-disk `WorkspaceFs` enforcing no-symlink traversal, nested-`.git`
/// protection, and OS-level no-clobber renames.
#[derive(Clone, Debug)]
pub struct LocalWorkspaceFs {
    root: PathBuf,
    use_system_trash: bool,
}

impl LocalWorkspaceFs {
    pub fn new(root: &Path) -> Result<Self, String> {
        let canonical = dunce::canonicalize(root)
            .map_err(|e| format!("Invalid workspace root {}: {e}", root.display()))?;
        let meta = fs::symlink_metadata(&canonical)
            .map_err(|e| format!("{} · {e}", canonical.display()))?;
        if !local_stamp(&meta)?.dir {
            return Err("Workspace root is not a directory".into());
        }
        Ok(Self {
            root: canonical,
            use_system_trash: true,
        })
    }

    /// Disable OS Recycle Bin integration (useful in deterministic tests or
    /// headless environments where journal-backed removal is preferred).
    pub fn with_system_trash(mut self, enabled: bool) -> Self {
        self.use_system_trash = enabled;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn verify_root(&self) -> Result<(), String> {
        let meta = fs::symlink_metadata(&self.root)
            .map_err(|e| format!("{} · {e}", self.root.display()))?;
        if !local_stamp(&meta)?.dir
            || dunce::canonicalize(&self.root).ok().as_deref() != Some(self.root.as_path())
        {
            return Err("Workspace folder changed".into());
        }
        Ok(())
    }

    fn resolve_checked(&self, rel: &str) -> Result<PathBuf, String> {
        self.verify_root()?;
        if rel.is_empty() {
            return Ok(self.root.clone());
        }
        let normalized = normalize_vfs_rel_path(rel)?;
        let mut current = self.root.clone();
        let segments: Vec<&str> = normalized.split('/').collect();
        for (index, seg) in segments.iter().enumerate() {
            current.push(seg);
            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    let info = local_stamp(&meta)?;
                    if info.dir && fs::symlink_metadata(current.join(".git")).is_ok() {
                        return Err("Cannot change a nested repository".into());
                    }
                    if dunce::canonicalize(&current).ok().as_deref() != Some(current.as_path()) {
                        return Err(format!("Linked or aliased path · {}", current.display()));
                    }
                    if index + 1 < segments.len() && !info.dir {
                        return Err("Parent path is not a directory".into());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{} · {e}", current.display())),
            }
        }
        Ok(current)
    }
}

fn local_stamp(meta: &fs::Metadata) -> Result<VfsStamp, String> {
    if meta.file_type().is_symlink() {
        return Err("Cannot operate through a symbolic link".into());
    }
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
    let modified_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    };
    #[cfg(not(unix))]
    let identity = None;
    Ok(VfsStamp {
        dir: meta.is_dir(),
        len: meta.len(),
        modified_nanos,
        identity,
    })
}

#[cfg(windows)]
fn local_rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let src = wide(from);
    let dst = wide(to);
    // SAFETY: both buffers are valid NUL-terminated UTF-16 strings alive for the call.
    if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(src.as_ptr(), dst.as_ptr()) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "android"))]
fn local_rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "macos",
    target_os = "android"
)))]
fn local_rename_exclusive(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "No exclusive rename on this platform",
    ))
}

impl WorkspaceFs for LocalWorkspaceFs {
    fn stat(&self, rel: &str) -> Result<Option<VfsStamp>, String> {
        let full = self.resolve_checked(rel)?;
        match fs::symlink_metadata(&full) {
            Ok(meta) => local_stamp(&meta).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{} · {e}", full.display())),
        }
    }

    fn list_dir(&self, rel: &str) -> Result<Vec<String>, String> {
        let full = self.resolve_checked(rel)?;
        let meta = fs::symlink_metadata(&full).map_err(|e| format!("{} · {e}", full.display()))?;
        if !local_stamp(&meta)?.dir {
            return Err("Target is not a directory".into());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&full).map_err(|e| format!("{} · {e}", full.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "Directory contains a non-UTF-8 entry name".to_owned())?;
            names.push(name);
        }
        names.sort();
        Ok(names)
    }

    fn read_file(&self, rel: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        if rel.is_empty() {
            return Err("Expected a file path".into());
        }
        let full = self.resolve_checked(rel)?;
        let mut open = fs::OpenOptions::new();
        open.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            open.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "android"))]
        {
            use rustix::fs::OFlags;
            use std::os::unix::fs::OpenOptionsExt;
            open.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
        }
        let file = open.open(&full).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        let info = local_stamp(&meta)?;
        if info.dir {
            return Err("Expected a regular file, found directory".into());
        }
        if info.len > max_bytes as u64 {
            return Err(format!("File exceeds {} bytes", max_bytes));
        }
        let mut buf = Vec::with_capacity(info.len as usize);
        file.take(max_bytes as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        if buf.len() > max_bytes || buf.len() as u64 != info.len {
            return Err(CHANGED.into());
        }
        Ok(buf)
    }

    fn create_file_new(&self, rel: &str, contents: &[u8]) -> Result<VfsStamp, String> {
        let normalized = normalize_vfs_rel_path(rel)?;
        let full = self.resolve_checked(&normalized)?;
        let mut file = fs::File::create_new(&full).map_err(|e| e.to_string())?;
        file.write_all(contents).map_err(|e| e.to_string())?;
        file.flush().map_err(|e| e.to_string())?;
        local_stamp(&file.metadata().map_err(|e| e.to_string())?)
    }

    fn create_dir_new(&self, rel: &str) -> Result<VfsStamp, String> {
        let normalized = normalize_vfs_rel_path(rel)?;
        let full = self.resolve_checked(&normalized)?;
        fs::create_dir(&full).map_err(|e| e.to_string())?;
        let meta = fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
        local_stamp(&meta)
    }

    fn rename_exclusive(&self, from: &str, to: &str) -> Result<VfsStamp, String> {
        let src_norm = normalize_vfs_rel_path(from)?;
        let dst_norm = normalize_vfs_rel_path(to)?;
        let src = self.resolve_checked(&src_norm)?;
        let dst = self.resolve_checked(&dst_norm)?;
        local_rename_exclusive(&src, &dst).map_err(|e| e.to_string())?;
        let meta = fs::symlink_metadata(&dst).map_err(|e| e.to_string())?;
        local_stamp(&meta)
    }

    fn remove_file(&self, rel: &str) -> Result<(), String> {
        let normalized = normalize_vfs_rel_path(rel)?;
        let full = self.resolve_checked(&normalized)?;
        let meta = fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
        if local_stamp(&meta)?.dir {
            return Err("Expected a regular file, found directory".into());
        }
        fs::remove_file(&full).map_err(|e| e.to_string())
    }

    fn remove_dir_empty(&self, rel: &str) -> Result<(), String> {
        let normalized = normalize_vfs_rel_path(rel)?;
        let full = self.resolve_checked(&normalized)?;
        let meta = fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
        if !local_stamp(&meta)?.dir {
            return Err("Expected a directory".into());
        }
        fs::remove_dir(&full).map_err(|e| e.to_string())
    }

    fn supports_system_trash(&self) -> bool {
        self.use_system_trash
    }

    fn system_trash(&self, rel: &str) -> Result<(), String> {
        if !self.use_system_trash {
            return Err("System Trash is disabled".into());
        }
        let normalized = normalize_vfs_rel_path(rel)?;
        let full = self.resolve_checked(&normalized)?;
        trash::delete(&full).map_err(|e| e.to_string())?;
        if fs::symlink_metadata(&full).is_ok() {
            return Err("The file was not moved to Trash".into());
        }
        Ok(())
    }
}

/// Reviewed Explorer operation prepared against a `WorkspaceFs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VfsOperation {
    pub kind: Kind,
    pub source: Option<String>,
    pub target: Option<String>,
    pub directory: bool,
    stamp: Option<VfsStamp>,
}

impl VfsOperation {
    pub fn prepare(
        fs: &impl WorkspaceFs,
        kind: Kind,
        source: Option<&str>,
        target_name: &str,
    ) -> Result<Self, String> {
        let root_stamp = fs
            .stat("")?
            .ok_or_else(|| "Workspace folder does not exist".to_owned())?;
        if !root_stamp.dir {
            return Err("Workspace root is not a directory".into());
        }
        let source = if matches!(kind, Kind::File | Kind::Folder) {
            None
        } else {
            let raw = source.ok_or("Select a file or folder")?;
            Some(normalize_vfs_rel_path(raw)?)
        };
        let stamp = match &source {
            Some(src) => Some(
                fs.stat(src)?
                    .ok_or_else(|| format!("Source does not exist: {src}"))?,
            ),
            None => None,
        };
        let directory = stamp.as_ref().map_or(kind == Kind::Folder, |s| s.dir);
        let target = if kind == Kind::Trash {
            None
        } else {
            Some(normalize_vfs_rel_path(target_name)?)
        };
        let op = Self {
            kind,
            source,
            target,
            directory,
            stamp,
        };
        op.validate(fs)?;
        Ok(op)
    }

    fn validate(&self, fs: &impl WorkspaceFs) -> Result<(), String> {
        self.validate_with_mode(fs, true)
    }

    fn validate_with_mode(&self, fs: &impl WorkspaceFs, strict_stamp: bool) -> Result<(), String> {
        self.validate_shape()?;
        if let Some(src) = &self.source {
            let live = fs
                .stat(src)?
                .ok_or_else(|| "Source changed · try again".to_owned())?;
            if live.dir != self.directory || (strict_stamp && Some(&live) != self.stamp.as_ref()) {
                return Err("Source changed · try again".into());
            }
        }
        if let Some(dst) = &self.target {
            if fs.stat(dst)?.is_some() {
                return Err("The destination already exists".into());
            }
            if let Some(src) = &self.source
                && is_same_or_descendant(dst, src)
            {
                return Err("Cannot place a folder inside itself".into());
            }
            if matches!(self.kind, Kind::Move | Kind::Copy) {
                let parent = parent_rel(dst);
                let parent_info = fs
                    .stat(parent)?
                    .ok_or_else(|| "Choose an existing parent folder".to_owned())?;
                if !parent_info.dir {
                    return Err("Choose an existing parent folder".into());
                }
            }
        }
        Ok(())
    }

    fn validate_shape(&self) -> Result<(), String> {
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
        if let Some(src) = &self.source {
            normalize_vfs_rel_path(src)?;
        }
        if let Some(dst) = &self.target {
            normalize_vfs_rel_path(dst)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct CapturedNode {
    /// Relative to the operation's root item (`""` for the root item itself).
    relative: String,
    dir: bool,
    len: u64,
    digest: u64,
    data: Option<Arc<[u8]>>,
}

#[derive(Clone, Debug)]
struct CapturedTree {
    nodes: Vec<CapturedNode>,
}

impl CapturedTree {
    fn capture(
        fs: &impl WorkspaceFs,
        base_rel: &str,
        budget: &mut usize,
        node_limit: usize,
    ) -> Result<Self, String> {
        let mut nodes = Vec::new();
        let mut pending = vec![String::new()];
        while let Some(sub) = pending.pop() {
            if nodes.len() >= node_limit {
                return Err("Too many files or folders in one operation".into());
            }
            if !sub.is_empty() && sub.split('/').count() > MAX_DEPTH {
                return Err("Directory nesting exceeds limit".into());
            }
            let full_rel = join_rel(base_rel, &sub);
            let info = fs.stat(&full_rel)?.ok_or(CHANGED)?;
            if info.dir {
                let mut children = fs.list_dir(&full_rel)?;
                for child in &children {
                    if child.eq_ignore_ascii_case(".git") {
                        return Err("Cannot change a nested repository".into());
                    }
                    validate_name(child)?;
                }
                if nodes.len() + pending.len() + children.len() > node_limit {
                    return Err("Too many files or folders in one operation".into());
                }
                // Push in reverse lexical order so `pop()` visits parents then sorted children.
                children.sort_unstable_by(|a, b| b.cmp(a));
                for child in children {
                    pending.push(join_rel(&sub, &child));
                }
                nodes.push(CapturedNode {
                    relative: sub,
                    dir: true,
                    len: 0,
                    digest: 0,
                    data: None,
                });
            } else {
                let (digest, data) = if info.len <= *budget as u64 {
                    let bytes = fs.read_file(&full_rel, info.len as usize)?;
                    if bytes.len() as u64 != info.len {
                        return Err(CHANGED.into());
                    }
                    *budget -= bytes.len();
                    let digest = fnv1a_64(&bytes);
                    (digest, Some(Arc::from(bytes)))
                } else {
                    // Exceeds undo byte budget: still verify readability up to a 64 MiB cap
                    // if needed for digest, or mark irreversible (`data: None`).
                    (0, None)
                };
                nodes.push(CapturedNode {
                    relative: sub,
                    dir: false,
                    len: info.len,
                    digest,
                    data,
                });
            }
        }
        Ok(Self { nodes })
    }

    fn complete(&self) -> bool {
        self.nodes.iter().all(|n| n.dir || n.data.is_some())
    }

    fn verify_unchanged(&self, fs: &impl WorkspaceFs, base_rel: &str) -> Result<(), String> {
        let mut probe_budget = VFS_UNDO_DATA_LIMIT;
        let current = Self::capture(fs, base_rel, &mut probe_budget, self.nodes.len() + 1)?;
        if current.nodes.len() != self.nodes.len() {
            return Err(CHANGED.into());
        }
        for (expected, actual) in self.nodes.iter().zip(&current.nodes) {
            if expected.relative != actual.relative
                || expected.dir != actual.dir
                || (!expected.dir
                    && (expected.len != actual.len
                        || (expected.data.is_some() && expected.digest != actual.digest)))
            {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    fn materialize(
        &self,
        fs: &impl WorkspaceFs,
        target_rel: &str,
        live_source_rel: Option<&str>,
    ) -> Result<VfsStamp, String> {
        let mut root_stamp = None;
        let mut created: Vec<(String, bool)> = Vec::with_capacity(self.nodes.len());
        for (index, node) in self.nodes.iter().enumerate() {
            let dst = join_rel(target_rel, &node.relative);
            let step = if node.dir {
                fs.create_dir_new(&dst)
            } else if let Some(data) = &node.data {
                fs.create_file_new(&dst, data)
            } else {
                (|| -> Result<VfsStamp, String> {
                    let src_base = live_source_rel.ok_or("Files exceed the 16 MiB undo limit")?;
                    let src = join_rel(src_base, &node.relative);
                    let max = usize::try_from(node.len)
                        .map_err(|_| "File exceeds supported in-memory transfer size".to_owned())?;
                    let bytes = fs.read_file(&src, max)?;
                    if bytes.len() as u64 != node.len {
                        return Err(CHANGED.into());
                    }
                    fs.create_file_new(&dst, &bytes)
                })()
            };
            match step {
                Ok(stamp) => {
                    created.push((dst, node.dir));
                    if index == 0 {
                        root_stamp = Some(stamp);
                    }
                }
                Err(err) => {
                    for (path, is_dir) in created.into_iter().rev() {
                        if is_dir {
                            let _ = fs.remove_dir_empty(&path);
                        } else {
                            let _ = fs.remove_file(&path);
                        }
                    }
                    return Err(err);
                }
            }
        }
        fs.stat(target_rel)?
            .or(root_stamp)
            .ok_or_else(|| "Empty operation tree".into())
    }

    fn remove_verified(&self, fs: &impl WorkspaceFs, base_rel: &str) -> Result<(), String> {
        self.verify_unchanged(fs, base_rel)?;
        let mut removed: Vec<&CapturedNode> = Vec::with_capacity(self.nodes.len());
        // Remove recoverable files first, then any uncaptured (>16 MiB) files, and finally
        // directories from deepest child to root. Because `removed` records files first and
        // directories from deepest to shallowest, `removed.into_iter().rev()` always recreates
        // outer directories before inner directories and all directories before their files.
        let removal_order = self
            .nodes
            .iter()
            .rev()
            .filter(|n| !n.dir && n.data.is_some())
            .chain(
                self.nodes
                    .iter()
                    .rev()
                    .filter(|n| !n.dir && n.data.is_none()),
            )
            .chain(self.nodes.iter().rev().filter(|n| n.dir));

        for node in removal_order {
            let path = join_rel(base_rel, &node.relative);
            let step = if node.dir {
                fs.remove_dir_empty(&path)
            } else {
                fs.remove_file(&path)
            };
            if let Err(err) = step {
                let mut rollback_err = false;
                for prev in removed.into_iter().rev() {
                    let restore_path = join_rel(base_rel, &prev.relative);
                    let restored = if prev.dir {
                        fs.create_dir_new(&restore_path).map(|_| ())
                    } else if let Some(data) = &prev.data {
                        fs.create_file_new(&restore_path, data).map(|_| ())
                    } else {
                        Err("exceeded undo backup budget".into())
                    };
                    if restored.is_err() {
                        rollback_err = true;
                    }
                }
                if rollback_err {
                    return Err(format!("{err} (rollback incomplete)"));
                }
                return Err(err);
            }
            removed.push(node);
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct InverseAction {
    op: VfsOperation,
    tree: Option<CapturedTree>,
    use_system_trash: bool,
}

#[derive(Clone, Debug)]
struct InverseBatch {
    actions: Vec<InverseAction>,
    /// Newly created intermediate parent folders that may be pruned if still empty.
    cleanup_parents: Vec<String>,
}

/// Reversible step returned by `VfsJournal::apply` and `VfsStep::reverse`.
pub struct VfsStep {
    operations: Vec<VfsOperation>,
    inverse: Option<InverseBatch>,
    claimed: AtomicBool,
}

impl std::fmt::Debug for VfsStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VfsStep")
            .field("operations", &self.operations)
            .field("reversible", &self.reversible())
            .finish()
    }
}

impl VfsStep {
    pub fn operations(&self) -> &[VfsOperation] {
        &self.operations
    }

    pub fn reversible(&self) -> bool {
        self.inverse.is_some() && !self.claimed.load(Ordering::Acquire)
    }

    pub fn retained_bytes(&self) -> usize {
        let Some(inv) = &self.inverse else { return 0 };
        inv.actions
            .iter()
            .flat_map(|a| a.tree.iter())
            .flat_map(|t| &t.nodes)
            .map(|n| n.relative.len() + n.data.as_ref().map_or(0, |b| b.len()))
            .sum()
    }

    /// Execute the inverse batch against `fs`, returning a redo `VfsStep`.
    /// Fails closed without mutating unrelated user edits if any target file changed.
    pub fn reverse(&self, fs: &impl WorkspaceFs) -> Result<Self, String> {
        let batch = self
            .inverse
            .as_ref()
            .ok_or("Files exceed the 16 MiB undo limit")?;
        if self.claimed.swap(true, Ordering::AcqRel) {
            return Err("File operation already reversed".into());
        }
        let result = execute_batch(fs, batch, TrashPolicy::RequireReversibleOrSystemTrash);
        if result.is_err() {
            self.claimed.store(false, Ordering::Release);
        }
        result
    }
}

/// Stateless entry point for applying grouped, reversible `VfsOperation`s.
pub struct VfsJournal;

impl VfsJournal {
    pub fn apply(fs: &impl WorkspaceFs, operations: Vec<VfsOperation>) -> Result<VfsStep, String> {
        Self::apply_with_policy(fs, operations, TrashPolicy::RequireReversibleOrSystemTrash)
    }

    pub fn apply_with_policy(
        fs: &impl WorkspaceFs,
        operations: Vec<VfsOperation>,
        trash_policy: TrashPolicy,
    ) -> Result<VfsStep, String> {
        if operations.is_empty() {
            return Err("Select a file or folder".into());
        }
        check_disjoint(&operations)?;
        let mut budget = VFS_UNDO_DATA_LIMIT;
        let mut node_budget = VFS_NODE_LIMIT;
        let mut actions = Vec::with_capacity(operations.len());
        for op in operations {
            op.validate(fs)?;
            let tree = if let Some(src) = &op.source {
                let captured = CapturedTree::capture(fs, src, &mut budget, node_budget)?;
                node_budget = node_budget.saturating_sub(captured.nodes.len());
                if op.kind == Kind::Trash
                    && !captured.complete()
                    && !fs.supports_system_trash()
                    && trash_policy == TrashPolicy::RequireReversibleOrSystemTrash
                {
                    return Err(
                        "Files exceed the 16 MiB remote undo limit · confirm permanent deletion"
                            .into(),
                    );
                }
                Some(captured)
            } else {
                None
            };
            actions.push(InverseAction {
                use_system_trash: op.kind == Kind::Trash && fs.supports_system_trash(),
                op,
                tree,
            });
        }
        let batch = InverseBatch {
            actions,
            cleanup_parents: Vec::new(),
        };
        execute_batch(fs, &batch, trash_policy)
    }
}

fn check_disjoint(operations: &[VfsOperation]) -> Result<(), String> {
    let mut endpoints: Vec<(&str, bool)> = Vec::new();
    for op in operations {
        op.validate_shape()?;
        for (path, write) in op
            .source
            .as_deref()
            .map(|p| (p, op.kind != Kind::Copy))
            .into_iter()
            .chain(op.target.as_deref().map(|p| (p, true)))
        {
            if endpoints.iter().any(|&(other, other_write)| {
                (write || other_write)
                    && (is_same_or_descendant(path, other) || is_same_or_descendant(other, path))
            }) {
                return Err("Overlapping paths in one file operation batch".into());
            }
            endpoints.push((path, write));
        }
    }
    Ok(())
}

fn collect_missing_parents(
    fs: &impl WorkspaceFs,
    actions: &[InverseAction],
) -> Result<Vec<String>, String> {
    let mut missing = BTreeSet::new();
    for action in actions {
        if matches!(action.op.kind, Kind::File | Kind::Folder)
            && let Some(target) = &action.op.target
        {
            let mut cur = parent_rel(target);
            while !cur.is_empty() {
                match fs.stat(cur)? {
                    Some(info) if info.dir => break,
                    Some(_) => return Err("Parent path is not a directory".into()),
                    None => {
                        missing.insert(cur.to_owned());
                        cur = parent_rel(cur);
                    }
                }
            }
        }
    }
    let mut ordered: Vec<String> = missing.into_iter().collect();
    ordered.sort_by_key(|p| (p.matches('/').count(), p.clone()));
    Ok(ordered)
}

fn execute_batch(
    fs: &impl WorkspaceFs,
    batch: &InverseBatch,
    trash_policy: TrashPolicy,
) -> Result<VfsStep, String> {
    // 1. Preflight every action before mutating anything.
    for action in &batch.actions {
        if matches!(action.op.kind, Kind::File | Kind::Folder) {
            action.op.validate_shape()?;
            let dst = action.op.target.as_deref().ok_or(CHANGED)?;
            if fs.stat(dst)?.is_some() {
                return Err("The destination already exists".into());
            }
        } else {
            let strict_stamp = action.tree.as_ref().is_none_or(|t| !t.complete());
            action.op.validate_with_mode(fs, strict_stamp)?;
        }
        if let Some(src) = &action.op.source {
            action
                .tree
                .as_ref()
                .ok_or(CHANGED)?
                .verify_unchanged(fs, src)?;
        }
    }

    // 2. Create any missing intermediate parent directories for `File` / `Folder`.
    let missing_parents = collect_missing_parents(fs, &batch.actions)?;
    let mut created_parents: Vec<String> = Vec::new();
    for dir in &missing_parents {
        if let Err(err) = fs.create_dir_new(dir) {
            for created in created_parents.iter().rev() {
                let _ = fs.remove_dir_empty(created);
            }
            return Err(err);
        }
        created_parents.push(dir.clone());
    }

    // 3. Execute actions in order; roll back already-completed actions on failure.
    let mut forward_ops = Vec::with_capacity(batch.actions.len());
    let mut completed_inverses: Vec<InverseAction> = Vec::with_capacity(batch.actions.len());
    let mut inverse_budget = VFS_UNDO_DATA_LIMIT;
    let mut reversible = true;

    for action in &batch.actions {
        match execute_single(fs, action, trash_policy, &mut inverse_budget) {
            Ok(inv) => {
                // Every inverse except `Kind::Move` (`Kind::File`, `Kind::Folder`, and `Kind::Trash`
                // produced by `File`/`Folder`/`Copy`) requires a complete captured tree in order for
                // `VfsStep::reverse` to pass `RequireReversibleOrSystemTrash` and produce a redo step.
                let needs_snapshot = inv.op.kind != Kind::Move;
                reversible &= !inv.use_system_trash
                    && (!needs_snapshot || inv.tree.as_ref().is_some_and(CapturedTree::complete));
                forward_ops.push(action.op.clone());
                completed_inverses.push(inv);
            }
            Err(err) => {
                for done in completed_inverses.iter().rev() {
                    let mut rollback_budget = 0;
                    let _ = execute_single(
                        fs,
                        done,
                        TrashPolicy::AllowPermanentOverLimit,
                        &mut rollback_budget,
                    );
                }
                for created in created_parents.iter().rev() {
                    let _ = fs.remove_dir_empty(created);
                }
                return Err(err);
            }
        }
    }

    // 4. Prune implicit intermediate parents from a reversed creation if now empty.
    for dir in batch.cleanup_parents.iter().rev() {
        let _ = fs.remove_dir_empty(dir);
    }

    completed_inverses.reverse();
    Ok(VfsStep {
        operations: forward_ops,
        inverse: reversible.then_some(InverseBatch {
            actions: completed_inverses,
            cleanup_parents: created_parents,
        }),
        claimed: AtomicBool::new(false),
    })
}

fn execute_single(
    fs: &impl WorkspaceFs,
    action: &InverseAction,
    trash_policy: TrashPolicy,
    inverse_budget: &mut usize,
) -> Result<InverseAction, String> {
    let op = &action.op;
    match op.kind {
        Kind::Move => {
            let from = op.source.as_deref().ok_or(CHANGED)?;
            let to = op.target.as_deref().ok_or(CHANGED)?;
            let new_stamp = fs.rename_exclusive(from, to)?;
            Ok(InverseAction {
                op: VfsOperation {
                    kind: Kind::Move,
                    source: Some(to.to_owned()),
                    target: Some(from.to_owned()),
                    directory: op.directory,
                    stamp: Some(new_stamp),
                },
                tree: action.tree.clone(),
                use_system_trash: false,
            })
        }
        Kind::File | Kind::Folder | Kind::Copy => {
            let to = op.target.as_deref().ok_or(CHANGED)?;
            let (new_stamp, captured) = if let Some(tree) = &action.tree {
                let stamp = tree.materialize(fs, to, op.source.as_deref())?;
                let fresh = CapturedTree::capture(fs, to, inverse_budget, tree.nodes.len() + 1)?;
                (stamp, fresh)
            } else if op.directory {
                let stamp = fs.create_dir_new(to)?;
                let mut zero_budget = 0;
                let fresh = CapturedTree::capture(fs, to, &mut zero_budget, 1)?;
                (stamp, fresh)
            } else {
                let stamp = fs.create_file_new(to, &[])?;
                let mut zero_budget = 0;
                let fresh = CapturedTree::capture(fs, to, &mut zero_budget, 1)?;
                (stamp, fresh)
            };
            Ok(InverseAction {
                op: VfsOperation {
                    kind: Kind::Trash,
                    source: Some(to.to_owned()),
                    target: None,
                    directory: op.directory,
                    stamp: Some(new_stamp),
                },
                tree: Some(captured),
                // Undoing a creation/copy removes only the journal-verified nodes,
                // never polluting the user's OS Recycle Bin.
                use_system_trash: false,
            })
        }
        Kind::Trash => {
            let from = op.source.as_deref().ok_or(CHANGED)?;
            let tree = action.tree.as_ref().ok_or(CHANGED)?;
            if action.use_system_trash {
                tree.verify_unchanged(fs, from)?;
                fs.system_trash(from)?;
            } else {
                if !tree.complete() && trash_policy == TrashPolicy::RequireReversibleOrSystemTrash {
                    return Err(
                        "Files exceed the 16 MiB remote undo limit · confirm permanent deletion"
                            .into(),
                    );
                }
                tree.remove_verified(fs, from)?;
            }
            let used: usize = tree
                .nodes
                .iter()
                .filter_map(|n| n.data.as_ref())
                .map(|b| b.len())
                .sum();
            *inverse_budget = inverse_budget.saturating_sub(used);
            let restore_kind = if op.directory {
                Kind::Folder
            } else {
                Kind::File
            };
            Ok(InverseAction {
                op: VfsOperation {
                    kind: restore_kind,
                    source: None,
                    target: Some(from.to_owned()),
                    directory: op.directory,
                    stamp: None,
                },
                tree: Some(tree.clone()),
                use_system_trash: false,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap};

    #[derive(Clone)]
    enum MemNode {
        Dir(u64),
        File(u64, Vec<u8>),
    }

    /// Simulated remote POSIX SFTP filesystem (no local OS paths, no system Trash)
    /// for testing `VfsJournal` parity across remote `arcnix` hosts.
    struct MemorySftpFs {
        clock: RefCell<u64>,
        nodes: RefCell<BTreeMap<String, MemNode>>,
    }

    impl MemorySftpFs {
        fn new() -> Self {
            let mut nodes = BTreeMap::new();
            nodes.insert(String::new(), MemNode::Dir(1));
            Self {
                clock: RefCell::new(2),
                nodes: RefCell::new(nodes),
            }
        }

        fn tick(&self) -> u64 {
            let mut c = self.clock.borrow_mut();
            let now = *c;
            *c += 1;
            now
        }

        fn stamp_of(node: &MemNode) -> VfsStamp {
            match node {
                MemNode::Dir(rev) => VfsStamp {
                    dir: true,
                    len: 0,
                    modified_nanos: Some(u128::from(*rev)),
                    identity: Some((1, *rev)),
                },
                MemNode::File(rev, data) => VfsStamp {
                    dir: false,
                    len: data.len() as u64,
                    modified_nanos: Some(u128::from(*rev)),
                    identity: Some((1, *rev)),
                },
            }
        }

        fn external_write(&self, rel: &str, bytes: &[u8]) {
            let rev = self.tick();
            self.nodes
                .borrow_mut()
                .insert(rel.to_owned(), MemNode::File(rev, bytes.to_vec()));
        }
    }

    impl WorkspaceFs for MemorySftpFs {
        fn stat(&self, rel: &str) -> Result<Option<VfsStamp>, String> {
            if !rel.is_empty() {
                normalize_vfs_rel_path(rel)?;
            }
            Ok(self.nodes.borrow().get(rel).map(Self::stamp_of))
        }

        fn list_dir(&self, rel: &str) -> Result<Vec<String>, String> {
            if !rel.is_empty() {
                normalize_vfs_rel_path(rel)?;
            }
            let nodes = self.nodes.borrow();
            match nodes.get(rel) {
                Some(MemNode::Dir(_)) => {}
                _ => return Err("Not a directory".into()),
            }
            let mut out = Vec::new();
            for key in nodes.keys() {
                if !key.is_empty() && parent_rel(key) == rel {
                    let leaf = key.rsplit_once('/').map_or(key.as_str(), |(_, n)| n);
                    out.push(leaf.to_owned());
                }
            }
            out.sort();
            Ok(out)
        }

        fn read_file(&self, rel: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
            let norm = normalize_vfs_rel_path(rel)?;
            match self.nodes.borrow().get(&norm) {
                Some(MemNode::File(_, data)) if data.len() <= max_bytes => Ok(data.clone()),
                Some(MemNode::File(_, _)) => Err("File exceeds max_bytes".into()),
                _ => Err("File not found".into()),
            }
        }

        fn create_file_new(&self, rel: &str, contents: &[u8]) -> Result<VfsStamp, String> {
            let norm = normalize_vfs_rel_path(rel)?;
            let mut nodes = self.nodes.borrow_mut();
            if nodes.contains_key(&norm) {
                return Err("Destination already exists".into());
            }
            let p = parent_rel(&norm);
            if !matches!(nodes.get(p), Some(MemNode::Dir(_))) {
                return Err("Missing parent directory".into());
            }
            let node = MemNode::File(self.tick(), contents.to_vec());
            let stamp = Self::stamp_of(&node);
            nodes.insert(norm, node);
            Ok(stamp)
        }

        fn create_dir_new(&self, rel: &str) -> Result<VfsStamp, String> {
            let norm = normalize_vfs_rel_path(rel)?;
            let mut nodes = self.nodes.borrow_mut();
            if nodes.contains_key(&norm) {
                return Err("Directory already exists".into());
            }
            let p = parent_rel(&norm);
            if !matches!(nodes.get(p), Some(MemNode::Dir(_))) {
                return Err("Missing parent directory".into());
            }
            let node = MemNode::Dir(self.tick());
            let stamp = Self::stamp_of(&node);
            nodes.insert(norm, node);
            Ok(stamp)
        }

        fn rename_exclusive(&self, from: &str, to: &str) -> Result<VfsStamp, String> {
            let src = normalize_vfs_rel_path(from)?;
            let dst = normalize_vfs_rel_path(to)?;
            let mut nodes = self.nodes.borrow_mut();
            if !nodes.contains_key(&src) {
                return Err("Missing source".into());
            }
            if nodes.contains_key(&dst) {
                return Err("Destination already exists".into());
            }
            let dst_parent = parent_rel(&dst);
            if !matches!(nodes.get(dst_parent), Some(MemNode::Dir(_))) {
                return Err("Missing destination parent".into());
            }
            let keys: Vec<String> = nodes
                .keys()
                .filter(|k| is_same_or_descendant(k, &src))
                .cloned()
                .collect();
            let mut moved = Vec::new();
            for k in keys {
                let val = nodes.remove(&k).unwrap();
                let suffix = &k[src.len()..];
                moved.push((format!("{dst}{suffix}"), val));
            }
            let mut root_stamp = None;
            for (new_key, val) in moved {
                if new_key == dst {
                    root_stamp = Some(Self::stamp_of(&val));
                }
                nodes.insert(new_key, val);
            }
            Ok(root_stamp.unwrap())
        }

        fn remove_file(&self, rel: &str) -> Result<(), String> {
            let norm = normalize_vfs_rel_path(rel)?;
            let mut nodes = self.nodes.borrow_mut();
            if !matches!(nodes.get(&norm), Some(MemNode::File(..))) {
                return Err("Not a regular file".into());
            }
            nodes.remove(&norm);
            Ok(())
        }

        fn remove_dir_empty(&self, rel: &str) -> Result<(), String> {
            let norm = normalize_vfs_rel_path(rel)?;
            let mut nodes = self.nodes.borrow_mut();
            if !matches!(nodes.get(&norm), Some(MemNode::Dir(_))) {
                return Err("Not a directory".into());
            }
            if nodes
                .keys()
                .any(|k| k != &norm && is_same_or_descendant(k, &norm))
            {
                return Err("Directory is not empty".into());
            }
            nodes.remove(&norm);
            Ok(())
        }
    }

    #[test]
    fn path_validation_blocks_traversal_git_reserved_names_and_backslashes() {
        assert_eq!(
            normalize_vfs_rel_path("crates/app/main.rs").unwrap(),
            "crates/app/main.rs"
        );
        for bad in [
            "",
            "/",
            "/abs/path",
            "trailing/",
            "./a",
            "../escape",
            "a/../b",
            "a//b",
            r"win\sep",
            ".git",
            "sub/.GIT/config",
            "CON.txt",
            "nul",
            "bad:stream",
            "trailing. ",
        ] {
            assert!(normalize_vfs_rel_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn remote_sftp_vfs_round_trips_undo_redo_and_fails_closed_on_external_drift() {
        let sftp = MemorySftpFs::new();

        // 1. Create nested file with implicit intermediate parents (`src/net/ssh.rs`),
        // then undo (pruning empty `src/net` and `src`) and redo.
        let create = VfsOperation::prepare(&sftp, Kind::File, None, "src/net/ssh.rs").unwrap();
        let step1 = VfsJournal::apply(&sftp, vec![create]).unwrap();
        assert!(sftp.stat("src/net/ssh.rs").unwrap().is_some());

        let redo1 = step1.reverse(&sftp).unwrap();
        // Double reverse is rejected.
        assert!(step1.reverse(&sftp).is_err());
        assert!(sftp.stat("src/net/ssh.rs").unwrap().is_none());
        assert!(sftp.stat("src").unwrap().is_none());

        let step1_again = redo1.reverse(&sftp).unwrap();
        assert!(sftp.stat("src/net/ssh.rs").unwrap().is_some());
        sftp.external_write("src/net/ssh.rs", b"pub fn connect() {}\n");
        // External edit after file creation prevents undo from deleting user work!
        assert!(step1_again.reverse(&sftp).is_err());
        assert_eq!(
            sftp.read_file("src/net/ssh.rs", 1024).unwrap(),
            b"pub fn connect() {}\n"
        );

        // 2. Copy, Move, and journal-backed remote Trash + Undo/Redo of a nested Unicode folder.
        sftp.external_write("src/net/配置.toml", b"port = 22\n");
        let copy_op =
            VfsOperation::prepare(&sftp, Kind::Copy, Some("src/net"), "src/backup").unwrap();
        let copy_step = VfsJournal::apply(&sftp, vec![copy_op]).unwrap();
        assert_eq!(
            sftp.read_file("src/backup/配置.toml", 1024).unwrap(),
            b"port = 22\n"
        );

        let move_op =
            VfsOperation::prepare(&sftp, Kind::Move, Some("src/backup"), "src/archive").unwrap();
        let move_step = VfsJournal::apply(&sftp, vec![move_op]).unwrap();
        assert!(sftp.stat("src/backup").unwrap().is_none());

        let trash_op = VfsOperation::prepare(&sftp, Kind::Trash, Some("src/archive"), "").unwrap();
        let trash_step = VfsJournal::apply(&sftp, vec![trash_op]).unwrap();
        assert!(sftp.stat("src/archive").unwrap().is_none());

        // Undo Trash -> Undo Move -> Undo Copy restores exact original tree.
        let redo_trash = trash_step.reverse(&sftp).unwrap();
        assert_eq!(
            sftp.read_file("src/archive/ssh.rs", 1024).unwrap(),
            b"pub fn connect() {}\n"
        );
        let _ = redo_trash;
        move_step.reverse(&sftp).unwrap();
        assert!(sftp.stat("src/backup/配置.toml").unwrap().is_some());
        copy_step.reverse(&sftp).unwrap();
        assert!(sftp.stat("src/backup").unwrap().is_none());
        assert!(sftp.stat("src/net/ssh.rs").unwrap().is_some());

        // 3. Remote Trash > 16 MiB fails closed unless `AllowPermanentOverLimit` is explicit.
        sftp.external_write("big.bin", &vec![7u8; VFS_UNDO_DATA_LIMIT + 64]);
        let trash_big = VfsOperation::prepare(&sftp, Kind::Trash, Some("big.bin"), "").unwrap();
        assert!(VfsJournal::apply(&sftp, vec![trash_big.clone()]).is_err());
        assert!(sftp.stat("big.bin").unwrap().is_some());
        let perm_step = VfsJournal::apply_with_policy(
            &sftp,
            vec![trash_big],
            TrashPolicy::AllowPermanentOverLimit,
        )
        .unwrap();
        assert!(!perm_step.reversible());
        assert!(sftp.stat("big.bin").unwrap().is_none());
    }

    #[test]
    fn local_workspace_fs_enforces_no_clobber_and_reversible_journal_on_disk() {
        let temp = tempfile::tempdir().unwrap();
        let fs = LocalWorkspaceFs::new(temp.path())
            .unwrap()
            .with_system_trash(false);

        let create = VfsOperation::prepare(&fs, Kind::File, None, "pkg/mod.rs").unwrap();
        let created = VfsJournal::apply(&fs, vec![create]).unwrap();
        let redo_create = created.reverse(&fs).unwrap();
        assert!(!fs.root().join("pkg").exists());
        let _recreated = redo_create.reverse(&fs).unwrap();
        fs::write(fs.root().join("pkg/mod.rs"), b"pub mod api;\n").unwrap();

        let dup = VfsOperation::prepare(&fs, Kind::Copy, Some("pkg"), "pkg_copy").unwrap();
        let copied = VfsJournal::apply(&fs, vec![dup]).unwrap();
        assert_eq!(
            fs.read_file("pkg_copy/mod.rs", 1024).unwrap(),
            b"pub mod api;\n"
        );

        // Concurrent destination creation blocks exclusive move.
        let planned_move =
            VfsOperation::prepare(&fs, Kind::Move, Some("pkg_copy"), "pkg_moved").unwrap();
        fs.create_dir_new("pkg_moved").unwrap();
        assert!(VfsJournal::apply(&fs, vec![planned_move]).is_err());
        fs.remove_dir_empty("pkg_moved").unwrap();

        copied.reverse(&fs).unwrap();
        assert!(!fs.root().join("pkg_copy").exists());
    }

    #[test]
    fn partial_remote_trash_failure_rolls_back_removed_files_and_subdirectories() {
        struct FailingRemoveFs {
            inner: MemorySftpFs,
            fail_on: String,
        }

        impl WorkspaceFs for FailingRemoveFs {
            fn stat(&self, rel: &str) -> Result<Option<VfsStamp>, String> {
                self.inner.stat(rel)
            }
            fn list_dir(&self, rel: &str) -> Result<Vec<String>, String> {
                self.inner.list_dir(rel)
            }
            fn read_file(&self, rel: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
                self.inner.read_file(rel, max_bytes)
            }
            fn create_file_new(&self, rel: &str, contents: &[u8]) -> Result<VfsStamp, String> {
                self.inner.create_file_new(rel, contents)
            }
            fn create_dir_new(&self, rel: &str) -> Result<VfsStamp, String> {
                self.inner.create_dir_new(rel)
            }
            fn rename_exclusive(&self, from: &str, to: &str) -> Result<VfsStamp, String> {
                self.inner.rename_exclusive(from, to)
            }
            fn remove_file(&self, rel: &str) -> Result<(), String> {
                if rel == self.fail_on {
                    return Err("simulated offline".into());
                }
                self.inner.remove_file(rel)
            }
            fn remove_dir_empty(&self, rel: &str) -> Result<(), String> {
                if rel == self.fail_on {
                    return Err("simulated dir lock".into());
                }
                self.inner.remove_dir_empty(rel)
            }
        }

        // 1. Mid-directory file removal failure (`review/b` and `review/sub/c` removed before `review/a` fails).
        let fs = FailingRemoveFs {
            inner: MemorySftpFs::new(),
            fail_on: "review/a".into(),
        };
        fs.create_dir_new("review").unwrap();
        fs.create_file_new("review/a", b"one").unwrap();
        fs.create_file_new("review/b", b"two").unwrap();
        fs.create_dir_new("review/sub").unwrap();
        fs.create_file_new("review/sub/c", b"three").unwrap();

        let op = VfsOperation::prepare(&fs, Kind::Trash, Some("review"), "").unwrap();
        assert!(VfsJournal::apply(&fs, vec![op]).is_err());
        assert_eq!(fs.read_file("review/a", 16).unwrap(), b"one");
        assert_eq!(
            fs.read_file("review/b", 16).unwrap(),
            b"two",
            "sibling file deleted before error must be restored"
        );
        assert_eq!(
            fs.read_file("review/sub/c", 16).unwrap(),
            b"three",
            "nested file deleted before error must be restored"
        );

        // 2. Directory removal failure after all files and inner directories were already unlinked.
        let fs_dir = FailingRemoveFs {
            inner: MemorySftpFs::new(),
            fail_on: "review".into(),
        };
        fs_dir.create_dir_new("review").unwrap();
        fs_dir.create_dir_new("review/sub").unwrap();
        fs_dir.create_file_new("review/sub/c", b"nested").unwrap();
        let op_dir = VfsOperation::prepare(&fs_dir, Kind::Trash, Some("review"), "").unwrap();
        assert!(VfsJournal::apply(&fs_dir, vec![op_dir]).is_err());
        assert_eq!(fs_dir.read_file("review/sub/c", 16).unwrap(), b"nested");
    }

    #[test]
    fn over_limit_copy_is_not_advertised_reversible_while_over_limit_move_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let local = LocalWorkspaceFs::new(tmp.path())
            .unwrap()
            .with_system_trash(false);
        fs::write(tmp.path().join("file"), vec![b'x'; VFS_UNDO_DATA_LIMIT + 1]).unwrap();

        // 1. Over-limit `Kind::Copy` cannot retain an undo snapshot and must report `!reversible()`.
        let copy_op = VfsOperation::prepare(&local, Kind::Copy, Some("file"), "copy").unwrap();
        let copy_step = VfsJournal::apply(&local, vec![copy_op]).unwrap();
        assert!(tmp.path().join("copy").is_file());
        assert!(
            !copy_step.reversible(),
            "over-limit copy without full snapshot must not advertise reversible()"
        );
        assert!(copy_step.reverse(&local).is_err());

        // 2. Over-limit `Kind::Move` only needs `rename_exclusive` and remains reversible + redoable.
        let move_op = VfsOperation::prepare(&local, Kind::Move, Some("copy"), "moved").unwrap();
        let move_step = VfsJournal::apply(&local, vec![move_op]).unwrap();
        assert!(move_step.reversible());
        let redo_move = move_step.reverse(&local).unwrap();
        assert!(tmp.path().join("copy").is_file());
        assert!(!tmp.path().join("moved").exists());
        assert!(redo_move.reversible());
        redo_move.reverse(&local).unwrap();
        assert!(tmp.path().join("moved").is_file());

        // 3. Multi-copy batch whose combined bytes exceed `VFS_UNDO_DATA_LIMIT` also reports `!reversible()`.
        let half = (VFS_UNDO_DATA_LIMIT / 2) + 1024;
        let sftp = MemorySftpFs::new();
        sftp.external_write("p1.bin", &vec![1u8; half]);
        sftp.external_write("p2.bin", &vec![2u8; half]);
        let c1 = VfsOperation::prepare(&sftp, Kind::Copy, Some("p1.bin"), "c1.bin").unwrap();
        let c2 = VfsOperation::prepare(&sftp, Kind::Copy, Some("p2.bin"), "c2.bin").unwrap();
        let batch_step = VfsJournal::apply(&sftp, vec![c1, c2]).unwrap();
        assert!(batch_step.retained_bytes() <= VFS_UNDO_DATA_LIMIT);
        assert!(!batch_step.reversible());
    }
}
