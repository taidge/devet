//! Explorer outline. Reuse the exact symbol snapshot used by breadcrumbs.
//! Tree indices are valid only for the recorded document, pane and epoch.
use super::*;
use devet_editor::{
    outline::Symbol,
    outline_tree::{Move, Options, Sort, Tree, View},
};
use ui::OutlineRow;

const PAGE: usize = 256;

#[derive(Default)]
struct Memory {
    folded: HashSet<String>,
    selected: Option<String>,
}

#[derive(Default)]
pub(super) struct Pane {
    pub(super) options: Options,
    pub(super) markers_changed: bool,
    // The server and the folding fallback have independent node identities.
    saved: HashMap<(u64, bool), Memory>,
    stamp: Option<(u64, u64, bool)>,
    local: bool,
    loading: bool,
    symbols: Arc<Vec<Symbol>>,
    lines: Vec<usize>,
    tree: Tree,
    view: View,
    folded: HashSet<usize>,
    query: String,
    selected: Option<usize>,
    before_search: Option<usize>,
    current: Option<usize>,
    epoch: u64,
}

// Work from sorted coordinates so many diagnostics on one long line only
// scan the prefix once. Ignore stale positions and split surrogate pairs.
fn markers(app: &App, doc: &Document, ed: &Editor) -> Vec<(usize, u8)> {
    let Some(path) = doc.path.as_ref() else {
        return vec![];
    };
    let mut positions: Vec<_> = app
        .services
        .issues
        .get(path)
        .into_iter()
        .flatten()
        .chain(app.problems.task_marks.get(path).into_iter().flatten())
        .filter(|d| matches!(d.severity, 1 | 2) && d.line > 0 && d.column > 0)
        .map(|d| (d.line - 1, d.column - 1, d.severity))
        .collect();
    positions.sort_unstable();
    let mut line = None;
    let mut at = 0;
    let mut units = 0;
    let mut result = vec![];
    for (row, column, severity) in positions {
        if line != Some(row) {
            let Some(start) = ed.folds().start(row) else {
                continue;
            };
            line = Some(row);
            at = start;
            units = 0;
        }
        while units < column {
            let Some(c) = doc.text[at..].chars().next().filter(|&c| c != '\n') else {
                break;
            };
            units += c.len_utf16();
            at += c.len_utf8();
        }
        if units == column {
            result.push((at, severity))
        }
    }
    result
}

impl Pane {
    fn remember(&mut self) {
        if let Some((id, _, _)) = self.stamp {
            let selected = if self.query.is_empty() {
                self.selected
            } else {
                self.before_search
            };
            self.saved.insert(
                (id, self.local),
                Memory {
                    folded: self
                        .folded
                        .iter()
                        .filter_map(|&i| self.tree.keys.get(i).cloned())
                        .collect(),
                    selected: selected.and_then(|i| self.tree.keys.get(i).cloned()),
                },
            );
        }
    }
    fn restore(&mut self) {
        self.folded.clear();
        self.selected = None;
        let Some((id, _, _)) = self.stamp else { return };
        if let Some(saved) = self.saved.remove(&(id, self.local)) {
            for (i, key) in self.tree.keys.iter().enumerate() {
                if self.tree.branch[i] && saved.folded.contains(key) {
                    self.folded.insert(i);
                }
                if Some(key) == saved.selected.as_ref() {
                    self.selected = Some(i)
                }
            }
        }
        self.before_search = self.selected;
    }
    fn rebuild(&mut self, search: bool) {
        self.epoch = self.epoch.wrapping_add(1);
        self.view = View::build(
            &self.symbols,
            &self.tree,
            &self.options,
            &self.query,
            &self.folded,
        );
        if search && !self.query.is_empty() {
            self.selected = self.view.matches.first().copied();
        } else if self.selected.is_none_or(|i| !self.view.rows.contains(&i)) {
            self.selected = self
                .view
                .matches
                .first()
                .or_else(|| self.view.rows.first())
                .copied();
        }
    }
    fn set_query(&mut self, query: String) {
        if self.query.is_empty() && !query.is_empty() {
            self.before_search = self.selected;
        }
        if query.is_empty() && !self.query.is_empty() {
            self.selected = self.before_search.take();
        }
        self.query = query;
        self.rebuild(true);
    }
    fn reveal(&mut self, index: usize) {
        let mut parent = self.symbols[index].parent;
        let mut changed = false;
        while let Some(p) = parent {
            changed |= self.folded.remove(&p);
            parent = self.symbols[p].parent;
        }
        self.selected = Some(index);
        if changed {
            self.rebuild(false)
        }
    }

    fn publish(&self, ui: ui::OutlineUi, scope: &Scope, scroll: bool) {
        set(ui.options, self.options.clone());
        let selected = self
            .selected
            .and_then(|s| self.view.rows.iter().position(|&i| i == s))
            .unwrap_or(0);
        let first = selected / PAGE * PAGE;
        let last = (first + PAGE).min(self.view.rows.len());
        let page = |index, name: &str| OutlineRow {
            epoch: self.epoch,
            index,
            name: name.into(),
            kind: 100,
            detail: String::new(),
            line: 0,
            depth: 0,
            branch: false,
            expanded: false,
            active: false,
            matched: false,
            current: false,
            errors: 0,
            warnings: 0,
        };
        let mut rows = vec![];
        if first > 0 {
            rows.push(page(self.view.rows[first - 1], "Previous page"))
        }
        let matches: HashSet<_> = self.view.matches.iter().copied().collect();
        for &i in &self.view.rows[first..last] {
            let sym = &self.symbols[i];
            let badge = self.tree.badges[i];
            rows.push(OutlineRow {
                epoch: self.epoch,
                index: i,
                name: sym.name.clone(),
                kind: sym.kind,
                detail: sym.detail.clone(),
                line: self.lines[i],
                depth: self.tree.depth[i],
                branch: self.tree.branch[i],
                expanded: self.view.expanded.contains(&i),
                matched: matches.contains(&i),
                active: Some(i) == self.selected,
                current: Some(i) == self.current,
                errors: badge.errors,
                warnings: badge.warnings,
            });
        }
        if last < self.view.rows.len() {
            rows.push(page(self.view.rows[last], "Next page"))
        }
        let message = if self.stamp.is_none() {
            "Open a text editor to see symbols"
        } else if self.symbols.is_empty() && self.loading {
            "Loading symbols…"
        } else if self.symbols.is_empty() {
            "No symbols in this editor"
        } else if !self.query.is_empty() && matches.is_empty() {
            "No matching symbols"
        } else if self.local && self.loading {
            "Local scopes · Loading symbols…"
        } else if self.local {
            "Local folding scopes"
        } else {
            ""
        };
        set(ui.message, message.into());
        set(
            ui.count,
            if self.query.is_empty() {
                self.symbols.len().to_string()
            } else {
                format!("{} / {}", matches.len(), self.symbols.len())
            },
        );
        set(ui.rows, rows);
        if scroll {
            ui.scroll(scope, selected - first + usize::from(first != 0))
        }
    }
}

impl App {
    pub(super) fn reset_outline(&mut self) {
        self.outline = Pane {
            epoch: self.outline.epoch.wrapping_add(1),
            ..Default::default()
        };
        let ui = self.ui.outline;
        set(ui.query, String::new());
        self.outline.publish(ui, &self.scope, false);
    }

    pub(super) fn sync_outline(&mut self) {
        let ui = self.ui.outline;
        set(ui.options, self.outline.options.clone());
        if !self.outline.options.open || self.panel != "explorer" {
            return;
        }
        let Some(doc) = self.tabs.current().filter(|_| !self.diff_open()) else {
            let p = &mut self.outline;
            if p.stamp.is_some() {
                p.remember();
                p.stamp = None;
                p.symbols = Default::default();
                p.tree = Default::default();
                p.selected = None;
                p.before_search = None;
                p.current = None;
                p.rebuild(false);
            }
            p.publish(ui, &self.scope, false);
            return;
        };
        let Some(ed) = self.editors.get(&doc.id) else {
            return;
        };
        let stamp = Some((doc.id, doc.revision, self.panes.right));
        let (symbols, local) = self.outline_snapshot();
        let loading = local && self.waiting_for_symbols(doc.id);
        let p = &self.outline;
        let current = Tree::active(&symbols, ed.head);
        let changed = p.stamp != stamp || !Arc::ptr_eq(&p.symbols, &symbols);
        let refresh = changed || p.markers_changed;
        let moved = current != p.current;
        if !refresh && !moved && loading == p.loading {
            return;
        }
        let points = if refresh {
            markers(self, doc, ed)
        } else {
            vec![]
        };
        let p = &mut self.outline;
        if changed {
            p.remember();
            p.saved
                .retain(|&(id, _), _| self.tabs.docs.iter().any(|d| d.id == id));
            p.stamp = stamp;
            p.local = local;
            p.symbols = symbols;
            p.lines = p
                .symbols
                .iter()
                .map(|s| ed.folds().line_of(s.target) + 1)
                .collect();
        }
        p.current = current;
        p.loading = loading;
        if refresh {
            p.tree = Tree::build(&p.symbols, p.options.sort, &points);
            p.markers_changed = false;
            if changed {
                p.restore();
                p.rebuild(true);
            }
        }
        let follow = p.options.follow && p.query.is_empty() && (moved || changed);
        if follow && let Some(i) = current {
            p.reveal(i);
        }
        p.publish(ui, &self.scope, follow || changed);
    }
    pub(super) fn outline_query(&mut self) {
        let query = self.ui.outline.query.get_untracked();
        if self.outline.query != query {
            self.outline.set_query(query);
            self.outline.publish(self.ui.outline, &self.scope, true)
        }
    }

    pub(super) fn outline_row(
        &mut self,
        epoch: u64,
        index: usize,
        cmd: &str,
    ) -> Result<(), String> {
        let p = &mut self.outline;
        let stale = "The outline changed. Select a current symbol.";
        if self.panel != "explorer"
            || !p.options.open
            || epoch != p.epoch
            || p.stamp
                != self
                    .tabs
                    .current()
                    .map(|d| (d.id, d.revision, self.panes.right))
            || !p.view.rows.contains(&index)
        {
            return Err(stale.into());
        }
        p.selected = Some(index);
        match cmd {
            "toggle" | "deep" => {
                if !p.query.is_empty() {
                    // A find temporarily opens paths. Apply a deliberate fold
                    // to the unfiltered tree and reveal its root.
                    set(self.ui.outline.query, String::new());
                    p.set_query(String::new());
                    p.reveal(index);
                }
                View::toggle(&p.symbols, &mut p.folded, index, cmd == "deep");
                p.rebuild(false);
            }
            "page" => {}
            "open" | "side" => {
                let (id, _, _) = p.stamp.ok_or(stale)?;
                let doc = self.tabs.current().ok_or(stale)?;
                let target = p.symbols[index].target;
                let line = p.lines[index] - 1;
                let start = self
                    .editors
                    .get(&id)
                    .and_then(|ed| ed.folds().start(line))
                    .ok_or(stale)?;
                let col = doc
                    .text
                    .get(start..target)
                    .ok_or(stale)?
                    .encode_utf16()
                    .count()
                    + 1;
                p.publish(self.ui.outline, &self.scope, false);
                if self.diff_open() {
                    return Err(stale.into());
                }
                if cmd == "side" {
                    if self.panes.other.is_none() {
                        self.pane_command("split");
                    } else {
                        self.focus_pane(!self.panes.right);
                    }
                    if self.tabs.current().is_some_and(|d| d.id != id)
                        && self
                            .tabs
                            .docs
                            .iter()
                            .any(|d| d.id == id && d.path.is_none())
                    {
                        self.tabs.select(id);
                    }
                    // The opposite editor could display a different document.
                    if self.tabs.active != Some(id) {
                        let path = self
                            .tabs
                            .docs
                            .iter()
                            .find(|d| d.id == id)
                            .and_then(|d| d.path.clone())
                            .ok_or(stale)?;
                        self.navigate(crate::language::Location {
                            path,
                            line: line + 1,
                            column: col,
                        });
                        return Ok(());
                    }
                }
                self.jump_to_line(line, col);
                return Ok(());
            }
            _ => return Err("Unknown outline action".into()),
        }
        self.focus(Focus::Outline);
        self.outline.publish(self.ui.outline, &self.scope, true);
        Ok(())
    }

    pub(super) fn outline_command(&mut self, cmd: &str) -> Result<(), String> {
        let ui = self.ui.outline;
        let visible = self.panel == "explorer" && self.outline.options.open;
        if cmd == "outlineToggle" && visible {
            self.outline.options.open = false;
            self.outline.epoch = self.outline.epoch.wrapping_add(1);
            set(ui.options, self.outline.options.clone());
            set(ui.rows, vec![]);
            set(ui.count, String::new());
            self.focus(Focus::Code);
            self.render(false);
            return Ok(());
        }
        if !visible {
            self.panel = "explorer";
            self.layout();
            self.outline.options.open = true;
            self.render(false);
        }
        if cmd == "outlineRefresh" {
            self.refresh_outline_symbols();
            self.focus(Focus::Outline);
            return Ok(());
        }
        let p = &mut self.outline;
        match cmd {
            "outlineFocus" | "outlineToggle" => {}
            "outlineEscape" if p.query.is_empty() => {
                self.focus(Focus::Code);
                self.render(false);
                return Ok(());
            }
            "outlineEscape" | "outlineClear" => {
                set(ui.query, String::new());
                p.set_query(String::new());
            }
            "outlineFollow" | "outlineReveal" => {
                if cmd == "outlineFollow" {
                    p.options.follow = !p.options.follow;
                }
                if p.options.follow || cmd == "outlineReveal" {
                    if !p.query.is_empty() {
                        set(ui.query, String::new());
                        p.set_query(String::new());
                    }
                    if let Some(i) = p.current {
                        p.reveal(i)
                    }
                }
            }
            "outlinePosition" | "outlineName" | "outlineKind" | "outlineSort" => {
                p.options.sort = match cmd {
                    "outlinePosition" => Sort::Position,
                    "outlineName" => Sort::Name,
                    "outlineKind" => Sort::Kind,
                    _ => match p.options.sort {
                        Sort::Position => Sort::Name,
                        Sort::Name => Sort::Kind,
                        Sort::Kind => Sort::Position,
                    },
                };
                // Sorting only changes presentation order. Preserve badges
                // and symbol identities, including the current selection.
                p.tree.order = Tree::build(&p.symbols, p.options.sort, &[]).order;
                p.rebuild(false);
            }
            "outlineFilter" | "outlineFuzzy" => {
                if cmd == "outlineFilter" {
                    p.options.filter = !p.options.filter;
                } else {
                    p.options.fuzzy = !p.options.fuzzy;
                }
                p.rebuild(true);
            }
            "outlineCollapse" => {
                if !p.query.is_empty() {
                    set(ui.query, String::new());
                    p.set_query(String::new());
                }
                if p.tree
                    .branch
                    .iter()
                    .enumerate()
                    .any(|(i, &b)| b && !p.folded.contains(&i))
                {
                    p.folded = p
                        .tree
                        .branch
                        .iter()
                        .enumerate()
                        .filter_map(|(i, &b)| b.then_some(i))
                        .collect();
                    while let Some(parent) = p.selected.and_then(|i| p.symbols[i].parent) {
                        p.selected = Some(parent);
                    }
                } else {
                    p.folded.clear();
                }
                p.rebuild(false);
            }
            "outlineOpen" | "outlineSide" | "outlineLeft" | "outlineRight" | "outlineDeep" => {
                let Some(i) = p.selected else { return Ok(()) };
                let epoch = p.epoch;
                let expanded = p.view.expanded.contains(&i);
                let action = match cmd {
                    "outlineOpen" => Some("open"),
                    "outlineSide" => Some("side"),
                    "outlineDeep" if p.tree.branch[i] => Some("deep"),
                    "outlineLeft" if expanded => Some("toggle"),
                    "outlineRight" if p.tree.branch[i] && !expanded => Some("toggle"),
                    _ => None,
                };
                if let Some(action) = action {
                    return self.outline_row(epoch, i, action);
                }
                let motion = if cmd == "outlineRight" {
                    Move::Child
                } else {
                    Move::Parent
                };
                if let Some(index) = p.view.navigate(&p.symbols, p.selected, motion) {
                    p.selected = Some(index);
                }
            }
            _ => {
                let motion = match cmd {
                    "outlineUp" => Move::Up,
                    "outlineDown" => Move::Down,
                    "outlineFirst" => Move::First,
                    "outlineLast" => Move::Last,
                    "outlinePageUp" => Move::PageUp,
                    "outlinePageDown" => Move::PageDown,
                    "outlineNextMatch" => Move::NextMatch,
                    "outlinePrevMatch" => Move::PrevMatch,
                    _ => return Err("Unknown outline command".into()),
                };
                if let Some(index) = p.view.navigate(&p.symbols, p.selected, motion) {
                    p.selected = Some(index);
                }
            }
        }
        self.outline.publish(ui, &self.scope, true);
        let was_editor = self.focus == Focus::Code;
        self.focus(Focus::Outline);
        if was_editor {
            self.render(false);
        }
        Ok(())
    }
}
#[cfg(test)]
#[path = "outline_pane_tests.rs"]
pub(super) mod tests;
