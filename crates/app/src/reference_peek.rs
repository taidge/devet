//! A single LSP location preview owned by the active document and pane.
use super::reference_model::{self, Model, Target};
use super::*;
use crate::app::goto_settings::Multiple;
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use ui::reference_ui::{self, Card, Row};
#[path = "reference_editor.rs"]
mod reference_editor;
#[path = "symbol_navigation.rs"]
mod symbol_navigation;
use super::embedded_editor::Embedded;

#[derive(Clone, Copy)]
enum Visit {
    Select,
    Jump,
    Navigate,
}

pub(super) struct Navigation {
    doc: u64,
    revision: u64,
    right: bool,
    key: String,
    model: Model,
    index: usize,
}

const PAGE: usize = 96;
const STALE: &str = "This reference is no longer available";
const EMPTY: &str = "No active references preview";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Definition,
    Declaration,
    Type,
    Implementation,
    References,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Peek,
    Go,
    Side,
}

#[derive(Clone, Copy)]
pub(super) struct Lookup {
    visited: u16,
    // Clicks query the glyph under the mouse, preserving the user's selection.
    at: Option<(usize, usize)>,
    kind: Kind,
    mode: Mode,
    pub(super) right: bool,
}

fn action(id: &str) -> Option<(Kind, Mode)> {
    use Kind::*;
    use Mode::*;
    Some(match id {
        "editor.action.revealDefinition" | "editor.action.goToDeclaration" => (Definition, Go),
        "editor.action.revealDefinitionAside" | "editor.action.openDeclarationToTheSide" => {
            (Definition, Side)
        }
        "editor.action.peekDefinition" | "editor.action.previewDeclaration" => (Definition, Peek),
        "editor.action.revealDeclaration" => (Declaration, Go),
        "editor.action.peekDeclaration" => (Declaration, Peek),
        "editor.action.goToTypeDefinition" => (Type, Go),
        "editor.action.peekTypeDefinition" => (Type, Peek),
        "editor.action.goToImplementation" => (Implementation, Go),
        "editor.action.peekImplementation" => (Implementation, Peek),
        "editor.action.goToReferences" => (References, Go),
        "editor.action.referenceSearch.trigger" => (References, Peek),
        _ => return None,
    })
}

pub(in crate::app) fn reference_command(id: &str) -> bool {
    action(id).is_some()
        || id.starts_with("referencePeek:")
        || matches!(
            id,
            "editor.gotoNextSymbolFromResult"
                | "editor.gotoNextSymbolFromResult.cancel"
                | "goToNextReference"
                | "goToPreviousReference"
                | "goToNextReferenceFromEmbeddedEditor"
                | "goToPreviousReferenceFromEmbeddedEditor"
                | "closeReferenceSearch"
                | "closeReferenceSearchEditor"
                | "togglePeekWidgetFocus"
                | "openReference"
                | "openReferenceToSide"
                | "revealReference"
                | "referenceUp"
                | "referenceDown"
                | "referenceHome"
                | "referenceEnd"
                | "referencePageUp"
                | "referencePageDown"
                | "referenceLeft"
                | "referenceRight"
        )
}

impl Lookup {
    pub(super) fn request(self, params: &mut Value) -> (&'static str, &'static str) {
        if let Some((line, column)) = self.at {
            params["position"] = json!({"line":line-1,"character":column-1});
        }
        match self.kind {
            Kind::Definition => ("textDocument/definition", "Looking up definition…"),
            Kind::Declaration => ("textDocument/declaration", "Looking up declaration…"),
            Kind::Implementation => ("textDocument/implementation", "Finding implementations…"),
            Kind::Type => ("textDocument/typeDefinition", "Looking up type definition…"),
            Kind::References => {
                params["context"] = json!({"includeDeclaration":true});
                ("textDocument/references", "Finding references…")
            }
        }
    }
    fn title(self) -> &'static str {
        match self.kind {
            Kind::Definition => "Definitions",
            Kind::Declaration => "Declarations",
            Kind::Type => "Type Definitions",
            Kind::Implementation => "Implementations",
            Kind::References => "References",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Node {
    File(usize),
    Item(usize),
}

pub(super) struct Peek {
    doc: u64,
    revision: u64,
    anchor: Location,
    lookup: Lookup,
    model: Model,
    selected: usize,
    focused: Node,
    expanded: Vec<bool>,
    height: usize,
    card: Card,
    pub(super) embedded: Option<Box<Embedded>>,
    snippets: HashMap<usize, String>,
    read: Arc<AtomicU64>,
}

impl Drop for Peek {
    fn drop(&mut self) {
        self.read.store(0, Ordering::Release);
    }
}

impl Peek {
    fn flat(&self) -> Vec<Node> {
        let mut nodes = Vec::new();
        for (i, group) in self.model.groups.iter().enumerate() {
            if self.model.groups.len() > 1 {
                nodes.push(Node::File(i));
            }
            if self.expanded[i] {
                nodes.extend(group.items.clone().map(Node::Item));
            }
        }
        nodes
    }

    fn rebuild(&mut self, root: &Path) {
        let nodes = self.flat();
        let page = nodes
            .iter()
            .position(|n| *n == self.focused)
            .unwrap_or_default()
            / PAGE;
        let start = page * PAGE;
        self.card.previous_page = page != 0;
        self.card.next_page = start + PAGE < nodes.len();
        self.card.detail = format!(
            "{} of {}{} · {} {}",
            self.selected + 1,
            self.model.items.len(),
            if self.model.truncated { "+" } else { "" },
            self.model.groups.len(),
            if self.model.groups.len() == 1 {
                "file"
            } else {
                "files"
            }
        );
        self.card.rows = nodes
            .iter()
            .skip(start)
            .take(PAGE)
            .map(|&node| {
                let focused = node == self.focused && self.card.tree_focus;
                match node {
                    Node::File(i) => {
                        let g = &self.model.groups[i];
                        Row {
                            op: format!("group:{i}"),
                            label: relative(root, &g.path),
                            detail: g.items.len().to_string(),
                            group: true,
                            expanded: self.expanded[i],
                            selected: false,
                            focused,
                        }
                    }
                    Node::Item(i) => {
                        let loc = &self.model.items[i].at;
                        Row {
                            op: format!("select:{i}"),
                            label: format!("{}:{}", loc.line, loc.column),
                            detail: self
                                .snippets
                                .get(&i)
                                .cloned()
                                .unwrap_or_else(|| relative(root, &loc.path)),
                            group: false,
                            expanded: false,
                            selected: i == self.selected,
                            focused,
                        }
                    }
                }
            })
            .collect();
    }

    fn select(&mut self, i: usize) {
        self.selected = i;
        self.focused = Node::Item(i);
        self.expanded[self.model.items[i].group] = true;
    }
}
impl App {
    fn reference_current(&self, p: &Peek) -> bool {
        !self.diff_open()
            && self.terminal_editor_id().is_none()
            && self.panes.right == p.lookup.right
            && self.tabs.current().is_some_and(|d| {
                d.id == p.doc && d.revision == p.revision && d.path.as_ref() == Some(&p.anchor.path)
            })
    }

    pub(in crate::app) fn reference_visible(&self) -> bool {
        self.services
            .references
            .as_ref()
            .is_some_and(|p| self.reference_current(p))
            && self.preview_frame(Preview::Reference).is_some()
    }

    pub(in crate::app) fn reference_tree_focused(&self) -> bool {
        self.services
            .references
            .as_ref()
            .is_some_and(|p| p.card.tree_focus)
            && self.reference_visible()
    }

    pub(in crate::app) fn detach_reference(&mut self) -> bool {
        let pending = self
            .services
            .pending
            .as_ref()
            .is_some_and(|p| matches!(p.request, Request::Lookup(_) | Request::Compact(..)));
        if pending {
            self.hide_suggestions();
        }
        let Some(p) = self.services.references.take() else {
            return pending;
        };
        self.release_preview(p.doc);
        self.sync_preview_documents();
        for ui in self.ui.references {
            set(ui.data, None);
        }
        true
    }

    pub(in crate::app) fn close_reference(&mut self) -> bool {
        if !self.detach_reference() {
            return false;
        }
        self.focus(Focus::Code);
        self.render(false);
        true
    }

    pub(in crate::app) fn prepare_reference(&mut self) {
        self.follow_symbols();
        let Some(p) = self.services.references.as_ref() else {
            return;
        };
        if !self.reference_current(p) {
            self.detach_reference();
            return;
        }
        let limit = viewport::rows(self.bounds.height).min(50) * 4 / 5;
        let rows = if limit < 4 || self.preview_width() < 148. {
            0
        } else {
            p.height.min(limit)
        };
        self.reserve_preview(Preview::Reference, p.anchor.line, rows);
    }

    pub(in crate::app) fn sync_reference(&mut self) {
        if self.services.references.is_none() {
            return;
        }
        self.ensure_reference_source();
        self.sync_preview_documents();
        let frame = self.preview_frame(Preview::Reference);
        let card = &mut self.services.references.as_mut().unwrap().card;
        ui::peek_zone_ui::present(
            self.ui.references.map(|ui| ui.data),
            self.panes.right,
            frame,
            card,
            |p, f| p.frame = f,
        );
        if frame.is_some() {
            let id = self.reference_editor_model().map(|(d, _)| d.id);
            self.mark_embedded(self.ui.references[self.panes.right as usize].editor, id);
            self.render_reference_editor();
        }
        self.refresh_embedded_popup();
    }

    pub(in crate::app) fn reference_sashes(&self) -> Option<ReferenceSashes> {
        let p = self.services.references.as_ref()?;
        if !self.reference_current(p) {
            return None;
        }
        let f = self.preview_frame(Preview::Reference)?;
        let r = f.bounds;
        let x = self.bounds.x + r.x;
        let y = self.bounds.y + r.y;
        let bottom = (f.offset + r.height >= f.full_height).then_some(Rect {
            x,
            y: y + r.height - 4.,
            width: r.width,
            height: 4.,
        });
        let split = reference_ui::split_width(r.width, p.card.ratio);
        let left = split.unwrap_or(0.);
        let start = (reference_ui::header_height(r.width) - f.offset).max(0.);
        let end = (f.full_height - 4. - f.offset).min(r.height);
        let divider = (split.is_some() && end > start).then_some(Rect {
            x: x + left,
            y: y + start,
            width: 4.,
            height: end - start,
        });
        Some(ReferenceSashes {
            token: p.card.token,
            bottom,
            divider,
            rows: (f.full_height / viewport::LINE) as usize,
            left,
            width: r.width,
        })
    }

    pub(in crate::app) fn resize_reference(
        &mut self,
        token: u64,
        rows: Option<usize>,
        ratio: Option<f64>,
    ) -> bool {
        let Some(p) = self.services.references.as_ref() else {
            return false;
        };
        if p.card.token != token || !self.reference_current(p) {
            return false;
        }
        let width = self.preview_width();
        let p = self.services.references.as_mut().unwrap();
        match (rows, ratio) {
            (Some(h @ 6..=34), None) => p.height = h,
            (None, Some(r)) if r.is_finite() => {
                let Some(left) = reference_ui::split_width(width, r.clamp(0., 1.)) else {
                    return false;
                };
                p.card.ratio = left / width;
            }
            _ => return false,
        }
        self.services.reference_layout =
            Some((p.height as u8, (p.card.ratio * 1000.).round() as u16));
        if rows.is_some() {
            self.render(false);
        } else {
            self.sync_reference();
        }
        true
    }

    fn open_reference_peek(
        &mut self,
        lookup: Lookup,
        model: Model,
        title: &str,
        preferred: Option<usize>,
    ) -> Result<(), String> {
        let mut anchor = self.location().ok_or(STALE)?;
        if preferred.is_none()
            && let Some((line, column)) = lookup.at
        {
            (anchor.line, anchor.column) = (line, column);
        }
        let selected = preferred.unwrap_or_else(|| {
            if lookup.kind == Kind::References {
                model.nearest(&anchor)
            } else {
                model.first
            }
        });
        self.detach_preview();
        self.focus_hierarchy_editor(false);
        self.hide_suggestions();
        self.dismiss_hover();
        let doc = self.tabs.current().ok_or(STALE)?;
        let (height, ratio) = self.services.reference_layout.unwrap_or((18, 620));
        let card = Card {
            token: self.services.next(),
            frame: Default::default(),
            title: title.into(),
            detail: String::new(),
            location: String::new(),
            ratio: f64::from(ratio) / 1000.,
            rows: Vec::new(),
            editor_focus: false,
            message: String::new(),
            tree_focus: true,
            previous_page: false,
            next_page: false,
        };
        let mut p = Peek {
            doc: doc.id,
            revision: doc.revision,
            lookup,
            anchor,
            selected,
            focused: Node::Item(selected),
            expanded: vec![false; model.groups.len()],
            height: height.into(),
            model,
            card,
            embedded: None,
            snippets: HashMap::new(),
            read: Arc::new(AtomicU64::new(0)),
        };
        p.select(selected);
        self.status(format!("{} · {}", title, p.model.items.len()));
        self.services.references = Some(p);
        self.refresh_reference();
        self.focus(Focus::Code);
        self.render(true);
        Ok(())
    }

    fn refresh_reference(&mut self) {
        let ticket = self.services.next();
        let Some(p) = self.services.references.as_mut() else {
            return;
        };
        let index = p.selected;
        p.read.store(0, Ordering::Release);
        if !p.load(&self.root, &mut self.tabs, None) {
            p.read.store(ticket, Ordering::Release);
            let path = p.model.items[index].at.path.clone();
            let latest = p.read.clone();
            let bus = self.bus.clone();
            thread::spawn(move || {
                thread::sleep(std::time::Duration::from_millis(40));
                if latest.load(Ordering::Acquire) != ticket {
                    return;
                }
                let source = workspace::read(&path);
                if latest.load(Ordering::Acquire) == ticket {
                    bus.post(Message::ReferenceSource(ticket, index, source));
                }
            });
        }
        self.sync_reference();
    }

    pub(in crate::app) fn reference_source(
        &mut self,
        ticket: u64,
        index: usize,
        source: Result<String, String>,
    ) {
        let Some(p) = self.services.references.as_ref() else {
            return;
        };
        if ticket == 0
            || p.selected != index
            || p.read.load(Ordering::Acquire) != ticket
            || !self.reference_current(p)
        {
            return;
        }
        let p = self.services.references.as_mut().unwrap();
        p.read.store(0, Ordering::Release);
        p.load(&self.root, &mut self.tabs, Some(source));
        self.sync_reference();
    }
    fn visit_reference(&mut self, target: &Target, side: bool, visit: Visit) -> Result<(), String> {
        let at = &target.at;
        // Check the range before changing the focused tab. Never silently
        // clamp a stale provider location to the last line of another file.
        if let Some(doc) = self
            .tabs
            .docs
            .iter()
            .find(|d| d.path.as_ref() == Some(&at.path))
        {
            reference_model::validate(&doc.text, target)?;
        } else {
            reference_model::validate(&workspace::read(&at.path)?, target)?;
        }
        if side {
            if self.panes.other.is_none() {
                self.pane_command("split");
            } else {
                self.focus_pane(!self.panes.right);
            }
        }
        self.services.symbol_flash = None;
        self.navigate(at.clone());
        let (doc, ed) = self.active().ok_or(STALE)?;
        if doc.path.as_ref() != Some(&at.path) {
            return Err(STALE.into());
        }
        match visit {
            Visit::Select => {
                ed.jump(doc, target.end.0, target.end.1, false);
                ed.jump(doc, at.line, at.column, true);
            }
            Visit::Jump => self.flash_symbol((at.line, at.column), target.end),
            Visit::Navigate => {}
        }
        self.render(true);
        Ok(())
    }

    fn follow_reference(&mut self, index: usize, keep: bool, side: bool) -> Result<(), String> {
        let mut p = self.services.references.take().ok_or(EMPTY)?;
        let target = p.model.items[index].clone();
        self.release_preview(p.doc);
        self.sync_preview_documents();
        for ui in self.ui.references {
            set(ui.data, None);
        }
        let result = self.visit_reference(&target, side, Visit::Select);
        if side && self.panes.right != p.lookup.right {
            self.focus_pane(p.lookup.right);
        }
        if result.is_ok() && !keep && !side {
            return Ok(());
        }
        if result.is_ok() && !side {
            let doc = self.tabs.current().ok_or(STALE)?;
            p.doc = doc.id;
            p.revision = doc.revision;
            p.anchor = target.at;
        }
        if self.reference_current(&p) {
            p.select(index);
            p.card.token = self.services.next();
            self.services.references = Some(p);
            self.refresh_reference();
            self.render(true);
        } else {
            self.render(false);
        }
        result
    }

    pub(in crate::app) fn run_reference_command(&mut self, id: &str) -> Result<(), String> {
        if id == "editor.gotoNextSymbolFromResult" {
            return self.next_symbol();
        }
        if id == "editor.gotoNextSymbolFromResult.cancel" {
            self.cancel_symbols();
            return Ok(());
        }
        if let Some((kind, mode)) = action(id) {
            if self.diff_open() || self.terminal_editor_id().is_some() {
                return Err("Open a source document first".into());
            }
            self.cancel_symbols();
            self.close_reference();
            return self.send_request(
                Request::Lookup(Lookup::new(kind, mode, self.panes.right)),
                false,
            );
        }
        if matches!(id, "closeReferenceSearch" | "closeReferenceSearchEditor") {
            self.close_reference();
            return Ok(());
        }
        let p = self.services.references.as_ref().ok_or(EMPTY)?;
        if !self.reference_current(p) {
            self.close_reference();
            return Err(STALE.into());
        }
        let op = if let Some(payload) = id.strip_prefix("referencePeek:") {
            let (token, op) = payload.split_once(':').ok_or(STALE)?;
            if token.parse::<u64>().ok() != Some(p.card.token) || !self.reference_visible() {
                return Err(STALE.into());
            }
            op
        } else {
            match id {
                "goToNextReference" | "goToNextReferenceFromEmbeddedEditor" => "next",
                "goToPreviousReference" | "goToPreviousReferenceFromEmbeddedEditor" => "prev",
                "togglePeekWidgetFocus" => "focus",
                "openReferenceToSide" => "side",
                "openReference" => "open",
                "revealReference" => "reveal",
                other => other,
            }
        };
        if op == "close" {
            self.close_reference();
            return Ok(());
        }
        if op == "next" || op == "prev" {
            let i = p.model.cycle(p.selected, op == "prev");
            return self.follow_reference(i, true, false);
        }
        if matches!(op, "open" | "side" | "reveal")
            && !(op == "reveal" && matches!(p.focused, Node::File(_)))
        {
            return self.follow_reference(
                p.selected,
                op == "reveal" && p.lookup.mode == Mode::Peek,
                op == "side" || (op == "reveal" && p.lookup.mode == Mode::Side),
            );
        }

        let p = self.services.references.as_mut().unwrap();
        let old = p.selected;
        let nodes = p.flat();
        let cursor = nodes.iter().position(|n| *n == p.focused).ok_or(STALE)?;
        let mut focus = p.focused;
        let mut tree = true;
        match op {
            "focus" => tree = p.card.editor_focus,
            "referenceUp" => focus = nodes[cursor.saturating_sub(1)],
            "referenceDown" => focus = nodes[(cursor + 1).min(nodes.len() - 1)],
            "referenceHome" => focus = nodes[0],
            "referenceEnd" => focus = *nodes.last().ok_or(STALE)?,
            "referencePageUp" => focus = nodes[cursor.saturating_sub(10)],
            "referencePageDown" => focus = nodes[(cursor + 10).min(nodes.len() - 1)],
            "pageNext" if p.card.next_page => focus = nodes[(cursor / PAGE + 1) * PAGE],
            "pagePrev" if p.card.previous_page => focus = nodes[(cursor / PAGE - 1) * PAGE],
            "referenceLeft" => match focus {
                Node::File(g) => p.expanded[g] = false,
                Node::Item(i) if p.model.groups.len() > 1 => {
                    focus = Node::File(p.model.items[i].group)
                }
                _ => {}
            },
            "referenceRight" => {
                if let Node::File(g) = focus {
                    if p.expanded[g] {
                        focus = Node::Item(p.model.groups[g].items.start);
                    }
                    p.expanded[g] = true;
                }
            }
            "reveal" => {
                if let Node::File(g) = focus {
                    p.expanded[g] = !p.expanded[g];
                }
            }
            _ if p.card.rows.iter().any(|r| r.op == op) => {
                let (kind, id) = op.split_once(':').ok_or(STALE)?;
                let i = id.parse::<usize>().map_err(|_| STALE)?;
                focus = match kind {
                    "select" => Node::Item(i),
                    "group" => {
                        p.expanded[i] = !p.expanded[i];
                        Node::File(i)
                    }
                    _ => return Err(STALE.into()),
                };
            }
            _ => return Err(STALE.into()),
        }
        p.card.tree_focus = tree;
        p.card.editor_focus = !tree;
        match focus {
            Node::Item(i) => p.select(i),
            Node::File(_) => p.focused = focus,
        }
        if old != p.selected {
            self.services.serial += 1;
            p.card.token = self.services.serial;
            self.refresh_reference();
        } else {
            p.rebuild(&self.root);
        }
        self.focus(Focus::Code);
        self.render(false);
        Ok(())
    }
}

#[cfg(test)]
#[path = "reference_peek_tests.rs"]
mod tests;
