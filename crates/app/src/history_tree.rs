//! Changed paths for a single, immutable history snapshot. The two layouts
//! share file identities but retain their own row order and page limits.
use super::{File, GROUP_SIZE};
use crate::git::tree::{Node, build_history};
use std::{collections::HashSet, path::Path};

#[derive(Default)]
pub(super) struct Paths {
    layouts: [Layout; 2],
    tree: bool,
    // Index in History.files, never an index in the sorted presentation.
    selected: Option<usize>,
}

#[derive(Default)]
struct Layout {
    nodes: Vec<Node>,
    // Indices in the complete preorder, independent of the current page.
    visible: Vec<usize>,
    folded: HashSet<usize>,
    limit: usize,
}

fn depth(node: &Node) -> usize {
    match node {
        Node::Folder { depth, .. } | Node::File { depth, .. } => *depth,
    }
}

impl Layout {
    fn project(&mut self) {
        self.visible.clear();
        let mut hidden_below = None;
        for (i, node) in self.nodes.iter().enumerate() {
            let level = depth(node);
            if hidden_below.is_some_and(|parent| level > parent) {
                continue;
            }
            self.visible.push(i);
            hidden_below = self.folded.contains(&i).then_some(level);
        }
    }

    fn directory(&self, path: &Path) -> Result<usize, String> {
        self.visible
            .iter()
            .take(self.limit)
            .copied()
            .find(
                |&i| matches!(&self.nodes[i], Node::Folder { path: folder, .. } if folder == path),
            )
            .ok_or_else(|| "This directory is no longer visible in history".into())
    }

    fn locate(&mut self, file: usize, expand: bool) -> Option<usize> {
        let row = self
            .nodes
            .iter()
            .position(|node| matches!(node, Node::File { index, .. } if *index == file))?;
        if expand && !self.folded.is_empty() {
            // Walk backwards to the nearest shallower folder at each level.
            // This also handles compact paths without decoding their labels.
            let mut level = depth(&self.nodes[row]);
            let mut changed = false;
            for (i, node) in self.nodes[..row].iter().enumerate().rev() {
                if level == 0 {
                    break;
                }
                if let Node::Folder { depth, .. } = node
                    && *depth < level
                {
                    changed |= self.folded.remove(&i);
                    level = *depth;
                }
            }
            if changed {
                self.project();
            }
        }
        let position = self.visible.binary_search(&row).ok()?;
        self.limit = self.limit.max((position / GROUP_SIZE + 1) * GROUP_SIZE);
        Some(position)
    }
}

impl Paths {
    pub(super) fn reset(&mut self, files: &[File], tree: bool) {
        *self = Self::default();
        self.mode(files, tree);
    }

    pub(super) fn mode(&mut self, files: &[File], tree: bool) {
        if self.tree == tree && self.layout().limit != 0 {
            return;
        }
        self.tree = tree;
        let layout = &mut self.layouts[usize::from(tree)];
        // Build each sort order at most once until the next snapshot.
        if layout.limit == 0 {
            layout.nodes = build_history(files, tree);
            layout.limit = GROUP_SIZE;
            layout.visible.extend(0..layout.nodes.len());
        }
        if let Some(file) = self.selected {
            layout.locate(file, false);
        }
    }

    fn layout(&self) -> &Layout {
        &self.layouts[usize::from(self.tree)]
    }

    fn layout_mut(&mut self) -> &mut Layout {
        &mut self.layouts[usize::from(self.tree)]
    }

    pub(super) fn page(&self) -> impl Iterator<Item = (&Node, bool)> {
        let layout = self.layout();
        layout.visible.iter().take(layout.limit).map(move |&i| {
            let node = &layout.nodes[i];
            let marked = match node {
                Node::Folder { .. } => layout.folded.contains(&i),
                Node::File { index, .. } => self.selected == Some(*index),
            };
            (node, marked)
        })
    }

    pub(super) fn more(&self) -> bool {
        let layout = self.layout();
        layout.visible.len() > layout.limit
    }

    /// Review the complete snapshot in the same order as the selected layout.
    /// A collapsed path or an unloaded page must not truncate View All.
    pub(super) fn ordered_files(&self, files: &[File]) -> Vec<File> {
        self.layout()
            .nodes
            .iter()
            .filter_map(|node| match node {
                Node::File { index, .. } => Some(files[*index].clone()),
                Node::Folder { .. } => None,
            })
            .collect()
    }

    pub(super) fn extend(&mut self) {
        if self.more() {
            self.layout_mut().limit += GROUP_SIZE;
        }
    }

    pub(super) fn toggle(&mut self, path: &Path) -> Result<(), String> {
        let layout = self.layout_mut();
        let i = layout.directory(path)?;
        if !layout.folded.remove(&i) {
            layout.folded.insert(i);
        }
        layout.project();
        Ok(())
    }

    pub(super) fn folder(&self, path: &Path) -> Result<Vec<usize>, String> {
        let layout = self.layout();
        let i = layout.directory(path)?;
        let level = depth(&layout.nodes[i]);
        // Validate the clicked row above, but enumerate the entire snapshot,
        // including collapsed descendants and files outside the loaded page.
        Ok(layout.nodes[i + 1..]
            .iter()
            .take_while(|child| depth(child) > level)
            .filter_map(|child| match child {
                Node::File { index, .. } => Some(*index),
                Node::Folder { .. } => None,
            })
            .collect())
    }

    pub(super) fn collapse_all(&mut self, fold: bool) {
        if !self.tree {
            return;
        }
        let layout = self.layout_mut();
        layout.folded.clear();
        if fold {
            layout.folded.extend(
                layout
                    .nodes
                    .iter()
                    .enumerate()
                    .filter_map(|(i, node)| matches!(node, Node::Folder { .. }).then_some(i)),
            );
        }
        layout.project();
    }

    pub(super) fn select(&mut self, index: usize) -> Result<(), String> {
        if !self
            .page()
            .any(|(node, _)| matches!(node, Node::File { index: i, .. } if *i == index))
        {
            return Err("This file is no longer visible in history".into());
        }
        self.selected = Some(index);
        Ok(())
    }

    pub(super) fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub(super) fn reveal(&mut self) -> Option<usize> {
        let selected = self.selected?;
        self.layout_mut().locate(selected, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> File {
        File {
            path: path.into(),
            previous: None,
            kind: 'M',
        }
    }

    fn selected(paths: &Paths) -> Option<usize> {
        paths.page().find_map(|(node, marked)| match node {
            Node::File { index, .. } if marked => Some(*index),
            _ => None,
        })
    }

    fn folded(paths: &Paths, dir: &str) -> Option<bool> {
        paths.page().find_map(|(node, marked)| match node {
            Node::Folder { path, .. } if path == Path::new(dir) => Some(marked),
            _ => None,
        })
    }

    #[test]
    fn pagination_and_selection_use_original_indices_across_layouts() {
        let count = GROUP_SIZE * 2 + 1;
        let files: Vec<_> = (0..count)
            .rev()
            .map(|i| file(&format!("src/item{i}")))
            .collect();
        let mut p = Paths::default();
        p.reset(&files, false);
        assert_eq!(p.page().count(), GROUP_SIZE);
        let ordered = p.ordered_files(&files);
        assert_eq!(ordered.len(), count);
        assert_eq!(ordered[2].path, Path::new("src/item2"));
        assert_eq!(ordered[10].path, Path::new("src/item10"));
        assert!(p.more());
        p.select(count - 1).unwrap();
        assert!(p.select(0).is_err());
        assert_eq!(selected(&p), Some(count - 1));
        p.extend();
        assert_eq!(p.page().count(), GROUP_SIZE * 2);
        assert!(p.select(0).is_err());
        p.extend();
        assert!(!p.more());
        p.select(0).unwrap();
        assert_eq!(p.reveal(), Some(count - 1));
        p.mode(&files, true);
        assert_eq!(p.reveal(), Some(count));
        assert_eq!(selected(&p), Some(0));
        assert_eq!(p.page().count(), count + 1);
        p.mode(&files, false);
        assert_eq!(p.page().count(), count);
        assert_eq!(selected(&p), Some(0));
    }

    #[test]
    fn directory_includes_unloaded_descendants_but_a_hidden_directory_cannot_act() {
        let mut files: Vec<_> = (0..GROUP_SIZE).map(|i| file(&format!("a/f{i}"))).collect();
        files.push(file("b/child"));
        let a = Path::new("a");
        let b = Path::new("b");
        let mut p = Paths::default();
        p.reset(&files, true);
        let all: Vec<_> = (0..GROUP_SIZE).collect();
        assert_eq!(p.folder(a).unwrap(), all);
        assert!(p.select(GROUP_SIZE - 1).is_err());
        assert!(p.folder(b).is_err());
        assert!(p.toggle(b).is_err());
        p.toggle(a).unwrap();
        assert_eq!(p.folder(a).unwrap(), all);
        assert_eq!(p.folder(b).unwrap(), [GROUP_SIZE]);
        assert!(!p.more());
        p.select(GROUP_SIZE).unwrap();
        p.toggle(a).unwrap();
        assert!(p.more());
        assert!(p.folder(b).is_err());
        assert_eq!(selected(&p), None);
        assert_eq!(p.reveal(), Some(GROUP_SIZE + 2));
        assert_eq!(selected(&p), Some(GROUP_SIZE));
        assert!(!p.more());
    }

    #[test]
    fn reveal_opens_only_selected_ancestors_and_preserves_other_folds() {
        let files = [
            file("src/peer/a.rs"),
            file("src/nested/深/target.rs"),
            file("src/local.rs"),
            file("other/README"),
        ];
        let mut p = Paths::default();
        p.reset(&files, true);
        p.collapse_all(true);
        assert_eq!(folded(&p, "src"), Some(true));
        assert_eq!(p.folder(Path::new("src")).unwrap(), [1, 0, 2]);
        assert!(p.folder(Path::new("src/nested/深")).is_err());
        assert!(p.select(1).is_err());
        p.mode(&files, false);
        assert!(p.folder(Path::new("src")).is_err());
        assert!(p.toggle(Path::new("src")).is_err());
        p.select(1).unwrap();
        p.mode(&files, true);
        assert_eq!(folded(&p, "src"), Some(true));
        assert_eq!(selected(&p), None);
        let position = p.reveal().unwrap();
        assert!(matches!(
            p.page().nth(position),
            Some((Node::File { index: 1, .. }, true))
        ));
        assert_eq!(folded(&p, "src"), Some(false));
        assert_eq!(folded(&p, "src/nested/深"), Some(false));
        assert_eq!(folded(&p, "src/peer"), Some(true));
        assert_eq!(folded(&p, "other"), Some(true));
        p.collapse_all(false);
        assert_eq!(folded(&p, "src/peer"), Some(false));
        assert_eq!(selected(&p), Some(1));
    }

    #[test]
    fn folder_scope_uses_destination_and_excludes_same_named_file() {
        let files = [
            File {
                previous: Some("old/child".into()),
                kind: 'R',
                ..file("new/child")
            },
            file("new"),
            file("newer/sibling"),
            file("old/other"),
        ];
        let mut p = Paths::default();
        p.reset(&files, true);
        assert_eq!(p.folder(Path::new("new")).unwrap(), [0]);
        assert_eq!(p.folder(Path::new("old")).unwrap(), [3]);
        p.toggle(Path::new("new")).unwrap();
        assert!(p.select(0).is_err());
        p.select(1).unwrap();
        assert_eq!(selected(&p), Some(1));
        assert!(p.folder(Path::new("new/child")).is_err());
    }

    #[test]
    fn reset_invalidates_both_cached_orders_folds_selection_and_page_sizes() {
        let mut p = Paths::default();
        assert_eq!(p.page().count(), 0);
        assert!(!p.more());
        let files = vec![file("before/f")];
        p.reset(&files, false);
        p.select(0).unwrap();
        p.mode(&files, true);
        p.collapse_all(true);
        let replacement: Vec<_> = (0..GROUP_SIZE + 1)
            .map(|i| file(&format!("after/{i}")))
            .collect();
        p.reset(&replacement, true);
        assert_eq!(p.reveal(), None);
        assert_eq!(folded(&p, "after"), Some(false));
        assert_eq!(p.page().count(), GROUP_SIZE);
        assert!(p.toggle(Path::new("before")).is_err());
        assert!(p.folder(Path::new("before")).is_err());
        p.extend();
        p.mode(&replacement, false);
        assert_eq!(p.page().count(), GROUP_SIZE);
        assert_eq!(selected(&p), None);
        p.extend();
        p.reset(&replacement, false);
        assert_eq!(p.page().count(), GROUP_SIZE);
        p.reset(&[], true);
        p.extend();
        p.collapse_all(true);
        assert!(p.select(0).is_err());
        assert!(p.toggle(Path::new("")).is_err());
        assert!(!p.more());
        assert_eq!(p.page().count(), 0);
    }
}
