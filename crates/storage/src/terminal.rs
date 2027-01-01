//! Workspace terminal history is separate from ordinary navigation saves.
use super::*;
use serde::de::{SeqAccess, Visitor};
use std::collections::BTreeSet;

pub const MAX_TABS: usize = 32;
pub const MAX_REPLAY: usize = 256 * 1024;
const VERSION: u8 = 1;
const MAX_FILE: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    Panel,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    pub id: u64,
    pub place: Place,
    pub cwd: PathBuf,
    pub profile: Option<String>,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub rows: u16,
    pub cols: u16,
    pub fixed_cols: Option<u16>,
    pub replay: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    #[serde(deserialize_with = "bounded")]
    pub tabs: Vec<Tab>,
    #[serde(deserialize_with = "bounded")]
    pub pairs: Vec<[u64; 2]>,
    /// Oldest to most recently selected.
    #[serde(deserialize_with = "bounded")]
    pub mru: Vec<u64>,
    pub panel_open: bool,
    pub left_open: bool,
    pub right_open: bool,
    pub focused: bool,
}

// Keep large strings borrowed on save. Serde owns them on load.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot<'a> {
    version: u8,
    root: Cow<'a, Path>,
    layout: Cow<'a, Layout>,
}

// In particular, a malformed MRU can otherwise expand a small JSON array
// of single digit numbers into millions of u64s before validation.
fn bounded<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Items<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Items<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "at most {MAX_TABS} terminal entries")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some(item) = seq.next_element()? {
                if entries.len() == MAX_TABS {
                    return Err(serde::de::Error::custom("too many terminal entries"));
                }
                entries.push(item);
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_seq(Items::<T>(std::marker::PhantomData))
}

fn plain(s: &str) -> bool {
    !s.trim().is_empty() && !s.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

// Never probe a stored cwd. It may have moved or ceased to exist.
fn directory(path: &Path) -> bool {
    if !path.is_absolute()
        || !path.to_str().is_some_and(|p| p.len() <= 32768 && plain(p))
        || path.components().any(|c| c == Component::ParentDir)
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let mut parts = path.components();
        if !matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || parts.any(|part| part.as_os_str().as_encoded_bytes().contains(&b':'))
        {
            return false;
        }
    }
    true
}

impl Layout {
    fn valid(&self) -> bool {
        if self.tabs.len() > MAX_TABS
            || self.mru.len() != self.tabs.len()
            || self.pairs.len() > self.tabs.len() / 2
        {
            return false;
        }
        let mut places = BTreeMap::new();
        for tab in &self.tabs {
            // Restoring allocates fresh IDs above the saved generations.
            if !(1..=i64::MAX as u64).contains(&tab.id)
                || places.insert(tab.id, tab.place).is_some()
                || !directory(&tab.cwd)
                || tab
                    .profile
                    .as_deref()
                    .is_some_and(|s| s.len() > 256 || !plain(s))
                || tab
                    .name
                    .as_deref()
                    .is_some_and(|s| s.chars().count() > 128 || !plain(s))
                || [tab.icon.as_deref(), tab.color.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|s| s.len() > 64 || !plain(s))
                || !(1..=300).contains(&tab.rows)
                || !(2..=600).contains(&tab.cols)
                || tab
                    .fixed_cols
                    .is_some_and(|cols| !(2..=600).contains(&cols))
                || tab.replay.len() > MAX_REPLAY
            {
                return false;
            }
        }
        let mut paired = BTreeSet::new();
        if self
            .pairs
            .iter()
            .flatten()
            .any(|id| places.get(id) != Some(&Place::Panel) || !paired.insert(*id))
        {
            return false;
        }
        let mut seen = BTreeSet::new();
        if self
            .mru
            .iter()
            .any(|id| !places.contains_key(id) || !seen.insert(*id))
        {
            return false;
        }
        let visible = |place| match place {
            Place::Panel => self.panel_open,
            Place::Left => self.left_open,
            Place::Right => self.right_open,
        };
        [Place::Panel, Place::Left, Place::Right]
            .into_iter()
            .all(|place| !visible(place) || places.values().any(|&value| value == place))
            && (!self.focused || self.mru.last().is_some_and(|id| visible(places[id])))
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid terminal snapshot")
}

// An ESC can take six bytes on disk. Bound the actual JSON as it is encoded,
// not just the input strings or the size of the finished temporary file.
struct LimitedFile<'a> {
    file: &'a mut fs::File,
    remaining: u64,
}

impl Write for LimitedFile<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Terminal snapshot too large",
            ));
        }
        let written = self.file.write(bytes)?;
        self.remaining -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject junctions and other reparse points as well as symlinks.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn regular(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !link(&meta) => {
            #[cfg(unix)]
            if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
                return Err(invalid());
            }
            Ok(Some(meta))
        }
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Store {
    fn terminal_path(&self, root: &Path, create: bool) -> io::Result<PathBuf> {
        if !directory(root) || !directory(&self.0) {
            return Err(invalid());
        }
        // Refuse a redirected state directory, including a dangling link
        // where creating the missing directory would follow its target.
        let mut path = PathBuf::new();
        for component in self.0.components() {
            path.push(component);
            if !matches!(component, Component::Normal(_)) {
                continue;
            }
            #[cfg(target_os = "macos")]
            if path == Path::new("/var") || path == Path::new("/tmp") {
                // These system directories alias /private on macOS.
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && !link(&meta) => {}
                Ok(_) => return Err(invalid()),
                Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                    let builder = fs::DirBuilder::new();
                    #[cfg(unix)]
                    let builder = {
                        let mut builder = builder;
                        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                        builder
                    };
                    if let Err(error) = builder.create(&path)
                        && error.kind() != io::ErrorKind::AlreadyExists
                    {
                        return Err(error);
                    }
                    let meta = fs::symlink_metadata(&path)?;
                    if link(&meta) || !meta.is_dir() {
                        return Err(invalid());
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(self.file(root).with_extension("terminals.json"))
    }

    pub fn save_terminals(&self, root: &Path, layout: &Layout) -> io::Result<()> {
        if !layout.valid() {
            return Err(invalid());
        }
        let path = self.terminal_path(root, true)?;
        regular(&path)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        let snapshot = Snapshot {
            version: VERSION,
            root: Cow::Borrowed(root),
            layout: Cow::Borrowed(layout),
        };
        {
            let mut writer = BufWriter::new(LimitedFile {
                file: tmp.as_file_mut(),
                remaining: MAX_FILE,
            });
            serde_json::to_writer(&mut writer, &snapshot)?;
            writer.flush()?;
        }
        tmp.as_file().sync_all()?;
        persist_session(tmp, &path, std::thread::sleep)
    }

    pub fn load_terminals(&self, root: &Path) -> Option<Layout> {
        let path = self.terminal_path(root, false).ok()?;
        let meta = regular(&path).ok()??;
        if meta.len() > MAX_FILE {
            return None;
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_FILE {
            return None;
        }
        let snapshot: Snapshot<'_> = serde_json::from_slice(&bytes).ok()?;
        (snapshot.version == VERSION
            && snapshot.root.as_os_str() == root.as_os_str()
            && snapshot.layout.valid())
        .then(|| snapshot.layout.into_owned())
    }

    pub fn clear_terminals(&self, root: &Path) -> io::Result<()> {
        let result: io::Result<()> = (|| {
            let path = self.terminal_path(root, false)?;
            if regular(&path)?.is_some() {
                fs::remove_file(path)?;
            }
            Ok(())
        })();
        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;
