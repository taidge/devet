//! Search editor result bodies. Both fresh and reopened results use UTF-8
//! offsets in the body only. The configuration header is stored separately.
use super::{
    MAX_BYTES, Options, Pattern, excluded, read,
    scoped::{globs, normalize},
    source_walker,
};
use devet_search_document::{Config, is_search};
use ignore::gitignore::Gitignore;
use std::{
    collections::HashMap,
    fmt::Write,
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_HITS: usize = 10_000;
const MAX_PIECES: usize = 30_000;
const MAX_CONTEXT: usize = 1000;
const WARNING: &str = "The result set only contains a subset of all matches. Be more specific in your search to narrow down the results.";
const INVALID: &str = "Select a search result in the current workspace";

#[derive(Debug)]
pub struct Results {
    pub text: String,
    pub matches: Vec<Range<usize>>,
    pub limited: bool,
}
#[derive(Debug)]
pub struct Location {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
    pub expected: Option<String>,
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Search cancelled".into());
    }
    Ok(())
}

fn compile(config: &Config) -> Result<Pattern, String> {
    Pattern::new(
        &normalize(config.query.clone()),
        Options {
            case: config.case_sensitive,
            word: config.whole_word,
            regex: config.regex,
        },
    )
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn workspace(root: &Path) -> Result<PathBuf, String> {
    let meta = fs::symlink_metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
    if !meta.is_dir() || linked(&meta) {
        return Err("Select a regular workspace directory".into());
    }
    dunce::canonicalize(root).map_err(|e| e.to_string())
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 32 * 1024
        && !label.starts_with(char::is_whitespace)
        && !label.chars().any(|c| {
            c.is_control()
                || matches!(c, ':' | '\\' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && !is_search(Path::new(label))
        && label.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && !excluded(part.as_ref())
                && (!cfg!(windows) || !part.ends_with(['.', ' ']))
        })
}

/// File labels are portable, relative paths, even for a Windows workspace.
/// Refuse an alias that would acquire a different meaning on reopen.
fn file_label(path: &Path) -> Option<String> {
    let name = path.to_str()?.to_owned();
    #[cfg(windows)]
    let name = name.replace('\\', "/");
    valid_label(&name).then_some(name)
}

// Missing files can still have an open editor. Check every existing
// component, including a dangling symlink or a Windows directory junction.
fn resolve(root: &Path, label: &str) -> Option<PathBuf> {
    if !valid_label(label) {
        return None;
    }
    let mut path = root.to_owned();
    let mut parts = label.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta)
                if !linked(&meta)
                    && (meta.is_dir() && parts.peek().is_some()
                        || meta.is_file() && parts.peek().is_none()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
    }
    Some(path)
}

/// In-memory-only files have no directory entry to visit with WalkBuilder.
/// Consult the same workspace ignore files without walking unrelated folders.
fn ignored(root: &Path, path: &Path, cache: &mut HashMap<PathBuf, Gitignore>) -> bool {
    for name in [".ignore", ".gitignore"] {
        for folder in path.ancestors().skip(1).take_while(|p| p.starts_with(root)) {
            let rules = cache.entry(folder.join(name)).or_insert_with_key(|file| {
                if fs::symlink_metadata(file)
                    .is_ok_and(|m| m.is_file() && !linked(&m) && m.len() <= MAX_BYTES)
                {
                    Gitignore::new(file).0
                } else {
                    Gitignore::empty()
                }
            });
            let Ok(relative) = path.strip_prefix(folder) else {
                continue;
            };
            let decision = rules.matched_path_or_any_parents(relative, false);
            if !decision.is_none() {
                return decision.is_ignore();
            }
        }
    }
    false
}

/// Index offsets once per file that actually matched. A two-MiB document
/// with many empty lines needs four bytes per source line.
struct Lines<'a> {
    text: &'a str,
    starts: Vec<u32>,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| (i + 1) as u32));
        Self { text, starts }
    }
    fn row(&self, byte: usize) -> usize {
        self.starts
            .partition_point(|&offset| offset as usize <= byte)
            - 1
    }
    fn start(&self, row: usize) -> usize {
        self.starts
            .get(row)
            .map_or(self.text.len(), |&i| i as usize)
    }
    fn line(&self, row: usize) -> &'a str {
        let full = &self.text[self.start(row)..self.start(row + 1)];
        full.strip_suffix('\n').unwrap_or(full)
    }
    // Include the physical LF in a multiline match but never the next
    // line's prefix. An end at column one contributes a zero-width piece.
    fn pieces(&self, hit: Range<usize>, rows: Range<usize>) -> impl Iterator<Item = Piece> + '_ {
        rows.map(move |row| {
            let start = self.start(row);
            Piece {
                row,
                bytes: hit.start.saturating_sub(start)..hit.end.min(self.start(row + 1)) - start,
            }
        })
    }
}

struct Piece {
    row: usize,
    bytes: Range<usize>,
}

#[derive(Default)]
struct Output {
    body: String,
    matches: Vec<Range<usize>>,
    count: usize,
    files: usize,
    limit: usize,
    limited: bool,
}

impl Output {
    fn add_file(
        &mut self,
        label: &str,
        text: &str,
        pattern: &Pattern,
        context: usize,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let mut hits = pattern.matches(text).peekable();
        if hits.peek().is_none() {
            return Ok(());
        }
        let lines = Lines::new(text);
        let mut windows = Vec::<Range<usize>>::new();
        let mut pieces = Vec::new();
        let mut cost = self.body.len() + label.len() + 3;
        for hit in hits {
            check(cancel)?;
            let first = lines.row(hit.start);
            let end = lines.row(hit.end) + 1;
            let window = first.saturating_sub(context)..(end + context).min(lines.starts.len());
            let new = window.start.max(windows.last().map_or(0, |r| r.end));
            // Reserve a prefix of two spaces, up to seven digits and the
            // two-character separator, plus an LF and a possible gap.
            cost += lines.start(window.end) - lines.start(new) + 13 * (window.end - new);
            if self.count == MAX_HITS
                || cost > self.limit
                || self.matches.len() + pieces.len() + (end - first) > MAX_PIECES
            {
                self.limited = true;
                break;
            }
            if let Some(last) = windows.last_mut()
                && last.end >= window.start
            {
                last.end = window.end;
            } else {
                windows.push(window);
            }
            pieces.extend(lines.pieces(hit, first..end));
            self.count += 1;
        }
        let Some(last) = pieces.last() else {
            return Ok(());
        };
        let last_hit = last.row;
        let width = (last_hit + 1).to_string().len();
        if self.files != 0 {
            self.body.push('\n');
        }
        self.files += 1;
        writeln!(self.body, "{label}:").unwrap();
        let mut pieces = pieces.into_iter().peekable();
        for (i, window) in windows.into_iter().enumerate() {
            if i != 0 && context != 0 {
                self.body.push('\n');
            }
            for row in window {
                if row % 256 == 0 {
                    check(cancel)?;
                }
                let matched = pieces.peek().is_some_and(|p| p.row == row);
                let sep = if matched { ':' } else { ' ' };
                let pad = if row <= last_hit { width } else { 0 };
                write!(self.body, "  {:>pad$}{sep} ", row + 1).unwrap();
                let offset = self.body.len();
                self.body.push_str(lines.line(row));
                self.body.push('\n');
                while let Some(piece) = pieces.next_if(|p| p.row == row) {
                    self.matches
                        .push(offset + piece.bytes.start..offset + piece.bytes.end);
                }
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Results {
        let mut info = if self.count == 0 {
            String::from("No Results\n")
        } else {
            let result = if self.count == 1 { "result" } else { "results" };
            let file = if self.files == 1 { "file" } else { "files" };
            format!("{} {result} - {} {file}\n", self.count, self.files)
        };
        if self.limited {
            writeln!(info, "{WARNING}").unwrap();
        }
        if self.files > 0 {
            info.push('\n');
        }
        for hit in &mut self.matches {
            hit.start += info.len();
            hit.end += info.len();
        }
        self.body.insert_str(0, &info);
        Results {
            text: self.body,
            matches: self.matches,
            limited: self.limited,
        }
    }
}

/// Search ordinary workspace files and replace their on-disk text with the
/// caller's current editor buffers. Never search serialized search documents.
pub fn search(
    root: &Path,
    config: &Config,
    open: &HashMap<PathBuf, String>,
    cancel: &AtomicBool,
) -> Result<Results, String> {
    search_with_excludes(root, config, open, cancel, &[])
}

/// Evaluate workspace excludes separately so saving the document never
/// serializes settings specific to the machine where the query was run.
pub fn search_with_excludes(
    root: &Path,
    config: &Config,
    open: &HashMap<PathBuf, String>,
    cancel: &AtomicBool,
    settings: &[String],
) -> Result<Results, String> {
    check(cancel)?;
    if config.context > MAX_CONTEXT {
        return Err("Search context cannot exceed 1000 lines".into());
    }
    if config.query.len() > MAX_BYTES as usize
        || config.include.len() > 64 * 1024
        || config.exclude.len() > 64 * 1024
        || config.query.contains('\0')
        || config.include.contains(['\0', '\r', '\n'])
        || config.exclude.contains(['\0', '\r', '\n'])
    {
        return Err("Invalid or oversized search configuration".into());
    }
    // Reserve space for the summary, a possible warning and the UTF-8 BOM.
    let limit = (MAX_BYTES as usize)
        .checked_sub(config.header().len() + WARNING.len() + 64)
        .ok_or("Search configuration exceeds the editor limit")?;
    let mut result = Output {
        limit,
        ..Output::default()
    };
    if config.query.is_empty() {
        return Ok(result.finish());
    }
    let pattern = compile(config)?;
    let include = globs(&config.include, "include")?;
    let exclude = globs(&config.exclude, "exclude")?;
    let extra = if config.use_ignores && !settings.is_empty() {
        Some(globs(&settings.join(","), "search.exclude")?)
    } else {
        None
    };
    let eligible = |relative: &Path| {
        (include.is_empty() || include.is_match(relative))
            && !exclude.is_match(relative)
            && !extra.as_ref().is_some_and(|set| {
                relative
                    .ancestors()
                    .any(|p| !p.as_os_str().is_empty() && set.is_match(p))
            })
    };
    let root = workspace(root)?;
    let walk = !config.only_open || (config.use_ignores && !open.is_empty());
    if walk {
        // Reuse ripgrep's full ignore precedence for existing buffers. Only
        // descend through their ancestors when searching open editors.
        let allowed = config.only_open.then(|| {
            open.keys()
                .filter(|p| p.starts_with(&root))
                .flat_map(|path| path.ancestors().take_while(|p| p.starts_with(&root)))
                .map(Path::to_owned)
                .collect()
        });
        for entry in source_walker(&root, config.use_ignores, allowed) {
            check(cancel)?;
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let path = entry.path();
            if config.only_open && !open.contains_key(path) {
                continue;
            }
            let Ok(relative) = path.strip_prefix(&root) else {
                continue;
            };
            if !eligible(relative) {
                continue;
            }
            let Some(label) = file_label(relative) else {
                continue;
            };
            #[cfg(windows)]
            if resolve(&root, &label).is_none() {
                continue;
            }
            let text = if let Some(value) = open.get(path) {
                if value.contains('\0') || value.len() > MAX_BYTES as usize {
                    continue;
                }
                value.clone()
            } else {
                let Ok(mut raw) = read(path) else { continue };
                if raw.starts_with('\u{feff}') {
                    raw.remove(0);
                }
                raw
            };
            result.add_file(&label, &normalize(text), &pattern, config.context, cancel)?;
            if result.limited {
                break;
            }
        }
    }
    // Missing-on-disk buffers cannot appear in the walker. Open-only search
    // never reads other documents, even if the workspace is very large.
    if !result.limited && !open.is_empty() {
        let mut buffers: Vec<_> = open.iter().collect();
        buffers.sort_unstable_by_key(|(path, _)| *path);
        let mut cache = HashMap::new();
        for (path, text) in buffers {
            check(cancel)?;
            let Ok(relative) = path.strip_prefix(&root) else {
                continue;
            };
            if !eligible(relative) || text.len() > MAX_BYTES as usize || text.contains('\0') {
                continue;
            }
            let Some(label) = file_label(relative) else {
                continue;
            };
            if resolve(&root, &label).as_deref() != Some(path.as_path())
                || (walk
                    && !fs::symlink_metadata(path)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound))
                || (config.use_ignores && ignored(&root, path, &mut cache))
            {
                continue;
            }
            result.add_file(
                &label,
                &normalize(text.clone()),
                &pattern,
                config.context,
                cancel,
            )?;
            if result.limited {
                break;
            }
        }
    }
    check(cancel)?;
    Ok(result.finish())
}

struct Row<'a> {
    number: usize,
    matched: bool,
    content: &'a str,
}

fn numbered(line: &str) -> Option<Row<'_>> {
    let rest = line.trim_start_matches([' ', '\t']);
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if line.len() == rest.len() || digits == 0 {
        return None;
    }
    let number = rest[..digits].parse().ok()?;
    if number == 0 || number > MAX_BYTES as usize + 1 {
        return None;
    }
    let tail = &rest[digits..];
    let (matched, content) = if let Some(content) = tail.strip_prefix(": ") {
        (true, content)
    } else {
        (false, tail.strip_prefix("  ")?)
    };
    Some(Row {
        number,
        matched,
        content,
    })
}

fn header(line: &str) -> Option<String> {
    let label = line.strip_suffix(':')?.replace('\\', "/");
    valid_label(&label).then_some(label)
}

/// A run of successive result lines, stripped of editor-only numbering.
/// A context line, missing number or block boundary ends the run, preventing
/// a regex from crossing a gap in the original file.
#[derive(Default)]
struct Run {
    source: String,
    offsets: Vec<(usize, usize)>,
    previous: usize,
}

impl Run {
    fn flush(
        &mut self,
        pattern: &Pattern,
        matches: &mut Vec<Range<usize>>,
        count: &mut usize,
    ) -> bool {
        if self.offsets.is_empty() {
            return true;
        }
        let lines = Lines::new(&self.source);
        for hit in pattern.matches(&self.source) {
            let first = lines.row(hit.start);
            let end = lines.row(hit.end) + 1;
            if *count == MAX_HITS || matches.len() + (end - first) > MAX_PIECES {
                return false;
            }
            for piece in lines.pieces(hit, first..end) {
                let (base, cr) = self.offsets[piece.row];
                let extra = if piece.row + 1 == end { 0 } else { cr };
                matches.push(base + piece.bytes.start..base + piece.bytes.end + extra);
            }
            *count += 1;
        }
        self.source.clear();
        self.offsets.clear();
        self.previous = 0;
        true
    }
}

pub fn highlights(config: &Config, text: &str) -> Result<Vec<Range<usize>>, String> {
    if text.len() > MAX_BYTES as usize || config.query.len() > MAX_BYTES as usize {
        return Err("Search document exceeds 2 MiB".into());
    }
    if config.query.is_empty() || text.is_empty() {
        return Ok(Vec::new());
    }
    let pattern = compile(config)?;
    let mut matches = Vec::new();
    let mut run = Run::default();
    let mut count = 0;
    let mut in_file = false;
    let mut offset = 0;
    for physical in text.split_inclusive('\n') {
        let raw = physical.strip_suffix('\n').unwrap_or(physical);
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let row = numbered(line);
        let matched = row.as_ref().filter(|r| in_file && r.matched);
        if matched.is_none_or(|r| r.number != run.previous + 1)
            && !run.flush(&pattern, &mut matches, &mut count)
        {
            return Ok(matches);
        }
        if let Some(row) = matched {
            if !run.offsets.is_empty() {
                run.source.push('\n');
            }
            run.source.push_str(row.content);
            run.offsets.push((
                offset + line.len() - row.content.len(),
                raw.len() - line.len(),
            ));
            run.previous = row.number;
        } else if row.is_none() && !line.is_empty() {
            in_file = header(line).is_some();
        }
        offset += physical.len();
    }
    run.flush(&pattern, &mut matches, &mut count);
    Ok(matches)
}

/// Return the source line verbatim so the workbench can check it against
/// the live document before positioning the caret. File labels jump to 1:1.
pub fn location(root: &Path, body: &str, at: usize) -> Result<Location, String> {
    if body.len() > MAX_BYTES as usize || !body.is_char_boundary(at) || body.contains('\0') {
        return Err(INVALID.into());
    }
    let start = body[..at].rfind('\n').map_or(0, |i| i + 1);
    let raw = body[start..].split('\n').next().unwrap();
    let line = raw.strip_suffix('\r').unwrap_or(raw);
    let (label, number, column, expected) = if let Some(label) = header(line) {
        (label, 1, 1, None)
    } else {
        let row = numbered(line).ok_or(INVALID)?;
        let parent = body[..start]
            .lines()
            .rev()
            .find(|s| !s.is_empty() && numbered(s).is_none())
            .ok_or(INVALID)?;
        let label = header(parent).ok_or(INVALID)?;
        let prefix = line.len() - row.content.len();
        let byte = (at - start).saturating_sub(prefix).min(row.content.len());
        (
            label,
            row.number,
            row.content[..byte].encode_utf16().count() + 1,
            Some(row.content.to_owned()),
        )
    };
    let root = workspace(root)?;
    let path = resolve(&root, &label).ok_or(INVALID)?;
    super::ops::check_resource(&root, &path)?;
    Ok(Location {
        path,
        line: number,
        column,
        expected,
    })
}

#[cfg(test)]
#[path = "search_editor_tests.rs"]
mod tests;
