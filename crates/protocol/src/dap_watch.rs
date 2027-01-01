//! Visible watch children have opaque targets, never DAP references.
//! Expansion and retry use variables, not a second evaluation of the expression.
use super::*;
use std::collections::{HashSet, VecDeque};

#[cfg(test)]
#[path = "dap_watch_identity_tests.rs"]
mod identity_tests;
#[cfg(test)]
#[path = "dap_watch_inspect_tests.rs"]
mod inspect_tests;
#[cfg(test)]
#[path = "dap_watch_tests.rs"]
mod tests;

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ROOTS: usize = devet_watch::MAX_WATCHES;
const WINDOW: usize = 8;
const LIMIT: usize = 2048;
const CHILDREN: usize = 64;
const DEPTH: usize = 8;
const MAX_FIELD: usize = 64 * 1024;
const EXTRA_BYTES: usize = 16 * 1024 * 1024;
const ACCESS_BYTES: usize = 8 * 1024 * 1024;

// Only full values that exceed the preview and adapter expressions use
// this budget. Recompute once per reply to reclaim collapsed subtrees.
fn remaining_text(watches: &[Watch]) -> usize {
    let len = |value: &Option<Arc<str>>| value.as_deref().map_or(0, str::len);
    let used = watches
        .iter()
        .map(|w| {
            len(&w.text.full)
                + w.children
                    .iter()
                    .map(|c| len(&c.text.full) + len(&c.expression))
                    .sum::<usize>()
        })
        .sum::<usize>();
    EXTRA_BYTES.saturating_sub(used)
}

fn keep(text: &str, budget: &mut usize) -> Option<Arc<str>> {
    if text.len() > MAX_FIELD || text.len() > *budget {
        return None;
    }
    *budget -= text.len();
    Some(Arc::from(text))
}

fn adapter_expression(raw: &Value, budget: &mut usize) -> Option<Arc<str>> {
    let expression = raw["evaluateName"].as_str()?;
    if !values::valid_name(expression) {
        return None;
    }
    keep(expression, budget)
}

fn preview(raw: &Value, text: &mut WatchText, budget: &mut usize) -> String {
    // A lazy result replaces its placeholder; release the old allocation.
    if let Some(previous) = text.full.take() {
        *budget += previous.len();
    }
    let display = label(raw);
    let original = raw.as_str().unwrap_or_default();
    text.truncated = false;
    if original.len() > display.len() {
        text.full = keep(original, budget);
        text.truncated = text.full.is_none();
    }
    display
}

type RowPath = Vec<(String, usize)>;
struct Binding {
    reference: i64,
    automatic: bool,
    path: RowPath,
    pages: page::Pages,
    restore_loaded: Option<usize>,
    read_only: bool,
    supplied_expression: bool,
}

// Leaf nodes have no expansion target. Index private adapter handles by
// the row key instead, moving them when a visible row gets a fresh key.
#[derive(Default)]
struct Access {
    memory: Option<String>,
    parent: Option<(i64, String)>,
}

impl Access {
    fn bytes(&self) -> usize {
        self.memory.as_ref().map_or(0, String::len)
            + self.parent.as_ref().map_or(0, |(_, name)| name.len())
    }
}

#[derive(Default)]
struct AccessTable {
    rows: HashMap<u64, Access>,
    bytes: usize,
}

impl AccessTable {
    fn take(&mut self, key: u64) -> Access {
        let access = self.rows.remove(&key).unwrap_or_default();
        self.bytes -= access.bytes();
        access
    }

    fn remember(
        &mut self,
        node: &mut WatchNode,
        raw: &Value,
        expression: bool,
        parent: Option<i64>,
    ) {
        let mut access = self.take(node.key);
        // Lazy resolution can supply a new reference or expression. An alias
        // in its "name" field never replaces the original child name.
        // lldb-dap needs the actual container even with an evaluateName.
        if let Some(parent) = parent {
            access.parent = raw["name"]
                .as_str()
                .filter(|s| values::valid_name(s) && s.len() <= ACCESS_BYTES - self.bytes)
                .map(|s| (parent, s.to_owned()));
        }
        if let Some(value) = raw.get("memoryReference") {
            access.memory = None;
            let room = ACCESS_BYTES - self.bytes - access.bytes();
            access.memory = inspect::reference(value)
                .filter(|s| s.len() <= room)
                .map(str::to_owned);
        }
        node.has_memory = access.memory.is_some();
        node.has_data = expression || access.parent.is_some();
        if node.has_memory || access.parent.is_some() {
            self.bytes += access.bytes();
            self.rows.insert(node.key, access);
        }
    }

    fn renew(&mut self, node: &mut WatchNode) {
        if node.key == 0 {
            return;
        }
        let old = std::mem::replace(&mut node.key, inspect::token());
        if let Some(access) = self.rows.remove(&old) {
            self.rows.insert(node.key, access);
        }
    }

    fn make_leaf(&mut self, node: &mut WatchNode) {
        self.renew(node);
        *node = WatchNode {
            key: node.key,
            has_data: node.has_data,
            has_memory: node.has_memory,
            ..Default::default()
        };
    }
}

#[derive(Default)]
pub(super) struct Tree {
    bindings: HashMap<u64, Binding>,
    access: AccessTable,
    queue: VecDeque<u64>,
    // Watch ID -> child name/occurrence paths and counts. No adapter handles.
    restore: HashMap<String, HashMap<RowPath, usize>>,
}

fn reference(body: &Value) -> Option<i64> {
    body["variablesReference"]
        .as_i64()
        .filter(|n| (1..=i32::MAX as i64).contains(n))
}

// Leaves are searchable too. A key identifies the displayed result, while a
// nonzero target is reserved for rows that own an adapter reference.
fn leaf_node() -> WatchNode {
    WatchNode {
        key: inspect::token(),
        ..Default::default()
    }
}

fn nodes(w: &Watch) -> impl Iterator<Item = &WatchNode> {
    std::iter::once(&w.node).chain(w.children.iter().map(|c| &c.node))
}

fn node_mut(w: &mut Watch, index: usize) -> &mut WatchNode {
    if index == 0 {
        &mut w.node
    } else {
        &mut w.children[index - 1].node
    }
}

fn failure(access: &mut AccessTable, node: &mut WatchNode, message: &str) {
    node.loading = false;
    access.renew(node);
    node.expanded = node.loaded != 0;
    node.error = if message.trim().is_empty() {
        "Unable to load children".into()
    } else {
        message.chars().take(256).collect()
    };
}

impl Tree {
    pub(super) fn memory(&self, key: u64) -> Option<&str> {
        self.access.rows.get(&key)?.memory.as_deref()
    }

    pub(super) fn data_parent(&self, key: u64) -> Option<(i64, &str)> {
        self.access
            .rows
            .get(&key)?
            .parent
            .as_ref()
            .map(|(id, name)| (*id, name.as_str()))
    }

    fn bind(&mut self, body: &Value, path: RowPath, watch_id: &str) -> WatchNode {
        let mut node = leaf_node();
        node.lazy = body["presentationHint"]["lazy"] == true;
        if let Some(reference) = reference(body) {
            if path.len() >= DEPTH {
                node.error = "Watch depth limit reached".into();
            } else {
                node.target = inspect::token();
                node.total = page::total(body);
                let restore_loaded = self
                    .restore
                    .get_mut(watch_id)
                    .and_then(|paths| paths.remove(&path));
                self.bindings.insert(
                    node.target,
                    Binding {
                        reference,
                        automatic: false,
                        path,
                        restore_loaded,
                        pages: Default::default(),
                        supplied_expression: body["evaluateName"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty()),
                        read_only: items(&body["presentationHint"], "attributes")
                            .iter()
                            .any(|v| v == "readOnly"),
                    },
                );
            }
        } else if node.lazy {
            node.error = "Missing lazy watch reference".into();
        }
        node
    }

    fn restoring(&self, target: u64) -> bool {
        self.bindings
            .get(&target)
            .is_some_and(|b| b.restore_loaded.is_some())
    }
}

impl Session {
    pub(super) fn pump_lazy_watches(&mut self) -> bool {
        if !self.watch_tree.queue.is_empty() {
            return true;
        }
        let pending = self
            .pending
            .values()
            .filter(|p| matches!(p, Pending::WatchChildren(..)))
            .count();
        let automatic = self
            .watch_tree
            .bindings
            .values()
            .filter(|b| b.automatic)
            .count();
        let slots = lazy::slots(WINDOW, pending, automatic);
        if slots == 0 {
            return true;
        }
        // Root evaluations and restored expansion paths already have their
        // own loading policy. Only freshly visible descendants are eligible.
        let targets: Vec<_> = self
            .state
            .watches
            .iter()
            .flat_map(|w| &w.children)
            .filter(|c| c.node.allows(VariableAction::Evaluate))
            .map(|c| c.node.target)
            .take(slots + 1)
            .collect();
        for &target in targets.iter().take(slots) {
            if let Some(binding) = self.watch_tree.bindings.get_mut(&target) {
                binding.automatic = true;
                self.open_watch(target);
            }
        }
        targets.len() > slots
    }

    pub(super) fn clear_watch_values(&mut self) {
        for w in &mut self.state.watches {
            if w.value.is_some() && !w.error {
                let paths = nodes(w)
                    .filter(|n| n.expanded)
                    .filter_map(|n| {
                        self.watch_tree
                            .bindings
                            .get(&n.target)
                            .map(|b| (b.path.clone(), n.loaded.max(b.restore_loaded.unwrap_or(0))))
                    })
                    .collect();
                self.watch_tree.restore.insert(w.id.clone(), paths);
            }
            *w = w.cleared();
        }
        self.watch_tree.bindings.clear();
        self.watch_tree.queue.clear();
        self.watch_tree.access = AccessTable::default();
    }

    pub(super) fn set_watches(&mut self, version: u64, expressions: Vec<String>) {
        if version < self.state.watch_version {
            return;
        }
        // Older senders only supply text. Reuse identities in occurrence
        // order, assigning a new one to each additional occurrence.
        let mut ids: HashMap<&str, VecDeque<&str>> = HashMap::new();
        for row in &self.state.watches {
            ids.entry(&row.expression).or_default().push_back(&row.id);
        }
        let entries = expressions
            .into_iter()
            .filter(|s| WatchEntry::valid_name(s))
            .take(MAX_ROOTS)
            .map(|name| {
                let id = ids
                    .get_mut(name.as_str())
                    .and_then(VecDeque::pop_front)
                    .map_or_else(WatchEntry::new_id, str::to_owned);
                WatchEntry { id, name }
            })
            .collect();
        self.replace_watches(version, entries, false);
    }

    pub(super) fn remove_watch(&mut self, expression: &str) {
        let Some(index) = self
            .state
            .watches
            .iter()
            .position(|w| w.expression == expression)
        else {
            return;
        };
        let mut entries: Vec<_> = self.state.watches.iter().map(Watch::entry).collect();
        entries.remove(index);
        self.set_watch_entries(self.state.watch_version.saturating_add(1), entries);
    }

    pub(super) fn set_watch_entries(&mut self, version: u64, entries: Vec<WatchEntry>) {
        if version < self.state.watch_version {
            return;
        }
        let mut seen = HashSet::new();
        let entries = entries
            .into_iter()
            .filter(|entry| {
                WatchEntry::valid_id(&entry.id)
                    && WatchEntry::valid_name(&entry.name)
                    && seen.insert(entry.id.clone())
            })
            .take(MAX_ROOTS)
            .collect();
        self.replace_watches(version, entries, true);
    }

    fn replace_watches(&mut self, version: u64, entries: Vec<WatchEntry>, explicit_ids: bool) {
        if version == self.state.watch_version
            && self
                .state
                .watches
                .iter()
                .map(|w| (&w.id, &w.expression))
                .eq(entries.iter().map(|e| (&e.id, &e.name)))
        {
            return;
        }
        self.state.watch_version = version;
        self.clear_watch_clipboard();
        // Renaming an ID invalidates its old evaluations, even if the old
        // expression still occurs elsewhere. Moving an ID preserves its tree.
        let mut old: HashMap<_, _> = self
            .state
            .watches
            .drain(..)
            .map(|w| (w.id.clone(), w))
            .collect();
        let mut retained = HashSet::new();
        self.state.watches = entries
            .into_iter()
            .map(|entry| {
                if old
                    .get(&entry.id)
                    .is_some_and(|w| w.expression == entry.name)
                    && let Some(row) = old.remove(&entry.id)
                {
                    retained.insert(entry.id);
                    row
                } else {
                    Watch::from_entry(entry)
                }
            })
            .collect();
        self.watch_tree
            .restore
            .retain(|id, _| retained.contains(id));
        for row in old.values() {
            for node in nodes(row) {
                self.watch_tree.access.take(node.key);
            }
        }
        let mut visible = HashSet::new();
        for w in &mut self.state.watches {
            for node in
                std::iter::once(&mut w.node).chain(w.children.iter_mut().map(|c| &mut c.node))
            {
                visible.insert(node.target);
                self.watch_tree.access.renew(node);
                // A legacy text-only edit cannot disambiguate a duplicate
                // move. Continue to discard child requests for those edits.
                if node.loading && !explicit_ids {
                    node.loading = false;
                    node.expanded = node.loaded > 0;
                    if let Some(binding) = self.watch_tree.bindings.get_mut(&node.target)
                        && std::mem::take(&mut binding.automatic)
                    {
                        node.error = "Watch list changed. Retry lazy evaluation.".into();
                    }
                }
            }
        }
        self.watch_tree
            .bindings
            .retain(|id, _| visible.contains(id));
        self.watch_tree
            .queue
            .retain(|id| explicit_ids && visible.contains(id));
        self.pending.retain(|_, p| match p {
            Pending::Evaluate(id, _) => retained.contains(id),
            Pending::WatchChildren(target, _) => explicit_ids && visible.contains(target),
            _ => true,
        });
        self.lazy.watches = self.state.auto_expand_lazy;
        self.prune_value_write();
        self.prune_inspection();
        self.evaluate_watches();
    }

    pub(super) fn evaluate_watches(&mut self) {
        self.pump_watch();
        let Some(frame) = self.state.frame else {
            return;
        };
        if self.ended
            || self.state.phase != Phase::Paused
            || self.pending.values().any(|p| matches!(p, Pending::Resume))
        {
            return;
        }
        let mut slots = WINDOW.saturating_sub(
            self.pending
                .values()
                .filter(|p| matches!(p, Pending::Evaluate(..)))
                .count(),
        );
        for i in 0..self.state.watches.len() {
            if slots == 0 {
                break;
            }
            let w = &self.state.watches[i];
            if w.value.is_some()
                || self
                    .pending
                    .values()
                    .any(|p| matches!(p,Pending::Evaluate(id,_) if id==&w.id))
            {
                continue;
            }
            self.request(
                "evaluate",
                json!({"context":"watch","expression":w.expression,"frameId":frame}),
                Pending::Evaluate(w.id.clone(), Instant::now()),
            );
            slots -= 1;
        }
    }

    pub(super) fn watch_result(&mut self, id: &str, start: Instant, result: Result<&Value, &str>) {
        let mut budget = remaining_text(&self.state.watches);
        let Some(w) = self.state.watches.iter_mut().find(|w| w.id == id) else {
            return;
        };
        let result = if start.elapsed() >= TIMEOUT {
            Err("Watch evaluation timed out")
        } else {
            result.and_then(|body| {
                body["result"]
                    .is_string()
                    .then_some(body)
                    .ok_or("Missing watch result")
            })
        };
        match result {
            Err(error) => {
                w.value = Some(error.chars().take(1024).collect());
                w.error = true;
            }
            Ok(body) => {
                w.value = Some(preview(&body["result"], &mut w.text, &mut budget));
                w.kind = label(&body["type"]);
                w.read_only = values::read_only(body);
                w.error = false;
                w.node = self.watch_tree.bind(body, Vec::new(), id);
                self.watch_tree
                    .access
                    .remember(&mut w.node, body, true, None);
                let target = w.node.target;
                if w.node.lazy || self.watch_tree.restoring(target) {
                    self.open_watch(target);
                }
            }
        }
        self.evaluate_watches();
    }

    // Index zero is the root. Other indices are one past the child slot,
    // so each node's immediate children start at its own index in children.
    fn watch_index(&self, target: u64) -> Option<(usize, usize)> {
        self.watch_tree.bindings.get(&target)?;
        self.state.watches.iter().enumerate().find_map(|(root, w)| {
            nodes(w)
                .position(|n| n.target == target)
                .map(|index| (root, index))
        })
    }

    fn watch_space(&self) -> usize {
        LIMIT.saturating_sub(
            self.state
                .watches
                .iter()
                .map(|w| w.children.len())
                .sum::<usize>(),
        )
    }

    pub(super) fn watch_action(
        &mut self,
        at: PausedAt,
        version: u64,
        target: u64,
        key: u64,
        action: VariableAction,
    ) {
        if self.ended
            || self.state.paused_at() != Some(at)
            || at.frame.is_none()
            || version != self.state.watch_version
            || self.state.motion_pending
            || self.state.run_target.is_some()
            || self.state.value_pending()
        {
            return;
        }
        let Some((root, i)) = self.watch_index(target) else {
            return;
        };
        let w = &mut self.state.watches[root];
        let node = node_mut(w, i);
        if node.key != key || !node.allows(action) {
            return;
        }
        if action != VariableAction::Toggle || !node.expanded {
            self.open_watch(target);
            self.prune_value_write();
            return;
        }
        self.watch_tree.access.renew(node);
        node.expanded = false;
        node.loading = false;
        node.loaded = 0;
        node.more = false;
        node.error.clear();
        let Some(binding) = self.watch_tree.bindings.get_mut(&target) else {
            return;
        };
        binding.restore_loaded = None;
        binding.pages.reset();
        if let Some(paths) = self.watch_tree.restore.get_mut(&w.id) {
            paths.retain(|path, _| !path.starts_with(&binding.path));
        }
        let depth = binding.path.len();
        let count = w.children[i..]
            .iter()
            .take_while(|c| c.depth > depth)
            .count();
        for child in w.children.drain(i..i + count) {
            self.watch_tree.bindings.remove(&child.node.target);
            self.watch_tree.access.take(child.node.key);
        }
        let bindings = &self.watch_tree.bindings;
        self.watch_tree
            .queue
            .retain(|id| *id != target && bindings.contains_key(id));
        self.pending.retain(|_, pending| match pending {
            Pending::WatchChildren(id, _) => *id != target && bindings.contains_key(id),
            _ => true,
        });
        self.prune_value_write();
        self.prune_inspection();
        self.pump_watch();
    }

    fn open_watch(&mut self, target: u64) {
        let Some((root, i)) = self.watch_index(target) else {
            return;
        };
        let node = node_mut(&mut self.state.watches[root], i);
        if node.loading {
            return;
        }
        self.watch_tree.access.renew(node);
        node.error.clear();
        node.expanded = !node.lazy;
        node.loading = true;
        self.watch_tree.queue.push_back(target);
        self.prune_inspection();
        self.pump_watch();
    }

    // Frame restoration may open many paths at once. Queue visible targets,
    // not adapter references, and start the timeout only when dispatched.
    fn pump_watch(&mut self) {
        if self.ended || self.state.phase != Phase::Paused || self.state.motion_pending {
            return;
        }
        let mut slots = WINDOW.saturating_sub(
            self.pending
                .values()
                .filter(|p| matches!(p, Pending::WatchChildren(..)))
                .count(),
        );
        while slots > 0 {
            let Some(target) = self.watch_tree.queue.pop_front() else {
                break;
            };
            let Some((root, i)) = self.watch_index(target) else {
                continue;
            };
            let available = self.watch_space();
            let node = node_mut(&mut self.state.watches[root], i);
            if !node.loading {
                continue;
            }
            if !node.lazy && available == 0 {
                failure(
                    &mut self.watch_tree.access,
                    node,
                    "Watch limit reached. Collapse a branch and retry.",
                );
                continue;
            }
            let binding = &self.watch_tree.bindings[&target];
            let mut arguments = json!({"variablesReference":binding.reference});
            if !node.lazy && !binding.pages.unpaged {
                arguments["start"] = json!(node.loaded);
                arguments["count"] = json!(CHILDREN);
            }
            self.request(
                "variables",
                arguments,
                Pending::WatchChildren(target, Instant::now()),
            );
            slots -= 1;
        }
    }

    pub(super) fn watch_children(
        &mut self,
        target: u64,
        start: Instant,
        result: Result<&Value, &str>,
    ) {
        let Some((root, i)) = self.watch_index(target) else {
            return;
        };
        let node = node_mut(&mut self.state.watches[root], i);
        if !node.loading {
            return;
        }
        let lazy = node.lazy;
        let automatic = self
            .watch_tree
            .bindings
            .get_mut(&target)
            .is_some_and(|b| std::mem::take(&mut b.automatic));
        let response = if start.elapsed() >= TIMEOUT {
            Err("Loading watch children timed out")
        } else {
            result.and_then(|body| body["variables"].as_array().ok_or("Missing watch children"))
        };
        let outcome = match response {
            Ok(raw) if lazy => self.resolve_watch(root, i, target, raw, automatic),
            Ok(raw) => self.append_watch(root, i, target, raw),
            Err(error) => {
                if !lazy && let Some(binding) = self.watch_tree.bindings.get_mut(&target) {
                    binding.pages.reject(error);
                }
                Err(error)
            }
        };
        if let Err(error) = outcome {
            failure(
                &mut self.watch_tree.access,
                node_mut(&mut self.state.watches[root], i),
                error,
            );
        }
        self.prune_value_write();
        self.pump_watch();
    }

    // A lazy variable represents exactly one result, not a child collection.
    // Keep our own name and identity even if the adapter supplies an alias.
    fn resolve_watch(
        &mut self,
        root: usize,
        i: usize,
        target: u64,
        raw: &[Value],
        automatic: bool,
    ) -> Result<(), &'static str> {
        let [value] = raw else {
            return Err("Expected one lazy watch result");
        };
        if !value["value"].is_string() || value["presentationHint"]["lazy"] == true {
            return Err("Invalid lazy watch result");
        }
        let mut budget = remaining_text(&self.state.watches);
        let binding = self
            .watch_tree
            .bindings
            .get_mut(&target)
            .ok_or("Missing watch binding")?;
        let w = &mut self.state.watches[root];
        let kind = label(&value["type"]);
        let read_only = binding.read_only || values::read_only(value);
        if i == 0 {
            w.value = Some(preview(&value["value"], &mut w.text, &mut budget));
            if !kind.is_empty() {
                w.kind = kind;
            }
            w.read_only = read_only;
        } else {
            let child = &mut w.children[i - 1];
            // Do not replace an invalid or over-budget expression with the
            // resolver's alias. Only fill a missing expression.
            if !binding.supplied_expression {
                child.expression = adapter_expression(value, &mut budget);
            }
            child.read_only = read_only;
            child.value = preview(&value["value"], &mut child.text, &mut budget);
            if !kind.is_empty() {
                child.kind = kind;
            }
        }
        let expression = i == 0 || w.children[i - 1].evaluate_name().is_some();
        let node = node_mut(w, i);
        self.watch_tree
            .access
            .remember(node, value, expression, None);
        if let Some(reference) = reference(value) {
            binding.reference = reference;
            self.watch_tree.access.renew(node);
            node.lazy = false;
            node.loading = false;
            node.total = page::total(value);
            if (i != 0 && !automatic) || binding.restore_loaded.is_some() {
                self.open_watch(target);
            }
        } else {
            self.watch_tree.access.make_leaf(node);
            self.watch_tree.bindings.remove(&target);
        }
        Ok(())
    }

    fn append_watch(
        &mut self,
        root: usize,
        i: usize,
        target: u64,
        raw: &[Value],
    ) -> Result<(), &'static str> {
        let available = self.watch_space();
        let mut budget = remaining_text(&self.state.watches);
        let w = &mut self.state.watches[root];
        let node = node_mut(w, i);
        let binding = self
            .watch_tree
            .bindings
            .get_mut(&target)
            .ok_or("Missing watch binding")?;
        let mut pages = binding.pages.clone();
        let (children, more) = pages.read(raw, node.loaded, CHILDREN, node.total)?;
        if children.len() > available {
            return Err("Watch limit reached. Collapse a branch and retry.");
        }
        if children.iter().any(|v| !v["value"].is_string()) {
            return Err("Invalid watch children");
        }
        if children.is_empty() && node.loaded == 0 {
            self.watch_tree.access.make_leaf(node);
            self.watch_tree.bindings.remove(&target);
            return Ok(());
        }
        self.watch_tree.access.renew(node);
        node.loading = false;
        node.loaded += children.len();
        node.more = more;
        binding.pages = pages;
        if binding.pages.unpaged {
            node.total = Some(raw.len());
        }
        let resume = more
            && binding
                .restore_loaded
                .is_some_and(|goal| goal > node.loaded);
        if !resume {
            binding.restore_loaded = None;
        }
        let path = binding.path.clone();
        let parent = binding.reference;
        let depth = path.len();
        // Insert after all existing descendants. DAP start counts direct
        // children; occurrence indices also exclude deeper, expanded rows.
        let mut counts = HashMap::new();
        let mut end = i;
        for child in w.children[i..]
            .iter()
            .take_while(|child| child.depth > depth)
        {
            if child.depth == depth + 1 {
                *counts.entry(child.name.clone()).or_insert(0usize) += 1;
            }
            end += 1;
        }
        let mut rows = Vec::with_capacity(children.len());
        let mut restore = Vec::new();
        for v in children {
            let name = label(&v["name"]);
            let nth = counts.entry(name.clone()).or_default();
            *nth += 1;
            let mut next = path.clone();
            next.push((name.clone(), *nth));
            let mut child = self.watch_tree.bind(v, next, &w.id);
            if self.watch_tree.restoring(child.target) {
                restore.push(child.target);
            }
            let mut text = WatchText::default();
            let expression = adapter_expression(v, &mut budget);
            self.watch_tree
                .access
                .remember(&mut child, v, expression.is_some(), Some(parent));
            rows.push(WatchChild {
                name,
                value: preview(&v["value"], &mut text, &mut budget),
                text,
                expression,
                read_only: values::read_only(v),
                kind: label(&v["type"]),
                depth: depth + 1,
                node: child,
            });
        }
        self.lazy.watches |= self.state.auto_expand_lazy && rows.iter().any(|row| row.node.lazy);
        w.children.splice(end..end, rows);
        if resume {
            self.open_watch(target);
        }
        for id in restore {
            self.open_watch(id);
        }
        Ok(())
    }

    pub(super) fn watch_tick(&mut self) -> bool {
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&seq, p)| match p {
                Pending::Evaluate(_, start) | Pending::WatchChildren(_, start)
                    if start.elapsed() >= TIMEOUT =>
                {
                    Some(seq)
                }
                _ => None,
            })
            .collect();
        for seq in &expired {
            match self.pending.remove(seq) {
                Some(Pending::Evaluate(id, start)) => {
                    self.watch_result(&id, start, Err("Watch evaluation timed out"))
                }
                Some(Pending::WatchChildren(target, start)) => {
                    self.watch_children(target, start, Err("Loading watch children timed out"))
                }
                _ => {}
            }
        }
        !expired.is_empty()
    }
}
