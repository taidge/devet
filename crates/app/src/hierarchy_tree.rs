//! One prepared hierarchy. Node IDs never change or get recycled. Calls and
//! types share expansion state handling, but only calls carry source sites.
use crate::{
    language::Location,
    lsp::navigation::{Direction, Edge, Item, Range},
};
use serde_json::Value;
use std::{collections::HashMap, path::Path};

const MAX_DEPTH: usize = 32;
const MAX_CHILDREN: usize = 128;
const MAX_NODES: usize = 512; // per direction, including shared roots
const MAX_SITES: usize = 128;

#[derive(Debug)]
pub(super) struct Row {
    pub id: usize,
    pub depth: usize,
    pub name: String,
    pub detail: String,
    pub deprecated: bool,
    pub expanded: bool,
    pub busy: bool,
    pub leaf: bool,
    pub recursive: bool,
    pub sites: usize,
    pub error: Option<String>,
    pub note: Option<String>,
}

struct Node {
    item: Item,
    parent: Option<usize>,
    direction: Option<Direction>,
    depth: usize,
    recursive: bool,
    sites: Vec<Range>,
    limited: bool,
}

enum Branch {
    Loading(u64),
    Failed(String),
    Loaded {
        children: std::ops::Range<usize>,
        expanded: bool,
        limited: bool,
    },
}

pub(super) struct Tree {
    direction: Direction,
    roots: usize,
    nodes: Vec<Node>,
    branches: HashMap<(Direction, usize), Branch>,
}

impl Tree {
    pub fn new(roots: Vec<Item>, direction: Direction) -> Self {
        let limited = roots.len() > MAX_CHILDREN;
        let nodes: Vec<_> = roots
            .into_iter()
            .take(MAX_CHILDREN)
            .enumerate()
            .map(|(i, item)| Node {
                item,
                parent: None,
                direction: None,
                depth: 0,
                recursive: false,
                sites: Vec::new(),
                limited: limited && i + 1 == MAX_CHILDREN,
            })
            .collect();
        Self {
            direction,
            roots: nodes.len(),
            nodes,
            branches: HashMap::new(),
        }
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }

    /// Retain the provider's original roots and successful per-direction
    /// queries. Switching back can re-open a root without another round trip.
    pub fn switch(&mut self, direction: Direction) {
        if direction == self.direction {
            return;
        }
        self.direction = direction;
        self.branches.retain(|&(_, id), state| {
            match state {
                Branch::Loading(_) => return false,
                Branch::Loaded { expanded, .. } if id < self.roots => *expanded = false,
                _ => {}
            }
            true
        });
    }

    fn node(&self, id: usize) -> Option<&Node> {
        self.nodes
            .get(id)
            .filter(|n| n.direction.is_none_or(|d| d == self.direction))
    }

    pub fn item(&self, id: usize) -> Option<&Item> {
        self.node(id).map(|n| &n.item)
    }

    fn remaining(&self) -> usize {
        MAX_NODES.saturating_sub(
            self.nodes
                .iter()
                .filter(|node| node.direction.is_none_or(|d| d == self.direction))
                .count(),
        )
    }

    fn visible(&self, id: usize) -> bool {
        let Some(node) = self.node(id) else {
            return false;
        };
        let mut parent = node.parent;
        while let Some(i) = parent {
            if !matches!(
                self.branches.get(&(self.direction, i)),
                Some(Branch::Loaded { expanded: true, .. })
            ) {
                return false;
            }
            parent = self.nodes[i].parent;
        }
        true
    }

    fn empty_note(&self) -> &'static str {
        match self.direction {
            Direction::Incoming => "No callers",
            Direction::Outgoing => "No outgoing calls",
            Direction::Supertypes => "No supertypes",
            Direction::Subtypes => "No subtypes",
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        let full = self.remaining() == 0;
        let mut rows = Vec::new();
        let mut stack: Vec<_> = (0..self.roots).rev().collect();
        while let Some(id) = stack.pop() {
            let node = &self.nodes[id];
            let branch = self.branches.get(&(self.direction, id));
            let busy = matches!(branch, Some(Branch::Loading(_)));
            let mut row = Row {
                id,
                depth: node.depth,
                name: node.item.name.clone(),
                detail: node.item.detail.clone(),
                deprecated: node.item.deprecated,
                expanded: busy,
                busy,
                leaf: false,
                recursive: node.recursive,
                sites: node.sites.len(),
                error: None,
                note: node.limited.then(|| {
                    if node.parent.is_some() {
                        "Call site limit reached"
                    } else {
                        "Root limit reached"
                    }
                    .to_owned()
                }),
            };
            match branch {
                Some(Branch::Loaded {
                    children,
                    expanded,
                    limited,
                }) => {
                    row.leaf = children.is_empty();
                    row.expanded = *expanded;
                    if *expanded {
                        stack.extend(children.clone().rev());
                    }
                    if *limited {
                        row.note = Some("Hierarchy item limit reached".into());
                    } else if row.leaf {
                        row.note = Some(self.empty_note().into());
                    }
                }
                Some(Branch::Loading(_)) => {}
                _ if row.recursive || node.depth >= MAX_DEPTH || full => {
                    row.leaf = true;
                    row.note = Some(
                        if row.recursive {
                            "Recursive reference"
                        } else if full {
                            "Hierarchy item limit reached"
                        } else {
                            "Depth limit reached"
                        }
                        .into(),
                    );
                }
                Some(Branch::Failed(message)) => row.error = Some(message.clone()),
                None => {}
            }
            rows.push(row);
        }
        rows
    }

    /// Return the exact provider item for a new request. A local collapse
    /// invalidates outstanding replies for the entire hidden subtree.
    pub fn toggle(&mut self, id: usize, token: u64) -> Result<Option<Value>, String> {
        if !self.visible(id) {
            return Err("Hierarchy row is no longer visible".into());
        }
        let key = (self.direction, id);
        match self.branches.get_mut(&key) {
            Some(Branch::Loading(_)) => {
                self.branches.remove(&key);
            }
            Some(Branch::Loaded {
                children, expanded, ..
            }) => {
                if children.start >= children.end {
                    return Ok(None);
                }
                *expanded = !*expanded;
                if !*expanded {
                    let hidden: Vec<_> = self
                        .branches
                        .iter()
                        .filter_map(|(&key, state)| {
                            (matches!(state, Branch::Loading(_)) && !self.visible(key.1))
                                .then_some(key)
                        })
                        .collect();
                    for key in hidden {
                        self.branches.remove(&key);
                    }
                }
            }
            None | Some(Branch::Failed(_)) => {
                let node = &self.nodes[id];
                if node.recursive || node.depth >= MAX_DEPTH || self.remaining() == 0 {
                    return Ok(None);
                }
                self.branches.insert(key, Branch::Loading(token));
                return Ok(Some(node.item.raw.clone()));
            }
        }
        Ok(None)
    }

    fn recursive(&self, parent: usize, item: &Item) -> bool {
        let mut ancestor = Some(parent);
        while let Some(i) = ancestor {
            let node = &self.nodes[i];
            // Opaque provider data can change with every response. Detect
            // recursion only along this path, not across sibling subtrees.
            if node.item.path == item.path
                && node.item.selection.start == item.selection.start
                && node.item.name == item.name
            {
                return true;
            }
            ancestor = node.parent;
        }
        false
    }

    pub fn finish(&mut self, id: usize, token: u64, children: Result<Vec<Edge>, String>) -> bool {
        let key = (self.direction, id);
        if !matches!(self.branches.get(&key), Some(Branch::Loading(active)) if *active == token) {
            return false;
        }
        let mut edges = match children {
            Err(message) => {
                let message = if message.trim().is_empty() {
                    "Could not load hierarchy. Expand to retry.".to_owned()
                } else {
                    message
                };
                self.branches.insert(key, Branch::Failed(message));
                return true;
            }
            Ok(edges) => edges,
        };
        // Some providers send one edge per site. Group the same declaration
        // before applying the row budget, retaining all distinct call points.
        let identity = |item: &Item| {
            (
                item.range.start,
                item.range.end,
                item.selection.start,
                item.kind,
            )
        };
        edges.sort_by(|a, b| {
            a.item
                .path
                .cmp(&b.item.path)
                .then_with(|| identity(&a.item).cmp(&identity(&b.item)))
                .then_with(|| a.item.name.cmp(&b.item.name))
        });
        edges.dedup_by(|b, a| {
            if a.item.path == b.item.path
                && identity(&a.item) == identity(&b.item)
                && a.item.name == b.item.name
            {
                a.sites.append(&mut b.sites);
                true
            } else {
                false
            }
        });
        let depth = self.nodes[id].depth + 1;
        let capacity = self.remaining().min(MAX_CHILDREN);
        let limited = edges.len() > capacity;
        let start = self.nodes.len();
        for Edge { item, mut sites } in edges.into_iter().take(capacity) {
            if matches!(self.direction, Direction::Incoming | Direction::Outgoing) {
                sites.retain(|s| s.start <= s.end);
                sites.sort_unstable_by_key(|r| (r.start, r.end));
                sites.dedup_by_key(|r| r.start);
            } else {
                sites.clear();
            }
            let too_many_sites = sites.len() > MAX_SITES;
            sites.truncate(MAX_SITES);
            sites.shrink_to_fit();
            let recursive = self.recursive(id, &item);
            self.nodes.push(Node {
                recursive,
                item,
                parent: Some(id),
                direction: Some(self.direction),
                depth,
                sites,
                limited: too_many_sites,
            });
        }
        let children = start..self.nodes.len();
        self.branches.insert(
            key,
            Branch::Loaded {
                expanded: !children.is_empty(),
                children,
                limited,
            },
        );
        true
    }

    /// Use the edge's own direction. The other direction's branches are still
    /// cached when an edit takes place, and may refer to the same source.
    fn caller(&self, id: usize) -> &Path {
        let node = &self.nodes[id];
        match (node.direction, node.parent) {
            (Some(Direction::Outgoing), Some(parent)) => &self.nodes[parent].item.path,
            _ => &node.item.path,
        }
    }

    /// Both incoming and outgoing call sites are in the caller. When no
    /// sites exist, including type queries, navigate to the item's definition.
    pub fn preview_ranges(&self, id: usize) -> Option<(&Path, &[Range])> {
        let node = self.node(id)?;
        if node.sites.is_empty() {
            Some((&node.item.path, std::slice::from_ref(&node.item.selection)))
        } else {
            Some((self.caller(id), &node.sites))
        }
    }

    pub fn targets(&self, id: usize) -> Vec<Location> {
        let Some((path, ranges)) = self.preview_ranges(id) else {
            return Vec::new();
        };
        ranges
            .iter()
            .map(|r| Location {
                path: path.to_path_buf(),
                line: r.start.0.saturating_add(1),
                column: r.start.1.saturating_add(1),
            })
            .collect()
    }

    // One slot per declaration followed by its sites, all in permanent node
    // order. Neither visibility nor the current sort of the ranges matters.
    fn slots<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = (usize, bool, usize)> + 'a {
        let matches = move |p: &Path| {
            p == path || (cfg!(windows) && p.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
        };
        self.nodes.iter().enumerate().filter_map(move |(id, node)| {
            let declaration = matches(&node.item.path);
            let sites = if !node.sites.is_empty() && matches(self.caller(id)) {
                node.sites.len()
            } else {
                0
            };
            (declaration || sites > 0).then_some((id, declaration, sites))
        })
    }

    pub fn tracked_ranges(&self, path: &Path) -> Vec<Range> {
        let mut ranges = Vec::new();
        for (id, declaration, sites) in self.slots(path) {
            let node = &self.nodes[id];
            if declaration {
                ranges.push(node.item.selection);
            }
            ranges.extend_from_slice(&node.sites[..sites]);
        }
        ranges
    }

    /// Apply a single file snapshot atomically. Coincident sites must stay
    /// distinct for undo and for the selected call's index. Never rewrite
    /// item.raw, which belongs to the server that prepared this hierarchy.
    pub fn remap_ranges(&mut self, path: &Path, ranges: &[Range]) {
        let slots: Vec<_> = self.slots(path).collect();
        let expected = slots
            .iter()
            .map(|&(_, decl, sites)| usize::from(decl) + sites)
            .sum::<usize>();
        if expected != ranges.len()
            || ranges
                .iter()
                .any(|r| r.start > r.end || r.end.0.max(r.start.1).max(r.end.1) > i32::MAX as usize)
        {
            return;
        }
        let mut at = 0;
        for (id, declaration, sites) in slots {
            let node = &mut self.nodes[id];
            if declaration {
                node.item.selection = ranges[at];
                at += 1;
            }
            if sites > 0 {
                node.sites.copy_from_slice(&ranges[at..at + sites]);
                at += sites;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn site(line: usize, column: usize) -> Range {
        Range {
            start: (line, column),
            end: (line, column + 2),
        }
    }

    fn item(name: &str, file: &str, line: usize) -> Item {
        Item {
            name: name.into(),
            detail: format!("in {file}"),
            kind: 12,
            deprecated: false,
            path: file.into(),
            range: Range {
                start: (line, 0),
                end: (line + 4, 0),
            },
            selection: site(line, 3),
            raw: json!({"name": name, "data": {"session": ["opaque", line]}}),
        }
    }

    fn edge(item: Item) -> Edge {
        Edge {
            item,
            sites: Vec::new(),
        }
    }

    fn tree(direction: Direction) -> Tree {
        Tree::new(vec![item("main", "main.rs", 2)], direction)
    }

    fn expand(tree: &mut Tree, id: usize, children: Vec<Edge>) {
        let raw = tree.item(id).unwrap().raw.clone();
        let token = id as u64 + 100;
        assert_eq!(tree.toggle(id, token).unwrap(), Some(raw));
        assert!(tree.finish(id, token, Ok(children)));
        assert!(!tree.finish(id, token, Ok(Vec::new())));
    }

    #[test]
    fn incoming_groups_sites_sorts_by_file_then_range_and_preserves_provider_payload() {
        let mut tree = tree(Direction::Incoming);
        let caller = item("caller", "a.rs", 4);
        let mut early = item("earlier", "a.rs", 0);
        early.deprecated = true;
        expand(
            &mut tree,
            0,
            vec![
                edge(item("later", "b.rs", 0)),
                Edge {
                    item: caller.clone(),
                    sites: vec![site(6, 7), site(5, 4)],
                },
                edge(early),
                Edge {
                    item: caller,
                    sites: vec![site(5, 4), site(6, 1)],
                },
            ],
        );
        let rows = tree.rows();
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["main", "earlier", "caller", "later"]
        );
        assert!(rows[0].expanded && rows[1].deprecated);
        assert_eq!(rows[2].detail, "in a.rs");
        assert_eq!(rows[2].sites, 3);
        assert_eq!(
            tree.targets(2),
            [(6, 5), (7, 2), (7, 8)].map(|(line, column)| Location {
                path: "a.rs".into(),
                line,
                column
            })
        );
        expand(&mut tree, 2, vec![edge(item("nested", "c.rs", 2))]);
        let visible: Vec<_> = tree.rows().into_iter().map(|r| (r.id, r.depth)).collect();
        assert_eq!(visible, [(0, 0), (1, 1), (2, 1), (4, 2), (3, 1)]);
        assert_eq!(tree.item(2).unwrap().raw["data"]["session"][0], "opaque");
    }

    #[test]
    fn outgoing_sites_use_immediate_parent_and_missing_sites_fall_back_to_definition() {
        let mut tree = tree(Direction::Outgoing);
        expand(
            &mut tree,
            0,
            vec![Edge {
                item: item("a", "a.rs", 5),
                sites: vec![site(3, 12)],
            }],
        );
        expand(
            &mut tree,
            1,
            vec![
                Edge {
                    item: item("b", "b.rs", 8),
                    sites: vec![site(7, 9)],
                },
                edge(item("c", "c.rs", 5)),
            ],
        );
        for (id, path, line, column) in [
            (0, "main.rs", 3, 4),
            (1, "main.rs", 4, 13),
            (2, "a.rs", 8, 10),
            (3, "c.rs", 6, 4),
        ] {
            assert_eq!(
                tree.targets(id),
                [Location {
                    path: path.into(),
                    line,
                    column
                }]
            );
        }
        assert!(tree.targets(88).is_empty());
        assert!(tree.toggle(88, 8).is_err());
    }

    #[test]
    fn incoming_preview_tracks_sites_and_definition_even_when_collapsed() {
        let mut tree = tree(Direction::Incoming);
        let caller = item("caller", "source.rs", 5);
        let raw = caller.raw.clone();
        expand(
            &mut tree,
            0,
            vec![Edge {
                item: caller,
                sites: vec![site(7, 2), site(6, 13)],
            }],
        );
        let path = Path::new("source.rs");
        let old = tree.tracked_ranges(path);
        assert_eq!(old, [site(5, 3), site(6, 13), site(7, 2)]);
        assert_eq!(tree.preview_ranges(1), Some((path, &old[1..])));
        assert!(tree.preview_ranges(99).is_none());
        assert!(tree.toggle(0, 20).unwrap().is_none());
        let point = Range {
            start: (9, 9),
            end: (9, 9),
        };
        let next = [site(8, 3), point, point];
        tree.remap_ranges(path, &next);
        assert_eq!(tree.tracked_ranges(path), next);
        assert!(tree.toggle(0, 21).unwrap().is_none());
        assert_eq!(tree.item(1).unwrap().selection, next[0]);
        assert_eq!(tree.rows()[1].sites, 2);
        assert_eq!(tree.preview_ranges(1), Some((path, &next[1..])));
        assert_eq!(
            tree.targets(1),
            vec![
                Location {
                    path: path.to_path_buf(),
                    line: 10,
                    column: 10,
                };
                2
            ]
        );
        tree.remap_ranges(path, &old);
        assert_eq!(tree.preview_ranges(1), Some((path, &old[1..])));
        assert_eq!(tree.toggle(1, 22).unwrap(), Some(raw));
        assert_eq!(tree.tracked_ranges(Path::new("main.rs")), [site(2, 3)]);
    }

    #[test]
    fn cached_outgoing_edges_track_their_immediate_caller_across_direction_switches() {
        let mut tree = tree(Direction::Outgoing);
        let main = Path::new("main.rs");
        let other = Path::new("helper.rs");
        expand(
            &mut tree,
            0,
            vec![Edge {
                item: item("helper", "helper.rs", 10),
                sites: vec![site(3, 5), site(4, 6)],
            }],
        );
        expand(
            &mut tree,
            1,
            vec![Edge {
                item: item("nested", "main.rs", 30),
                sites: vec![site(11, 2), site(13, 3)],
            }],
        );
        assert_eq!(
            tree.tracked_ranges(main),
            [site(2, 3), site(3, 5), site(4, 6), site(30, 3)]
        );
        assert_eq!(
            tree.tracked_ranges(other),
            [site(10, 3), site(11, 2), site(13, 3)]
        );
        tree.switch(Direction::Incoming);
        assert!(tree.preview_ranges(1).is_none());
        expand(
            &mut tree,
            0,
            vec![Edge {
                item: item("parent", "helper.rs", 1),
                sites: vec![site(2, 5)],
            }],
        );
        let updated = [
            site(21, 3),
            site(22, 4),
            site(23, 6),
            site(8, 2),
            site(9, 5),
        ];
        tree.remap_ranges(other, &updated);
        let moved = [site(6, 4), site(7, 5), site(9, 7), site(32, 4)];
        tree.remap_ranges(main, &moved);
        assert_eq!(tree.preview_ranges(3), Some((other, &updated[4..])));
        assert_eq!(tree.item(3).unwrap().selection, updated[3]);
        tree.switch(Direction::Outgoing);
        assert!(tree.toggle(0, 40).unwrap().is_none());
        assert_eq!(tree.preview_ranges(0), Some((main, &moved[..1])));
        assert_eq!(tree.preview_ranges(1), Some((main, &moved[1..3])));
        assert_eq!(tree.preview_ranges(2), Some((other, &updated[1..3])));
        assert_eq!(tree.item(1).unwrap().selection, updated[0]);
        assert_eq!(tree.item(2).unwrap().selection, moved[3]);
        assert_eq!(
            tree.targets(2)[1],
            Location {
                path: other.into(),
                line: 24,
                column: 7
            }
        );
        assert_eq!(tree.tracked_ranges(other), updated);
    }

    #[test]
    fn type_nodes_use_selection_only_and_stale_remaps_are_atomic() {
        let mut tree = tree(Direction::Supertypes);
        let path = Path::new("main.rs");
        expand(
            &mut tree,
            0,
            vec![Edge {
                item: item("Base", "main.rs", 12),
                sites: vec![site(100, 0)],
            }],
        );
        tree.switch(Direction::Subtypes);
        let mut old = tree.tracked_ranges(path);
        old[0] = site(18, 3);
        expand(&mut tree, 0, vec![edge(item("Derived", "main.rs", 0))]);
        let initial = [site(2, 3), site(12, 3), site(0, 3)];
        assert_eq!(tree.tracked_ranges(path), initial);
        tree.remap_ranges(path, &old);
        let reversed = Range {
            start: (2, 4),
            end: (2, 1),
        };
        tree.remap_ranges(path, &[site(33, 4), site(44, 5), reversed]);
        assert_eq!(tree.tracked_ranges(path), initial);
        let changed = [site(7, 8), site(14, 2), site(1, 4)];
        tree.remap_ranges(path, &changed);
        assert_eq!(tree.preview_ranges(2), Some((path, &changed[2..])));
        assert_eq!(tree.targets(2)[0].column, 5);
        tree.switch(Direction::Supertypes);
        assert!(tree.toggle(0, 35).unwrap().is_none());
        assert_eq!(tree.preview_ranges(1), Some((path, &changed[1..2])));
        assert_eq!(tree.targets(1)[0].line, 15);
        assert_eq!(tree.targets(0)[0].line, 8);
    }

    #[test]
    fn switches_reuse_successful_loads_but_reject_old_requests() {
        let mut tree = tree(Direction::Supertypes);
        expand(
            &mut tree,
            0,
            vec![Edge {
                item: item("Parent", "base.rs", 11),
                sites: vec![site(99, 99)],
            }],
        );
        assert_eq!(tree.rows()[1].sites, 0);
        assert_eq!(tree.targets(1)[0].line, 12);
        assert!(tree.toggle(1, 20).unwrap().is_some());
        tree.switch(Direction::Subtypes);
        assert_eq!(tree.direction(), Direction::Subtypes);
        assert!(tree.item(1).is_none());
        assert!(tree.toggle(0, 21).unwrap().is_some());
        assert!(!tree.finish(1, 20, Ok(vec![])));
        assert!(tree.finish(0, 21, Ok(vec![edge(item("Child", "child.rs", 3))])));
        assert_eq!(tree.rows()[1].name, "Child");
        tree.switch(Direction::Supertypes);
        assert_eq!(tree.rows().len(), 1);
        assert!(tree.toggle(0, 22).unwrap().is_none());
        assert_eq!(tree.rows()[1].name, "Parent");
        assert!(!tree.rows()[1].busy);
        assert!(!tree.finish(1, 20, Ok(vec![])));
    }

    #[test]
    fn retries_and_collapses_only_invalidate_affected_tokens() {
        let mut tree = Tree::new(
            vec![item("a", "x", 0), item("b", "y", 1)],
            Direction::Incoming,
        );
        expand(&mut tree, 0, vec![edge(item("child", "child.rs", 0))]);
        assert!(tree.toggle(2, 30).unwrap().is_some());
        assert!(tree.toggle(1, 31).unwrap().is_some());
        assert!(tree.toggle(0, 32).unwrap().is_none());
        assert_eq!(tree.rows().len(), 2);
        assert!(tree.toggle(2, 33).is_err());
        assert!(!tree.finish(2, 30, Ok(vec![])));
        assert!(tree.finish(1, 31, Err("temporarily unavailable".into())));
        let failed = &tree.rows()[1];
        assert!(!failed.busy && !failed.leaf);
        assert_eq!(failed.error.as_deref(), Some("temporarily unavailable"));
        assert!(tree.toggle(1, 34).unwrap().is_some());
        assert!(tree.rows()[1].busy && tree.rows()[1].error.is_none());
        assert!(tree.toggle(1, 35).unwrap().is_none());
        assert!(tree.toggle(1, 36).unwrap().is_some());
        assert!(!tree.finish(1, 34, Err("stale".into())));
        assert!(tree.finish(1, 36, Ok(Vec::new())));
        let empty = &tree.rows()[1];
        assert!(empty.leaf && !empty.expanded);
        assert_eq!(empty.note.as_deref(), Some("No callers"));
        assert!(tree.toggle(1, 37).unwrap().is_none());
        assert!(tree.toggle(0, 38).unwrap().is_none());
        assert!(tree.toggle(2, 39).unwrap().is_some());
        assert!(!tree.finish(2, 30, Ok(vec![])));
    }

    #[test]
    fn mutual_recursion_is_a_navigable_leaf_even_when_provider_data_changes() {
        let mut tree = tree(Direction::Outgoing);
        let mut back = tree.item(0).unwrap().clone();
        back.raw = json!({"data": "different"});
        expand(&mut tree, 0, vec![edge(item("other", "other.rs", 0))]);
        expand(
            &mut tree,
            1,
            vec![
                Edge {
                    item: back,
                    sites: vec![site(1, 5)],
                },
                edge(item("main", "main.rs", 42)),
            ],
        );
        let rows = tree.rows();
        assert!(rows[2].recursive && rows[2].leaf);
        assert!(!rows[3].recursive && !rows[3].leaf);
        assert!(tree.toggle(2, 7).unwrap().is_none());
        assert_eq!(tree.targets(2)[0].path, std::path::Path::new("other.rs"));
    }

    #[test]
    fn depth_child_and_site_budgets_have_visible_feedback() {
        let mut deep = tree(Direction::Subtypes);
        for id in 0..MAX_DEPTH {
            expand(&mut deep, id, vec![edge(item("node", "file.rs", id))]);
        }
        assert!(deep.rows()[MAX_DEPTH].leaf);
        assert!(deep.toggle(MAX_DEPTH, 200).unwrap().is_none());

        let mut wide = tree(Direction::Incoming);
        let mut edges: Vec<_> = (0..MAX_CHILDREN + 5)
            .map(|n| edge(item("node", "a.rs", n)))
            .collect();
        edges[0].sites = (0..MAX_SITES + 1).map(|n| site(n, 0)).collect();
        expand(&mut wide, 0, edges);
        let rows = wide.rows();
        assert_eq!(rows.len(), 1 + MAX_CHILDREN);
        assert!(rows[0].note.is_some() && rows[1].note.is_some());
        assert_eq!(wide.targets(1).len(), MAX_SITES);
        for id in 1..4 {
            expand(
                &mut wide,
                id,
                (0..MAX_CHILDREN)
                    .map(|n| edge(item("nested", "b.rs", n)))
                    .collect(),
            );
        }
        assert_eq!(wide.rows().len(), MAX_NODES);
        assert!(wide.toggle(4, 200).unwrap().is_none());
        wide.switch(Direction::Outgoing);
        assert!(wide.toggle(0, 201).unwrap().is_some());
    }
}
