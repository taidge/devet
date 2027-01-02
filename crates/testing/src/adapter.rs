//! Multi-language `TestAdapter` abstraction with passive static source
//! discovery, flag-injection-safe `devet_tasks::Plan` construction, and
//! structured output tracking for Go (`go test -json`) and Python (`pytest`).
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
}

impl TestFramework {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cargo => "cargo test",
            Self::GoTest => "go test",
            Self::Pytest => "pytest",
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

/// Discover tests across all built-in multi-language adapters (`GoTestAdapter`, `PytestAdapter`).
pub fn discover_polyglot(root: &Path) -> Result<Vec<SuiteCase>, String> {
    let mut all = GoTestAdapter.discover_workspace(root)?;
    let remaining = MAX_DISCOVERED_CASES.saturating_sub(all.len());
    if remaining > 0 {
        let mut py = PytestAdapter.discover_workspace(root)?;
        py.truncate(remaining);
        all.extend(py);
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
}
