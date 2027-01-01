//! Passive source snapshot and target-qualified libtest results.
use crate::Case;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

pub(crate) const LIST_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const LIST_LINES: usize = 250_000;
pub(crate) const LINE_BYTES: usize = 16 * 1024;
const MAX_TARGETS: usize = 4096;
const MAX_CASES: usize = 100_000;
const CASE_BYTES: usize = 128 * 1024 * 1024;
const LIMIT: &str = "Test listing is too large. Select fewer targets.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    pub cases: Vec<Case>,
    pub targets: Vec<Case>,
    pub(super) fingerprint: u64,
    pub(super) ambiguous: HashSet<(PathBuf, String, String)>,
}

/// Passive snapshot. Listing binaries is a separate, explicitly approved action.
pub fn catalog(root: &Path) -> Result<Catalog, String> {
    super::discover::scan(root, true)
}

pub(super) fn sort_cases(cases: &mut [Case]) {
    cases.sort_by(|a, b| {
        (&a.manifest, &a.target, &a.path, a.line, &a.name).cmp(&(
            &b.manifest,
            &b.target,
            &b.path,
            b.line,
            &b.name,
        ))
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Test,
    Benchmark,
}

// The pretty list format ends in an exact count. Missing the trailer (even
// for an empty list) must not publish an incomplete set as the new catalog.
fn parse(lines: &[String]) -> Result<BTreeMap<&str, Kind>, String> {
    let mut found = BTreeMap::new();
    let (mut tests, mut benches) = (0usize, 0usize);
    let mut complete = false;
    for raw in lines {
        let row = raw.strip_suffix('\n').unwrap_or(raw);
        let row = row.strip_suffix('\r').unwrap_or(row);
        if row.is_empty() {
            continue;
        }
        if complete || row.chars().any(char::is_control) {
            return Err("Unexpected text in test listing".into());
        }
        let (name, kind) = if let Some(name) = row.strip_suffix(": test") {
            tests += 1;
            (name, Kind::Test)
        } else if let Some(name) = row.strip_suffix(": benchmark") {
            benches += 1;
            (name, Kind::Benchmark)
        } else {
            let expected = format!(
                "{tests} test{}, {benches} benchmark{}",
                if tests == 1 { "" } else { "s" },
                if benches == 1 { "" } else { "s" }
            );
            if row != expected {
                return Err("Malformed test listing or incorrect test count".into());
            }
            complete = true;
            continue;
        };
        // Refuse arbitrary command arguments and non-identifiers before
        // passing components to syn. This is the same grammar as plan().
        if name.is_empty()
            || name.chars().any(|c| {
                c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, '_' | ':' | '#')
            })
            || !super::valid_name(name)
        {
            return Err("Invalid test name in test listing".into());
        }
        if found
            .insert(name, kind)
            .is_some_and(|previous| previous != kind)
        {
            return Err("Conflicting test and benchmark names in test listing".into());
        }
    }
    if !complete {
        return Err("Incomplete test listing".into());
    }
    Ok(found)
}

impl Catalog {
    /// One pair per target, in target order: full list, then --ignored.
    /// All targets must validate before any merged results become visible.
    pub fn merge(&self, listing: &[(Vec<String>, Vec<String>)]) -> Result<Vec<Case>, String> {
        if listing.len() != self.targets.len() {
            return Err("Test listing does not match the requested targets".into());
        }
        if listing.len() > MAX_TARGETS {
            return Err(LIMIT.into());
        }
        let (mut lines, mut bytes) = (LIST_LINES, LIST_BYTES);
        for (all, ignored) in listing {
            for group in [all, ignored] {
                lines = lines.checked_sub(group.len()).ok_or(LIMIT)?;
                for row in group {
                    if row.len() > LINE_BYTES {
                        return Err(LIMIT.into());
                    }
                    bytes = bytes.checked_sub(row.len()).ok_or(LIMIT)?;
                }
            }
        }

        let mut known = HashMap::new();
        for case in &self.cases {
            if !self.ambiguous.is_empty()
                && self.ambiguous.contains(&(
                    case.manifest.clone(),
                    case.target.clone(),
                    case.name.clone(),
                ))
            {
                continue;
            }
            known.insert(
                (&case.manifest, case.target.as_str(), case.name.as_str()),
                case,
            );
        }
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        let mut budget = CASE_BYTES;
        for (target, (all, ignored)) in self.targets.iter().zip(listing) {
            if !seen.insert((&target.manifest, &target.target)) {
                return Err("Duplicate test target".into());
            }
            let all = parse(all)?;
            let ignored = parse(ignored)?;
            if ignored
                .iter()
                .any(|(name, kind)| all.get(name) != Some(kind))
            {
                return Err("Ignored tests do not match the full test listing".into());
            }
            for (name, kind) in all {
                if kind == Kind::Benchmark {
                    continue;
                }
                if result.len() == MAX_CASES {
                    return Err(LIMIT.into());
                }
                let identity = (&target.manifest, target.target.as_str(), name);
                let source = known.get(&identity).copied().unwrap_or(target);
                let cost = size_of::<Case>()
                    + name.len()
                    + source.target.len()
                    + source.package.len()
                    + source.path.as_os_str().len()
                    + source.root.as_os_str().len()
                    + source.manifest.as_os_str().len();
                budget = budget.checked_sub(cost).ok_or(LIMIT)?;
                let mut case = source.clone();
                if !case.has_source() {
                    case.name = name.to_owned();
                }
                case.ignored = ignored.contains_key(name);
                result.push(case);
            }
        }
        sort_cases(&mut result);
        Ok(result)
    }
}
