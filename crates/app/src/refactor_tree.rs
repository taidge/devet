//! Two immutable projections over the same provider-indexed selection.
//! Every node owns a contiguous range of leaves in its projection, including
//! collapsed descendants. Its key is independent of the visible row number.
use super::*;
use std::collections::BTreeMap;

type Edit = (usize, usize);

pub(in crate::app::services::refactor) struct Structure {
    files: Layout,
    types: Option<Layout>,
}

struct Layout {
    order: Vec<Edit>,
    nodes: Vec<Node>,
}

struct Node {
    key: usize,
    depth: usize,
    kind: Kind,
    members: Range<usize>,
}

enum Kind {
    All,
    Category(String, bool),
    File(usize),
    Edit(usize, usize),
}

impl Node {
    fn target(&self) -> Option<(usize, Option<usize>)> {
        match self.kind {
            Kind::File(file) => Some((file, None)),
            Kind::Edit(file, index) => Some((file, Some(index))),
            _ => None,
        }
    }

    fn branch(&self) -> bool {
        matches!(self.kind, Kind::File(_) | Kind::Category(..))
    }
}

impl Layout {
    fn new(total: usize) -> Self {
        Self {
            order: Vec::with_capacity(total),
            nodes: vec![Node {
                key: 0,
                depth: 0,
                kind: Kind::All,
                members: 0..total,
            }],
        }
    }

    fn append(&mut self, entries: &[Edit], bases: &[usize], mut next: Option<&mut usize>) {
        let depth = if next.is_some() { 2 } else { 1 };
        for group in entries.chunk_by(|a, b| a.0 == b.0) {
            let file = group[0].0;
            let key = if let Some(key) = next.as_deref_mut() {
                *key += 1;
                *key
            } else {
                bases[file]
            };
            let start = self.order.len();
            self.nodes.push(Node {
                key,
                depth,
                kind: Kind::File(file),
                members: start..start + group.len(),
            });
            for &(file, index) in group {
                let leaf = self.order.len();
                self.order.push((file, index));
                self.nodes.push(Node {
                    key: bases[file] + 1 + index,
                    depth: depth + 1,
                    kind: Kind::Edit(file, index),
                    members: leaf..leaf + 1,
                });
            }
        }
    }
}

impl Structure {
    pub(super) fn build(
        edit: &Value,
        originals: &[Original],
        notes: &HashMap<Edit, (String, bool)>,
    ) -> Self {
        let mut order = Vec::new();
        for (file, changes) in groups(edit).enumerate() {
            let mut indexes = (0..changes.len()).collect::<Vec<_>>();
            indexes.sort_by_cached_key(|&i| {
                let start = &changes[i]["range"]["start"];
                (start["line"].as_u64(), start["character"].as_u64(), i)
            });
            order.push((file, indexes));
        }
        order.sort_by(|a, b| originals[a.0].path.cmp(&originals[b.0].path));
        Self::project(order, notes)
    }

    // Both text-only and resource previews pass the display order here.
    // Keys are always allocated in the original file and leaf order.
    pub(in crate::app::services::refactor) fn project(
        order: Vec<(usize, Vec<usize>)>,
        notes: &HashMap<Edit, (String, bool)>,
    ) -> Self {
        let mut bases = vec![0; order.len()];
        for (file, indices) in &order {
            bases[*file] = 1 + indices.len();
        }
        let mut next = 0;
        for base in &mut bases {
            let size = *base;
            *base = next + 1;
            next += size;
        }
        let entries = order
            .into_iter()
            .flat_map(|(file, indices)| indices.into_iter().map(move |i| (file, i)))
            .collect::<Vec<_>>();
        let mut files = Layout::new(entries.len());
        files.append(&entries, &bases, None);

        // A real annotation called "Other" remains distinct from the
        // unannotated fallback. Different annotation IDs may share a label.
        let mut categories: BTreeMap<Option<&str>, (bool, Vec<Edit>)> = BTreeMap::new();
        for entry in entries {
            let note = notes.get(&entry);
            let category = categories
                .entry(note.map(|(label, _)| label.as_str()))
                .or_default();
            category.0 |= note.is_some_and(|(_, required)| *required);
            category.1.push(entry);
        }
        let types = (categories.len() > 1).then(|| {
            let mut categories = categories.into_iter().collect::<Vec<_>>();
            categories.sort_by_cached_key(|(name, (required, _))| {
                (!*required, name.unwrap_or("Other").to_lowercase())
            });
            let mut layout = Layout::new(files.order.len());
            for (name, (required, group)) in categories {
                let start = layout.order.len();
                next += 1;
                layout.nodes.push(Node {
                    key: next,
                    depth: 1,
                    kind: Kind::Category(name.unwrap_or("Other").into(), required),
                    members: start..start + group.len(),
                });
                layout.append(&group, &bases, Some(&mut next));
            }
            layout
        });
        Self { files, types }
    }

    pub(in crate::app::services::refactor) fn grouped(&self) -> bool {
        self.types.is_some()
    }

    pub(in crate::app::services::refactor) fn view<'a>(
        &'a self,
        by_type: bool,
        collapsed: &'a HashSet<usize>,
    ) -> View<'a> {
        let layout = self
            .types
            .as_ref()
            .filter(|_| by_type)
            .unwrap_or(&self.files);
        View { layout, collapsed }
    }
}

pub(in crate::app::services::refactor) struct View<'a> {
    layout: &'a Layout,
    collapsed: &'a HashSet<usize>,
}

impl<'a> View<'a> {
    fn visible_nodes(&self) -> impl Iterator<Item = &Node> {
        let mut hidden_below = usize::MAX;
        self.layout.nodes.iter().filter(move |node| {
            if node.depth > hidden_below {
                return false;
            }
            hidden_below = if self.collapsed.contains(&node.key) {
                node.depth
            } else {
                usize::MAX
            };
            true
        })
    }

    pub(in crate::app::services::refactor) fn tree(&self) -> BTreeMap<usize, (Option<bool>, bool)> {
        self.visible_nodes()
            .map(|node| {
                let expanded = node.branch().then(|| !self.collapsed.contains(&node.key));
                (node.key, (expanded, node.target().is_some()))
            })
            .collect()
    }

    pub(in crate::app::services::refactor) fn branch(&self, key: usize) -> bool {
        self.visible_nodes()
            .any(|node| node.key == key && node.branch())
    }

    pub(in crate::app::services::refactor) fn target(
        &self,
        key: usize,
    ) -> Option<(usize, Option<usize>)> {
        self.visible_nodes().find(|node| node.key == key)?.target()
    }

    pub(in crate::app::services::refactor) fn members(&self, key: usize) -> Option<&'a [Edit]> {
        let node = self.visible_nodes().find(|node| node.key == key)?;
        Some(&self.layout.order[node.members.clone()])
    }

    pub(in crate::app::services::refactor) fn rows(
        &self,
        id: u64,
        selected: &[Vec<bool>],
        file_label: impl Fn(usize, String) -> (String, String),
        leaf: impl Fn(usize, usize) -> (String, String),
    ) -> Vec<Item> {
        self.visible_nodes()
            .map(|node| {
                let entries = &self.layout.order[node.members.clone()];
                let count = entries
                    .iter()
                    .filter(|&&(file, index)| selected[file][index])
                    .count();
                let total = entries.len();
                let icon = if count == 0 {
                    "ref-off"
                } else if count == total {
                    "ref-on"
                } else {
                    "ref-mixed"
                };
                let counts = || format!("{count}/{total} selected");
                let (label, detail) = match &node.kind {
                    Kind::All => ("All edits".to_owned(), counts()),
                    Kind::Category(name, required) => {
                        let detail = if *required {
                            format!("Confirm · {}", counts())
                        } else {
                            counts()
                        };
                        (name.clone(), detail)
                    }
                    Kind::File(file) => file_label(*file, counts()),
                    Kind::Edit(file, index) => leaf(*file, *index),
                };
                Item {
                    label,
                    detail,
                    depth: node.depth,
                    icon: icon.into(),
                    active: false,
                    action: Action::ReviewEdit(id, node.key),
                }
            })
            .collect()
    }
}

impl RefactorPreview {
    fn view(&self) -> View<'_> {
        self.structure.view(self.by_type, &self.collapsed)
    }

    pub(in crate::app) fn grouping(&self) -> Option<bool> {
        self.structure.grouped().then_some(self.by_type)
    }

    pub(in crate::app) fn set_grouping(&mut self, by_type: bool) {
        self.by_type = by_type && self.structure.grouped();
    }

    pub(in crate::app) fn tree(&self) -> BTreeMap<usize, (Option<bool>, bool)> {
        self.view().tree()
    }

    pub(in crate::app) fn fold(&mut self, key: usize, expanded: bool) {
        if self.view().branch(key) {
            if expanded {
                self.collapsed.remove(&key);
            } else {
                self.collapsed.insert(key);
            }
        }
    }

    pub(in crate::app) fn target(&self, key: usize) -> Option<(usize, Option<usize>)> {
        self.view().target(key)
    }

    pub(in crate::app) fn rows(&self, id: u64) -> Vec<Item> {
        let edits = groups(&self.edit).collect::<Vec<_>>();
        self.view().rows(
            id,
            &self.selected,
            |file, counts| {
                let path = &self.originals[file].path;
                let relative = path.strip_prefix(&self.root).unwrap_or(path);
                (visible(&relative.to_string_lossy()), counts)
            },
            |file, index| {
                let (label, mut detail) = summary(&edits[file][index]);
                if let Some((note, required)) = self.annotations.get(&(file, index)) {
                    let marker = if *required { "Confirm · " } else { "" };
                    detail = format!("{marker}{note} · {detail}");
                }
                (label, detail)
            },
        )
    }

    pub(in crate::app) fn toggle(&mut self, app: &App, key: usize) -> Result<String, String> {
        self.check_context(app)?;
        let entries = self.view().members(key).ok_or(STALE)?;
        let select = !entries
            .iter()
            .all(|&(file, index)| self.selected[file][index]);
        let mut next = self.selected.clone();
        for &(file, index) in entries {
            next[file][index] = select;
        }
        // Keep the original flags if the subset would exceed preview bounds.
        self.update_selection(app, next)
    }
}
