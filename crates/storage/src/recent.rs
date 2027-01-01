//! Bounded terminal histories. Kept separate from restored navigation state.
use crate::Store;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Command,
    Directory,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub kind: Kind,
    pub value: String,
    pub shell: String,
    #[serde(skip)]
    pub session: Option<u64>,
    pub pinned: bool,
}

pub const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;
const MAX_FILE: usize = 4 * 1024 * 1024;
const KIND_BUDGET: usize = (MAX_FILE - 128 * 1024) / 2;

#[derive(PartialEq, Eq, Hash)]
enum Key<'a> {
    Command(&'a str, &'a str),
    Directory(&'a Path),
}

fn valid(kind: Kind, shell: &str, value: &str) -> bool {
    let single_line = |s: &str, max: usize| {
        s.len() <= max
            && !s.trim().is_empty()
            && !s.chars().any(|ch| {
                ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
    };
    match kind {
        Kind::Command => single_line(shell, 256) && single_line(value, 8192),
        Kind::Directory => {
            shell.is_empty() && single_line(value, 16384) && Path::new(value).is_absolute()
        }
    }
}

impl Entry {
    fn key(&self) -> Key<'_> {
        match self.kind {
            Kind::Command => Key::Command(&self.shell, &self.value),
            Kind::Directory => Key::Directory(Path::new(&self.value)),
        }
    }

    fn cost(&self) -> usize {
        // Controls are rejected. Only quotes and backslashes expand in
        // JSON strings. Reserve the field names, record number and framing.
        128 + self.value.len()
            + self.shell.len()
            + self
                .value
                .bytes()
                .chain(self.shell.bytes())
                .filter(|b| matches!(*b, b'\\' | b'"'))
                .count()
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    // A workspace-local insertion number, not a session or process ID. This
    // distinguishes a repeat in another window from an unchanged record.
    order: u64,
    entry: Entry,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u8,
    root: PathBuf,
    sequence: u64,
    rows: Vec<Record>, // oldest first, including pinned records
}

impl Saved {
    fn empty(root: &Path) -> Self {
        Self {
            version: 1,
            root: root.to_owned(),
            sequence: 0,
            rows: vec![],
        }
    }

    fn clean(&mut self, limit: usize) -> bool {
        let old = self.rows.len();
        let mut seen = HashSet::new();
        let mut keep = vec![false; old];
        let mut counts = [0; 2];
        let mut remaining = [KIND_BUDGET; 2];
        // Deduplicate newest first, then reserve capacity for pins. Keep
        // chronological storage order so unpinning restores natural order.
        for (index, record) in self.rows.iter().enumerate().rev() {
            let e = &record.entry;
            keep[index] = valid(e.kind, &e.shell, &e.value) && seen.insert(e.key());
        }
        drop(seen);
        for pinned in [true, false] {
            for (index, record) in self.rows.iter().enumerate().rev() {
                let e = &record.entry;
                if !keep[index] || e.pinned != pinned {
                    continue;
                }
                let kind = e.kind as usize;
                let cost = e.cost();
                if counts[kind] >= limit || cost > remaining[kind] {
                    keep[index] = false;
                } else {
                    remaining[kind] -= cost;
                    counts[kind] += 1;
                }
            }
        }
        let mut keep = keep.into_iter();
        self.rows.retain(|_| keep.next().unwrap());
        old != self.rows.len()
    }

    fn read(file: &Path, previous: &Self) -> io::Result<Self> {
        let Some(metadata) = regular(file)? else {
            return Ok(Self::empty(&previous.root));
        };
        if metadata.len() > MAX_FILE as u64 {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        File::open(file)?
            .take(MAX_FILE as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_FILE {
            return Err(invalid());
        }
        // Do not include untrusted command text in an error message.
        let mut data: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if data.version != 1 || data.root != previous.root {
            return Err(invalid());
        }
        let local: HashMap<_, _> = previous
            .rows
            .iter()
            .filter(|r| r.entry.session.is_some())
            .map(|r| (r.order, &r.entry))
            .collect();
        let mut order = 0;
        for record in &mut data.rows {
            if record.order <= order || record.order > data.sequence {
                return Err(invalid());
            }
            order = record.order;
            record.entry.session = local
                .get(&order)
                .filter(|e| e.key() == record.entry.key())
                .and_then(|e| e.session);
        }
        Ok(data)
    }

    fn write(&self, file: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
        if bytes.len() > MAX_FILE {
            return Err(invalid());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        crate::persist_session(tmp, file, std::thread::sleep)
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid terminal history for this workspace",
    )
}

fn regular(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta)),
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Lock a stable sidecar, never the file replaced by the atomic rename. OS
// locks are released on exit. Bound the wait in case a writer is stalled.
fn writer(path: &Path) -> io::Result<File> {
    fs::create_dir_all(path.parent().unwrap())?;
    let lock = path.with_extension("terminal-history.lock");
    regular(&lock)?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)?;
    let mut waits = [1, 3, 8, 16, 32].into_iter();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if waits.len() > 0 => {
                std::thread::sleep(Duration::from_millis(waits.next().unwrap()));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

pub struct History {
    file: Option<PathBuf>,
    limit: usize,
    data: Saved,
}

impl History {
    pub fn enabled(&self) -> bool {
        self.limit != 0
    }

    pub fn open(store: Option<&Store>, root: &Path, limit: usize) -> io::Result<Self> {
        let mut history = Self {
            file: store.map(|s| s.file(root).with_extension("terminal-history")),
            limit: limit.min(MAX_LIMIT),
            data: Saved::empty(root),
        };
        if let Some(path) = &history.file {
            history.data = Saved::read(path, &history.data)?;
            if history.data.clean(history.limit) {
                history.update(history.limit, |_| Ok(false))?;
            }
        }
        Ok(history)
    }

    /// Always reload under the writer lock. A stale window must not restore
    /// an item that a different window has just removed or unpinned.
    fn update(
        &mut self,
        limit: usize,
        edit: impl FnOnce(&mut Saved) -> io::Result<bool>,
    ) -> io::Result<()> {
        if let Some(path) = &self.file {
            let _guard = writer(path)?;
            let mut next = Saved::read(path, &self.data)?;
            let changed = edit(&mut next)?;
            if next.clean(limit) || changed {
                next.write(path)?;
            }
            self.data = next;
        } else {
            edit(&mut self.data)?;
            self.data.clean(limit);
        }
        self.limit = limit;
        Ok(())
    }

    pub fn entries(&self, kind: Kind, shell: &str, session: u64) -> Vec<Entry> {
        if self.limit == 0 {
            return Vec::new();
        }
        // Readers see either complete version of an atomically replaced
        // file. A transient read error can still use our last good snapshot.
        let mut fresh = self
            .file
            .as_ref()
            .and_then(|p| Saved::read(p, &self.data).ok());
        if let Some(data) = fresh.as_mut() {
            data.clean(self.limit);
        }
        let data = fresh.as_ref().unwrap_or(&self.data);
        let mut rows: Vec<_> = data
            .rows
            .iter()
            .rev()
            .map(|r| &r.entry)
            .filter(|e| e.kind == kind && (kind == Kind::Directory || e.shell == shell))
            .cloned()
            .collect();
        rows.sort_by_key(|e| (!e.pinned, e.session != Some(session)));
        rows
    }

    pub fn record(&mut self, kind: Kind, shell: &str, session: u64, value: &str) -> io::Result<()> {
        self.record_batch(shell, session, &[(kind, value)])
    }

    /// A frame's observations, oldest first, committed together. Validate
    /// before creating a storage directory or acquiring the workspace lock.
    pub fn record_batch(
        &mut self,
        shell: &str,
        session: u64,
        items: &[(Kind, &str)],
    ) -> io::Result<()> {
        let limit = self.limit;
        let mut items = items
            .iter()
            .copied()
            .filter_map(|(kind, value)| {
                let shell = if kind == Kind::Directory { "" } else { shell };
                valid(kind, shell, value).then_some((kind, shell, value))
            })
            .peekable();
        if limit == 0 || items.peek().is_none() {
            return Ok(());
        }
        self.update(limit, |data| {
            for (i, (kind, shell, value)) in items.enumerate() {
                // Keep a large replay bounded even before the final save.
                if i != 0 && i % 128 == 0 {
                    data.clean(limit);
                }
                let order = data.sequence.checked_add(1).ok_or_else(invalid)?;
                let mut entry = Entry {
                    kind,
                    shell: shell.to_owned(),
                    session: Some(session),
                    value: value.to_owned(),
                    pinned: false,
                };
                if let Some(previous) = data
                    .rows
                    .iter()
                    .rev()
                    .find(|r| r.entry.key() == entry.key())
                {
                    entry.pinned = previous.entry.pinned;
                }
                data.sequence = order;
                data.rows.push(Record { order, entry });
            }
            Ok(true)
        })
    }

    pub fn pin(&mut self, entry: &Entry, pinned: bool) -> io::Result<()> {
        if self.limit == 0 {
            return Ok(());
        }
        self.update(self.limit, |data| {
            let Some(row) = data
                .rows
                .iter_mut()
                .rev()
                .find(|r| r.entry.key() == entry.key())
            else {
                return Ok(false);
            };
            let changed = row.entry.pinned != pinned;
            row.entry.pinned = pinned;
            Ok(changed)
        })
    }

    pub fn remove(&mut self, entry: &Entry) -> io::Result<()> {
        self.retain(|e| e.key() != entry.key())
    }

    pub fn clear_previous(&mut self, session: u64) -> io::Result<()> {
        self.retain(|e| e.session == Some(session))
    }

    fn retain(&mut self, keep: impl Fn(&Entry) -> bool) -> io::Result<()> {
        if self.limit == 0 {
            return Ok(());
        }
        self.update(self.limit, |data| {
            let old = data.rows.len();
            data.rows.retain(|r| keep(&r.entry));
            Ok(old != data.rows.len())
        })
    }

    pub fn set_limit(&mut self, limit: usize) -> io::Result<()> {
        let limit = limit.min(MAX_LIMIT);
        if limit == self.limit && limit != 0 {
            return Ok(());
        }
        if limit == 0 {
            // Stop recording immediately, even if removing persisted data
            // fails. Report that failure so the user can retry the cleanup.
            self.limit = 0;
            self.data.rows.clear();
        }
        if self.data.rows.is_empty()
            && let Some(path) = &self.file
            && regular(path)?.is_none()
        {
            self.limit = limit;
            return Ok(());
        }
        self.update(limit, |_| Ok(false))
    }
}

#[cfg(test)]
#[path = "recent_tests.rs"]
mod tests;
