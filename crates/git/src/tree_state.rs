//! Per-worktree preferences and a single projection of the active status.
//! Only the source snapshot and layout mode affect sorting.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Component, Path},
};

#[derive(Default)]
struct Preferences {
    // The empty path is the group header. All others are repository-relative.
    folded: BTreeSet<PathBuf>,
    extra: usize,
}

impl Preferences {
    fn limit(&self) -> usize {
        PAGE.saturating_add(self.extra)
    }
    fn closed(&self) -> bool {
        self.folded.contains(Path::new(""))
    }
}

struct Rows {
    nodes: Vec<Node>,
    total: usize,
    // Index in the full pre-order, plus the displayed folder's closed flag.
    visible: Vec<(usize, bool)>,
}

impl Rows {
    fn new(changes: &[Change], group: Group, mode: Mode) -> Self {
        let nodes = build(changes, group, mode);
        let total = nodes
            .iter()
            .filter(|node| matches!(node, Node::File { .. }))
            .count();
        Self {
            nodes,
            total,
            visible: vec![],
        }
    }

    fn prune(&self, changes: &[Change], prefs: &mut Preferences) {
        // Source paths remain authoritative in flat and compressed modes,
        // where a valid folded directory may have no row of its own.
        if prefs.folded.iter().any(|p| !p.as_os_str().is_empty()) {
            let mut valid = HashSet::new();
            for node in &self.nodes {
                if let Node::File { index, .. } = node {
                    for dir in changes[*index].path.ancestors().skip(1) {
                        if !valid.insert(dir) {
                            break;
                        }
                    }
                }
            }
            prefs
                .folded
                .retain(|p| p.as_os_str().is_empty() || valid.contains(p.as_path()));
        }
        prefs.extra = prefs
            .extra
            .min(self.nodes.len().saturating_sub(1) / PAGE * PAGE);
    }

    // Return the visible position of the active file, if any. Do not copy
    // changes (including rename metadata) when changing the visible subset.
    fn project(
        &mut self,
        prefs: &mut Preferences,
        active: Option<usize>,
        compact: bool,
    ) -> Option<usize> {
        self.visible.clear();
        if prefs.closed() {
            return None;
        }
        let mut hidden_below = None;
        let mut position = None;
        for (i, node) in self.nodes.iter().enumerate() {
            let depth = match node {
                Node::File { depth, .. } | Node::Folder { depth, .. } => *depth,
            };
            if hidden_below.is_some_and(|d| depth > d) {
                continue;
            }
            hidden_below = None;
            let collapsed = match node {
                Node::Folder { path, .. } => {
                    let closed = prefs.folded.contains(path)
                        || (compact
                            && !prefs.folded.is_empty()
                            && path.ancestors().skip(1).any(|p| prefs.folded.contains(p)));
                    if closed {
                        hidden_below = Some(depth);
                    }
                    closed
                }
                Node::File { index, .. } => {
                    if Some(*index) == active {
                        position = Some(self.visible.len());
                        prefs.extra = prefs.extra.max(self.visible.len() / PAGE * PAGE);
                    }
                    false
                }
            };
            self.visible.push((i, collapsed));
        }
        position
    }
}

#[derive(Default)]
pub struct State {
    root: PathBuf,
    mode: Mode,
    changes: Vec<Change>,
    groups: BTreeMap<Group, Rows>,
    saved: BTreeMap<PathBuf, BTreeMap<Group, Preferences>>,
    active: Option<usize>,
}

impl State {
    pub fn sync(&mut self, status: &crate::Status, mode: Mode) {
        let same_root = self.root == status.root;
        let incoming = status
            .changes
            .iter()
            .filter(|change| change.repository.as_ref() == status.root.as_path());
        let same_changes = same_root && self.changes.iter().eq(incoming.clone());
        if same_changes && self.mode == mode && !self.groups.is_empty() {
            return;
        }
        if !same_changes {
            let old = self
                .active
                .and_then(|i| self.changes.get(i))
                .filter(|_| same_root);
            let changes: Vec<_> = incoming.cloned().collect();
            self.active = old.and_then(|file| {
                changes
                    .iter()
                    .position(|c| c.group == file.group && c.path == file.path)
            });
            self.changes = changes;
            self.root.clone_from(&status.root);
        }
        self.mode = mode;
        for group in GROUPS {
            self.groups
                .insert(group, Rows::new(&self.changes, group, mode));
        }
        self.refresh();
    }

    fn refresh(&mut self) {
        if self.groups.is_empty() {
            return;
        }
        let state = self.saved.entry(self.root.clone()).or_default();
        for (&group, rows) in &mut self.groups {
            let prefs = state.entry(group).or_default();
            rows.prune(&self.changes, prefs);
            rows.project(prefs, self.active, self.mode.compact);
        }
    }

    pub fn page(&self, group: Group) -> Page {
        let Some(model) = self.groups.get(&group) else {
            return Page::default();
        };
        let prefs = &self.saved[&self.root][&group];
        let rows = model
            .visible
            .iter()
            .take(prefs.limit())
            .map(|&(i, collapsed)| match &model.nodes[i] {
                Node::Folder {
                    path,
                    label,
                    depth,
                    count,
                } => Row {
                    depth: *depth,
                    active: false,
                    entry: Entry::Folder {
                        path: path.clone(),
                        label: label.clone(),
                        count: *count,
                        collapsed,
                    },
                },
                Node::File { index, depth } => Row {
                    depth: *depth,
                    active: self.active == Some(*index),
                    entry: Entry::File(self.changes[*index].clone()),
                },
            })
            .collect();
        Page {
            rows,
            total: model.total,
            more: model.visible.len() > prefs.limit(),
            collapsed: prefs.closed(),
        }
    }

    pub fn toggle(&mut self, group: Group, path: &Path) -> bool {
        let Some(rows) = self.groups.get_mut(&group) else {
            return false;
        };
        if rows.total == 0 {
            return false;
        }
        let Some(prefs) = self
            .saved
            .get_mut(&self.root)
            .and_then(|state| state.get_mut(&group))
        else {
            return false;
        };
        if path.as_os_str().is_empty() {
            if !prefs.folded.remove(path) {
                prefs.folded.insert(PathBuf::new());
            }
        } else {
            let Some(closed) = rows.visible.iter().find_map(|&(i, closed)| {
                matches!(&rows.nodes[i],Node::Folder{path:dir,..} if dir==path).then_some(closed)
            }) else {
                return false;
            };
            if closed {
                // A compressed row can represent multiple collapsed ancestors.
                for ancestor in path.ancestors() {
                    prefs.folded.remove(ancestor);
                }
            } else {
                prefs.folded.insert(path.to_owned());
            }
        }
        rows.project(prefs, self.active, self.mode.compact);
        true
    }

    pub fn more(&mut self, group: Group) {
        if let Some(prefs) = self
            .saved
            .get_mut(&self.root)
            .and_then(|state| state.get_mut(&group))
            && self
                .groups
                .get(&group)
                .is_some_and(|rows| rows.visible.len() > prefs.limit())
        {
            prefs.extra = prefs.extra.saturating_add(PAGE);
        }
    }

    pub fn collapse_all(&mut self, collapsed: bool) {
        let Some(state) = self.saved.get_mut(&self.root) else {
            return;
        };
        for (&group, rows) in &mut self.groups {
            let prefs = state.entry(group).or_default();
            if collapsed {
                for node in &rows.nodes {
                    if let Node::Folder { path, .. } = node {
                        prefs.folded.insert(path.clone());
                    }
                }
            } else {
                prefs.folded.clear();
            }
            rows.project(prefs, self.active, self.mode.compact);
        }
    }

    pub fn reveal(&mut self, group: Group, path: &Path) -> Option<usize> {
        let index = self
            .changes
            .iter()
            .position(|c| c.group == group && c.path == path)?;
        let prefs = self.saved.get_mut(&self.root)?.get_mut(&group)?;
        // The last ancestor of a relative filename is the empty group key.
        for folder in path.ancestors().skip(1) {
            prefs.folded.remove(folder);
        }
        self.active = Some(index);
        self.groups
            .get_mut(&group)?
            .project(prefs, self.active, self.mode.compact)
    }

    pub fn folded(&self) -> Vec<(PathBuf, Group, PathBuf)> {
        let mut result = Vec::new();
        for (root, state) in &self.saved {
            for (&group, prefs) in state {
                result.extend(
                    prefs
                        .folded
                        .iter()
                        .map(|path| (root.clone(), group, path.clone())),
                );
            }
        }
        result
    }

    pub fn restore(&mut self, items: Vec<(PathBuf, Group, PathBuf)>) {
        self.saved.clear();
        for (root, group, path) in items {
            if root.as_os_str().is_empty()
                || !path.components().all(|c| matches!(c, Component::Normal(_)))
            {
                continue;
            }
            self.saved
                .entry(root)
                .or_default()
                .entry(group)
                .or_default()
                .folded
                .insert(path);
        }
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Group::{Changes, Staged, Untracked};

    fn change(root: &str, group: Group, path: &str) -> Change {
        Change {
            repository: Path::new(root).into(),
            group,
            path: path.into(),
            kind: 'M',
            previous: None,
            index: "abc".into(),
        }
    }

    fn fixture(root: &str) -> crate::Status {
        crate::Status {
            operation: None,
            rebase: None,
            root: root.into(),
            branch: "main".into(),
            head: String::new(),
            upstream: String::new(),
            ahead: 0,
            behind: 0,
            changes: vec![
                change(root, Staged, "pkg/deep/a.rs"),
                change(root, Staged, "pkg/deep/b.rs"),
                change(root, Staged, "z.rs"),
                change(root, Changes, "pkg/deep/a.rs"),
                change(root, Untracked, "docs/说明.md"),
            ],
        }
    }

    fn tree(compact: bool) -> Mode {
        Mode {
            tree: true,
            compact,
            ..Mode::default()
        }
    }

    #[test]
    fn group_and_folder_folding_preserve_totals_and_change_identity() {
        let status = fixture("one");
        let mut state = State::default();
        assert_eq!(state.page(Staged), Page::default());
        assert!(!state.toggle(Staged, Path::new("")));
        state.sync(&status, tree(false));
        assert_eq!(state.page(Staged).rows.len(), 5);
        assert!(!state.toggle(Staged, Path::new("pkg/deep/a.rs")));
        assert!(!state.toggle(Staged, Path::new("unknown")));
        assert!(state.toggle(Staged, Path::new("pkg")));
        let page = state.page(Staged);
        assert_eq!(page.total, 3);
        assert_eq!(page.rows.len(), 2);
        assert!(matches!(
            page.rows[0].entry,
            Entry::Folder {
                count: 2,
                collapsed: true,
                ..
            }
        ));
        assert_eq!(page.rows[1].entry, Entry::File(status.changes[2].clone()));
        assert_eq!(state.page(Changes).rows.len(), 3);
        assert!(state.toggle(Staged, Path::new("")));
        assert_eq!(
            state.page(Staged),
            Page {
                total: 3,
                collapsed: true,
                ..Page::default()
            }
        );
        assert!(state.toggle(Staged, Path::new("")));
        assert_eq!(state.page(Staged), page);
    }

    #[test]
    fn reveal_opens_group_and_ancestors_without_unfolding_other_groups() {
        let mut state = State::default();
        state.sync(&fixture("repo"), tree(false));
        state.collapse_all(true);
        state.toggle(Staged, Path::new(""));
        let target = Path::new("pkg/deep/a.rs");
        assert_eq!(state.reveal(Staged, target), Some(2));
        assert!(state.page(Staged).rows[2].active);
        assert_eq!(state.page(Changes).rows.len(), 1);
        assert_eq!(state.reveal(Changes, target), Some(2));
        assert!(!state.page(Staged).rows.iter().any(|r| r.active));
        assert!(state.page(Changes).rows[2].active);
        assert_eq!(state.reveal(Untracked, target), None);
        assert_eq!(state.page(Untracked).rows.len(), 1);
        state.toggle(Changes, Path::new(""));
        state.collapse_all(false);
        assert!(state.folded().is_empty());
        assert!(!state.page(Changes).collapsed);
        assert_eq!(state.page(Untracked).rows.len(), 2);
    }

    #[test]
    fn compact_chains_and_flat_mode_do_not_lose_hidden_parent_state() {
        let status = fixture("repo");
        let mut state = State::default();
        state.sync(&status, tree(false));
        state.toggle(Staged, Path::new("pkg"));
        state.sync(&status, Mode::default());
        let list = state.page(Staged);
        assert_eq!(list.rows.len(), 3);
        assert!(list.rows.iter().all(|r| matches!(r.entry, Entry::File(_))));
        state.sync(&status, tree(true));
        let page = state.page(Staged);
        assert_eq!(page.rows.len(), 2);
        assert!(
            matches!(&page.rows[0].entry,Entry::Folder{path,collapsed:true,..} if path==Path::new("pkg/deep"))
        );
        assert!(state.toggle(Staged, Path::new("pkg/deep")));
        assert_eq!(state.page(Staged).rows.len(), 4);
        state.sync(&status, tree(false));
        assert_eq!(state.page(Staged).rows.len(), 5);
    }

    #[test]
    fn each_repository_and_group_has_its_own_page_and_stale_rows_cannot_cross_roots() {
        let many = |root: &str| {
            let mut status = fixture(root);
            status.changes.clear();
            for i in 0..(2 * PAGE + 3) {
                for group in [Staged, Changes] {
                    status
                        .changes
                        .push(change(root, group, &format!("dir/{i:04}.rs")));
                }
            }
            status
        };
        let status = many("one");
        let mut state = State::default();
        state.sync(&status, tree(true));
        let cached = state.groups[&Staged].nodes.as_ptr();
        let first = state.page(Staged);
        assert_eq!(first.rows.len(), PAGE);
        assert_eq!(first.total, 2 * PAGE + 3);
        assert!(first.more);
        state.more(Staged);
        state.sync(&status, tree(true));
        assert_eq!(state.groups[&Staged].nodes.as_ptr(), cached);
        assert_eq!(state.page(Staged).rows.len(), 2 * PAGE);
        assert_eq!(state.page(Changes).rows.len(), PAGE);
        let last = PathBuf::from(format!("dir/{:04}.rs", 2 * PAGE + 2));
        assert_eq!(state.reveal(Changes, &last), Some(2 * PAGE + 3));
        let page = state.page(Changes);
        assert!(!page.more && page.rows.last().unwrap().active);
        state.toggle(Staged, Path::new("dir"));
        let mut other = many("two");
        other
            .changes
            .push(change("one", Changes, "wrong-repository"));
        state.sync(&other, tree(true));
        assert_eq!(state.page(Staged).rows.len(), PAGE);
        assert_eq!(state.page(Changes).total, 2 * PAGE + 3);
        assert_eq!(state.reveal(Changes, Path::new("wrong-repository")), None);
        assert!(state.page(Changes).rows.iter().all(|r| !r.active));
        state.sync(&status, tree(true));
        assert_eq!(state.page(Staged).rows.len(), 1);
        state.toggle(Staged, Path::new("dir"));
        assert_eq!(state.page(Staged).rows.len(), 2 * PAGE);
    }

    #[test]
    fn restore_is_stable_and_prunes_only_missing_folders_in_the_current_root() {
        let mut state = State::default();
        let saved: Vec<(PathBuf, Group, PathBuf)> = vec![
            ("one".into(), Staged, "pkg/deep".into()),
            ("one".into(), Changes, "".into()),
            ("two".into(), Untracked, "docs".into()),
        ];
        let mut input = saved.clone();
        input.push(saved[0].clone());
        input.push(("one".into(), Staged, "old".into()));
        input.push(("one".into(), Staged, "../external".into()));
        state.restore(input);
        let mut status = fixture("one");
        state.sync(&status, Mode::default());
        assert_eq!(state.folded(), saved);
        assert!(state.page(Changes).collapsed);
        state.sync(&status, tree(false));
        assert_eq!(state.page(Staged).rows.len(), 3);
        status
            .changes
            .retain(|c| c.group != Staged || c.path == Path::new("z.rs"));
        state.sync(&status, tree(false));
        assert_eq!(state.folded(), saved[1..]);
        state.sync(&fixture("two"), tree(false));
        assert_eq!(state.page(Untracked).rows.len(), 1);
        state.restore(vec![]);
        assert_eq!(state.page(Untracked).rows.len(), 2);
    }

    #[test]
    fn refresh_tracks_the_file_not_an_old_index_and_replaces_rename_metadata() {
        let mut status = fixture("one");
        let mut state = State::default();
        state.sync(&status, tree(false));
        let path = Path::new("pkg/deep/a.rs");
        assert_eq!(state.reveal(Staged, path), Some(2));
        status.changes[0].previous = Some("previous.rs".into());
        status.changes[0].kind = 'R';
        status.changes.reverse();
        state.sync(&status, tree(false));
        let page = state.page(Staged);
        let row = page.rows.iter().find(|r| r.active).unwrap();
        assert!(
            matches!(&row.entry,Entry::File(c) if c.path==path && c.previous()==Some(Path::new("previous.rs")))
        );
        status.changes.pop();
        state.sync(&status, tree(false));
        assert!(!state.page(Staged).rows.iter().any(|r| r.active));
    }
}
