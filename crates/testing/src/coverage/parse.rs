use super::{Count, File, Function, Line, Report, Stats};
use crate::decorations::{fingerprint, normalized};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::{self, Write},
    path::{Component, Path, PathBuf},
};

const LIMIT: &str = "Coverage report is too large. Select fewer tests or targets.";
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_RECORDS: usize = 32_768;
const MAX_FILES: usize = 8192;
const MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;
const MAX_POINTS: usize = 1_000_000;
const MAX_FUNCTIONS: usize = 100_000;
const MAX_LABEL_BYTES: usize = 16 * 1024 * 1024;
const MAX_PATH: usize = 8192;
pub(super) const MAX_DEPTH: usize = 128;

// LLVM can also report dependencies, compiler sources and generated files
// outside the workspace. Ignore them without opening the reported paths.
struct Workspace {
    root: PathBuf,
    original: PathBuf,
    cwd: PathBuf,
}

fn relative<'a>(base: &Path, path: &'a Path) -> Option<&'a Path> {
    if let Ok(suffix) = path.strip_prefix(base) {
        return Some(suffix);
    }
    #[cfg(windows)]
    {
        let mut rest = path.components();
        for expected in base.components() {
            if !rest
                .next()?
                .as_os_str()
                .eq_ignore_ascii_case(expected.as_os_str())
            {
                return None;
            }
        }
        return Some(rest.as_path());
    }
    #[cfg(not(windows))]
    None
}

impl Workspace {
    fn new(root: &Path, cwd: &Path) -> Result<Self, String> {
        let original = std::path::absolute(root).map_err(|e| e.to_string())?;
        let root = dunce::canonicalize(&original).map_err(|e| e.to_string())?;
        let cwd = dunce::canonicalize(cwd).map_err(|e| e.to_string())?;
        if !cwd.starts_with(&root) || !cwd.is_dir() || !root.is_dir() {
            return Err("Coverage working directory must be inside the workspace".into());
        }
        Ok(Self {
            root,
            original,
            cwd,
        })
    }

    fn resolve(&self, name: &str) -> Option<PathBuf> {
        if name.is_empty() || name.len() > MAX_PATH || name.chars().any(char::is_control) {
            return None;
        }
        let path = dunce::simplified(Path::new(name));
        let (mut file, suffix) = if path.is_absolute() {
            let inside = relative(&self.root, path)
                .or_else(|| relative(dunce::simplified(&self.original), path))?;
            (self.root.clone(), inside)
        } else {
            (self.cwd.clone(), path)
        };
        for component in suffix.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir if file != self.root => {
                    file.pop();
                }
                Component::Normal(part) => {
                    #[cfg(windows)]
                    if part.as_encoded_bytes().contains(&b':')
                        || part
                            .as_encoded_bytes()
                            .last()
                            .is_some_and(|b| matches!(b, b' ' | b'.'))
                    {
                        return None;
                    }
                    file.push(part);
                }
                _ => return None,
            }
        }
        let mut checked = self.root.clone();
        for (depth, part) in file.strip_prefix(&self.root).ok()?.components().enumerate() {
            if depth >= MAX_DEPTH {
                return None;
            }
            checked.push(part);
            let meta = checked.symlink_metadata().ok()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return None;
                }
            }
            if meta.is_symlink() || (checked == file && !meta.is_file()) {
                return None;
            }
        }
        let canonical = dunce::canonicalize(file).ok()?;
        (canonical.starts_with(&self.root) && canonical != self.root).then_some(canonical)
    }
}

#[derive(Default)]
struct Budget {
    records: usize,
    source_bytes: usize,
    points: usize,
    functions: usize,
    labels: usize,
    paths: usize,
}

// Preserve raw linkage names until deduplication. Demangling can map several
// monomorphizations to the same display string.
struct Source<'a> {
    key: u64,
    last: usize,
    lines: BTreeMap<usize, Line>,
    branches: BTreeMap<(usize, u64, u64), u64>,
    functions: BTreeMap<(usize, &'a str), (Option<usize>, u64)>,
}

impl<'a> Source<'a> {
    fn read(path: &Path, budget: &mut Budget) -> Result<Option<Self>, String> {
        // Include failed UTF-8/binary reads in the budget. Generated files can
        // otherwise cause expensive repeated reads without producing any rows.
        let Ok(meta) = path.symlink_metadata() else {
            return Ok(None);
        };
        if !meta.is_file() || meta.len() > devet_files::MAX_BYTES {
            return Ok(None);
        }
        let expected = meta.len() as usize;
        budget.source_bytes += expected;
        if budget.source_bytes > MAX_INPUT_BYTES {
            return Err(LIMIT.into());
        }
        let Ok(text) = devet_files::read(path) else {
            return Ok(None);
        };
        budget.source_bytes += text.len().saturating_sub(expected);
        if budget.source_bytes > MAX_INPUT_BYTES {
            return Err(LIMIT.into());
        }
        let text = normalized(&text);
        Ok(Some(Self {
            key: fingerprint(&text),
            last: text.bytes().filter(|&b| b == b'\n').count() + 1,
            lines: BTreeMap::new(),
            branches: BTreeMap::new(),
            functions: BTreeMap::new(),
        }))
    }

    fn finish(mut self, budget: &mut Budget) -> Result<File, String> {
        // A branch without a DA is navigable, but must not add a statement
        // to the denominator. Derive its hit count only in that case.
        let mut stats = Stats::default();
        // LCOV can omit function ends. Do not guess extents in that case.
        // Otherwise prefix totals keep even overlapping ranges logarithmic.
        let ranges = self.functions.values().any(|(end, _)| end.is_some());
        let mut lines = Vec::new();
        let mut branches = Vec::new();
        for (&number, line) in &self.lines {
            stats.lines.event(line.hits > 0);
            if ranges {
                lines.push((number, stats.lines));
            }
        }
        let mut branch_only = None;
        for ((line, _, _), hits) in self.branches {
            let point = self.lines.entry(line).or_insert_with(|| {
                branch_only = Some(line);
                Line::default()
            });
            if branch_only == Some(line) {
                point.hits = point.hits.saturating_add(hits);
            }
            point.branches.event(hits > 0);
            stats.branches.event(hits > 0);
            if ranges {
                branches.push((line, stats.branches));
            }
        }
        let mut functions = Vec::with_capacity(self.functions.len());
        for ((line, name), (end, hits)) in self.functions {
            let label = display_name(name);
            budget.labels += label.len();
            if budget.labels > MAX_LABEL_BYTES {
                return Err(LIMIT.into());
            }
            let mut detail = Stats::default();
            detail.functions.event(hits > 0);
            if let Some(last) = end {
                detail.lines = in_range(&lines, line, last);
                detail.branches = in_range(&branches, line, last);
            }
            stats.functions += detail.functions;
            functions.push(Function {
                label,
                line,
                end,
                hits,
                stats: detail,
            });
        }
        Ok(File {
            source_key: self.key,
            stats,
            lines: self.lines.into(),
            functions,
        })
    }
}

fn in_range(points: &[(usize, Count)], start: usize, end: usize) -> Count {
    let prefix = |line: usize| {
        let n = points.partition_point(|&(at, _)| at <= line);
        points[..n]
            .last()
            .map_or(Count::default(), |&(_, count)| count)
    };
    let before = prefix(start - 1);
    let through = prefix(end);
    Count {
        covered: through.covered - before.covered,
        total: through.total - before.total,
    }
}

// Bound output while formatting as well as afterwards: a small encoded Rust
// symbol may contain backreferences that expand to a very long string.
struct Label(String);

impl Write for Label {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let remaining = 1024 - self.0.len();
        if text.len() > remaining {
            self.0
                .push_str(&text[..text.floor_char_boundary(remaining)]);
            return Err(fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}

fn display_name(name: &str) -> String {
    let mut out = Label(String::new());
    // LLVM sometimes prefixes local linkage names with a filename.
    let symbol = rustc_demangle::try_demangle(name).ok().or_else(|| {
        let (_, suffix) = name.rsplit_once(':')?;
        rustc_demangle::try_demangle(suffix).ok()
    });
    let result = match symbol {
        Some(symbol) => write!(out, "{symbol:#}"),
        None => out.write_str(name),
    };
    if result.is_err() {
        out.0.push('…');
    }
    out.0.retain(|c| {
        !c.is_control() && !matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    });
    out.0
}

type Parsed<T> = Result<T, &'static str>;

fn number(value: &str) -> Parsed<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err("expected an unsigned count");
    }
    value.parse().map_err(|_| "count overflow")
}

fn position(value: &str) -> Parsed<usize> {
    let line = usize::try_from(number(value)?).map_err(|_| "invalid line")?;
    if line == 0 {
        return Err("line numbers start at 1");
    }
    Ok(line)
}

fn pair(text: &str) -> Parsed<(&str, &str)> {
    text.split_once(',').ok_or("missing field")
}

#[derive(Default)]
struct Names {
    declarations: Vec<(usize, Option<usize>)>,
    hits: Vec<u64>,
}

#[derive(Default)]
struct Record<'a> {
    names: HashMap<&'a str, Names>,
}

impl<'a> Record<'a> {
    fn line(&mut self, source: &mut Source<'a>, text: &'a str, budget: &mut Budget) -> Parsed<()> {
        let (tag, data) = text.split_once(':').ok_or("expected a record field")?;
        if matches!(tag, "DA" | "BRDA" | "FN" | "FNDA") {
            budget.points += 1;
            if budget.points > MAX_POINTS {
                return Err(LIMIT);
            }
        }
        match tag {
            "DA" => {
                let (line, hits) = pair(data)?;
                let line = position(line)?;
                let hits = number(hits.split(',').next().unwrap_or_default())?;
                if line <= source.last {
                    let point = source.lines.entry(line).or_default();
                    point.hits = point.hits.saturating_add(hits);
                }
            }
            "BRDA" => {
                let (line, data) = pair(data)?;
                let (block, data) = pair(data)?;
                let (branch, taken) = pair(data)?;
                let key = (position(line)?, number(block)?, number(branch)?);
                let taken = if taken == "-" { 0 } else { number(taken)? };
                if key.0 <= source.last {
                    let hits = source.branches.entry(key).or_default();
                    *hits = hits.saturating_add(taken);
                }
            }
            "FN" => {
                budget.functions += 1;
                if budget.functions > MAX_FUNCTIONS {
                    return Err(LIMIT);
                }
                let (line, value) = pair(data)?;
                let start = position(line)?;
                // Legacy LLVM emits start,name. LCOV 2.x can include an end
                // line between them. Names themselves may contain commas.
                let (end, name) = match value.split_once(',') {
                    Some((last, name))
                        if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) =>
                    {
                        let last = position(last)?;
                        if last < start {
                            return Err("function ends before its start");
                        }
                        (Some(last), name)
                    }
                    _ => (None, value),
                };
                if name.trim().is_empty() {
                    return Err("empty function name");
                }
                self.names
                    .entry(name)
                    .or_default()
                    .declarations
                    .push((start, end));
            }
            "FNDA" => {
                let (hits, name) = pair(data)?;
                if self.names.len() >= MAX_FUNCTIONS && !self.names.contains_key(name) {
                    return Err(LIMIT);
                }
                self.names.entry(name).or_default().hits.push(number(hits)?);
            }
            // Recompute totals from unique details after merging records.
            "LF" | "LH" | "FNF" | "FNH" | "BRF" | "BRH" => {
                number(data)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn merge(self, source: &mut Source<'a>) -> Parsed<()> {
        for (name, counts) in self.names {
            if counts.declarations.is_empty() {
                return Err("missing function declaration");
            }
            for (i, &(line, end)) in counts.declarations.iter().enumerate() {
                if line > source.last {
                    continue;
                }
                let entry = source.functions.entry((line, name)).or_default();
                entry.0 = entry.0.max(end.filter(|last| *last <= source.last));
                let hits = if i + 1 == counts.declarations.len() {
                    counts
                        .hits
                        .get(i..)
                        .unwrap_or_default()
                        .iter()
                        .copied()
                        .fold(0, u64::saturating_add)
                } else {
                    counts.hits.get(i).copied().unwrap_or(0)
                };
                entry.1 = entry.1.saturating_add(hits);
            }
        }
        Ok(())
    }
}

impl Report {
    pub fn parse(root: &Path, cwd: &Path, lcov: &str) -> Result<Self, String> {
        if lcov.len() > MAX_BYTES {
            return Err(LIMIT.into());
        }
        let workspace = Workspace::new(root, cwd)?;
        let mut budget = Budget::default();
        let mut sources = BTreeMap::<PathBuf, Source<'_>>::new();
        let mut skipped = HashSet::new();
        let mut lines = lcov
            .strip_prefix('\u{feff}')
            .unwrap_or(lcov)
            .lines()
            .enumerate();
        while let Some((i, text)) = lines.next() {
            if text.trim().is_empty() || text.starts_with("TN:") || text.starts_with('#') {
                continue;
            }
            let name = text
                .strip_prefix("SF:")
                .ok_or_else(|| format!("Expected LCOV source at line {}", i + 1))?;
            budget.records += 1;
            if budget.records > MAX_RECORDS {
                return Err(LIMIT.into());
            }
            let mut source = None;
            if let Some(path) = workspace.resolve(name)
                && !skipped.contains(&path)
            {
                if !sources.contains_key(&path) {
                    if sources.len() >= MAX_FILES {
                        return Err(LIMIT.into());
                    }
                    if let Some(file) = Source::read(&path, &mut budget)? {
                        sources.insert(path.clone(), file);
                    } else {
                        skipped.insert(path.clone());
                    }
                }
                source = sources.get_mut(&path);
            }
            let mut record = Record::default();
            let mut complete = false;
            for (n, field) in lines.by_ref() {
                if field == "end_of_record" {
                    complete = true;
                    break;
                }
                if field.starts_with("SF:") {
                    break;
                }
                if let Some(file) = source.as_deref_mut()
                    && !field.trim().is_empty()
                    && !field.starts_with('#')
                {
                    record
                        .line(file, field, &mut budget)
                        .map_err(|e| format!("Invalid LCOV at line {}: {e}", n + 1))?;
                }
            }
            if !complete {
                return Err(format!("Incomplete LCOV record starting at line {}", i + 1));
            }
            if let Some(file) = source {
                record
                    .merge(file)
                    .map_err(|e| format!("Invalid LCOV at line {}: {e}", i + 1))?;
            }
        }
        let mut report = Report::default();
        for (path, source) in sources {
            // Bound allocation even if every directory and declaration is
            // expanded. Each visible row owns a copy of its absolute path.
            let depth = path
                .strip_prefix(&workspace.root)
                .map_or(0, |rel| rel.components().count());
            budget.paths = budget.paths.saturating_add(
                path.as_os_str()
                    .len()
                    .saturating_mul(depth + source.functions.len()),
            );
            if budget.paths > 64 * 1024 * 1024 {
                return Err(LIMIT.into());
            }
            let file = source.finish(&mut budget)?;
            if file.stats.total().total != 0 {
                report.stats += file.stats;
                report.files.insert(path, file);
            }
        }
        if report.files.is_empty() {
            return Err("No coverage details for readable workspace files".into());
        }
        Ok(report)
    }
}
