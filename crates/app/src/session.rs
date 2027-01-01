//! Reopen only named files. No unsaved buffers or shell commands are restored.
use super::*;
use devet_editor::outline_tree::{Options, Sort};
use devet_storage::{Session, Store, View};

fn snapshot(root: &Path, d: &Document, ed: Option<&Editor>) -> Option<View> {
    let path = d.path.as_ref()?.strip_prefix(root).ok()?.to_path_buf();
    let (line, column) = ed.map(|e| e.cursor(d)).unwrap_or((1, 1));
    let origin = ed.and_then(|e| e.screen_row(d, e.top));
    Some(View {
        path,
        line,
        column,
        top: origin.as_ref().map_or(0, |s| s.line),
        top_byte_in_line: origin
            .as_ref()
            .and_then(|s| {
                let start = ed?.folds().start(s.line)?;
                Some(s.start.saturating_sub(start))
            })
            .unwrap_or(0),
        wrap: ed.and_then(Editor::wrap_override) == Some(true),
        wrap_disabled: ed.and_then(Editor::wrap_override) == Some(false),
        left: ed.map_or(0, |e| e.left),
    })
}

fn restore_position(
    ed: &mut Editor,
    doc: &Document,
    v: &View,
    cols: usize,
    options: editor_options::Options,
) {
    ed.jump(
        doc,
        v.line.clamp(1, doc.line_count()),
        v.column.clamp(1, doc.text.len() + 1),
        false,
    );
    ed.set_wrap_override(if v.wrap_disabled {
        Some(false)
    } else {
        v.wrap.then_some(true)
    });
    options.apply(ed, doc, cols);
    ed.left = if ed.wrapping() && !ed.wrap_rules().fixed {
        0
    } else {
        v.left.min(doc.text.len() * 4)
    };
    let line = v.top.min(doc.line_count() - 1);
    let start = ed.folds().start(line).unwrap_or_default();
    let end = ed.folds().start(line + 1).map_or(doc.text.len(), |n| n - 1);
    ed.top = ed.row_at(
        doc,
        doc.text
            .floor_char_boundary(start.saturating_add(v.top_byte_in_line).min(end)),
    );
}

impl App {
    pub(super) fn remember(&self) {
        if let Err(e) = self.remember_checked() {
            eprintln!("Unable to save workspace state: {e}");
        }
    }

    pub(super) fn remember_checked(&self) -> std::io::Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let root = &self.root;
        let filter = &self.problems.filter;
        let outline = &self.outline.options;
        let mut session = Session {
            outline_open: outline.open,
            outline_follow: outline.follow,
            outline_sort: match outline.sort {
                Sort::Position => 0,
                Sort::Name => 1,
                Sort::Kind => 2,
            },
            outline_highlight_only: !outline.filter,
            outline_literal: !outline.fuzzy,
            problem_table: filter.table,
            problem_by_position: filter.by_position,
            problems_active_file: filter.active_file,
            problem_hidden: [!filter.errors, !filter.warnings, !filter.info],
            root: root.clone(),
            right: self.panes.right,
            collapsed: self.panel == "collapsed",
            minimap_hidden: self.minimap_hidden,
            inlays_hidden: self.inlays_hidden,
            lenses_hidden: self.lenses_hidden,
            links_hidden: self.links_hidden,
            sticky_hidden: self.sticky_hidden,
            debug_values_hidden: self.debug_values_hidden,
            history_refs: self.saved_history_filter(),
            console_filter: self.saved_console_filter(),
            search_history: self.search_history.saved.clone(),
            search_editor_config: self.search_editors.previous.clone(),
            terminal_paste_never: self.bottom.paste_never,
            terminal_font: self.saved_terminal_font(),
            terminal_sticky_scroll: self.saved_terminal_sticky(),
            terminal_profile: self.preferred_terminal_profile(),
            watch_expressions: self.saved_watch_entries(),
            git_changes: self.saved_change_view(),
            git_hidden_directions: self.scm.hidden_directions,
            git_manual_history: self.scm.manual_history,
            merge_layout: self.merge.layout,
            outgoing_calls: self.services.outgoing,
            supertypes: self.services.supertypes,
            reference_layout: self.services.reference_layout,
            linked_auto: self.services.linked_auto,
            skip_subwords: self.services.skip_subwords,
            skip_whitespace: self.services.skip_whitespace,
            ..Default::default()
        };
        for d in &self.tabs.docs {
            if let Some(v) = snapshot(root, d, self.editors.get(&d.id)) {
                if self.tabs.active == Some(d.id) {
                    session.active = Some(v.path.clone());
                }
                if self.panes.other == Some(d.id) {
                    session.peer = snapshot(
                        root,
                        d,
                        self.panes.mirror_view().or_else(|| self.editors.get(&d.id)),
                    );
                }
                session.tabs.push(v);
            }
        }
        session.breakpoints = self.saved_points();
        session.breakpoints_muted = self.debug.muted;
        session.hide_inline_candidates = self.debug.hide_inline_candidates;
        self.save_repositories(&mut session);
        session.git_messages = self.save_commit_messages();
        session.breakpoint_settings = self.saved_point_settings();
        session.function_breakpoints = self.debug.functions.clone();
        store.save(&session)
    }

    pub(super) fn restore(&mut self, restore_tabs: bool) -> bool {
        let Some(session) = self.store.as_ref().and_then(|s| s.load(&self.root)) else {
            return false;
        };
        self.debug.functions = session.function_breakpoints;
        self.debug.hide_inline_candidates = session.hide_inline_candidates;
        self.restore_console_filter(session.console_filter);
        self.search_history.saved = session.search_history;
        self.search_editors.previous = session.search_editor_config;
        self.bottom.paste_never = session.terminal_paste_never;
        self.restore_terminal_font(session.terminal_font);
        self.restore_terminal_sticky(session.terminal_sticky_scroll);
        self.restore_terminal_profile(session.terminal_profile);
        self.restore_watches(session.watch_expressions);
        self.restore_history_filter(session.history_refs);
        self.restore_change_view(session.git_changes);
        self.scm.hidden_directions = session.git_hidden_directions;
        self.scm.manual_history = session.git_manual_history;
        self.merge.layout = session.merge_layout;
        self.restore_overview(
            session.git_overview,
            session.git_visible,
            session.git_overview_folds,
        );
        self.restore_repositories(
            session.git_repository,
            session.git_sort_name,
            session.git_history,
        );
        self.restore_commit_messages(session.git_messages);
        self.services.outgoing = session.outgoing_calls;
        self.services.supertypes = session.supertypes;
        self.services.reference_layout = session
            .reference_layout
            .filter(|(h, w)| (6..=34).contains(h) && (1..1000).contains(w));
        self.services.linked_auto = session.linked_auto;
        self.services.skip_subwords = session.skip_subwords;
        self.services.skip_whitespace = session.skip_whitespace;
        self.restore_points(
            session.breakpoints,
            session.breakpoint_settings,
            session.breakpoints_muted,
        );
        self.problems.filter = crate::problems::Filter {
            table: session.problem_table,
            by_position: session.problem_by_position,
            active_file: session.problems_active_file,
            errors: !session.problem_hidden[0],
            warnings: !session.problem_hidden[1],
            info: !session.problem_hidden[2],
            query: String::new(),
        };
        self.filter_problems(None, false);
        self.outline.options = Options {
            open: session.outline_open,
            follow: session.outline_follow,
            sort: match session.outline_sort {
                1 => Sort::Name,
                2 => Sort::Kind,
                _ => Sort::Position,
            },
            filter: !session.outline_highlight_only,
            fuzzy: !session.outline_literal,
        };
        self.sync_outline();
        if !restore_tabs {
            return false;
        }
        self.minimap_hidden = session.minimap_hidden;
        self.inlays_hidden = session.inlays_hidden;
        self.lenses_hidden = session.lenses_hidden;
        self.links_hidden = session.links_hidden;
        self.sticky_hidden = session.sticky_hidden;
        self.debug_values_hidden = session.debug_values_hidden;
        let cols = viewport::columns(self.bounds.width, !self.minimap_hidden);
        for view in &session.tabs {
            let path = self.root.join(&view.path);
            let Ok(actual) = dunce::canonicalize(&path) else {
                continue;
            };
            if actual != path || !actual.starts_with(&self.root) {
                continue;
            }
            let Ok(raw) = workspace::read(&actual) else {
                continue;
            };
            let id = self.tabs.open(actual, raw);
            let doc = self.tabs.current().unwrap();
            restore_position(
                self.editors.entry(id).or_default(),
                doc,
                view,
                cols,
                self.editor_options.for_doc(doc),
            );
        }
        let Some(last) = self.tabs.active else {
            return false;
        };
        let active = session
            .active
            .as_ref()
            .and_then(|p| self.tabs.find_path(&self.root.join(p)))
            .unwrap_or(last);
        self.tabs.select(active);
        if session.collapsed {
            self.panel = "collapsed";
        }
        if let Some(other) = session.peer
            && let Some(id) = self.tabs.find_path(&self.root.join(&other.path))
        {
            self.tabs.select(id);
            self.show(None);
            self.pane_command("split");
            self.tabs.select(active);
            self.show(None);
            if !session.right {
                self.flip_panes();
            }
            let peer_options = self.pane_options(true);
            let primary_options = self.pane_options(false);
            if let Some((doc, ed)) = self.peer_editor() {
                restore_position(ed, doc, &other, cols, peer_options);
            }
            if let Some(view) = session.tabs.iter().find(|v| {
                self.root.join(&v.path) == *self.tabs.current().unwrap().path.as_ref().unwrap()
            }) && let Some((doc, ed)) = self.active()
            {
                restore_position(ed, doc, view, cols, primary_options);
            }
        }
        self.show(None);
        true
    }

    pub(super) fn recent_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != "recent" {
            return false;
        }
        let query = self.ui.filter.get_untracked().to_lowercase();
        let mut rows: Vec<_> = self
            .recent
            .iter()
            .filter(|p| p.to_string_lossy().to_lowercase().contains(&query))
            .map(|p| Item {
                label: name(p),
                detail: p.display().to_string(),
                icon: "folder".into(),
                depth: 0,
                active: false,
                action: Action::Folder(p.clone()),
            })
            .collect();
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(item) = rows.get_mut(self.choice) {
            item.active = true;
        }
        set(self.ui.choices, rows);
        true
    }

    pub(super) fn recent_folders(&mut self) {
        self.recent = self.store.as_ref().map(Store::recent).unwrap_or_default();
        self.recent.retain(|p| *p != self.root);
        set(self.ui.palette, "recent".into());
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.recent_choices();
        self.focus(Focus::Palette);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_offsets_are_not_saved_as_document_positions() {
        use crate::kernel::ViewZone;
        let root = tempfile::tempdir().unwrap();
        let mut tabs = Tabs::default();
        tabs.open(root.path().join("lines.txt"), "sample\n".repeat(64));
        let doc = tabs.current().unwrap();
        let mut editor = Editor::default();
        editor.jump(doc, 20, 3, false);
        editor.set_view_zones(
            doc,
            &[ViewZone {
                id: 7,
                line: 19,
                before: false,
                rows: 8,
            }],
        );
        for (top, expected) in [(25, 19), (28, 20), (43, 35)] {
            editor.top = top;
            let saved = snapshot(root.path(), doc, Some(&editor)).unwrap();
            assert_eq!(saved.top, expected);
            let mut next = Editor::default();
            restore_position(&mut next, doc, &saved, 80, Default::default());
            assert_eq!(next.cursor(doc), (20, 3));
            assert_eq!(next.top, expected);
            assert!(!next.has_view_zones());
        }
    }

    #[test]
    fn commit_messages_restore_without_tabs_and_checked_saves_report_errors() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.store = None;
        app.remember_checked().unwrap();
        let blocked = root.join("blocked");
        std::fs::write(&blocked, "").unwrap();
        app.store = Some(Store::at(blocked));
        assert!(app.remember_checked().is_err());

        let store = Store::at(root.join("sessions"));
        let messages = Some(std::collections::BTreeMap::from([(
            root.join("repo"),
            vec!["previous".to_string(), "draft\nbody".to_string()],
        )]));
        store
            .save(&Session {
                root: root.clone(),
                git_messages: messages.clone(),
                ..Default::default()
            })
            .unwrap();
        app.store = Some(store.clone());
        app.restore(false);
        assert_eq!(app.save_commit_messages(), messages);
        app.remember_checked().unwrap();
        assert_eq!(store.load(&root).unwrap().git_messages, messages);
        app.restore_commit_messages(None);
        app.remember_checked().unwrap();
        assert_eq!(store.load(&root).unwrap().git_messages, None);
    }

    #[test]
    fn history_paging_follows_the_workspace_even_without_restoring_tabs() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let first = root.join("one").join("shared");
        let second = root.join("two").join("shared");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let store = Store::at(root.join("sessions"));
        let win = WindowApp::new();
        let mut app = create(&win, &first);
        app.store = Some(store.clone());
        assert!(!app.scm.manual_history);
        app.cmd("gitHistoryPageOnScroll").unwrap();
        assert!(app.scm.manual_history);

        app.act(Action::Folder(second.clone())).unwrap();
        assert!(!app.scm.manual_history);
        assert!(store.load(&first).unwrap().git_manual_history);
        app.act(Action::Folder(first.clone())).unwrap();
        assert!(app.scm.manual_history);
        assert!(!store.load(&second).unwrap().git_manual_history);

        app.cmd("gitHistoryPageOnScroll").unwrap();
        app.remember();
        assert!(!store.load(&first).unwrap().git_manual_history);
    }

    #[test]
    fn restore_split_tabs_cursors_and_breakpoints_without_buffer_contents() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let left = root.join("one.rs");
        let right = root.join("two.rs");
        for path in [&left, &right] {
            std::fs::write(path, "first\nsecond\nlast").unwrap();
        }
        let store = Store::at(root.join("state"));
        {
            let win = WindowApp::new();
            let mut app = create(&win, &root);
            app.store = Some(store.clone());
            app.open(left.clone(), Some((2, 3))).unwrap();
            app.cmd("debugBreak").unwrap();
            app.cmd("split").unwrap();
            app.open(right.clone(), Some((3, 1))).unwrap();
            app.cmd("toggleWordWrap").unwrap();
            app.cmd("toggleMinimap").unwrap();
            app.cmd("toggleSticky").unwrap();
            app.cmd("debugToggleInline").unwrap();
            app.cmd("toggleCodeLens").unwrap();
            app.cmd("toggleLinks").unwrap();
            app.problems.filter.table = true;
            app.problems.filter.by_position = true;
            app.problems.filter.active_file = true;
            app.problems.filter.warnings = false;
            app.problems.filter.query = "private".into();
            for cmd in [
                "outlineFocus",
                "outlineFollow",
                "outlineKind",
                "outlineFilter",
                "outlineFuzzy",
            ] {
                app.cmd(cmd).unwrap();
            }
            app.cmd("toggleLinkedEditing").unwrap();
            app.cmd("toggleSelectSubwords").unwrap();
            app.cmd("toggleSelectWhitespace").unwrap();
            app.focus_pane(false);
            let (doc, ed) = app.active().unwrap();
            ed.insert(doc, "private text");
            app.edited();
            app.remember();
        }
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.store = Some(store);
        assert!(app.restore(true));
        assert_eq!(app.tabs.active, app.tabs.find_path(&left));
        assert!(!app.panes.right);
        assert_eq!(app.panes.other, app.tabs.find_path(&right));
        assert!(app.minimap_hidden);
        assert!(app.sticky_hidden);
        assert!(app.debug_values_hidden);
        assert!(app.lenses_hidden);
        assert!(app.links_hidden);
        assert_eq!(
            app.ui.outline.options.get_untracked(),
            Options {
                open: true,
                follow: true,
                sort: Sort::Kind,
                filter: false,
                fuzzy: false
            }
        );
        let filter = app.ui.tools.problems.options.get_untracked();
        assert!(filter.table && filter.by_position && filter.active_file);
        assert!(filter.errors && !filter.warnings && filter.info && filter.query.is_empty());
        assert!(
            app.services.linked_auto && app.services.skip_subwords && app.services.skip_whitespace
        );
        assert!(!app.active().unwrap().1.wrapping());
        let (doc, ed) = app.peer_editor().unwrap();
        assert!(ed.wrapping());
        assert_eq!(ed.cursor(doc), (3, 1));
        assert_eq!(app.saved_points()[Path::new("one.rs")], [2]);
        assert!(!app.tabs.current().unwrap().text.contains("private text"));
    }
}
