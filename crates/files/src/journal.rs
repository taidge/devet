//! Reversible file operation groups.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{DefaultHasher, Hasher},
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const DATA_LIMIT: usize = 16 * 1024 * 1024;
const NODE_LIMIT: usize = 10_000;
const CHANGED: &str = "Files changed outside this operation · refresh the Explorer";

/// Only the inverse is retained. It owns no files, open handles or staging
/// directories. Dropping the history cannot delete anything from disk.
pub struct Step {
    operations: Vec<Operation>,
    inverse: Option<Mutex<Batch>>,
    restored: BTreeMap<Parent, Restored>,
    claimed: AtomicBool,
}

impl std::fmt::Debug for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Step")
            .field("operations", &self.operations)
            .field("reversible", &self.reversible())
            .finish()
    }
}

impl Step {
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    pub fn reversible(&self) -> bool {
        self.inverse.is_some() && !self.claimed.load(Ordering::Acquire)
    }

    /// Match an editor opened after this operation, possibly after further
    /// renames. This only identifies a candidate. reverse() still verifies
    /// every path and content digest before changing the filesystem.
    pub fn owns_file(&self, recorded: &Path, current: &Path) -> bool {
        if !self.reversible() {
            return false;
        }
        let Some(batch) = self.inverse.as_ref().and_then(|b| b.try_lock().ok()) else {
            return false;
        };
        let Some(action) = batch
            .actions
            .iter()
            .find(|a| a.op.source.as_deref() == Some(recorded) && !a.op.directory)
        else {
            return false;
        };
        let Some(node) = action.tree.as_ref().and_then(|tree| tree.nodes.first()) else {
            return false;
        };
        if !current.starts_with(&action.op.root) {
            return false;
        }
        stat(current).is_ok_and(|stamp| {
            stamp == node.stamp && identity(current, &stamp).is_ok_and(|id| id == node.id)
        })
    }

    pub fn retained_bytes(&self) -> usize {
        let operation_bytes = self
            .operations
            .iter()
            .map(|op| {
                size_of::<Operation>()
                    + op.root.as_os_str().len()
                    + op.source
                        .iter()
                        .chain(&op.target)
                        .map(|p| p.as_os_str().len())
                        .sum::<usize>()
            })
            .sum::<usize>();
        let overhead = size_of::<Self>()
            + self.restored.len() * (size_of::<Parent>() + size_of::<Restored>() + 32);
        let Some(batch) = &self.inverse else {
            return overhead + operation_bytes;
        };
        let batch = batch.lock().unwrap();
        overhead
            + operation_bytes * 2
            + batch
                .actions
                .iter()
                .map(|action| {
                    size_of::<Action>()
                        + action
                            .tree
                            .iter()
                            .flat_map(|t| &t.nodes)
                            .map(|node| {
                                size_of::<Node>()
                                    + node.relative.as_os_str().len()
                                    + node.data.as_ref().map_or(0, |data| data.len())
                            })
                            .sum::<usize>()
                })
                .sum::<usize>()
            + batch
                .parents
                .keys()
                .chain(&batch.cleanup)
                .chain(batch.removed.keys())
                .map(|p| size_of::<Parent>() + size_of::<PathBuf>() + p.as_os_str().len())
                .sum::<usize>()
    }

    pub fn reverse(&self) -> Result<Self, String> {
        let batch = self
            .inverse
            .as_ref()
            .ok_or("Files exceed the 16 MiB undo limit")?;
        if self.claimed.swap(true, Ordering::AcqRel) {
            return Err("File operation already reversed".into());
        }
        let result = batch.lock().unwrap().execute();
        if result.is_err() {
            self.claimed.store(false, Ordering::Release);
        }
        result
    }

    /// A replay regenerates inode/file IDs when it reconstructs a snapshot.
    /// Follow only those known transitions, including across intermediate
    /// renames. Never grant trust based on a matching pathname or text alone.
    pub fn rebind(&self, replay: &Step) {
        if replay.restored.is_empty() || self.operations[0].root != replay.operations[0].root {
            return;
        }
        let Some(inverse) = &self.inverse else { return };
        let mut batch = inverse.lock().unwrap();
        for id in batch.parents.values_mut().flatten() {
            if let Some(new) = replay.restored.get(id)
                && new.stamp.dir
            {
                *id = new.id.clone();
            }
        }
        for action in &mut batch.actions {
            let Some(tree) = &mut action.tree else {
                continue;
            };
            for node in &mut tree.nodes {
                if let Some(new) = replay.restored.get(&node.id)
                    && node.stamp.dir == new.stamp.dir
                    && (node.stamp.dir
                        || (node.stamp.len == new.stamp.len && node.digest == new.digest))
                {
                    node.id = new.id.clone();
                    node.stamp = new.stamp.clone();
                }
            }
            if action.op.source.is_some() {
                action.op.stamp = Some(tree.nodes[0].stamp.clone());
            }
        }
    }
}

struct Restored {
    id: Parent,
    stamp: Stamp,
    digest: u64,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Parent {
    created: Option<SystemTime>,
    #[cfg(any(unix, windows))]
    identity: (u64, u64),
}

#[cfg(windows)]
fn windows_identity(path: &Path) -> Result<(u64, u64), String> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        GetFileInformationByHandle,
    };
    let handle = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(io_error)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the borrowed handle and writable output struct outlive this call.
    if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    if info.dwFileAttributes & 0x400 != 0 {
        return Err("Cannot change a reparse point".into());
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    ))
}

fn identity(_path: &Path, meta: &Stamp) -> Result<Parent, String> {
    Ok(Parent {
        created: meta.created,
        #[cfg(unix)]
        identity: meta.identity,
        #[cfg(windows)]
        identity: windows_identity(_path)?,
    })
}

fn parent(path: &Path) -> Result<Option<Parent>, String> {
    if !present(path)? {
        return Ok(None);
    }
    let meta = stat(path)?;
    if !meta.dir {
        return Err("The parent is not a directory".into());
    }
    identity(path, &meta).map(Some)
}

struct Batch {
    actions: Vec<Action>,
    recycle: fn(&Path) -> Result<(), String>,
    parents: BTreeMap<PathBuf, Option<Parent>>,
    // Only implicit, newly created parents may be pruned, and only if empty.
    cleanup: BTreeSet<PathBuf>,
    removed: BTreeMap<PathBuf, Parent>,
}

struct Action {
    op: Operation,
    tree: Option<Tree>,
    // Distinguish a user-requested move to the system trash from undoing
    // a creation. The latter is already backed by this journal.
    recycle: bool,
}

#[derive(Clone)]
struct Tree {
    nodes: Vec<Node>,
}

#[derive(Clone)]
struct Node {
    relative: PathBuf,
    id: Parent,
    stamp: Stamp,
    permissions: fs::Permissions,
    digest: u64,
    data: Option<Arc<[u8]>>,
}

fn io_error(error: io::Error) -> String {
    error.to_string()
}

fn regular_file(path: &Path, expected: &Stamp) -> Result<fs::File, String> {
    let mut open = fs::OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "android"))]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    let file = open.open(path).map_err(io_error)?;
    if expected.dir || stamp(&file.metadata().map_err(io_error)?)? != *expected {
        return Err(CHANGED.into());
    }
    Ok(file)
}

fn contents(
    path: &Path,
    expected: &Stamp,
    budget: &mut usize,
) -> Result<(u64, Option<Arc<[u8]>>), String> {
    if expected.dir {
        return Ok((0, None));
    }
    let mut file = regular_file(path, expected)?;
    let mut data = (expected.len <= *budget as u64).then(|| {
        *budget -= expected.len as usize;
        Vec::with_capacity(expected.len as usize)
    });
    let mut digest = DefaultHasher::new();
    let mut buffer = [0; 32 * 1024];
    let mut remaining = expected.len;
    while remaining != 0 {
        let size = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..size]).map_err(io_error)?;
        digest.write(&buffer[..size]);
        if let Some(data) = &mut data {
            data.extend_from_slice(&buffer[..size]);
        }
        remaining -= size as u64;
    }
    if stamp(&file.metadata().map_err(io_error)?)? != *expected {
        return Err(CHANGED.into());
    }
    Ok((digest.finish(), data.map(Arc::from)))
}

fn child(base: &Path, relative: &Path) -> PathBuf {
    if relative.as_os_str().is_empty() {
        base.to_owned()
    } else {
        base.join(relative)
    }
}

impl Tree {
    fn capture(base: &Path, budget: &mut usize, limit: usize) -> Result<Self, String> {
        let mut nodes = Vec::new();
        let mut pending = vec![PathBuf::new()];
        while let Some(relative) = pending.pop() {
            if nodes.len() >= limit || relative.components().count() > 256 {
                return Err("Too many files or folders in one operation".into());
            }
            let path = child(base, &relative);
            let meta = fs::symlink_metadata(&path).map_err(io_error)?;
            let info = stamp(&meta)?;
            if info.dir {
                let start = pending.len();
                for entry in fs::read_dir(&path).map_err(io_error)? {
                    let name = entry.map_err(io_error)?.file_name();
                    if name.eq_ignore_ascii_case(".git") {
                        return Err("Cannot change a nested repository".into());
                    }
                    if nodes.len() + pending.len() + 1 >= limit {
                        return Err("Too many files or folders in one operation".into());
                    }
                    pending.push(relative.join(name));
                }
                pending[start..].sort_unstable_by(|a, b| b.cmp(a));
            }
            let (digest, data) = contents(&path, &info, budget)?;
            nodes.push(Node {
                relative,
                id: identity(&path, &info)?,
                stamp: info,
                permissions: meta.permissions(),
                digest,
                data,
            });
        }
        Ok(Self { nodes })
    }

    #[cfg(windows)]
    fn renamed(&mut self, path: &Path) {
        // NTFS name tunnelling can transfer a recently removed entry's
        // creation time onto a same-name replacement. Only adjust that
        // timestamp, and only while the volume and file index still match.
        let first = &mut self.nodes[0];
        if let Ok(info) = stat(path)
            && let Ok(current) = identity(path, &info)
            && current.identity == first.id.identity
        {
            first.stamp.created = info.created;
            first.id = current;
        }
    }

    fn complete(&self) -> bool {
        self.nodes.iter().all(|n| n.stamp.dir || n.data.is_some())
    }

    fn check(&self, base: &Path) -> Result<(), String> {
        let current = Self::capture(base, &mut 0, self.nodes.len())?;
        if current.nodes.len() != self.nodes.len()
            || self.nodes.iter().zip(current.nodes).any(|(a, b)| {
                // Editing and undoing a child also changes directory mtime.
                // Trust the directory's identity and the full ordered manifest.
                a.relative != b.relative
                    || a.id != b.id
                    || a.stamp.dir != b.stamp.dir
                    || (!a.stamp.dir && a.stamp != b.stamp)
                    || a.permissions != b.permissions
                    || a.digest != b.digest
            })
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    /// Materialize a copy or a restore inside a private staging directory.
    /// Large initial copies can stream from a verified source. Replays never
    /// read that source, which may no longer exist.
    fn write(&self, base: &Path, source: Option<&Path>) -> Result<Self, String> {
        for node in &self.nodes {
            let path = child(base, &node.relative);
            if node.stamp.dir {
                fs::create_dir(&path).map_err(io_error)?;
                continue;
            }
            let mut out = fs::File::create_new(&path).map_err(io_error)?;
            if let Some(data) = &node.data {
                out.write_all(data).map_err(io_error)?;
            } else {
                let from = child(source.ok_or("Missing file snapshot")?, &node.relative);
                let file = regular_file(&from, &node.stamp)?;
                if io::copy(&mut file.take(node.stamp.len), &mut out).map_err(io_error)?
                    != node.stamp.len
                {
                    return Err(CHANGED.into());
                }
            }
            out.flush().map_err(io_error)?;
        }
        for node in self.nodes.iter().rev() {
            fs::set_permissions(child(base, &node.relative), node.permissions.clone())
                .map_err(io_error)?;
        }
        let mut copy = Self::capture(base, &mut 0, self.nodes.len())?;
        if copy.nodes.len() != self.nodes.len() {
            return Err(CHANGED.into());
        }
        for (old, new) in self.nodes.iter().zip(&mut copy.nodes) {
            if old.relative != new.relative
                || old.stamp.dir != new.stamp.dir
                || (!old.stamp.dir && (old.stamp.len != new.stamp.len || old.digest != new.digest))
            {
                return Err(CHANGED.into());
            }
            new.data.clone_from(&old.data);
        }
        Ok(copy)
    }
}

impl Action {
    fn verify(&self) -> Result<(), String> {
        self.op.validate_paths()?;
        if let Some(source) = &self.op.source {
            self.tree.as_ref().ok_or(CHANGED)?.check(source)?;
        }
        Ok(())
    }

    fn execute(&self, recycle: fn(&Path) -> Result<(), String>) -> Result<Self, String> {
        self.verify()?;
        let op = &self.op;
        let (kind, source, target, tree) = match op.kind {
            Kind::Move => {
                let from = op.source.as_deref().ok_or(CHANGED)?;
                let to = op.target.as_deref().ok_or(CHANGED)?;
                rename(from, to).map_err(io_error)?;
                let tree = self.tree.clone();
                #[cfg(windows)]
                let tree = tree.map(|mut tree| {
                    tree.renamed(to);
                    tree
                });
                (Kind::Move, op.target.clone(), op.source.clone(), tree)
            }
            Kind::File | Kind::Folder | Kind::Copy => {
                let to = op.target.as_deref().ok_or(CHANGED)?;
                let stage = tempfile::tempdir_in(to.parent().ok_or(CHANGED)?).map_err(io_error)?;
                let path = stage.path().join("item");
                let tree = if let Some(tree) = &self.tree {
                    tree.write(&path, op.source.as_deref())?
                } else {
                    if op.directory {
                        fs::create_dir(&path).map_err(io_error)?;
                    } else {
                        fs::File::create_new(&path).map_err(io_error)?;
                    }
                    Tree::capture(&path, &mut 0, 1)?
                };
                self.verify()?;
                rename(&path, to).map_err(io_error)?;
                #[cfg(windows)]
                let tree = {
                    let mut tree = tree;
                    tree.renamed(to);
                    tree
                };
                (Kind::Trash, op.target.clone(), None, Some(tree))
            }
            Kind::Trash => {
                let from = op.source.as_deref().ok_or(CHANGED)?;
                if self.recycle {
                    recycle(from)?;
                } else {
                    let stage =
                        tempfile::tempdir_in(from.parent().ok_or(CHANGED)?).map_err(io_error)?;
                    let path = stage.path().join("item");
                    rename(from, &path).map_err(io_error)?;
                    // A writer may have won the race between verification and
                    // rename. Check the isolated object again before dropping it.
                    if let Err(error) = self.tree.as_ref().unwrap().check(&path) {
                        if rename(&path, from).is_err() {
                            let backup = stage.keep();
                            return Err(format!("{error} · Original kept at {}", backup.display()));
                        }
                        return Err(error);
                    }
                }
                let kind = if op.directory {
                    Kind::Folder
                } else {
                    Kind::File
                };
                (kind, None, op.source.clone(), self.tree.clone())
            }
        };
        let stamp = source
            .as_ref()
            .and_then(|_| tree.as_ref().map(|t| t.nodes[0].stamp.clone()));
        Ok(Self {
            op: Operation {
                kind,
                source,
                target,
                directory: op.directory,
                root: op.root.clone(),
                stamp,
            },
            tree,
            recycle: self.recycle,
        })
    }
}

fn recycle(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| e.to_string())?;
    if present(path)? {
        return Err("The file was not moved to Trash".into());
    }
    Ok(())
}

fn check_parents(parents: &BTreeMap<PathBuf, Option<Parent>>) -> Result<(), String> {
    for (path, expected) in parents {
        if parent(path)? != *expected {
            return Err(format!("Parent folder changed · {}", path.display()));
        }
    }
    Ok(())
}

fn prune(
    root: &Path,
    parents: &mut BTreeMap<PathBuf, Option<Parent>>,
    cleanup: &BTreeSet<PathBuf>,
) -> BTreeMap<PathBuf, Parent> {
    let mut removed = BTreeMap::new();
    // Do not touch a new occupant, even an empty folder with the same name.
    // remove_dir is intentionally non-recursive: a new sibling keeps its parent.
    for path in cleanup.iter().rev() {
        let Some(Some(expected)) = parents.get(path) else {
            continue;
        };
        if safe(root, path).is_ok()
            && parent(path).ok().flatten().as_ref() == Some(expected)
            && fs::remove_dir(path).is_ok()
        {
            removed.insert(path.clone(), expected.clone());
            parents.insert(path.clone(), None);
        }
    }
    removed
}

impl Batch {
    fn execute(&self) -> Result<Step, String> {
        let root = &self.actions[0].op.root;
        check_parents(&self.parents)?;
        for action in &self.actions {
            action.verify()?;
        }
        let mut parents = self.parents.clone();
        let mut created = BTreeSet::new();
        let mut restored = BTreeMap::new();
        let mut inverse = Vec::with_capacity(self.actions.len());
        let mut run = || -> Result<(), String> {
            for (path, expected) in &self.parents {
                if expected.is_some() {
                    continue;
                }
                safe(root, path)?;
                fs::create_dir(path).map_err(io_error)?;
                let id = parent(path)?.ok_or(CHANGED)?;
                parents.insert(path.clone(), Some(id.clone()));
                created.insert(path.clone());
                if let Some(original) = self.removed.get(path) {
                    restored.insert(
                        original.clone(),
                        Restored {
                            id,
                            stamp: stat(path)?,
                            digest: 0,
                        },
                    );
                }
            }
            for action in &self.actions {
                for path in action.op.source.iter().chain(&action.op.target) {
                    let folder = path.parent().ok_or(CHANGED)?;
                    if parent(folder)?.as_ref() != parents.get(folder).and_then(Option::as_ref) {
                        return Err(CHANGED.into());
                    }
                }
                let undo = action.execute(self.recycle)?;
                if matches!(action.op.kind, Kind::File | Kind::Folder | Kind::Move)
                    && let (Some(old), Some(new)) = (&action.tree, &undo.tree)
                {
                    for (old, new) in old.nodes.iter().zip(&new.nodes) {
                        if old.id == new.id && old.stamp == new.stamp {
                            continue;
                        }
                        restored.insert(
                            old.id.clone(),
                            Restored {
                                id: new.id.clone(),
                                stamp: new.stamp.clone(),
                                digest: new.digest,
                            },
                        );
                    }
                }
                inverse.push(undo);
            }
            Ok(())
        };
        if let Err(error) = run() {
            let mut failure = None;
            for action in inverse.iter().rev() {
                if let Err(rollback) = action.execute(self.recycle) {
                    failure.get_or_insert(rollback);
                }
            }
            prune(root, &mut parents, &created);
            return Err(match failure {
                Some(rollback) => format!("{error} · Rollback incomplete: {rollback}"),
                None => error,
            });
        }
        let removed = prune(root, &mut parents, &self.cleanup);
        let reversible = inverse.iter().all(|action| {
            action.op.kind == Kind::Move || action.tree.as_ref().is_some_and(Tree::complete)
        });
        Ok(Step {
            operations: self
                .actions
                .iter()
                .map(|action| action.op.clone())
                .collect(),
            inverse: reversible.then_some(Mutex::new(Batch {
                actions: inverse,
                parents,
                cleanup: created,
                recycle: self.recycle,
                removed,
            })),
            restored,
            claimed: AtomicBool::new(false),
        })
    }
}

fn overlap(paths: &mut BTreeSet<PathBuf>, path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    let path = PathBuf::from(path.to_string_lossy().to_lowercase());
    #[cfg(not(windows))]
    let path = path.to_owned();
    if path.ancestors().any(|p| paths.contains(p))
        || paths
            .range(path.clone()..)
            .next()
            .is_some_and(|p| p.starts_with(&path))
    {
        return Err("File operations overlap · choose distinct files and folders".into());
    }
    paths.insert(path);
    Ok(())
}

/// Apply an independent group, retaining the caller's order for UI updates.
/// A large copy or system deletion may succeed without an undo record.
pub fn apply(operations: Vec<Operation>) -> Result<Step, String> {
    apply_with(operations, recycle)
}

fn apply_with(
    operations: Vec<Operation>,
    trash: fn(&Path) -> Result<(), String>,
) -> Result<Step, String> {
    let root = operations.first().ok_or("No files selected")?.root.clone();
    if operations.len() > NODE_LIMIT {
        return Err("Too many files in one operation".into());
    }
    let mut paths = BTreeSet::new();
    let mut parents = BTreeMap::new();
    for op in &operations {
        if op.root != root {
            return Err("File operations must share a workspace".into());
        }
        op.validate()?;
        for path in op.source.iter().chain(&op.target) {
            overlap(&mut paths, path)?;
            for ancestor in path.ancestors().skip(1) {
                if parents.contains_key(ancestor) {
                    break;
                }
                parents.insert(ancestor.to_owned(), parent(ancestor)?);
                if ancestor == root {
                    break;
                }
            }
        }
    }
    let mut actions = Vec::with_capacity(operations.len());
    let mut budget = DATA_LIMIT;
    let mut remaining = NODE_LIMIT;
    for op in operations {
        let recycle = op.kind == Kind::Trash;
        let tree = if let Some(source) = &op.source {
            let tree = if op.kind == Kind::Move {
                Tree::capture(source, &mut 0, remaining)?
            } else {
                Tree::capture(source, &mut budget, remaining)?
            };
            if op.stamp.as_ref() != Some(&tree.nodes[0].stamp) {
                return Err(CHANGED.into());
            }
            remaining -= tree.nodes.len();
            if recycle && !tree.complete() && paths.len() > 1 {
                return Err("Move large items to Trash individually · group exceeds 16 MiB".into());
            }
            Some(tree)
        } else {
            remaining = remaining
                .checked_sub(1)
                .ok_or("Too many files in one operation")?;
            None
        };
        actions.push(Action { op, tree, recycle });
    }
    Batch {
        actions,
        parents,
        cleanup: BTreeSet::new(),
        removed: BTreeMap::new(),
        recycle: trash,
    }
    .execute()
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;
