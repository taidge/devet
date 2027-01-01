//! In-memory repository selection. Only roots from the latest discovery are
//! selectable. Labels, branch names and row indices never identify a repository.
use crate::{Discovery, history::Filter};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub root: PathBuf,
    pub label: String,
    pub detail: String,
    pub selected: bool,
}

#[derive(Default)]
pub struct Catalog {
    roots: BTreeMap<PathBuf, String>,
    selected: Option<PathBuf>,
    truncated: bool,
    // A temporary discovery failure or a truncated scan must not discard
    // unsent text. This state is scoped to the lifetime of the workbench.
    saved: BTreeMap<PathBuf, (Filter, String)>,
}

fn valid(path: &Path) -> bool {
    !path.as_os_str().is_empty() && !path.components().any(|p| p == Component::ParentDir)
}

fn display(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .replace(char::is_control, "�")
}

fn name(root: &Path) -> &Path {
    root.file_name().map(Path::new).unwrap_or(root)
}

fn label(root: &Path, workspace: &Path) -> String {
    if root == workspace {
        return display(name(root));
    }
    if let Ok(relative) = root.strip_prefix(workspace) {
        return display(relative);
    }
    if let Ok(relative) = workspace.strip_prefix(root) {
        let up = vec![".."; relative.components().count()].join("/");
        return format!("{up} · {}", display(name(root)));
    }
    display(root)
}

impl Catalog {
    pub fn replace(&mut self, workspace: &Path, discovery: Discovery, preferred: Option<&Path>) {
        self.truncated = discovery.truncated;
        self.roots.clear();
        for repo in discovery.repositories {
            if !valid(&repo.root) {
                continue;
            }
            let branch = self.roots.entry(repo.root).or_default();
            if branch.is_empty() {
                *branch = repo.branch;
            }
        }
        self.selected = preferred
            .and_then(|p| self.known(p))
            .or_else(|| self.selected().and_then(|p| self.known(p)))
            .or_else(|| self.owner(workspace))
            .or_else(|| self.roots.keys().next().map(PathBuf::as_path))
            .map(Path::to_owned);
    }

    fn known(&self, path: &Path) -> Option<&Path> {
        self.roots.get_key_value(path).map(|(key, _)| key.as_path())
    }

    pub fn select(&mut self, root: &Path) -> bool {
        let Some(root) = self.known(root) else {
            return false;
        };
        self.selected = Some(root.to_owned());
        true
    }

    /// All discovered roots, independently of filters and overview visibility.
    pub fn roots(&self) -> impl Iterator<Item = &Path> {
        self.roots.keys().map(PathBuf::as_path)
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn branch(&mut self, root: &Path, name: &str) {
        if let Some(branch) = self.roots.get_mut(root) {
            name.clone_into(branch);
        }
    }

    /// Look up whole path components from the file toward the filesystem
    /// root, so e.g. "client-old" never belongs to its sibling "client".
    pub fn owner(&self, path: &Path) -> Option<&Path> {
        if !valid(path) {
            return None;
        }
        path.ancestors().find_map(|ancestor| self.known(ancestor))
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn rows(&self, workspace: &Path, query: &str, sort_by_name: bool) -> Vec<Row> {
        let query = query.to_lowercase().replace('\\', "/");
        let terms: Vec<_> = query.split_whitespace().collect();
        let workspace_is_root = self.roots.contains_key(workspace);
        let mut rows = Vec::new();
        for (root, branch) in &self.roots {
            let mut label = label(root, workspace);
            // A repository inside its namesake workspace can otherwise have
            // the same label as the workspace root itself.
            if workspace_is_root
                && root.parent() == Some(workspace)
                && root.file_name() == workspace.file_name()
            {
                label.insert_str(0, "./");
            }
            let detail = if branch.is_empty() {
                "HEAD".to_owned()
            } else {
                branch.replace(char::is_control, "�")
            };
            if !terms.is_empty() {
                let search = format!("{}\n{label}\n{detail}", display(root)).to_lowercase();
                if !terms.iter().all(|&term| search.contains(term)) {
                    continue;
                }
            }
            rows.push(Row {
                root: root.clone(),
                label,
                detail,
                selected: self.selected() == Some(root.as_path()),
            });
        }
        if sort_by_name {
            // Stable ties preserve full-path order, including same-name worktrees.
            rows.sort_by_cached_key(|row| display(name(&row.root)).to_lowercase());
        }
        rows
    }

    pub fn save(&mut self, root: &Path, filter: Filter, draft: String) {
        if !valid(root) {
            return;
        }
        if filter == Filter::default() && draft.is_empty() {
            self.saved.remove(root);
        } else {
            self.saved.insert(root.to_owned(), (filter, draft));
        }
    }

    pub fn state(&self, root: &Path) -> (Filter, String) {
        self.saved.get(root).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Repository;

    fn scan(entries: &[(&str, &str)]) -> Discovery {
        Discovery {
            repositories: entries
                .iter()
                .map(|&(root, branch)| Repository {
                    root: root.into(),
                    branch: branch.into(),
                })
                .collect(),
            truncated: false,
        }
    }

    #[test]
    fn preferences_override_only_if_known_then_refresh_preserves_valid_selection() {
        let workspace = Path::new("org/project/src");
        let nested = Path::new("org/project/src/tools");
        let parent = Path::new("org/project");
        let missing = Path::new("elsewhere");
        let mut catalog = Catalog::default();
        let mut found = scan(&[
            ("org/project/src/tools", "fix"),
            ("org", "main"),
            ("org/project", "trunk"),
        ]);
        found.truncated = true;
        catalog.replace(workspace, found.clone(), Some(missing));
        assert!(catalog.truncated());
        assert_eq!(catalog.selected(), Some(parent));
        assert!(
            catalog
                .rows(workspace, "", false)
                .iter()
                .any(|row| row.selected
                    && row.label.contains("..")
                    && row.label.contains("project"))
        );
        assert!(catalog.select(nested) && catalog.select(nested));
        assert!(!catalog.select(missing));
        assert!(!catalog.select(&nested.join("src")));
        found.repositories.reverse();
        catalog.replace(workspace, found.clone(), Some(missing));
        assert_eq!(catalog.selected(), Some(nested));
        catalog.replace(workspace, found, Some(parent));
        assert_eq!(catalog.selected(), Some(parent));
        catalog.replace(workspace, scan(&[("org", "main")]), None);
        assert_eq!(catalog.selected(), Some(Path::new("org")));
        assert!(!catalog.truncated());
        catalog.replace(workspace, Discovery::default(), None);
        assert!(catalog.selected().is_none() && catalog.rows(workspace, "", false).is_empty());
    }

    #[test]
    fn stable_fallback_and_name_order_do_not_depend_on_discovery_order() {
        let workspace = Path::new("work");
        let mut catalog = Catalog::default();
        let mut found = scan(&[
            ("work/z/alpha", "main"),
            ("work/a/Shared", "one"),
            ("work/b/shared", "two"),
            ("work/a/Shared", "one"),
            ("work/d/Zoo", "release"),
        ]);
        for _ in 0..2 {
            catalog.replace(workspace, found.clone(), None);
            let labels = |sort| {
                catalog
                    .rows(workspace, "", sort)
                    .into_iter()
                    .map(|r| r.label)
                    .collect::<Vec<_>>()
            };
            assert_eq!(labels(false), ["a/Shared", "b/shared", "d/Zoo", "z/alpha"]);
            assert_eq!(labels(true), ["z/alpha", "a/Shared", "b/shared", "d/Zoo"]);
            assert_eq!(catalog.selected(), Some(Path::new("work/a/Shared")));
            found.repositories.reverse();
        }
    }

    #[test]
    fn search_combines_unicode_path_and_branch_and_never_changes_selection() {
        let workspace = Path::new("work");
        let root = Path::new("work/前端/Éditeur");
        let mut catalog = Catalog::default();
        catalog.replace(
            workspace,
            scan(&[
                ("work", "main"),
                ("work/前端/Éditeur", "Feature/一"),
                ("work/后端/Éditeur", "stable"),
            ]),
            None,
        );
        let hits = catalog.rows(workspace, r"前端\ÉDITEUR feature/一", true);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].root, root);
        assert_eq!(hits[0].label, "前端/Éditeur");
        assert!(!hits[0].selected);
        assert_eq!(catalog.rows(workspace, "éditeur", false).len(), 2);
        catalog.branch(root, "patch/二");
        catalog.branch(Path::new("work/unknown"), "patch/二");
        assert!(catalog.rows(workspace, "feature", false).is_empty());
        assert_eq!(catalog.rows(workspace, "PATCH/二", false).len(), 1);
        assert_eq!(
            catalog.rows(workspace, "PATCH/二", false)[0].detail,
            "patch/二"
        );
        assert_eq!(catalog.selected(), Some(workspace));
    }

    #[test]
    fn nearest_owner_uses_path_components_and_repository_identity() {
        let workspace = Path::new("work");
        let mut catalog = Catalog::default();
        catalog.replace(
            workspace,
            scan(&[
                ("work/client", "a"),
                ("work/client/pkg", "b"),
                ("work/client/pkg/deep", "c"),
            ]),
            None,
        );
        for (path, expected) in [
            ("work/client", Some("work/client")),
            ("work/client/pkg/other", Some("work/client/pkg")),
            ("work/client/pkg/deep/file", Some("work/client/pkg/deep")),
            ("work/client/pkg-old/a", Some("work/client")),
            ("work/client-old/pkg", None),
            ("work/client/../external", None),
            ("work", None),
        ] {
            assert_eq!(catalog.owner(Path::new(path)), expected.map(Path::new));
        }
        assert_eq!(catalog.selected(), Some(Path::new("work/client")));
    }

    #[test]
    fn drafts_and_history_survive_temporary_disappearance_but_not_a_new_catalog() {
        let workspace = Path::new("work");
        let left = Path::new("work/a/shared");
        let right = Path::new("work/b/shared");
        let mut catalog = Catalog::default();
        let found = scan(&[("work/a/shared", "main"), ("work/b/shared", "hotfix")]);
        catalog.replace(workspace, found.clone(), Some(right));
        let filter = Filter::Selected(vec!["refs/heads/fix".into()]);
        let draft = "标题\n\nDetailed draft\t🦀".to_owned();
        catalog.save(left, filter.clone(), draft.clone());
        catalog.save(right, Filter::Current, "different".into());
        catalog.replace(workspace, scan(&[("work/b/shared", "hotfix")]), None);
        assert!(!catalog.select(left));
        assert_eq!(catalog.state(right), (Filter::Current, "different".into()));
        catalog.replace(workspace, found, Some(left));
        assert_eq!(catalog.state(left), (filter, draft));
        assert_eq!(Catalog::default().state(left), (Filter::All, String::new()));
        catalog.save(right, Filter::All, String::new());
        assert_eq!(catalog.state(right), (Filter::All, String::new()));
    }

    #[test]
    fn workspace_and_its_namesake_child_have_distinct_labels() {
        let workspace = Path::new("project");
        let mut catalog = Catalog::default();
        catalog.replace(
            workspace,
            scan(&[("project", ""), ("project/project", "dev")]),
            None,
        );
        let rows = catalog.rows(workspace, "", false);
        assert_eq!(rows[0].detail, "HEAD");
        assert_ne!(rows[0].label, rows[1].label);
        assert!(rows[0].selected && !rows[1].selected);
    }
}
