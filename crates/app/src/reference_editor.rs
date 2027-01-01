use super::*;
use crate::app::services::embedded_editor::Embedded;
use crate::lsp::navigation::Range as LspRange;
impl Embedded {
    fn new(p: &Peek, doc: &Document) -> Self {
        let group = p.model.items[p.selected].group;
        let mut locations: Vec<_> = p.model.items[p.model.groups[group].items.clone()]
            .iter()
            .map(|item| LspRange {
                start: (item.at.line - 1, item.at.column - 1),
                end: (item.end.0 - 1, item.end.1 - 1),
            })
            .collect();
        if p.doc == doc.id {
            let start = (p.anchor.line - 1, p.anchor.column - 1);
            locations.push(LspRange { start, end: start });
        }
        let mut result = Self::from_ranges(doc, group, &locations);
        result.mark(p.model.groups[group].items.len());
        result
    }

    fn update_positions(&mut self, doc: &Document, model: &mut Model, anchor: &mut Location) {
        self.revision = doc.revision;
        self.view.resync(doc);
        let items = &mut model.items[model.groups[self.group].items.clone()];
        self.mark(items.len());
        let points = self.positions(doc);
        for (i, item) in items.iter_mut().enumerate() {
            if self.valid[i] {
                let span = &self.ranges[i];
                (item.at.line, item.at.column) = points[&span.start];
                item.end = points[&span.end];
            }
        }
        if self.valid.get(items.len()) == Some(&true) {
            (anchor.line, anchor.column) = points[&self.ranges[items.len()].start];
        }
    }
}

impl Peek {
    fn location_label(&mut self, root: &Path, dirty: bool) {
        let loc = &self.model.items[self.selected].at;
        self.card.location = format!(
            "{}{}:{}:{}",
            if dirty { "● " } else { "" },
            relative(root, &loc.path),
            loc.line,
            loc.column
        );
    }

    fn source_labels(&mut self, root: &Path, doc: &Document) {
        let embedded = self.embedded.as_ref().unwrap();
        let group = &self.model.groups[embedded.group];
        let mut last_label: Option<(usize, String)> = None;
        for (offset, index) in group.items.clone().enumerate() {
            let line = self.model.items[index].at.line - 1;
            if let Some(start) = embedded
                .view
                .folds()
                .start(line)
                .filter(|_| embedded.valid[offset])
            {
                let end = embedded
                    .view
                    .folds()
                    .start(line + 1)
                    .unwrap_or(doc.text.len());
                if last_label.as_ref().is_none_or(|(row, _)| *row != line) {
                    last_label = Some((
                        line,
                        doc.text[start..end].trim().chars().take(120).collect(),
                    ));
                }
                self.snippets
                    .insert(index, last_label.as_ref().unwrap().1.clone());
            } else {
                self.snippets.remove(&index);
            }
        }
        self.location_label(root, doc.dirty());
        self.rebuild(root);
    }

    fn bind(&mut self, root: &Path, doc: &Document) {
        let group = self.model.items[self.selected].group;
        if self
            .embedded
            .as_ref()
            .is_none_or(|e| e.id != doc.id || e.revision != doc.revision || e.group != group)
        {
            self.embedded = Some(Box::new(Embedded::new(self, doc)));
        }
        let e = self.embedded.as_mut().unwrap();
        let slot = self.selected - self.model.groups[group].items.start;
        if e.valid[slot] {
            self.card.message.clear();
            e.view.set_head(e.ranges[slot].start, false);
            e.center = true;
            e.reveal = true;
        } else {
            self.card.message = "This source range is no longer available".into();
        }
        self.source_labels(root, doc);
    }

    pub(super) fn load(
        &mut self,
        root: &Path,
        tabs: &mut Tabs,
        source: Option<Result<String, String>>,
    ) -> bool {
        let path = &self.model.items[self.selected].at.path;
        if let Some(id) = tabs.find_path(path) {
            let doc = tabs.docs.iter().find(|d| d.id == id).unwrap();
            self.bind(root, doc);
            return true;
        }
        let private = self
            .embedded
            .as_mut()
            .and_then(|e| e.unpublished.take())
            .filter(|d| d.0.path.as_ref() == Some(path));
        let raw = match (private, source) {
            (Some(doc), _) => Ok(doc),
            (_, Some(result)) => {
                result.map(|text| Box::new((tabs.preview(path.clone(), text), Editor::default())))
            }
            _ => Err("Reading source…".into()),
        };
        match raw {
            Ok(doc) => {
                self.bind(root, &doc.0);
                self.embedded.as_mut().unwrap().unpublished = Some(doc);
                true
            }
            Err(message) => {
                self.embedded = None;
                self.card.message = message;
                self.location_label(root, false);
                self.rebuild(root);
                false
            }
        }
    }
}

impl App {
    pub(in crate::app) fn reference_editing(&self) -> bool {
        self.focus == Focus::Code
            && self.reference_visible()
            && self
                .services
                .references
                .as_ref()
                .is_some_and(|p| p.card.editor_focus)
    }

    pub(in crate::app) fn reference_editor_model(&self) -> Option<(&Document, &Editor)> {
        let p = self.services.references.as_ref()?;
        if !self.reference_current(p) || !p.card.message.is_empty() {
            return None;
        }
        let e = p.embedded.as_ref()?;
        let path = &p.model.items[p.selected].at.path;
        let doc = match self.tabs.find_path(path) {
            Some(id) if id == e.id => self.tabs.docs.iter().find(|d| d.id == id)?,
            Some(_) => return None,
            None => &e.unpublished.as_ref()?.0,
        };
        (doc.revision == e.revision).then_some((doc, &e.view))
    }

    pub(in crate::app) fn reference_editor_rect(&self) -> Option<Rect> {
        if !self.reference_visible() {
            return None;
        }
        let p = self.services.references.as_ref()?;
        let mut r = reference_ui::editor_rect(&p.card)?;
        r.x += self.bounds.x;
        r.y += self.bounds.y;
        Some(r)
    }

    pub(in crate::app) fn over_reference_editor(&self, point: (f64, f64)) -> bool {
        self.over_preview(point)
            && self.reference_editor_rect().is_some_and(|r| {
                (r.x..r.x + r.width).contains(&point.0) && (r.y..r.y + r.height).contains(&point.1)
            })
    }

    pub(in crate::app) fn focus_reference_editor(&mut self, focused: bool) -> bool {
        if focused && self.reference_editor_rect().is_none() {
            return false;
        }
        let Some(p) = self.services.references.as_mut() else {
            return false;
        };
        let changed = p.card.tree_focus || p.card.editor_focus != focused;
        p.card.tree_focus = false;
        p.card.editor_focus = focused;
        if changed {
            p.rebuild(&self.root);
        }
        if focused {
            self.focus(Focus::Code);
        }
        if changed {
            self.render(false);
        }
        true
    }

    pub(in crate::app) fn reference_scroll(&mut self, rows: isize, columns: isize) {
        let Some((doc, _)) = self.reference_editor_model() else {
            return;
        };
        let max_left = doc.text.len().saturating_mul(4);
        let Some(e) = self
            .services
            .references
            .as_mut()
            .and_then(|p| p.embedded.as_mut())
        else {
            return;
        };
        e.view.top = e.view.top.saturating_add_signed(rows);
        e.view.left = e.view.left.saturating_add_signed(columns).min(max_left);
        e.reveal = false;
        self.sync_reference();
    }

    pub(super) fn render_reference_editor(&mut self) {
        let focused = self.reference_editing();
        let Some(p) = self.services.references.as_mut() else {
            return;
        };
        let Some(r) = reference_ui::editor_rect(&p.card) else {
            return;
        };
        let Some(e) = p.embedded.as_mut() else { return };
        let Some(doc) = e
            .unpublished
            .as_ref()
            .map(|draft| &draft.0)
            .or_else(|| self.tabs.docs.iter().find(|d| d.id == e.id))
        else {
            return;
        };
        let viewport = self.ui.references[self.panes.right as usize].editor;
        self.editor_options
            .for_doc(doc)
            .apply(&mut e.view, doc, viewport::columns(r.width, false));
        if std::mem::take(&mut e.center) {
            e.view.top = e
                .view
                .row_at(doc, e.view.head)
                .saturating_sub(viewport::rows(r.height) / 2);
            e.view.left = 0;
        }
        viewport.set_theme(
            &self.editor_options.theme,
            services::language_id(&doc.language),
        );
        viewport.render_scoped(
            doc,
            &mut e.view,
            r.width,
            r.height,
            std::mem::take(&mut e.reveal),
            focused,
            false,
            &e.marks,
            &[],
        );
        if focused {
            self.ui.viewport.mirror_ime(viewport, r.x, r.y);
            let (line, column) = e.view.cursor(doc);
            set(self.ui.cursor, format!("Ln {line}, Col {column} · Peek"));
        }
    }

    pub(in crate::app) fn reference_edit<R>(
        &mut self,
        action: impl FnOnce(&mut Document, &mut Editor) -> R,
    ) -> Option<R> {
        if !self.reference_editing() || self.reference_editor_rect().is_none() {
            return None;
        }
        let id = self.reference_editor_model()?.0.id;
        let p = self.services.references.as_mut()?;
        let e = p.embedded.as_mut()?;
        let (result, changed, private) = e.edit(&mut self.tabs, &mut self.editors, action)?;
        if !changed {
            self.sync_reference();
            return Some(result);
        }
        let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
        e.update_positions(doc, &mut p.model, &mut p.anchor);
        if id == p.doc {
            p.revision = doc.revision;
        }
        p.source_labels(&self.root, doc);
        if private {
            self.sync_disk_paths();
        }
        self.document_edited(id, false);
        if private {
            self.discover_editor_tests(false);
        }
        Some(result)
    }

    pub(in crate::app) fn save_reference_editor(&mut self) -> Result<(), String> {
        let (doc, _) = self.reference_editor_model().ok_or(STALE)?;
        if !doc.dirty() {
            return Ok(());
        }
        let id = doc.id;
        if self.disk.missing(id) {
            return Err("File removed on disk. Recreate it from the editor tab.".into());
        }
        if self.save(id, false)? {
            self.sync_reference();
        }
        Ok(())
    }

    pub(in crate::app) fn open_reference_cursor(&mut self, side: bool) -> Result<(), String> {
        if !side && self.editor_options.stable_peek {
            return Ok(());
        }
        let p = self.services.references.as_ref().ok_or(EMPTY)?;
        self.reference_editor_model().ok_or(STALE)?;
        // RSCode opens the selected reference, even when the second press
        // landed on a different line of the embedded editor.
        self.follow_reference(p.selected, false, side)
    }

    pub(super) fn ensure_reference_source(&mut self) {
        let Some(p) = self.services.references.as_mut() else {
            return;
        };
        let Some(e) = p.embedded.as_ref() else { return };
        let path = &p.model.items[p.selected].at.path;
        let id = self.tabs.find_path(path);
        if id.is_none() && e.unpublished.is_some() {
            return;
        }
        let Some(doc) = self.tabs.docs.iter().find(|d| Some(d.id) == id) else {
            p.embedded = None;
            self.refresh_reference();
            return;
        };
        if doc.id != e.id || doc.revision != e.revision {
            p.bind(&self.root, doc);
        } else {
            p.location_label(&self.root, doc.dirty());
        }
    }
}
