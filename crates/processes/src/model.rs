//! One process snapshot, keyed by creation identity. The reported PPID is
//! preserved for display even when it cannot be used as a tree edge.
use super::{Identity, Process, Row, Sort};
use std::{
    collections::{BTreeMap, HashSet},
    sync::OnceLock,
};

struct Node {
    process: Process,
    name: String,
    digits: String,
    parent: Option<usize>,
    branch: bool,
}

#[derive(Default)]
pub struct Model {
    // Ascending PID order. All internal indices are local to this snapshot.
    nodes: Vec<Node>,
    selected: Option<Identity>,
    folded: HashSet<Identity>,
    // A search or a fold must not re-sort the process list.
    orders: [OnceLock<Vec<(usize, usize)>>; 4],
}

fn index(nodes: &[Node], pid: u32) -> Option<usize> {
    nodes
        .binary_search_by_key(&pid, |node| node.process.id.pid)
        .ok()
}

fn link(nodes: &mut [Node]) {
    for i in 0..nodes.len() {
        let p = &nodes[i].process;
        let Some(parent) = index(nodes, p.parent) else {
            continue;
        };
        // An exited parent's PID might have been assigned to another process.
        let started = nodes[parent].process.id.started;
        if parent != i && (p.id.started == 0 || started <= p.id.started) {
            nodes[i].parent = Some(parent);
        }
    }
    // Follow each parent edge once. If several processes form a cycle, make
    // the smallest PID in the cycle a root, preserving the remaining subtree.
    let mut color = vec![0u8; nodes.len()];
    let mut chain = Vec::<usize>::new();
    for start in 0..nodes.len() {
        let mut next = Some(start);
        while let Some(i) = next {
            if color[i] == 2 {
                break;
            }
            if color[i] == 1 {
                let first = chain.iter().position(|&j| j == i).unwrap();
                let root = *chain[first..].iter().min().unwrap();
                nodes[root].parent = None;
                break;
            }
            color[i] = 1;
            chain.push(i);
            next = nodes[i].parent;
        }
        for i in chain.drain(..) {
            color[i] = 2;
        }
    }
    for i in 0..nodes.len() {
        if let Some(parent) = nodes[i].parent {
            nodes[parent].branch = true;
        }
    }
}

impl Model {
    pub fn replace(&mut self, samples: Vec<Process>) {
        let mut unique = BTreeMap::<u32, Process>::new();
        for p in samples {
            // Prefer a known creation time over an inaccessible sample and
            // the last resource reading when both describe the same process.
            if p.id.pid == 0
                || unique
                    .get(&p.id.pid)
                    .is_some_and(|old| old.id.started > p.id.started)
            {
                continue;
            }
            unique.insert(p.id.pid, p);
        }
        self.nodes = unique
            .into_values()
            .map(|process| Node {
                name: process.name.to_lowercase(),
                digits: process.id.pid.to_string(),
                process,
                parent: None,
                branch: false,
            })
            .collect();
        link(&mut self.nodes);
        self.orders = Default::default();
        // A zero stamp is useful for this snapshot only. Do not silently
        // transfer a selection or a collapsed branch to a reused PID.
        if self
            .selected
            .is_some_and(|id| id.started == 0 || self.get(id).is_none())
        {
            self.selected = None;
        }
        let nodes = &self.nodes;
        self.folded.retain(|id| {
            id.started != 0
                && index(nodes, id.pid)
                    .is_some_and(|i| nodes[i].process.id == *id && nodes[i].branch)
        });
    }

    pub fn get(&self, id: Identity) -> Option<&Process> {
        let p = &self.nodes[index(&self.nodes, id.pid)?].process;
        (p.id == id).then_some(p)
    }

    pub fn selected(&self) -> Option<Identity> {
        self.selected
    }

    pub fn select(&mut self, id: Identity) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        self.selected = Some(id);
        true
    }

    pub fn toggle(&mut self, id: Identity) -> bool {
        let Some(i) = index(&self.nodes, id.pid) else {
            return false;
        };
        if self.nodes[i].process.id != id || !self.nodes[i].branch {
            return false;
        }
        if !self.folded.remove(&id) {
            self.folded.insert(id);
        }
        true
    }

    fn order(&self, sort: Sort) -> &[(usize, usize)] {
        let slot = match sort {
            Sort::Name => 0,
            Sort::Pid => 1,
            Sort::Cpu => 2,
            Sort::Memory => 3,
        };
        self.orders[slot].get_or_init(|| {
            let root = self.nodes.len();
            let mut children = vec![Vec::new(); root + 1];
            for (i, node) in self.nodes.iter().enumerate() {
                children[node.parent.unwrap_or(root)].push(i);
            }
            if sort != Sort::Pid {
                for siblings in &mut children {
                    siblings.sort_unstable_by(|&i, &j| {
                        let (a, b) = (&self.nodes[i], &self.nodes[j]);
                        // Option sorts None first; reversing the comparison
                        // puts unknown readings after real zero readings.
                        let order = match sort {
                            Sort::Cpu => b.process.cpu.cmp(&a.process.cpu),
                            Sort::Memory => b.process.memory.cmp(&a.process.memory),
                            _ => std::cmp::Ordering::Equal,
                        };
                        order.then_with(|| a.name.cmp(&b.name)).then(i.cmp(&j))
                    });
                }
            }
            let mut order = Vec::with_capacity(root);
            let mut stack: Vec<_> = children[root].iter().rev().map(|&i| (i, 0usize)).collect();
            while let Some((i, depth)) = stack.pop() {
                order.push((i, depth));
                stack.extend(children[i].iter().rev().map(|&child| (child, depth + 1)));
            }
            order
        })
    }

    pub fn rows(&self, query: &str, root: Option<u32>, sort: Sort) -> Vec<Row> {
        let all = self.order(sort);
        let (scope, base) = if let Some(pid) = root {
            let Some(start) = all
                .iter()
                .position(|&(i, _)| self.nodes[i].process.id.pid == pid)
            else {
                return vec![];
            };
            let depth = all[start].1;
            let count = 1 + all[start + 1..]
                .iter()
                .take_while(|&&(_, d)| d > depth)
                .count();
            (&all[start..start + count], depth)
        } else {
            (all, 0)
        };

        let query = query.trim().to_lowercase();
        let searching = !query.is_empty();
        let mut keep = vec![];
        if searching {
            let terms: Vec<_> = query.split_whitespace().collect();
            keep.resize(self.nodes.len(), false);
            // Reverse preorder propagates hits to all ancestors in one pass.
            for &(i, _) in scope.iter().rev() {
                let node = &self.nodes[i];
                if keep[i]
                    || terms
                        .iter()
                        .all(|&term| node.name.contains(term) || node.digits.contains(term))
                {
                    keep[i] = true;
                    if let Some(parent) = node.parent {
                        keep[parent] = true;
                    }
                }
            }
        }

        let mut rows = Vec::new();
        let mut hidden_below = None;
        for &(i, depth) in scope {
            if searching && !keep[i] || hidden_below.is_some_and(|d| depth > d) {
                continue;
            }
            let node = &self.nodes[i];
            let p = &node.process;
            let collapsed = !searching && self.folded.contains(&p.id);
            hidden_below = collapsed.then_some(depth);
            rows.push(Row {
                id: p.id,
                parent: p.parent,
                name: p.name.clone(),
                cpu: p.cpu,
                memory: p.memory,
                depth: depth - base,
                branch: node.branch,
                collapsed,
                selected: self.selected == Some(p.id),
            });
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(pid: u32, parent: u32, started: u64, name: &str) -> Process {
        Process {
            id: Identity { pid, started },
            parent,
            name: name.into(),
            ..Process::default()
        }
    }

    fn fixture() -> Vec<Process> {
        let mut samples = vec![
            sample(30, 1, 30, "alpha"),
            sample(11, 10, 11, "编译器 Équipe"),
            sample(1, 0, 1, "Devet"),
            sample(40, 1, 40, "delta"),
            sample(20, 1, 20, "Alpha"),
            sample(10, 1, 10, "beta"),
        ];
        for p in &mut samples {
            (p.cpu, p.memory) = match p.id.pid {
                10 => (Some(50), Some(20)),
                11 => (Some(999), Some(1)),
                20 => (Some(0), Some(500)),
                30 => (None, Some(0)),
                40 => (Some(50), None),
                _ => (None, None),
            };
        }
        samples
    }

    fn ids(rows: &[Row]) -> Vec<u32> {
        rows.iter().map(|r| r.id.pid).collect()
    }

    #[test]
    fn sibling_sort_keeps_subtrees_together_and_missing_metrics_last() {
        let mut model = Model::default();
        model.replace(fixture());
        let sorted = |sort| ids(&model.rows("", None, sort));
        assert_eq!(sorted(Sort::Name), [1, 20, 30, 10, 11, 40]);
        assert_eq!(sorted(Sort::Pid), [1, 10, 11, 20, 30, 40]);
        assert_eq!(sorted(Sort::Cpu), [1, 10, 11, 40, 20, 30]);
        assert_eq!(sorted(Sort::Memory), [1, 20, 10, 11, 30, 40]);
        let mut changed = fixture();
        changed[0].cpu = Some(2000);
        model.replace(changed);
        assert_eq!(
            ids(&model.rows("", None, Sort::Cpu)),
            [1, 30, 10, 11, 40, 20]
        );
    }

    #[test]
    fn filters_temporarily_reveal_only_matching_paths_in_the_requested_scope() {
        let mut model = Model::default();
        let samples = fixture();
        let (root, folder, leaf) = (samples[2].id, samples[5].id, samples[1].id);
        model.replace(samples);
        assert!(model.select(leaf));
        assert!(!model.toggle(leaf));
        assert!(model.toggle(folder) && model.toggle(root));
        let rows = model.rows("  éQuIpE  11 ", None, Sort::Name);
        assert_eq!(ids(&rows), [1, 10, 11]);
        assert_eq!(rows.iter().map(|r| r.depth).collect::<Vec<_>>(), [0, 1, 2]);
        assert!(rows[0].branch && rows[1].branch && !rows[2].branch);
        assert!(rows.iter().all(|r| !r.collapsed));
        assert!(rows[2].selected);
        let scoped = model.rows("编译", Some(10), Sort::Pid);
        assert_eq!(ids(&scoped), [10, 11]);
        assert_eq!(scoped[0].depth, 0);
        assert_eq!(scoped[0].parent, 1);
        assert_eq!(ids(&model.rows("11", None, Sort::Cpu)), [1, 10, 11]);
        assert!(model.rows("11", Some(20), Sort::Name).is_empty());
        assert!(model.rows("", Some(999), Sort::Name).is_empty());
        assert_eq!(ids(&model.rows("", None, Sort::Name)), [1]);
        assert!(model.rows("", Some(10), Sort::Name)[0].collapsed);
        assert_eq!(model.selected(), Some(leaf));
    }

    #[test]
    fn a_refresh_preserves_identity_until_the_pid_is_reused() {
        let mut model = Model::default();
        let old = sample(10, 0, 10, "old");
        let child = sample(11, 10, 11, "child");
        model.replace(vec![child.clone(), old.clone()]);
        assert!(model.toggle(old.id) && model.select(old.id));
        let renamed = sample(10, 0, 10, "renamed");
        model.replace(vec![renamed.clone(), child.clone()]);
        assert_eq!(model.get(old.id), Some(&renamed));
        let rows = model.rows("", None, Sort::Name);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].selected && rows[0].collapsed);
        let new = sample(10, 0, 50, "new");
        model.replace(vec![
            new.clone(),
            old.clone(),
            sample(10, 0, 0, "unknown"),
            child,
            sample(12, 10, 51, "fresh child"),
        ]);
        assert_eq!(model.selected(), None);
        assert_eq!(model.get(old.id), None);
        assert!(!model.toggle(old.id));
        assert!(model.select(new.id));
        assert!(!model.select(old.id));
        assert_eq!(model.selected(), Some(new.id));
        let rows = model.rows("", None, Sort::Pid);
        assert_eq!(ids(&rows), [10, 12, 11]);
        assert_eq!(rows[2].depth, 0);
        assert_eq!(ids(&model.rows("", Some(10), Sort::Name)), [10, 12]);
        model.replace(vec![]);
        assert!(model.selected().is_none() && model.rows("", None, Sort::Cpu).is_empty());
    }

    #[test]
    fn unknown_creation_times_never_transfer_selection_or_fold_state() {
        let mut model = Model::default();
        let parent = sample(1, 0, 0, "unknown");
        let child = sample(2, 1, 0, "child");
        model.replace(vec![parent.clone(), child.clone()]);
        assert!(model.select(parent.id) && model.toggle(parent.id));
        model.replace(vec![parent, child]);
        assert_eq!(model.selected(), None);
        assert_eq!(ids(&model.rows("", None, Sort::Pid)), [1, 2]);
    }

    #[test]
    fn cycles_orphans_and_self_parents_have_a_deterministic_forest() {
        let mut model = Model::default();
        let mut samples = vec![
            sample(0, 0, 0, "ignored"),
            sample(1, 4, 1, "descendant"),
            sample(2, 2, 1, "self"),
            sample(3, 5, 1, "a"),
            sample(4, 3, 1, "b"),
            sample(5, 4, 1, "c"),
            sample(6, 99, 1, "orphan"),
        ];
        for _ in 0..2 {
            model.replace(samples.clone());
            let rows = model.rows("", None, Sort::Pid);
            assert_eq!(ids(&rows), [2, 3, 4, 1, 5, 6]);
            assert_eq!(
                rows.iter().map(|r| r.depth).collect::<Vec<_>>(),
                [0, 0, 1, 2, 2, 0]
            );
            assert_eq!(ids(&model.rows("descendant", None, Sort::Name)), [3, 4, 1]);
            samples.reverse();
        }
    }

    #[test]
    fn a_long_chain_is_traversed_iteratively() {
        let mut model = Model::default();
        let count = 10000u32;
        model.replace(
            (1..=count)
                .map(|pid| {
                    sample(
                        pid,
                        pid - 1,
                        u64::from(pid),
                        if pid == count { "needle" } else { "worker" },
                    )
                })
                .collect(),
        );
        let rows = model.rows("needle", Some(1000), Sort::Cpu);
        assert_eq!(rows.len(), 9001);
        assert_eq!(rows.last().unwrap().depth, 9000);
        assert_eq!(rows.last().unwrap().id.pid, count);
    }
}
