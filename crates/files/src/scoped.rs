//! Read-only workspace search. Both result types use the same walker,
//! document overlays, normalization, and editor pattern semantics.
use super::{Hit, MAX_BYTES, Options, Pattern, pattern::append, preview, read, sources};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::{
    collections::{HashMap, HashSet},
    fs,
    ops::ControlFlow,
    path::{Component, Path, PathBuf},
};

const MAX_FILES: usize = 100;
const MAX_PREVIEW: usize = 16 * 1024 * 1024;
const PREVIEW_LIMIT: &str = "Replace preview exceeds 100 files or 16 MiB. Narrow the search.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeFilter {
    pub include: String,
    pub exclude: String,
}

/// Byte ranges into the two immutable UTF-8 snapshots, in source order.
#[derive(Clone, Debug)]
pub struct ReplacementMatch {
    pub before: std::ops::Range<usize>,
    pub after: std::ops::Range<usize>,
    pub line: usize,
    pub column: usize,
    pub preview: String,
}

#[derive(Clone, Debug)]
pub struct FileReplacement {
    pub path: PathBuf,
    pub before: String,
    pub after: String,
    pub count: usize,
    pub changes: Vec<ReplacementMatch>,
}

impl FileReplacement {
    /// Rebuild from the two reviewed snapshots. Excluded indices are zero-based
    /// and refer to the original match order, including empty replacements.
    pub fn render(&self, excluded: &HashSet<usize>) -> Result<String, String> {
        const INVALID: &str = "Invalid replacement preview. Refresh the search.";
        if self.count != self.changes.len() || excluded.iter().any(|&i| i >= self.count) {
            return Err(INVALID.into());
        }
        // Excluding a deletion can make a mixed result larger than either
        // snapshot. Check the limit at each append, before allocating.
        let limit = MAX_BYTES as usize;
        let mut output = String::with_capacity(self.after.len().min(limit));
        let (mut src, mut dst) = (0, 0);
        for (i, change) in self.changes.iter().enumerate() {
            let gap = self.before.get(src..change.before.start).ok_or(INVALID)?;
            if self.after.get(dst..change.after.start) != Some(gap) {
                return Err(INVALID.into());
            }
            let original = self.before.get(change.before.clone()).ok_or(INVALID)?;
            let updated = self.after.get(change.after.clone()).ok_or(INVALID)?;
            append(&mut output, gap, limit)?;
            append(
                &mut output,
                if excluded.contains(&i) {
                    original
                } else {
                    updated
                },
                limit,
            )?;
            src = change.before.end;
            dst = change.after.end;
        }
        let tail = self.before.get(src..).ok_or(INVALID)?;
        if self.after.get(dst..) != Some(tail) {
            return Err(INVALID.into());
        }
        append(&mut output, tail, limit)?;
        Ok(output)
    }
}

/// Split only top-level commas. For example, *.{rs,toml},foo[1,2].txt
/// contains two patterns. GlobBuilder handles malformed classes or braces.
pub(super) fn globs(input: &str, field: &str) -> Result<GlobSet, String> {
    globs_with_case(input, field, cfg!(windows))
}

fn globs_with_case(input: &str, field: &str, case_insensitive: bool) -> Result<GlobSet, String> {
    let mut builder = GlobSetBuilder::new();
    let mut braces = 0usize;
    let mut class = false;
    let parts = input.split(|ch| {
        match ch {
            '[' => class = true,
            ']' => class = false,
            '{' if !class => braces += 1,
            '}' if !class => braces = braces.saturating_sub(1),
            ',' if !class && braces == 0 => return true,
            _ => {}
        }
        false
    });
    for part in parts.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = part.replace('\\', "/");
        let rooted = normalized.starts_with("./") || normalized.starts_with('/');
        let relative = normalized
            .strip_prefix("./")
            .unwrap_or(&normalized)
            .trim_matches('/');
        if relative.split('/').any(|c| c == "..") || relative.contains('\0') {
            return Err(format!("Invalid {field} pattern: {part}"));
        }
        let mut glob = if relative.is_empty() || relative == "." {
            "**".to_owned()
        } else if !rooted && relative.starts_with('.') {
            format!("*{relative}")
        } else {
            relative.to_owned()
        };
        if !rooted && glob != "**" && !glob.starts_with("**/") {
            glob.insert_str(0, "**/");
        }
        let mut add = |s: &str| -> Result<(), String> {
            builder.add(
                GlobBuilder::new(s)
                    .literal_separator(true)
                    .backslash_escape(false)
                    .case_insensitive(case_insensitive)
                    .build()
                    .map_err(|e| format!("Invalid {field} pattern: {e}"))?,
            );
            Ok(())
        };
        add(&glob)?;
        // A folder name selects its contents as well. An explicit file glob
        // such as ./src/*.rs stays within that directory.
        if glob != "**"
            && !glob.ends_with("/**")
            && (normalized.ends_with('/') || !relative.contains(['*', '?', '[', '{']))
        {
            add(&format!("{glob}/**"))?;
        }
    }
    builder
        .build()
        .map_err(|e| format!("Invalid {field} filter: {e}"))
}

pub(super) fn normalize(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

/// Content supplied by a `DocumentSource` for an in-scope file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceText {
    /// An open editor buffer whose leading BOM (if any) was already decoded on open.
    Buffer(String),
    /// Raw UTF-8 file text from local or remote storage (leading BOM is stripped).
    Stored(String),
}

impl SourceText {
    fn into_normalized(self) -> Option<String> {
        match self {
            Self::Buffer(text) => {
                if text.contains('\0') || text.len() as u64 > MAX_BYTES {
                    return None;
                }
                Some(normalize(text))
            }
            Self::Stored(mut raw) => {
                if raw.contains('\0') || raw.len() as u64 > MAX_BYTES {
                    return None;
                }
                if raw.starts_with('\u{feff}') {
                    raw.remove(0);
                }
                Some(normalize(raw))
            }
        }
    }
}

/// Pluggable document enumerator and lazy reader for local directories or remote VFS (SFTP, SSH, WSL).
pub trait DocumentSource {
    /// Whether `include` and `exclude` globs match case-insensitively.
    fn case_insensitive(&self) -> bool {
        cfg!(windows)
    }

    /// Visit workspace candidate files as `(full_path, workspace_relative_path)` pairs.
    /// Returning `ControlFlow::Break(())` stops enumeration early (e.g. once `limit` hits are found).
    fn visit_candidates(
        &self,
        visit: &mut dyn FnMut(&Path, &Path) -> ControlFlow<()>,
    ) -> Result<(), String>;

    /// Load text for a candidate that already passed `.code-search` and `ScopeFilter` checks.
    fn read_text(&self, path: &Path, relative: &Path) -> Option<SourceText>;
}

/// Default `DocumentSource` backed by `ignore::WalkBuilder`, local disk reads, and open buffers.
pub struct LocalSource<'a> {
    root: &'a Path,
    open: &'a HashMap<PathBuf, String>,
}

impl<'a> LocalSource<'a> {
    pub fn new(root: &'a Path, open: &'a HashMap<PathBuf, String>) -> Self {
        Self { root, open }
    }
}

impl DocumentSource for LocalSource<'_> {
    fn visit_candidates(
        &self,
        visit: &mut dyn FnMut(&Path, &Path) -> ControlFlow<()>,
    ) -> Result<(), String> {
        fs::metadata(self.root).map_err(|e| format!("{}: {e}", self.root.display()))?;
        for path in sources(self.root) {
            let Ok(relative) = path.strip_prefix(self.root) else {
                continue;
            };
            if visit(&path, relative).is_break() {
                break;
            }
        }
        Ok(())
    }

    fn read_text(&self, path: &Path, _relative: &Path) -> Option<SourceText> {
        // Walk first. Extra map entries cannot bypass workspace boundaries,
        // ignores, link handling or the on-disk file size limit.
        if let Some(current) = self.open.get(path) {
            Some(SourceText::Buffer(current.clone()))
        } else {
            read(path).ok().map(SourceText::Stored)
        }
    }
}

fn valid_relative(relative: &Path) -> bool {
    let mut non_empty = false;
    for component in relative.components() {
        if !matches!(component, Component::Normal(_)) {
            return false;
        }
        non_empty = true;
    }
    non_empty
}

fn visit_scoped_documents<S: DocumentSource>(
    source: &S,
    scope: &ScopeFilter,
    mut on_doc: impl FnMut(&Path, String) -> Result<ControlFlow<()>, String>,
) -> Result<(), String> {
    let include = globs_with_case(&scope.include, "include", source.case_insensitive())?;
    let exclude = globs_with_case(&scope.exclude, "exclude", source.case_insensitive())?;
    let mut failure = None;
    source.visit_candidates(&mut |path, relative| {
        if !valid_relative(relative)
            || devet_search_document::is_search(path)
            || devet_search_document::is_search(relative)
        {
            return ControlFlow::Continue(());
        }
        if (!include.is_empty() && !include.is_match(relative)) || exclude.is_match(relative) {
            return ControlFlow::Continue(());
        }
        let Some(text) = source
            .read_text(path, relative)
            .and_then(SourceText::into_normalized)
        else {
            return ControlFlow::Continue(());
        };
        match on_doc(path, text) {
            Ok(flow) => flow,
            Err(err) => {
                failure = Some(err);
                ControlFlow::Break(())
            }
        }
    })?;
    match failure {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Resolve increasing UTF-8 offsets in one pass, even for many hits on
/// a long line. Both search and replacement rows use the original text.
fn locations(text: &str) -> impl FnMut(usize) -> (usize, usize, String) + '_ {
    let mut lines = text.split('\n');
    let mut line = lines.next().unwrap();
    let (mut row, mut start, mut previous, mut column) = (1, 0, 0, 1);
    move |offset| {
        while offset > start + line.len() {
            start += line.len() + 1;
            line = lines.next().unwrap();
            row += 1;
            previous = start;
            column = 1;
        }
        column += text[previous..offset].encode_utf16().count();
        previous = offset;
        (row, column, preview(line, offset - start))
    }
}

/// The first line of each match with one-based row and UTF-16 column.
/// A search may stop at the display limit. A preview always scans to completion.
pub fn search_scoped(
    root: &Path,
    query: &str,
    options: Options,
    limit: usize,
    scope: &ScopeFilter,
    open: &HashMap<PathBuf, String>,
) -> Result<Vec<Hit>, String> {
    search_scoped_in(&LocalSource::new(root, open), query, options, limit, scope)
}

/// Run a scoped workspace search against any local or remote `DocumentSource`.
pub fn search_scoped_in<S: DocumentSource>(
    source: &S,
    query: &str,
    options: Options,
    limit: usize,
    scope: &ScopeFilter,
) -> Result<Vec<Hit>, String> {
    let mut hits = Vec::new();
    if query.is_empty() {
        return Ok(hits);
    }
    let pattern = Pattern::new(query, options)?;
    if limit == 0 {
        return Ok(hits);
    }
    visit_scoped_documents(source, scope, |path, text| {
        let mut locate = locations(&text);
        for found in pattern.matches(&text) {
            let (line, column, preview) = locate(found.start);
            hits.push(Hit {
                path: path.to_owned(),
                line,
                column,
                preview,
            });
            if hits.len() == limit {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(hits)
}

/// Changed documents only, with normalized LF snapshots. The caller must
/// recheck each baseline against its current buffer before applying edits.
pub fn preview_scoped(
    root: &Path,
    query: &str,
    options: Options,
    replacement: &str,
    scope: &ScopeFilter,
    open: &HashMap<PathBuf, String>,
) -> Result<Vec<FileReplacement>, String> {
    preview_scoped_in(
        &LocalSource::new(root, open),
        query,
        options,
        replacement,
        scope,
    )
}

/// Build a bounded, selectively renderable replacement preview over any `DocumentSource`.
pub fn preview_scoped_in<S: DocumentSource>(
    source: &S,
    query: &str,
    options: Options,
    replacement: &str,
    scope: &ScopeFilter,
) -> Result<Vec<FileReplacement>, String> {
    let mut edits = Vec::new();
    if query.is_empty() {
        return Ok(edits);
    }
    let pattern = Pattern::new(query, options)?;
    if replacement.contains('\0') || replacement.len() > MAX_BYTES as usize {
        return Err("Replacement must be text up to 2 MiB without NUL bytes".into());
    }
    let replacement = normalize(replacement.to_owned());
    let mut bytes = 0;
    visit_scoped_documents(source, scope, |path, before| {
        if pattern.count(&before, 1) == 0 {
            return Ok(ControlFlow::Continue(()));
        }
        // Bound the trace even for a zero-width match at every scalar.
        // Defer previews until we know this file actually changes.
        let available = MAX_PREVIEW
            .saturating_sub(bytes)
            .saturating_sub(before.len());
        let max_changes = available / size_of::<ReplacementMatch>();
        let mut changes = Vec::new();
        let (after, count) = pattern
            .replace_recording(
                &before,
                &replacement,
                MAX_BYTES as usize,
                |before, after| {
                    if changes.len() < max_changes {
                        changes.push(ReplacementMatch {
                            before,
                            after,
                            line: 0,
                            column: 0,
                            preview: String::new(),
                        });
                    }
                },
            )
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if before == after {
            return Ok(ControlFlow::Continue(()));
        }
        bytes += before.len() + after.len() + changes.len() * size_of::<ReplacementMatch>();
        if count != changes.len() || edits.len() >= MAX_FILES || bytes > MAX_PREVIEW {
            return Err(PREVIEW_LIMIT.into());
        }
        changes.shrink_to_fit();
        {
            let mut locate = locations(&before);
            for change in &mut changes {
                (change.line, change.column, change.preview) = locate(change.before.start);
                // Ellipses can double String's spare capacity on long lines.
                // Retain only the actual text of each approved preview.
                change.preview.shrink_to_fit();
                bytes += change.preview.len();
                if bytes > MAX_PREVIEW {
                    return Err(PREVIEW_LIMIT.into());
                }
            }
        }
        edits.push(FileReplacement {
            path: path.to_owned(),
            before,
            after,
            count,
            changes,
        });
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn scope(include: &str, exclude: &str) -> ScopeFilter {
        ScopeFilter {
            include: include.into(),
            exclude: exclude.into(),
        }
    }

    #[test]
    fn glob_filters_are_relative_and_exclusion_wins() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for name in [
            "lib.rs",
            "src/main.rs",
            "src/test.rs",
            "src/deep/demo.rs",
            "src/logo.svg",
            "pkg/src/demo.rs",
            "pkg/test.toml",
            "pkg/[1].txt",
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "target").unwrap();
        }
        let list = |include, exclude| {
            search_scoped(
                root,
                "target",
                Options::default(),
                99,
                &scope(include, exclude),
                &HashMap::new(),
            )
            .unwrap()
            .into_iter()
            .map(|h| h.path.strip_prefix(root).unwrap().to_owned())
            .collect::<Vec<_>>()
        };
        assert_eq!(
            list(" *.{rs,toml},   *.svg, ", "test.*,deep,./pkg/src/**"),
            [
                Path::new("lib.rs"),
                Path::new("src/logo.svg"),
                Path::new("src/main.rs")
            ]
        );
        assert_eq!(list(r".\src\*.rs", "test.rs"), [Path::new("src/main.rs")]);
        assert_eq!(list("src/**", "./src/"), [Path::new("pkg/src/demo.rs")]);
        assert_eq!(list("*.rs", "pkg,src"), [Path::new("lib.rs")]);
        assert_eq!(list("*.txt", "*.txt"), Vec::<PathBuf>::new());
        assert_eq!(
            list("", "")
                .iter()
                .map(|p| root.join(p))
                .collect::<Vec<_>>(),
            crate::files(root, 99)
        );
    }

    #[test]
    fn preview_matches_unsaved_buffers_and_disk_without_writing() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join(".gitignore"), "ignored.rs\n").unwrap();
        let disk = root.join("disk.rs");
        let edited = root.join("src/open.rs");
        let raw = "\u{feff}Foo:7\r\nfoo:12\rend";
        fs::write(&disk, raw).unwrap();
        fs::write(&edited, "no matches on disk").unwrap();
        for name in [
            "ignored.rs",
            "target/main.rs",
            "src/skip.rs",
            "clean.rs",
            "readme.md",
        ] {
            fs::write(root.join(name), "Foo:1").unwrap();
        }
        let open = HashMap::from([
            (edited.clone(), "🦀foo:42\n".into()),
            (root.join("clean.rs"), "already fixed".into()),
            (root.join("ignored.rs"), "Foo:0".into()),
            (root.join("target/main.rs"), "Foo:0".into()),
            (root.join("missing.rs"), "Foo:0".into()),
            (root.join("../outside.rs"), "Foo:0".into()),
        ]);
        let scope = scope("*.rs", "skip.rs");
        let opts = Options {
            regex: true,
            word: true,
            case: false,
        };
        let q = r"(?P<name>foo):(\d+)";
        let hits = search_scoped(root, q, opts, 10, &scope, &open).unwrap();
        let edits = preview_scoped(root, q, opts, r"$2=$name", &scope, &open).unwrap();
        assert_eq!(hits.len(), 3);
        assert_eq!(edits.iter().map(|e| e.count).sum::<usize>(), hits.len());
        assert_eq!(hits[2].path, edited);
        assert_eq!((hits[2].line, hits[2].column), (1, 3));
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0].path, disk);
        assert_eq!(edits[0].before, "Foo:7\nfoo:12\nend");
        assert_eq!(edits[0].after, "7=Foo\n12=foo\nend");
        assert_eq!(edits[1].path, edited);
        assert_eq!(edits[1].before, open[&edited]);
        assert_eq!(edits[1].after, "🦀42=foo\n");
        let details: Vec<_> = edits.iter().flat_map(|edit| &edit.changes).collect();
        assert_eq!(details.len(), hits.len());
        for (detail, hit) in details.iter().zip(&hits) {
            assert_eq!((detail.line, detail.column), (hit.line, hit.column));
            assert_eq!(detail.preview, hit.preview);
        }
        assert_eq!(details[2].before, 4..10);
        assert_eq!(details[2].after, 4..10);
        assert_eq!(
            edits[0].render(&HashSet::from([1])).unwrap(),
            "7=Foo\nfoo:12\nend"
        );
        assert_eq!(fs::read_to_string(disk).unwrap(), raw);
        assert_eq!(fs::read_to_string(edited).unwrap(), "no matches on disk");
        assert!(
            preview_scoped(root, q, opts, "$0", &scope, &open)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn literal_replacement_normalizes_newlines_and_rejects_invalid_input() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("file.txt"), "a\r\nb").unwrap();
        let open = HashMap::new();
        let opts = Options::default();
        let change = |repl: &str| preview_scoped(root, "a\nb", opts, repl, &scope("", ""), &open);
        let edits = change("$1\r\n$\r0").unwrap();
        assert_eq!(edits[0].after, "$1\n$\n0");
        assert_eq!(change("").unwrap()[0].after, "");
        assert!(change("\0").is_err());
        for invalid in [scope("[", ""), scope("", "{broken"), scope("../other", "")] {
            assert!(search_scoped(root, "a", opts, 10, &invalid, &open).is_err());
            assert!(preview_scoped(root, "a", opts, "", &invalid, &open).is_err());
        }
    }

    #[test]
    fn preview_does_not_inherit_the_hit_limit_or_truncate_changed_files() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let scope = scope("*.txt", "");
        let open = HashMap::new();
        let opts = Options::default();
        let change = || preview_scoped(root, "a", opts, "b", &scope, &open);
        for i in 0..MAX_FILES {
            fs::write(root.join(format!("{i}.txt")), "aa").unwrap();
        }
        assert_eq!(
            search_scoped(root, "a", opts, 1, &scope, &open)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(change().unwrap().len(), MAX_FILES);
        fs::write(root.join("extra.txt"), "a").unwrap();
        assert!(change().unwrap_err().contains("100 files"));
        assert_eq!(fs::read_to_string(root.join("0.txt")).unwrap(), "aa");
    }

    #[test]
    fn partial_approval_uses_original_captures_and_positions_for_every_subset() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("demo.rs");
        let raw = "\u{feff}🦀a1 a2 xa3 a4猫\r\na5";
        fs::write(&path, raw).unwrap();
        let options = Options {
            word: true,
            regex: true,
            case: true,
        };
        let edits = preview_scoped(
            dir.path(),
            r"a(\d)",
            options,
            r"界$1\n",
            &ScopeFilter::default(),
            &HashMap::new(),
        )
        .unwrap();
        let file = &edits[0];
        let changes = &file.changes;
        assert_eq!(changes.len(), 3);
        assert_eq!(
            changes
                .iter()
                .map(|c| (c.line, c.column))
                .collect::<Vec<_>>(),
            [(1, 3), (1, 6), (2, 1)]
        );
        for (change, digit) in changes.iter().zip(["1", "2", "5"]) {
            assert_eq!(&file.before[change.before.clone()], format!("a{digit}"));
            assert_eq!(&file.after[change.after.clone()], format!("界{digit}\n"));
        }
        for mask in 0..8 {
            let excluded: HashSet<usize> = (0..3).filter(|&i| mask & (1 << i) != 0).collect();
            let a = if excluded.contains(&0) {
                "a1"
            } else {
                "界1\n"
            };
            let b = if excluded.contains(&1) {
                "a2"
            } else {
                "界2\n"
            };
            let c = if excluded.contains(&2) {
                "a5"
            } else {
                "界5\n"
            };
            assert_eq!(
                file.render(&excluded).unwrap(),
                format!("🦀{a} {b} xa3 a4猫\n{c}")
            );
        }
        assert_eq!(fs::read_to_string(path).unwrap(), raw);
    }

    #[test]
    fn zero_width_insertion_adjacent_deletion_and_multiline_matches_keep_indices() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("demo.txt");
        let change = |text: &str, query: &str, replacement: &str| {
            fs::write(&path, text).unwrap();
            preview_scoped(
                dir.path(),
                query,
                Options {
                    regex: true,
                    ..Options::default()
                },
                replacement,
                &ScopeFilter::default(),
                &HashMap::new(),
            )
            .unwrap()
            .remove(0)
        };
        let insert = change("猫🦀", "(?:)", "+");
        assert_eq!(insert.render(&HashSet::from([1])).unwrap(), "+猫🦀+");
        assert_eq!(insert.changes[2].column, 4);
        assert_eq!(insert.changes[2].before, 7..7);
        assert_eq!(insert.changes[2].after, 9..10);
        let delete = change("猫🦀猫", ".", "");
        assert!(delete.changes.iter().all(|c| c.after == (0..0)));
        assert_eq!(delete.render(&HashSet::from([1])).unwrap(), "🦀");
        let multi = change("🦀a\r\nb a\nb\n", r"a\nb|^$", "_");
        assert_eq!(multi.changes[0].preview, "🦀a");
        assert_eq!((multi.changes[1].line, multi.changes[1].column), (2, 3));
        assert_eq!((multi.changes[2].line, multi.changes[2].column), (4, 1));
        assert_eq!(multi.render(&HashSet::from([0, 2])).unwrap(), "🦀a\nb _\n");
        let mixed = change("aaAA", "a", "a");
        assert_eq!(mixed.count, 4);
        assert_eq!(mixed.render(&HashSet::from([2, 3])).unwrap(), mixed.before);
    }

    #[test]
    fn stale_indices_or_malformed_snapshot_ranges_cannot_silently_apply() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("data"), "🐈a a").unwrap();
        let file = preview_scoped(
            dir.path(),
            "a",
            Options::default(),
            "猫",
            &ScopeFilter::default(),
            &HashMap::new(),
        )
        .unwrap()
        .remove(0);
        assert!(file.render(&HashSet::from([2])).is_err());
        let empty = HashSet::new();
        let mut broken = file.clone();
        broken.changes[0].before.start = 2;
        assert!(broken.render(&empty).is_err());
        let mut broken = file.clone();
        broken.changes.swap(0, 1);
        assert!(broken.render(&empty).is_err());
        let mut broken = file.clone();
        broken.after.push('!');
        assert!(broken.render(&empty).is_err());
        let mut broken = file;
        broken.changes[1].after.end = usize::MAX;
        assert!(broken.render(&empty).is_err());
    }

    #[test]
    fn budgets_include_hit_metadata_and_partial_results_that_outgrow_both_snapshots() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("data");
        let preview = |query, replacement| {
            preview_scoped(
                dir.path(),
                query,
                Options {
                    regex: true,
                    ..Options::default()
                },
                replacement,
                &ScopeFilter::default(),
                &HashMap::new(),
            )
        };
        fs::write(&path, format!("a{}", "b".repeat(MAX_BYTES as usize - 1))).unwrap();
        let file = preview("(a)|b+", "$1$1").unwrap().remove(0);
        assert_eq!(file.after, "aa");
        assert_eq!(file.render(&HashSet::from([0])).unwrap(), "a");
        assert!(
            file.render(&HashSet::from([1]))
                .unwrap_err()
                .contains("2097152")
        );
        let count = MAX_PREVIEW / size_of::<ReplacementMatch>() + 1;
        fs::write(&path, "a".repeat(count)).unwrap();
        assert!(preview("a", "b").unwrap_err().contains("16 MiB"));
        assert!(preview("a", "$0").unwrap().is_empty());
        // Even when the bare ranges fit, a separate snippet for every hit
        // on a long line must count against the workspace preview limit.
        fs::write(path, "a".repeat(100_000)).unwrap();
        assert!(preview("a", "b").unwrap_err().contains("16 MiB"));
    }

    #[test]
    fn preview_checks_combined_snapshot_bytes_and_single_file_growth() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let scope = scope("*.txt", "");
        let open = HashMap::new();
        let opts = Options::default();
        let text = format!("a{}", "b".repeat(MAX_BYTES as usize - 1));
        for i in 0..5 {
            fs::write(root.join(format!("{i}.txt")), &text).unwrap();
        }
        let change = |repl: &str| preview_scoped(root, "a", opts, repl, &scope, &open);
        assert!(change("z").unwrap_err().contains("16 MiB"));
        assert!(change("zz").unwrap_err().contains("2097152"));
        assert_eq!(fs::read_to_string(root.join("0.txt")).unwrap(), text);
    }

    #[test]
    fn virtual_posix_source_skips_excluded_reads_stops_early_and_preserves_case_globs() {
        use std::cell::RefCell;

        struct RemotePosixSource {
            entries: Vec<(&'static str, SourceText)>,
            reads: RefCell<Vec<String>>,
        }

        impl DocumentSource for RemotePosixSource {
            fn case_insensitive(&self) -> bool {
                false
            }

            fn visit_candidates(
                &self,
                visit: &mut dyn FnMut(&Path, &Path) -> ControlFlow<()>,
            ) -> Result<(), String> {
                for (rel, _) in &self.entries {
                    let full = PathBuf::from(format!("/srv/project/{rel}"));
                    if visit(&full, Path::new(rel)).is_break() {
                        break;
                    }
                }
                Ok(())
            }

            fn read_text(&self, _path: &Path, relative: &Path) -> Option<SourceText> {
                let key = relative.to_string_lossy().into_owned();
                self.reads.borrow_mut().push(key);
                self.entries
                    .iter()
                    .find(|(rel, _)| Path::new(rel) == relative)
                    .map(|(_, text)| text.clone())
            }
        }

        let remote = RemotePosixSource {
            entries: vec![
                ("../escape.rs", SourceText::Stored("port=80".into())),
                ("saved.code-search", SourceText::Stored("port=80".into())),
                ("src/App.rs", SourceText::Stored("port=8080".into())),
                (
                    "src/app.rs",
                    SourceText::Stored("\u{feff}port=80\r\nport=443".into()),
                ),
                ("src/draft.rs", SourceText::Buffer("port=9000".into())),
                ("src/binary.rs", SourceText::Stored("port=1\0bad".into())),
                ("src/ignored.rs", SourceText::Stored("port=70".into())),
                ("src/later.rs", SourceText::Stored("port=99".into())),
            ],
            reads: RefCell::new(Vec::new()),
        };

        // Case-sensitive POSIX globs distinguish `app.rs` from `App.rs` even on a Windows client,
        // never call `read_text` on out-of-scope or traversal entries, and break at `limit`.
        let filter = scope("src/{app,draft,binary,later}.rs", "ignored.rs");
        let hits = search_scoped_in(&remote, "port=", Options::default(), 2, &filter).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].path, Path::new("/srv/project/src/app.rs"));
        assert_eq!((hits[0].line, hits[0].column), (1, 1));
        assert_eq!(*remote.reads.borrow(), ["src/app.rs"]);

        remote.reads.borrow_mut().clear();
        let edits = preview_scoped_in(
            &remote,
            r"port=(\d+)",
            Options {
                regex: true,
                ..Options::default()
            },
            "listen=$1",
            &filter,
        )
        .unwrap();
        assert_eq!(
            *remote.reads.borrow(),
            [
                "src/app.rs",
                "src/draft.rs",
                "src/binary.rs",
                "src/later.rs"
            ]
        );
        assert_eq!(edits.len(), 3);
        assert_eq!(
            edits[0].render(&HashSet::from([0])).unwrap(),
            "port=80\nlisten=443"
        );
    }
}
