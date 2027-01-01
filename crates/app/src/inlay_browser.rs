//! Keyboard-accessible, read-only hint list. Keep the actual cursor and
//! selection unchanged until the user explicitly chooses Jump or Follow.
use super::*;

const WINDOW: usize = 256;

impl Cache {
    fn nearest(&self, byte: usize, at_cursor: bool) -> Option<Key> {
        self.recent
            .iter()
            .flat_map(|p| &p.hints)
            .filter(|h| !at_cursor || h.byte == byte)
            .min_by_key(|h| (h.byte.abs_diff(byte), h.byte < byte, h.id))
            .map(|h| (h.id, h.preferred_part()))
    }

    // Bound widget count even on generated source with many hints at one byte.
    pub(super) fn rows(&self, selected: Key) -> Vec<ui::HintRow> {
        let mut pages: Vec<_> = self.recent.iter().collect();
        pages.sort_unstable_by_key(|p| p.start);
        let mut window = VecDeque::new();
        let mut found = false;
        'page: for page in pages {
            for h in &page.hints {
                let preferred = h.preferred_part();
                for (index, part) in h.parts.iter().enumerate() {
                    let active = selected == (h.id, index);
                    // Keep delimiters in the preview, but avoid rows just for
                    // a colon, comma, space or type-parameter brackets.
                    if !active
                        && index != preferred
                        && !part.actionable()
                        && part.tooltip.is_empty()
                        && part.command.is_none()
                        && !part.label.chars().any(char::is_alphanumeric)
                    {
                        continue;
                    }
                    found |= active;
                    window.push_back((h, index, active));
                    if !found && window.len() > WINDOW / 2 {
                        window.pop_front();
                    }
                    if window.len() == WINDOW {
                        break 'page;
                    }
                }
            }
        }
        window
            .into_iter()
            .map(|(h, part, active)| ui::HintRow {
                id: h.id,
                part,
                line: h.line,
                column: h.column,
                kind: h.kind,
                label: h.parts[part].label.trim().chars().take(150).collect(),
                active,
            })
            .collect()
    }
}

impl Browser {
    fn current(&self, app: &App) -> bool {
        app.ui.tools.panel_kind.get_untracked() == "inlay"
            && self.right == app.panes.right
            && app
                .tabs
                .current()
                .is_some_and(|d| d.id == self.doc && d.revision == self.revision)
            && app
                .hint_cache(self.doc)
                .is_some_and(|c| self.selected.is_none_or(|k| c.entry(k).is_some()))
            && app
                .services
                .session(self.doc)
                .is_some_and(|s| s.state == "Ready" && s.can_inlay)
    }
}

pub(super) fn source_context(text: &str, h: &Entry) -> String {
    let before = text[..h.byte].rsplit('\n').next().unwrap_or_default();
    let start = before.char_indices().rev().nth(44).map_or(0, |(i, _)| i);
    let after = text[h.byte..].split('\n').next().unwrap_or_default();
    format!(
        "{}{}{}{}",
        if start != 0 { "…" } else { "" },
        &before[start..],
        h.label,
        after.chars().take(80).collect::<String>()
    )
}

impl App {
    pub(in crate::app) fn close_inlay_browser(&mut self) {
        let Some(b) = self.services.hint_actions.browser.take() else {
            return;
        };
        self.cancel_hint_request();
        if self.ui.tools.panel_kind.get_untracked() == "inlay" {
            set(self.ui.tools.panel_kind, b.prior);
            self.term_frame();
        }
        set(self.ui.hint_view.rows, vec![]);
        set(self.ui.hint_view.detail, Default::default());
        self.ui.viewport.active_inlay(None);
        self.ui.peer.active_inlay(None);
        if self.focus == Focus::Inlay {
            self.focus(Focus::Code);
        }
    }

    pub(in crate::app) fn update_inlay_actions(&mut self) {
        if self
            .services
            .hint_actions
            .browser
            .as_ref()
            .is_some_and(|b| !b.current(self))
        {
            self.close_inlay_browser();
        }
        if self
            .services
            .hint_actions
            .pending
            .as_ref()
            .is_some_and(|p| !self.live_request(p))
        {
            self.cancel_hint_request();
            self.paint_hint_detail();
        }
        let selected = self
            .services
            .hint_actions
            .browser
            .as_ref()
            .and_then(|b| b.selected);
        self.ui.viewport.active_inlay(selected);
        self.ui.peer.active_inlay(None);
    }

    pub(in crate::app::services::inlay) fn refresh_inlay_browser(&mut self) {
        let Some(b) = self.services.hint_actions.browser.as_ref() else {
            return;
        };
        if !b.current(self) {
            self.close_inlay_browser();
            return;
        }
        if b.selected.is_none() {
            let doc = b.doc;
            let cache = self.hint_cache(doc).unwrap();
            let ed = &self.editors[&doc];
            let cursor_page = ed.folds().line_of(ed.head) / PAGE * PAGE;
            if !cache
                .recent
                .iter()
                .any(|p| p.start == cursor_page && p.pending.is_some())
                && let Some(key) = cache.nearest(ed.head, false)
            {
                self.services
                    .hint_actions
                    .browser
                    .as_mut()
                    .unwrap()
                    .selected = Some(key);
                let _ = self.resolve_hint(doc, key, Intent::Inspect);
                self.render(false);
            }
        }
        self.paint_hint_detail();
    }

    pub(super) fn paint_hint_detail(&self) {
        let Some(b) = &self.services.hint_actions.browser else {
            return;
        };
        let Some(cache) = self.hint_cache(b.doc) else {
            return;
        };
        let ui = self.ui.hint_view;
        let Some(key) = b.selected else {
            let busy = cache.recent.iter().any(|p| p.pending.is_some());
            let failed = cache.recent.iter().any(|p| p.failed.is_some());
            set(ui.rows, vec![]);
            set(
                ui.detail,
                ui::HintDetail {
                    title: "Inlay hints".into(),
                    busy,
                    description: if busy {
                        "Loading hints…"
                    } else if failed {
                        "Hint request failed. Reopen to retry."
                    } else {
                        "No hints in the loaded lines."
                    }
                    .into(),
                    ..Default::default()
                },
            );
            return;
        };
        let Some(h) = cache.entry(key) else {
            return;
        };
        let Some(d) = self.tabs.current().filter(|d| d.id == b.doc) else {
            return;
        };
        let part = &h.parts[key.1];
        let rows = cache.rows(key);
        let index = rows.iter().position(|r| r.active).unwrap_or(0);
        let busy = self
            .services
            .hint_actions
            .pending
            .as_ref()
            .is_some_and(|p| p.key == key);
        let status = if busy {
            "Resolving…".into()
        } else if let Some(error) = &h.error {
            error.clone()
        } else if let Some(target) = &part.target {
            format!(
                "{} · {}:{}",
                relative(&self.root, &target.path),
                target.line,
                target.column
            )
        } else if let Some(cmd) = part.local_command() {
            format!("Editor · {cmd}")
        } else if h.editable() {
            let count = h.raw["textEdits"].as_array().unwrap().len();
            format!(
                "{count} {} · Ctrl+Enter",
                if count == 1 {
                    "text edit"
                } else {
                    "text edits"
                }
            )
        } else {
            format!(
                "{} · {}:{}",
                name(&self.services.tracked[&b.doc].path),
                h.line,
                h.column
            )
        };
        set(ui.rows, rows);
        set(
            ui.detail,
            ui::HintDetail {
                id: key.0,
                part: key.1,
                title: format!(
                    "{} · {}",
                    match h.kind {
                        1 => "Type",
                        2 => "Parameter",
                        _ => "Hint",
                    },
                    h.full_label()
                        .trim_matches(|c: char| c == ':' || c.is_whitespace())
                        .chars()
                        .take(180)
                        .collect::<String>()
                ),
                description: h.description(key.1),
                source: source_context(&d.text, h),
                status,
                can_open: part.actionable(),
                can_apply: h.editable(),
                busy,
            },
        );
        ui.scroll(&self.scope, index);
    }

    pub(super) fn jump_inlay(&mut self, key: Key) -> Result<(), String> {
        let doc = self.tabs.current().ok_or("No editor")?;
        let h = self.hint_entry(doc.id, key).ok_or("Hint changed")?;
        let target = h.location(doc.path.clone().ok_or("File closed")?);
        self.close_inlay_browser();
        self.navigate(target);
        Ok(())
    }

    pub(in crate::app) fn inlay_row(&mut self, key: Key, cmd: &str) -> Result<(), String> {
        let browser = self
            .services
            .hint_actions
            .browser
            .as_ref()
            .filter(|b| b.current(self))
            .ok_or("Hint list changed")?;
        let doc = browser.doc;
        if !self
            .ui
            .hint_view
            .rows
            .with_untracked(|rows| rows.iter().any(|r| (r.id, r.part) == key))
        {
            return Err("Hint row expired".into());
        }
        if cmd != "select" && browser.selected != Some(key) {
            return Err("Hint selection changed".into());
        }
        self.focus(Focus::Inlay);
        let intent = match cmd {
            "jump" => return self.jump_inlay(key),
            "apply" => Intent::Apply,
            "open" => Intent::Open,
            "select" => {
                self.services
                    .hint_actions
                    .browser
                    .as_mut()
                    .unwrap()
                    .selected = Some(key);
                Intent::Inspect
            }
            _ => return Err("Unknown hint action".into()),
        };
        self.resolve_hint(doc, key, intent)?;
        self.paint_hint_detail();
        self.render(false);
        Ok(())
    }

    pub(in crate::app) fn inlay_command(&mut self, cmd: &str) -> Result<(), String> {
        if cmd == "inlayClose" {
            self.close_inlay_browser();
            self.render(false);
            return Ok(());
        }
        if self.inlays_hidden {
            return Err("Enable inlay hints first".into());
        }
        let doc = self.tabs.active.ok_or("Open a file first")?;
        if self.diff_open() {
            return Err("Close the diff first".into());
        }
        if cmd == "inlayBrowse" {
            self.close_hierarchy();
            self.close_inlay_browser();
            self.hide_suggestions();
            if !self
                .services
                .session(doc)
                .is_some_and(|s| s.state == "Ready" && s.can_inlay)
            {
                return Err("No inlay hint provider ready for this file".into());
            }
            self.sync_inlays(false, true);
            self.services.hint_actions.browser = Some(Browser {
                doc,
                revision: self.tabs.current().unwrap().revision,
                right: self.panes.right,
                prior: self.ui.tools.panel_kind.get_untracked(),
                selected: None,
            });
            set(self.ui.tools.panel_kind, "inlay".into());
            self.suspend_terminal_panel();
            self.focus(Focus::Inlay);
            self.refresh_inlay_browser();
            self.render(false);
            return Ok(());
        }
        if self.services.hint_actions.browser.is_none() && matches!(cmd, "inlayApply" | "inlayOpen")
        {
            let head = self.editors[&doc].head;
            let key = self
                .hint_cache(doc)
                .and_then(|c| c.nearest(head, true))
                .ok_or("Place the caret at a hint, or press Ctrl+Shift+I")?;
            return self.inlay_gesture(key, if cmd == "inlayApply" { "apply" } else { "open" });
        }
        let rows = self.ui.hint_view.rows.get_untracked();
        let i = rows
            .iter()
            .position(|r| r.active)
            .ok_or("No hint selected")?;
        let (index, action) = match cmd {
            "inlayPrev" => ((i + rows.len() - 1) % rows.len(), "select"),
            "inlayNext" => ((i + 1) % rows.len(), "select"),
            "inlayFirst" => (0, "select"),
            "inlayLast" => (rows.len() - 1, "select"),
            "inlayJump" => (i, "jump"),
            "inlayOpen" => (i, "open"),
            "inlayApply" => (i, "apply"),
            _ => return Err("Unknown inlay command".into()),
        };
        self.inlay_row((rows[index].id, rows[index].part), action)
    }
}
