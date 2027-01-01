//! Two physical panes. The focused pane uses the normal editor command path.
//! When both display one document only the view state is duplicated.
use super::*;

#[derive(Default)]
pub(super) struct Panes {
    pub(super) other: Option<u64>,
    pub(super) right: bool,
    pub(super) bounds: Rect,
    mirror: Option<(u64, u64, Editor)>,
}

impl Panes {
    pub(super) fn mirror_view(&self) -> Option<&Editor> {
        self.mirror.as_ref().map(|(_, _, ed)| ed)
    }
}

impl App {
    pub(super) fn minimap_scroll(&mut self, y: f64) {
        if let Some(top) = self.ui.viewport.map_target(y - self.bounds.y)
            && let Some((_, ed)) = self.active()
        {
            ed.top = top;
            self.render(false);
        }
    }

    pub(super) fn flip_panes(&mut self) {
        self.dismiss_embedded_help();
        self.panes.right = !self.panes.right;
        std::mem::swap(&mut self.bounds, &mut self.panes.bounds);
        // Ui stores handles to the mounted tree. Physical code nodes never
        // change sides, so asynchronous bounds replies keep their identity.
        std::mem::swap(&mut self.ui.viewport, &mut self.ui.peer);
        std::mem::swap(&mut self.ui.input, &mut self.ui.peer_input);
    }

    // Restore the other pane's scroll and selection when the focused pane
    // leaves a shared file, before jumping or scrolling its new editor.
    pub(super) fn prepare_views(&mut self) {
        let Some(id) = self.panes.other else { return };
        if self.tabs.active != Some(id) {
            if let Some((old, _, mut view)) = self.panes.mirror.take()
                && let Some(doc) = self.tabs.docs.iter().find(|d| d.id == old)
            {
                view.resync(doc);
                self.editors.entry(old).or_default().swap_view(&mut view);
            }
            return;
        }
        let doc = self.tabs.current().unwrap();
        if self.panes.mirror.is_none() {
            let source = self.editors.entry(id).or_default();
            let mut view = Editor::default();
            view.head = source.head;
            view.anchor = source.anchor;
            view.top = source.top;
            view.left = source.left;
            view.set_wrap_override(source.wrap_override());
            self.editor_options.for_doc(doc).apply(
                &mut view,
                doc,
                viewport::columns(self.bounds.width, !self.minimap_hidden),
            );
            view.top = source.top;
            // The existing view belongs to the pane that already had this
            // file open. Leave its fold tree and preferred column there.
            source.swap_view(&mut view);
            self.panes.mirror = Some((id, doc.revision, view));
        }
        if let Some((_, rev, view)) = &mut self.panes.mirror
            && *rev != doc.revision
        {
            view.resync(doc);
            *rev = doc.revision;
        }
    }

    pub(super) fn peer_editor(&mut self) -> Option<(&Document, &mut Editor)> {
        let id = self.panes.other?;
        let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
        let editor = match &mut self.panes.mirror {
            Some((_, _, view)) => view,
            None => self.editors.entry(id).or_default(),
        };
        Some((doc, editor))
    }

    pub(super) fn render_peer(&mut self) {
        let Some(id) = self.panes.other else { return };
        self.prepare_views();
        let ui = self.ui;
        let r = self.panes.bounds;
        self.sync_lenses(true);
        self.sync_links(true);
        self.sync_inlays(true, false);
        self.mark_peer(id);
        self.sync_crumbs(true);
        self.sync_debug_values(true);
        self.sync_test_marks(true);
        let minimap = !self.minimap_hidden;
        let ranges = self.search_decorations(Some(id));
        let theme = self.editor_options.theme.clone();
        if let Some((doc, ed)) = self.peer_editor() {
            ui.peer
                .set_theme(&theme, services::language_id(&doc.language));
            ui.peer.render_scoped(
                doc,
                ed,
                r.width,
                r.height,
                false,
                false,
                minimap,
                &[],
                &ranges,
            );
        }
        self.resolve_lenses(true);
    }

    pub(super) fn scroll_peer(&mut self, x: isize, y: isize) {
        if let Some((doc, ed)) = self.peer_editor() {
            ed.top = ed.top.saturating_add_signed(y);
            ed.left = ed.left.saturating_add_signed(x).min(doc.text.len() * 4);
            self.render_peer();
        }
    }

    pub(super) fn focus_pane(&mut self, right: bool) {
        if let Some(other) = self.panes.other
            && self.panes.right != right
        {
            self.detach_preview();
            self.prepare_views();
            if let Some((_, _, view)) = &mut self.panes.mirror {
                self.editors.entry(other).or_default().swap_view(view);
            }
            self.panes.other = self.tabs.active;
            self.tabs.select(other);
            self.flip_panes();
        }
        self.show(None);
    }

    pub(super) fn join_panes(&mut self) {
        if self.panes.right {
            self.flip_panes();
        }
        self.panes.other = None;
        self.panes.mirror = None;
        self.ui.peer.clear();
        self.layout();
    }

    pub(super) fn pane_command(&mut self, cmd: &str) {
        match cmd {
            "split" => {
                let Some(id) = self.tabs.active else {
                    self.status("Open a file to split the editor");
                    return;
                };
                if self.panes.other.is_none() {
                    self.detach_preview();
                    self.panes.other = Some(id);
                    self.panes.bounds = self.bounds;
                    self.flip_panes();
                }
                self.focus_pane(true);
            }
            "join" => {
                self.join_panes();
                self.show(None);
            }
            "leftPane" | "rightPane" => self.focus_pane(cmd == "rightPane"),
            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(window: &WindowApp, app: &mut App) {
        for _ in 0..4 {
            window
                .app()
                .settle(glory::App::DEFAULT_SETTLE_PASSES)
                .unwrap();
            app.poll();
        }
    }

    #[test]
    fn wrap_is_view_local_and_minimap_scroll_does_not_move_the_caret() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1440, 760, 1.).unwrap();
        let mut app = create(&win, root.path());
        let source = format!("{}\n", "wrap this long line    ".repeat(12)).repeat(80);
        app.tabs.open(root.path().join("main.txt"), source.clone());
        app.show(None);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        settle(&win, &mut app);
        app.cmd("toggleWordWrap").unwrap();
        app.cmd("split").unwrap();
        settle(&win, &mut app);
        assert!(app.active().unwrap().1.wrapping() && app.peer_editor().unwrap().1.wrapping());
        app.cmd("toggleWordWrap").unwrap();
        app.focus_pane(false);
        settle(&win, &mut app);
        assert!(!app.peer_editor().unwrap().1.wrapping());
        assert!(app.active().unwrap().1.wrapping());
        let r = app.bounds;
        assert!(app.ui.viewport.map_at(r.width, r.width - 20.));
        app.minimap_scroll(r.y + r.height * 0.75);
        let (doc, ed) = app.active().unwrap();
        assert!(ed.top > 0 && ed.top < ed.row_count(doc));
        assert_eq!(ed.head, 0);
        assert_eq!(doc.disk_text(), source);
        assert_eq!(app.peer_editor().unwrap().1.top, 0);
        app.cmd("toggleMinimap").unwrap();
        assert!(!app.ui.viewport.map_at(r.width, r.width - 20.));
        assert_eq!(app.ui.viewport.map_target(50.), None);
    }

    #[test]
    fn split_has_two_native_bounds_and_independent_scroll_and_focus() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(1280, 720, 1.).unwrap();
        let mut app = create(&window, root.path());
        let first = app
            .tabs
            .open(root.path().join("first.txt"), "line\n".repeat(100));
        app.show(Some((2, 1)));
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        settle(&window, &mut app);
        let original = app.bounds;
        app.cmd("split").unwrap();
        let second = app
            .tabs
            .open(root.path().join("second.txt"), "two".to_owned());
        app.show(Some((1, 2)));
        settle(&window, &mut app);
        assert!(
            app.bounds.width > 300. && app.bounds.width < original.width * 0.6,
            "{:?}",
            app.bounds
        );
        assert!(app.panes.bounds.x + app.panes.bounds.width <= app.bounds.x + 1.);
        app.scroll_peer(0, 10);
        assert_eq!(app.tabs.active, Some(second));
        app.focus_pane(false);
        assert_eq!(app.tabs.active, Some(first));
        assert_eq!(app.active().unwrap().1.top, 10);
        app.focus_pane(true);
        assert_eq!(app.active().unwrap().1.head, 1);
        app.act(Action::Close(first)).unwrap();
        settle(&window, &mut app);
        assert_eq!(app.panes.other, None);
        assert_eq!(app.tabs.active, Some(second));
        assert_eq!(app.bounds.width, original.width);
    }

    #[test]
    fn reopening_shared_file_preserves_folds_on_the_original_side() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        let id = app.tabs.open(
            root.path().join("first.rs"),
            "fn main() {\n    example();\n}\n".to_owned(),
        );
        app.show(None);
        app.cmd("fold").unwrap();
        app.cmd("split").unwrap();
        app.cmd("new").unwrap();
        app.act(Action::Select(id)).unwrap();
        let (doc, ed) = app.active().unwrap();
        assert!(!ed.fold_command(doc, "unfold"));
        app.focus_pane(false);
        let (doc, ed) = app.active().unwrap();
        assert!(ed.fold_command(doc, "unfold"));
    }

    #[test]
    fn mirrored_file_shares_edits_and_undo_but_not_selection() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        let id = app
            .tabs
            .open(root.path().join("text.txt"), "a\n你好".to_owned());
        app.show(Some((2, 3)));
        app.cmd("split").unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.select_all(doc);
        ed.insert(doc, "é");
        app.edited();
        app.focus_pane(false);
        let (doc, ed) = app.active().unwrap();
        assert_eq!(doc.text, "é");
        assert!(doc.text.is_char_boundary(ed.head));
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "a\n你好");
        app.active().unwrap().1.set_head(0, false);
        app.focus_pane(true);
        assert_eq!(app.active().unwrap().1.head, 2);
        app.cmd("join").unwrap();
        assert_eq!(app.tabs.active, Some(id));
        assert_eq!(app.tabs.docs.len(), 1);
        assert!(!app.panes.right);
    }
}
