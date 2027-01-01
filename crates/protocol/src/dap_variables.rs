//! DAP Variables. The tree is a flat preorder traversal. Page offsets refer
//! only to direct children. Neither indices nor adapter handles reach the UI.
use super::*;

#[cfg(test)]
#[path = "dap_variable_tests.rs"]
mod tests;

const PAGE: usize = 200;
const MAX_ROWS: usize = 4096;
const MAX_DEPTH: usize = 16;
const MAX_PENDING: usize = 32;
const MAX_TEXT: usize = 16 * 1024 * 1024;
const MAX_VALUE: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);
const FULL: &str = "Variable limit reached. Collapse another branch and retry.";

#[derive(Default)]
pub(super) struct Paging {
    cursor: page::Pages,
    read_only: bool,
    automatic: bool,
}

fn count(n: &Value) -> Option<usize> {
    n.as_u64().and_then(|n| usize::try_from(n).ok())
}
pub(super) fn total(tree: &VariableTree) -> Option<usize> {
    let n = tree
        .named
        .unwrap_or(0)
        .saturating_add(tree.indexed.unwrap_or(0));
    (n != 0).then_some(n)
}
pub(super) fn reference(raw: &Value) -> i64 {
    raw["variablesReference"]
        .as_i64()
        .filter(|n| (1..=i32::MAX as i64).contains(n))
        .unwrap_or(0)
}

pub(super) fn tree(raw: &Value) -> VariableTree {
    VariableTree {
        key: inspect::token(),
        lazy: reference(raw) != 0 && raw["presentationHint"]["lazy"] == true,
        named: count(&raw["namedVariables"]),
        indexed: count(&raw["indexedVariables"]),
        ..Default::default()
    }
}

fn variable(raw: &Value, parent: i64, depth: usize) -> (Variable, Handle) {
    let reference = reference(raw);
    let name = values::identifier(&raw["name"]);
    let memory = inspect::reference(&raw["memoryReference"]).map(str::to_owned);
    let mut tree = tree(raw);
    tree.expression = values::identifier(&raw["evaluateName"]);
    let original = raw["value"]
        .as_str()
        .or_else(|| raw["result"].as_str())
        .unwrap_or_default();
    let value: String = original.chars().take(1024).collect();
    if value.len() < original.len() {
        if original.len() <= MAX_VALUE {
            tree.full_value = Some(original.to_owned());
        } else {
            tree.value_truncated = true;
        }
    }
    let read_only = items(&raw["presentationHint"], "attributes")
        .iter()
        .any(|a| a == "readOnly");
    let row = Variable {
        read_only: read_only || raw["presentationHint"]["lazy"] == true,
        has_parent: parent > 0 && name.is_some(),
        has_evaluate_name: tree.expression.is_some(),
        target: inspect::token(),
        has_memory: memory.is_some(),
        name: label(&raw["name"]),
        kind: label(&raw["type"]),
        value,
        depth,
        expandable: reference > 0 && !tree.lazy && depth < MAX_DEPTH,
        tree,
        ..Default::default()
    };
    let handle = Handle {
        reference,
        parent,
        memory,
        name,
        paging: Paging {
            read_only,
            ..Default::default()
        },
        ..Handle::default()
    };
    (row, handle)
}

fn bytes(row: &Variable, h: &Handle) -> usize {
    let size = |v: &Option<String>| v.as_ref().map_or(0, String::len);
    row.name.len()
        + row.kind.len()
        + row.value.len()
        + size(&row.tree.expression)
        + size(&row.tree.full_value)
        + size(&h.memory)
        + size(&h.name)
}
fn fit(row: &mut Variable, h: &Handle, budget: &mut usize) -> Result<(), &'static str> {
    let mut n = bytes(row, h);
    if n > *budget
        && let Some(text) = row.tree.full_value.take()
    {
        n -= text.len();
        row.tree.value_truncated = true;
    }
    if n > *budget {
        return Err(FULL);
    }
    *budget -= n;
    Ok(())
}

impl Session {
    pub(super) fn pump_lazy_variables(&mut self) -> bool {
        let pending = self
            .pending
            .values()
            .filter(|p| matches!(p, Pending::Variables(_)))
            .count();
        let automatic = self.handles.iter().filter(|h| h.paging.automatic).count();
        let slots = lazy::slots(MAX_PENDING, pending, automatic);
        if slots == 0 {
            return true;
        }
        let rows: Vec<_> = self
            .state
            .variables
            .iter()
            .enumerate()
            .filter(|(_, row)| row.target != 0 && row.allows(VariableAction::Evaluate))
            .map(|(i, _)| i)
            .take(slots + 1)
            .collect();
        for &i in rows.iter().take(slots) {
            self.load_variable(i);
            let handle = &mut self.handles[i];
            handle.paging.automatic = handle.loading.is_some();
        }
        rows.len() > slots
    }

    pub(super) fn populate_scopes(&mut self, scopes: &[Value]) {
        let mut preferred = None;
        let mut fallback = None;
        let mut budget = MAX_TEXT;
        for (i, scope) in scopes.iter().take(256).enumerate() {
            let reference = reference(scope);
            let name = label(&scope["name"]);
            if reference > 0 && scope["expensive"] != true {
                fallback.get_or_insert(i);
                if scope["presentationHint"] == "locals" || name.to_lowercase().starts_with("local")
                {
                    preferred.get_or_insert(i);
                }
            }
            let handle = Handle {
                reference,
                name: values::identifier(&scope["name"]),
                ..Default::default()
            };
            let mut row = Variable {
                tree: tree(scope),
                read_only: true,
                name,
                expandable: reference > 0,
                ..Default::default()
            };
            if fit(&mut row, &handle, &mut budget).is_err() {
                break;
            }
            self.handles.push(handle);
            self.state.variables.push(row);
        }
        if let Some(mut plan) = self.restore_scopes.take() {
            self.reopen(0, 0, self.handles.len(), &mut plan);
        } else if let Some(i) = preferred.or(fallback) {
            self.load_variable(i);
        }
    }

    #[cfg(test)]
    pub(super) fn toggle_variable(&mut self, i: usize) {
        self.control(Control::Variable {
            at: self.state.paused_at().unwrap(),
            key: self.state.variables[i].tree.key,
            action: VariableAction::Toggle,
        });
    }

    pub(super) fn variable_control(&mut self, at: PausedAt, key: u64, action: VariableAction) {
        let Some(i) = self.state.variable_index(at, key, action) else {
            return;
        };
        if self.ended {
            return;
        }
        if action == VariableAction::Toggle && self.state.variables[i].expanded {
            self.collapse_variable(i);
        } else {
            self.load_variable(i);
        }
    }

    fn subtree_end(&self, i: usize) -> usize {
        let depth = self.state.variables[i].depth;
        i + 1
            + self.state.variables[i + 1..]
                .iter()
                .take_while(|v| v.depth > depth)
                .count()
    }

    fn collapse_variable(&mut self, i: usize) {
        let end = self.subtree_end(i);
        for h in &mut self.handles[i..end] {
            if let Some(seq) = h.loading.take() {
                self.pending.remove(&seq);
            }
        }
        self.handles.drain(i + 1..end);
        self.state.variables.drain(i + 1..end);
        self.handles[i].restore = Default::default();
        self.handles[i].paging.cursor.reset();
        let row = &mut self.state.variables[i];
        row.expanded = false;
        row.tree.key = inspect::token();
        row.tree.loading = false;
        row.tree.more = false;
        row.tree.loaded = 0;
        row.tree.error.clear();
        self.prune_value_write();
        self.prune_inspection();
    }

    fn variable_error(&mut self, i: usize, error: &str) {
        let tree = &mut self.state.variables[i].tree;
        tree.key = inspect::token();
        tree.loading = false;
        tree.error = if error.trim().is_empty() {
            "Unable to load variables".into()
        } else {
            error.chars().take(512).collect()
        };
    }

    pub(super) fn load_variable(&mut self, i: usize) {
        let Some(handle) = self.handles.get(i) else {
            return;
        };
        let row = &self.state.variables[i];
        if self.ended
            || self.state.phase != Phase::Paused
            || self.state.frame.is_none()
            || handle.loading.is_some()
            || handle.reference <= 0
            || (!row.tree.lazy && !row.expandable)
        {
            return;
        }
        if !row.tree.lazy && self.handles.len() >= MAX_ROWS {
            return self.variable_error(i, FULL);
        }
        if self
            .pending
            .values()
            .filter(|p| matches!(p, Pending::Variables(_)))
            .count()
            >= MAX_PENDING
        {
            return self.variable_error(i, "Too many variable requests. Retry shortly.");
        }
        let mut args = json!({"variablesReference":handle.reference});
        let row = &mut self.state.variables[i];
        if !row.tree.lazy {
            row.expanded = true;
            if !handle.paging.cursor.unpaged {
                args["start"] = json!(row.tree.loaded);
                args["count"] = json!(PAGE);
            }
        }
        row.tree.key = inspect::token();
        row.tree.loading = true;
        row.tree.error.clear();
        let seq = self.request("variables", args, Pending::Variables(Instant::now()));
        self.handles[i].loading = Some(seq);
    }

    fn remaining_text(&self) -> usize {
        let used = self
            .state
            .variables
            .iter()
            .zip(&self.handles)
            .map(|(row, h)| bytes(row, h))
            .sum();
        MAX_TEXT.saturating_sub(used)
    }

    fn resolve_lazy(
        &mut self,
        i: usize,
        items: &[Value],
        automatic: bool,
    ) -> Result<(), &'static str> {
        let [item] = items else {
            return Err("Expected one value for this lazy variable");
        };
        if (!item["value"].is_string() && !item["result"].is_string())
            || item["presentationHint"]["lazy"] == true
        {
            return Err("The adapter did not resolve this variable");
        }
        let old = &self.state.variables[i];
        let handle = &self.handles[i];
        let mut budget = self.remaining_text() + bytes(old, handle);
        let (mut row, mut next) = variable(item, handle.parent, old.depth);
        row.name = old.name.clone();
        if !old.kind.is_empty() {
            row.kind = old.kind.clone();
        }
        row.read_only |= handle.paging.read_only;
        row.has_parent = old.has_parent;
        next.name = handle.name.clone();
        if row.tree.expression.is_none() {
            row.tree.expression = old.tree.expression.clone();
            row.has_evaluate_name = row.tree.expression.is_some();
        }
        fit(&mut row, &next, &mut budget)?;
        next.restore = std::mem::take(&mut self.handles[i].restore);
        self.state.variables[i] = row;
        self.handles[i] = next;
        self.prune_inspection();
        self.prune_value_write();
        self.clear_hover();
        if !automatic && self.state.variables[i].expandable {
            self.load_variable(i);
        }
        Ok(())
    }

    fn append_variables(&mut self, i: usize, items: &[Value]) -> Result<(), &'static str> {
        let row = &self.state.variables[i];
        let handle = &self.handles[i];
        let start = row.tree.loaded;
        let declared = total(&row.tree);
        let depth = row.depth + 1;
        let mut cursor = handle.paging.cursor.clone();
        let (page, more) = cursor.read(items, start, PAGE, declared)?;
        let n = page.len();
        if n > MAX_ROWS - self.handles.len() {
            return Err(FULL);
        }
        let mut budget = self.remaining_text();
        let mut rows = Vec::with_capacity(n);
        let mut handles = Vec::with_capacity(n);
        for item in page {
            let (mut child, handle) = variable(item, handle.reference, depth);
            fit(&mut child, &handle, &mut budget)?;
            rows.push(child);
            handles.push(handle);
        }
        let end = self.subtree_end(i);
        let loaded = start + n;
        let tree = &mut self.state.variables[i].tree;
        tree.key = inspect::token();
        tree.loading = false;
        tree.loaded = loaded;
        tree.more = more;
        let handle = &mut self.handles[i];
        handle.paging.cursor = cursor;
        let mut plan = std::mem::take(&mut handle.restore);
        self.lazy.variables |= self.state.auto_expand_lazy && rows.iter().any(|row| row.tree.lazy);
        self.handles.splice(end..end, handles);
        self.state.variables.splice(end..end, rows);
        self.reopen(i + 1, end, n, &mut plan);
        if more && loaded < plan.loaded {
            self.handles[i].restore = plan;
            self.load_variable(i);
        }
        Ok(())
    }

    pub(super) fn variable_reply(
        &mut self,
        seq: u64,
        since: Instant,
        result: Result<&Value, &str>,
    ) {
        let Some(i) = self.handles.iter().position(|h| h.loading == Some(seq)) else {
            return;
        };
        self.handles[i].loading = None;
        let automatic = std::mem::take(&mut self.handles[i].paging.automatic);
        let result = if since.elapsed() >= TIMEOUT {
            Err("Loading variables timed out")
        } else {
            result
                .and_then(|body| body["variables"].as_array().ok_or("Missing variables"))
                .and_then(|items| {
                    if self.state.variables[i].tree.lazy {
                        self.resolve_lazy(i, items, automatic)
                    } else {
                        self.append_variables(i, items)
                    }
                })
        };
        if let Err(error) = result {
            if !self.state.variables[i].tree.lazy {
                self.handles[i].paging.cursor.reject(error);
            }
            self.variable_error(i, error);
        }
    }

    pub(super) fn variables_tick(&mut self) -> bool {
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&seq, p)| match p {
                Pending::Variables(start) if start.elapsed() >= TIMEOUT => Some((seq, *start)),
                _ => None,
            })
            .collect();
        for &(seq, since) in &expired {
            self.pending.remove(&seq);
            self.variable_reply(seq, since, Err("Loading variables timed out"));
        }
        !expired.is_empty()
    }
}
