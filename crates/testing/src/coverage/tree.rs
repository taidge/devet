use super::{File, Report, Row, Sort, Stats};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet},
    ffi::OsStr,
    path::{Path, PathBuf},
};

// Borrow the report's paths, including directory prefixes. Only materialized
// rows need owned paths and labels.
struct Node<'a> {
    path: &'a Path,
    file: Option<&'a File>,
    children: BTreeMap<&'a OsStr, Node<'a>>,
    stats: Stats,
}

impl<'a> Node<'a> {
    fn new(path: &'a Path) -> Self {
        Self {
            path,
            file: None,
            children: BTreeMap::new(),
            stats: Stats::default(),
        }
    }

    fn insert(&mut self, path: &'a Path, file: &'a File) {
        let Some(parts) = path.strip_prefix(self.path).ok() else {
            return;
        };
        let depth = parts.components().count();
        if depth == 0 || depth > super::parse::MAX_DEPTH {
            return;
        }
        let chain: Vec<_> = path.ancestors().take(depth).collect();
        let mut node = self;
        for prefix in chain.into_iter().rev() {
            let Some(name) = prefix.file_name() else {
                return;
            };
            node = node
                .children
                .entry(name)
                .or_insert_with(|| Node::new(prefix));
            node.stats += file.stats;
        }
        node.file = Some(file);
    }

    fn only_child(&self) -> Option<&Self> {
        if self.children.len() == 1 {
            self.children.values().next()
        } else {
            None
        }
    }
}

struct View<'a> {
    rows: Vec<Row>,
    sort: Sort,
    collapsed: &'a HashSet<PathBuf>,
    expanded: &'a HashSet<PathBuf>,
}

impl View<'_> {
    fn children(&mut self, parent: &Node<'_>, depth: usize) {
        let mut children: Vec<_> = parent.children.values().collect();
        children.sort_by_cached_key(|n| {
            n.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        });
        if self.sort == Sort::Coverage {
            children.sort_by(|a, b| {
                b.stats
                    .total()
                    .percent()
                    .total_cmp(&a.stats.total().percent())
            });
        }
        for mut child in children {
            if depth == 0 && parent.children.len() == 1 {
                // Skip a common leading path. One reported file is a top-level row.
                while let Some(only) = child.only_child() {
                    child = only;
                }
            }
            let mut label = child
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            while let Some(folder) = child.only_child().filter(|n| n.file.is_none()) {
                child = folder;
                label.push('/');
                label.push_str(&child.path.file_name().unwrap_or_default().to_string_lossy());
            }
            self.rows.push(Row {
                path: child.path.to_owned(),
                label,
                depth,
                line: None,
                folder: child.file.is_none(),
                expandable: child.file.is_none_or(|file| !file.functions.is_empty()),
                stats: child.stats,
            });
            if let Some(file) = child.file {
                if self.expanded.contains(child.path) {
                    self.functions(child.path, file, depth + 1);
                }
            } else if !self.collapsed.contains(child.path) {
                self.children(child, depth + 1);
            }
        }
    }

    fn functions(&mut self, path: &Path, file: &File, depth: usize) {
        let mut functions: Vec<_> = file.functions.iter().collect();
        match self.sort {
            Sort::Location => functions.sort_by_key(|f| f.line),
            Sort::Name | Sort::Coverage => {
                functions.sort_by_cached_key(|f| f.label.to_lowercase());
                if self.sort == Sort::Coverage {
                    functions.sort_by_key(|f| Reverse(f.hits));
                    functions.sort_by(|a, b| {
                        b.stats
                            .total()
                            .percent()
                            .total_cmp(&a.stats.total().percent())
                    });
                }
            }
        }
        self.rows.extend(functions.into_iter().map(|f| Row {
            path: path.to_owned(),
            label: f.label.clone(),
            depth,
            line: Some(f.line),
            folder: false,
            expandable: false,
            stats: f.stats,
        }));
    }
}

impl Report {
    pub fn rows(
        &self,
        root: &Path,
        sort: Sort,
        collapsed: &HashSet<PathBuf>,
        expanded_files: &HashSet<PathBuf>,
    ) -> Vec<Row> {
        let root = dunce::simplified(root);
        let canonical;
        let base: &Path = if self.files.keys().all(|path| path.starts_with(root)) {
            root
        } else {
            let Ok(path) = dunce::canonicalize(root) else {
                return Vec::new();
            };
            canonical = path;
            &canonical
        };
        let mut tree = Node::new(base);
        for (path, file) in &self.files {
            tree.insert(path, file);
        }
        let mut view = View {
            rows: Vec::new(),
            sort,
            collapsed,
            expanded: expanded_files,
        };
        view.children(&tree, 0);
        view.rows
    }
}
