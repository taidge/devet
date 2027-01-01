//! Workbench coordinator for calls and type hierarchies. A tree owns its
//! requests independently of completion, hover and the outline.
use super::hierarchy_tree::Tree;
use super::*;
use crate::lsp::navigation::{self, Direction};
use serde_json::Value;
#[path = "hierarchy_editor.rs"]
mod editor;
#[path = "hierarchy_preview.rs"]
mod preview;

pub(super) struct Peek {
    epoch: u64,
    session: u64,
    doc: u64,
    path: PathBuf,
    revision: u64,
    head: usize,
    anchor: usize,
    prior: String,
    direction: Direction,
    tree: Option<Tree>,
    pending: HashMap<u64, Option<usize>>,
    selected: usize,
    site: usize,
    error: String,
    target: Option<Location>,
    pub(super) editor: Option<Box<embedded_editor::Embedded>>,
    bounds: Option<Rect>,
    ticket: u64,
    preview_generation: Arc<std::sync::atomic::AtomicU64>,
}

fn direction(d: Direction) -> (&'static str, &'static str, Direction) {
    use Direction::*;
    match d {
        Incoming => ("Callers of", "Outgoing", Outgoing),
        Outgoing => ("Calls from", "Incoming", Incoming),
        Supertypes => ("Supertypes of", "Subtypes", Subtypes),
        Subtypes => ("Subtypes of", "Supertypes", Supertypes),
    }
}

impl Peek {
    fn current(&self, app: &App) -> bool {
        app.ui.tools.panel_kind.get_untracked() == "hierarchy"
            && !app.diff_open()
            && app.tabs.current().is_some_and(|d| {
                d.id == self.doc
                    && d.revision == self.revision
                    && d.path.as_ref() == Some(&self.path)
            })
            && app
                .editors
                .get(&self.doc)
                .is_some_and(|ed| ed.head == self.head && ed.anchor == self.anchor)
            && app.services.session(self.doc).is_some_and(|s| {
                s.id == self.session && s.state == "Ready" && self.direction.supported(s.navigation)
            })
    }

    fn cancel(&mut self, session: &Session) {
        for (token, _) in self.pending.drain() {
            session.client.cancel(token);
        }
    }

    fn toggle(&mut self, session: &Session, id: usize, token: u64) -> Result<(), String> {
        let tree = self.tree.as_mut().ok_or("Wait for hierarchy preparation")?;
        if let Some(raw) = tree.toggle(id, token)? {
            self.pending.insert(token, Some(id));
            session
                .client
                .request(token, tree.direction().method(), json!({"item":raw}));
        } else if !self.pending.is_empty() {
            let active: HashSet<_> = tree
                .rows()
                .into_iter()
                .filter(|r| r.busy)
                .map(|r| r.id)
                .collect();
            self.pending.retain(|&t, node| {
                if node.is_some_and(|n| !active.contains(&n)) {
                    session.client.cancel(t);
                    false
                } else {
                    true
                }
            });
        }
        Ok(())
    }

    fn select(&mut self, id: usize) {
        if self.selected != id {
            self.selected = id;
            self.site = 0;
        }
    }

    fn apply_reply(
        &mut self,
        token: u64,
        node: Option<usize>,
        result: &Result<Value, String>,
        session: &Session,
        next: u64,
    ) {
        let value = result.as_ref().map_err(Clone::clone);
        if let Some(id) = node {
            let Some(tree) = self.tree.as_mut() else {
                return;
            };
            let edges = value.and_then(|value| navigation::children(self.direction, value));
            if tree.finish(id, token, edges) && id == 0 && self.selected == 0 {
                // On the initial expansion, preview the first actual use.
                if let Some(child) = tree.rows().get(1).filter(|r| r.depth == 1) {
                    self.select(child.id);
                }
            }
        } else {
            match value.and_then(navigation::roots) {
                Ok(roots) if !roots.is_empty() => {
                    self.tree = Some(Tree::new(roots, self.direction));
                    if let Err(e) = self.toggle(session, 0, next) {
                        self.error = e;
                    }
                }
                Ok(_) => {
                    self.error =
                        "No hierarchy at this position. Place the caret on a symbol.".into()
                }
                Err(error) => self.error = error,
            }
        }
    }
}

impl App {
    pub(in crate::app) fn validate_hierarchy(&mut self) {
        if self
            .services
            .hierarchy
            .as_ref()
            .is_some_and(|p| !p.current(self))
        {
            self.close_hierarchy();
        }
    }

    pub(in crate::app) fn close_hierarchy(&mut self) {
        let Some(mut peek) = self.services.hierarchy.take() else {
            return;
        };
        peek.preview_generation
            .store(0, std::sync::atomic::Ordering::Release);
        if let Some(session) = self
            .services
            .servers
            .values()
            .find(|s| s.id == peek.session)
        {
            peek.cancel(session);
        }
        if self.ui.tools.panel_kind.get_untracked() == "hierarchy" {
            set(self.ui.tools.panel_kind, peek.prior);
            self.term_frame();
        }
        let ui = self.ui.peek;
        self.sync_preview_documents();
        ui.editor.clear();
        set(ui.editing, false);
        set(ui.rows, vec![]);
        set(ui.ready, false);
        if self.focus == Focus::Hierarchy {
            self.focus(Focus::Code);
        }
    }

    pub(in crate::app) fn show_hierarchy(&mut self, types: bool) -> Result<(), String> {
        self.close_inlay_browser();
        self.detach_reference();
        if self.diff_open() {
            return Err("Close the diff before opening a hierarchy".into());
        }
        self.close_hierarchy();
        self.hide_suggestions();
        let loc = self.location().ok_or("Open a saved file first")?;
        let uri = Url::from_file_path(&loc.path).map_err(|_| "Invalid LSP path")?;
        let token = semantic::background_token();
        let d = self.tabs.current().unwrap();
        let ed = &self.editors[&d.id];
        let session = self
            .services
            .session(d.id)
            .ok_or("No language server for this file")?;
        if session.state != "Ready" {
            return Err("Wait for the language server to be ready".into());
        }
        let dir = match (types, self.services.outgoing, self.services.supertypes) {
            (true, _, true) => Direction::Supertypes,
            (true, _, false) => Direction::Subtypes,
            (false, true, _) => Direction::Outgoing,
            (false, false, _) => Direction::Incoming,
        };
        if !dir.supported(session.navigation) {
            return Err(if types {
                "Language server does not provide type hierarchy"
            } else {
                "Language server does not provide call hierarchy"
            }
            .into());
        }
        let params = json!({"textDocument":{"uri":uri.as_str()},"position":{"line":loc.line-1,"character":loc.column-1}});
        session.client.request(token, dir.prepare(), params);
        self.services.hierarchy = Some(Peek {
            epoch: token,
            session: session.id,
            doc: d.id,
            path: loc.path,
            revision: d.revision,
            head: ed.head,
            anchor: ed.anchor,
            prior: self.ui.tools.panel_kind.get_untracked(),
            direction: dir,
            tree: None,
            pending: HashMap::from([(token, None)]),
            selected: 0,
            site: 0,
            error: String::new(),
            target: None,
            editor: None,
            bounds: None,
            ticket: 0,
            preview_generation: Default::default(),
        });
        set(self.ui.tools.panel_kind, "hierarchy".into());
        self.suspend_terminal_panel();
        set(self.ui.peek.editing, false);
        self.focus(Focus::Hierarchy);
        self.refresh_hierarchy();
        self.render(false);
        Ok(())
    }

    pub(super) fn hierarchy_reply(
        &mut self,
        session_id: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        let Some(peek) = self.services.hierarchy.as_ref() else {
            return false;
        };
        if peek.session != session_id || !peek.pending.contains_key(&token) {
            return false;
        }
        self.validate_hierarchy();
        let Some(mut peek) = self.services.hierarchy.take() else {
            return true;
        };
        let node = peek.pending.remove(&token).unwrap();
        let next = semantic::background_token();
        let session = self.services.session(peek.doc).unwrap();
        peek.apply_reply(token, node, result, session, next);
        self.services.hierarchy = Some(peek);
        self.refresh_hierarchy();
        true
    }

    pub(in crate::app) fn hierarchy_row(
        &mut self,
        epoch: u64,
        id: usize,
        toggle: bool,
    ) -> Result<(), String> {
        self.validate_hierarchy();
        let token = semantic::background_token();
        let s = &mut self.services;
        let peek = s
            .hierarchy
            .as_mut()
            .filter(|p| p.epoch == epoch)
            .ok_or("Hierarchy changed")?;
        if !peek
            .tree
            .as_ref()
            .is_some_and(|t| t.rows().iter().any(|r| r.id == id))
        {
            return Err("Hierarchy row changed".into());
        }
        if toggle {
            let session = &s.servers[&s.tracked[&peek.doc].language];
            peek.toggle(session, id, token)?;
        }
        peek.select(id);
        set(self.ui.peek.editing, false);
        self.focus(Focus::Hierarchy);
        self.refresh_hierarchy();
        Ok(())
    }

    pub(in crate::app) fn hierarchy_command(&mut self, cmd: &str) -> Result<(), String> {
        self.validate_hierarchy();
        if cmd == "hierarchyFocus" {
            if self.hierarchy_editing() {
                self.focus_hierarchy_editor(false);
                self.focus(Focus::Hierarchy);
            } else {
                self.focus_hierarchy_editor(true);
            }
            return Ok(());
        }
        if cmd == "hierarchyClose" {
            self.close_hierarchy();
            self.focus(Focus::Code);
            self.render(false);
            return Ok(());
        }
        let token = semantic::background_token();
        let s = &mut self.services;
        let peek = s.hierarchy.as_mut().ok_or("Open a hierarchy first")?;
        let session = &s.servers[&s.tracked[&peek.doc].language];
        let tree = peek.tree.as_mut().ok_or("No hierarchy ready")?;
        let id = peek.selected;
        let rows = tree.rows();
        let pos = rows
            .iter()
            .position(|r| r.id == id)
            .ok_or("Hierarchy selection expired")?;
        let row = &rows[pos];
        match cmd {
            "hierarchySwitch" | "hierarchyRefocus" => {
                if cmd == "hierarchySwitch" {
                    peek.direction = direction(peek.direction).2;
                    match peek.direction {
                        Direction::Incoming | Direction::Outgoing => {
                            s.outgoing = peek.direction == Direction::Outgoing
                        }
                        _ => s.supertypes = peek.direction == Direction::Supertypes,
                    }
                    tree.switch(peek.direction);
                } else {
                    let root = tree.item(id).unwrap().clone();
                    *tree = Tree::new(vec![root], peek.direction);
                }
                peek.cancel(session);
                peek.epoch = token;
                peek.selected = 0;
                peek.site = 0;
                peek.target = None;
                peek.toggle(session, 0, token)?;
                if let Some(child) = peek
                    .tree
                    .as_ref()
                    .unwrap()
                    .rows()
                    .get(1)
                    .filter(|r| r.depth == 1)
                {
                    peek.select(child.id);
                }
            }
            "hierarchyDefinition" | "hierarchyOpen" => {
                let item = tree.item(id).unwrap();
                let target = if cmd == "hierarchyDefinition" {
                    Location {
                        path: item.path.clone(),
                        line: item.selection.start.0 + 1,
                        column: item.selection.start.1 + 1,
                    }
                } else {
                    peek.target.clone().ok_or("Select a source location")?
                };
                self.close_hierarchy();
                self.navigate(target);
                return Ok(());
            }
            "hierarchyPrevSite" | "hierarchyNextSite" => {
                let count = tree.targets(id).len();
                if count > 0 {
                    peek.site = (peek.site
                        + if cmd == "hierarchyNextSite" {
                            1
                        } else {
                            count - 1
                        })
                        % count;
                }
            }
            "hierarchyDown" => peek.select(rows[(pos + 1).min(rows.len() - 1)].id),
            "hierarchyUp" => peek.select(rows[pos.saturating_sub(1)].id),
            "hierarchyFirst" => peek.select(rows[0].id),
            "hierarchyLast" => peek.select(rows.last().unwrap().id),
            "hierarchyRight" if row.expanded => {
                if let Some(child) = rows.get(pos + 1).filter(|r| r.depth > row.depth) {
                    peek.select(child.id);
                }
            }
            "hierarchyLeft" if !row.expanded || row.leaf => {
                if let Some(parent) = rows[..pos].iter().rev().find(|r| r.depth < row.depth) {
                    peek.select(parent.id);
                }
            }
            "hierarchyLeft" | "hierarchyRight" | "hierarchyToggle" => {
                peek.toggle(session, id, token)?
            }
            _ => return Err("Unknown hierarchy action".into()),
        }
        set(self.ui.peek.editing, false);
        self.focus(Focus::Hierarchy);
        self.refresh_hierarchy();
        Ok(())
    }
}
