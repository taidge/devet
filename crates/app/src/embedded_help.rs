//! Language help is owned by one physical editor or one preview generation.
//! Pointer requests don't move the caret or take focus from the results tree.
use super::embedded_language::Owner;
use super::*;
use crate::app::pointer_hover::{self, Content};
use serde_json::Value;

#[path = "parameter_hints.rs"]
mod parameter_hints;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Editor(bool),
    Preview(Owner),
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Kind {
    Pointer,
    Hover,
    Signature,
}

pub(super) struct Help {
    owner: Surface,
    kind: Kind,
    pending: Pending,
    origin: (usize, usize),
    layout: (usize, u64),
    rect: Rect,
    area: Rect,
    point: (f64, f64),
    position: (usize, usize),
    deadline: Option<std::time::Instant>,
    context: Option<Value>,
    sent: bool,
    ready: bool,
    value: Value,
    selected: Option<usize>,
    announced: Option<String>,
    bounds: Option<Rect>,
}

impl App {
    fn help_surface(&self, owner: Surface) -> Option<(viewport::Viewport, Rect)> {
        Some(match owner {
            Surface::Editor(_) => (self.ui.viewport, self.bounds),
            Surface::Preview(Owner::Reference(right, _)) => (
                self.ui.references[right as usize].editor,
                self.reference_editor_rect()?,
            ),
            Surface::Preview(Owner::Hierarchy(..)) => {
                (self.ui.peek.editor, self.hierarchy_editor_rect()?)
            }
        })
    }
    fn help_target(&self, pointer: Option<bool>) -> Option<(Surface, &Document, &Editor)> {
        if let Some(hierarchy) = pointer {
            let (owner, d, e) = self.preview_target(hierarchy)?;
            return Some((Surface::Preview(owner), d, e));
        }
        if self.reference_editing() || self.hierarchy_editing() {
            let (owner, d, e) = self.embedded_target()?;
            return Some((Surface::Preview(owner), d, e));
        }
        if self.focus != Focus::Code
            || self.diff_open()
            || self.terminal_editor_id().is_some()
            || !self.ui.palette.with_untracked(String::is_empty)
        {
            return None;
        }
        let d = self.tabs.current()?;
        Some((
            Surface::Editor(self.panes.right),
            d,
            self.editors.get(&d.id)?,
        ))
    }
    fn help_area(&self, owner: Surface, rect: Rect) -> Option<Rect> {
        match owner {
            Surface::Preview(p) => self.preview_area(p, rect),
            Surface::Editor(_) => Some(Rect {
                x: 0.,
                y: 0.,
                width: rect.width,
                height: rect.height,
            }),
        }
    }
    fn help_snapshot(&mut self, kind: Kind, point: Option<(f64, f64)>) -> Option<Help> {
        let token = self.services.next();
        let (owner, d, e) = self.help_target(point.map(|pt| self.over_hierarchy_editor(pt)))?;
        let (view, rect) = self.help_surface(owner)?;
        let area = self.help_area(owner, rect)?;
        let (point, position) = if let Some(pt) = point {
            let x = pt.0 - rect.x;
            let y = pt.1 - rect.y;
            let (byte, line, start, false) = viewport::glyph_at(d, e, x, y)? else {
                return None;
            };
            (
                (
                    x,
                    viewport::TOP + ((y - viewport::TOP) / viewport::LINE).floor() * viewport::LINE,
                ),
                (line + 1, d.text[start..byte].encode_utf16().count() + 1),
            )
        } else {
            (view.caret()?, e.cursor(d))
        };
        if point.1 + viewport::LINE <= area.y || point.1 >= area.y + area.height {
            return None;
        }
        let session = self
            .services
            .session(d.id)
            .filter(|s| s.state == "Ready")
            .map_or(0, |s| s.id);
        Some(Help {
            owner,
            kind,
            pending: Pending {
                session,
                token,
                doc: d.id,
                path: d.path.clone()?,
                head: e.head,
                anchor: e.anchor,
                revision: d.revision,
                request: if kind == Kind::Signature {
                    Request::Signature
                } else {
                    Request::Hover
                },
                silent: kind == Kind::Pointer,
            },
            origin: (e.top, e.left),
            layout: e.layout_key(),
            rect,
            area,
            point,
            position,
            deadline: None,
            context: None,
            sent: false,
            ready: false,
            value: Value::Null,
            selected: None,
            announced: None,
            bounds: None,
        })
    }
    fn help_current(&self, h: &Help) -> Option<(viewport::Viewport, &Document)> {
        if self.focus != Focus::Code
            || self.suggesting()
            || self.embedded_suggestion_active()
            || !self.ui.palette.with_untracked(String::is_empty)
        {
            return None;
        }
        let (owner, d, e) = self.help_target(
            (h.kind == Kind::Pointer)
                .then_some(matches!(h.owner, Surface::Preview(Owner::Hierarchy(..)))),
        )?;
        if h.owner != owner
            || !h.pending.current(d, e)
            || h.origin != (e.top, e.left)
            || h.layout != e.layout_key()
        {
            return None;
        }
        let (view, rect) = self.help_surface(owner)?;
        if rect != h.rect || self.help_area(owner, rect)? != h.area {
            return None;
        }
        if h.pending.session != 0 {
            let s = self.services.session(d.id)?;
            if s.state != "Ready"
                || s.id != h.pending.session
                || self.services.tracked.get(&d.id)?.revision != d.revision
            {
                return None;
            }
        }
        Some((view, d))
    }
    // The split command publishes the new editor before native layout delivers
    // its final bounds. A signature is anchored to the caret, so remeasure it
    // when the same editor reflows. A pointer hover stays tied to its glyph.
    fn reanchor_signature(&mut self) -> Option<bool> {
        let h = self.services.embedded_help.as_ref()?;
        if h.kind != Kind::Signature {
            return Some(false);
        }
        let (owner, doc, ed) = self.help_target(None)?;
        if owner != h.owner || !h.pending.current(doc, ed) || ed.selection_count() != 1 {
            return None;
        }
        let (view, rect) = self.help_surface(owner)?;
        let area = self.help_area(owner, rect)?;
        let point = view.caret()?;
        if point.1 + viewport::LINE <= area.y || point.1 >= area.y + area.height {
            return None;
        }
        let layout = ed.layout_key();
        let origin = (ed.top, ed.left);
        let changed = h.rect != rect
            || h.area != area
            || h.point != point
            || h.layout != layout
            || h.origin != origin;
        if changed {
            let h = self.services.embedded_help.as_mut()?;
            h.rect = rect;
            h.area = area;
            h.point = point;
            h.layout = layout;
            h.origin = origin;
        }
        Some(changed)
    }

    pub(in crate::app) fn validate_embedded_help(&mut self) {
        if self.services.embedded_help.is_none() {
            return;
        }
        let reposition = self.reanchor_signature();
        let Some(h) = self.services.embedded_help.as_ref() else {
            return;
        };
        if reposition.is_none() || self.help_current(h).is_none() {
            self.dismiss_embedded_help();
        } else if h.ready && (h.kind != Kind::Signature || (reposition == Some(true) && !h.sent)) {
            self.draw_embedded_help();
        }
    }
    pub(in crate::app) fn dismiss_embedded_help(&mut self) -> bool {
        let Some(h) = self.services.embedded_help.take() else {
            return false;
        };
        if h.sent
            && let Some(s) = self
                .services
                .session(h.pending.doc)
                .filter(|s| s.id == h.pending.session)
        {
            s.client.cancel(h.pending.token);
        }
        if h.kind == Kind::Signature {
            set(self.ui.signature_alert, None);
        }
        match h.owner {
            Surface::Editor(_) => self.ui.viewport.hover.clear(),
            Surface::Preview(Owner::Reference(right, _)) => {
                self.ui.references[right as usize].editor.hover.clear()
            }
            Surface::Preview(Owner::Hierarchy(..)) => self.ui.peek.editor.hover.clear(),
        }
        h.bounds.is_some() || h.sent || h.kind != Kind::Pointer
    }
    pub(in crate::app) fn embedded_help_bounds(&self) -> Option<Rect> {
        let h = self.services.embedded_help.as_ref()?;
        let mut r = h.bounds?;
        r.x += h.rect.x;
        r.y += h.rect.y;
        Some(r)
    }
    pub(in crate::app) fn over_embedded_help(&self, (x, y): (f64, f64)) -> bool {
        self.embedded_help_bounds().is_some_and(|r| {
            (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
        })
    }
    pub(in crate::app) fn embedded_hover_move(&mut self, pt: (f64, f64)) -> bool {
        if self.over_embedded_help(pt) {
            return true;
        }
        let inside = self.over_reference_editor(pt) || self.over_hierarchy_editor(pt);
        if self
            .services
            .embedded_help
            .as_ref()
            .is_some_and(|h| h.kind != Kind::Pointer)
        {
            return inside;
        }
        if !inside
            || self.focus != Focus::Code
            || self.suggesting()
            || self.embedded_suggestion_active()
            || !self.ui.palette.with_untracked(String::is_empty)
        {
            self.dismiss_embedded_help();
            return inside;
        }
        self.dismiss_hover();
        let Some(h) = self.help_snapshot(Kind::Pointer, Some(pt)) else {
            self.dismiss_embedded_help();
            return true;
        };
        if self
            .services
            .embedded_help
            .as_ref()
            .is_some_and(|old| old.position == h.position && self.help_current(old).is_some())
        {
            return true;
        }
        self.dismiss_embedded_help();
        let token = h.pending.token;
        self.services.embedded_help = Some(h);
        let timer = self.services.embedded_timer.get_or_insert_with(|| {
            pointer_hover::timer(
                self.bus.clone(),
                Message::EmbeddedHoverDue,
                pointer_hover::DELAY,
            )
        });
        let _ = timer.send(token);
        true
    }
    pub(in crate::app) fn embedded_hover_due(&mut self, token: u64) {
        if self
            .services
            .embedded_help
            .as_ref()
            .is_some_and(|h| h.pending.token == token && !h.ready && h.kind == Kind::Pointer)
        {
            let _ = self.send_embedded_help(None);
        }
    }
    pub(in crate::app) fn embedded_signature_context(&self) -> Option<Value> {
        let h = self.services.embedded_help.as_ref()?;
        if h.kind != Kind::Signature {
            return None;
        }
        self.help_current(h)?;
        if h.value.is_null() {
            return h.context.as_ref()?.get("activeSignatureHelp").cloned();
        }
        let mut value = h.value.clone();
        if let Some(i) = h.selected {
            value["activeSignature"] =
                json!(signature_content::signature(&h.value, Some(i))?.raw_index)
        }
        Some(value)
    }
    pub(in crate::app) fn request_embedded_help(&mut self, signature: bool) -> Result<(), String> {
        let context = if signature && self.signature_active() {
            let mut ctx = json!({"triggerKind":1,"isRetrigger":true});
            if let Some(previous) = self.embedded_signature_context() {
                ctx["activeSignatureHelp"] = previous;
            }
            Some(ctx)
        } else {
            None
        };
        self.dismiss_hover();
        self.dismiss_embedded_help();
        self.hide_suggestions();
        self.sync_preview_documents();
        let h = self
            .help_snapshot(
                if signature {
                    Kind::Signature
                } else {
                    Kind::Hover
                },
                None,
            )
            .ok_or("Place the caret in a source editor")?;
        self.services.embedded_help = Some(Help {
            context: context.clone(),
            ..h
        });
        self.send_embedded_help(context)
    }
    fn send_embedded_help(&mut self, context: Option<Value>) -> Result<(), String> {
        let Some(h) = self.services.embedded_help.as_ref() else {
            return Ok(());
        };
        if self.help_current(h).is_none() {
            self.dismiss_embedded_help();
            return Ok(());
        }
        let signature = h.kind == Kind::Signature;
        let uri = Url::from_file_path(&h.pending.path).map_err(|_| "Invalid preview path")?;
        let mut params = json!({"textDocument":{"uri":uri.as_str()},"position":{"line":h.position.0-1,"character":h.position.1-1}});
        let method = if signature {
            params["context"] =
                context.unwrap_or_else(|| json!({"triggerKind":1,"isRetrigger":false}));
            "textDocument/signatureHelp"
        } else {
            "textDocument/hover"
        };
        let server = self.services.session(h.pending.doc).filter(|s| {
            s.id == h.pending.session
                && (if signature {
                    s.can_signature
                } else {
                    s.can_hover
                })
        });
        let sent = server.is_some();
        if let Some(s) = server {
            s.client.request(h.pending.token, method, params)
        }
        let h = self.services.embedded_help.as_mut().unwrap();
        h.sent = sent;
        h.ready = true;
        if !signature {
            self.draw_embedded_help();
        }
        if !sent && self.embedded_help_bounds().is_none() {
            self.dismiss_embedded_help();
            return Err("No language help available at this position".into());
        }
        Ok(())
    }
    pub(super) fn embedded_help_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        let Some(h) = self.services.embedded_help.as_mut() else {
            return false;
        };
        if !h.sent || (session, token) != (h.pending.session, h.pending.token) {
            return false;
        }
        h.sent = false;
        h.context = None;
        h.value = result.as_ref().cloned().unwrap_or_default();
        let silent = h.pending.silent;
        if self.reanchor_signature().is_none() {
            self.dismiss_embedded_help();
            return true;
        }
        if !self.draw_embedded_help() && self.services.embedded_help.is_some() {
            self.dismiss_embedded_help();
            if !silent {
                self.status(
                    result
                        .as_ref()
                        .err()
                        .cloned()
                        .unwrap_or_else(|| "No help at this position".to_owned()),
                );
            }
        }
        true
    }
    pub(in crate::app) fn signature_button(&mut self, token: u64, forward: bool) {
        if self.services.embedded_help.as_ref().is_some_and(|h| {
            h.pending.token == token
                && h.kind == Kind::Signature
                && h.bounds.is_some()
                && self.help_current(h).is_some()
        }) {
            self.cycle_embedded_signature(forward);
        }
    }
    pub(in crate::app) fn cycle_embedded_signature(&mut self, forward: bool) -> bool {
        let Some(h) = self.services.embedded_help.as_ref() else {
            return false;
        };
        if h.kind != Kind::Signature {
            return false;
        }
        let Some(sig) = signature_content::signature(&h.value, h.selected) else {
            return false;
        };
        let Some((_, doc)) = self.help_current(h) else {
            return self.dismiss_embedded_help();
        };
        let edge = if forward {
            sig.index + 1 == sig.count
        } else {
            sig.index == 0
        };
        if edge && !self.editor_options.for_doc(doc).parameter_cycle {
            return self.dismiss_embedded_help();
        }
        self.services.embedded_help.as_mut().unwrap().selected =
            Some((sig.index + if forward { 1 } else { sig.count - 1 }) % sig.count);
        self.draw_embedded_help()
    }
    fn draw_embedded_help(&mut self) -> bool {
        let Some(h) = self.services.embedded_help.as_ref() else {
            return false;
        };
        let Some((view, d)) = self.help_current(h) else {
            self.dismiss_embedded_help();
            return false;
        };
        let width = h.area.width;
        let cols = ((width - 44.) / 7.8).floor().clamp(10., 64.) as usize;
        let mut text = Content::default();
        let mut signature = None;
        let title = if h.kind == Kind::Signature {
            let Some(sig) = signature_content::signature(&h.value, h.selected) else {
                return false;
            };
            let rows = sig.lines(cols);
            text.signature_rows(&rows);
            signature = Some((
                rows,
                (sig.count > 1).then_some(h.pending.token),
                sig.announcement(),
            ));
            if let Some(p) = sig.parameter {
                text.append(&format!("Parameter: {p}"), cols, "hover-doc");
            }
            for line in sig.docs {
                text.append(&line, cols, "hover-doc");
            }
            sig.title
        } else {
            let (line, col) = h.position;
            let diagnostic = view.diagnostic_at(line, col);
            let mut title = text.diagnostic(diagnostic.as_ref(), cols);
            let before = text.lines.len();
            text.docs(&h.value, cols);
            if text.lines.len() > before {
                if !title.is_empty() {
                    title.push_str("  ·  ")
                }
                title.push_str(&d.language);
            }
            format!("{title}    {line}:{col}")
        };
        let bounds = pointer_hover::bounded_card(
            width,
            h.area.y,
            h.area.y + h.area.height,
            h.point.0,
            h.point.1,
            &text,
        );
        let help = self.services.embedded_help.as_mut().unwrap();
        help.bounds = bounds;
        if let Some(r) = bounds {
            if let Some((rows, controls, announcement)) = signature {
                let docs = text.lines.split_off(rows.len().min(text.lines.len()));
                view.hover.show_signature(r, title, rows, docs, controls);
                if help.announced != announcement {
                    help.announced = announcement.clone();
                    set(self.ui.signature_alert, announcement);
                }
            } else {
                view.hover.show(r, title, text.lines);
            }
            true
        } else {
            view.hover.clear();
            false
        }
    }
}
#[cfg(test)]
impl App {
    pub(in crate::app) fn setup_embedded_help(&mut self, signature: bool) {
        let mut h = self
            .help_snapshot(
                if signature {
                    Kind::Signature
                } else {
                    Kind::Hover
                },
                None,
            )
            .unwrap();
        h.sent = true;
        h.ready = true;
        let token = h.pending.token;
        let session = h.pending.session;
        self.services.embedded_help = Some(h);
        let result = if signature {
            json!({"signatures":[{"label":"one()"},{"label":"two()"}]})
        } else {
            json!({"contents":"preview docs"})
        };
        assert!(self.embedded_help_reply(session, token, &Ok(result)));
        assert!(self.embedded_help_bounds().is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signature_context_tracks_overloads_and_cannot_follow_a_new_reference() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::setup_reference_peek(&win, tmp.path());
        assert!(app.focus_reference_editor(true));
        app.setup_embedded_help(true);
        assert!(app.cycle_embedded_signature(false));
        assert_eq!(
            app.embedded_signature_context().unwrap()["activeSignature"],
            1
        );
        assert!(app.cycle_embedded_signature(true));
        assert_eq!(
            app.embedded_signature_context().unwrap()["activeSignature"],
            0
        );
        app.cmd("referenceDown").unwrap();
        assert!(app.embedded_help_bounds().is_none());
        assert!(app.embedded_signature_context().is_none());
    }
    #[test]
    fn preview_hover_diagnostic_survives_without_a_server_and_retires_on_motion() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::setup_reference_peek(&win, tmp.path());
        assert!(app.focus_reference_editor(true));
        let view = app.ui.references[app.panes.right as usize].editor;
        view.mark(&[Diagnostic {
            line: 1,
            column: 1,
            end_line: 1,
            end_column: 5,
            severity: 1,
            source: "test".into(),
            message: "check preview".into(),
        }]);
        app.cmd("hover").unwrap();
        assert!(view.hover.visible());
        assert!(!app.ui.viewport.hover.visible());
        app.dismiss_embedded_help();
        let r = app.reference_editor_rect().unwrap();
        let pos = (r.x + viewport::x(0) + 1., r.y + viewport::TOP + 2.);
        assert!(app.embedded_hover_move(pos));
        let token = app.services.embedded_help.as_ref().unwrap().pending.token;
        assert!(!view.hover.visible());
        app.embedded_hover_due(token);
        assert!(view.hover.visible());
        assert!(!app.embedded_hover_move((-1., -1.)));
        assert!(!view.hover.visible());
        app.embedded_hover_due(token);
        assert!(!view.hover.visible());
    }
    #[test]
    fn stale_preview_documentation_never_attaches_to_the_next_caret() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::setup_reference_peek(&win, tmp.path());
        assert!(app.focus_reference_editor(true));
        let mut h = app.help_snapshot(Kind::Hover, None).unwrap();
        h.sent = true;
        let token = h.pending.token;
        app.services.embedded_help = Some(h);
        let value = Ok(json!({"contents":"not current"}));
        assert!(!app.embedded_help_reply(1, token, &value));
        app.reference_edit(|d, e| e.jump(d, 1, 2, false)).unwrap();
        assert!(!app.embedded_help_reply(0, token, &value));
        assert!(app.embedded_help_bounds().is_none());
    }
}
