//! Keyboard navigation over the currently visible DAP Watch tree.
use super::*;
use dap::{VariableAction, WatchNode};

const PAGE: usize = 5;
const STALE: &str = "Watch list changed. Choose the expression again.";
type Address = (usize, Option<usize>);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Navigation {
    Select(usize, Option<usize>),
    Act(u64, u64, VariableAction),
    Stay,
}

struct Row<'a> {
    address: Address,
    node: &'a WatchNode,
    parent: Option<usize>,
    slot: usize,
}

// Debug Watch's virtual list inserts a loading/retry/more footer after each
// expanded subtree. Count it for page distances, never as a selectable row.
fn visible(watches: &[Watch]) -> Vec<Row<'_>> {
    let mut rows: Vec<Row<'_>> = Vec::with_capacity(watches.len());
    let mut parents = Vec::<usize>::new();
    let mut slot = 0;
    for (root, watch) in watches.iter().enumerate() {
        let children = watch
            .children
            .iter()
            .enumerate()
            .filter(|(_, c)| c.depth > 0)
            .map(|(i, c)| (Some(i), c.depth, &c.node));
        for (child, depth, node) in std::iter::once((None, 0, &watch.node)).chain(children) {
            while parents.len() > depth {
                let ancestor = rows[parents.pop().unwrap()].node;
                if ancestor.more || ancestor.loading || !ancestor.error.is_empty() {
                    slot += 1;
                }
            }
            // Children of a collapsed or missing parent are stale, even if
            // an older flat row index still falls inside the vector.
            if parents.len() != depth {
                continue;
            }
            let parent = parents.last().copied();
            if node.expanded {
                parents.push(rows.len());
            }
            rows.push(Row {
                address: (root, child),
                node,
                parent,
                slot,
            });
            slot += 1;
        }
    }
    rows
}

fn act(s: &dap::Snapshot, node: &WatchNode, action: VariableAction) -> Result<Navigation, String> {
    if !node.allows(action) {
        return Ok(Navigation::Stay);
    }
    if s.paused_at().and_then(|at| at.frame).is_none() {
        return Err("Pause the program and select a stack frame first".into());
    }
    if s.value_pending() || s.motion_pending || s.run_target.is_some() {
        return Err("Wait for the current debug operation to finish".into());
    }
    Ok(Navigation::Act(node.target, node.key, action))
}

pub(super) fn navigate(
    s: &dap::Snapshot,
    current: Option<Address>,
    cmd: &str,
) -> Result<Navigation, String> {
    use Navigation::{Select, Stay};
    use VariableAction::{Evaluate, More, Retry, Toggle};
    if !matches!(
        cmd,
        "up" | "down"
            | "first"
            | "last"
            | "pageUp"
            | "pageDown"
            | "left"
            | "right"
            | "enter"
            | "more"
    ) {
        return Err("Unknown Watch navigation command".into());
    }
    if s.watches.is_empty() {
        return Err("Add a watch expression first".into());
    }
    let Some(address) = current else {
        return Ok(Select(0, None));
    };
    let rows = visible(&s.watches);
    let index = rows
        .iter()
        .position(|r| r.address == address)
        .ok_or(STALE)?;
    let row = &rows[index];
    let node = row.node;
    let last = rows.len() - 1;
    let destination = match cmd {
        "up" => index.saturating_sub(1),
        "down" => (index + 1).min(last),
        "first" => 0,
        "last" => last,
        // When a page lands on a footer, skip it in the direction of travel.
        "pageUp" => {
            let slot = row.slot.saturating_sub(PAGE);
            rows.partition_point(|r| r.slot <= slot).saturating_sub(1)
        }
        "pageDown" => rows.partition_point(|r| r.slot < row.slot + PAGE).min(last),
        "left" if node.expanded => return act(s, node, Toggle),
        "left" => row.parent.unwrap_or(index),
        "right" if node.expanded => {
            if rows.get(index + 1).is_some_and(|r| r.parent == Some(index)) {
                index + 1
            } else if !node.error.is_empty() {
                return act(s, node, Retry);
            } else {
                return act(s, node, More);
            }
        }
        "right" | "enter" => {
            let action = if node.expanded {
                Toggle
            } else if !node.error.is_empty() {
                Retry
            } else if node.lazy {
                Evaluate
            } else {
                Toggle
            };
            return act(s, node, action);
        }
        "more" => {
            let mut next = Some(index);
            while let Some(i) = next {
                let branch = rows[i].node;
                if !branch.error.is_empty() {
                    return act(s, branch, Retry);
                }
                if branch.more && branch.expanded {
                    return act(s, branch, More);
                }
                next = rows[i].parent;
            }
            return Ok(Stay);
        }
        _ => unreachable!(),
    };
    let (root, child) = rows[destination].address;
    Ok(if destination == index {
        Stay
    } else {
        Select(root, child)
    })
}

/// Resolve both ends before removing the source. A same-row or adjacent
/// no-op should not renew the watch version or invalidate inspection keys.
pub(super) fn reorder(
    watches: &[Watch],
    source: &str,
    target: &str,
    after: bool,
) -> Result<Option<Vec<Watch>>, String> {
    let find = |id: &str| {
        let mut matches = watches.iter().enumerate().filter(|(_, w)| w.id == id);
        let (index, _) = matches.next()?;
        (dap::WatchEntry::valid_id(id) && matches.next().is_none()).then_some(index)
    };
    let from = find(source).ok_or(STALE)?;
    let to = find(target).ok_or(STALE)?;
    if from == to {
        return Ok(None);
    }
    let destination = to + usize::from(after) - usize::from(from < to);
    if destination == from {
        return Ok(None);
    }
    let mut next = watches.to_vec();
    let moved = next.remove(from);
    next.insert(destination, moved);
    Ok(Some(next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Navigation::{Act, Select, Stay};
    use VariableAction::{Evaluate, More, Retry, Toggle};

    fn node(target: u64) -> WatchNode {
        WatchNode {
            target,
            key: target + 100,
            ..Default::default()
        }
    }

    fn watch(id: &str, target: u64) -> Watch {
        Watch {
            id: id.into(),
            expression: "same".into(),
            value: Some("obj".into()),
            node: node(target),
            ..Default::default()
        }
    }

    fn tree() -> dap::Snapshot {
        let mut root = watch("a", 10);
        root.node.expanded = true;
        root.node.loaded = 3;
        root.node.more = true;
        // Physical slots 0..=12. The nested footers occupy 4 and 7.
        // The root's page button is at 9, just before the other roots.
        for (target, depth) in [(11, 1), (12, 2), (13, 2), (14, 1), (15, 2), (16, 1)] {
            let mut n = node(target);
            match target {
                11 => {
                    n.expanded = true;
                    n.loaded = 2;
                    n.more = true;
                }
                14 => {
                    n.expanded = true;
                    n.loaded = 1;
                    n.error = "failed page".into();
                }
                16 => n.lazy = true,
                _ => n.target = 0,
            }
            root.children.push(dap::WatchChild {
                name: "same".into(),
                depth,
                node: n,
                ..Default::default()
            });
        }
        dap::Snapshot {
            phase: Phase::Paused,
            thread: Some(1),
            frame: Some(2),
            stop_id: 3,
            watches: vec![root, watch("b", 20), watch("c", 30), watch("d", 40)],
            ..Default::default()
        }
    }

    fn nav(s: &dap::Snapshot, root: usize, child: Option<usize>, cmd: &str) -> Navigation {
        navigate(s, Some((root, child)), cmd).unwrap()
    }

    #[test]
    fn no_selection_stale_addresses_and_boundaries_never_request_values() {
        let mut s = tree();
        for cmd in ["up", "last", "enter", "more", "right"] {
            assert_eq!(navigate(&s, None, cmd).unwrap(), Select(0, None));
        }
        assert_eq!(nav(&s, 0, None, "up"), Stay);
        assert_eq!(nav(&s, 0, None, "pageUp"), Stay);
        assert_eq!(nav(&s, 3, None, "down"), Stay);
        assert_eq!(nav(&s, 3, None, "pageDown"), Stay);
        assert_eq!(nav(&s, 3, None, "first"), Select(0, None));
        assert_eq!(nav(&s, 0, Some(1), "last"), Select(3, None));
        assert!(navigate(&s, Some((4, None)), "enter").is_err());
        assert!(navigate(&s, Some((0, Some(6))), "more").is_err());
        assert!(navigate(&s, None, "unknown").is_err());
        s.watches[0].node.expanded = false;
        assert!(navigate(&s, Some((0, Some(0))), "right").is_err());
        assert_eq!(nav(&s, 0, None, "down"), Select(1, None));
        s.watches.clear();
        assert!(navigate(&s, None, "first").is_err());
    }

    #[test]
    fn pages_count_footers_but_select_only_expression_or_child_rows() {
        let s = tree();
        assert_eq!(nav(&s, 0, Some(2), "down"), Select(0, Some(3)));
        assert_eq!(nav(&s, 0, Some(3), "up"), Select(0, Some(2)));
        assert_eq!(nav(&s, 0, Some(5), "down"), Select(1, None));
        assert_eq!(nav(&s, 1, None, "up"), Select(0, Some(5)));
        assert_eq!(nav(&s, 0, None, "pageDown"), Select(0, Some(3)));
        assert_eq!(nav(&s, 0, Some(1), "pageDown"), Select(0, Some(5)));
        assert_eq!(nav(&s, 3, None, "pageUp"), Select(0, Some(4)));
        assert_eq!(nav(&s, 0, Some(3), "pageUp"), Select(0, None));
        assert_eq!(nav(&s, 0, Some(5), "pageDown"), Select(3, None));
    }

    #[test]
    fn left_right_and_enter_use_the_current_duplicate_and_nearest_parent() {
        let s = tree();
        assert_eq!(nav(&s, 0, None, "right"), Select(0, Some(0)));
        assert_eq!(nav(&s, 0, Some(0), "right"), Select(0, Some(1)));
        assert_eq!(nav(&s, 0, Some(4), "left"), Select(0, Some(3)));
        assert_eq!(nav(&s, 0, Some(5), "left"), Select(0, None));
        assert_eq!(nav(&s, 0, Some(3), "left"), Act(14, 114, Toggle));
        assert_eq!(nav(&s, 0, Some(0), "enter"), Act(11, 111, Toggle));
        assert_eq!(nav(&s, 0, Some(1), "right"), Stay);
        assert_eq!(nav(&s, 0, Some(1), "enter"), Stay);
        assert_eq!(nav(&s, 0, Some(5), "enter"), Act(16, 116, Evaluate));
        assert_eq!(nav(&s, 0, Some(5), "right"), Act(16, 116, Evaluate));
        assert_eq!(nav(&s, 1, None, "left"), Stay);
        assert_eq!(nav(&s, 1, None, "right"), Act(20, 120, Toggle));
        assert_eq!(nav(&s, 2, None, "enter"), Act(30, 130, Toggle));
    }

    #[test]
    fn nearest_page_and_retry_actions_do_not_cross_watch_boundaries() {
        let mut s = tree();
        assert_eq!(nav(&s, 0, Some(0), "more"), Act(11, 111, More));
        assert_eq!(nav(&s, 0, Some(1), "more"), Act(11, 111, More));
        assert_eq!(nav(&s, 0, Some(4), "more"), Act(14, 114, Retry));
        assert_eq!(nav(&s, 0, Some(5), "more"), Act(10, 110, More));
        assert_eq!(nav(&s, 1, None, "more"), Stay);
        s.watches[0].children[0].node.loading = true;
        assert_eq!(nav(&s, 0, Some(2), "more"), Stay);
        assert_eq!(nav(&s, 0, Some(0), "left"), Act(11, 111, Toggle));
        s.watches[1].node.expanded = true;
        s.watches[1].node.more = true;
        assert_eq!(nav(&s, 1, None, "right"), Act(20, 120, More));
        s.watches[1].node.error = "retry".into();
        assert_eq!(nav(&s, 1, None, "right"), Act(20, 120, Retry));
        s.watches[1].node.expanded = false;
        assert_eq!(nav(&s, 1, None, "enter"), Act(20, 120, Retry));
        s.watches[1].node.key = 0;
        assert_eq!(nav(&s, 1, None, "enter"), Stay);
    }

    #[test]
    fn busy_or_missing_frame_blocks_requests_without_locking_selection() {
        let mut s = tree();
        let check = |s: &dap::Snapshot| {
            assert!(navigate(s, Some((0, None)), "left").is_err());
            assert!(navigate(s, Some((0, Some(5))), "enter").is_err());
            assert!(navigate(s, Some((0, Some(2))), "more").is_err());
            assert_eq!(nav(s, 0, None, "down"), Select(0, Some(0)));
        };
        s.motion_pending = true;
        check(&s);
        s.motion_pending = false;
        s.run_target = Some(dap::RunTarget {
            path: "app.rs".into(),
            line: 1,
            column: None,
        });
        check(&s);
        s.run_target = None;
        s.value_write = Some(dap::ValueWrite {
            at: s.paused_at().unwrap(),
            token: 1,
            target: dap::ValueTarget::Variable(1),
            result: None,
        });
        check(&s);
        s.value_write = None;
        s.restart_pending = true;
        check(&s);
        s.restart_pending = false;
        s.frame = None;
        check(&s);
        s.phase = Phase::Running;
        check(&s);
    }

    #[test]
    fn drops_use_watch_ids_preserve_results_and_reject_stale_or_ambiguous_ids() {
        let mut items = tree().watches;
        for (from, to, after, order) in [
            ("a", "c", false, [1, 0, 2, 3]),
            ("a", "d", true, [1, 2, 3, 0]),
            ("d", "a", false, [3, 0, 1, 2]),
            ("d", "a", true, [0, 3, 1, 2]),
        ] {
            let next = reorder(&items, from, to, after).unwrap().unwrap();
            assert_eq!(next, order.map(|i: usize| items[i].clone()));
        }
        for (from, to, after) in [
            ("a", "a", false),
            ("b", "b", true),
            ("a", "b", false),
            ("b", "a", true),
        ] {
            assert!(reorder(&items, from, to, after).unwrap().is_none());
        }
        assert!(reorder(&items, "missing", "a", true).is_err());
        assert!(reorder(&items, "a", "missing", false).is_err());
        items[1].id = "a".into();
        assert!(reorder(&items, "a", "c", false).is_err());
        assert!(reorder(&items, "c", "a", true).is_err());
    }
}
