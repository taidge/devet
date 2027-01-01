//! A flat, fully expanded view. Row indices always address the input slice.
use super::*;
use std::{borrow::Cow, cmp::Ordering, ffi::OsStr, path::Path};

fn status(kind: char) -> &'static str {
    match kind {
        'A' => "Added",
        'U' => "Conflict",
        'C' => "Copied",
        'D' => "Deleted",
        'M' => "Modified",
        'R' => "Renamed",
        'T' => "Type Changed",
        '?' => "Untracked",
        _ => "Unknown",
    }
}

// Compare runs of digits by magnitude without parsing into a fixed-size
// integer. Only break ties by padding length once the entire name matches.
fn natural(mut a: &[u8], mut b: &[u8]) -> Ordering {
    fn number(bytes: &[u8]) -> (&[u8], &[u8]) {
        let n = bytes.iter().take_while(|c| c.is_ascii_digit()).count();
        let (digits, rest) = bytes.split_at(n);
        let zeros = digits.iter().take_while(|&&c| c == b'0').count();
        (&digits[zeros..], rest)
    }
    let padding = a.len().cmp(&b.len());
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (left, rest_a) = number(a);
            let (right, rest_b) = number(b);
            let cmp = left.len().cmp(&right.len()).then_with(|| left.cmp(right));
            if cmp != Ordering::Equal {
                return cmp;
            }
            (a, b) = (rest_a, rest_b);
        } else if x == y {
            a = &a[1..];
            b = &b[1..];
        } else {
            return x.cmp(&y);
        }
    }
    a.len().cmp(&b.len()).then(padding)
}

struct Name<'a> {
    raw: &'a OsStr,
    folded: Cow<'a, str>,
}

impl<'a> Name<'a> {
    fn new(raw: &'a OsStr) -> Self {
        let text = raw.to_string_lossy();
        let folded = if text.is_ascii() && !text.bytes().any(|c| c.is_ascii_uppercase()) {
            text
        } else {
            Cow::Owned(text.to_lowercase())
        };
        Self { raw, folded }
    }

    fn compare(&self, other: &Self) -> Ordering {
        natural(self.folded.as_bytes(), other.folded.as_bytes())
            // Case variants must stay in distinct contiguous subtrees.
            .then_with(|| other.raw.cmp(self.raw))
    }
}

struct Resource<'a> {
    index: usize,
    dirs: Vec<Name<'a>>,
    file: Name<'a>,
    status: &'static str,
}

impl Resource<'_> {
    fn compare_path(&self, other: &Self, tree: bool) -> Ordering {
        for (a, b) in self.dirs.iter().zip(&other.dirs) {
            let cmp = a.compare(b);
            if cmp != Ordering::Equal {
                return cmp;
            }
        }
        // At the first file/directory boundary the list places files first.
        // The tree does the reverse, independent of the list sort setting.
        let order = self.dirs.len().cmp(&other.dirs.len());
        let order = if tree { order.reverse() } else { order };
        order.then_with(|| self.file.compare(&other.file))
    }
}

pub fn build(changes: &[Change], group: Group, mode: Mode) -> Vec<Node> {
    let paths = changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.group == group)
        .map(|(index, c)| (index, c.path.as_path(), c.kind));
    build_rows(paths, mode)
}

/// Use destination paths for renames. The original slice remains in Git
/// order so each leaf can open its diff, including the previous path.
pub fn build_history(files: &[crate::history::File], tree: bool) -> Vec<Node> {
    let paths = files
        .iter()
        .enumerate()
        .map(|(index, f)| (index, f.path.as_path(), f.kind));
    build_rows(
        paths,
        Mode {
            tree,
            compact: true,
            sort: Sort::Path,
        },
    )
}

fn build_rows<'a>(paths: impl Iterator<Item = (usize, &'a Path, char)>, mode: Mode) -> Vec<Node> {
    let mut files: Vec<_> = paths
        .map(|(index, path, kind)| Resource {
            index,
            dirs: if mode.tree || mode.sort != Sort::Name {
                path.parent()
                    .into_iter()
                    .flat_map(|p| p.iter())
                    .map(Name::new)
                    .collect()
            } else {
                Vec::new()
            },
            file: Name::new(path.file_name().unwrap_or_default()),
            status: status(kind),
        })
        .collect();
    files.sort_by(|a, b| match mode.sort {
        _ if mode.tree => a.compare_path(b, true),
        Sort::Path => a.compare_path(b, false),
        Sort::Name => a.file.compare(&b.file),
        Sort::Status => a
            .status
            .cmp(b.status)
            .then_with(|| a.compare_path(b, false)),
    });
    if mode.tree {
        tree(&files, mode.compact)
    } else {
        files
            .into_iter()
            .map(|f| Node::File {
                index: f.index,
                depth: 0,
            })
            .collect()
    }
}

/// Sorted descendants occupy one interval per folder. Each path component
/// is visited at most once when finding the ends of those intervals. Keep
/// only the open intervals on a heap stack, including for very deep paths.
fn tree(files: &[Resource<'_>], compact: bool) -> Vec<Node> {
    let mut rows = Vec::with_capacity(files.len());
    let mut open: Vec<(usize, usize)> = Vec::new(); // (physical depth, exclusive file end)
    let mut path = PathBuf::new();
    for (i, file) in files.iter().enumerate() {
        while let Some(&(depth, end)) = open.last() {
            if i < end {
                break;
            }
            open.pop();
            let parent = open.last().map_or(0, |&(depth, _)| depth);
            for _ in parent..depth {
                path.pop();
            }
        }
        let (mut part, mut limit) = open.last().copied().unwrap_or((0, files.len()));
        while part < file.dirs.len() {
            let start = part;
            let name = file.dirs[part].raw;
            let mut end = i + 1;
            while end < limit && files[end].dirs.get(part).is_some_and(|d| d.raw == name) {
                end += 1;
            }
            part += 1;
            // Equal first and last child directories imply the entire
            // interval descends through that single child, with no files.
            if compact {
                while part < file.dirs.len()
                    && files[end - 1]
                        .dirs
                        .get(part)
                        .is_some_and(|d| d.raw == file.dirs[part].raw)
                {
                    part += 1;
                }
            }
            let mut label = String::new();
            for dir in &file.dirs[start..part] {
                path.push(dir.raw);
                if !label.is_empty() {
                    label.push('/');
                }
                label.push_str(&dir.raw.to_string_lossy());
            }
            rows.push(Node::Folder {
                path: path.clone(),
                label,
                depth: open.len(),
                count: end - i,
            });
            open.push((part, end));
            limit = end;
        }
        rows.push(Node::File {
            index: file.index,
            depth: open.len(),
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::File;

    fn change(path: &str, kind: char) -> Change {
        Change {
            repository: Path::new("repo").into(),
            group: Group::Changes,
            path: path.into(),
            kind,
            previous: None,
            index: String::new(),
        }
    }

    fn file(index: usize, depth: usize) -> Node {
        Node::File { index, depth }
    }

    fn folder(path: &str, label: &str, depth: usize, count: usize) -> Node {
        Node::Folder {
            path: path.into(),
            label: label.into(),
            depth,
            count,
        }
    }

    fn tree_mode(compact: bool) -> Mode {
        Mode {
            tree: true,
            compact,
            sort: Sort::Status,
        }
    }

    fn order(changes: &[Change], sort: Sort) -> Vec<usize> {
        build(
            changes,
            Group::Changes,
            Mode {
                sort,
                ..Mode::default()
            },
        )
        .into_iter()
        .map(|node| match node {
            Node::File { index, depth: 0 } => index,
            _ => panic!("unexpected list row"),
        })
        .collect()
    }

    fn history(path: &str, kind: char) -> File {
        File {
            path: path.into(),
            previous: None,
            kind,
        }
    }

    #[test]
    fn history_list_preserves_git_indices_and_orders_by_destination_path() {
        let files = [
            history("lib10/a", 'D'),
            File {
                previous: Some("old/name".into()),
                ..history("lib2/项10", 'R')
            },
            history("root12", 'A'),
            history("lib2/项2", 'M'),
            history("lib2/dir/file", 'A'),
            history("root3", 'M'),
        ];
        let rows = build_history(&files, false);
        assert_eq!(
            rows,
            [
                file(5, 0),
                file(2, 0),
                file(3, 0),
                file(1, 0),
                file(4, 0),
                file(0, 0)
            ]
        );
        assert_eq!(files[1].previous.as_deref(), Some(Path::new("old/name")));
        assert!(build_history(&[], false).is_empty());
    }

    #[test]
    fn history_tree_compacts_chains_and_counts_only_current_paths() {
        let files = [
            history("src/子目录/deep/file10", 'D'),
            history("README", 'M'),
            File {
                previous: Some("z/old.rs".into()),
                ..history("src/子目录/deep/file2", 'R')
            },
            history("src/子目录/root", 'A'),
            history("src", 'D'),
        ];
        assert_eq!(
            build_history(&files, true),
            [
                folder("src/子目录", "src/子目录", 0, 3),
                folder("src/子目录/deep", "deep", 1, 2),
                file(2, 2),
                file(0, 2),
                file(3, 1),
                file(1, 0),
                file(4, 0),
            ]
        );
        assert!(build_history(&[], true).is_empty());
    }

    #[test]
    fn list_path_prefers_files_but_name_preserves_the_order_of_equal_names() {
        let changes = [
            change("z/a.txt", 'M'),
            change("b.txt", 'M'),
            change("a/c.txt", 'M'),
            change("a/deep/a.txt", 'M'),
            change("a/a.txt", 'M'),
        ];
        assert_eq!(order(&changes, Sort::Path), [1, 4, 2, 3, 0]);
        assert_eq!(order(&changes, Sort::Name), [0, 3, 4, 1, 2]);
        assert_eq!(order(&changes, Sort::Status), [1, 4, 2, 3, 0]);
        assert!(build(&changes, Group::Staged, tree_mode(false)).is_empty());
    }

    #[test]
    fn status_uses_labels_and_numeric_path_order_without_integer_limits() {
        let changes = [
            change("z", 'U'),
            change("a", 'M'),
            change("名10.txt", 'D'),
            change("名02.txt", 'D'),
            change("名2.txt", 'D'),
            change("z", 'A'),
            change("名10000000000000000000000000000000000000000.txt", 'D'),
            change("名9999999999999999999999999999999999999999.txt", 'D'),
            change("file", 'C'),
            change("file", 'T'),
            change("file", 'R'),
        ];
        assert_eq!(
            order(&changes, Sort::Status),
            [5, 0, 8, 4, 3, 2, 7, 6, 1, 10, 9]
        );
        assert!(natural(b"file02.3", b"file2.10").is_lt());
        assert!(natural(b"file0", b"file00").is_lt());
    }

    #[test]
    fn compact_tree_counts_all_descendants_but_never_merges_across_a_file() {
        let changes = [
            change("lib10/file", 'A'),
            change("lib2/src/深/层/file10", 'D'),
            change("lib2/src/深/层/file2", 'U'),
            change("lib2/src/a", 'M'),
            change("a", 'A'),
            change("lib2/README", 'A'),
        ];
        let compact = build(&changes, Group::Changes, tree_mode(true));
        assert_eq!(
            compact,
            [
                folder("lib2", "lib2", 0, 4),
                folder("lib2/src", "src", 1, 3),
                folder("lib2/src/深/层", "深/层", 2, 2),
                file(2, 3),
                file(1, 3),
                file(3, 2),
                file(5, 1),
                folder("lib10", "lib10", 0, 1),
                file(0, 1),
                file(4, 0)
            ]
        );
        let full = build(&changes, Group::Changes, tree_mode(false));
        assert_eq!(
            full[2..6],
            [
                folder("lib2/src/深", "深", 2, 2),
                folder("lib2/src/深/层", "层", 3, 2),
                file(2, 4),
                file(1, 4)
            ]
        );
        for sort in [Sort::Name, Sort::Path] {
            assert_eq!(
                build(
                    &changes,
                    Group::Changes,
                    Mode {
                        sort,
                        ..tree_mode(true)
                    }
                ),
                compact
            );
        }
    }

    #[test]
    fn rename_and_conflict_rows_retain_global_indices_and_current_paths() {
        let status = crate::parse_status(
            Path::new("repo"),
            concat!(
                "2 RM N... 100644 100644 100644 a b R100 新/目录/name.rs\0old/name.rs\0",
                "u UU N... 100644 100644 100644 100644 a b c conflict.rs\0",
                "? elsewhere/name.rs\0"
            ),
        )
        .unwrap();
        let changes = &status.changes;
        assert_eq!(changes[0].previous(), Some(Path::new("old/name.rs")));
        assert_eq!(
            build(changes, Group::Staged, tree_mode(true)),
            [folder("新/目录", "新/目录", 0, 1), file(0, 1)]
        );
        assert_eq!(
            build(changes, Group::Changes, tree_mode(true)),
            [folder("新/目录", "新/目录", 0, 1), file(1, 1), file(2, 0)]
        );
        assert_eq!(changes[2].kind, 'U');
        assert_eq!(
            build(changes, Group::Untracked, tree_mode(true)),
            [folder("elsewhere", "elsewhere", 0, 1), file(3, 1)]
        );
    }

    #[test]
    fn file_and_directory_transitions_and_case_variants_remain_distinct() {
        let changes = [
            change("dir", 'D'),
            change("Dir/b", 'A'),
            change("dir/a", 'M'),
            change("Dir/c", 'M'),
        ];
        assert_eq!(
            build(&changes, Group::Changes, tree_mode(true)),
            [
                folder("dir", "dir", 0, 1),
                file(2, 1),
                folder("Dir", "Dir", 0, 2),
                file(1, 1),
                file(3, 1),
                file(0, 0)
            ]
        );
    }

    #[test]
    fn deep_single_child_chain_uses_no_recursive_build_or_drop() {
        let dirs = "a/".repeat(10_000);
        let changes = [change(&format!("{dirs}leaf"), 'M')];
        let rows = build(&changes, Group::Changes, tree_mode(true));
        let label = dirs.trim_end_matches('/');
        assert_eq!(rows, [folder(label, label, 0, 1), file(0, 1)]);
    }
}
