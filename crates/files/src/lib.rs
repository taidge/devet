use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use ignore::WalkBuilder;
use tempfile::NamedTempFile;

pub mod encoding;
pub mod ops;
pub mod vfs;
use devet_pattern as pattern;
mod scoped;
pub mod search_editor;
pub use devet_explorer::{excluded, relocated, selection};
mod watcher;
pub use encoding::{
    BinaryPreview, DecodedText, LoadedFile, ReadPolicy, TextEncoding, decode_bytes,
    format_hex_preview, read_with_policy, save_encoded,
};
pub use pattern::{MAX_BYTES, Options, Pattern};
pub use scoped::{
    DocumentSource, FileReplacement, LocalSource, ReplacementMatch, ScopeFilter, SourceText,
    preview_scoped, preview_scoped_in, search_scoped, search_scoped_in,
};
pub use vfs::{
    LocalWorkspaceFs, TrashPolicy, VFS_NODE_LIMIT, VFS_UNDO_DATA_LIMIT, VfsJournal, VfsOperation,
    VfsStamp, VfsStep, WorkspaceFs, normalize_vfs_rel_path,
};
pub use watcher::{DiskEvents, FileIdentity, Watcher};

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub dir: bool,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
    pub preview: String,
}

/// The explorer keeps dotfiles and ignored sources accessible for manual editing.
pub fn list(dir: &Path) -> Result<Vec<Entry>, String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut result = Vec::new();
    for item in entries.flatten() {
        let Ok(kind) = item.file_type() else { continue };
        if kind.is_file() || (kind.is_dir() && !excluded(&item.file_name())) {
            result.push(Entry {
                path: item.path(),
                dir: kind.is_dir(),
            });
        }
    }
    result.sort_by_cached_key(|item| {
        (
            !item.dir,
            item.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase(),
        )
    });
    Ok(result)
}

/// Search and quick open agree on the scope, including .gitignore in unversioned folders.
fn source_walker(
    root: &Path,
    use_ignores: bool,
    allowed: Option<std::collections::HashSet<PathBuf>>,
) -> ignore::Walk {
    WalkBuilder::new(root)
        .standard_filters(use_ignores)
        .hidden(false)
        .follow_links(false)
        .require_git(false)
        .max_filesize(allowed.is_none().then_some(MAX_BYTES))
        .filter_entry(move |entry| {
            entry.depth() == 0
                || (allowed
                    .as_ref()
                    .is_none_or(|paths| paths.contains(entry.path()))
                    && (!entry.file_type().is_some_and(|t| t.is_dir())
                        || !excluded(entry.file_name())))
        })
        .sort_by_file_name(OsStr::cmp)
        .build()
}

fn sources(root: &Path) -> impl Iterator<Item = PathBuf> {
    source_walker(root, true, None)
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .map(|entry| entry.into_path())
}

pub fn files(root: &Path, limit: usize) -> Vec<PathBuf> {
    sources(root).take(limit).collect()
}

fn preview(line: &str, at: usize) -> String {
    let start = line[..at]
        .char_indices()
        .rev()
        .nth(39)
        .map_or(0, |(i, _)| i);
    let end = line[start..]
        .char_indices()
        .nth(160)
        .map_or(line.len(), |(i, _)| start + i);
    let mut snippet = line[start..end].trim().to_owned();
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < line.len() {
        snippet.push('…');
    }
    snippet
}

pub fn search(root: &Path, query: &str, limit: usize) -> Vec<Hit> {
    search_with(root, query, Options::default(), limit).unwrap_or_default()
}

/// Apply the same pattern as the editor to each LF-normalized file on disk.
/// Include the first line of a multiline match, using one-based UTF-16 columns.
pub fn search_with(
    root: &Path,
    query: &str,
    options: Options,
    limit: usize,
) -> Result<Vec<Hit>, String> {
    search_scoped(
        root,
        query,
        options,
        limit,
        &ScopeFilter::default(),
        &Default::default(),
    )
}

/// Retain the exact UTF-8 bytes (including any BOM and mixed line endings) as a save baseline.
pub fn read(path: &Path) -> Result<String, String> {
    let error = |e| format!("{}: {e}", path.display());
    let meta = fs::symlink_metadata(path).map_err(error)?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let too_large = || format!("{} exceeds the 2 MiB editor limit", path.display());
    if meta.len() > MAX_BYTES {
        return Err(too_large());
    }
    // Bound the actual read even if the file grows after metadata() returns.
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .map_err(error)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(too_large());
    }
    if bytes.contains(&0) {
        return Err(format!("{} appears to be binary", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8", path.display()))
}

/// Stage in the same directory so the final rename stays on the destination volume.
/// A missing baseline is create-only. Existing files use an optimistic content check
/// immediately before replacement; there is no lock on other editors.
pub fn save(path: &Path, text: &str, expected: Option<&str>) -> Result<(), String> {
    if text.len() as u64 > MAX_BYTES || text.contains('\0') {
        return Err("Save requires a text file up to 2 MiB without NUL bytes".into());
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("Invalid path: {}", path.display()))?;
    let error = |e| format!("{}: {e}", path.display());
    let mut stage = NamedTempFile::new_in(parent).map_err(error)?;
    stage.write_all(text.as_bytes()).map_err(error)?;
    if expected.is_some() {
        let meta = fs::symlink_metadata(path).map_err(error)?;
        if !meta.is_file() || meta.permissions().readonly() {
            return Err(format!("Cannot replace {}", path.display()));
        }
        #[cfg(unix)]
        stage
            .as_file()
            .set_permissions(meta.permissions())
            .map_err(error)?;
    }
    stage.as_file().sync_all().map_err(error)?;
    if let Some(original) = expected {
        replace_existing(stage, path, original, std::thread::sleep)?;
    } else {
        stage.persist_noclobber(path).map_err(|e| error(e.error))?;
    }
    Ok(())
}

// On Windows a reader can briefly deny delete sharing. Only retry the
// atomic rename, with a fresh baseline check before every attempt.
fn replace_existing(
    mut stage: NamedTempFile,
    path: &Path,
    original: &str,
    mut wait: impl FnMut(std::time::Duration),
) -> Result<(), String> {
    let mut delays = [4, 12, 32].into_iter();
    loop {
        if read(path)? != original {
            return Err(format!(
                "{} changed on disk. Save as a different file.",
                path.display()
            ));
        }
        let Err(failed) = stage.persist(path) else {
            return Ok(());
        };
        if cfg!(windows)
            && matches!(failed.error.raw_os_error(), Some(5 | 32 | 33))
            && let Some(ms) = delays.next()
        {
            stage = failed.file;
            wait(std::time::Duration::from_millis(ms));
            let meta =
                fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(format!("Cannot replace {}", path.display()));
            }
            continue;
        }
        return Err(format!("{}: {}", path.display(), failed.error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn explorer_and_index_have_different_ignore_rules() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for name in ["target", ".git", "node_modules", "src"] {
            fs::create_dir(root.join(name)).unwrap();
            fs::write(root.join(name).join("main.rs"), "fn main() {}").unwrap();
        }
        fs::write(root.join(".gitignore"), "generated.rs\n").unwrap();
        fs::write(root.join("generated.rs"), "fn main() {}").unwrap();
        let entries = list(root).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries[0].dir);
        assert_eq!(entries[0].path, root.join("src"));
        assert_eq!(entries[1].path, root.join(".gitignore"));
        assert_eq!(entries[2].path, root.join("generated.rs"));
        assert_eq!(
            files(root, 20),
            [root.join(".gitignore"), root.join("src/main.rs")]
        );
        assert_eq!(files(root, 1).len(), 1);
        assert!(files(root, 0).is_empty());
        let hits = search(root, "main", 99);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, root.join("src/main.rs"));
    }

    #[test]
    fn literal_search_tracks_editor_positions_and_limits() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let raw = "\u{feff}😀A.b a.B\r\nAxB\r界a.b";
        fs::write(root.join("test.txt"), raw).unwrap();
        let hits = search(root, "a.b", 8);
        let positions: Vec<_> = hits.iter().map(|h| (h.line, h.column)).collect();
        assert_eq!(positions, [(1, 3), (1, 7), (3, 2)]);
        assert_eq!(hits[0].preview, "😀A.b a.B");
        assert_eq!(search(root, "A.B", 1).len(), 1);
        assert!(search(root, "", 10).is_empty());
        assert!(search(root, "a", 0).is_empty());
    }

    #[test]
    fn workspace_regex_matches_normalized_text_and_reports_utf16_columns() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let path = root.join("demo.txt");
        fs::write(&path, "\u{feff}🦀Foo\r\nbar\rfoo\r\nFoo\r\nbar\n").unwrap();
        fs::write(root.join("binary"), b"Foo\nbar\0").unwrap();
        let options = Options {
            case: true,
            word: true,
            regex: true,
        };
        let hits = search_with(root, r"Foo\nbar$", options, 20).unwrap();
        let positions: Vec<_> = hits.iter().map(|h| (h.line, h.column)).collect();
        assert_eq!(positions, [(1, 3), (4, 1)]);
        assert_eq!(hits[0].path, path);
        assert_eq!(hits[0].preview, "🦀Foo");
        assert_eq!(
            search_with(
                root,
                "^",
                Options {
                    word: false,
                    ..options
                },
                3
            )
            .unwrap()
            .len(),
            3
        );
        assert!(search_with(root, "(", options, 20).is_err());
        assert!(search_with(root, "", options, 20).unwrap().is_empty());
        assert!(search_with(&root.join("missing"), "Foo", options, 20).is_err());
    }

    #[test]
    fn long_unicode_lines_have_bounded_previews_near_the_match() {
        let line = format!("{}needle{}", "界".repeat(400), "😀".repeat(400));
        let snippet = preview(&line, line.find("needle").unwrap());
        assert!(snippet.contains("needle"));
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        assert!(snippet.chars().count() <= 162);
    }

    #[test]
    fn reads_preserve_utf8_and_reject_binary_invalid_and_oversized_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("例.txt");
        let raw = "\u{feff}text\r\n第二行\n";
        fs::write(&path, raw).unwrap();
        assert_eq!(read(&path).unwrap(), raw);
        fs::write(&path, b"hello\0world").unwrap();
        assert!(read(&path).is_err());
        fs::write(&path, [0xff]).unwrap();
        assert!(read(&path).is_err());
        fs::write(&path, vec![b'x'; MAX_BYTES as usize]).unwrap();
        assert_eq!(read(&path).unwrap().len(), MAX_BYTES as usize);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(read(&path).is_err());
        assert!(read(dir.path()).is_err());
    }

    #[test]
    fn save_preserves_external_edits_and_cleans_staging_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("work.txt");
        save(&path, "first\r\n", None).unwrap();
        assert!(save(&path, "new", None).is_err());
        assert!(save(&path, "new", Some("first\n")).is_err());
        assert_eq!(read(&path).unwrap(), "first\r\n");
        save(&path, "second", Some("first\r\n")).unwrap();
        assert_eq!(read(&path).unwrap(), "second");
        fs::write(&path, "external").unwrap();
        assert!(save(&path, "mine", Some("second")).is_err());
        assert_eq!(read(&path).unwrap(), "external");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        fs::remove_file(&path).unwrap();
        assert!(save(&path, "mine", Some("external")).is_err());
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_save_rechecks_after_a_reader_denies_delete_sharing() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("work.txt");
        for external in [false, true] {
            fs::write(&path, "base").unwrap();
            let mut stage = NamedTempFile::new_in(dir.path()).unwrap();
            stage.write_all(b"ours").unwrap();
            let mut reader = Some(
                File::options()
                    .read(true)
                    .share_mode(3)
                    .open(&path)
                    .unwrap(),
            );
            let result = replace_existing(stage, &path, "base", |_| {
                drop(reader.take());
                if external {
                    fs::write(&path, "theirs").unwrap();
                }
            });
            assert!(reader.is_none());
            if external {
                assert!(result.unwrap_err().contains("changed on disk"));
                assert_eq!(read(&path).unwrap(), "theirs");
            } else {
                result.unwrap();
                assert_eq!(read(&path).unwrap(), "ours");
            }
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_executable_mode_and_does_not_replace_links() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempdir().unwrap();
        let path = dir.path().join("script");
        save(&path, "first", None).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        save(&path, "next", Some("first")).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o750
        );
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(save(&link, "changed", Some("next")).is_err());
        assert!(link.is_symlink());
        assert_eq!(read(&path).unwrap(), "next");
    }
}
