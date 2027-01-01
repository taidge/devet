//! Document identity and completion ownership for both embedded views.
use super::*;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    Reference(bool, u64),
    Hierarchy(u64, u64),
}
pub(super) struct RequestOwner {
    owner: Owner,
    pub(super) pending: Pending,
}
impl Services {
    pub(super) fn drafts<'a>(
        references: Option<&'a reference_peek::Peek>,
        hierarchy: Option<&'a hierarchy::Peek>,
    ) -> [Option<&'a Document>; 2] {
        [
            references.and_then(|p| p.embedded.as_deref()),
            hierarchy.and_then(|p| p.editor.as_deref()),
        ]
        .map(|e| e.and_then(|e| e.unpublished.as_ref()).map(|draft| &draft.0))
    }
    pub(super) fn preview_documents(&self) -> impl Iterator<Item = &Document> {
        Self::drafts(self.references.as_ref(), self.hierarchy.as_ref())
            .into_iter()
            .flatten()
    }
    pub(super) fn preview_document(&self, id: u64) -> Option<&Document> {
        self.preview_documents().find(|d| d.id == id)
    }
}

pub(super) struct Popup {
    widget: ui::EmbeddedPopup,
    rect: Rect,
    area: Rect,
    caret: (f64, f64),
}
impl Popup {
    pub(super) fn capacity(&self) -> usize {
        ui::EmbeddedPopup::capacity(self.area, self.caret.1)
    }
    pub(super) fn publish(&self, rows: Vec<Item>) {
        self.widget
            .place(self.area, self.caret.0, self.caret.1, rows.len());
        set(self.widget.rows, rows);
    }
}
impl App {
    pub(in crate::app) fn embedded_suggestion_active(&self) -> bool {
        self.services.embedded_request.is_some()
    }
    pub(in crate::app) fn embedded_popup_bounds(&self) -> Option<Rect> {
        let p = self.embedded_popup()?;
        if p.widget.rows.with_untracked(Vec::is_empty) {
            return None;
        }
        let mut r = p.widget.bounds.get_untracked();
        r.x += p.rect.x;
        r.y += p.rect.y;
        Some(r)
    }
    pub(super) fn embedded_target(&self) -> Option<(Owner, &Document, &Editor)> {
        if self.focus != Focus::Code || !self.ui.palette.get_untracked().is_empty() {
            return None;
        }
        if self.hierarchy_editing() {
            return self.preview_target(true);
        }
        if !self.reference_editing() {
            return None;
        }
        self.preview_target(false)
    }
    pub(super) fn preview_target(&self, hierarchy: bool) -> Option<(Owner, &Document, &Editor)> {
        if hierarchy {
            let (epoch, ticket) = self.hierarchy_editor_token()?;
            let (doc, ed) = self.hierarchy_editor_model()?;
            return Some((Owner::Hierarchy(epoch, ticket), doc, ed));
        }
        let right = self.panes.right;
        let token = self.ui.references[right as usize]
            .data
            .with_untracked(|p| p.as_ref().map(|p| p.token))?;
        let (doc, ed) = self.reference_editor_model()?;
        Some((Owner::Reference(right, token), doc, ed))
    }
    fn current_embedded_request(&self) -> Option<(&RequestOwner, &Document)> {
        let request = self.services.embedded_request.as_ref()?;
        let (owner, doc, ed) = self.embedded_target()?;
        let p = &request.pending;
        if owner != request.owner || !p.current(doc, ed) || ed.selection_count() != 1 {
            return None;
        }
        #[cfg(test)]
        if !self.services.enabled && p.session == 0 {
            return Some((request, doc));
        }
        let s = self.services.session(doc.id)?;
        (s.id == p.session
            && s.state == "Ready"
            && self.services.tracked.get(&doc.id)?.revision == doc.revision)
            .then_some((request, doc))
    }
    pub(super) fn embedded_popup(&self) -> Option<Popup> {
        let (request, _) = self.current_embedded_request()?;
        let (widget, rect, caret) = match request.owner {
            Owner::Reference(right, _) => {
                let ui = self.ui.references[right as usize];
                (ui.popup, self.reference_editor_rect()?, ui.editor.caret()?)
            }
            Owner::Hierarchy(..) => (
                self.ui.peek.popup,
                self.hierarchy_editor_rect()?,
                self.ui.peek.editor.caret()?,
            ),
        };
        let area = self.preview_area(request.owner, rect)?;
        if caret.1 < area.y || caret.1 >= area.y + area.height {
            return None;
        }
        Some(Popup {
            widget,
            rect,
            area,
            caret,
        })
    }
    pub(super) fn preview_area(&self, owner: Owner, rect: Rect) -> Option<Rect> {
        let mut area = Rect {
            x: 0.,
            y: 0.,
            width: rect.width,
            height: rect.height,
        };
        if matches!(owner, Owner::Reference(..)) {
            let clip = self.preview_frame(Preview::Reference)?.bounds;
            area.y = (self.bounds.y + clip.y - rect.y).max(0.);
            area.height = (self.bounds.y + clip.y + clip.height - rect.y).min(rect.height) - area.y;
        }
        Some(area)
    }
    pub(super) fn cancel_embedded_suggestion(&mut self) {
        let Some(r) = self.services.embedded_request.take() else {
            return;
        };
        if self.services.candidates.is_empty()
            && let Some(s) = self
                .services
                .session(r.pending.doc)
                .filter(|s| s.id == r.pending.session)
        {
            s.client.cancel(r.pending.token);
        }
        self.services.candidates.clear();
        for popup in [
            self.ui.references[0].popup,
            self.ui.references[1].popup,
            self.ui.peek.popup,
        ] {
            set(popup.rows, vec![]);
            set(popup.bounds, Rect::default());
        }
    }
    pub(super) fn sync_preview_documents(&mut self) {
        if self.services.enabled
            && self.services.preview_ids
                != Services::drafts(
                    self.services.references.as_ref(),
                    self.services.hierarchy.as_ref(),
                )
                .map(|d| d.map(|d| d.id))
        {
            self.sync_documents();
        }
        if self.services.embedded_request.is_some() && self.current_embedded_request().is_none() {
            self.cancel_embedded_suggestion();
        }
    }
    pub(super) fn refresh_embedded_popup(&mut self) {
        self.validate_embedded_help();
        if self.services.embedded_request.is_none() {
            return;
        }
        if self.embedded_popup().is_none_or(|p| p.capacity() == 0) {
            self.cancel_embedded_suggestion();
        } else if self.suggesting() {
            self.suggestion_rows();
        }
    }
    fn embedded_snapshot(
        &mut self,
        silent: bool,
    ) -> Result<(RequestOwner, serde_json::Value), String> {
        let token = self.services.next();
        let (owner, d, ed) = self
            .embedded_target()
            .ok_or("Preview source is not ready")?;
        if ed.selection_count() != 1 || ed.head != ed.anchor {
            return Err("Place the caret at a completion position".into());
        }
        let path = d.path.clone().ok_or("No source file")?;
        let uri = Url::from_file_path(&path).map_err(|_| "Invalid LSP path")?;
        let (line, col) = ed.cursor(d);
        let session = self.services.session(d.id).map_or(0, |s| s.id);
        let pending = Pending {
            session,
            token,
            doc: d.id,
            path,
            head: ed.head,
            anchor: ed.anchor,
            revision: d.revision,
            request: Request::Completion,
            silent,
        };
        let params = json!({"textDocument":{"uri":uri.as_str()},"position":{"line":line-1,"character":col-1},"context":{"triggerKind":1}});
        Ok((RequestOwner { owner, pending }, params))
    }
    pub(super) fn request_embedded_completion(&mut self, silent: bool) -> Result<(), String> {
        self.dismiss_embedded_help();
        self.hide_suggestions();
        self.sync_preview_documents();
        let (r, params) = self.embedded_snapshot(silent)?;
        let server = self
            .services
            .session(r.pending.doc)
            .filter(|s| s.state == "Ready")
            .ok_or("No ready language server for the preview")?;
        server
            .client
            .request(r.pending.token, "textDocument/completion", params);
        self.services.embedded_request = Some(r);
        Ok(())
    }
    pub(super) fn embedded_reply(
        &mut self,
        session: u64,
        token: u64,
        value: &Result<serde_json::Value, String>,
    ) -> bool {
        if !self
            .services
            .embedded_request
            .as_ref()
            .is_some_and(|r| r.pending.token == token && r.pending.session == session)
        {
            return false;
        }
        let Some((r, d)) = self.current_embedded_request() else {
            self.cancel_embedded_suggestion();
            return true;
        };
        let silent = r.pending.silent;
        let choices = value
            .as_ref()
            .map(|v| language::completions(v, d, r.pending.head))
            .unwrap_or_default();
        if choices.is_empty() {
            self.services.embedded_request = None;
            if !silent {
                self.status(
                    value
                        .as_ref()
                        .err()
                        .map_or("No completions", String::as_str),
                );
            }
        } else {
            self.services.candidates = choices;
            self.services.index = 0;
            self.refresh_embedded_popup();
        }
        true
    }
    pub(super) fn accept_embedded(&mut self, pick: Option<(u64, usize)>) {
        let Some((r, _)) = self.current_embedded_request() else {
            self.cancel_embedded_suggestion();
            return;
        };
        let (token, i) = pick.unwrap_or((r.pending.token, self.services.index));
        if token != r.pending.token || i >= self.services.candidates.len() {
            return;
        }
        let owner = r.owner;
        let item = self.services.candidates.swap_remove(i);
        self.services.embedded_request = None;
        for popup in [
            self.ui.references[0].popup,
            self.ui.references[1].popup,
            self.ui.peek.popup,
        ] {
            set(popup.rows, vec![]);
        }
        self.hide_suggestions();
        let apply = |doc: &mut Document, ed: &mut Editor| language::accept(&item, doc, ed);
        let result = match owner {
            Owner::Reference(..) => self.reference_edit(apply),
            Owner::Hierarchy(..) => self.hierarchy_edit(apply),
        };
        if let Some(Err(error)) = result {
            self.status(error);
        }
    }
    #[cfg(test)]
    pub(in crate::app) fn setup_embedded_suggestions(&mut self) {
        self.hide_suggestions();
        let (request, _) = self.embedded_snapshot(false).unwrap();
        let token = request.pending.token;
        self.services.embedded_request = Some(request);
        assert!(self.embedded_reply(0, token, &Ok(json!([{"label":"alpha"},{"label":"beta"}]))));
        assert!(self.suggesting());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_reply_and_click_cannot_cross_preview_generation_or_caret() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::setup_reference_peek(&win, tmp.path());
        assert!(app.focus_reference_editor(true));
        let (r, params) = app.embedded_snapshot(false).unwrap();
        assert_eq!(params["position"], json!({"line":0,"character":0}));
        let token = r.pending.token;
        app.services.embedded_request = Some(r);
        app.reference_edit(|doc, ed| ed.jump(doc, 1, 3, false))
            .unwrap();
        assert!(!app.embedded_suggestion_active());
        assert!(!app.embedded_reply(0, token, &Ok(json!([{"label":"heretic"}]))));
        app.reference_edit(|d, e| e.jump(d, 1, 1, false)).unwrap();
        app.setup_embedded_suggestions();
        let first = app
            .services
            .embedded_request
            .as_ref()
            .unwrap()
            .pending
            .token;
        app.cmd("referenceDown").unwrap();
        assert!(!app.suggesting());
        app.focus_reference_editor(true);
        app.setup_embedded_suggestions();
        let next = app
            .services
            .embedded_request
            .as_ref()
            .unwrap()
            .pending
            .token;
        assert_ne!(first, next);
        app.choose_suggestion(Some((first, 0)));
        assert!(app.suggesting());
        assert!(!app.tabs.current().unwrap().dirty());
        app.choose_suggestion(Some((next, 0)));
        assert_eq!(
            app.tabs.current().unwrap().text,
            "here goes\nalphahere too\nlast\n"
        );
        assert!(!app.suggesting());
        app.cmd("undo").unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
    }

    #[test]
    fn closing_a_private_document_retires_it_and_reopening_advances_the_version() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let (mut app, id, path) = semantic::preview_fixture(&win, tmp.path());
        let old = app.services.tracked[&id].version;
        app.cmd("referenceHome").unwrap();
        app.cmd("referenceRight").unwrap();
        assert!(!app.services.tracked.contains_key(&id));
        for cmd in ["referenceEnd", "referenceRight", "referenceRight"] {
            app.cmd(cmd).unwrap();
        }
        let ticket = app.services.serial;
        app.reference_source(ticket, 2, Ok("into beta\n".into()));
        let reopened = app.reference_editor_model().unwrap().0.id;
        assert_ne!(reopened, id);
        assert!(app.services.tracked[&reopened].version > old);
        assert_eq!(app.tabs.find_path(&path), None);
        app.close_reference();
        assert!(!app.services.tracked.contains_key(&reopened));
    }
    #[test]
    fn accepting_completion_promotes_the_unopened_document_and_preserves_import_edits() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::setup_reference_peek(&win, tmp.path());
        app.cmd("referenceEnd").unwrap();
        app.cmd("referenceRight").unwrap();
        app.cmd("referenceRight").unwrap();
        let id = app.services.serial;
        app.reference_source(id, 2, Ok("into beta\n".into()));
        assert!(app.focus_reference_editor(true));
        app.reference_edit(|d, e| e.jump(d, 1, 10, false)).unwrap();
        let (r, params) = app.embedded_snapshot(false).unwrap();
        assert!(
            params["textDocument"]["uri"]
                .as_str()
                .unwrap()
                .ends_with("/beta.txt")
        );
        assert_eq!(params["position"]["character"], 9);
        let token = r.pending.token;
        app.services.embedded_request = Some(r);
        let start = json!({"line":0,"character":0});
        let response = Ok(
            json!([{"label":"betaValue","additionalTextEdits":[{"range":{"start":start,"end":start},"newText":"use test;\n"}]}]),
        );
        assert!(!app.embedded_reply(10, token, &response));
        assert!(app.embedded_reply(0, token, &response));
        assert_eq!(app.tabs.docs.len(), 1);
        app.choose_suggestion(None);
        assert_eq!(app.tabs.docs.len(), 2);
        assert_eq!(
            app.reference_editor_model().unwrap().0.text,
            "use test;\ninto betaValue\n"
        );
        assert!(!app.tabs.current().unwrap().dirty());
        app.cmd("undo").unwrap();
        assert_eq!(app.reference_editor_model().unwrap().0.text, "into beta\n");
    }
}
