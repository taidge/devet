//! Selection identities for the native Rust continuous test controller.
use super::Case;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

// A file can belong to several test binaries. Index the three parts separately
// so displaying coverage for every row doesn't allocate paths or test names.
type Files = HashMap<PathBuf, FileSelection>;
type Targets = HashMap<String, Files>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileSelection {
    Entire,
    Names(HashSet<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selection {
    workspace: bool,
    manifests: HashMap<PathBuf, Targets>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Coverage {
    Off,
    Direct,
    Inherited,
    Partial,
}

impl Selection {
    pub fn all() -> Self {
        Self {
            workspace: true,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.workspace && self.manifests.is_empty()
    }

    pub fn covers_all(&self) -> bool {
        self.workspace
    }

    pub fn coverage(&self, case: &Case, group: bool) -> Coverage {
        if self.workspace {
            return Coverage::Inherited;
        }
        let file = self
            .manifests
            .get(&case.manifest)
            .and_then(|targets| targets.get(&case.target))
            .and_then(|files| files.get(&case.path));
        match file {
            Some(FileSelection::Entire) if group => Coverage::Direct,
            Some(FileSelection::Entire) => Coverage::Inherited,
            Some(FileSelection::Names(_)) if group => Coverage::Partial,
            Some(FileSelection::Names(names)) if names.contains(&case.name) => Coverage::Direct,
            _ => Coverage::Off,
        }
    }

    pub fn toggle(&mut self, case: &Case, group: bool) {
        if self.workspace {
            return;
        }
        let targets = self.manifests.entry(case.manifest.clone()).or_default();
        let files = targets.entry(case.target.clone()).or_default();
        if group {
            if matches!(files.get(&case.path), Some(FileSelection::Entire)) {
                files.remove(&case.path);
            } else {
                // Promoting a partial file replaces its individual selections.
                files.insert(case.path.clone(), FileSelection::Entire);
            }
        } else {
            let file = files
                .entry(case.path.clone())
                .or_insert_with(|| FileSelection::Names(HashSet::new()));
            let FileSelection::Names(names) = file else {
                return;
            };
            if !names.remove(&case.name) {
                names.insert(case.name.clone());
            } else if names.is_empty() {
                files.remove(&case.path);
            }
        }
        if files.is_empty() {
            targets.remove(&case.target);
        }
        if targets.is_empty() {
            self.manifests.remove(&case.manifest);
        }
    }

    pub fn indices(&self, cases: &[Case]) -> Vec<usize> {
        let mut seen = HashSet::new();
        cases
            .iter()
            .enumerate()
            .filter_map(|(i, case)| {
                (self.coverage(case, false) != Coverage::Off && seen.insert(identity(case)))
                    .then_some(i)
            })
            .collect()
    }

    /// Count explicit subscriptions, independent of how many tests currently exist.
    pub fn len(&self) -> usize {
        if self.workspace {
            return 1;
        }
        self.manifests
            .values()
            .flat_map(|targets| targets.values())
            .flat_map(|files| files.values())
            .map(|file| match file {
                FileSelection::Entire => 1,
                FileSelection::Names(names) => names.len(),
            })
            .sum()
    }

    /// Only prune on an explicit request. A scan during an edit can temporarily
    /// miss a module, and a file subscription must keep following future tests.
    pub fn retain_available(&mut self, cases: &[Case]) {
        if self.workspace || self.is_empty() {
            return;
        }
        let mut kept = Self::default();
        for case in cases {
            if kept.coverage(case, false) == Coverage::Off {
                match self.coverage(case, false) {
                    Coverage::Direct => kept.toggle(case, false),
                    Coverage::Inherited => kept.toggle(case, true),
                    _ => {}
                }
            }
        }
        *self = kept;
    }
}

// The discovery root is implicit in the absolute paths. Source line, package
// display name and #[ignore] are mutable metadata, not part of the identity.
pub(super) type Identity<'a> = (&'a Path, &'a str, &'a Path, &'a str);

fn identity(case: &Case) -> Identity<'_> {
    (&case.manifest, &case.target, &case.path, &case.name)
}

pub(super) fn unique(cases: &[Case]) -> HashMap<Identity<'_>, Option<usize>> {
    let mut index = HashMap::with_capacity(cases.len());
    for (i, case) in cases.iter().enumerate() {
        index
            .entry(identity(case))
            .and_modify(|slot| *slot = None)
            .or_insert(Some(i));
    }
    index
}

/// Preserve outcomes only where a stable identity is unambiguous in both scans.
pub fn remap(previous: &[Case], next: &[Case]) -> Vec<(usize, usize)> {
    let old = unique(previous);
    let new = unique(next);
    previous
        .iter()
        .enumerate()
        .filter_map(|(i, case)| {
            let key = identity(case);
            old.get(&key).copied().flatten()?;
            Some((i, new.get(&key).copied().flatten()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Coverage::{Direct, Inherited, Off, Partial};

    fn test(name: &str) -> Case {
        let root = PathBuf::from("workspace");
        Case {
            package: "math".into(),
            manifest: root.join("math/Cargo.toml"),
            target: "lib".into(),
            path: root.join("math/src/tests.rs"),
            line: 14,
            source_key: 1,
            ignored: false,
            name: name.into(),
            root,
        }
    }

    fn peers() -> Vec<Case> {
        let original = test("parser::works");
        let mut target = original.clone();
        target.target = "bin:math".into();
        let mut file = original.clone();
        file.path = file.root.join("math/src/other.rs");
        let mut package = original.clone();
        package.manifest = package.root.join("another/Cargo.toml");
        vec![original, target, file, package, test("lexer::works")]
    }

    #[test]
    fn whole_workspace_includes_future_cases_and_cannot_be_punctured() {
        let mut selected = Selection::all();
        assert!(selected.covers_all());
        assert!(!selected.is_empty());
        assert_eq!(selected.len(), 1);
        assert!(selected.indices(&[]).is_empty());
        selected.retain_available(&[]);
        for group in [true, false] {
            assert_eq!(selected.coverage(&test("new"), group), Inherited);
            selected.toggle(&test("new"), group);
        }
        assert_eq!(selected, Selection::all());
        let mut cases = peers();
        cases.push(test("才发现"));
        assert_eq!(selected.indices(&cases), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn group_promotion_replaces_only_its_own_descendants() {
        let mut selected = Selection::default();
        let mut cases = peers();
        assert!(selected.is_empty());
        assert_eq!(selected.coverage(&cases[0], true), Off);
        selected.toggle(&cases[0], false);
        assert_eq!(selected.indices(&cases), [0]);
        assert_eq!(selected.coverage(&cases[4], true), Partial);
        assert_eq!(selected.coverage(&cases[4], false), Off);
        for index in [1, 2, 3, 4] {
            selected.toggle(&cases[index], false);
        }
        // Explicitly selecting all current leaves still excludes future leaves.
        assert_eq!(selected.len(), 5);
        assert_eq!(selected.coverage(&cases[0], true), Partial);
        assert!(!selected.covers_all());
        cases.push(test("another"));
        assert_eq!(selected.coverage(&cases[5], false), Off);
        selected.toggle(&cases[5], true);
        assert_eq!(selected.len(), 4);
        assert_eq!(selected.coverage(&cases[0], true), Direct);
        assert_eq!(selected.coverage(&cases[4], false), Inherited);
        selected.toggle(&cases[0], false);
        assert_eq!(selected.indices(&cases), [0, 1, 2, 3, 4, 5]);
        selected.toggle(&cases[4], true);
        assert_eq!(selected.indices(&cases), [1, 2, 3]);
        for index in [3, 2, 1] {
            assert_eq!(selected.coverage(&cases[index], false), Direct);
            selected.toggle(&cases[index], false);
        }
        assert_eq!(selected, Selection::default());
    }

    #[test]
    fn temporary_absence_does_not_prune_or_retarget_a_watch() {
        let old = peers();
        let mut selected = Selection::default();
        selected.toggle(&old[0], false);
        selected.toggle(&old[4], false);
        selected.toggle(&old[1], true);
        selected.toggle(&old[3], true);
        assert!(selected.indices(&old[2..3]).is_empty());
        assert_eq!(selected.len(), 4);
        let mut moved = old[0].clone();
        moved.line += 81;
        moved.package = "renamed".into();
        moved.ignored = true;
        let mut fresh = old[1].clone();
        fresh.name = "new::试验".into();
        let next = [moved.clone(), fresh.clone(), old[2].clone(), moved.clone()];
        assert_eq!(selected.indices(&next), [0, 1]);
        selected.retain_available(&next);
        assert_eq!(selected.len(), 2);
        assert_eq!(selected.indices(&old), [0, 1]);
        assert_eq!(selected.coverage(&moved, false), Direct);
        assert_eq!(selected.coverage(&fresh, true), Direct);
        selected.toggle(&moved, false);
        assert_eq!(selected.coverage(&old[0], true), Off);
        selected.retain_available(&[]);
        assert_eq!(selected, Selection::default());
    }

    #[test]
    fn result_migration_tracks_exact_unambiguous_cases_across_reorder() {
        let old = peers();
        let mut next = vec![
            old[2].clone(),
            old[4].clone(),
            test("renamed"),
            old[0].clone(),
        ];
        next[3].line = 777;
        next[3].ignored = true;
        next[3].package = "renamed".into();
        assert_eq!(remap(&old, &next), [(0, 3), (2, 0), (4, 1)]);
        assert_eq!(remap(&next, &old), [(0, 2), (1, 4), (3, 0)]);
        assert!(remap(&[], &old).is_empty());
        assert!(remap(&next, &[]).is_empty());
        next.push(old[0].clone());
        assert_eq!(remap(&old, &next), [(2, 0), (4, 1)]);
        assert_eq!(remap(&next, &old), [(0, 2), (1, 4)]);
    }
}
