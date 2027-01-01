//! Hierarchy source and the reference peek share document history and range tracking.
use super::*;
use embedded_editor::Embedded;

impl Peek {
    pub(super) fn bind(&mut self, tabs: &mut Tabs, raw: Option<String>) -> Result<bool, String> {
        let tree = self.tree.as_ref().ok_or("No hierarchy")?;
        let (path, sites) = tree
            .preview_ranges(self.selected)
            .ok_or("No source location")?;
        let private = if tabs.find_path(path).is_some() {
            None
        } else {
            self.editor
                .as_mut()
                .and_then(|e| e.unpublished.take())
                .filter(|d| d.0.path.as_deref() == Some(path))
                .or_else(|| {
                    raw.map(|s| Box::new((tabs.preview(path.to_owned(), s), Editor::default())))
                })
        };
        let Some(doc) = private.as_ref().map(|d| &d.0).or_else(|| {
            let id = tabs.find_path(path)?;
            tabs.docs.iter().find(|d| d.id == id)
        }) else {
            return Ok(false);
        };
        // The prefix supplies decorations. The suffix tracks all other
        // nodes in this file, including collapsed and opposite-direction nodes.
        let mut ranges = sites.to_vec();
        ranges.extend(tree.tracked_ranges(path));
        let mut view = Embedded::from_ranges(doc, self.selected, &ranges);
        if view.valid.get(self.site) != Some(&true) {
            return Err("The source position is no longer available".into());
        }
        view.mark(sites.len());
        view.view.set_head(view.ranges[self.site].start, false);
        view.unpublished = private;
        self.editor = Some(Box::new(view));
        Ok(true)
    }

    fn remap(&mut self, doc: &Document) {
        let e = self.editor.as_mut().unwrap();
        e.revision = doc.revision;
        e.view.resync(doc);
        let tree = self.tree.as_mut().unwrap();
        let (path, sites) = tree.preview_ranges(self.selected).unwrap();
        let path = path.to_owned();
        let count = sites.len();
        e.mark(count);
        let points = e.positions(doc);
        let mut ranges = tree.tracked_ranges(&path);
        for (i, r) in ranges.iter_mut().enumerate() {
            let slot = i + count;
            if e.valid[slot] {
                let span = &e.ranges[slot];
                let pos = |at| {
                    let (l, c) = points[&at];
                    (l - 1, c - 1)
                };
                r.start = pos(span.start);
                r.end = pos(span.end);
            }
        }
        tree.remap_ranges(&path, &ranges);
        self.target = tree.targets(self.selected).get(self.site).cloned();
    }
}

impl App {
    pub(in crate::app) fn hierarchy_editing(&self) -> bool {
        self.focus == Focus::Code
            && self.ui.peek.editing.get_untracked()
            && self.services.hierarchy.is_some()
    }
    pub(in crate::app) fn hierarchy_editor_token(&self) -> Option<(u64, u64)> {
        let p = self.services.hierarchy.as_ref()?;
        p.current(self).then_some((p.epoch, p.ticket))
    }
    pub(in crate::app) fn measure_hierarchy(&self) {
        let Some((epoch, _)) = self.hierarchy_editor_token() else {
            return;
        };
        let Some(node) = self.ui.peek.grid.get_untracked() else {
            return;
        };
        let bus = self.bus.clone();
        let _ = self.scope.request(Query::Bounds(node), move |reply| {
            if let Ok(QueryValue::Bounds(rect)) = reply {
                bus.post(Message::HierarchyBounds(epoch, rect));
            }
        });
    }
    pub(in crate::app) fn hierarchy_bounds(&mut self, epoch: u64, r: Rect) {
        if let Some(p) = self
            .services
            .hierarchy
            .as_mut()
            .filter(|p| p.epoch == epoch)
        {
            let bounds = (r.width > 0. && r.height > 0.).then_some(r);
            if p.bounds != bounds {
                p.bounds = bounds;
                self.render_hierarchy_editor();
            }
        }
    }
    pub(in crate::app) fn hierarchy_editor_model(&self) -> Option<(&Document, &Editor)> {
        let p = self.services.hierarchy.as_ref()?;
        if !p.current(self) {
            return None;
        }
        let e = p.editor.as_ref()?;
        let doc = match self.tabs.find_path(&p.target.as_ref()?.path) {
            Some(id) if id == e.id => self.tabs.docs.iter().find(|d| d.id == id)?,
            None => &e.unpublished.as_ref()?.0,
            _ => return None,
        };
        (doc.revision == e.revision).then_some((doc, &e.view))
    }
    pub(in crate::app) fn hierarchy_editor_rect(&self) -> Option<Rect> {
        let p = self.services.hierarchy.as_ref()?;
        p.editor.as_ref()?;
        p.current(self).then_some(p.bounds?)
    }
    pub(in crate::app) fn over_hierarchy_editor(&self, (x, y): (f64, f64)) -> bool {
        self.hierarchy_editor_rect().is_some_and(|r| {
            (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
        })
    }
    pub(in crate::app) fn focus_hierarchy_editor(&mut self, focused: bool) -> bool {
        if focused && self.hierarchy_editor_model().is_none() {
            return false;
        }
        if focused {
            self.detach_reference();
            self.hide_suggestions();
            self.focus(Focus::Code);
        }
        let changed = self.ui.peek.editing.get_untracked() != focused;
        set(self.ui.peek.editing, focused);
        if changed {
            self.render(false);
        }
        true
    }
    pub(in crate::app) fn hierarchy_scroll(&mut self, rows: isize, columns: isize) {
        let Some((doc, _)) = self.hierarchy_editor_model() else {
            return;
        };
        let limit = doc.text.len().saturating_mul(4);
        if let Some(e) = self
            .services
            .hierarchy
            .as_mut()
            .and_then(|p| p.editor.as_mut())
        {
            e.view.top = e.view.top.saturating_add_signed(rows);
            e.view.left = e.view.left.saturating_add_signed(columns).min(limit);
            e.reveal = false;
            self.render_hierarchy_editor();
        }
    }
    pub(in crate::app) fn render_hierarchy_editor(&mut self) {
        if self.services.hierarchy.is_none() {
            return;
        }
        self.sync_preview_documents();
        let id = self.hierarchy_editor_model().map(|(d, _)| d.id);
        self.mark_embedded(self.ui.peek.editor, id);
        let focused = self.hierarchy_editing();
        let Some(p) = self.services.hierarchy.as_mut() else {
            return;
        };
        let Some(e) = p.editor.as_mut() else { return };
        let Some(loc) = p.target.as_ref() else { return };
        let doc = match self.tabs.find_path(&loc.path) {
            Some(id) => self.tabs.docs.iter().find(|d| d.id == id),
            None => e.unpublished.as_ref().map(|draft| &draft.0),
        };
        let Some(doc) = doc.filter(|d| d.id == e.id && d.revision == e.revision) else {
            p.editor = None;
            p.target = None;
            self.refresh_hierarchy();
            return;
        };
        set(
            self.ui.peek.location,
            format!(
                "{}{}  ·  {}:{}",
                if doc.dirty() { "● " } else { "" },
                relative(&self.root, &loc.path),
                loc.line,
                loc.column
            ),
        );
        let Some(r) = p.bounds else { return };
        let vp = self.ui.peek.editor;
        self.editor_options
            .for_doc(doc)
            .apply(&mut e.view, doc, viewport::columns(r.width, false));
        if std::mem::take(&mut e.center) {
            let rows = viewport::rows(r.height);
            let caret = e.view.row_at(doc, e.view.head);
            let first = e
                .marks
                .first()
                .map_or(caret, |s| e.view.row_at(doc, s.start));
            let last = e.marks.last().map_or(caret, |s| e.view.row_at(doc, s.end));
            let mid = if last - first < rows {
                (last + first) / 2
            } else {
                caret
            };
            e.view.top = mid.saturating_sub(rows / 2);
        }
        vp.set_theme(
            &self.editor_options.theme,
            services::language_id(&doc.language),
        );
        vp.render_scoped(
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
            self.ui
                .viewport
                .mirror_ime(vp, r.x - self.bounds.x, r.y - self.bounds.y);
            let (l, c) = e.view.cursor(doc);
            set(self.ui.cursor, format!("Ln {l}, Col {c} · Hierarchy"));
        }
        self.refresh_embedded_popup();
    }
    pub(in crate::app) fn hierarchy_edit<R>(
        &mut self,
        action: impl FnOnce(&mut Document, &mut Editor) -> R,
    ) -> Option<R> {
        if !self.hierarchy_editing() {
            return None;
        }
        let id = self.hierarchy_editor_model()?.0.id;
        let p = self.services.hierarchy.as_mut()?;
        let e = p.editor.as_mut()?;
        let (out, changed, promoted) = e.edit(&mut self.tabs, &mut self.editors, action)?;
        if changed {
            let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
            p.remap(doc);
            if id == p.doc {
                p.revision = doc.revision;
                p.head = self.editors[&id].head;
                p.anchor = self.editors[&id].anchor;
            }
            if promoted {
                self.sync_disk_paths();
            }
            self.refresh_hierarchy();
            self.document_edited(id, false);
            if promoted {
                self.discover_editor_tests(false);
            }
        } else {
            self.render_hierarchy_editor();
        }
        Some(out)
    }
    pub(in crate::app) fn save_hierarchy_editor(&mut self) -> Result<(), String> {
        let (doc, _) = self.hierarchy_editor_model().ok_or("Hierarchy changed")?;
        if !doc.dirty() {
            return Ok(());
        }
        if self.disk.missing(doc.id) {
            return Err("Recreate the missing file from the editor tab".into());
        }
        self.save(doc.id, false)?;
        self.render_hierarchy_editor();
        Ok(())
    }
    pub(in crate::app) fn open_hierarchy_cursor(&mut self, side: bool) -> Result<(), String> {
        if !side && self.editor_options.stable_peek {
            return Ok(());
        }
        let loc = self
            .services
            .hierarchy
            .as_ref()
            .and_then(|p| p.target.clone())
            .ok_or("No hierarchy target")?;
        self.close_hierarchy();
        if side {
            if self.panes.other.is_none() {
                self.pane_command("split");
            } else {
                self.focus_pane(!self.panes.right);
            }
        }
        self.navigate(loc);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use navigation::{Edge, Item, Range};
    fn sample() -> Peek {
        let r = |line| Range {
            start: (line, 3),
            end: (line, 7),
        };
        let item = |file: &str| Item {
            path: file.into(),
            selection: r(0),
            range: r(0),
            kind: 12,
            name: file.into(),
            detail: String::new(),
            deprecated: false,
            raw: json!({"name":file}),
        };
        let mut tree = Tree::new(vec![item("main.rs")], Direction::Incoming);
        tree.toggle(0, 3).unwrap();
        assert!(tree.finish(
            0,
            3,
            Ok(vec![Edge {
                item: item("other.rs"),
                sites: vec![r(0), r(1)]
            }])
        ));
        Peek {
            epoch: 1,
            session: 1,
            doc: 1,
            path: "main.rs".into(),
            head: 0,
            anchor: 0,
            revision: 0,
            direction: Direction::Incoming,
            prior: String::new(),
            target: Some(tree.targets(1)[0].clone()),
            tree: Some(tree),
            pending: HashMap::new(),
            selected: 1,
            site: 0,
            ticket: 1,
            error: String::new(),
            editor: None,
            bounds: None,
            preview_generation: Default::default(),
        }
    }
    #[test]
    fn unopened_caller_moves_both_sites_and_retains_history_after_switching_sites() {
        let mut p = sample();
        let mut tabs = Tabs::default();
        let original = tabs.open("main.rs".into(), "fn main() {}".into());
        let mut editors = HashMap::new();
        assert!(!p.bind(&mut tabs, None).unwrap());
        assert!(
            p.bind(&mut tabs, Some("\u{feff}🐱 here\r\nfn here".into()))
                .unwrap()
        );
        assert_eq!(tabs.docs.len(), 1);
        let e = p.editor.as_mut().unwrap();
        assert_eq!(e.marks, vec![5..9, 13..17]);
        let (_, changed, promoted) = e
            .edit(&mut tabs, &mut editors, |d, v| v.insert(d, "🦀\n"))
            .unwrap();
        assert!(changed && promoted);
        assert_eq!(tabs.active, Some(original));
        p.remap(&tabs.docs[1]);
        let t = p.tree.as_ref().unwrap();
        assert_eq!(t.targets(1)[1].line, 3);
        assert_eq!(t.item(1).unwrap().selection.start, (1, 0));
        p.site = 1;
        assert!(p.bind(&mut tabs, None).unwrap());
        let e = p.editor.as_mut().unwrap();
        assert_eq!(e.view.cursor(&tabs.docs[1]), (3, 4));
        e.edit(&mut tabs, &mut editors, |d, v| v.undo(d)).unwrap();
        p.remap(&tabs.docs[1]);
        assert_eq!(p.target.unwrap().line, 2);
        assert_eq!(tabs.docs[1].disk_text(), "\u{feff}🐱 here\r\nfn here");
    }
    #[test]
    fn malformed_utf16_site_cannot_edit_a_nearby_character() {
        let mut p = sample();
        let mut tabs = Tabs::default();
        assert!(p.bind(&mut tabs, Some("ab🐱here\nfn here".into())).is_err());
        assert!(p.editor.is_none() && tabs.docs.is_empty());
    }
}
