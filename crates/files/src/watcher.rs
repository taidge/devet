//! Batch native notifications before handing them to the UI. Keep only
//! distinct paths, and collapse large checkouts/overflow to a single rescan.
use notify::{
    Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _,
    event::{ModifyKind, RenameMode},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// Names, modification times and contents cannot establish a move. Keep a
/// volume-local object number and its birth time where the filesystem has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    volume: u64,
    number: u64,
    created: Option<SystemTime>,
    pub directory: bool,
}

impl FileIdentity {
    pub fn has_birth_time(&self) -> bool {
        self.created.is_some()
    }

    pub fn read(root: &Path, path: &Path) -> Option<Self> {
        let relative = path.strip_prefix(root).ok()?;
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|c| !matches!(c, Component::Normal(name) if !super::excluded(name)))
        {
            return None;
        }
        let meta = fs::symlink_metadata(path).ok()?;
        if !(meta.is_dir() || meta.is_file()) || dunce::canonicalize(path).ok()? != path {
            return None;
        }
        // Hard links have no unique destination. Fail closed rather than
        // redirecting a dirty editor to a different name for the same inode.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.ino() == 0 || (meta.is_file() && meta.nlink() != 1) {
                return None;
            }
            Some(Self {
                volume: meta.dev(),
                number: meta.ino(),
                created: meta.created().ok(),
                directory: meta.is_dir(),
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
            use windows_sys::Win32::Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, GetFileInformationByHandle,
            };
            if relative.as_os_str().as_encoded_bytes().contains(&b':') {
                return None;
            }
            let handle = fs::OpenOptions::new()
                .access_mode(0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .ok()?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: handle and the writable output live for this call.
            if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0
                || info.dwFileAttributes & 0x400 != 0
                || (meta.is_file() && info.nNumberOfLinks != 1)
            {
                return None;
            }
            let number = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
            (number != 0).then_some(Self {
                volume: u64::from(info.dwVolumeSerialNumber),
                number,
                created: meta.created().ok(),
                directory: meta.is_dir(),
            })
        }
        #[cfg(not(any(windows, unix)))]
        None
    }
}

/// notify may emit Both, two independent From/To events, or (on FSEvents)
/// just the old and new names. They are evidence, never positional pairs.
#[derive(Default, Debug)]
pub struct RenameHints {
    sources: BTreeMap<PathBuf, (Instant, bool)>,
    targets: BTreeSet<PathBuf>,
    resolved: Vec<(PathBuf, FileIdentity)>,
}

impl RenameHints {
    fn note(&mut self, path: &Path, kind: EventKind, index: usize) {
        let (from, to, named) = match kind {
            EventKind::Modify(ModifyKind::Name(mode)) => match mode {
                RenameMode::Both => (index == 0, index == 1, true),
                RenameMode::From => (true, false, true),
                RenameMode::To => (false, true, true),
                _ => (true, true, true),
            },
            EventKind::Remove(_) => (true, false, false),
            EventKind::Create(_) => (false, true, false),
            _ => return,
        };
        if from {
            // An atomic save can remove the old occupant here and a later
            // rename can move its replacement in the very same batch. The
            // original timestamp predates the new binding. Keep the latest
            // event and its own kind, never upgrade it using an older name.
            self.sources
                .insert(path.to_owned(), (Instant::now(), named));
        }
        if to {
            self.targets.insert(path.to_owned());
        }
    }

    // Run on the batching thread, outside notify's locks. An intermediate
    // name in a chain of renames may already have disappeared at this point.
    fn resolve(&mut self, root: &Path) {
        self.targets.retain(|path| {
            if let Some(identity) = FileIdentity::read(root, path) {
                self.resolved.push((path.clone(), identity));
                false
            } else {
                true
            }
        });
    }

    pub fn unresolved(&self) -> &BTreeSet<PathBuf> {
        &self.targets
    }

    pub fn sources(&self) -> &BTreeMap<PathBuf, (Instant, bool)> {
        &self.sources
    }

    pub fn targets(&self) -> &[(PathBuf, FileIdentity)] {
        &self.resolved
    }
}

#[derive(Default, Debug)]
pub struct DiskEvents {
    pub paths: BTreeSet<PathBuf>,
    pub renames: RenameHints,
    pub structure: bool,
    pub git: bool,
    pub repositories: bool,
    pub rescan: bool,
}
impl DiskEvents {
    fn full(&mut self) {
        self.paths.clear();
        self.renames = RenameHints::default();
        self.rescan = true;
        self.git = true;
        self.repositories = true;
        self.structure = true;
    }
    fn add(&mut self, root: &Path, event: Event) {
        if event.need_rescan() {
            self.full();
            return;
        }
        if self.rescan || event.kind.is_access() {
            return;
        }
        let structure = !matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
        );
        for (index, path) in event.paths.into_iter().enumerate() {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            if let Some(marker) = rel
                .ancestors()
                .find(|p| p.file_name().is_some_and(|n| n == ".git"))
            {
                if marker
                    .parent()
                    .is_some_and(|p| p.iter().any(super::excluded))
                {
                    continue;
                }
                let suffix = rel.strip_prefix(marker).unwrap();
                let roots = suffix.as_os_str().is_empty() || suffix == Path::new("HEAD");
                self.repositories |= roots;
                self.git |= roots || suffix == Path::new("index") || suffix.starts_with("refs");
                continue;
            }
            if rel.iter().any(super::excluded) {
                continue;
            }
            self.structure |= structure
                || rel
                    .file_name()
                    .is_some_and(|n| n == ".gitignore" || n == ".ignore");
            self.renames.note(&path, event.kind, index);
            self.paths.insert(path);
            if self.paths.len() > 512 {
                self.full();
                return;
            }
        }
    }
}

pub struct Watcher {
    _inner: RecommendedWatcher,
}

impl Watcher {
    pub fn start(
        root: &Path,
        changed: impl Fn(DiskEvents) + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_with_mode(root, RecursiveMode::Recursive, changed)
    }

    /// Coalesce direct children only, for profile settings stored beside large caches.
    pub fn start_directory(
        root: &Path,
        changed: impl Fn(DiskEvents) + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_with_mode(root, RecursiveMode::NonRecursive, changed)
    }

    fn start_with_mode(
        root: &Path,
        mode: RecursiveMode,
        changed: impl Fn(DiskEvents) + Send + 'static,
    ) -> Result<Self, String> {
        let base = root.to_owned();
        let pending = Arc::new(Mutex::new(DiskEvents::default()));
        let queue = Arc::clone(&pending);
        let (notify, rx) = mpsc::sync_channel(1);
        let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let Ok(mut events) = queue.lock() else { return };
            match result {
                Ok(event) => events.add(&base, event),
                Err(_) => events.full(),
            }
            if !events.paths.is_empty() || events.rescan || events.git {
                let _ = notify.try_send(());
            }
        })
        .map_err(|e| e.to_string())?;
        watcher.watch(root, mode).map_err(|e| e.to_string())?;
        let root = root.to_owned();
        thread::Builder::new()
            .name("devet-fs-events".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    thread::sleep(Duration::from_millis(240));
                    let mut batch = {
                        let Ok(mut events) = pending.lock() else {
                            break;
                        };
                        let _ = rx.try_recv();
                        std::mem::take(&mut *events)
                    };
                    batch.renames.resolve(&root);
                    changed(batch);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { _inner: watcher })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_worktrees_refresh_without_indexing_git_internals() {
        let root = Path::new("project");
        let mut batch = DiskEvents::default();
        for file in [
            "target/demo/.git/HEAD",
            "src/a/.git/index.lock",
            "tools/.git/objects/ab/cd",
        ] {
            batch.add(root, Event::new(EventKind::Any).add_path(root.join(file)));
        }
        assert!(!batch.git && !batch.repositories && batch.paths.is_empty());
        batch.add(
            root,
            Event::new(EventKind::Any).add_path(root.join("src/a/.git/index")),
        );
        assert!(batch.git && !batch.repositories);
        batch.add(
            root,
            Event::new(EventKind::Any).add_path(root.join("src/b/.git/HEAD")),
        );
        assert!(batch.repositories && batch.paths.is_empty());
    }
    #[test]
    fn a_reused_source_takes_the_time_and_strength_of_the_latest_event() {
        let path = Path::new("memo.txt");
        let mut hints = RenameHints::default();
        let removed = EventKind::Remove(notify::event::RemoveKind::File);
        hints.note(path, removed, 0);
        let saved = Instant::now();
        hints.note(
            path,
            EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            0,
        );
        let &(time, renamed) = hints.sources().get(path).unwrap();
        assert!(time >= saved && renamed);
        hints.note(path, removed, 0);
        assert!(!hints.sources()[path].1);
    }

    #[test]
    fn batch_filters_build_output_and_unions_renames() {
        let root = Path::new("project");
        let mut events = DiskEvents::default();
        let event = Event::new(EventKind::Any)
            .add_path(root.join("src/a.rs"))
            .add_path(root.join("src/b.rs"))
            .add_path(root.join("target/debug/probe.exe"))
            .add_path(root.join(".git/index.lock"));
        events.add(root, event.clone());
        events.add(root, event);
        assert!(events.structure);
        assert!(!events.git);
        assert_eq!(events.paths.len(), 2);
        events.add(
            root,
            Event::new(EventKind::Any).add_path(root.join(".git/HEAD")),
        );
        assert!(events.git);
        for i in 0..520 {
            events.add(
                root,
                Event::new(EventKind::Any).add_path(root.join(i.to_string())),
            )
        }
        assert!(events.rescan && events.paths.is_empty());
    }
    #[test]
    fn real_watcher_notifies_creation_and_rename() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let _watcher = Watcher::start(&root, move |batch| {
            let _ = tx.send(batch);
        })
        .unwrap();
        let wait = |wanted: &Path| {
            let end = std::time::Instant::now() + Duration::from_secs(6);
            loop {
                let got = rx
                    .recv_timeout(end.saturating_duration_since(std::time::Instant::now()))
                    .unwrap();
                if got.paths.contains(wanted) || got.rescan {
                    return;
                }
            }
        };
        let from = root.join("a.txt");
        let to = root.join("b.txt");
        std::fs::write(&from, "original").unwrap();
        wait(&from);
        std::fs::rename(&from, &to).unwrap();
        wait(&to);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn native_move_keeps_file_identity_and_both_names_across_folders() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let from = root.join("old.txt");
        let to = root.join("folder/new.txt");
        fs::create_dir(to.parent().unwrap()).unwrap();
        fs::write(&from, "one").unwrap();
        let before = FileIdentity::read(&root, &from).unwrap();
        let (tx, rx) = mpsc::channel();
        let _watcher = Watcher::start(&root, move |batch| {
            let _ = tx.send(batch);
        })
        .unwrap();
        fs::rename(&from, &to).unwrap();
        fs::write(&to, "two").unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let (mut old, mut new) = (false, false);
        while !old || !new {
            let events = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            old |= events.renames.sources().contains_key(&from);
            new |= events
                .renames
                .targets()
                .iter()
                .any(|(path, id)| path == &to && *id == before);
        }
        fs::write(&from, "two").unwrap();
        assert_ne!(FileIdentity::read(&root, &from), Some(before));
        assert_eq!(FileIdentity::read(&root, &to), Some(before));
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn rename_hints_exclude_ignored_paths_links_and_overflow() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let old = root.join("a");
        let new = root.join("b");
        fs::write(&new, "x").unwrap();
        let mut events = DiskEvents::default();
        events.add(
            &root,
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                .add_path(old.clone())
                .add_path(new.clone()),
        );
        events.add(
            &root,
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
                .add_path(root.join("target/ignored")),
        );
        events.renames.resolve(&root);
        assert!(events.renames.sources()[&old].1);
        assert_eq!(
            events.renames.targets(),
            &[(new.clone(), FileIdentity::read(&root, &new).unwrap())]
        );
        assert!(events.renames.unresolved().is_empty());
        events.full();
        assert!(events.renames.sources().is_empty() && events.renames.targets().is_empty());
        if fs::hard_link(&new, &old).is_ok() {
            assert!(FileIdentity::read(&root, &new).is_none());
        }
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&new, &link).unwrap();
            assert!(FileIdentity::read(&root, &link).is_none());
        }
    }
}
