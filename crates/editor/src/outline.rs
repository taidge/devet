//! Immutable, document-local scopes shared by breadcrumbs and sticky headers.
//! Offsets are UTF-8 bytes. Symbols are sorted by ascending range start and
//! then descending end. A parent precedes its children and siblings do not
//! overlap. The jump target is the identifier inside the half-open scope.
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub detail: String,
    pub kind: u32,
    pub range: Range<usize>,
    pub target: usize,
    pub parent: Option<usize>,
}

/// The chain of enclosing scopes, outermost first, in O(log n + depth).
/// If the last declaration before the caret has already ended, only its
/// ancestors can still enclose the caret.
pub fn path(symbols: &[Symbol], head: usize) -> Vec<usize> {
    let mut result = Vec::new();
    let mut current = symbols
        .partition_point(|s| s.range.start <= head)
        .checked_sub(1);
    while let Some(i) = current {
        let item = &symbols[i];
        if item.range.contains(&head) {
            result.push(i);
        }
        current = item.parent.filter(|&parent| parent < i);
    }
    result.reverse();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(range: Range<usize>, parent: Option<usize>) -> Symbol {
        Symbol {
            detail: String::new(),
            name: "scope".into(),
            kind: 12,
            target: range.start,
            range,
            parent,
        }
    }

    #[test]
    fn path_excludes_finished_siblings_and_includes_equal_starts() {
        let tree = [
            symbol(2..56, None),
            symbol(2..20, Some(0)),
            symbol(8..12, Some(1)),
            symbol(20..30, Some(0)),
            symbol(60..70, None),
        ];
        assert!(path(&tree, 1).is_empty());
        assert_eq!(path(&tree, 2), [0, 1]);
        assert_eq!(path(&tree, 8), [0, 1, 2]);
        assert_eq!(path(&tree, 12), [0, 1]);
        assert_eq!(path(&tree, 20), [0, 3]);
        assert_eq!(path(&tree, 30), [0]);
        assert!(path(&tree, 56).is_empty());
        assert_eq!(path(&tree, 69), [4]);
        assert!(path(&tree, 70).is_empty());
        assert!(path(&[], 0).is_empty());
    }

    #[test]
    fn bad_parent_links_cannot_loop_or_escape_the_slice() {
        for p in [0, 1, usize::MAX] {
            assert_eq!(path(&[symbol(0..10, Some(p))], 4), [0]);
        }
    }
}
