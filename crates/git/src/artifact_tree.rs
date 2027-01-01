//! A repository's immutable reference snapshot and its keyboard/expansion state.
use super::{Artifact, Catalog, Movement, RefKind, Row};
use std::collections::{HashMap, HashSet};

const PAGE: usize = 10;

/// Preorder and search text only change when the Git snapshot changes.
struct Node {
    row: Row,
    parent: Option<usize>,
    search: String,
}

#[derive(Default)]
pub struct Tree {
    artifacts: HashMap<String, Artifact>,
    nodes: Vec<Node>,
    collapsed: HashSet<String>,
    filtered_collapsed: HashSet<String>,
    query: String,
    rows: Vec<Row>,
    selected: Option<usize>,
    // Keep the user's choice when a temporary filter hides it.
    focus: Option<String>,
    filtered_focus: Option<String>,
}

impl Tree {
    /// Remap only the remembered UI state. The next catalog read supplies
    /// authoritative refs and object IDs, including a possible missing tip.
    pub fn remote_changed(&mut self, old: &str, new: Option<&str>) {
        fn remap(id: String, old: &str, new: Option<&str>) -> Option<String> {
            for prefix in ["refs/remotes/", "folder:Remote/"] {
                if let Some(rest) = id
                    .strip_prefix(prefix)
                    .and_then(|name| name.strip_prefix(old))
                    && (rest.is_empty() || rest.starts_with('/'))
                {
                    return new.map(|name| format!("{prefix}{name}{rest}"));
                }
            }
            Some(id)
        }
        for selection in [&mut self.focus, &mut self.filtered_focus] {
            *selection = selection.take().and_then(|id| remap(id, old, new));
        }
        for folders in [&mut self.collapsed, &mut self.filtered_collapsed] {
            *folders = folders
                .drain()
                .filter_map(|id| remap(id, old, new))
                .collect();
        }
    }

    pub fn replace(&mut self, catalog: Catalog) {
        self.artifacts = catalog
            .entries
            .into_iter()
            .map(|entry| (entry.reference.id.clone(), entry))
            .collect();
        self.nodes.clear();
        for (kind, title) in [
            (RefKind::Local, "Local"),
            (RefKind::Remote, "Remote"),
            (RefKind::Tag, "Tags"),
        ] {
            let mut entries: Vec<_> = self
                .artifacts
                .values()
                .filter(|a| a.reference.kind == kind)
                .collect();
            entries.sort_unstable_by(|a, b| {
                a.reference
                    .name
                    .cmp(&b.reference.name)
                    .then_with(|| a.reference.id.cmp(&b.reference.id))
            });
            append_group(&mut self.nodes, kind, title, &entries);
        }
        let folders: HashSet<_> = self
            .nodes
            .iter()
            .filter(|n| n.row.expanded.is_some())
            .map(|n| n.row.id.as_str())
            .collect();
        self.collapsed.retain(|id| folders.contains(id.as_str()));
        self.filtered_collapsed
            .retain(|id| folders.contains(id.as_str()));
        if self
            .focus
            .as_ref()
            .is_none_or(|id| !self.artifacts.contains_key(id) && !folders.contains(id.as_str()))
        {
            self.focus = self
                .nodes
                .iter()
                .find(|n| n.row.current)
                .map(|n| n.row.id.clone());
        }
        self.refresh();
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn selected(&self) -> Option<&Row> {
        self.rows.get(self.selected?)
    }

    pub fn artifact(&self, id: &str) -> Option<&Artifact> {
        self.artifacts.get(id)
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn filter(&mut self, query: &str) {
        if self.query != query {
            self.query = query.into();
            self.filtered_collapsed.clear();
            // Enter after typing should open a match, even when a collapsed
            // group was selected before filtering.
            self.filtered_focus = self
                .selected()
                .filter(|r| r.expanded.is_none())
                .map(|r| r.id.clone());
            self.refresh();
        }
    }

    pub fn select(&mut self, id: &str) -> bool {
        let Some(i) = self.rows.iter().position(|row| row.id == id) else {
            return false;
        };
        self.pick(i);
        true
    }

    fn pick(&mut self, i: usize) {
        if let Some(previous) = self.selected {
            self.rows[previous].selected = false;
        }
        self.selected = Some(i);
        self.rows[i].selected = true;
        self.remember(self.rows[i].id.clone());
    }

    fn remember(&mut self, id: String) {
        if self.query.trim().is_empty() {
            self.focus = Some(id);
        } else {
            self.filtered_focus = Some(id);
        }
    }

    pub fn toggle(&mut self, id: &str) {
        let Some(expanded) = self
            .rows
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.expanded)
        else {
            return;
        };
        self.remember(id.into());
        let folded = if self.query.trim().is_empty() {
            &mut self.collapsed
        } else {
            &mut self.filtered_collapsed
        };
        if expanded {
            folded.insert(id.into());
        } else {
            folded.remove(id);
        }
        self.refresh();
    }

    pub fn collapse_all(&mut self) {
        let folded = if self.query.trim().is_empty() {
            &mut self.collapsed
        } else {
            &mut self.filtered_collapsed
        };
        folded.extend(
            self.nodes
                .iter()
                .filter(|n| n.row.expanded.is_some())
                .map(|n| n.row.id.clone()),
        );
        self.refresh();
    }

    pub fn reveal_current(&mut self) {
        if let Some(index) = self.nodes.iter().position(|n| n.row.current) {
            self.reveal_index(index);
        }
    }

    /// Reveal an exact leaf, including the namespace. A deleted or stale
    /// target leaves the user's current filter and selection intact.
    pub fn reveal_ref(&mut self, id: &str) {
        let Some(index) = self
            .nodes
            .iter()
            .position(|n| n.row.expanded.is_none() && n.row.id == id)
        else {
            return;
        };
        self.reveal_index(index);
    }

    fn reveal_index(&mut self, index: usize) {
        let current = &self.nodes[index];
        self.focus = Some(current.row.id.clone());
        self.query.clear();
        self.filtered_collapsed.clear();
        self.filtered_focus = None;
        let mut parent = current.parent;
        while let Some(i) = parent {
            self.collapsed.remove(&self.nodes[i].row.id);
            parent = self.nodes[i].parent;
        }
        self.refresh();
    }

    pub fn navigate(&mut self, movement: Movement) {
        let Some(i) = self.selected else { return };
        let row = &self.rows[i];
        let last = self.rows.len() - 1;
        let next = match movement {
            Movement::Home => 0,
            Movement::End => last,
            Movement::Up => i.saturating_sub(1),
            Movement::Down => (i + 1).min(last),
            Movement::PageUp => i.saturating_sub(PAGE),
            Movement::PageDown => (i + PAGE).min(last),
            Movement::Left if row.expanded != Some(true) => self.rows[..i]
                .iter()
                .rposition(|r| r.depth < row.depth)
                .unwrap_or(i),
            Movement::Right if row.expanded == Some(true) => {
                if self.rows.get(i + 1).is_some_and(|r| r.depth > row.depth) {
                    i + 1
                } else {
                    i
                }
            }
            Movement::Right if row.expanded.is_none() => i,
            Movement::Left | Movement::Right => {
                let id = row.id.clone();
                self.toggle(&id);
                return;
            }
        };
        self.pick(next);
    }

    fn refresh(&mut self) {
        let query = self.query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        let folded = if terms.is_empty() {
            &self.collapsed
        } else {
            &self.filtered_collapsed
        };
        let focus = if terms.is_empty() {
            &self.focus
        } else {
            &self.filtered_focus
        };
        // Count matching leaves bottom-up, independently of the fold state.
        let mut counts = vec![0usize; self.nodes.len()];
        let mut wanted = None;
        for (i, node) in self.nodes.iter().enumerate().rev() {
            if node.row.expanded.is_none() && terms.iter().all(|term| node.search.contains(*term)) {
                counts[i] = 1;
            }
            let count = counts[i];
            if let Some(p) = node.parent {
                counts[p] += count;
            }
            if focus.as_ref() == Some(&node.row.id) && count > 0 {
                wanted = Some(i);
            }
        }
        // A hidden selection resolves to the closest visible folded ancestor.
        let mut ancestor = wanted;
        while let Some(i) = ancestor {
            ancestor = self.nodes[i].parent;
            if let Some(p) = ancestor
                && folded.contains(&self.nodes[p].row.id)
            {
                wanted = Some(p);
            }
        }
        self.rows.clear();
        self.selected = None;
        let mut hidden_below = usize::MAX;
        for (i, node) in self.nodes.iter().enumerate() {
            if counts[i] == 0 || node.row.depth > hidden_below {
                continue;
            }
            let mut row = node.row.clone();
            hidden_below = usize::MAX;
            if let Some(expanded) = &mut row.expanded {
                *expanded = !folded.contains(&row.id);
                row.detail = counts[i].to_string();
                if !*expanded {
                    hidden_below = row.depth;
                }
            }
            if wanted == Some(i) {
                self.selected = Some(self.rows.len());
            }
            self.rows.push(row);
        }
        if self.selected.is_none() && !self.rows.is_empty() {
            self.selected = Some(
                self.rows
                    .iter()
                    .position(|row| row.expanded.is_none())
                    .unwrap_or(0),
            );
        }
        if let Some(index) = self.selected {
            self.rows[index].selected = true;
            self.remember(self.rows[index].id.clone());
        }
    }
}

fn folder(id: String, kind: RefKind, depth: usize, label: String, parent: Option<usize>) -> Node {
    Node {
        row: Row {
            id,
            kind,
            depth,
            label,
            detail: String::new(),
            expanded: Some(true),
            current: false,
            selected: false,
            can_switch: false,
        },
        parent,
        search: String::new(),
    }
}

/// Every slash prefix occupies a contiguous range of sorted Git ref names.
/// Its first and last entries give the entire common folder chain. Use an
/// explicit stack so deeply nested refs cannot exhaust the call stack.
fn append_group(nodes: &mut Vec<Node>, kind: RefKind, title: &str, entries: &[&Artifact]) {
    if entries.is_empty() {
        return;
    }
    let group = nodes.len();
    nodes.push(folder(
        format!("group:{title}"),
        kind,
        0,
        title.into(),
        None,
    ));
    let mut pending = vec![(entries, 0, group)];
    while let Some((siblings, offset, parent)) = pending.pop() {
        let Some(&entry) = siblings.first() else {
            continue;
        };
        let name = &entry.reference.name;
        let depth = nodes[parent].row.depth + 1;
        if let Some(slash) = name[offset..].find('/') {
            let mut end = offset + slash + 1;
            let prefix = &name[..end];
            let count = siblings.partition_point(|s| s.reference.name.starts_with(prefix));
            let (children, rest) = siblings.split_at(count);
            let last = &children[count - 1].reference.name;
            for part in name[end..].split_inclusive('/') {
                if !part.ends_with('/') || !last[end..].starts_with(part) {
                    break;
                }
                end += part.len();
            }
            pending.push((rest, offset, parent));
            pending.push((children, end, nodes.len()));
            nodes.push(folder(
                format!("folder:{title}/{}", &name[..end - 1]),
                kind,
                depth,
                name[offset..end - 1].into(),
                Some(parent),
            ));
        } else {
            pending.push((&siblings[1..], offset, parent));
            let detail = detail(entry);
            let reference = &entry.reference;
            let search =
                format!("{title} {} {} {detail}", reference.id, reference.oid).to_lowercase();
            nodes.push(Node {
                row: Row {
                    id: reference.id.clone(),
                    kind,
                    depth,
                    label: name[offset..].into(),
                    detail,
                    expanded: None,
                    current: entry.current,
                    selected: false,
                    can_switch: !entry.current && entry.branch.is_some() && kind != RefKind::Tag,
                },
                parent: Some(parent),
                search,
            });
        }
    }
}

fn detail(entry: &Artifact) -> String {
    let oid = &entry.reference.oid;
    let upstream = entry
        .branch
        .as_ref()
        .map(|b| b.upstream.as_str())
        .unwrap_or_default();
    let tracking = format!("{upstream} {}", entry.tracking);
    let date = date(entry.timestamp);
    [
        date.as_str(),
        oid.get(..8).unwrap_or(oid),
        tracking.trim(),
        entry.subject.trim(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

// UTC civil date from the Unix day count. March-based Gregorian years put
// the leap day at the end of each year, within a 146097-day, 400-year era.
fn date(seconds: i64) -> String {
    let days = seconds.div_euclid(86400) + 719468;
    let era = days.div_euclid(146097);
    let day = days.rem_euclid(146097);
    let year = (day - day / 1460 + day / 36524 - day / 146096) / 365;
    let ordinal = day - (365 * year + year / 4 - year / 100);
    let m = (5 * ordinal + 2) / 153;
    let d = ordinal - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let y = era * 400 + year + i64::from(month <= 2);
    format!("{y:04}-{month:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Branch, history::Reference};
    use RefKind::{Local, Remote, Tag};

    fn item(kind: RefKind, name: &str) -> Artifact {
        let prefix = match kind {
            Local => "heads",
            Remote => "remotes",
            Tag => "tags",
        };
        let oid = "abcd0123456789deadbeef".to_owned();
        let current = name == "main" && kind == Local;
        Artifact {
            reference: Reference {
                kind,
                name: name.into(),
                id: format!("refs/{prefix}/{name}"),
                oid: oid.clone(),
            },
            branch: (kind != Tag).then(|| Branch {
                name: name.into(),
                remote: kind == Remote,
                oid,
                upstream: if current {
                    "origin/main".into()
                } else {
                    String::new()
                },
            }),
            current,
            timestamp: 1_700_000_000,
            tracking: if current {
                "ahead 2".into()
            } else {
                String::new()
            },
            subject: if current {
                "修正 Groß".into()
            } else {
                "Other".into()
            },
        }
    }

    fn catalog() -> Catalog {
        Catalog {
            entries: vec![
                item(Tag, "main"),
                item(Remote, "origin/team/新功能"),
                item(Local, "main"),
                item(Local, "team/新功能/b"),
                item(Local, "team/新功能/a"),
            ],
        }
    }

    fn selected(tree: &Tree) -> &Row {
        assert_eq!(tree.rows().iter().filter(|row| row.selected).count(), 1);
        let row = tree.selected().unwrap();
        assert!(row.selected);
        row
    }

    #[test]
    fn remote_rename_carries_selection_and_fold_state_across_catalog_refresh() {
        let snapshot = |name: &str| Catalog {
            entries: vec![
                item(Local, "main"),
                item(Remote, &format!("{name}/main")),
                item(Remote, &format!("{name}/team/a")),
                item(Remote, &format!("{name}/team/b")),
                item(Remote, "origin2/topic"),
            ],
        };
        let mut tree = Tree::default();
        tree.replace(snapshot("origin"));
        tree.toggle("folder:Remote/origin/team");
        assert!(tree.select("refs/remotes/origin/main"));
        tree.remote_changed("origin", Some("company"));
        tree.replace(snapshot("company"));
        assert_eq!(selected(&tree).id, "refs/remotes/company/main");
        assert!(
            tree.rows()
                .iter()
                .any(|r| r.id == "folder:Remote/company/team" && r.expanded == Some(false))
        );
        assert!(tree.select("refs/remotes/origin2/topic"));
        tree.remote_changed("origin", None);
        tree.replace(snapshot("company"));
        assert_eq!(selected(&tree).id, "refs/remotes/origin2/topic");
        tree.remote_changed("company", None);
        tree.replace(snapshot("company"));
        assert!(
            tree.rows()
                .iter()
                .any(|r| r.id == "refs/remotes/company/team/b")
        );
    }

    #[test]
    fn references_are_distinct_and_chains_compress_without_swallowing_leaves() {
        let mut tree = Tree::default();
        tree.replace(catalog());
        let labels: Vec<_> = tree
            .rows()
            .iter()
            .map(|r| (r.depth, r.label.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                (0, "Local"),
                (1, "main"),
                (1, "team/新功能"),
                (2, "a"),
                (2, "b"),
                (0, "Remote"),
                (1, "origin/team"),
                (2, "新功能"),
                (0, "Tags"),
                (1, "main"),
            ]
        );
        let row = selected(&tree);
        assert!(row.current && !row.can_switch);
        assert_eq!(row.id, "refs/heads/main");
        assert_eq!(
            row.detail,
            "2023-11-14 · abcd0123 · origin/main ahead 2 · 修正 Groß"
        );
        assert_eq!(tree.rows()[0].detail, "3");
        assert!(tree.rows()[7].can_switch && tree.rows()[4].can_switch);
        assert!(!tree.rows()[9].can_switch);
        assert_eq!(tree.artifact("refs/tags/main").unwrap().reference.kind, Tag);
        assert!(tree.artifact("main").is_none());
        assert!(tree.artifact(&tree.rows()[2].id).is_none());
    }

    #[test]
    fn filtering_opens_matching_paths_without_mutating_the_original_selection_or_folds() {
        let mut tree = Tree::default();
        tree.replace(catalog());
        tree.collapse_all();
        assert_eq!(tree.rows().len(), 3);
        assert!(!tree.select("refs/heads/main"));
        tree.filter(" LOCAL  新功能/A ");
        assert_eq!(selected(&tree).id, "refs/heads/team/新功能/a");
        assert_eq!(tree.rows().len(), 3);
        assert_eq!(tree.rows()[0].detail, "1");
        tree.navigate(Movement::Left);
        tree.navigate(Movement::Left);
        assert_eq!(tree.rows().len(), 2);
        tree.filter("GROß 修正 89DEAD origin/main");
        assert!(selected(&tree).current);
        tree.filter("refs/tags/main");
        assert_eq!(selected(&tree).kind, Tag);
        tree.filter("no matching row!");
        assert!(tree.rows().is_empty() && tree.selected().is_none());
        tree.navigate(Movement::Up);
        tree.filter("");
        assert_eq!(tree.rows().len(), 3);
        assert_eq!(selected(&tree).label, "Local");
        assert_eq!(selected(&tree).expanded, Some(false));
    }

    #[test]
    fn reveal_expands_only_the_ancestors_and_is_scoped_to_one_repository() {
        let mut first = Tree::default();
        let mut second = Tree::default();
        let mut snapshot = catalog();
        for artifact in &mut snapshot.entries {
            artifact.current = artifact.reference.name == "team/新功能/b";
        }
        first.replace(snapshot.clone());
        second.replace(snapshot);
        first.collapse_all();
        first.filter("Tags");
        assert_eq!(first.query(), "Tags");
        first.reveal_current();
        assert!(first.query().is_empty());
        assert_eq!(selected(&first).id, "refs/heads/team/新功能/b");
        assert!(!selected(&first).can_switch);
        assert!(
            first
                .rows()
                .iter()
                .filter(|r| r.kind != Local)
                .all(|r| r.expanded == Some(false))
        );
        assert_eq!(second.rows().len(), 10);
        assert!(selected(&second).current);
    }

    #[test]
    fn reveal_uses_the_exact_leaf_and_preserves_filters_if_the_target_disappeared() {
        let mut tree = Tree::default();
        tree.replace(catalog());
        tree.collapse_all();
        tree.filter("other");
        tree.reveal_ref("refs/heads/absent");
        assert_eq!(tree.query(), "other");
        tree.reveal_ref("refs/tags/main");
        assert_eq!(tree.query(), "");
        assert_eq!(selected(&tree).id, "refs/tags/main");
        assert!(!selected(&tree).current);
        tree.reveal_ref("refs/heads/team/新功能/b");
        assert_eq!(selected(&tree).id, "refs/heads/team/新功能/b");
    }

    #[test]
    fn navigation_moves_by_parent_child_page_and_clamps_at_both_ends() {
        let mut tree = Tree::default();
        tree.replace(catalog());
        tree.navigate(Movement::Home);
        tree.navigate(Movement::Up);
        assert_eq!(selected(&tree).label, "Local");
        tree.navigate(Movement::Left);
        assert_eq!(selected(&tree).expanded, Some(false));
        tree.navigate(Movement::Right);
        assert_eq!(selected(&tree).expanded, Some(true));
        tree.navigate(Movement::Right);
        assert!(selected(&tree).current);
        tree.navigate(Movement::Down);
        tree.navigate(Movement::Right);
        assert_eq!(selected(&tree).label, "a");
        tree.navigate(Movement::Left);
        assert_eq!(selected(&tree).label, "team/新功能");
        tree.navigate(Movement::End);
        tree.navigate(Movement::Down);
        assert_eq!(selected(&tree).id, "refs/tags/main");
        tree.replace(Catalog {
            entries: (0..25).map(|i| item(Tag, &format!("v{i:02}"))).collect(),
        });
        tree.navigate(Movement::Home);
        tree.navigate(Movement::PageDown);
        assert_eq!(selected(&tree).label, "v09");
        tree.navigate(Movement::PageUp);
        assert_eq!(selected(&tree).label, "Tags");
    }

    #[test]
    fn refresh_preserves_stable_ids_and_drops_removed_refs_and_folder_state() {
        let mut tree = Tree::default();
        tree.replace(catalog());
        let folder = tree.rows()[2].id.clone();
        tree.toggle(&folder);
        assert!(tree.select("refs/tags/main"));
        let mut snapshot = catalog();
        snapshot.entries.reverse();
        snapshot.entries.push(item(Local, "team/other"));
        tree.replace(snapshot);
        assert_eq!(selected(&tree).id, "refs/tags/main");
        assert_eq!(
            tree.rows()
                .iter()
                .find(|r| r.id == folder)
                .unwrap()
                .expanded,
            Some(false)
        );
        assert!(!tree.select("refs/heads/team/新功能/b"));
        tree.replace(Catalog {
            entries: vec![item(Local, "main")],
        });
        assert!(selected(&tree).current);
        assert!(tree.artifact("refs/tags/main").is_none());
        tree.replace(catalog());
        assert!(tree.select("refs/heads/team/新功能/b"));
        tree.replace(Catalog::default());
        tree.collapse_all();
        tree.reveal_current();
        assert!(tree.rows().is_empty() && tree.selected().is_none());
    }

    #[test]
    fn civil_dates_cover_leap_year_and_pre_epoch_days() {
        assert_eq!(date(-1), "1969-12-31");
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
    }
}
