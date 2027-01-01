use super::*;
use std::{
    cmp::Ordering,
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

pub(super) fn parent(symbols: &[Symbol], i: usize) -> Option<usize> {
    let item = symbols.get(i)?;
    item.parent.filter(|&p| {
        p < i
            && symbols[p].range.start <= item.range.start
            && item.range.end <= symbols[p].range.end
    })
}

fn number(s: &str) -> (&str, &str) {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, rest) = s.split_at(n);
    (digits.trim_start_matches('0'), rest)
}

// Compare digit runs by value without parsing into a fixed-size integer.
// Case and the length of zero-padded names break ties after the whole name.
fn by_name(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a, b);
    let mut case = Ordering::Equal;
    while let (Some(x), Some(y)) = (left.chars().next(), right.chars().next()) {
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (l, tail) = number(left);
            left = tail;
            let (r, tail) = number(right);
            right = tail;
            l.len().cmp(&r.len()).then_with(|| l.cmp(r))
        } else {
            left = &left[x.len_utf8()..];
            right = &right[y.len_utf8()..];
            case = case.then_with(|| x.is_uppercase().cmp(&y.is_uppercase()));
            x.to_lowercase().cmp(y.to_lowercase())
        };
        if !order.is_eq() {
            return order;
        }
    }
    left.len()
        .cmp(&right.len())
        .then(case)
        .then_with(|| a.encode_utf16().count().cmp(&b.encode_utf16().count()))
}

fn compare(a: &Symbol, b: &Symbol, sort: Sort) -> Ordering {
    let position = || a.range.start.cmp(&b.range.start);
    let name = || by_name(&a.name, &b.name);
    match sort {
        Sort::Position => position().then_with(name),
        Sort::Name => name().then_with(position),
        Sort::Kind => a.kind.cmp(&b.kind).then_with(name).then_with(position),
    }
}

// Keys are local to the current workbench session. Hashing the parent's
// compact key bounds space even for deep paths with long, punctuated names.
// Duplicate signatures and hash collisions get a source-order suffix.
fn keys(symbols: &[Symbol]) -> Vec<String> {
    let mut groups = HashMap::new();
    for (i, s) in symbols.iter().enumerate() {
        *groups
            .entry((parent(symbols, i), s.kind, s.name.as_str()))
            .or_insert(0usize) += 1;
    }
    let mut keys: Vec<String> = Vec::with_capacity(symbols.len());
    let mut occurrences = HashMap::new();
    for (i, s) in symbols.iter().enumerate() {
        let p = parent(symbols, i);
        let container = p.map(|p| keys[p].as_str());
        // Keep unique declarations stable if inferred type details change.
        let detail = (!s.detail.is_empty() && groups[&(p, s.kind, s.name.as_str())] > 1)
            .then_some(s.detail.as_str());
        let mut hasher = DefaultHasher::new();
        (container, s.kind, s.name.as_str(), detail).hash(&mut hasher);
        let code = hasher.finish();
        let occurrence = occurrences.entry(code).or_insert(0usize);
        keys.push(format!("{code:016x}-{:x}", *occurrence));
        *occurrence += 1;
    }
    keys
}

impl Tree {
    /// Deepest half-open scope containing this UTF-8 byte offset. The last
    /// symbol starting before the caret may already have ended.
    pub fn active(symbols: &[Symbol], head: usize) -> Option<usize> {
        let mut i = symbols
            .partition_point(|s| s.range.start <= head)
            .checked_sub(1)?;
        while !symbols[i].range.contains(&head) {
            i = parent(symbols, i)?;
        }
        Some(i)
    }

    /// Build display order independently of source indexes. Diagnostic
    /// severity uses LSP values 1 (error) and 2 (warning).
    pub fn build(symbols: &[Symbol], sort: Sort, markers: &[(usize, u8)]) -> Self {
        let n = symbols.len();
        let mut tree = Self {
            order: Vec::with_capacity(n),
            depth: vec![0; n],
            branch: vec![false; n],
            badges: vec![Badge::default(); n],
            keys: keys(symbols),
        };
        // The extra bucket collects the roots. Walk with an explicit stack
        // to avoid recursion when the provider reports a deeply nested file.
        let mut children = vec![Vec::new(); n + 1];
        for i in 0..n {
            let p = parent(symbols, i);
            children[p.unwrap_or(n)].push(i);
            if let Some(p) = p {
                tree.depth[i] = tree.depth[p] + 1;
                tree.branch[p] = true;
            }
        }
        for siblings in &mut children {
            siblings.sort_by(|&a, &b| compare(&symbols[a], &symbols[b], sort));
        }
        let mut stack = children.pop().unwrap();
        stack.reverse();
        while let Some(i) = stack.pop() {
            tree.order.push(i);
            stack.extend(children[i].iter().rev().copied());
        }
        // Charge a diagnostic to exactly one innermost scope. Reverse source
        // order then adds each subtree's complete counts to its parent once.
        for &(byte, severity) in markers {
            if matches!(severity, 1 | 2)
                && let Some(i) = Self::active(symbols, byte)
            {
                if severity == 1 {
                    tree.badges[i].errors += 1;
                } else {
                    tree.badges[i].warnings += 1;
                }
            }
        }
        if !markers.is_empty() {
            for i in (0..n).rev() {
                if let Some(p) = parent(symbols, i) {
                    let counts = tree.badges[i];
                    tree.badges[p].errors += counts.errors;
                    tree.badges[p].warnings += counts.warnings;
                }
            }
        }
        tree
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;

    fn symbol(name: &str, kind: u32, range: Range<usize>, parent: Option<usize>) -> Symbol {
        Symbol {
            name: name.into(),
            detail: String::new(),
            kind,
            target: range.start,
            range,
            parent,
        }
    }

    fn document() -> Vec<Symbol> {
        vec![
            symbol("Zed", 2, 0..70, None),
            symbol("thing10", 6, 2..16, Some(0)),
            symbol("inner", 1, 4..8, Some(1)),
            symbol("thing2", 9, 16..24, Some(0)),
            symbol("thing02", 6, 25..34, Some(0)),
            symbol("Alpha", 5, 70..120, None),
            symbol("zeta", 5, 76..99, Some(5)),
            symbol("alpha", 1, 99..110, Some(5)),
        ]
    }

    #[test]
    fn sorts_only_siblings_and_keeps_metadata_indexed_by_source() {
        let symbols = document();
        for (sort, order) in [
            (Sort::Position, [0, 1, 2, 3, 4, 5, 6, 7]),
            (Sort::Name, [5, 7, 6, 0, 3, 4, 1, 2]),
            (Sort::Kind, [0, 4, 1, 2, 3, 5, 7, 6]),
        ] {
            let tree = Tree::build(&symbols, sort, &[]);
            assert_eq!(tree.order, order);
            assert_eq!(tree.depth, [0, 1, 2, 1, 1, 0, 1, 1]);
            assert_eq!(
                tree.branch,
                [true, true, false, false, false, true, false, false]
            );
            assert_eq!(tree.badges, [Badge::default(); 8]);
        }
    }

    #[test]
    fn numeric_names_handle_unicode_case_and_numbers_larger_than_integers() {
        assert!(by_name("Ångström2", "ångström10").is_lt());
        assert!(by_name("项2", "项002").is_lt());
        assert!(by_name("abc01b2", "abc1b10").is_lt());
        assert!(by_name("a0", "a00").is_lt());
        assert!(by_name("v2", "V2").is_lt());
        assert!(by_name("", "foo").is_lt());
        assert!(by_name(&"9".repeat(500), &format!("1{}", "0".repeat(500))).is_lt());
    }

    #[test]
    fn active_scope_matches_breadcrumb_boundaries_and_equal_starts() {
        let symbols = [
            symbol("outer", 2, 2..40, None),
            symbol("middle", 3, 2..20, Some(0)),
            symbol("inner", 5, 2..20, Some(1)),
            symbol("next", 5, 20..22, Some(0)),
            symbol("after", 5, 42..45, None),
        ];
        assert_eq!(Tree::active(&symbols, 2), Some(2));
        assert_eq!(Tree::active(&symbols, 20), Some(3));
        assert_eq!(Tree::active(&symbols, 22), Some(0));
        assert_eq!(Tree::active(&symbols, 40), None);
        for byte in 0..=45 {
            assert_eq!(
                Tree::active(&symbols, byte),
                crate::outline::path(&symbols, byte).last().copied()
            );
        }
        assert_eq!(Tree::active(&[], 0), None);
    }

    #[test]
    fn badges_roll_up_each_error_or_warning_once_across_nested_scopes() {
        let markers = [
            (70, 2),
            (5, 1),
            (3, 1),
            (5, 2),
            (7, 2),
            (16, 1),
            (24, 1),
            (34, 2),
            (120, 1),
            (90, 3),
            (100, 4),
            (3, 0),
            (usize::MAX, 2),
        ];
        let tree = Tree::build(&document(), Sort::Name, &markers);
        let counts: Vec<_> = tree.badges.iter().map(|b| (b.errors, b.warnings)).collect();
        assert_eq!(
            counts,
            [
                (4, 3),
                (2, 2),
                (1, 2),
                (1, 0),
                (0, 0),
                (0, 1),
                (0, 0),
                (0, 0)
            ]
        );
    }

    #[test]
    fn keys_survive_sort_offsets_unrelated_insertions_and_reordered_overloads() {
        let mut symbols = vec![
            symbol("A", 5, 0..80, None),
            symbol("f", 6, 1..24, Some(0)),
            symbol("local", 13, 4..12, Some(1)),
            symbol("f", 6, 25..50, Some(0)),
            symbol("local", 13, 29..37, Some(3)),
            symbol("f", 7, 51..57, Some(0)),
            symbol("g", 6, 60..66, Some(0)),
            symbol("g", 6, 66..72, Some(0)),
            symbol("A/f/local", 13, 81..90, None),
        ];
        symbols[1].detail = "fn(u32)".into();
        symbols[3].detail = "fn(&str)".into();
        let before = Tree::build(&symbols, Sort::Name, &[]).keys;
        assert_eq!(before.iter().collect::<HashSet<_>>().len(), symbols.len());
        let mut edited = vec![symbol("Inserted", 2, 0..30, None)];
        for mut s in symbols {
            s.parent = s.parent.map(|p| p + 1);
            s.range = s.range.start + 64..s.range.end + 64;
            s.target += 64;
            edited.push(s);
        }
        edited[1].detail = "new information".into();
        edited[2].detail = "fn(&str)".into();
        edited[4].detail = "fn(u32)".into();
        let after = Tree::build(&edited, Sort::Kind, &[(67, 1)]).keys;
        for (old, new) in [1, 4, 5, 2, 3, 6, 7, 8, 9].into_iter().enumerate() {
            assert_eq!(before[old], after[new]);
        }
    }

    #[test]
    fn bounded_keys_and_iterative_walk_handle_long_deep_and_invalid_paths() {
        let mut chain: Vec<_> = (0usize..4096)
            .map(|i| symbol("子", 5, 0..50, i.checked_sub(1)))
            .collect();
        chain[1].name = "🙂/".repeat(8192);
        let tree = Tree::build(&chain, Sort::Kind, &[(3, 1)]);
        assert_eq!(tree.order.len(), chain.len());
        assert_eq!(tree.depth.last(), Some(&4095));
        assert!(tree.badges.iter().all(|b| b.errors == 1));
        assert!(tree.keys.iter().all(|key| key.len() <= 33));
        assert_eq!(tree.keys.iter().collect::<HashSet<_>>().len(), chain.len());
        let broken = [
            symbol("self", 5, 0..1, Some(0)),
            symbol("future", 5, 1..2, Some(2)),
            symbol("missing", 5, 2..3, Some(usize::MAX)),
            symbol("outside", 5, 3..4, Some(1)),
        ];
        assert_eq!(Tree::build(&broken, Sort::Position, &[]).depth, [0; 4]);
        assert!(parent(&broken, usize::MAX).is_none());
        assert!(Tree::build(&[], Sort::Name, &[(0, 1)]).order.is_empty());
    }
}
