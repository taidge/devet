//! Local VSIX reader. The archive never supplies a destination directory or
//! permissions. Inspection and installation both validate the complete index.
use super::Manifest;
use devet_config::theme::extensions::Catalog;
use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use zip::{CompressionMethod, HasZipMetadata, ZipArchive};

mod metadata;
mod paths;
#[cfg(test)]
mod tests;

pub(crate) use metadata::manifest;
#[cfg(windows)]
pub(crate) use paths::validate as validate_component;

const MIB: u64 = 1024 * 1024;
const MAX_PACKAGE: u64 = 128 * MIB;
const MAX_TOTAL: u64 = 512 * MIB;
const MAX_FILE: u64 = 64 * MIB;
const MAX_METADATA: u64 = 2 * MIB;
const MAX_ENTRIES: usize = 16_384;
const PACKAGE: &str = "extension/package.json";
const NLS: &str = "extension/package.nls.json";

pub(crate) fn inspect(path: &Path) -> Result<Manifest, String> {
    Ok(Package::open(path)?.manifest)
}

/// The caller owns this empty staging directory and discards it on any error.
pub(crate) fn extract(path: &Path, empty_dir: &Path) -> Result<Manifest, String> {
    let root = paths::local(empty_dir, true)?;
    if fs::read_dir(&root).map_err(error)?.next().is_some() {
        return Err("VSIX staging directory is not empty".into());
    }
    let mut package = Package::open(path)?;
    for relative in package.directories {
        let dest = paths::destination(&root, &relative)?;
        fs::create_dir(dest).map_err(error)?;
    }
    for (index, relative) in package.files.into_iter().enumerate() {
        let file = package.archive.by_index(index).map_err(error)?;
        let size = file.size();
        let mut input = file.take(size + 1);
        let written = if let Some(relative) = relative {
            let path = paths::destination(&root, &relative)?;
            let mut target = File::create_new(path).map_err(error)?;
            io::copy(&mut input, &mut target)
        } else {
            // OPC metadata is not installed. Still consume it to validate CRC and length.
            io::copy(&mut input, &mut io::sink())
        }
        .map_err(error)?;
        if written != size {
            return Err("VSIX entry length does not match its header".into());
        }
    }

    {
        let catalog = Catalog::scan(&[root]);
        if !catalog
            .entries
            .iter()
            .map(|entry| &entry.id)
            .eq(&package.manifest.themes)
            || !catalog
                .icons
                .iter()
                .map(|entry| &entry.id)
                .eq(&package.manifest.icon_themes)
            || !catalog
                .products
                .iter()
                .map(|entry| &entry.id)
                .eq(&package.manifest.product_icon_themes)
        {
            return Err(catalog
                .warnings
                .into_iter()
                .next()
                .unwrap_or_else(|| "Missing or invalid VSIX theme contributions".into()));
        }
        let product_bytes =
            devet_config::theme::extensions::product::ProductTheme::validate_package(&catalog)?;
        for entry in catalog.entries {
            entry
                .compile()
                .map_err(|e| format!("Invalid theme {}: {e}", entry.id))?;
        }
        let mut remaining = MAX_TOTAL.saturating_sub(product_bytes as u64);
        for entry in catalog.icons {
            let theme = entry
                .compile()
                .map_err(|e| format!("Invalid file icon theme {}: {e}", entry.id))?;
            remaining = remaining
                .checked_sub(theme.resource_bytes() as u64)
                .ok_or("Combined VSIX file icon theme resources exceed 512 MiB")?;
        }
        for language in catalog.language_icons {
            for path in [language.light, language.dark] {
                let meta = fs::symlink_metadata(&path).map_err(error)?;
                if paths::linked(&meta)
                    || !meta.is_file()
                    || meta.len() == 0
                    || meta.len() > 8 * MIB
                {
                    return Err(format!("Invalid language icon for {}", language.id));
                }
            }
        }
    }
    Ok(package.manifest)
}

fn error(err: impl std::fmt::Display) -> String {
    format!("Cannot read or install VSIX: {err}")
}

struct Package {
    archive: ZipArchive<Cursor<Vec<u8>>>,
    manifest: Manifest,
    directories: Vec<PathBuf>,
    // One item per archive entry, including non-installed metadata.
    files: Vec<Option<PathBuf>>,
}

// Count even files outside extension/. ZIP64 sizes are untrusted, so compare
// against the remaining budgets before adding anything.
#[derive(Default)]
struct Budget {
    stored: u64,
    unpacked: u64,
}

impl Budget {
    fn add(&mut self, stored: u64, unpacked: u64, limit: u64) -> Result<(), String> {
        if stored > MAX_PACKAGE - self.stored
            || unpacked > MAX_TOTAL - self.unpacked
            || unpacked > limit
        {
            return Err("VSIX entry or package exceeds size limit".into());
        }
        self.stored += stored;
        self.unpacked += unpacked;
        Ok(())
    }
}

impl Package {
    fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(paths::local(path, false)?).map_err(error)?;
        if file.metadata().map_err(error)?.len() > MAX_PACKAGE {
            return Err("VSIX is larger than 128 MiB".into());
        }
        // All passes over the central directory, manifests and payloads use the
        // very same bytes, even if the user replaces the file during extraction.
        let mut bytes = Vec::new();
        file.take(MAX_PACKAGE + 1)
            .read_to_end(&mut bytes)
            .map_err(error)?;
        if bytes.len() as u64 > MAX_PACKAGE {
            return Err("VSIX is larger than 128 MiB".into());
        }
        // ZipArchive builds an in-memory index. Check the declared count first.
        let count =
            zip::unstable::read::ZipIterable::try_new(Cursor::new(&bytes), Default::default())
                .map_err(error)?
                .len();
        if count > MAX_ENTRIES {
            return Err("VSIX contains too many entries".into());
        }
        let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(error)?;
        if archive.len() != count || archive.has_duplicate_names() {
            return Err("Duplicate or inconsistent VSIX entries".into());
        }
        archive.validate_header_consistency().map_err(error)?;
        let mut layout = paths::Layout::default();
        let mut budget = Budget::default();
        let mut files = Vec::with_capacity(count);
        let mut manifest = None;
        let mut messages = None;
        for index in 0..count {
            let entry = archive.by_index_data(index).map_err(error)?;
            let data = entry.get_metadata();
            if entry.encrypted() || data.flags.as_u16() & 0x2040 != 0 {
                return Err("Encrypted VSIX entries are not supported".into());
            }
            if !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            ) {
                return Err("Unsupported VSIX compression method".into());
            }
            let name = entry.name().map_err(error)?;
            let directory = name.ends_with('/');
            let attributes = data.external_attributes;
            let kind = (attributes >> 16) & 0o170000;
            // Also check raw attributes for ZIPs marked as DOS despite
            // providing Unix file modes. Never restore device/reparse flags.
            let expected_kind = if directory { 0o040000 } else { 0o100000 };
            if entry.is_symlink()
                || attributes & 0x448 != 0
                || (!directory && attributes & 0x10 != 0)
                || (kind != 0 && kind != expected_kind)
                || entry.is_dir() != directory
                || (directory && entry.size() != 0)
            {
                return Err("Special files and links are not allowed in VSIX packages".into());
            }
            let limit = match name.as_ref() {
                PACKAGE => {
                    manifest = Some(index);
                    MAX_METADATA
                }
                NLS => {
                    messages = Some(index);
                    MAX_METADATA
                }
                _ => MAX_FILE,
            };
            budget.add(entry.compressed_size(), entry.size(), limit)?;
            files.push(layout.register(&name, directory)?);
        }

        let mut text = |index: usize| -> Result<String, String> {
            let file = archive.by_index(index).map_err(error)?;
            let size = file.size();
            let mut value = String::new();
            file.take(size + 1)
                .read_to_string(&mut value)
                .map_err(error)?;
            if value.len() as u64 != size {
                return Err("Unexpected VSIX metadata length".into());
            }
            Ok(value)
        };
        let package = text(manifest.ok_or("Missing extension/package.json")?)?;
        let nls = messages.map(text).transpose()?;
        Ok(Self {
            archive,
            manifest: metadata::parse(&package, nls.as_deref())?,
            directories: layout.directories,
            files,
        })
    }
}
