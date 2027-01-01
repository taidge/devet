//! The registry is the commit point. A package is invisible until its complete,
//! immutable directory has been published; readers never enumerate packages.
use super::*;
use semver::Version;
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Component,
    time::Duration,
};
use uuid::Uuid;

const REGISTRY: &str = "registry.json";
const MARKER: &str = ".devet-managed.json";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_PACKAGES: usize = 1024;
const INVALID: &str = "Invalid or damaged extension registry";
const STALE: &str = "Installed extension changed · refresh the list";
const UNSAFE: &str = "Expected a local extension store without links or redirected paths";

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    version: u8,
    entries: Vec<Record>,
}

// A registry record never contains a user-supplied path. The package UUID is
// stable across enable/disable, but the generation changes on every mutation.
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    version: String,
    package: String,
    generation: String,
    enabled: bool,
}

impl Record {
    fn marker(&self) -> Vec<u8> {
        // The only legal characters here are from extension ids, SemVer and UUIDs.
        format!(
            r#"{{"package":"{}","id":"{}","version":"{}"}}"#,
            self.package, self.id, self.version
        )
        .into_bytes()
    }

    fn installed(&self, directory: PathBuf, manifest: Manifest) -> Installed {
        Installed {
            manifest,
            directory,
            generation: self.generation.clone(),
            enabled: self.enabled,
        }
    }
}

impl Registry {
    fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.entries.len() > MAX_PACKAGES {
            return Err(INVALID.into());
        }
        let mut ids = HashSet::new();
        let mut packages = HashSet::new();
        for entry in &self.entries {
            let (publisher, name) = entry.id.split_once('.').ok_or(INVALID)?;
            if !identifier(publisher)
                || !identifier(name)
                || !ids.insert(&entry.id)
                || !uuid(&entry.package)
                || !uuid(&entry.generation)
                || !packages.insert(&entry.package)
                || entry.version.len() > 128
                || Version::parse(&entry.version).is_err()
            {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }
}

fn identifier(s: &str) -> bool {
    s.len() <= 128
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn uuid(s: &str) -> bool {
    s.len() == 36
        && Uuid::parse_str(s).is_ok_and(|u| {
            u.get_version_num() == 4
                && u.to_string() == s
                && matches!(s.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
        })
}

fn error(e: io::Error) -> String {
    format!("Extension store · {e}")
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(error(e)),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(UNSAFE.into());
        }
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err(UNSAFE.into());
    }
    Ok(Some(meta))
}

fn directory(path: &Path, create: bool) -> Result<bool, String> {
    match metadata(path)? {
        Some(meta) if meta.is_dir() => return Ok(true),
        Some(_) => return Err(UNSAFE.into()),
        None if !create => return Ok(false),
        None => {}
    }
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
    if !metadata(path)?.is_some_and(|m| m.is_dir()) {
        return Err(UNSAFE.into());
    }
    Ok(true)
}

fn read(path: &Path, max: usize) -> Result<Option<Vec<u8>>, String> {
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max as u64 {
        return Err(INVALID.into());
    }
    let file = File::open(path).map_err(error)?;
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() > max {
        return Err(INVALID.into());
    }
    Ok(Some(bytes))
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn home(&self, create: bool) -> Result<bool, String> {
        if !self.root.is_absolute()
            || self.root.to_string_lossy().starts_with("//")
            || self
                .root
                .components()
                .any(|p| matches!(p, Component::ParentDir | Component::CurDir))
        {
            return Err(UNSAFE.into());
        }
        #[cfg(windows)]
        {
            use std::path::Prefix;
            if !matches!(self.root.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            {
                return Err(UNSAFE.into());
            }
            for part in self.root.components() {
                if let Component::Normal(name) = part {
                    vsix::validate_component(&name.to_string_lossy()).map_err(|_| UNSAFE)?;
                }
            }
        }
        for parent in self.root.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if !directory(parent, create)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn index(&self) -> Result<Registry, String> {
        let Some(bytes) = read(&self.root.join(REGISTRY), MAX_BYTES)? else {
            return Ok(Registry {
                version: 1,
                entries: Vec::new(),
            });
        };
        let index: Registry = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        index.validate()?;
        Ok(index)
    }

    fn edit(&self) -> Result<(File, Registry), String> {
        self.home(true)?;
        // Always lock the same sibling inode, never the replaced registry file.
        let path = self.root.join(".lock");
        if metadata(&path)?.is_some_and(|m| !m.is_file()) {
            return Err(UNSAFE.into());
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(error)?;
        for retry in 0..=100 {
            match lock.try_lock() {
                Ok(()) => {
                    let index = self.index()?;
                    directory(&self.root.join("packages"), true)?;
                    return Ok((lock, index));
                }
                Err(fs::TryLockError::WouldBlock) if retry < 100 => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    return Err("Extension store is busy · try again".into());
                }
                Err(e) => return Err(error(e.into())),
            }
        }
        unreachable!()
    }

    fn publish(&self, registry: &Registry) -> Result<(), String> {
        if !self.home(false)? || !directory(&self.root.join("packages"), false)? {
            return Err(UNSAFE.into());
        }
        registry.validate()?;
        let bytes = serde_json::to_vec(registry).map_err(|_| INVALID)?;
        if bytes.len() > MAX_BYTES {
            return Err("Extension registry is full".into());
        }
        let mut file = tempfile::NamedTempFile::new_in(&self.root).map_err(error)?;
        file.write_all(&bytes).map_err(error)?;
        file.as_file().sync_all().map_err(error)?;
        let path = self.root.join(REGISTRY);
        if metadata(&path)?.is_some_and(|m| !m.is_file()) {
            return Err(UNSAFE.into());
        }
        file.persist(path).map_err(|e| error(e.error))?;
        Ok(())
    }

    fn package(&self, record: &Record) -> Result<Installed, String> {
        let dir = self.root.join("packages").join(&record.package);
        if !directory(&dir, false)? || read(&dir.join(MARKER), 1024)? != Some(record.marker()) {
            return Err(STALE.into());
        }
        let manifest = vsix::manifest(&dir)?;
        if manifest.id != record.id || manifest.version != record.version {
            return Err(STALE.into());
        }
        Ok(record.installed(dir, manifest))
    }

    fn current(&self, registry: &Registry, item: &Installed) -> Result<usize, String> {
        let position = registry
            .entries
            .iter()
            .position(|record| record.id == item.manifest.id)
            .ok_or(STALE)?;
        if self.package(&registry.entries[position]).as_ref() != Ok(item) {
            return Err(STALE.into());
        }
        Ok(position)
    }

    /// Read-only discovery. A missing or damaged package is isolated from the
    /// other installs. The registry itself must be valid before any path is used.
    pub fn list(&self) -> Result<Vec<Installed>, String> {
        if !self.home(false)? {
            return Ok(Vec::new());
        }
        let mut index = self.index()?;
        if !directory(&self.root.join("packages"), false)? {
            return Ok(Vec::new());
        }
        // A writer can retire the old package between reading the registry
        // and reading that package. Retry only if the published index moved.
        for _ in 0..3 {
            let mut items: Vec<_> = index
                .entries
                .iter()
                .filter_map(|e| self.package(e).ok())
                .collect();
            if items.len() != index.entries.len() {
                let latest = self.index()?;
                if latest != index {
                    index = latest;
                    continue;
                }
            }
            items.sort_unstable_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
            return Ok(items);
        }
        Err("Extension store is changing · refresh the list".into())
    }

    pub fn install(&self, path: &Path, force: bool) -> Result<Installed, String> {
        self.install_inner(None, path, force)
    }

    pub fn update(&self, item: &Installed, path: &Path, force: bool) -> Result<Installed, String> {
        self.install_inner(Some(item), path, force)
    }

    fn install_inner(
        &self,
        expected: Option<&Installed>,
        path: &Path,
        force: bool,
    ) -> Result<Installed, String> {
        let (_lock, mut registry) = self.edit()?;
        if let Some(item) = expected {
            self.current(&registry, item)?;
        }
        // TempDir owns the fresh UUID directory until publication succeeds.
        // No replacement, rollback or cleanup ever uses the VSIX file name.
        let package = Uuid::new_v4().to_string();
        let stage = tempfile::Builder::new()
            .prefix(&package)
            .rand_bytes(0)
            .tempdir_in(self.root.join("packages"))
            .map_err(error)?;
        let manifest = vsix::extract(path, stage.path())?;
        if !self.home(false)?
            || !directory(&self.root.join("packages"), false)?
            || !directory(stage.path(), false)?
        {
            return Err(UNSAFE.into());
        }
        if expected.is_some_and(|item| item.manifest.id != manifest.id) {
            return Err("The selected VSIX belongs to a different extension".into());
        }
        let mut record = Record {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            package,
            generation: Uuid::new_v4().to_string(),
            enabled: true,
        };
        let old = if let Some(i) = registry
            .entries
            .iter()
            .position(|entry| entry.id == record.id)
        {
            let old = registry.entries.remove(i);
            let before = Version::parse(&old.version).map_err(|_| INVALID)?;
            let after = Version::parse(&record.version).map_err(|_| INVALID)?;
            if !force && after.cmp_precedence(&before).is_lt() {
                return Err(format!(
                    "Downgrading {} from {before} to {after} requires --force",
                    old.id
                ));
            }
            record.enabled = old.enabled;
            Some(old)
        } else {
            if registry.entries.len() >= MAX_PACKAGES {
                return Err("Extension registry is full".into());
            }
            None
        };
        {
            let mut marker = File::create_new(stage.path().join(MARKER)).map_err(error)?;
            marker.write_all(&record.marker()).map_err(error)?;
            marker.sync_all().map_err(error)?;
        }
        let installed = record.installed(stage.path().to_owned(), manifest);
        registry.entries.push(record);
        self.publish(&registry)?;
        let _ = stage.keep();
        if let Some(old) = old {
            self.retire(&old);
        }
        Ok(installed)
    }

    pub fn set_enabled(&self, item: &Installed, enabled: bool) -> Result<Installed, String> {
        let (_lock, mut registry) = self.edit()?;
        let i = self.current(&registry, item)?;
        if enabled == item.enabled {
            return Ok(item.clone());
        }
        let record = &mut registry.entries[i];
        record.enabled = enabled;
        record.generation = Uuid::new_v4().to_string();
        let updated = record.installed(item.directory.clone(), item.manifest.clone());
        self.publish(&registry)?;
        Ok(updated)
    }

    pub fn uninstall(&self, item: &Installed) -> Result<(), String> {
        let (_lock, mut registry) = self.edit()?;
        let i = self.current(&registry, item)?;
        let old = registry.entries.remove(i);
        self.publish(&registry)?;
        self.retire(&old);
        Ok(())
    }

    fn retire(&self, record: &Record) {
        // A failed cleanup must not roll back an already published version.
        // Avoid sweeping orphans: an unknown directory may belong to the user.
        if self.home(false) == Ok(true)
            && directory(&self.root.join("packages"), false) == Ok(true)
            && let Ok(package) = self.package(record)
        {
            let _ = fs::remove_dir_all(package.directory);
        }
    }
}

#[cfg(test)]
mod tests;
