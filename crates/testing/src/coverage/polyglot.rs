//! Multi-language coverage importers for Go (`go test -coverprofile`) and
//! Python (`coverage.py` JSON / `pytest --cov-report=json`).
//!
//! Enforces the same workspace containment, symlink/reparse-point rejection,
//! Windows colon/trailing-dot path checks, `source_key` fingerprinting, and
//! memory budgets as the LCOV importer in `parse.rs`.
use super::{Count, File, Function, Line, Report, Stats};
use crate::decorations::{fingerprint, normalized};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
};

const LIMIT: &str = "Coverage report is too large. Select fewer tests or targets.";
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 8192;
const MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;
const MAX_POINTS: usize = 1_000_000;
const MAX_FUNCTIONS: usize = 100_000;
const MAX_LABEL_BYTES: usize = 16 * 1024 * 1024;
const MAX_PATH: usize = 8192;
const MAX_BLOCK_SPAN_LINES: usize = 65_536;
const MAX_DEPTH: usize = 128;

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    "vendor",
    "dist",
    "build",
];

struct CheckedWorkspace {
    root: PathBuf,
    original: PathBuf,
    cwd: PathBuf,
}

fn relative_case_aware<'a>(base: &Path, path: &'a Path) -> Option<&'a Path> {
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

impl CheckedWorkspace {
    fn new(root: &Path, cwd: &Path) -> Result<Self, String> {
        let original = std::path::absolute(root).map_err(|e| e.to_string())?;
        let root_meta = fs::symlink_metadata(&original).map_err(|e| e.to_string())?;
        if root_meta.is_symlink() {
            return Err("Workspace root must not be a symbolic link".into());
        }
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

    fn verify_candidate(&self, candidate: PathBuf) -> Option<PathBuf> {
        let mut checked = self.root.clone();
        for (depth, part) in candidate
            .strip_prefix(&self.root)
            .ok()?
            .components()
            .enumerate()
        {
            if depth >= MAX_DEPTH {
                return None;
            }
            let Component::Normal(seg) = part else {
                return None;
            };
            #[cfg(windows)]
            if seg.as_encoded_bytes().contains(&b':')
                || seg
                    .as_encoded_bytes()
                    .last()
                    .is_some_and(|b| matches!(b, b' ' | b'.'))
            {
                return None;
            }
            #[cfg(not(windows))]
            let _ = seg;
            checked.push(part);
            let meta = checked.symlink_metadata().ok()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return None;
                }
            }
            if meta.is_symlink() || (checked == candidate && !meta.is_file()) {
                return None;
            }
        }
        let canonical = dunce::canonicalize(candidate).ok()?;
        (canonical.starts_with(&self.root) && canonical != self.root).then_some(canonical)
    }

    fn resolve_from_base(&self, base: &Path, raw: &str) -> Option<PathBuf> {
        if raw.is_empty() || raw.len() > MAX_PATH || raw.chars().any(char::is_control) {
            return None;
        }
        let path = dunce::simplified(Path::new(raw));
        let (mut file, suffix) = if path.is_absolute() {
            let inside = relative_case_aware(&self.root, path)
                .or_else(|| relative_case_aware(dunce::simplified(&self.original), path))?;
            (self.root.clone(), inside)
        } else {
            (base.to_path_buf(), path)
        };
        for component in suffix.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir if file != self.root => {
                    file.pop();
                }
                Component::Normal(part) => {
                    if part.to_str().is_some_and(|s| s.contains(':')) {
                        return None;
                    }
                    #[cfg(windows)]
                    if part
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
        self.verify_candidate(file)
    }

    fn resolve(&self, raw: &str) -> Option<PathBuf> {
        self.resolve_from_base(&self.cwd, raw)
            .or_else(|| self.resolve_from_base(&self.root, raw))
    }
}

#[derive(Default)]
struct PolyBudget {
    source_bytes: usize,
    points: usize,
    functions: usize,
    labels: usize,
    paths: usize,
}

struct LoadedSource {
    key: u64,
    last: usize,
}

impl LoadedSource {
    fn read(path: &Path, budget: &mut PolyBudget) -> Result<Option<Self>, String> {
        let Ok(meta) = path.symlink_metadata() else {
            return Ok(None);
        };
        if !meta.is_file() || meta.len() > devet_files::MAX_BYTES {
            return Ok(None);
        }
        let expected = meta.len() as usize;
        budget.source_bytes = budget.source_bytes.saturating_add(expected);
        if budget.source_bytes > MAX_INPUT_BYTES {
            return Err(LIMIT.into());
        }
        let Ok(text) = devet_files::read(path) else {
            return Ok(None);
        };
        budget.source_bytes = budget
            .source_bytes
            .saturating_add(text.len().saturating_sub(expected));
        if budget.source_bytes > MAX_INPUT_BYTES {
            return Err(LIMIT.into());
        }
        let norm = normalized(&text);
        Ok(Some(Self {
            key: fingerprint(&norm),
            last: norm.bytes().filter(|&b| b == b'\n').count() + 1,
        }))
    }
}

fn parse_go_module_path(go_mod_content: &str) -> Option<String> {
    for raw_line in go_mod_content.lines() {
        let without_comment = raw_line.split("//").next().unwrap_or_default().trim();
        let Some(rest) = without_comment.strip_prefix("module") else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let token = rest
            .trim()
            .trim_matches('"')
            .trim_matches('`')
            .trim_end_matches('/')
            .trim();
        if !token.is_empty() && !token.chars().any(char::is_control) {
            return Some(token.to_owned());
        }
    }
    None
}

fn discover_go_modules(canonical_root: &Path) -> Vec<(String, PathBuf)> {
    let mut modules = Vec::new();
    let mut stack = vec![canonical_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if modules.len() >= 256 {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    continue;
                }
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if meta.is_dir() {
                if !name.starts_with('.')
                    && !SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip))
                    && dunce::canonicalize(&path)
                        .ok()
                        .is_some_and(|c| c.starts_with(canonical_root))
                {
                    stack.push(path);
                }
            } else if meta.is_file()
                && name == "go.mod"
                && meta.len() <= 256 * 1024
                && let Ok(content) = fs::read_to_string(&path)
                && let Some(mod_path) = parse_go_module_path(&content)
                && let Ok(canon_dir) = dunce::canonicalize(&dir)
                && canon_dir.starts_with(canonical_root)
            {
                modules.push((mod_path, canon_dir));
            }
        }
    }
    // Longest module prefix wins in nested multi-module workspaces.
    modules.sort_by(|(a, _), (b, _)| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    modules
}

fn resolve_go_cover_path(
    ws: &CheckedWorkspace,
    modules: &[(String, PathBuf)],
    spec: &str,
) -> Option<PathBuf> {
    for (mod_path, mod_dir) in modules {
        if let Some(rel) = spec
            .strip_prefix(mod_path.as_str())
            .and_then(|r| r.strip_prefix('/'))
            && !rel.is_empty()
            && let Some(found) = ws.resolve_from_base(mod_dir, rel)
        {
            return Some(found);
        }
    }
    ws.resolve(spec)
}

fn parse_pos_u64(text: &str) -> Result<u64, &'static str> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err("expected unsigned integer");
    }
    text.parse::<u64>().map_err(|_| "integer overflow")
}

fn parse_line_col(text: &str) -> Result<(usize, usize), &'static str> {
    let (l, c) = text.split_once('.').ok_or("expected line.column")?;
    let line = usize::try_from(parse_pos_u64(l)?).map_err(|_| "invalid line")?;
    let col = usize::try_from(parse_pos_u64(c)?).map_err(|_| "invalid column")?;
    if line == 0 || col == 0 {
        return Err("Go coverprofile positions are 1-based");
    }
    Ok((line, col))
}

fn sanitize_label(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(1024)
        .collect();
    if raw.chars().count() > 1024 {
        s.push('…');
    }
    s
}

fn in_range(points: &[(usize, Count)], start: usize, end: usize) -> Count {
    let prefix = |line: usize| {
        let n = points.partition_point(|&(at, _)| at <= line);
        points[..n]
            .last()
            .map_or(Count::default(), |&(_, count)| count)
    };
    let before = prefix(start.saturating_sub(1));
    let through = prefix(end);
    Count {
        covered: through.covered - before.covered,
        total: through.total - before.total,
    }
}

impl Report {
    /// Import a Go `go test -coverprofile` file (`mode: set|count|atomic`) into a
    /// workspace-verified `Report`.
    ///
    /// - Maps module-qualified Go import paths (`example.com/svc/pkg/file.go`) via
    ///   in-workspace `go.mod` declarations, ignoring external dependencies without
    ///   reading paths outside `root`.
    /// - Merges identical block coordinates across multi-package runs before
    ///   computing line hits, and records partial-line branch coverage whenever
    ///   two or more distinct blocks share the same physical line.
    pub fn parse_go_coverprofile(root: &Path, cwd: &Path, profile: &str) -> Result<Self, String> {
        if profile.len() > MAX_BYTES {
            return Err(LIMIT.into());
        }
        let ws = CheckedWorkspace::new(root, cwd)?;
        let modules = discover_go_modules(&ws.root);
        let mut budget = PolyBudget::default();
        let mut sources = BTreeMap::<PathBuf, LoadedSource>::new();
        let mut file_blocks =
            BTreeMap::<PathBuf, BTreeMap<(usize, usize, usize, usize), u64>>::new();
        let mut skipped = HashSet::new();

        let body = profile.strip_prefix('\u{feff}').unwrap_or(profile);
        let mut saw_mode = false;
        let mut set_mode = false;

        for (idx, raw_line) in body.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if !saw_mode {
                let Some(mode) = trimmed.strip_prefix("mode:") else {
                    return Err(format!(
                        "Expected Go coverprofile 'mode:' header at line {line_no}"
                    ));
                };
                if !matches!(mode.trim(), "set" | "count" | "atomic") {
                    return Err(format!(
                        "Unsupported Go coverprofile mode at line {line_no}"
                    ));
                }
                set_mode = mode.trim() == "set";
                saw_mode = true;
                continue;
            }

            budget.points += 1;
            if budget.points > MAX_POINTS {
                return Err(LIMIT.into());
            }

            // The last two fields are numeric. Source paths can contain spaces.
            let invalid = || format!("Invalid Go coverprofile entry at line {line_no}");
            let (prefix, cnt_token) = trimmed
                .rsplit_once(char::is_whitespace)
                .ok_or_else(invalid)?;
            let (loc_token, stmt_token) = prefix
                .trim_end()
                .rsplit_once(char::is_whitespace)
                .ok_or_else(invalid)?;
            let loc_token = loc_token.trim_end();
            let (file_spec, coords) = loc_token
                .rsplit_once(':')
                .ok_or_else(|| format!("Missing ':' in Go coverprofile at line {line_no}"))?;
            let (start_str, end_str) = coords
                .split_once(',')
                .ok_or_else(|| format!("Missing ',' in Go coverprofile at line {line_no}"))?;
            let (start_line, start_col) = parse_line_col(start_str)
                .map_err(|e| format!("Invalid Go coverprofile at line {line_no}: {e}"))?;
            let (end_line, end_col) = parse_line_col(end_str)
                .map_err(|e| format!("Invalid Go coverprofile at line {line_no}: {e}"))?;
            if end_line < start_line
                || (end_line == start_line && end_col < start_col)
                || end_line - start_line > MAX_BLOCK_SPAN_LINES
            {
                return Err(format!("Invalid Go block span at line {line_no}"));
            }
            let num_stmt = parse_pos_u64(stmt_token)
                .map_err(|e| format!("Invalid statement count at line {line_no}: {e}"))?;
            let count = parse_pos_u64(cnt_token)
                .map_err(|e| format!("Invalid hit count at line {line_no}: {e}"))?;
            if num_stmt == 0 {
                continue;
            }

            let Some(path) = resolve_go_cover_path(&ws, &modules, file_spec) else {
                continue;
            };
            if skipped.contains(&path) {
                continue;
            }
            if !sources.contains_key(&path) {
                if sources.len() >= MAX_FILES {
                    return Err(LIMIT.into());
                }
                match LoadedSource::read(&path, &mut budget)? {
                    Some(loaded) => {
                        sources.insert(path.clone(), loaded);
                    }
                    None => {
                        skipped.insert(path);
                        continue;
                    }
                }
            }
            let entry = file_blocks
                .entry(path)
                .or_default()
                .entry((start_line, start_col, end_line, end_col))
                .or_insert(0);
            *entry = if set_mode {
                u64::from(*entry != 0 || count != 0)
            } else {
                entry.saturating_add(count)
            };
        }

        if !saw_mode {
            return Err("Missing Go coverprofile 'mode:' header".into());
        }

        let mut report = Report::default();
        let mut expanded = 0usize;
        for (path, blocks) in file_blocks {
            let Some(source) = sources.get(&path) else {
                continue;
            };
            let mut per_line_blocks = BTreeMap::<usize, Vec<u64>>::new();
            for ((start_line, _, end_line, end_col), hits) in blocks {
                if start_line > source.last {
                    continue;
                }
                // Go emits `end_col == 1` or `2` on the closing `}` line of a block;
                // every physical line in `start_line..=end_line.min(source.last)` is part of the span,
                // except a trailing line where `end_line > start_line && end_col == 1`.
                let effective_end = if end_line > start_line && end_col == 1 {
                    (end_line - 1).min(source.last)
                } else {
                    end_line.min(source.last)
                };
                expanded = expanded.saturating_add(effective_end - start_line + 1);
                if expanded > MAX_POINTS {
                    return Err(LIMIT.into());
                }
                for line_num in start_line..=effective_end {
                    per_line_blocks.entry(line_num).or_default().push(hits);
                }
            }

            let mut lines = BTreeMap::<usize, Line>::new();
            let mut stats = Stats::default();
            for (line_num, block_hits) in per_line_blocks {
                let max_hits = block_hits.iter().copied().max().unwrap_or(0);
                let mut line_rec = Line {
                    hits: max_hits,
                    branches: Count::default(),
                };
                stats.lines.event(max_hits > 0);
                if block_hits.len() >= 2 {
                    for h in block_hits {
                        line_rec.branches.event(h > 0);
                        stats.branches.event(h > 0);
                    }
                }
                lines.insert(line_num, line_rec);
            }

            if stats.total().total == 0 {
                continue;
            }
            let depth = path
                .strip_prefix(&ws.root)
                .map_or(0, |rel| rel.components().count());
            budget.paths = budget
                .paths
                .saturating_add(path.as_os_str().len().saturating_mul(depth + 1));
            if budget.paths > 64 * 1024 * 1024 {
                return Err(LIMIT.into());
            }
            report.stats += stats;
            report.files.insert(
                path,
                File {
                    source_key: source.key,
                    lines: lines.into(),
                    stats,
                    functions: Vec::new(),
                },
            );
        }

        if report.files.is_empty() {
            return Err("No coverage details for readable workspace files".into());
        }
        Ok(report)
    }

    /// Import a Python `coverage.py` JSON report (`coverage json` / `pytest --cov-report=json`)
    /// into a workspace-verified `Report`.
    pub fn parse_coverage_py_json(
        root: &Path,
        cwd: &Path,
        json_text: &str,
    ) -> Result<Self, String> {
        if json_text.len() > MAX_BYTES {
            return Err(LIMIT.into());
        }
        let ws = CheckedWorkspace::new(root, cwd)?;
        let stripped = json_text.strip_prefix('\u{feff}').unwrap_or(json_text);
        let parsed: Value =
            serde_json::from_str(stripped).map_err(|e| format!("Invalid coverage.py JSON: {e}"))?;
        let files_obj = parsed
            .get("files")
            .and_then(Value::as_object)
            .ok_or("Expected 'files' object in coverage.py JSON")?;

        let mut budget = PolyBudget::default();
        let mut sources = BTreeMap::<PathBuf, LoadedSource>::new();
        let mut merged_lines = BTreeMap::<PathBuf, BTreeMap<usize, u64>>::new();
        let mut merged_branches = BTreeMap::<PathBuf, BTreeMap<(usize, i64), bool>>::new();
        let mut merged_functions =
            BTreeMap::<PathBuf, BTreeMap<(usize, String), (usize, bool)>>::new();
        let mut skipped = HashSet::new();

        for (raw_file, entry) in files_obj {
            let Some(obj) = entry.as_object() else {
                return Err("Expected object entry in coverage.py 'files'".into());
            };
            let Some(path) = ws.resolve(raw_file) else {
                continue;
            };
            if skipped.contains(&path) {
                continue;
            }
            if !sources.contains_key(&path) {
                if sources.len() >= MAX_FILES {
                    return Err(LIMIT.into());
                }
                match LoadedSource::read(&path, &mut budget)? {
                    Some(loaded) => {
                        sources.insert(path.clone(), loaded);
                    }
                    None => {
                        skipped.insert(path);
                        continue;
                    }
                }
            }
            let last = sources[&path].last;
            let file_lines = merged_lines.entry(path.clone()).or_default();

            for (field, hit) in [("executed_lines", 1u64), ("missing_lines", 0u64)] {
                if let Some(arr) = obj.get(field).and_then(Value::as_array) {
                    for v in arr {
                        budget.points += 1;
                        if budget.points > MAX_POINTS {
                            return Err(LIMIT.into());
                        }
                        let line_num = v
                            .as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .filter(|&n| n >= 1)
                            .ok_or_else(|| format!("Invalid line number in '{field}'"))?;
                        if line_num <= last {
                            let slot = file_lines.entry(line_num).or_insert(0);
                            *slot = (*slot).max(hit);
                        }
                    }
                }
            }

            let file_branches = merged_branches.entry(path.clone()).or_default();
            for (field, taken) in [("executed_branches", true), ("missing_branches", false)] {
                if let Some(arr) = obj.get(field).and_then(Value::as_array) {
                    for pair_val in arr {
                        budget.points += 1;
                        if budget.points > MAX_POINTS {
                            return Err(LIMIT.into());
                        }
                        let Some(items) = pair_val.as_array().filter(|a| a.len() == 2) else {
                            return Err(format!("Invalid branch arc in '{field}'"));
                        };
                        let from_line = items[0]
                            .as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .filter(|&n| n >= 1)
                            .ok_or_else(|| format!("Invalid branch origin line in '{field}'"))?;
                        let to_line = items[1]
                            .as_i64()
                            .ok_or_else(|| format!("Invalid branch target line in '{field}'"))?;
                        if from_line <= last {
                            let slot = file_branches.entry((from_line, to_line)).or_insert(false);
                            *slot |= taken;
                        }
                    }
                }
            }

            if let Some(funcs) = obj.get("functions").and_then(Value::as_object) {
                let file_funcs = merged_functions.entry(path).or_default();
                for (fn_name, fn_val) in funcs {
                    // `coverage.py >= 7.x` emits `""` for module-scope statements; skip it.
                    if fn_name.trim().is_empty() {
                        continue;
                    }
                    let Some(fn_obj) = fn_val.as_object() else {
                        continue;
                    };
                    let mut min_line: Option<usize> = None;
                    let mut max_line: Option<usize> = None;
                    let mut any_executed = false;
                    for (field, is_exec) in [("executed_lines", true), ("missing_lines", false)] {
                        if let Some(arr) = fn_obj.get(field).and_then(Value::as_array) {
                            for v in arr {
                                if let Some(ln) = v
                                    .as_u64()
                                    .and_then(|n| usize::try_from(n).ok())
                                    .filter(|&n| (1..=last).contains(&n))
                                {
                                    min_line = Some(min_line.map_or(ln, |m| m.min(ln)));
                                    max_line = Some(max_line.map_or(ln, |m| m.max(ln)));
                                    if is_exec {
                                        any_executed = true;
                                    }
                                }
                            }
                        }
                    }
                    if let (Some(start), Some(end)) = (min_line, max_line) {
                        budget.functions += 1;
                        if budget.functions > MAX_FUNCTIONS {
                            return Err(LIMIT.into());
                        }
                        let clean_name = sanitize_label(fn_name);
                        budget.labels = budget.labels.saturating_add(clean_name.len());
                        if budget.labels > MAX_LABEL_BYTES {
                            return Err(LIMIT.into());
                        }
                        let entry = file_funcs
                            .entry((start, clean_name))
                            .or_insert((end, false));
                        entry.0 = entry.0.max(end);
                        entry.1 |= any_executed;
                    }
                }
            }
        }

        let mut report = Report::default();
        for (path, source) in sources {
            let mut lines = BTreeMap::<usize, Line>::new();
            let mut stats = Stats::default();
            let mut line_prefix = Vec::new();
            if let Some(raw_lines) = merged_lines.remove(&path) {
                for (ln, hits) in raw_lines {
                    stats.lines.event(hits > 0);
                    line_prefix.push((ln, stats.lines));
                    lines.insert(
                        ln,
                        Line {
                            hits,
                            branches: Count::default(),
                        },
                    );
                }
            }

            let mut branch_prefix = Vec::new();
            if let Some(raw_branches) = merged_branches.remove(&path) {
                let mut branch_only = None;
                for ((from_line, _), taken) in raw_branches {
                    let point = lines.entry(from_line).or_insert_with(|| {
                        branch_only = Some(from_line);
                        Line::default()
                    });
                    if branch_only == Some(from_line) && taken {
                        point.hits = point.hits.max(1);
                    }
                    point.branches.event(taken);
                    stats.branches.event(taken);
                    branch_prefix.push((from_line, stats.branches));
                }
            }

            let mut functions = Vec::new();
            if let Some(raw_funcs) = merged_functions.remove(&path) {
                for ((start, label), (end, executed)) in raw_funcs {
                    let mut detail = Stats::default();
                    detail.functions.event(executed);
                    detail.lines = in_range(&line_prefix, start, end);
                    detail.branches = in_range(&branch_prefix, start, end);
                    stats.functions += detail.functions;
                    functions.push(Function {
                        label,
                        line: start,
                        end: Some(end),
                        hits: u64::from(executed),
                        stats: detail,
                    });
                }
            }

            if stats.total().total == 0 {
                continue;
            }
            let depth = path
                .strip_prefix(&ws.root)
                .map_or(0, |rel| rel.components().count());
            budget.paths = budget.paths.saturating_add(
                path.as_os_str()
                    .len()
                    .saturating_mul(depth + functions.len() + 1),
            );
            if budget.paths > 64 * 1024 * 1024 {
                return Err(LIMIT.into());
            }
            report.stats += stats;
            report.files.insert(
                path,
                File {
                    source_key: source.key,
                    lines: lines.into(),
                    stats,
                    functions,
                },
            );
        }

        if report.files.is_empty() {
            return Err("No coverage details for readable workspace files".into());
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_set_merges_duplicate_hits_in_paths_with_spaces() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let file = root.join("my file.go");
        fs::write(&file, "package x\nfunc f() {}\n").unwrap();
        let row = "my file.go:2.1,2.12 1 1\n";
        let report =
            Report::parse_go_coverprofile(&root, &root, &format!("mode: set\n{row}{row}")).unwrap();
        assert_eq!(report.files[&file].lines[&2].hits, 1);
    }

    #[test]
    fn go_coverprofile_resolves_module_paths_merges_duplicate_blocks_and_flags_partial_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        fs::write(
            root.join("go.mod"),
            "module example.com/acme/svc // root\n\ngo 1.23\n",
        )
        .unwrap();
        let pkg = root.join("auth");
        fs::create_dir_all(&pkg).unwrap();
        let go_file = pkg.join("verify.go");
        fs::write(
            &go_file,
            concat!(
                "package auth\n",
                "func Verify(token string) bool {\n",
                "    if token == \"\" { return false }\n",
                "    return token == \"ok\"\n",
                "}\n",
            ),
        )
        .unwrap();

        // Line 3 has two distinct blocks (`2.32,3.21` hit 4 times, `3.21,3.36` hit 0 times -> partial branch miss!),
        // while `4.5,4.25` appears twice across two package runs (`0` + `3` = `3` -> covered!).
        // External stdlib/vendor paths outside `root` are safely ignored.
        let profile = "\
mode: count
example.com/acme/svc/auth/verify.go:2.32,3.21 1 4
example.com/acme/svc/auth/verify.go:3.21,3.36 1 0
example.com/acme/svc/auth/verify.go:4.5,4.25 1 0
example.com/acme/svc/auth/verify.go:4.5,4.25 1 3
golang.org/x/crypto/sha3/sha3.go:10.1,12.2 2 9
../escape/outside.go:1.1,2.2 1 1
";

        let report = Report::parse_go_coverprofile(&root, &root, profile).unwrap();
        assert_eq!(report.files.len(), 1);
        let file = &report.files[&go_file];
        assert_eq!(
            file.stats.lines,
            Count {
                covered: 3,
                total: 3
            }
        );
        assert_eq!(
            file.stats.branches,
            Count {
                covered: 1,
                total: 2
            }
        );
        // Line 3 was entered (`hits == 4`), but its second inline block was 0 (`branches 1/2`),
        // so `Line::missed()` accurately flags line 3 as partially missed!
        assert!(file.lines[&3].missed());
        assert!(!file.lines[&4].missed());
        assert_eq!(file.missed(1, true), Some(3));
    }

    #[test]
    fn coverage_py_json_imports_lines_exit_branches_and_functions_while_rejecting_external_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let pkg = root.join("pkg");
        fs::create_dir_all(&pkg).unwrap();
        let py_file = pkg.join("guard.py");
        fs::write(
            &py_file,
            concat!(
                "def check(flag):\n",
                "    if flag:\n",
                "        return 1\n",
                "    return 0\n",
            ),
        )
        .unwrap();

        let payload = serde_json::json!({
            "meta": { "version": "7.6.0", "branch_coverage": true },
            "files": {
                "pkg/guard.py": {
                    "executed_lines": [1, 2, 3],
                    "missing_lines": [4],
                    "executed_branches": [[2, 3]],
                    "missing_branches": [[2, -1]],
                    "functions": {
                        "": { "executed_lines": [1], "missing_lines": [] },
                        "check": { "executed_lines": [2, 3], "missing_lines": [4] }
                    }
                },
                "/usr/lib/python3.12/site-packages/ext.py": {
                    "executed_lines": [1, 2],
                    "missing_lines": []
                },
                "pkg/../..//outside.py": {
                    "executed_lines": [1],
                    "missing_lines": []
                }
            }
        });

        let report = Report::parse_coverage_py_json(&root, &root, &payload.to_string()).unwrap();
        assert_eq!(report.files.len(), 1);
        let file = &report.files[&py_file];
        assert_eq!(
            file.stats.lines,
            Count {
                covered: 3,
                total: 4
            }
        );
        assert_eq!(
            file.stats.branches,
            Count {
                covered: 1,
                total: 2
            }
        );
        assert_eq!(
            file.stats.functions,
            Count {
                covered: 1,
                total: 1
            }
        );
        assert_eq!(file.functions.len(), 1);
        assert_eq!(file.functions[0].label, "check");
        assert_eq!(file.functions[0].line, 2);
        assert_eq!(file.functions[0].end, Some(4));
        assert!(file.lines[&2].missed(), "branch [2, -1] was missed");
        assert!(file.lines[&4].missed(), "line 4 was missed");
    }
}
