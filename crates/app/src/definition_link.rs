//! A definition link is tied to the view the user pointed at. Background
//! requests never replace completion, rename, Peek or navigation requests.
use super::definition_model::{self, Resolved};
use super::*;
use serde_json::Value;
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) type State = Option<Lookup>;

pub(super) struct Lookup {
    anchor: Anchor,
    request: u64,
    pending: bool,
    resolved: Option<Resolved>,
    visible: bool,
    reading: Option<Arc<AtomicBool>>,
    target_doc: Option<(u64, u64)>,
}
impl Drop for Lookup {
    fn drop(&mut self) {
        if let Some(read) = self.reading.take() {
            read.store(false, Ordering::Release);
        }
    }
}

#[derive(Clone)]
struct Anchor {
    peer: bool,
    right: bool,
    keyboard: bool,
    doc: u64,
    revision: u64,
    path: PathBuf,
    session: u64,
    word: Range<usize>,
    position: (usize, usize),
    byte: usize,
    point: (f64, f64),
    scroll: (usize, usize),
    layout: (usize, u64),
    selection: (usize, usize),
}

impl App {
    fn definition_view(&self, peer: bool) -> Option<(&Document, &Editor)> {
        let id = if peer {
            self.panes.other?
        } else {
            self.tabs.active?
        };
        let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
        let editor = if peer {
            self.panes.mirror_view().or_else(|| self.editors.get(&id))?
        } else {
            self.editors.get(&id)?
        };
        Some((doc, editor))
    }

    fn definition_enabled(&self) -> bool {
        self.focus == Focus::Code
            && !self.diff_open()
            && self.terminal_editor_id().is_none()
            && self.ui.palette.with_untracked(String::is_empty)
            && !self.suggesting()
            && self.services.enabled
    }

    fn definition_anchor(&self, peer: bool, pointer: Option<(f64, f64)>) -> Option<Anchor> {
        if !self.definition_enabled() {
            return None;
        }
        let (doc, ed) = self.definition_view(peer)?;
        let file = self.services.tracked.get(&doc.id)?;
        let session = self.services.session(doc.id)?;
        if file.revision != doc.revision
            || doc.path.as_ref() != Some(&file.path)
            || session.state != "Ready"
            || !session.navigation.definition
            || !ed.folds().current(doc)
        {
            return None;
        }
        let (area, view) = if peer {
            (self.panes.bounds, self.ui.peer)
        } else {
            (self.bounds, self.ui.viewport)
        };
        let (point, byte, line) = if let Some(p) = pointer {
            let (x, y) = (p.0 - area.x, p.1 - area.y);
            if !(0.0..area.width).contains(&x)
                || !(0.0..area.height).contains(&y)
                || self.over_preview(p)
                || view.map_at(area.width, x)
                || view.inline_at((x, y)).is_some()
                || view.pinned(y).is_some()
                || view.link_at(doc, ed, x, y).is_some()
            {
                return None;
            }
            let (byte, line, _, inlay) = viewport::glyph_at(doc, ed, x, y)?;
            if inlay || self.hover_link(doc.id, byte).is_some() {
                return None;
            }
            ((x, y), byte, line)
        } else {
            (view.caret()?, ed.head, ed.folds().line_of(ed.head))
        };
        let word = definition_model::word(&doc.text, byte, pointer.is_none())?;
        let line_start = ed.folds().start(line)?;
        let position = (
            line + 1,
            doc.text.get(line_start..byte)?.encode_utf16().count() + 1,
        );
        Some(Anchor {
            peer,
            right: self.panes.right,
            keyboard: pointer.is_none(),
            session: session.id,
            doc: doc.id,
            revision: doc.revision,
            path: file.path.clone(),
            word,
            position,
            byte,
            point,
            scroll: (ed.top, ed.left),
            layout: ed.layout_key(),
            selection: (ed.head, ed.anchor),
        })
    }

    pub(in crate::app) fn keyboard_definition(&self) -> bool {
        self.services
            .definition
            .as_ref()
            .is_some_and(|q| q.anchor.keyboard)
    }

    fn current_definition(&self, q: &Lookup) -> bool {
        let a = &q.anchor;
        if !self.definition_enabled() || self.panes.right != a.right {
            return false;
        }
        let Some((doc, ed)) = self.definition_view(a.peer) else {
            return false;
        };
        if doc.id != a.doc
            || doc.revision != a.revision
            || doc.path.as_ref() != Some(&a.path)
            || a.scroll != (ed.top, ed.left)
            || a.layout != ed.layout_key()
            || a.selection != (ed.head, ed.anchor)
        {
            return false;
        }
        if let Some((id, rev)) = q.target_doc
            && !self
                .tabs
                .docs
                .iter()
                .any(|d| d.id == id && d.revision == rev)
        {
            return false;
        }
        self.services
            .session(a.doc)
            .is_some_and(|s| s.id == a.session && s.state == "Ready" && s.navigation.definition)
    }

    fn detach_definition(&mut self) -> bool {
        let Some(q) = self.services.definition.take() else {
            return false;
        };
        if q.pending
            && let Some(s) = self
                .services
                .servers
                .values()
                .find(|s| s.id == q.anchor.session)
        {
            s.client.cancel(q.request);
        }
        self.clear_definition_hover();
        if q.visible {
            self.ui.viewport.definition_link(None);
            self.ui.peer.definition_link(None);
        }
        q.visible
    }

    pub(in crate::app) fn cancel_definition(&mut self) -> bool {
        let existed = self.services.definition.is_some();
        if self.detach_definition() {
            self.render(false);
        }
        existed
    }

    pub(in crate::app) fn validate_definition(&mut self) {
        if self
            .services
            .definition
            .as_ref()
            .is_some_and(|q| !self.current_definition(q))
        {
            self.detach_definition();
        }
    }

    pub(in crate::app) fn definition_move(&mut self, peer: bool, point: (f64, f64)) -> bool {
        if self.over_hover(point) && self.services.definition.as_ref().is_some_and(|q| q.visible) {
            return true;
        }
        let Some(anchor) = self.definition_anchor(peer, Some(point)) else {
            self.cancel_definition();
            return false;
        };
        self.lookup_definition(anchor)
    }

    pub(in crate::app) fn show_definition_preview(&mut self) -> Result<(), String> {
        if self.diff_open() || self.terminal_editor_id().is_some() {
            return Err("Open a source document first".into());
        }
        self.detach_definition();
        self.focus(Focus::Code);
        self.hide_suggestions();
        self.render(true);
        let Some(anchor) = self.definition_anchor(false, None) else {
            self.cancel_definition();
            return Err("No definition provider or symbol at the cursor".into());
        };
        if self.lookup_definition(anchor) {
            Ok(())
        } else {
            Err("Unable to request definition".into())
        }
    }

    pub(in crate::app) fn definition_click(&mut self, point: (f64, f64), side: bool) -> bool {
        let anchor = self.definition_anchor(false, Some(point));
        self.cancel_definition();
        let Some(a) = anchor else { return false };
        if let Err(error) = self.definition_at(a.position, side) {
            self.status(error)
        }
        true
    }

    fn lookup_definition(&mut self, anchor: Anchor) -> bool {
        if let Some(q) = self.services.definition.as_mut()
            && q.anchor.peer == anchor.peer
            && q.anchor.keyboard == anchor.keyboard
            && q.anchor.doc == anchor.doc
            && q.anchor.revision == anchor.revision
            && q.anchor.word == anchor.word
            && q.anchor.session == anchor.session
            && q.anchor.scroll == anchor.scroll
            && q.anchor.layout == anchor.layout
            && q.anchor.selection == anchor.selection
        {
            if !q.visible {
                q.anchor.point = anchor.point;
            }
            return true;
        }
        self.cancel_definition();
        let Some(session) = self.services.session(anchor.doc) else {
            return false;
        };
        let Ok(uri) = Url::from_file_path(&anchor.path) else {
            return false;
        };
        let request = semantic::background_token();
        let (line, col) = anchor.position;
        session.client.request(
            request,
            "textDocument/definition",
            json!({
                "textDocument":{"uri":uri.as_str()},"position":{"line":line-1,"character":col-1}
            }),
        );
        self.dismiss_hover();
        self.services.definition = Some(Lookup {
            anchor,
            request,
            pending: true,
            resolved: None,
            reading: None,
            visible: false,
            target_doc: None,
        });
        true
    }

    pub(super) fn definition_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        let Some(q) = self.services.definition.as_ref() else {
            return false;
        };
        if q.anchor.session != session || q.request != token || !q.pending {
            return false;
        }
        if !self.current_definition(q) {
            self.cancel_definition();
            return true;
        }
        let resolved = self.definition_view(q.anchor.peer).and_then(|(doc, _)| {
            definition_model::resolve(result.as_ref().ok()?, &doc.text, q.anchor.word.clone())
        });
        let q = self.services.definition.as_mut().unwrap();
        q.pending = false;
        let Some(resolved) = resolved else {
            if q.anchor.keyboard {
                self.status("No definition found");
            }
            return true;
        };
        let path = resolved.target.as_ref().map(|t| t.path.clone());
        let count = resolved.count;
        q.resolved = Some(resolved);
        if let Some(path) = path {
            if self.tabs.find_path(&path).is_some() {
                self.finish_definition_source(token, None);
            } else {
                let running = Arc::new(AtomicBool::new(true));
                q.reading = Some(running.clone());
                let bus = self.bus.clone();
                thread::spawn(move || {
                    // Fast motion across words should not queue disk reads.
                    thread::sleep(std::time::Duration::from_millis(40));
                    if !running.load(Ordering::Acquire) {
                        return;
                    }
                    let text = workspace::read(&path);
                    if running.load(Ordering::Acquire) {
                        bus.post(Message::DefinitionSource(token, text));
                    }
                });
            }
        } else {
            self.present_definition(
                "Definitions".into(),
                &format!("Click to show {count} definitions."),
                false,
            );
        }
        true
    }

    pub(in crate::app) fn definition_source(&mut self, token: u64, result: Result<String, String>) {
        self.finish_definition_source(token, result.as_deref().ok());
    }
    fn finish_definition_source(&mut self, token: u64, source: Option<&str>) {
        let Some(q) = self.services.definition.as_ref() else {
            return;
        };
        if q.request != token || q.pending || q.visible {
            return;
        }
        if !self.current_definition(q) {
            self.cancel_definition();
            return;
        }
        let Some(target) = q.resolved.as_ref().and_then(|r| r.target.as_ref()) else {
            return;
        };
        let open = self
            .tabs
            .docs
            .iter()
            .find(|d| d.path.as_ref() == Some(&target.path));
        let Some(body) = open
            .map(|d| d.text.as_str())
            .or(source)
            .and_then(|text| definition_model::preview(text, target))
        else {
            if q.anchor.keyboard {
                self.status("Definition source is unavailable");
            }
            return;
        };
        let title = format!("Definition · {}", relative(&self.root, &target.path));
        let q = self.services.definition.as_mut().unwrap();
        q.reading = None;
        q.target_doc = open.map(|d| (d.id, d.revision));
        self.present_definition(title, &body, true);
    }

    fn present_definition(&mut self, title: String, body: &str, code: bool) {
        let Some(q) = self.services.definition.as_mut() else {
            return;
        };
        let Some(r) = &q.resolved else { return };
        let a = q.anchor.clone();
        let view = if a.peer {
            self.ui.peer
        } else {
            self.ui.viewport
        };
        view.definition_link(Some(viewport::SymbolMark {
            doc: a.doc,
            revision: a.revision,
            bytes: r.span.clone(),
        }));
        q.visible = true;
        self.render(false);
        if self.services.definition.is_some() && !body.is_empty() {
            self.show_definition_hover(a.peer, a.point, a.byte, title, body, code);
        }
    }
}

#[cfg(test)]
#[path = "definition_link_tests.rs"]
mod tests;
