//! Immutable snapshots and one atomically replaced index per workspace.
//! A stable lock file serializes the whole read/modify/publish sequence,
//! including transfers involving several resources. The resource path in an
//! entry is for display and matching only, never a storage filename.
use crate::Store;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const MAX_TEXT: usize = 2 * 1024 * 1024;
const MAX_INDEX: usize = 8 * 1024 * 1024;
const MAX_ROWS: usize = 50_000;
const INVALID: &str = "Invalid or damaged local history";
const STALE: &str = "Local history changed · refresh the list";
const TOO_LARGE: &str = "Local history index is full";

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub path: PathBuf,
    pub id: String,
    pub source: String,
    pub timestamp: i64,
}
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_entries: usize,
    pub merge_ms: u64,
}
#[derive(Clone)]
pub struct Archive {
    home: PathBuf,
    root: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    entry: Entry,
    bytes: usize,
    crc: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u8,
    root: PathBuf,
    rows: Vec<Record>, // newest first, retaining insertion order on ties
    crc: u32,
}

impl Index {
    fn checksum(&self) -> Result<u32, String> {
        let bytes =
            serde_json::to_vec(&(self.version, &self.root, &self.rows)).map_err(|_| INVALID)?;
        Ok(crc32fast::hash(&bytes))
    }

    fn validate(&self, root: &Path) -> Result<(), String> {
        if self.version != 1
            || self.root.as_os_str() != root.as_os_str()
            || self.rows.len() > MAX_ROWS
            || self.crc != self.checksum()?
        {
            return Err(INVALID.into());
        }
        let mut ids = HashSet::new();
        let mut previous = i64::MAX;
        for record in &self.rows {
            let e = &record.entry;
            if record.bytes > MAX_TEXT
                || !valid_id(&e.id)
                || !ids.insert(&e.id)
                || e.timestamp > previous
                || !valid_source(&e.source)
            {
                return Err(INVALID.into());
            }
            resource(root, &e.path)?;
            previous = e.timestamp;
        }
        Ok(())
    }

    fn find(&self, entry: &Entry) -> Result<usize, String> {
        self.rows
            .iter()
            .position(|r| r.entry == *entry)
            .ok_or_else(|| STALE.into())
    }

    fn prune(&mut self, affected: &HashSet<PathBuf>, limit: usize) -> Vec<Record> {
        let mut counts = HashMap::new();
        let (keep, retired) = std::mem::take(&mut self.rows).into_iter().partition(|r| {
            let Some(path) = affected.get(&r.entry.path) else {
                return true;
            };
            let count = counts.entry(path).or_insert(0usize);
            *count += 1;
            *count <= limit
        });
        self.rows = keep;
        retired
    }
}

impl Store {
    /// Construct a handle without touching the disk or opening a lock.
    pub fn local_history(&self, root: &Path) -> Archive {
        let key = self.file(root);
        Archive {
            home: self.0.join("history").join(key.file_stem().unwrap()),
            root: root.to_owned(),
        }
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && Uuid::parse_str(id).is_ok_and(|uuid| {
            uuid.to_string() == id
                && uuid.get_version_num() == 4
                && matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
        })
}

fn valid_source(source: &str) -> bool {
    source.len() <= 4096
        && !source.trim().is_empty()
        && !source.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|s| s.len() <= 32 * 1024 && !s.contains('\0'))
        && !path
            .components()
            .any(|p| matches!(p, Component::ParentDir | Component::CurDir))
}

fn resource(root: &Path, path: &Path) -> Result<(), String> {
    let relative = path.strip_prefix(root).map_err(|_| INVALID)?;
    if !absolute(path)
        || relative.as_os_str().is_empty()
        || relative.to_str().is_none_or(|s| {
            s.split(std::path::is_separator)
                .any(|v| v.is_empty() || v == ".")
        })
        || relative.components().any(|component| {
            let Component::Normal(name) = component else {
                return true;
            };
            name.to_str().is_none_or(|s| {
                s.contains(['\\', ':'])
                    || s.chars().any(char::is_control)
                    || cfg!(windows) && s.ends_with(['.', ' '])
            })
        })
    {
        return Err("Invalid local history resource path".into());
    }
    Ok(())
}

fn error(e: io::Error) -> String {
    format!("Local history · {e}")
}

fn metadata(path: &Path) -> Result<Option<Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(INVALID.into());
                }
            }
            if !meta.is_file() && !meta.is_dir() {
                return Err(INVALID.into());
            }
            Ok(Some(meta))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(error(e)),
    }
}

// Deleted resources are valid history keys. For existing resources reject
// links and redirects along the entire workspace-relative path.
fn check_resource(root: &Path, path: &Path) -> Result<(), String> {
    resource(root, path)?;
    let mut current = root.to_owned();
    for part in path.strip_prefix(root).map_err(|_| INVALID)? {
        current.push(part);
        match metadata(&current)? {
            None => break,
            Some(meta) if meta.is_file() && current != path => return Err(INVALID.into()),
            _ => {}
        }
    }
    Ok(())
}

fn ensure_home(home: &Path) -> Result<(), String> {
    if !absolute(home) {
        return Err(INVALID.into());
    }
    let mut paths: Vec<_> = home.ancestors().collect();
    while let Some(path) = paths.pop() {
        if metadata(path)?.is_none() {
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            match builder.create(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(error(e)),
            }
        }
        let meta = metadata(path)?.ok_or(INVALID)?;
        if !meta.is_dir() {
            return Err(INVALID.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (path == home || Some(path) == home.parent()) && meta.mode() & 0o077 != 0 {
                return Err("Local history directories must be private".into());
            }
        }
    }
    Ok(())
}

fn regular(path: &Path) -> Result<Option<Metadata>, String> {
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err(INVALID.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
            return Err(INVALID.into());
        }
    }
    Ok(Some(meta))
}

fn open(path: &Path, lock: bool) -> Result<File, String> {
    let before = regular(path)?;
    let mut options = File::options();
    options.read(true).write(lock).create(lock).truncate(false);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(error)?;
    let meta = file.metadata().map_err(error)?;
    if !meta.is_file() {
        return Err(INVALID.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1
            || meta.mode() & 0o077 != 0
            || before.is_some_and(|m| (m.dev(), m.ino()) != (meta.dev(), meta.ino()))
        {
            return Err(INVALID.into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file is open and info points to a live, writable struct.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(error(io::Error::last_os_error()));
        }
        if info.dwFileAttributes & 0x400 != 0 || info.nNumberOfLinks != 1 {
            return Err(INVALID.into());
        }
    }
    #[cfg(not(unix))]
    let _ = before;
    Ok(file)
}

fn bounded(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let file = open(path, false)?;
    if file.metadata().map_err(error)?.len() > max as u64 {
        return Err(INVALID.into());
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() > max {
        return Err(INVALID.into());
    }
    Ok(bytes)
}

fn staged(home: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    let mut file = tempfile::NamedTempFile::new_in(home).map_err(error)?;
    file.write_all(bytes).map_err(error)?;
    file.as_file().sync_all().map_err(error)?;
    Ok(file)
}

impl Archive {
    fn index(&self) -> PathBuf {
        self.home.join("entries.json")
    }

    fn snapshot(&self, entry: &Entry) -> PathBuf {
        // Called only with verified index records or freshly generated UUIDs.
        self.home.join(format!("{}.txt", entry.id))
    }

    fn load(&self) -> Result<(File, Index), String> {
        if !absolute(&self.root) {
            return Err(INVALID.into());
        }
        for ancestor in self.root.ancestors() {
            if metadata(ancestor)?.is_some_and(|m| !m.is_dir()) {
                return Err(INVALID.into());
            }
        }
        ensure_home(&self.home)?;
        // Lock a stable sibling, never the inode replaced by index publication.
        let lock = open(&self.home.join("history.lock"), true)?;
        let mut attempts = 100;
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if attempts > 0 => {
                    attempts -= 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(error(e.into())),
            }
        }
        let path = self.index();
        let index = if regular(&path)?.is_some() {
            let data = bounded(&path, MAX_INDEX)?;
            let index: Index = serde_json::from_slice(&data).map_err(|_| INVALID)?;
            index.validate(&self.root)?;
            index
        } else {
            Index {
                version: 1,
                root: self.root.clone(),
                rows: Vec::new(),
                crc: 0,
            }
        };
        Ok((lock, index))
    }

    fn contents(&self, record: &Record) -> Result<String, String> {
        let data = bounded(&self.snapshot(&record.entry), record.bytes)?;
        if data.len() != record.bytes || crc32fast::hash(&data) != record.crc || data.contains(&0) {
            return Err(INVALID.into());
        }
        String::from_utf8(data).map_err(|_| INVALID.into())
    }

    fn publish(
        &self,
        mut index: Index,
        retired: &[Record],
        new: Vec<(PathBuf, tempfile::TempPath)>,
    ) -> Result<(), String> {
        if index.rows.len() > MAX_ROWS {
            return Err(TOO_LARGE.into());
        }
        index.crc = index.checksum()?;
        let bytes = serde_json::to_vec(&index).map_err(|_| INVALID)?;
        if bytes.len() > MAX_INDEX {
            return Err(TOO_LARGE.into());
        }
        // Fail the whole change if even one reviewed snapshot has been
        // replaced, linked, truncated or damaged. Other rows remain lazy.
        for record in retired {
            self.contents(record)?;
        }
        let path = self.index();
        regular(&path)?;
        let next = staged(&self.home, &bytes)?;
        // Stage every new payload first, then publish a single index. A
        // directory move can add versions of many files. Keep no open handles
        // between writes, and clean up only files this commit created.
        let mut created = Vec::new();
        let commit = (|| {
            for (file, staging) in new {
                staging
                    .persist_noclobber(&file)
                    .map_err(|e| error(e.error))?;
                created.push(file);
            }
            crate::persist_session(next, &path, std::thread::sleep).map_err(error)
        })();
        if let Err(e) = commit {
            for file in created {
                let _ = fs::remove_file(file);
            }
            return Err(e);
        }
        for record in retired {
            let file = self.snapshot(&record.entry);
            if regular(&file)?.is_some() {
                fs::remove_file(file)
                    .map_err(|e| format!("History updated, snapshot cleanup failed · {e}"))?;
            }
        }
        Ok(())
    }

    pub fn add(
        &self,
        path: &Path,
        text: &str,
        source: &str,
        timestamp: i64,
        limits: Limits,
    ) -> Result<Entry, String> {
        if limits.max_entries == 0 || !valid_source(source) {
            return Err("Local history needs a positive retention limit and a valid source".into());
        }
        if text.len() > MAX_TEXT || text.contains('\0') {
            return Err("Local history requires UTF-8 text up to 2 MiB without NUL bytes".into());
        }
        check_resource(&self.root, path)?;
        if metadata(path)?.is_some_and(|meta| meta.is_dir()) {
            return Err("Local history requires a file path".into());
        }
        let (_lock, mut index) = self.load()?;
        let mut retired = Vec::new();
        if limits.merge_ms != 0
            && let Some(i) = index.rows.iter().position(|r| r.entry.path == path)
        {
            let previous = &index.rows[i].entry;
            if previous.source == source
                && timestamp >= previous.timestamp
                && timestamp.abs_diff(previous.timestamp) <= limits.merge_ms
            {
                retired.push(index.rows.remove(i));
            }
        }
        let entry = Entry {
            path: path.to_owned(),
            id: Uuid::new_v4().to_string(),
            source: source.to_owned(),
            timestamp,
        };
        let position = index
            .rows
            .partition_point(|r| r.entry.timestamp > timestamp);
        index.rows.insert(
            position,
            Record {
                entry: entry.clone(),
                bytes: text.len(),
                crc: crc32fast::hash(text.as_bytes()),
            },
        );
        retired.extend(index.prune(&HashSet::from([entry.path.clone()]), limits.max_entries));
        if retired.iter().any(|r| r.entry.id == entry.id) {
            return Err("Snapshot predates the retained history".into());
        }
        let payload = staged(&self.home, text.as_bytes())?.into_temp_path();
        self.publish(index, &retired, vec![(self.snapshot(&entry), payload)])?;
        Ok(entry)
    }

    pub fn entries(&self, path: &Path) -> Result<Vec<Entry>, String> {
        check_resource(&self.root, path)?;
        self.list(Some(path))
    }

    pub fn all(&self) -> Result<Vec<Entry>, String> {
        self.list(None)
    }

    /// The file watcher needs resource names only. Never open or stat each
    /// snapshot while refreshing its watch set after an ordinary save.
    pub fn paths(&self) -> Result<Vec<PathBuf>, String> {
        let (_lock, index) = self.load()?;
        let paths: BTreeSet<_> = index.rows.into_iter().map(|r| r.entry.path).collect();
        Ok(paths.into_iter().collect())
    }

    fn list(&self, filter: Option<&Path>) -> Result<Vec<Entry>, String> {
        let (_lock, index) = self.load()?;
        let mut entries = Vec::new();
        for record in index.rows {
            if filter.is_some_and(|path| path != record.entry.path) {
                continue;
            }
            let file = self.snapshot(&record.entry);
            if regular(&file)?.is_none_or(|m| m.len() != record.bytes as u64) {
                return Err(INVALID.into());
            }
            entries.push(record.entry);
        }
        Ok(entries)
    }

    pub fn read(&self, entry: &Entry) -> Result<String, String> {
        let (_lock, index) = self.load()?;
        let row = &index.rows[index.find(entry)?];
        self.contents(row)
    }

    pub fn location(&self, entry: &Entry) -> Result<PathBuf, String> {
        let (_lock, index) = self.load()?;
        let row = &index.rows[index.find(entry)?];
        self.contents(row)?;
        Ok(self.snapshot(&row.entry))
    }

    pub fn rename(&self, entry: &Entry, source: &str) -> Result<Entry, String> {
        if !valid_source(source) {
            return Err("Enter a single-line local history name up to 4096 bytes".into());
        }
        let (_lock, mut index) = self.load()?;
        let i = index.find(entry)?;
        self.contents(&index.rows[i])?;
        let row = &mut index.rows[i].entry;
        if row.source == source {
            return Ok(row.clone());
        }
        row.source = source.to_owned();
        let renamed = row.clone();
        self.publish(index, &[], vec![])?;
        Ok(renamed)
    }

    pub fn remove(&self, entries: &[Entry]) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let (_lock, mut index) = self.load()?;
        if entries.len() > index.rows.len() {
            return Err(STALE.into());
        }
        let selected: HashSet<_> = entries.iter().collect();
        if selected.len() != entries.len() {
            return Err(STALE.into());
        }
        // Full entry identity includes the reviewed path, source and timestamp.
        // Never interpret a stale "delete all" as "delete the current listing".
        let (retired, keep): (Vec<_>, Vec<_>) = index
            .rows
            .into_iter()
            .partition(|r| selected.contains(&r.entry));
        if retired.len() != entries.len() {
            return Err(STALE.into());
        }
        index.rows = keep;
        self.publish(index, &retired, vec![])
    }

    pub fn relocate(&self, from: &Path, to: &Path, max_entries: usize) -> Result<(), String> {
        self.relocate_with(from, to, max_entries, 0, |_| None)
    }

    /// Relocate all versions at once. Read each tracked resource at most
    /// once, without reserializing the entire catalog per moved file.
    pub fn relocate_with(
        &self,
        from: &Path,
        to: &Path,
        max_entries: usize,
        timestamp: i64,
        mut snapshot: impl FnMut(&Path) -> Option<String>,
    ) -> Result<(), String> {
        check_resource(&self.root, from)?;
        check_resource(&self.root, to)?;
        if from == to {
            return Ok(());
        }
        if max_entries == 0 || to.starts_with(from) {
            return Err("Invalid history destination or retention limit".into());
        }
        let (_lock, mut index) = self.load()?;
        let mut affected = HashSet::new();
        // Replacing a short directory prefix in many records with a very
        // long path must not inflate an otherwise valid index without bound.
        let mut pending = Vec::new();
        let mut added = Vec::new();
        let mut remaining = MAX_INDEX;
        for record in &mut index.rows {
            let path = &mut record.entry.path;
            let Ok(suffix) = path.strip_prefix(from) else {
                continue;
            };
            let target = if suffix.as_os_str().is_empty() {
                to.to_owned()
            } else {
                to.join(suffix)
            };
            remaining = remaining
                .checked_sub(target.as_os_str().len())
                .ok_or(TOO_LARGE)?;
            if affected.insert(target.clone()) {
                check_resource(&self.root, &target)?;
                if let Some(text) = snapshot(&target) {
                    if text.len() > MAX_TEXT || text.contains('\0') {
                        return Err(INVALID.into());
                    }
                    let label = if path.parent() == target.parent() {
                        "File Renamed"
                    } else {
                        "File Moved"
                    };
                    let source = format!(
                        "{label} · {}",
                        path.strip_prefix(&self.root)
                            .map_err(|_| INVALID)?
                            .display()
                    );
                    let entry = Entry {
                        path: target.clone(),
                        id: Uuid::new_v4().to_string(),
                        source: if valid_source(&source) {
                            source
                        } else {
                            label.to_owned()
                        },
                        timestamp: timestamp.max(record.entry.timestamp),
                    };
                    let payload = staged(&self.home, text.as_bytes())?.into_temp_path();
                    pending.push((self.snapshot(&entry), payload));
                    added.push(Record {
                        entry,
                        bytes: text.len(),
                        crc: crc32fast::hash(text.as_bytes()),
                    });
                }
            }
            let file = self.snapshot(&record.entry);
            if regular(&file)?.is_none_or(|m| m.len() != record.bytes as u64) {
                return Err(INVALID.into());
            }
            record.entry.path = target;
        }
        if affected.is_empty() {
            return Ok(());
        }
        if !added.is_empty() {
            // The clock may have moved backwards since the last save.
            let latest = index
                .rows
                .first()
                .map(|r| r.entry.timestamp)
                .unwrap_or(timestamp);
            for row in &mut added {
                row.entry.timestamp = timestamp.max(latest);
            }
            added.append(&mut index.rows);
            index.rows = added;
        }
        let retired = index.prune(&affected, max_entries);
        self.publish(index, &retired, pending)
    }
}

#[cfg(test)]
#[path = "local_history_tests.rs"]
mod tests;
