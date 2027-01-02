//! Multi-language `TestAdapter` abstraction with passive static source
//! discovery, flag-injection-safe `devet_tasks::Plan` construction, and
//! structured output tracking for Go (`go test -json`), Python (`pytest`),
//! and JavaScript / TypeScript (`vitest`).
//!
//! Like Devet's Rust test scanner, workspace discovery never invokes external
//! compilers, `go list`, or `pytest --collect-only`, preventing untrusted
//! repositories from executing arbitrary code on folder open.
use crate::{Outcome, State};
use devet_tasks::{Plan, Step};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DISCOVERED_CASES: usize = 16_384;
const MAX_ARG_UNITS: usize = 16_000;
const MAX_MESSAGE_BYTES: usize = 1024;

const EXCLUDED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    "vendor",
    "dist",
    "build",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TestFramework {
    Cargo,
    GoTest,
    Pytest,
    Vitest,
}

impl TestFramework {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cargo => "cargo test",
            Self::GoTest => "go test",
            Self::Pytest => "pytest",
            Self::Vitest => "vitest",
        }
    }
}

/// Framework-agnostic test case discovered passively from workspace source files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuiteCase {
    pub framework: TestFramework,
    /// Framework-qualified symbol (`TestLogin` for Go, `TestAuth::test_login` or `test_ping` for Pytest).
    pub symbol: String,
    /// Canonical path to the source file declaring this test.
    pub path: PathBuf,
    /// 1-based line number of the declaration.
    pub line: usize,
    /// Canonical module/project root (`go.mod` directory for Go, project/workspace root for Pytest).
    pub scope_dir: PathBuf,
    /// Canonical workspace root at the time of discovery.
    root: PathBuf,
}

impl SuiteCase {
    pub fn workspace_root(&self) -> &Path {
        &self.root
    }
}

/// Streaming output tracker for a planned multi-language test run.
pub trait SuiteStreamTracker: Send {
    fn observe_line(&mut self, step: usize, line: &str);
    fn finish_step(&mut self, step: usize, exit_success: bool);
    fn results(&self) -> &[Outcome];
}

/// Common contract for language-specific passive test discovery and execution planning.
pub trait TestAdapter: Send + Sync {
    fn framework(&self) -> TestFramework;

    /// Passively scan `root` without executing external tools or repository scripts.
    fn discover_workspace(&self, root: &Path) -> Result<Vec<SuiteCase>, String>;

    /// Construct a reviewed, flag-injection-safe `devet_tasks::Plan` and its paired
    /// `SuiteStreamTracker` for `cases`.
    fn plan_and_track(
        &self,
        root: &Path,
        cases: &[SuiteCase],
    ) -> Result<(Plan, Box<dyn SuiteStreamTracker>), String>;
}

/// Discover tests across all built-in multi-language adapters (`GoTestAdapter`, `PytestAdapter`, `VitestAdapter`).
pub fn discover_polyglot(root: &Path) -> Result<Vec<SuiteCase>, String> {
    let mut all = GoTestAdapter.discover_workspace(root)?;
    let remaining = MAX_DISCOVERED_CASES.saturating_sub(all.len());
    if remaining > 0 {
        let mut py = PytestAdapter.discover_workspace(root)?;
        py.truncate(remaining);
        all.extend(py);
    }
    let remaining = MAX_DISCOVERED_CASES.saturating_sub(all.len());
    if remaining > 0 {
        let mut js = VitestAdapter.discover_workspace(root)?;
        js.truncate(remaining);
        all.extend(js);
    }
    Ok(all)
}

fn canonical_workspace_root(root: &Path) -> Result<PathBuf, String> {
    let canonical =
        dunce::canonicalize(root).map_err(|e| format!("Invalid workspace root: {e}"))?;
    let meta = fs::symlink_metadata(&canonical).map_err(|e| e.to_string())?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("Workspace root must be a canonical directory".into());
    }
    Ok(canonical)
}

fn walk_regular_files(
    canonical_root: &Path,
    predicate: impl Fn(&Path, &str) -> bool,
) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut stack = vec![canonical_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(it) => it,
            Err(_) => continue,
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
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
                if EXCLUDED_DIRS.iter().any(|ex| name.eq_ignore_ascii_case(ex))
                    || name.starts_with('.')
                {
                    continue;
                }
                if dunce::canonicalize(&path)
                    .ok()
                    .is_some_and(|c| c.starts_with(canonical_root))
                {
                    subdirs.push(path);
                }
            } else if meta.is_file()
                && meta.len() <= MAX_SOURCE_BYTES
                && predicate(&path, name)
                && let Ok(canon_file) = dunce::canonicalize(&path)
                && canon_file.starts_with(canonical_root)
            {
                files.push(canon_file);
            }
        }
        subdirs.sort_unstable_by(|a, b| b.cmp(a));
        stack.extend(subdirs);
    }
    files.sort();
    Ok(files)
}

fn rel_forward_slash(base: &Path, child: &Path) -> Result<String, String> {
    let rel = child
        .strip_prefix(base)
        .map_err(|_| "Test path is outside its scope directory".to_owned())?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return Err("Invalid relative test path".into());
        };
        let text = seg.to_str().ok_or("Non-UTF-8 test path")?;
        if text.is_empty()
            || text.starts_with('-')
            || text.contains(['/', '\\'])
            || text.chars().any(char::is_control)
        {
            return Err(format!("Unsafe relative test path segment: {text}"));
        }
        parts.push(text);
    }
    Ok(parts.join("/"))
}

fn append_bounded(dst: &mut String, line: &str) {
    let clean = line.trim_end_matches(['\r', '\n']);
    if clean.is_empty() || dst.len() >= MAX_MESSAGE_BYTES {
        return;
    }
    if !dst.is_empty() {
        dst.push('\n');
    }
    let budget = MAX_MESSAGE_BYTES.saturating_sub(dst.len());
    let end = clean.floor_char_boundary(budget);
    dst.push_str(&clean[..end]);
}

fn state_rank(state: State) -> u8 {
    match state {
        State::Queued => 0,
        State::Running => 1,
        State::Cancelled => 2,
        State::Skipped => 3,
        State::Passed => 4,
        State::Failed => 5,
        State::Errored => 6,
    }
}

fn merge_state(current: State, next: State) -> State {
    if state_rank(next) >= state_rank(current) {
        next
    } else {
        current
    }
}

// ============================================================================
// Go (`go test -json`) Adapter
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
pub struct GoTestAdapter;

fn is_valid_go_test_ident(name: &str) -> bool {
    if name.is_empty() || name.len() > 256 || name.starts_with('-') {
        return false;
    }
    if !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return false;
    }
    // Go `testing` package rule: `TestXxx`, `FuzzXxx`, `ExampleXxx` (or bare `Example`),
    // where the character immediately after the prefix is NOT an ASCII lowercase letter.
    for prefix in ["Test", "Fuzz", "Example"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if rest.is_empty() {
                return prefix == "Example";
            }
            let first = rest.chars().next().unwrap();
            return !first.is_ascii_lowercase() && name != "TestMain";
        }
    }
    false
}

fn nearest_go_mod_dir(canonical_root: &Path, file: &Path) -> Option<PathBuf> {
    let mut cur = file.parent()?;
    while cur.starts_with(canonical_root) {
        if cur.join("go.mod").is_file() {
            return Some(cur.to_path_buf());
        }
        if cur == canonical_root {
            break;
        }
        cur = cur.parent()?;
    }
    None
}

/// Strip Go comments and string/rune/raw-string literals while preserving `\n` line breaks
/// so top-level `func Test...` line numbers remain exact.
fn scrub_go_non_code(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if bytes[i] == b'`' {
            out.push(' ');
            i += 1;
            while i < bytes.len() && bytes[i] != b'`' {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 1).min(bytes.len());
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            out.push(' ');
            i += 1;
            while i < bytes.len() && bytes[i] != quote && bytes[i] != b'\n' {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else {
                    i += 1;
                }
            }
            if i < bytes.len() && bytes[i] == quote {
                i += 1;
            }
        } else {
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub fn discover_go_source(
    canonical_root: &Path,
    module_dir: &Path,
    file_path: &Path,
    source: &str,
) -> Vec<SuiteCase> {
    let scrubbed = scrub_go_non_code(source);
    let mut cases = Vec::new();
    for (idx, raw_line) in scrubbed.lines().enumerate() {
        let trimmed = raw_line.trim_start();
        // Top-level Go declarations are not method receivers `func (r *T) ...`.
        let Some(after_func) = trimmed.strip_prefix("func ") else {
            continue;
        };
        let after_func = after_func.trim_start();
        if after_func.starts_with('(') {
            continue;
        }
        let Some((name_part, _)) = after_func.split_once('(') else {
            continue;
        };
        let name = name_part.trim();
        if is_valid_go_test_ident(name) {
            cases.push(SuiteCase {
                framework: TestFramework::GoTest,
                symbol: name.to_owned(),
                path: file_path.to_path_buf(),
                line: idx + 1,
                scope_dir: module_dir.to_path_buf(),
                root: canonical_root.to_path_buf(),
            });
        }
    }
    cases
}

struct GoTracker {
    canonical_root: PathBuf,
    /// `step -> symbol -> case_indices` + `pkg_dir` for resolving relative `foo_test.go:12:` locations.
    steps: Vec<(PathBuf, BTreeMap<String, Vec<usize>>)>,
    outcomes: Vec<Outcome>,
}

impl GoTracker {
    fn extract_go_location(&self, pkg_dir: &Path, text: &str) -> Option<(PathBuf, usize, usize)> {
        let trimmed = text.trim_start();
        let (file_part, rest) = trimmed.split_once(".go:")?;
        let file_name = file_part
            .rsplit([' ', '\t', '/', '\\'])
            .next()
            .filter(|s| !s.is_empty() && !s.contains(".."))?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let line: usize = digits.parse().ok().filter(|&n| n > 0)?;
        let candidate = pkg_dir.join(format!("{file_name}.go"));
        if candidate.starts_with(&self.canonical_root) {
            Some((candidate, line, 1))
        } else {
            None
        }
    }
}

impl SuiteStreamTracker for GoTracker {
    fn observe_line(&mut self, step: usize, line: &str) {
        let Some((pkg_dir, map)) = self.steps.get(step) else {
            return;
        };
        let Ok(ev) = serde_json::from_str::<Value>(line.trim()) else {
            return;
        };
        let Some(test_field) = ev["Test"].as_str() else {
            return;
        };
        let root_test = test_field.split('/').next().unwrap_or(test_field);
        let is_subtest = test_field.contains('/');
        let Some(indices) = map.get(root_test) else {
            return;
        };
        match ev["Action"].as_str().unwrap_or_default() {
            "run" => {
                for &i in indices {
                    if self.outcomes[i].state == State::Queued {
                        self.outcomes[i].state = State::Running;
                    }
                }
            }
            "output" => {
                if let Some(out) = ev["Output"].as_str() {
                    let trimmed = out.trim();
                    if trimmed.starts_with("=== RUN")
                        || trimmed.starts_with("--- PASS:")
                        || trimmed.starts_with("--- FAIL:")
                        || trimmed.starts_with("--- SKIP:")
                    {
                        return;
                    }
                    let loc = self.extract_go_location(pkg_dir, out);
                    for &i in indices {
                        if self.outcomes[i].location.is_none() && loc.is_some() {
                            self.outcomes[i].location.clone_from(&loc);
                        }
                        append_bounded(&mut self.outcomes[i].message, out);
                    }
                }
            }
            "pass" if !is_subtest => {
                for &i in indices {
                    self.outcomes[i].state = merge_state(self.outcomes[i].state, State::Passed);
                }
            }
            "fail" => {
                for &i in indices {
                    self.outcomes[i].state = merge_state(self.outcomes[i].state, State::Failed);
                }
            }
            "skip" if !is_subtest => {
                for &i in indices {
                    self.outcomes[i].state = merge_state(self.outcomes[i].state, State::Skipped);
                }
            }
            _ => {}
        }
    }

    fn finish_step(&mut self, step: usize, exit_success: bool) {
        let Some((_, map)) = self.steps.get(step) else {
            return;
        };
        for &i in map.values().flatten() {
            if matches!(self.outcomes[i].state, State::Queued | State::Running) {
                if exit_success {
                    self.outcomes[i].state = State::Skipped;
                    if self.outcomes[i].message.is_empty() {
                        self.outcomes[i].message = "No matching Go test executed".into();
                    }
                } else {
                    self.outcomes[i].state = State::Errored;
                    if self.outcomes[i].message.is_empty() {
                        self.outcomes[i].message = "go test exited before completing".into();
                    }
                }
            }
        }
    }

    fn results(&self) -> &[Outcome] {
        &self.outcomes
    }
}

impl TestAdapter for GoTestAdapter {
    fn framework(&self) -> TestFramework {
        TestFramework::GoTest
    }

    fn discover_workspace(&self, root: &Path) -> Result<Vec<SuiteCase>, String> {
        let canonical_root = canonical_workspace_root(root)?;
        let files = walk_regular_files(&canonical_root, |_, name| name.ends_with("_test.go"))?;
        let mut cases = Vec::new();
        for file in files {
            let Some(module_dir) = nearest_go_mod_dir(&canonical_root, &file) else {
                continue;
            };
            let Ok(source) = fs::read_to_string(&file) else {
                continue;
            };
            for case in discover_go_source(&canonical_root, &module_dir, &file, &source) {
                cases.push(case);
                if cases.len() >= MAX_DISCOVERED_CASES {
                    return Ok(cases);
                }
            }
        }
        Ok(cases)
    }

    fn plan_and_track(
        &self,
        root: &Path,
        cases: &[SuiteCase],
    ) -> Result<(Plan, Box<dyn SuiteStreamTracker>), String> {
        if cases.is_empty() {
            return Err("Select a Go test to run".into());
        }
        let canonical_root = canonical_workspace_root(root)?;
        // Group by `(canonical_module_dir, canonical_pkg_dir)` while re-validating every path & symbol.
        let mut batches: Vec<(
            PathBuf,
            PathBuf,
            String,
            BTreeMap<String, Vec<usize>>,
            usize,
        )> = Vec::new();
        for (idx, case) in cases.iter().enumerate() {
            if case.framework != TestFramework::GoTest
                || case.root != canonical_root
                || !is_valid_go_test_ident(&case.symbol)
            {
                return Err("Invalid or stale Go test selection. Refresh tests.".into());
            }
            let canon_file = dunce::canonicalize(&case.path)
                .map_err(|_| "Stale Go test file. Refresh tests.".to_owned())?;
            let canon_mod = dunce::canonicalize(&case.scope_dir)
                .map_err(|_| "Stale Go module root. Refresh tests.".to_owned())?;
            if !canon_file.starts_with(&canonical_root)
                || !canon_mod.starts_with(&canonical_root)
                || !canon_mod.join("go.mod").is_file()
            {
                return Err("Go test or go.mod is outside the workspace".into());
            }
            let pkg_dir = canon_file
                .parent()
                .ok_or("Missing Go package directory")?
                .to_path_buf();
            let rel_pkg = if pkg_dir == canon_mod {
                ".".to_owned()
            } else {
                format!("./{}", rel_forward_slash(&canon_mod, &pkg_dir)?)
            };
            let add_units = case.symbol.len() + 1;
            let pos = batches.iter().position(|(m, p, _, _, used)| {
                m == &canon_mod && p == &pkg_dir && used + add_units <= MAX_ARG_UNITS
            });
            let slot = match pos {
                Some(s) => s,
                None => {
                    batches.push((canon_mod, pkg_dir, rel_pkg, BTreeMap::new(), 0));
                    batches.len() - 1
                }
            };
            let batch = &mut batches[slot];
            let entry = batch.3.entry(case.symbol.clone()).or_default();
            let is_new = entry.is_empty();
            entry.push(idx);
            if is_new {
                batch.4 += add_units;
            }
        }

        let mut plan_steps = Vec::with_capacity(batches.len());
        let mut tracker_steps = Vec::with_capacity(batches.len());
        for (mod_dir, pkg_dir, rel_pkg, map, _) in batches {
            let pattern = format!(
                "^({})$",
                map.keys()
                    .map(|s| regex::escape(s))
                    .collect::<Vec<_>>()
                    .join("|")
            );
            plan_steps.push(Step {
                label: format!("go test {rel_pkg}"),
                program: PathBuf::from("go"),
                args: vec![
                    "test".into(),
                    "-json".into(),
                    "-count=1".into(),
                    "-run".into(),
                    pattern,
                    rel_pkg,
                ],
                cwd: mod_dir,
                env: BTreeMap::new(),
                matchers: Vec::new(),
                background: None,
            });
            tracker_steps.push((pkg_dir, map));
        }

        let tracker = GoTracker {
            canonical_root,
            steps: tracker_steps,
            outcomes: vec![
                Outcome {
                    state: State::Queued,
                    location: None,
                    message: String::new(),
                };
                cases.len()
            ],
        };
        Ok((
            Plan {
                label: "Run Go Tests".into(),
                steps: plan_steps,
            },
            Box::new(tracker),
        ))
    }
}

// ============================================================================
// Python (`pytest`) Adapter
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
pub struct PytestAdapter;

fn is_valid_python_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    s.len() <= 256
        && (first == '_' || first.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric())
}

fn is_valid_pytest_symbol(symbol: &str) -> bool {
    match symbol.split_once("::") {
        Some((cls, method)) => {
            !method.contains("::")
                && cls.starts_with("Test")
                && is_valid_python_ident(cls)
                && method.starts_with("test")
                && is_valid_python_ident(method)
        }
        None => symbol.starts_with("test") && is_valid_python_ident(symbol),
    }
}

fn nearest_python_scope_dir(canonical_root: &Path, file: &Path) -> PathBuf {
    let mut cur = file.parent().unwrap_or(canonical_root);
    while cur.starts_with(canonical_root) {
        if cur.join("pyproject.toml").is_file()
            || cur.join("pytest.ini").is_file()
            || cur.join("setup.cfg").is_file()
        {
            return cur.to_path_buf();
        }
        if cur == canonical_root {
            break;
        }
        let Some(parent) = cur.parent() else { break };
        cur = parent;
    }
    canonical_root.to_path_buf()
}

pub fn discover_pytest_source(
    canonical_root: &Path,
    scope_dir: &Path,
    file_path: &Path,
    source: &str,
) -> Vec<SuiteCase> {
    let mut cases = Vec::new();
    let mut in_triple: Option<&'static str> = None;
    let mut current_class: Option<(usize, Option<usize>, String)> = None;

    for (idx, raw_line) in source.lines().enumerate() {
        let mut line = raw_line;
        // Handle multi-line triple-quoted docstrings/strings cleanly.
        if let Some(delim) = in_triple {
            if let Some(pos) = line.find(delim) {
                in_triple = None;
                line = &line[pos + 3..];
            } else {
                continue;
            }
        }
        // Strip single-line comments and track opening triple quotes on this line.
        let mut clean = String::new();
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if line[i..].starts_with("\"\"\"") {
                if let Some(end) = line[i + 3..].find("\"\"\"") {
                    i += 6 + end;
                } else {
                    in_triple = Some("\"\"\"");
                    break;
                }
            } else if line[i..].starts_with("'''") {
                if let Some(end) = line[i + 3..].find("'''") {
                    i += 6 + end;
                } else {
                    in_triple = Some("'''");
                    break;
                }
            } else if bytes[i] == b'#' {
                break;
            } else if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(bytes.len());
            } else {
                let ch = line[i..].chars().next().unwrap();
                clean.push(ch);
                i += ch.len_utf8();
            }
        }

        let trimmed = clean.trim();
        if trimmed.is_empty() || trimmed.starts_with('@') {
            continue;
        }
        let indent = clean
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .map(|b| if b == b'\t' { 4 } else { 1 })
            .sum::<usize>();

        if let Some((cls_indent, _, _)) = &current_class
            && indent <= *cls_indent
        {
            current_class = None;
        }

        if indent == 0
            && let Some(rest) = trimmed.strip_prefix("class ")
        {
            let name_end = rest.find(['(', ':']).unwrap_or(rest.len());
            let cls_name = rest[..name_end].trim();
            if cls_name.starts_with("Test") && is_valid_python_ident(cls_name) {
                current_class = Some((0, None, cls_name.to_owned()));
            }
            continue;
        }

        if let Some((_, ref mut body_indent, _)) = current_class
            && indent > 0
            && body_indent.is_none()
        {
            *body_indent = Some(indent);
        }

        let fn_rest = trimmed
            .strip_prefix("def ")
            .or_else(|| trimmed.strip_prefix("async def "));
        if let Some(rest) = fn_rest
            && let Some((fn_raw, _)) = rest.split_once('(')
        {
            let fn_name = fn_raw.trim();
            if fn_name.starts_with("test") && is_valid_python_ident(fn_name) {
                let symbol = if indent == 0 {
                    Some(fn_name.to_owned())
                } else {
                    current_class
                        .as_ref()
                        .filter(|(_, body_indent, _)| *body_indent == Some(indent))
                        .map(|(_, _, cls)| format!("{cls}::{fn_name}"))
                };
                if let Some(symbol) = symbol {
                    cases.push(SuiteCase {
                        framework: TestFramework::Pytest,
                        symbol,
                        path: file_path.to_path_buf(),
                        line: idx + 1,
                        scope_dir: scope_dir.to_path_buf(),
                        root: canonical_root.to_path_buf(),
                    });
                }
            }
        }
    }
    cases
}

struct PytestTracker {
    canonical_root: PathBuf,
    /// `step -> (scope_dir, node_id -> case_indices, dotted_title -> case_indices)`
    steps: Vec<(
        PathBuf,
        BTreeMap<String, Vec<usize>>,
        BTreeMap<String, Vec<usize>>,
    )>,
    active_failure: Option<(usize, Vec<usize>)>,
    /// Per-case map of parameter instance key (`""` or `"[param]"`) -> observed `State`,
    /// aggregated into `outcomes[i].state` with failure-first precedence.
    instances: Vec<BTreeMap<String, State>>,
    outcomes: Vec<Outcome>,
}

fn strip_pytest_progress_tail(line: &str) -> &str {
    if let Some(without_pct) = line.strip_suffix("%]")
        && let Some((head, tail)) = without_pct.rsplit_once('[')
        && !tail.is_empty()
        && tail.bytes().all(|b| b == b' ' || b.is_ascii_digit())
        && head.ends_with(char::is_whitespace)
    {
        return head.trim_end();
    }
    line
}

fn split_pytest_node_instance(full_node: &str) -> (&str, &str) {
    let trimmed = full_node.trim();
    match trimmed.find('[') {
        Some(pos) => (&trimmed[..pos], &trimmed[pos..]),
        None => (trimmed, ""),
    }
}

fn split_pytest_summary_rest(rest: &str) -> (&str, Option<&str>) {
    if rest.contains('[') {
        if let Some((before_close, after_close)) = rest.rsplit_once("] - ") {
            (&rest[..=before_close.len()], Some(after_close))
        } else {
            (rest, None)
        }
    } else {
        rest.split_once(" - ")
            .map_or((rest, None), |(n, d)| (n, Some(d)))
    }
}

impl PytestTracker {
    fn record_instance(&mut self, case_index: usize, param_key: &str, next_state: State) {
        let per_case = &mut self.instances[case_index];
        let entry = per_case
            .entry(param_key.to_owned())
            .or_insert(State::Queued);
        *entry = merge_state(*entry, next_state);
        self.outcomes[case_index].state =
            per_case.values().copied().fold(State::Queued, merge_state);
    }

    fn parse_location(&self, scope_dir: &Path, line: &str) -> Option<(PathBuf, usize, usize)> {
        let trimmed = line.trim();
        let (path_part, rest) = trimmed.split_once(".py:")?;
        if path_part.contains("..") || path_part.starts_with(['/', '\\']) {
            return None;
        }
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let line_no: usize = digits.parse().ok().filter(|&n| n > 0)?;
        let candidate = scope_dir.join(format!("{path_part}.py"));
        if candidate.starts_with(&self.canonical_root) {
            Some((candidate, line_no, 1))
        } else {
            None
        }
    }
}

impl SuiteStreamTracker for PytestTracker {
    fn observe_line(&mut self, step: usize, raw_line: &str) {
        let Some((_, by_node, by_title)) = self.steps.get(step) else {
            return;
        };
        let trimmed = strip_pytest_progress_tail(raw_line.trim());
        if trimmed.is_empty() {
            return;
        }

        // 1. Classic status row: `tests/test_auth.py::TestLogin::test_ok PASSED`
        // or short summary row: `FAILED tests/test_auth.py::TestLogin::test_bad - AssertionError`
        for status_word in ["PASSED", "FAILED", "SKIPPED", "ERROR", "XFAIL", "XPASS"] {
            if let Some(prefix) = trimmed.strip_suffix(status_word)
                && prefix.ends_with(char::is_whitespace)
            {
                let (node_key, param_key) = split_pytest_node_instance(prefix);
                if let Some(indices) = by_node.get(node_key).cloned() {
                    let next_state = match status_word {
                        "PASSED" | "XPASS" => State::Passed,
                        "FAILED" => State::Failed,
                        "ERROR" => State::Errored,
                        _ => State::Skipped,
                    };
                    for i in indices {
                        self.record_instance(i, param_key, next_state);
                    }
                    return;
                }
            }
            if let Some(rest) = trimmed.strip_prefix(status_word)
                && rest.starts_with(' ')
            {
                let rest = rest.trim_start();
                let (node_raw, detail_opt) = split_pytest_summary_rest(rest);
                let (node_key, param_key) = split_pytest_node_instance(node_raw);
                if let Some(indices) = by_node.get(node_key).cloned() {
                    let next_state = match status_word {
                        "PASSED" | "XPASS" => State::Passed,
                        "FAILED" => State::Failed,
                        "ERROR" => State::Errored,
                        _ => State::Skipped,
                    };
                    for i in indices {
                        self.record_instance(i, param_key, next_state);
                        if let Some(detail) = detail_opt {
                            append_bounded(&mut self.outcomes[i].message, detail);
                        }
                    }
                    return;
                }
            }
        }

        // 2. Pytest failure section header: `____ TestLogin.test_bad ____` or `____ test_ping ____`
        if trimmed.starts_with("___") && trimmed.ends_with("___") {
            let title = trimmed
                .trim_matches('_')
                .trim()
                .split('[')
                .next()
                .unwrap_or_default();
            self.active_failure = by_title.get(title).cloned().map(|ids| (step, ids));
            return;
        }
        if trimmed.starts_with("===") && trimmed.ends_with("===") {
            self.active_failure = None;
            return;
        }

        // 3. Traceback details inside an active failure block (never overwrite a sibling file's
        // passing case that happens to share the same unqualified function title).
        let Some((scope_dir, _, _)) = self.steps.get(step) else {
            return;
        };
        if let Some((active_step, ref indices)) = self.active_failure
            && active_step == step
        {
            let loc = self.parse_location(scope_dir, trimmed);
            for &i in indices {
                if matches!(self.outcomes[i].state, State::Passed | State::Skipped) {
                    continue;
                }
                if self.outcomes[i].location.is_none() && loc.is_some() {
                    self.outcomes[i].location.clone_from(&loc);
                }
                if trimmed.starts_with("E ") || loc.is_some() {
                    append_bounded(&mut self.outcomes[i].message, trimmed);
                }
            }
        }
    }

    fn finish_step(&mut self, step: usize, exit_success: bool) {
        self.active_failure = None;
        let Some((_, by_node, _)) = self.steps.get(step) else {
            return;
        };
        for &i in by_node.values().flatten() {
            if matches!(self.outcomes[i].state, State::Queued | State::Running) {
                self.outcomes[i].state = if exit_success {
                    State::Skipped
                } else {
                    State::Errored
                };
            }
        }
    }

    fn results(&self) -> &[Outcome] {
        &self.outcomes
    }
}

impl TestAdapter for PytestAdapter {
    fn framework(&self) -> TestFramework {
        TestFramework::Pytest
    }

    fn discover_workspace(&self, root: &Path) -> Result<Vec<SuiteCase>, String> {
        let canonical_root = canonical_workspace_root(root)?;
        let files = walk_regular_files(&canonical_root, |_, name| {
            (name.starts_with("test_") && name.ends_with(".py")) || name.ends_with("_test.py")
        })?;
        let mut cases = Vec::new();
        for file in files {
            let scope_dir = nearest_python_scope_dir(&canonical_root, &file);
            let Ok(source) = fs::read_to_string(&file) else {
                continue;
            };
            for case in discover_pytest_source(&canonical_root, &scope_dir, &file, &source) {
                cases.push(case);
                if cases.len() >= MAX_DISCOVERED_CASES {
                    return Ok(cases);
                }
            }
        }
        Ok(cases)
    }

    fn plan_and_track(
        &self,
        root: &Path,
        cases: &[SuiteCase],
    ) -> Result<(Plan, Box<dyn SuiteStreamTracker>), String> {
        if cases.is_empty() {
            return Err("Select a Python test to run".into());
        }
        let canonical_root = canonical_workspace_root(root)?;
        #[allow(clippy::type_complexity)]
        let mut batches: Vec<(
            PathBuf,
            BTreeMap<String, Vec<usize>>,
            BTreeMap<String, Vec<usize>>,
            usize,
        )> = Vec::new();

        for (idx, case) in cases.iter().enumerate() {
            if case.framework != TestFramework::Pytest
                || case.root != canonical_root
                || !is_valid_pytest_symbol(&case.symbol)
            {
                return Err("Invalid or stale Pytest selection. Refresh tests.".into());
            }
            let canon_file = dunce::canonicalize(&case.path)
                .map_err(|_| "Stale Python test file. Refresh tests.".to_owned())?;
            let canon_scope = dunce::canonicalize(&case.scope_dir)
                .map_err(|_| "Stale Python project root. Refresh tests.".to_owned())?;
            if !canon_file.starts_with(&canonical_root)
                || !canon_scope.starts_with(&canonical_root)
                || !canon_file.starts_with(&canon_scope)
            {
                return Err("Python test is outside the workspace".into());
            }
            let rel_file = rel_forward_slash(&canon_scope, &canon_file)?;
            let node_id = format!("{rel_file}::{}", case.symbol);
            let title_key = case.symbol.replace("::", ".");
            let add_units = node_id.len() + 1;

            let pos = batches
                .iter()
                .position(|(s, _, _, used)| s == &canon_scope && used + add_units <= MAX_ARG_UNITS);
            let slot = match pos {
                Some(s) => s,
                None => {
                    batches.push((canon_scope, BTreeMap::new(), BTreeMap::new(), 0));
                    batches.len() - 1
                }
            };
            let batch = &mut batches[slot];
            let entry = batch.1.entry(node_id).or_default();
            let is_new = entry.is_empty();
            entry.push(idx);
            if is_new {
                batch.3 += add_units;
            }
            batch.2.entry(title_key).or_default().push(idx);
        }

        let mut plan_steps = Vec::with_capacity(batches.len());
        let mut tracker_steps = Vec::with_capacity(batches.len());
        for (scope_dir, by_node, by_title, _) in batches {
            let mut args: Vec<String> = [
                "--color=no",
                "--tb=short",
                "-v",
                "-r",
                "fE",
                "-o",
                "console_output_style=classic",
                "--",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            args.extend(by_node.keys().cloned());
            plan_steps.push(Step {
                label: "pytest".into(),
                program: PathBuf::from("pytest"),
                args,
                cwd: scope_dir.clone(),
                env: BTreeMap::new(),
                matchers: Vec::new(),
                background: None,
            });
            tracker_steps.push((scope_dir, by_node, by_title));
        }

        let tracker = PytestTracker {
            canonical_root,
            steps: tracker_steps,
            active_failure: None,
            instances: vec![BTreeMap::new(); cases.len()],
            outcomes: vec![
                Outcome {
                    state: State::Queued,
                    location: None,
                    message: String::new(),
                };
                cases.len()
            ],
        };
        Ok((
            Plan {
                label: "Run Pytest".into(),
                steps: plan_steps,
            },
            Box::new(tracker),
        ))
    }
}

// ============================================================================
// JavaScript / TypeScript (`vitest`) Adapter
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
pub struct VitestAdapter;

const VITEST_CONFIG_NAMES: &[&str] = &[
    "vitest.config.ts",
    "vitest.config.mts",
    "vitest.config.cts",
    "vitest.config.js",
    "vitest.config.mjs",
    "vitest.config.cjs",
];

fn is_vitest_test_filename(name: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        ".test.ts",
        ".test.tsx",
        ".test.js",
        ".test.jsx",
        ".test.mts",
        ".test.cts",
        ".test.mjs",
        ".test.cjs",
        ".spec.ts",
        ".spec.tsx",
        ".spec.js",
        ".spec.jsx",
        ".spec.mts",
        ".spec.cts",
        ".spec.mjs",
        ".spec.cjs",
    ];
    SUFFIXES.iter().any(|s| name.ends_with(s))
}

fn nearest_vitest_scope_dir(canonical_root: &Path, file: &Path) -> Option<PathBuf> {
    let mut cur = file.parent()?;
    while cur.starts_with(canonical_root) {
        if cur.join("package.json").is_file()
            || VITEST_CONFIG_NAMES
                .iter()
                .any(|cfg| cur.join(cfg).is_file())
        {
            return Some(cur.to_path_buf());
        }
        if cur == canonical_root {
            break;
        }
        cur = cur.parent()?;
    }
    None
}

fn is_valid_vitest_symbol(symbol: &str) -> bool {
    !symbol.trim().is_empty() && symbol.len() <= 512 && !symbol.chars().any(char::is_control)
}

#[derive(Clone, Debug)]
enum JsTok {
    Ident(String, usize),
    Str(String),
    TemplateExpr,
    Punct(char),
}

fn is_js_ident_start(ch: char) -> bool {
    ch == '_' || ch == '$' || ch.is_alphabetic()
}

fn is_js_ident_continue(ch: char) -> bool {
    ch == '_' || ch == '$' || ch.is_alphanumeric()
}

fn prev_allows_regex(prev: Option<&JsTok>) -> bool {
    match prev {
        None | Some(JsTok::TemplateExpr) => true,
        Some(JsTok::Punct(ch)) => matches!(
            ch,
            '(' | ','
                | '='
                | ':'
                | '['
                | '!'
                | '&'
                | '|'
                | '?'
                | '{'
                | '}'
                | ';'
                | '+'
                | '-'
                | '*'
                | '%'
                | '^'
                | '~'
                | '<'
                | '>'
        ),
        Some(JsTok::Ident(kw, _)) => matches!(
            kw.as_str(),
            "return"
                | "throw"
                | "case"
                | "typeof"
                | "void"
                | "delete"
                | "in"
                | "of"
                | "instanceof"
                | "yield"
                | "await"
        ),
        Some(JsTok::Str(_)) => false,
    }
}

fn unescape_js_char(ch: char) -> char {
    match ch {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        other => other,
    }
}

/// Lex JS/TS source into identifier, static-string, and punctuation tokens with
/// 1-based line numbers while skipping comments, regex literals, and interpolated
/// template literals (`${...}` brace-balanced).
fn lex_js_tokens(source: &str) -> Vec<JsTok> {
    let mut tokens = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut line = 1usize;
    // Stack of brace depths active inside `${ ... }` template interpolations.
    let mut tpl_stack: Vec<usize> = Vec::new();

    let resume_template = |src: &str,
                           mut pos: usize,
                           ln: &mut usize,
                           stack: &mut Vec<usize>,
                           out: &mut Vec<JsTok>| {
        let b = src.as_bytes();
        while pos < b.len() {
            if b[pos] == b'\\' {
                if pos + 1 < b.len() && b[pos + 1] == b'\n' {
                    *ln += 1;
                }
                pos = (pos + 2).min(b.len());
            } else if b[pos] == b'`' {
                pos += 1;
                out.push(JsTok::TemplateExpr);
                return pos;
            } else if b[pos] == b'$' && b.get(pos + 1) == Some(&b'{') {
                stack.push(0);
                return pos + 2;
            } else {
                if b[pos] == b'\n' {
                    *ln += 1;
                }
                let ch = src[pos..].chars().next().unwrap();
                pos += ch.len_utf8();
            }
        }
        pos
    };

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'/' && prev_allows_regex(tokens.last()) {
            let mut j = i + 1;
            let mut in_class = false;
            let mut closed = false;
            while j < bytes.len() && bytes[j] != b'\n' {
                if bytes[j] == b'\\' {
                    j = (j + 2).min(bytes.len());
                    continue;
                }
                if bytes[j] == b'[' {
                    in_class = true;
                } else if bytes[j] == b']' {
                    in_class = false;
                } else if bytes[j] == b'/' && !in_class {
                    closed = true;
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                        j += 1;
                    }
                    break;
                }
                let ch = source[j..].chars().next().unwrap();
                j += ch.len_utf8();
            }
            if closed {
                tokens.push(JsTok::TemplateExpr);
                i = j;
                continue;
            }
        }
        if b == b'\'' || b == b'"' {
            let quote = b;
            i += 1;
            let mut val = String::new();
            while i < bytes.len() && bytes[i] != quote && bytes[i] != b'\n' {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i < bytes.len() {
                        let ch = source[i..].chars().next().unwrap();
                        if ch == '\n' {
                            line += 1;
                        } else {
                            val.push(unescape_js_char(ch));
                        }
                        i += ch.len_utf8();
                    }
                } else {
                    let ch = source[i..].chars().next().unwrap();
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            if i < bytes.len() && bytes[i] == quote {
                i += 1;
            }
            tokens.push(JsTok::Str(val));
            continue;
        }
        if b == b'`' {
            i += 1;
            let mut val = String::new();
            let mut plain = true;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i < bytes.len() {
                        let ch = source[i..].chars().next().unwrap();
                        if ch == '\n' {
                            line += 1;
                        } else {
                            val.push(unescape_js_char(ch));
                        }
                        i += ch.len_utf8();
                    }
                } else if bytes[i] == b'`' {
                    i += 1;
                    break;
                } else if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
                    plain = false;
                    tpl_stack.push(0);
                    i += 2;
                    break;
                } else {
                    let ch = source[i..].chars().next().unwrap();
                    if ch == '\n' {
                        line += 1;
                    }
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            if plain {
                tokens.push(JsTok::Str(val));
            } else {
                tokens.push(JsTok::TemplateExpr);
            }
            continue;
        }
        if b == b'{' {
            if let Some(depth) = tpl_stack.last_mut() {
                *depth += 1;
            }
            tokens.push(JsTok::Punct('{'));
            i += 1;
            continue;
        }
        if b == b'}' {
            if let Some(depth) = tpl_stack.last_mut() {
                if *depth == 0 {
                    tpl_stack.pop();
                    i = resume_template(source, i + 1, &mut line, &mut tpl_stack, &mut tokens);
                    continue;
                }
                *depth -= 1;
            }
            tokens.push(JsTok::Punct('}'));
            i += 1;
            continue;
        }
        let ch = source[i..].chars().next().unwrap();
        if is_js_ident_start(ch) {
            let start = i;
            let start_line = line;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = source[i..].chars().next().unwrap();
                if is_js_ident_continue(c) {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            tokens.push(JsTok::Ident(source[start..i].to_owned(), start_line));
        } else {
            tokens.push(JsTok::Punct(ch));
            i += ch.len_utf8();
        }
    }
    tokens
}

fn skip_balanced_parens(tokens: &[JsTok], mut idx: usize) -> Option<usize> {
    if !matches!(tokens.get(idx), Some(JsTok::Punct('('))) {
        return None;
    }
    let mut depth = 0usize;
    while idx < tokens.len() {
        match tokens[idx] {
            JsTok::Punct('(') => depth += 1,
            JsTok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx + 1);
                }
            }
            _ => {}
        }
        idx += 1;
    }
    None
}

const VITEST_MODIFIERS: &[&str] = &[
    "only",
    "skip",
    "todo",
    "concurrent",
    "sequential",
    "shuffle",
    "fails",
    "each",
];

pub fn discover_vitest_source(
    canonical_root: &Path,
    scope_dir: &Path,
    file_path: &Path,
    source: &str,
) -> Vec<SuiteCase> {
    let tokens = lex_js_tokens(source);
    let mut cases = Vec::new();
    let mut brace_depth = 0usize;
    let mut active_suites: Vec<(usize, String)> = Vec::new();
    // `(paren_depth_at_call, suite_title)` waiting for callback `{`.
    let mut pending_suite: Option<(usize, String)> = None;
    let mut paren_depth = 0usize;

    let mut i = 0usize;
    while i < tokens.len() {
        match &tokens[i] {
            JsTok::Punct('(') => {
                paren_depth += 1;
                i += 1;
                continue;
            }
            JsTok::Punct(')') => {
                paren_depth = paren_depth.saturating_sub(1);
                if let Some((call_paren, _)) = &pending_suite
                    && paren_depth < *call_paren
                {
                    pending_suite = None;
                }
                i += 1;
                continue;
            }
            JsTok::Punct('{') => {
                brace_depth += 1;
                if let Some((_, title)) = pending_suite.take() {
                    active_suites.push((brace_depth, title));
                }
                i += 1;
                continue;
            }
            JsTok::Punct('}') => {
                while active_suites
                    .last()
                    .is_some_and(|(enter_depth, _)| *enter_depth == brace_depth)
                {
                    active_suites.pop();
                }
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }

        // Reject member calls such as `myRegex.test("input")` (`i > 0` preceded by `.`).
        let preceded_by_dot = i > 0 && matches!(tokens[i - 1], JsTok::Punct('.'));
        let JsTok::Ident(root_name, decl_line) = &tokens[i] else {
            i += 1;
            continue;
        };
        let is_suite = matches!(root_name.as_str(), "describe" | "suite");
        let is_test = matches!(root_name.as_str(), "it" | "test");
        if preceded_by_dot || (!is_suite && !is_test) {
            i += 1;
            continue;
        }

        // Walk optional Vitest modifier chain (`.only`, `.concurrent`, `.each(...)`, etc.).
        let mut cursor = i + 1;
        let mut valid_chain = true;
        while matches!(tokens.get(cursor), Some(JsTok::Punct('.'))) {
            let Some(JsTok::Ident(mod_name, _)) = tokens.get(cursor + 1) else {
                valid_chain = false;
                break;
            };
            if !VITEST_MODIFIERS.contains(&mod_name.as_str()) {
                valid_chain = false;
                break;
            }
            cursor += 2;
            if mod_name == "each" {
                if matches!(tokens.get(cursor), Some(JsTok::Punct('('))) {
                    let Some(after_each) = skip_balanced_parens(&tokens, cursor) else {
                        valid_chain = false;
                        break;
                    };
                    cursor = after_each;
                } else if matches!(
                    tokens.get(cursor),
                    Some(JsTok::Str(_) | JsTok::TemplateExpr)
                ) {
                    cursor += 1;
                }
            }
        }

        if valid_chain
            && matches!(tokens.get(cursor), Some(JsTok::Punct('(')))
            && let Some(JsTok::Str(raw_title)) = tokens.get(cursor + 1)
        {
            let clean_title = raw_title.trim();
            if is_valid_vitest_symbol(clean_title) {
                if is_suite {
                    paren_depth += 1;
                    pending_suite = Some((paren_depth, clean_title.to_owned()));
                    i = cursor + 2;
                    continue;
                }
                let mut parts: Vec<&str> = active_suites.iter().map(|(_, s)| s.as_str()).collect();
                parts.push(clean_title);
                let symbol = parts.join(" > ");
                if is_valid_vitest_symbol(&symbol) {
                    cases.push(SuiteCase {
                        framework: TestFramework::Vitest,
                        symbol,
                        path: file_path.to_path_buf(),
                        line: *decl_line,
                        scope_dir: scope_dir.to_path_buf(),
                        root: canonical_root.to_path_buf(),
                    });
                }
            }
        }
        i += 1;
    }
    cases
}

/// Convert a Vitest test symbol (possibly containing `it.each` printf/object placeholders
/// such as `%i`, `%s`, `%d`, `%f`, `%j`, `%o`, `%p`, `%#`, `%%`, or `$prop`) into an
/// unanchored regex fragment safe for `--testNamePattern` and result matching.
fn vitest_symbol_pattern(symbol: &str, separator: &str) -> String {
    let mut out = String::new();
    let segments: Vec<&str> = symbol.split(" > ").collect();
    for (seg_idx, seg) in segments.iter().enumerate() {
        if seg_idx > 0 {
            out.push_str(&regex::escape(separator));
        }
        let chars: Vec<char> = seg.chars().collect();
        let mut k = 0usize;
        while k < chars.len() {
            if chars[k] == '%' && k + 1 < chars.len() {
                match chars[k + 1] {
                    '%' => {
                        out.push('%');
                        k += 2;
                        continue;
                    }
                    's' | 'd' | 'i' | 'f' | 'j' | 'o' | 'p' | '#' | '$' => {
                        out.push_str(".+?");
                        k += 2;
                        continue;
                    }
                    _ => {}
                }
            } else if chars[k] == '$'
                && chars
                    .get(k + 1)
                    .is_some_and(|&c| c == '_' || c.is_ascii_alphabetic())
            {
                k += 2;
                while chars
                    .get(k)
                    .is_some_and(|&c| c == '_' || c == '.' || c.is_ascii_alphanumeric())
                {
                    k += 1;
                }
                out.push_str(".+?");
                continue;
            }
            let mut ch_buf = [0u8; 4];
            out.push_str(&regex::escape(chars[k].encode_utf8(&mut ch_buf)));
            k += 1;
        }
    }
    out
}

struct VitestMatcher {
    case_index: usize,
    exact_symbol: String,
    pattern: regex::Regex,
}

struct VitestStep {
    scope_dir: PathBuf,
    files: BTreeMap<PathBuf, Vec<VitestMatcher>>,
    buffer: String,
    parsed: bool,
}

struct VitestTracker {
    canonical_root: PathBuf,
    steps: Vec<VitestStep>,
    instances: Vec<BTreeMap<String, State>>,
    outcomes: Vec<Outcome>,
}

const MAX_VITEST_JSON_BUFFER: usize = 16 * 1024 * 1024;

impl VitestTracker {
    fn record_instance(&mut self, case_index: usize, instance_key: &str, next: State) {
        let map = &mut self.instances[case_index];
        let slot = map.entry(instance_key.to_owned()).or_insert(State::Queued);
        *slot = merge_state(*slot, next);
        self.outcomes[case_index].state = map.values().copied().fold(State::Queued, merge_state);
    }

    fn resolve_result_file(&self, scope_dir: &Path, raw_name: &str) -> Option<PathBuf> {
        let p = Path::new(raw_name.trim());
        let candidate = if p.is_absolute() {
            p.to_path_buf()
        } else {
            scope_dir.join(p)
        };
        let canon = dunce::canonicalize(candidate).ok()?;
        canon.starts_with(&self.canonical_root).then_some(canon)
    }

    fn extract_failure_location(
        &self,
        scope_dir: &Path,
        msg: &str,
    ) -> Option<(PathBuf, usize, usize)> {
        for raw_line in msg.lines() {
            let trimmed = raw_line.trim();
            let Some(after_at) = trimmed.strip_prefix("at ") else {
                continue;
            };
            let target = after_at
                .rsplit_once('(')
                .and_then(|(_, inside)| inside.strip_suffix(')'))
                .unwrap_or(after_at)
                .trim();
            // Parse trailing `:line:col` without breaking on Windows `C:\...` drive prefix.
            let Some((before_col, col_str)) = target.rsplit_once(':') else {
                continue;
            };
            let Some((file_str, line_str)) = before_col.rsplit_once(':') else {
                continue;
            };
            let Ok(line_no) = line_str.parse::<usize>() else {
                continue;
            };
            let Ok(col_no) = col_str.parse::<usize>() else {
                continue;
            };
            if line_no == 0 {
                continue;
            }
            if let Some(canon) = self.resolve_result_file(scope_dir, file_str) {
                return Some((canon, line_no, col_no.max(1)));
            }
        }
        None
    }

    fn try_parse_step_json(&mut self, step: usize) -> bool {
        let Some(step_state) = self.steps.get(step) else {
            return false;
        };
        if step_state.parsed {
            return true;
        }
        let buf = &step_state.buffer;
        let mut search_from = 0usize;
        let mut parsed_val = None;
        while let Some(rel_open) = buf[search_from..].find('{') {
            let pos = search_from + rel_open;
            if let Ok(v) = serde_json::from_str::<Value>(&buf[pos..])
                && v.get("testResults").and_then(Value::as_array).is_some()
            {
                parsed_val = Some(v);
                break;
            }
            search_from = pos + 1;
        }
        let Some(doc) = parsed_val else {
            return false;
        };

        let scope_dir = self.steps[step].scope_dir.clone();
        let mut updates: Vec<(
            usize,
            String,
            State,
            Option<(PathBuf, usize, usize)>,
            Vec<String>,
        )> = Vec::new();

        if let Some(test_results) = doc["testResults"].as_array() {
            for suite in test_results {
                let Some(raw_file) = suite["name"].as_str() else {
                    continue;
                };
                let Some(canon_file) = self.resolve_result_file(&scope_dir, raw_file) else {
                    continue;
                };
                let Some(matchers) = self.steps[step].files.get(&canon_file) else {
                    continue;
                };
                if let Some(assertions) = suite["assertionResults"].as_array() {
                    for (ord, item) in assertions.iter().enumerate() {
                        let title = item["title"].as_str().unwrap_or_default().trim();
                        if title.is_empty() {
                            continue;
                        }
                        let mut parts: Vec<&str> = item["ancestorTitles"]
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        parts.push(title);
                        let full_symbol = parts.join(" > ");

                        let next_state = match item["status"].as_str().unwrap_or_default() {
                            "passed" => State::Passed,
                            "failed" => State::Failed,
                            "skipped" | "pending" | "todo" | "disabled" => State::Skipped,
                            _ => continue,
                        };
                        let failures: Vec<String> = item["failureMessages"]
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let loc = failures
                            .iter()
                            .find_map(|m| self.extract_failure_location(&scope_dir, m));

                        let matched_indices: Vec<usize> = {
                            let exact: Vec<usize> = matchers
                                .iter()
                                .filter(|m| m.exact_symbol == full_symbol)
                                .map(|m| m.case_index)
                                .collect();
                            if !exact.is_empty() {
                                exact
                            } else {
                                matchers
                                    .iter()
                                    .filter(|m| m.pattern.is_match(&full_symbol))
                                    .map(|m| m.case_index)
                                    .collect()
                            }
                        };
                        let instance_key = format!("{ord}:{full_symbol}");
                        for idx in matched_indices {
                            updates.push((
                                idx,
                                instance_key.clone(),
                                next_state,
                                loc.clone(),
                                failures.clone(),
                            ));
                        }
                    }
                } else if suite["status"].as_str() == Some("failed") {
                    let msg = suite["message"].as_str().unwrap_or("Vitest suite failed");
                    let indices: Vec<usize> = matchers.iter().map(|m| m.case_index).collect();
                    for idx in indices {
                        updates.push((
                            idx,
                            "__suite__".into(),
                            State::Errored,
                            self.extract_failure_location(&scope_dir, msg),
                            vec![msg.to_owned()],
                        ));
                    }
                }
            }
        }

        for (idx, instance_key, next_state, loc, msgs) in updates {
            self.record_instance(idx, &instance_key, next_state);
            if matches!(next_state, State::Failed | State::Errored) {
                if self.outcomes[idx].location.is_none() && loc.is_some() {
                    self.outcomes[idx].location = loc;
                }
                for m in msgs {
                    for line in m.lines() {
                        append_bounded(&mut self.outcomes[idx].message, line);
                    }
                }
            }
        }
        self.steps[step].parsed = true;
        self.steps[step].buffer.clear();
        true
    }
}

impl SuiteStreamTracker for VitestTracker {
    fn observe_line(&mut self, step: usize, line: &str) {
        let Some(step_state) = self.steps.get_mut(step) else {
            return;
        };
        if step_state.parsed || step_state.buffer.len() >= MAX_VITEST_JSON_BUFFER {
            return;
        }
        let clean = line.trim_end_matches(['\r', '\n']);
        let remaining = MAX_VITEST_JSON_BUFFER.saturating_sub(step_state.buffer.len() + 1);
        if remaining == 0 {
            return;
        }
        if !step_state.buffer.is_empty() {
            step_state.buffer.push('\n');
        }
        let end = clean.floor_char_boundary(remaining);
        step_state.buffer.push_str(&clean[..end]);
        if clean.trim_end().ends_with('}') && step_state.buffer.contains("\"testResults\"") {
            let _ = self.try_parse_step_json(step);
        }
    }

    fn finish_step(&mut self, step: usize, exit_success: bool) {
        let _ = self.try_parse_step_json(step);
        let Some(step_state) = self.steps.get(step) else {
            return;
        };
        let all_indices: Vec<usize> = step_state
            .files
            .values()
            .flatten()
            .map(|m| m.case_index)
            .collect();
        for idx in all_indices {
            if matches!(self.outcomes[idx].state, State::Queued | State::Running) {
                self.outcomes[idx].state = if exit_success {
                    State::Skipped
                } else {
                    State::Errored
                };
            }
        }
    }

    fn results(&self) -> &[Outcome] {
        &self.outcomes
    }
}

impl TestAdapter for VitestAdapter {
    fn framework(&self) -> TestFramework {
        TestFramework::Vitest
    }

    fn discover_workspace(&self, root: &Path) -> Result<Vec<SuiteCase>, String> {
        let canonical_root = canonical_workspace_root(root)?;
        let files = walk_regular_files(&canonical_root, |_, name| is_vitest_test_filename(name))?;
        let mut cases = Vec::new();
        for file in files {
            let Some(scope_dir) = nearest_vitest_scope_dir(&canonical_root, &file) else {
                continue;
            };
            let Ok(source) = fs::read_to_string(&file) else {
                continue;
            };
            for case in discover_vitest_source(&canonical_root, &scope_dir, &file, &source) {
                cases.push(case);
                if cases.len() >= MAX_DISCOVERED_CASES {
                    return Ok(cases);
                }
            }
        }
        Ok(cases)
    }

    fn plan_and_track(
        &self,
        root: &Path,
        cases: &[SuiteCase],
    ) -> Result<(Plan, Box<dyn SuiteStreamTracker>), String> {
        if cases.is_empty() {
            return Err("Select a Vitest test to run".into());
        }
        let canonical_root = canonical_workspace_root(root)?;
        // Each CLI pattern applies to every selected file. Keep unrelated selections
        // in separate invocations so a title in one file cannot select tests in another.
        struct Batch {
            scope: PathBuf,
            file: PathBuf,
            filter: String,
            matchers: Vec<VitestMatcher>,
            patterns: Vec<String>,
            used: usize,
        }
        let mut batches: Vec<Batch> = Vec::new();

        for (idx, case) in cases.iter().enumerate() {
            if case.framework != TestFramework::Vitest
                || case.root != canonical_root
                || !is_valid_vitest_symbol(&case.symbol)
            {
                return Err("Invalid or stale Vitest selection. Refresh tests.".into());
            }
            let canon_file = dunce::canonicalize(&case.path)
                .map_err(|_| "Stale Vitest file. Refresh tests.".to_owned())?;
            let canon_scope = dunce::canonicalize(&case.scope_dir)
                .map_err(|_| "Stale Vitest project root. Refresh tests.".to_owned())?;
            if !canon_file.starts_with(&canonical_root)
                || !canon_scope.starts_with(&canonical_root)
                || !canon_file.starts_with(&canon_scope)
                || !is_vitest_test_filename(
                    canon_file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default(),
                )
            {
                return Err("Vitest file is outside the workspace".into());
            }
            let rel_file = rel_forward_slash(&canon_scope, &canon_file)?;
            // Vitest concatenates `ancestorTitles` + `title` with `" "` in `--testNamePattern`,
            // whereas our display/matcher symbol joins with `" > "`.
            let cli_frag = vitest_symbol_pattern(&case.symbol, " ");
            let match_regex =
                regex::Regex::new(&format!("^{}$", vitest_symbol_pattern(&case.symbol, " > ")))
                    .map_err(|e| format!("Invalid Vitest pattern: {e}"))?;
            let units = cli_frag.len() + 1;
            let filter = format!("./{rel_file}");
            if filter.len() + units > MAX_ARG_UNITS {
                return Err("Vitest selection exceeds the command length limit".into());
            }
            let pos = batches
                .iter()
                .position(|b| {
                    b.scope == canon_scope
                        && b.file == canon_file
                        && b.used + units <= MAX_ARG_UNITS
                })
                .unwrap_or_else(|| {
                    batches.push(Batch {
                        scope: canon_scope,
                        file: canon_file,
                        used: filter.len(),
                        filter,
                        matchers: Vec::new(),
                        patterns: Vec::new(),
                    });
                    batches.len() - 1
                });
            let batch = &mut batches[pos];
            if !batch.patterns.contains(&cli_frag) {
                batch.used += units;
                batch.patterns.push(cli_frag);
            }
            batch.matchers.push(VitestMatcher {
                case_index: idx,
                exact_symbol: case.symbol.clone(),
                pattern: match_regex,
            });
        }

        let npx_prog = if cfg!(windows) { "npx.cmd" } else { "npx" };
        let mut plan_steps = Vec::with_capacity(batches.len());
        let mut tracker_steps = Vec::with_capacity(batches.len());
        for Batch {
            scope: scope_dir,
            file,
            filter,
            matchers,
            patterns: cli_frags,
            ..
        } in batches
        {
            let name_pattern = format!("^({})$", cli_frags.join("|"));
            let args = vec![
                "--no-install".into(),
                "vitest".into(),
                "run".into(),
                "--reporter=json".into(),
                "--testNamePattern".into(),
                name_pattern,
                // Vitest ignores file filters after "--". The explicit relative prefix
                // keeps the validated file argument distinct from options.
                filter,
            ];
            plan_steps.push(Step {
                label: "vitest".into(),
                program: PathBuf::from(npx_prog),
                args,
                cwd: scope_dir.clone(),
                env: BTreeMap::new(),
                matchers: Vec::new(),
                background: None,
            });
            tracker_steps.push(VitestStep {
                scope_dir,
                files: BTreeMap::from([(file, matchers)]),
                buffer: String::new(),
                parsed: false,
            });
        }

        let tracker = VitestTracker {
            canonical_root,
            steps: tracker_steps,
            instances: vec![BTreeMap::new(); cases.len()],
            outcomes: vec![
                Outcome {
                    state: State::Queued,
                    location: None,
                    message: String::new(),
                };
                cases.len()
            ],
        };
        Ok((
            Plan {
                label: "Run Vitest".into(),
                steps: plan_steps,
            },
            Box::new(tracker),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_adapter_discovers_tests_ignoring_comments_raw_strings_and_methods_and_tracks_json_stream()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        fs::write(root.join("go.mod"), "module example.com/svc\n\ngo 1.23\n").unwrap();
        let pkg = root.join("auth");
        fs::create_dir_all(&pkg).unwrap();
        let test_file = pkg.join("token_test.go");
        fs::write(
            &test_file,
            r#"package auth

// func TestCommentedOut(t *testing.T) {}
/*
func TestBlockComment(t *testing.T) {}
*/
const sample = `
func TestInsideRawString(t *testing.T) {}
`

func TestMain(m *testing.M) {}
func TestlowercaseIgnored(t *testing.T) {}
func (s *Suite) TestReceiverIgnored(t *testing.T) {}

func TestVerifyToken(t *testing.T) {}
func FuzzDecodeClaims(f *testing.F) {}
func Example() {}
"#,
        )
        .unwrap();

        let discovered = GoTestAdapter.discover_workspace(&root).unwrap();
        let names: Vec<(&str, usize)> = discovered
            .iter()
            .map(|c| (c.symbol.as_str(), c.line))
            .collect();
        assert_eq!(
            names,
            [
                ("TestVerifyToken", 15),
                ("FuzzDecodeClaims", 16),
                ("Example", 17),
            ]
        );

        let (plan, mut tracker) = GoTestAdapter.plan_and_track(&root, &discovered).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].cwd, root);
        assert_eq!(
            plan.steps[0].args,
            [
                "test",
                "-json",
                "-count=1",
                "-run",
                "^(Example|FuzzDecodeClaims|TestVerifyToken)$",
                "./auth"
            ]
        );

        // Stream `go test -json` events including a failing subtest.
        for event in [
            r#"{"Action":"run","Package":"example.com/svc/auth","Test":"TestVerifyToken"}"#,
            r#"{"Action":"run","Package":"example.com/svc/auth","Test":"TestVerifyToken/expired"}"#,
            r#"{"Action":"output","Package":"example.com/svc/auth","Test":"TestVerifyToken/expired","Output":"    token_test.go:42: token expired\n"}"#,
            r#"{"Action":"fail","Package":"example.com/svc/auth","Test":"TestVerifyToken/expired"}"#,
            r#"{"Action":"fail","Package":"example.com/svc/auth","Test":"TestVerifyToken"}"#,
            r#"{"Action":"run","Package":"example.com/svc/auth","Test":"FuzzDecodeClaims"}"#,
            r#"{"Action":"pass","Package":"example.com/svc/auth","Test":"FuzzDecodeClaims"}"#,
            r#"{"Action":"run","Package":"example.com/svc/auth","Test":"Example"}"#,
            r#"{"Action":"skip","Package":"example.com/svc/auth","Test":"Example"}"#,
        ] {
            tracker.observe_line(0, event);
        }
        tracker.finish_step(0, false);

        let res = tracker.results();
        assert_eq!(res[0].state, State::Failed);
        assert_eq!(res[0].location, Some((test_file.clone(), 42, 1)));
        assert!(res[0].message.contains("token expired"));
        assert_eq!(res[1].state, State::Passed);
        assert_eq!(res[2].state, State::Skipped);

        // Flag-injection or tampered symbol is rejected before building a command.
        let mut malicious = discovered[0].clone();
        malicious.symbol = "-exec=sh".into();
        assert!(GoTestAdapter.plan_and_track(&root, &[malicious]).is_err());
    }

    #[test]
    fn pytest_adapter_discovers_classes_and_async_defs_blocks_flag_injection_and_parses_tracebacks()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        fs::write(root.join("pyproject.toml"), "[tool.pytest.ini_options]\n").unwrap();
        let tests_dir = root.join("tests");
        fs::create_dir_all(&tests_dir).unwrap();
        let py_file = tests_dir.join("test_session.py");
        fs::write(
            &py_file,
            r#""""
def test_inside_docstring():
    pass
"""

# def test_commented(): pass

async def test_healthcheck():
    assert True

class TestSessionAuth:
    def helper(self):
        return 1

    def test_rejects_bad_hmac(self):
        assert 401 == 200
"#,
        )
        .unwrap();

        let poly = discover_polyglot(&root).unwrap();
        let symbols: Vec<(&str, usize)> =
            poly.iter().map(|c| (c.symbol.as_str(), c.line)).collect();
        assert_eq!(
            symbols,
            [
                ("test_healthcheck", 8),
                ("TestSessionAuth::test_rejects_bad_hmac", 15),
            ]
        );

        let (plan, mut tracker) = PytestAdapter.plan_and_track(&root, &poly).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert!(plan.steps[0].args.contains(&"--".to_owned()));
        let sep = plan.steps[0].args.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &plan.steps[0].args[sep + 1..],
            [
                "tests/test_session.py::TestSessionAuth::test_rejects_bad_hmac",
                "tests/test_session.py::test_healthcheck",
            ]
        );

        for line in [
            "tests/test_session.py::test_healthcheck PASSED",
            "tests/test_session.py::TestSessionAuth::test_rejects_bad_hmac FAILED",
            "==================== FAILURES ====================",
            "____ TestSessionAuth.test_rejects_bad_hmac ____",
            "tests/test_session.py:16: in test_rejects_bad_hmac",
            "E   assert 401 == 200",
            "============ short test summary info =============",
        ] {
            tracker.observe_line(0, line);
        }
        tracker.finish_step(0, false);

        let res = tracker.results();
        assert_eq!(res[0].state, State::Passed);
        assert_eq!(res[1].state, State::Failed);
        assert_eq!(res[1].location, Some((py_file, 16, 1)));
        assert!(res[1].message.contains("assert 401 == 200"));

        // Forged symbol with flags or path traversal cannot pass validation.
        let mut bad = poly[0].clone();
        bad.symbol = "--rootdir=/etc".into();
        assert!(PytestAdapter.plan_and_track(&root, &[bad]).is_err());
    }

    #[test]
    fn parametrized_pytest_records_instances_and_aggregates_failure_first() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let py_file = root.join("test_a.py");
        fs::write(
            &py_file,
            "def test_a():\n    pass\n\ndef test_b():\n    pass\n",
        )
        .unwrap();

        let cases = PytestAdapter.discover_workspace(&root).unwrap();
        assert_eq!(cases.len(), 2);
        let (_, mut tracker) = PytestAdapter.plan_and_track(&root, &cases).unwrap();

        // `test_a[1]` fails first, then `test_a[2]` passes (and with `[ 66%]` progress tail):
        // overall `test_a` must stay `State::Failed` and retain traceback details from `test_a[1]`.
        tracker.observe_line(0, "test_a.py::test_a[1] FAILED");
        tracker.observe_line(
            0,
            "test_a.py::test_a[2] PASSED                       [ 66%]",
        );
        // `test_b[skip]` is skipped, `test_b[ok]` passes -> overall `test_b` is `State::Passed`.
        tracker.observe_line(0, "test_b_ignored");
        tracker.observe_line(0, "test_a.py::test_b[skip] SKIPPED");
        tracker.observe_line(0, "test_a.py::test_b[ok] PASSED");
        tracker.observe_line(0, "==================== FAILURES ====================");
        tracker.observe_line(0, "____ test_a[1] ____");
        tracker.observe_line(0, "test_a.py:2: in test_a");
        tracker.observe_line(0, "E   assert 1 == 2");
        tracker.observe_line(0, "============ short test summary info =============");
        tracker.observe_line(0, "FAILED test_a.py::test_a[1 - case] - AssertionError");
        tracker.finish_step(0, false);

        assert_eq!(tracker.results()[0].state, State::Failed);
        assert_eq!(tracker.results()[0].location, Some((py_file, 2, 1)));
        assert!(tracker.results()[0].message.contains("assert 1 == 2"));
        assert!(tracker.results()[0].message.contains("AssertionError"));
        assert_eq!(tracker.results()[1].state, State::Passed);
    }

    #[test]
    fn vitest_adapter_discovers_nested_suites_ignores_comments_templates_and_regexes_and_aggregates_each_cases()
     {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"name":"web","devDependencies":{"vitest":"^3.0.0"}}"#,
        )
        .unwrap();
        let src_dir = root.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let ts_file = src_dir.join("auth.test.ts");
        let sibling_file = src_dir.join("ui.test.ts");
        fs::write(
            &ts_file,
            r#"import { describe, it, test } from 'vitest';

// it("commented out", () => {});
/*
test("block commented", () => {});
*/
const tpl = `template ${"nested"} and fake it("inside_tpl", () => {})`;
const rx = /https?:\/\/example\.com\/it\("fake"\)/g;
const ok = rx.test("not_a_vitest_case");

describe("AuthService", () => {
    describe.concurrent("Token", () => {
        it("verifies Ed25519 signature", () => {});
        test.each([1, 2])("validates ttl case %i", (n) => {});
    });
});
"#,
        )
        .unwrap();
        fs::write(
            &sibling_file,
            r#"import { describe, it } from 'vitest';
describe("AuthService", () => {
    describe("Token", () => {
        it("verifies Ed25519 signature", () => {});
    });
});
"#,
        )
        .unwrap();

        let cases = discover_polyglot(&root).unwrap();
        let summary: Vec<(&str, &str, usize)> = cases
            .iter()
            .map(|c| {
                (
                    c.path.file_name().unwrap().to_str().unwrap(),
                    c.symbol.as_str(),
                    c.line,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "auth.test.ts",
                    "AuthService > Token > verifies Ed25519 signature",
                    13
                ),
                (
                    "auth.test.ts",
                    "AuthService > Token > validates ttl case %i",
                    14
                ),
                (
                    "ui.test.ts",
                    "AuthService > Token > verifies Ed25519 signature",
                    4
                ),
            ]
        );

        let (plan, mut tracker) = VitestAdapter.plan_and_track(&root, &cases).unwrap();
        assert_eq!(plan.steps.len(), 2);
        for (step, file) in plan
            .steps
            .iter()
            .zip(["./src/auth.test.ts", "./src/ui.test.ts"])
        {
            assert!(step.args.contains(&"--no-install".to_owned()));
            assert!(step.args.contains(&"--reporter=json".to_owned()));
            assert!(!step.args.iter().any(|arg| arg == "--"));
            assert_eq!(step.args.last().unwrap(), file);
        }
        assert!(!plan.steps[1].args.iter().any(|arg| arg.contains("ttl")));

        // Simulate Vitest JSON output where:
        // - `auth.test.ts`'s `verifies Ed25519 signature` PASSES, while `ui.test.ts`'s identical symbol FAILS!
        // - `auth.test.ts`'s `test.each` instance 1 FAILS and instance 2 PASSES -> stays `State::Failed`!
        let report_json = serde_json::json!({
            "numTotalTests": 4,
            "success": false,
            "testResults": [
                {
                    "name": ts_file.to_string_lossy(),
                    "status": "failed",
                    "assertionResults": [
                        {
                            "ancestorTitles": ["AuthService", "Token"],
                            "title": "verifies Ed25519 signature",
                            "status": "passed",
                            "failureMessages": []
                        },
                        {
                            "ancestorTitles": ["AuthService", "Token"],
                            "title": "validates ttl case 1",
                            "status": "failed",
                            "failureMessages": [
                                format!("AssertionError: expected 0 to be 1\n    at {}:14:9", ts_file.display())
                            ]
                        },
                        {
                            "ancestorTitles": ["AuthService", "Token"],
                            "title": "validates ttl case 2",
                            "status": "passed",
                            "failureMessages": []
                        }
                    ]
                },
                {
                    "name": sibling_file.to_string_lossy(),
                    "status": "failed",
                    "assertionResults": [
                        {
                            "ancestorTitles": ["AuthService", "Token"],
                            "title": "verifies Ed25519 signature",
                            "status": "failed",
                            "failureMessages": [
                                format!("Error: UI mismatch\n    at Object.<anonymous> ({}:4:11)", sibling_file.display())
                            ]
                        }
                    ]
                }
            ]
        });
        for step in 0..2 {
            tracker.observe_line(step, "vite v6.0.0 building test bundle...");
            for line in serde_json::to_string_pretty(&report_json).unwrap().lines() {
                tracker.observe_line(step, line);
            }
            tracker.finish_step(step, false);
        }

        let res = tracker.results();
        assert_eq!(res[0].state, State::Passed);
        assert_eq!(res[1].state, State::Failed);
        assert_eq!(res[1].location, Some((ts_file, 14, 9)));
        assert!(res[1].message.contains("expected 0 to be 1"));
        assert_eq!(res[2].state, State::Failed);
        assert_eq!(res[2].location, Some((sibling_file, 4, 11)));
        assert!(res[2].message.contains("UI mismatch"));
    }
}
