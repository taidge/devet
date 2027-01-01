//! Outline searches preserve the tree's sibling order. A match can open a
//! path for this view, without changing the user's saved collapse state.
use super::order::parent;
use super::*;

const PAGE: usize = 10;

fn label_matches(name: &str, pattern: &str, fuzzy: bool) -> bool {
    // Scores do not affect outline order. A weak first match is allowed,
    // so a fuzzy match only needs the pattern in order, with optional gaps.
    if fuzzy && name.is_ascii() {
        let mut letters = name.bytes();
        return pattern
            .bytes()
            .all(|ch| letters.any(|c| c.to_ascii_lowercase() == ch));
    }
    let lower = name.to_lowercase();
    if !fuzzy {
        return lower.contains(pattern);
    }
    let mut letters = lower.chars();
    pattern.chars().all(|ch| letters.any(|c| c == ch))
}

impl View {
    pub fn build(
        symbols: &[Symbol],
        tree: &Tree,
        opts: &Options,
        query: &str,
        collapsed: &HashSet<usize>,
    ) -> Self {
        let mut view = Self::default();
        let pattern = query.to_lowercase();
        let filtering = opts.filter && !pattern.is_empty();
        let mut keep = if filtering {
            vec![false; symbols.len()]
        } else {
            vec![]
        };
        if !pattern.is_empty() {
            // Reverse preorder visits children before their parent. Propagate
            // one level per node instead of walking every hit's ancestry.
            for &index in tree.order.iter().rev() {
                let Some(symbol) = symbols.get(index) else {
                    continue;
                };
                let hit = label_matches(&symbol.name, &pattern, opts.fuzzy);
                if hit {
                    view.matches.push(index);
                }
                if hit || view.expanded.contains(&index) {
                    if filtering {
                        keep[index] = true;
                    }
                    if let Some(p) = parent(symbols, index) {
                        view.expanded.insert(p);
                    }
                }
            }
            view.matches.reverse();
        }

        for &index in &tree.order {
            if index >= symbols.len() || (filtering && !keep[index]) {
                continue;
            }
            if parent(symbols, index).is_some_and(|p| !view.expanded.contains(&p)) {
                continue;
            }
            view.rows.push(index);
            if tree.branch.get(index).copied().unwrap_or(false) && !collapsed.contains(&index) {
                view.expanded.insert(index);
            }
        }
        view
    }

    /// The rows and matches are both in presentation order, not numerical
    /// index order. The current row may be an ancestor rather than a hit.
    fn adjacent_match(&self, selected: Option<usize>, backwards: bool) -> Option<usize> {
        let first = *self.matches.first()?;
        let last = *self.matches.last()?;
        if selected.is_none() {
            return Some(if backwards { last } else { first });
        }
        let mut next = self.matches.iter().copied().peekable();
        let mut previous = last;
        for &row in &self.rows {
            let hit = next.next_if_eq(&row);
            if Some(row) == selected {
                return Some(if backwards {
                    previous
                } else {
                    next.next().unwrap_or(first)
                });
            }
            if hit.is_some() {
                previous = row;
            }
        }
        Some(if backwards { last } else { first })
    }

    pub fn navigate(
        &self,
        symbols: &[Symbol],
        selected: Option<usize>,
        motion: Move,
    ) -> Option<usize> {
        use Move::*;
        let last = self.rows.len().checked_sub(1)?;
        let position = || selected.and_then(|i| self.rows.iter().position(|&row| row == i));
        let step = if matches!(motion, PageUp | PageDown) {
            PAGE
        } else {
            1
        };
        let index = match motion {
            First => self.rows[0],
            Last => self.rows[last],
            Up | PageUp => self.rows[position().map_or(last, |row| row.saturating_sub(step))],
            Down | PageDown => {
                self.rows[position().map_or(0, |row| row.saturating_add(step).min(last))]
            }
            Parent => {
                let row = position()?;
                let p = parent(symbols, self.rows[row])?;
                self.rows[..row].contains(&p).then_some(p)?
            }
            Child => {
                let row = position()?;
                let child = *self.rows.get(row + 1)?;
                (parent(symbols, child) == Some(self.rows[row])).then_some(child)?
            }
            NextMatch | PrevMatch => self.adjacent_match(selected, matches!(motion, PrevMatch))?,
        };
        (index < symbols.len()).then_some(index)
    }

    /// Toggle one branch or apply its new state to every branch beneath it.
    /// Source symbols are in document preorder, independent of display sort.
    pub fn toggle(symbols: &[Symbol], collapsed: &mut HashSet<usize>, index: usize, deep: bool) {
        if index >= symbols.len() || parent(symbols, index + 1) != Some(index) {
            return;
        }
        let close = !collapsed.contains(&index);
        for item in index..symbols.len() {
            if item > index && parent(symbols, item).is_none_or(|p| p < index) {
                break;
            }
            if parent(symbols, item + 1) == Some(item) {
                if close {
                    collapsed.insert(item);
                } else {
                    collapsed.remove(&item);
                }
            }
            if !deep {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Move::*;
    use std::ops::Range;

    fn symbol(name: &str, range: Range<usize>, parent: Option<usize>) -> Symbol {
        Symbol {
            name: name.to_owned(),
            detail: String::new(),
            kind: 12,
            target: range.start,
            range,
            parent,
        }
    }

    fn sample() -> Vec<Symbol> {
        vec![
            symbol("Zebra", 0..80, None),
            symbol("zoom", 5..12, Some(0)),
            symbol("Container", 15..70, Some(0)),
            symbol("parseValue", 20..30, Some(2)),
            symbol("Écrire变量", 40..60, Some(2)),
            symbol("Alpha", 90..130, None),
            symbol("printValue", 100..110, Some(5)),
            symbol("Echo", 140..160, None),
        ]
    }

    #[test]
    fn filtered_paths_restore_collapse_and_keep_source_indices_in_sorted_order() {
        let symbols = sample();
        let opts = Options {
            sort: Sort::Name,
            ..Options::default()
        };
        let tree = Tree::build(&symbols, opts.sort, &[]);
        let collapsed = HashSet::from([0, 2, 5]);
        let build = |query| View::build(&symbols, &tree, &opts, query, &collapsed);
        let found = build("pV");
        assert_eq!(found.rows, [5, 6, 0, 2, 3]);
        assert_eq!(found.matches, [6, 3]);
        assert_eq!(found.expanded, HashSet::from([0, 2, 5]));
        let parent = build("container");
        assert_eq!(parent.rows, [0, 2]);
        assert_eq!(parent.matches, [2]);
        assert!(build("no_such_identifier").rows.is_empty());
        let reset = build("");
        assert_eq!(reset.rows, [5, 7, 0]);
        assert!(reset.matches.is_empty() && reset.expanded.is_empty());
        assert_eq!(collapsed, HashSet::from([0, 2, 5]));
    }

    #[test]
    fn contiguous_and_fuzzy_match_unicode_labels_without_ranking_hits() {
        let symbols = sample();
        let tree = Tree::build(&symbols, Sort::Position, &[]);
        let build = |fuzzy, query| {
            View::build(
                &symbols,
                &tree,
                &Options {
                    fuzzy,
                    ..Options::default()
                },
                query,
                &HashSet::new(),
            )
        };
        assert!(build(false, "pv").rows.is_empty());
        assert_eq!(build(false, "VALUE").matches, [3, 6]);
        assert_eq!(build(true, "pv").matches, [3, 6]);
        assert_eq!(build(false, "éCri").matches, [4]);
        assert!(build(false, "é量").matches.is_empty());
        assert_eq!(build(true, "é量").matches, [4]);
        assert!(build(true, "量é").matches.is_empty());
        assert!(label_matches("ΟΣ", "ος", true));
    }

    #[test]
    fn find_only_opens_required_branches_and_cycles_from_nonmatching_rows() {
        let symbols = sample();
        let opts = Options {
            sort: Sort::Name,
            filter: false,
            ..Options::default()
        };
        let tree = Tree::build(&symbols, opts.sort, &[]);
        let collapsed = HashSet::from([0, 2, 5]);
        let build = |query| View::build(&symbols, &tree, &opts, query, &collapsed);
        let one = build("parse");
        assert_eq!(one.rows, [5, 7, 0, 2, 3, 4, 1]);
        assert_eq!(one.expanded, HashSet::from([0, 2]));
        assert_eq!(one.navigate(&symbols, Some(3), NextMatch), Some(3));
        let view = build("pv");
        assert_eq!(view.rows, tree.order);
        assert_eq!(view.matches, [6, 3]);
        let go = |start, m| view.navigate(&symbols, start, m);
        assert_eq!(go(None, NextMatch), Some(6));
        assert_eq!(go(None, PrevMatch), Some(3));
        assert_eq!(go(Some(0), NextMatch), Some(3));
        assert_eq!(go(Some(0), PrevMatch), Some(6));
        assert_eq!(go(Some(6), NextMatch), Some(3));
        assert_eq!(go(Some(3), NextMatch), Some(6));
        assert_eq!(go(Some(6), PrevMatch), Some(3));
        assert_eq!(go(Some(usize::MAX), PrevMatch), Some(3));
        assert_eq!(build("absent").navigate(&symbols, Some(5), PrevMatch), None);
        assert_eq!(build("").rows, [5, 7, 0]);
    }

    #[test]
    fn arrows_stay_on_visible_direct_relatives_and_clamp_at_ends() {
        let symbols = sample();
        let opts = Options {
            sort: Sort::Name,
            ..Options::default()
        };
        let tree = Tree::build(&symbols, opts.sort, &[]);
        let view = View::build(&symbols, &tree, &opts, "", &HashSet::from([2]));
        assert_eq!(view.rows, [5, 6, 7, 0, 2, 1]);
        let go = |start, m| view.navigate(&symbols, start, m);
        assert_eq!(go(None, Down), Some(5));
        assert_eq!(go(None, Up), Some(1));
        assert_eq!(go(Some(5), Up), Some(5));
        assert_eq!(go(Some(1), Down), Some(1));
        assert_eq!(go(Some(0), First), Some(5));
        assert_eq!(go(Some(0), Last), Some(1));
        assert_eq!(go(Some(2), Down), Some(1));
        assert_eq!(go(Some(2), Parent), Some(0));
        assert_eq!(go(Some(0), Child), Some(2));
        assert_eq!(go(Some(2), Child), None);
        assert_eq!(go(Some(3), Parent), None);
        assert_eq!(go(Some(0), Parent), None);
        assert_eq!(go(Some(7), Child), None);
    }

    #[test]
    fn page_keys_count_visible_rows_and_empty_views_are_safe() {
        let symbols: Vec<_> = (0..25).map(|i| symbol("item", i..i + 1, None)).collect();
        let tree = Tree::build(&symbols, Sort::Position, &[]);
        let view = View::build(&symbols, &tree, &Options::default(), "", &HashSet::new());
        assert_eq!(view.navigate(&symbols, Some(2), PageDown), Some(12));
        assert_eq!(view.navigate(&symbols, Some(23), PageDown), Some(24));
        assert_eq!(view.navigate(&symbols, Some(12), PageUp), Some(2));
        assert_eq!(view.navigate(&symbols, Some(1), PageUp), Some(0));
        for motion in [
            NextMatch, PrevMatch, Up, Down, First, Last, Parent, Child, PageUp, PageDown,
        ] {
            assert_eq!(View::default().navigate(&[], None, motion), None);
        }
    }

    #[test]
    fn recursive_toggle_sets_every_branch_but_does_not_cross_siblings() {
        let symbols = sample();
        let mut collapsed = HashSet::from([2, 5]);
        View::toggle(&symbols, &mut collapsed, 0, false);
        assert_eq!(collapsed, HashSet::from([0, 2, 5]));
        View::toggle(&symbols, &mut collapsed, 0, false);
        assert_eq!(collapsed, HashSet::from([2, 5]));
        View::toggle(&symbols, &mut collapsed, 0, true);
        assert_eq!(collapsed, HashSet::from([0, 2, 5]));
        View::toggle(&symbols, &mut collapsed, 0, true);
        assert_eq!(collapsed, HashSet::from([5]));
        View::toggle(&symbols, &mut collapsed, 7, true);
        View::toggle(&symbols, &mut collapsed, usize::MAX, true);
        assert_eq!(collapsed, HashSet::from([5]));
    }

    #[test]
    fn very_deep_search_and_toggle_use_no_recursion() {
        let size = 4096usize;
        let symbols: Vec<_> = (0..size)
            .map(|i| symbol("node", i..size, i.checked_sub(1)))
            .collect();
        let tree = Tree::build(&symbols, Sort::Position, &[]);
        let mut collapsed = HashSet::new();
        View::toggle(&symbols, &mut collapsed, 0, true);
        assert_eq!(collapsed.len(), size - 1);
        let view = View::build(&symbols, &tree, &Options::default(), "node", &collapsed);
        assert_eq!(view.matches.len(), size);
        assert_eq!(view.expanded.len(), size - 1);
        assert_eq!(view.rows.len(), size);
        View::toggle(&symbols, &mut collapsed, 0, true);
        assert!(collapsed.is_empty());
    }
}
