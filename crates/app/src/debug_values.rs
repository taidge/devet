//! Source decorations and hover actions for the selected, stopped stack frame.
use super::*;
use devet_editor::{
    debug_values::{self, Inline, Local},
    outline::{self, Symbol},
};

pub(super) struct Cache {
    doc: u64,
    revision: u64,
    symbols: Arc<Vec<Symbol>>,
    rows: Arc<Vec<Inline>>,
}

fn locals(state: &dap::Snapshot) -> impl Iterator<Item = &dap::Variable> {
    // Ignore children, global symbols and registers even when their tree
    // rows are expanded. Adapters do not always use English scope names.
    let mut visible = true;
    state.variables.iter().filter(move |v| {
        if v.depth == 0 {
            let scope = v.name.to_ascii_lowercase();
            visible = !["register", "global", "static"]
                .iter()
                .any(|s| scope.starts_with(s));
        }
        visible && v.depth == 1 && v.target != 0
    })
}

fn inline_rows(
    doc: &Document,
    ed: &Editor,
    symbols: &[Symbol],
    last: usize,
    state: &dap::Snapshot,
) -> Vec<Inline> {
    let folds = ed.folds();
    let Some(pos) = last.checked_sub(1).and_then(|i| folds.start(i)) else {
        return vec![];
    };
    let end = folds.start(last).map_or(doc.text.len(), |n| n - 1);
    // Prefer the innermost function. Without LSP, the outermost enclosing
    // fold still prevents leaking the previous function into a nested block.
    let path = outline::path(symbols, end - doc.text[pos..end].trim_start().len());
    let first = path
        .iter()
        .rev()
        .map(|&i| &symbols[i])
        .find(|s| {
            matches!(s.kind, 6 | 9 | 12)
                || s.kind == 0
                    && s.name
                        .split_whitespace()
                        .any(|t| matches!(t, "fn" | "def" | "function" | "func"))
        })
        .or_else(|| path.first().map(|&i| &symbols[i]).filter(|s| s.kind == 0))
        .map_or(0, |s| folds.line_of(s.range.start))
        .max(last.saturating_sub(500));
    let Some(start) = folds.start(first) else {
        return vec![];
    };
    if start > end || end - start > 512 * 1024 {
        return vec![];
    }
    let vars = locals(state)
        .take(256)
        .map(|v| Local {
            target: v.target,
            name: v.name.clone(),
            value: v.value.clone(),
        })
        .collect::<Vec<_>>();
    debug_values::values(&doc.text[start..end], &doc.language, first + 1, &vars)
}

impl App {
    pub(in crate::app) fn debug_context(&self, id: u64) -> Option<(u64, dap::PausedAt)> {
        let state = &self.debug.state;
        if state.motion_pending || state.run_target.is_some() {
            return None;
        }
        let path = selected(state)
            .filter(|f| f.source_reference == 0)?
            .path
            .as_deref()?;
        let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
        if !same_path(path, doc.path.as_deref()?) {
            return None;
        }
        Some((self.debug.serial, state.paused_at()?))
    }

    pub(in crate::app) fn sync_debug_values(&mut self, peer: bool) {
        let (view, id) = if peer {
            (self.ui.peer, self.panes.other)
        } else {
            (self.ui.viewport, self.tabs.active)
        };
        let rows = id.and_then(|id| {
            if self.debug_values_hidden {
                return None;
            }
            self.debug_context(id)?;
            let frame = selected(&self.debug.state)?;
            let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
            let ed = if peer { self.panes.mirror_view() } else { None }
                .or_else(|| self.editors.get(&id))?;
            let (symbols, _) = self.pane_symbols(peer);
            if let Some(cache) = &self.debug.inline
                && cache.doc == id
                && cache.revision == doc.revision
                && (Arc::ptr_eq(&cache.symbols, &symbols) || cache.symbols == symbols)
            {
                return Some(cache.rows.clone());
            }
            let rows = Arc::new(inline_rows(
                doc,
                ed,
                &symbols,
                frame.line,
                &self.debug.state,
            ));
            self.debug.inline = Some(Cache {
                doc: id,
                revision: doc.revision,
                symbols,
                rows: rows.clone(),
            });
            Some(rows)
        });
        view.inline_values(rows);
    }

    pub(in crate::app) fn inline_details(&self, id: u64, line: usize) -> Vec<&dap::Variable> {
        let Some(cache) = self
            .debug
            .inline
            .as_ref()
            .filter(|c| c.doc == id && !self.debug_values_hidden)
        else {
            return vec![];
        };
        let Some(row) = cache.rows.iter().find(|r| r.line == line) else {
            return vec![];
        };
        row.targets
            .iter()
            .filter_map(|(_, target)| locals(&self.debug.state).find(|v| v.target == *target))
            .collect()
    }

    pub(in crate::app) fn request_debug_hover(
        &mut self,
        token: u64,
        id: u64,
        byte: usize,
        inline: Option<(usize, u64)>,
    ) -> bool {
        let Some((_, at)) = self.debug_context(id) else {
            return false;
        };
        let (expression, local) = if let Some((_, target)) = inline {
            let Some(v) = locals(&self.debug.state).find(|v| v.target == target) else {
                return false;
            };
            (v.name.clone(), Some(v.target))
        } else {
            let Some(doc) = self.tabs.docs.iter().find(|d| d.id == id) else {
                return false;
            };
            let Some(range) = debug_values::expression(&doc.text, &doc.language, byte) else {
                return false;
            };
            let expr = &doc.text[range];
            let target = locals(&self.debug.state)
                .filter(|v| v.name == expr)
                .map(|v| v.target)
                .last();
            if target.is_none() && !self.debug.state.supports_hover {
                return false;
            }
            (expr.to_owned(), target)
        };
        self.debug_control(Control::Hover {
            at,
            token,
            expression,
            local,
        })
        .is_ok()
    }

    pub(in crate::app) fn hover_data(&self, token: u64) -> Option<&dap::Hover> {
        self.debug.state.hover.as_ref().filter(|h| h.token == token)
    }

    pub(in crate::app) fn cancel_debug_hover(&self, token: u64) {
        if let Some(client) = &self.debug.client {
            let _ = client.send(Control::HoverClear(token));
        }
    }

    pub(in crate::app) fn debug_hover_tree(
        &mut self,
        token: u64,
        key: u64,
        action: dap::VariableAction,
    ) -> Result<(), String> {
        self.validate_hover();
        let Some(at) = self.debug.state.paused_at() else {
            return Ok(());
        };
        if self.debug_hover_active(token)
            && self.same_pause(self.debug.serial, at)
            && !self.debug.state.value_pending()
            && self
                .hover_data(token)
                .is_some_and(|h| h.rows.iter().any(|v| v.tree.key == key && v.allows(action)))
        {
            self.debug_control(Control::HoverTree {
                at,
                token,
                key,
                action,
            })?;
        }
        Ok(())
    }

    pub(in crate::app) fn debug_hover_action(
        &mut self,
        token: u64,
        target: u64,
        action: &str,
    ) -> Result<(), String> {
        self.validate_hover();
        if !self.debug_hover_active(token) {
            return Ok(());
        }
        if action == "close" {
            self.dismiss_hover();
            return Ok(());
        }
        let Some(data) = self.hover_data(token) else {
            return Ok(());
        };
        match action {
            "watch" if data.rows.first().is_some_and(|v| v.target == target) => {
                let mut watches = self.debug.state.watches.clone();
                watches.push(Watch::new(data.expression.clone()));
                self.set_watches(watches)?;
                self.dismiss_hover();
                self.status("Expression added to Watch");
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
