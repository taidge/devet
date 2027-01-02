//! Static Rust test discovery. Only an explicit run constructs a Cargo plan.
//! No build scripts, dependency resolution or procedural macros run on scan.
pub mod adapter;
pub mod catalog;
pub mod continuous;
pub mod coverage;
pub mod coverage_run;
pub mod debug;
pub mod decorations;
mod discover;
pub mod discovery_run;
pub mod inspection;
pub mod messages;
pub mod profiles;
pub mod results;
pub mod results_view;
mod tracker;
pub mod watch;

use devet_tasks::{Plan, Step};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

pub use adapter::{
    GoTestAdapter, PytestAdapter, SuiteCase, SuiteStreamTracker, TestAdapter, TestFramework,
    discover_polyglot,
};
pub use catalog::{Catalog, catalog};
pub use discover::discover;
pub use tracker::{Outcome, State, Tracker};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Case {
    /// Qualified libtest filter, relative to its test binary.
    pub name: String,
    pub path: PathBuf,
    pub line: usize,
    /// Fingerprint of the normalized source from which this case was discovered.
    pub source_key: u64,
    pub ignored: bool,
    pub package: String,
    /// "lib", "bin:name", "test:name" or an explicitly tested example.
    pub target: String,
    pub manifest: PathBuf,
    root: PathBuf,
}

impl Case {
    /// A binary-only test has a target root but no known declaration.
    pub fn has_source(&self) -> bool {
        self.line != 0
    }
}

// Use the same partitioning for the plan and the result stream. A libtest
// binary cannot distinguish two other binaries with identical test names.
#[derive(Default)]
struct Group<'a> {
    first: usize,
    names: BTreeMap<&'a str, Vec<usize>>,
    units: usize,
}

fn groups(cases: &[Case]) -> Vec<Group<'_>> {
    let mut steps = Vec::<Group<'_>>::new();
    let mut latest = HashMap::new();
    for (index, case) in cases.iter().enumerate() {
        let key = (&case.manifest, &case.target);
        let units = case.name.encode_utf16().count() + 1;
        let slot = latest.entry(key).or_insert(steps.len());
        // Leave space for Cargo and harness arguments on Windows.
        if *slot == steps.len() || steps[*slot].units + units > 24_000 {
            *slot = steps.len();
            steps.push(Group {
                first: index,
                ..Group::default()
            });
        }
        let step = &mut steps[*slot];
        let indices = step.names.entry(&case.name).or_default();
        if indices.is_empty() {
            step.units += units;
        }
        indices.push(index);
    }
    steps
}

fn valid_name(name: &str) -> bool {
    name.split("::").all(|component| {
        syn::parse_str::<syn::Ident>(component).is_ok_and(|ident| ident.to_string() == component)
    })
}

fn target_args(target: &str) -> Result<Vec<String>, String> {
    if target == "lib" {
        return Ok(vec!["--lib".into()]);
    }
    let (kind, name) = target.split_once(':').ok_or("Invalid test target")?;
    if !matches!(kind, "bin" | "test" | "example" | "bench")
        || name.is_empty()
        || name.starts_with('-')
        || !name
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
    {
        return Err(format!("Invalid test target: {target}"));
    }
    Ok(vec![format!("--{kind}"), name.to_owned()])
}

pub fn plan(root: &Path, cases: &[Case]) -> Result<Plan, String> {
    build_plan(root, cases, true)
}

/// A watched scope can shrink to just one ignored case during editing.
/// Only a deliberate one-off run may override the harness ignore attribute.
pub fn continuous_plan(root: &Path, cases: &[Case]) -> Result<Plan, String> {
    build_plan(root, cases, false)
}

fn build_plan(root: &Path, cases: &[Case], explicit: bool) -> Result<Plan, String> {
    if cases.is_empty() {
        return Err("Select a test to run".into());
    }
    let root = std::path::absolute(root).map_err(|e| e.to_string())?;
    let canonical_root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut steps = Vec::new();
    for case in cases {
        if case.root != root
            || !case.path.starts_with(&root)
            || !case.manifest.starts_with(&root)
            || case
                .manifest
                .file_name()
                .is_none_or(|name| name != "Cargo.toml")
            || !valid_name(&case.name)
        {
            return Err("Invalid or stale test selection. Refresh tests.".into());
        }
    }
    for group in groups(cases) {
        let case = &cases[group.first];
        let cwd = case
            .manifest
            .parent()
            .ok_or("Missing test package directory")?;
        // Resolve again at run time: a workspace may have changed since scan.
        let manifest = case
            .manifest
            .canonicalize()
            .map_err(|e| format!("{}: {e}", case.manifest.display()))?;
        if !manifest.starts_with(&canonical_root) {
            return Err("Test manifest is outside the workspace".into());
        }
        let mut args = vec![
            "test".into(),
            "--color".into(),
            "never".into(),
            "--manifest-path".into(),
            case.manifest
                .to_str()
                .ok_or("Non-UTF-8 manifest path")?
                .to_owned(),
        ];
        args.extend(target_args(&case.target)?);
        args.extend(
            [
                "--",
                "--exact",
                "--format=pretty",
                "--color=never",
                "--test-threads=1",
                "--show-output",
            ]
            .map(str::to_string),
        );
        // A direct run of an ignored leaf is intentional. A suite respects
        // #[ignore] and reports the harness's skipped rows.
        if explicit && cases.len() == 1 && case.ignored {
            args.push("--ignored".into());
        }
        args.extend(group.names.keys().map(|name| name.to_string()));
        steps.push(Step {
            label: format!("{} · {}", case.package, case.target),
            program: "cargo".into(),
            args,
            cwd: cwd.to_path_buf(),
            env: BTreeMap::new(),
            matchers: vec!["$rustc".into()],
            background: None,
        });
    }
    Ok(Plan {
        label: if cases.len() == 1 {
            format!("Test {}", cases[0].name)
        } else {
            format!("Run {} tests", cases.len())
        },
        steps,
    })
}

#[cfg(test)]
mod tests;
