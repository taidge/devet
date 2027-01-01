//! A saved grid is display history only. Relaunches always use fresh profiles.
use super::*;
use devet_storage::terminal::{Layout, Place, Tab};

use crate::terminal::{launch::Split, profiles::detect};
use crate::terminal_style::{COLORS, TabStyle, saved_icon};
use devet_storage::terminal::{MAX_REPLAY, MAX_TABS};
use std::collections::{HashMap, VecDeque};
use std::io;

type Settings = serde_json::Map<String, serde_json::Value>;

fn scrollback(settings: &Settings) -> Option<usize> {
    if settings
        .get("terminal.integrated.enablePersistentSessions")
        .and_then(|s| s.as_bool())
        == Some(false)
        || settings
            .get("terminal.integrated.persistentSessionReviveProcess")
            .and_then(|s| s.as_str())
            == Some("never")
    {
        return None;
    }
    Some(
        settings
            .get("terminal.integrated.persistentSessionScrollback")
            .and_then(|s| s.as_u64())
            .unwrap_or(100)
            .min(10_000) as usize,
    )
}

pub(super) fn style(tab: &Tab) -> TabStyle {
    TabStyle {
        name: tab.name.as_deref().and_then(crate::terminal::clean_title),
        icon: tab.icon.as_deref().and_then(saved_icon),
        color: COLORS
            .iter()
            .copied()
            .find(|c| Some(*c) == tab.color.as_deref()),
    }
}

fn location(place: Place) -> profiles::Location {
    match place {
        Place::Panel => profiles::Location::Panel,
        Place::Left => profiles::Location::Editor,
        Place::Right => profiles::Location::SideEditor,
    }
}

impl Session {
    fn saved_tab(&self, lines: usize, byte_limit: usize) -> Tab {
        let (rows, cols, replay) = self.term.snapshot_replay(lines, byte_limit);
        Tab {
            id: self.id,
            place: match location::Group::of(self) {
                location::Group::Panel => Place::Panel,
                location::Group::Left => Place::Left,
                location::Group::Right => Place::Right,
            },
            cwd: self.split_directory(Split::Inherited),
            profile: self.profile.as_ref().map(|p| p.name.clone()),
            // Shell-supplied titles are transient and can contain command lines.
            name: self.style.name.clone(),
            color: self.style.color.map(String::from),
            icon: self.style.icon.clone(),
            fixed_cols: self.fixed_cols,
            rows,
            cols,
            replay,
        }
    }
}

/// Serialized IDs never become live IDs. Rebuild references only after the
/// launch decisions are finished, so declining one prompt leaves no stale pair.
pub(super) struct Revival {
    layout: Layout,
    pending: VecDeque<Tab>,
    ids: HashMap<u64, u64>,
    root: PathBuf,
    skipped: usize,
}

impl App {
    fn terminal_snapshot<'a>(&self, lines: usize, others: impl Iterator<Item = &'a App>) -> Layout {
        let panel = &self.bottom;
        let mut mru: Vec<_> = panel
            .locations
            .order()
            .rev()
            .filter(|id| {
                panel
                    .tabs
                    .iter()
                    .any(|t| t.id == *id && t.exit.is_none() && t.root == self.root)
            })
            .take(MAX_TABS)
            .collect();
        // On application exit, auxiliary sessions rejoin the workspace
        // as editor tabs. Preserve the main window's own selection, and
        // share the same byte/session limits across all windows.
        let extra: Vec<_> = others
            .flat_map(|app| {
                app.bottom
                    .locations
                    .order()
                    .rev()
                    .filter_map(move |id| app.bottom.tabs.iter().find(|t| t.id == id))
            })
            .filter(|tab| tab.exit.is_none() && tab.root == self.root)
            .take(MAX_TABS - mru.len())
            .collect();
        let total = mru.len() + extra.len();
        if total == 0 {
            return Layout::default();
        }
        mru.reverse();
        let shown = |side| panel.session_id(side).is_some_and(|id| mru.contains(&id));
        // Leave space for escaped line separators and SGR inside JSON.
        let byte_limit = MAX_REPLAY.min(2 * 1024 * 1024 / total);
        let tabs = panel
            .tabs
            .iter()
            .filter(|t| mru.contains(&t.id))
            .map(|t| t.saved_tab(lines, byte_limit))
            .collect();
        let pairs = panel
            .splits
            .iter()
            .copied()
            .filter(|[l, r]| mru.contains(l) && mru.contains(r))
            .collect();
        let mut layout = Layout {
            tabs,
            pairs,
            panel_open: self.terminal_panel_visible() && (shown(0) || shown(1)),
            left_open: shown(EDITOR_SIDE),
            right_open: shown(SIDE_EDITOR),
            focused: matches!(self.focus, Focus::Terminal | Focus::TermFind)
                && self.active_terminal_visible()
                && panel.current().is_some_and(|t| Some(&t.id) == mru.last()),
            mru,
        };
        let standalone = layout.tabs.is_empty();
        let mut next = layout
            .mru
            .iter()
            .copied()
            .chain(extra.iter().map(|t| t.id))
            .max()
            .unwrap_or_default();
        for session in extra {
            let mut saved = session.saved_tab(lines, byte_limit);
            // Window-local generation IDs can coincide.
            next += 1;
            saved.id = next;
            if standalone {
                layout.left_open |= saved.place == Place::Left;
                layout.right_open |= saved.place == Place::Right;
            }
            layout.mru.insert(0, next);
            layout.tabs.push(saved);
        }
        layout
    }

    /// Only shutdown and workspace changes write the grid. Ordinary saves of
    /// editor preferences never snapshot live terminal contents.
    pub(in crate::app) fn persist_terminals(&self) -> io::Result<()> {
        self.persist_terminal_windows(std::iter::empty())
    }

    pub(in crate::app) fn persist_terminal_windows<'a>(
        &self,
        others: impl Iterator<Item = &'a App>,
    ) -> io::Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let settings = devet_config::settings::load(&self.root).map_err(io::Error::other)?;
        let Some(lines) = scrollback(&settings) else {
            return store.clear_terminals(&self.root);
        };
        if self.bottom.revival.is_some() {
            return Ok(());
        }
        let layout = self.terminal_snapshot(lines, others);
        if layout.tabs.is_empty() {
            if self.bottom.preserve_saved {
                return Ok(());
            }
            store.clear_terminals(&self.root)
        } else {
            store.save_terminals(&self.root, &layout)
        }
    }

    pub(in crate::app) fn save_terminal_state(&self) {
        if let Err(error) = self.persist_terminals() {
            eprintln!("Could not save terminal history: {error}");
        }
    }

    pub(in crate::app) fn revive_terminals(&mut self) -> Result<(), String> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let settings = devet_config::settings::load(&self.root)?;
        if scrollback(&settings).is_none() {
            return store.clear_terminals(&self.root).map_err(|e| e.to_string());
        }
        if self.review.is_some()
            || self.bottom.revival.is_some()
            || self.bottom.tabs.iter().any(|tab| tab.root == self.root)
        {
            return Ok(());
        }
        let Some(mut layout) = store.load_terminals(&self.root) else {
            return Ok(());
        };
        if layout.tabs.is_empty() {
            return Ok(());
        }
        self.bottom.serial = self
            .bottom
            .serial
            .max(layout.tabs.iter().map(|t| t.id).max().unwrap());
        self.bottom.revival = Some(Revival {
            pending: std::mem::take(&mut layout.tabs).into(),
            layout,
            root: self.root.clone(),
            ids: HashMap::new(),
            skipped: 0,
        });
        self.continue_revival()
    }

    fn continue_revival(&mut self) -> Result<(), String> {
        while let Some(tab) = self
            .bottom
            .revival
            .as_mut()
            .and_then(|r| r.pending.pop_front())
        {
            if let Err(error) = self.restore_tab(tab) {
                self.finish_revival();
                return Err(error);
            }
            if self.review.is_some() {
                return Ok(());
            }
        }
        self.finish_revival();
        Ok(())
    }

    fn restore_tab(&mut self, mut tab: Tab) -> Result<(), String> {
        let settings = devet_config::settings::load(&self.root)?;
        if scrollback(&settings).is_none() {
            return Err("Terminal persistence was disabled.".into());
        }
        tab.cwd =
            links::workspace_directory(&self.root, &tab.cwd).unwrap_or_else(|| self.root.clone());
        let profile = if let Some(name) = &tab.profile {
            let Some(profile) = detect(&settings)
                .profiles
                .into_iter()
                .find(|p| &p.name == name)
            else {
                self.bottom.revival.as_mut().unwrap().skipped += 1;
                return Ok(());
            };
            Some(profile)
        } else {
            self.default_terminal_profile()?
        };
        if let Some(profile) = profile {
            self.request_profile_for(
                profile,
                false,
                location(tab.place),
                profiles::Origin::Restore(Box::new(tab)),
            )
        } else {
            self.start_revived_terminal(tab, None)
        }
    }

    pub(super) fn start_revived_terminal(
        &mut self,
        mut tab: Tab,
        launch: Option<profiles::Approved>,
    ) -> Result<(), String> {
        if self
            .bottom
            .revival
            .as_ref()
            .is_none_or(|r| r.root != self.root)
            || scrollback(&devet_config::settings::load(&self.root)?).is_none()
            || links::workspace_directory(&self.root, &tab.cwd).as_ref() != Some(&tab.cwd)
        {
            return Err("Workspace or terminal restore settings changed.".into());
        }
        self.start_term(
            false,
            false,
            launch,
            location(tab.place),
            Some(&mut tab),
            None,
        )?;
        let id = self.bottom.current().unwrap().id;
        self.bottom.revival.as_mut().unwrap().ids.insert(tab.id, id);
        Ok(())
    }

    pub(in crate::app) fn finish_terminal_revival_review(
        &mut self,
        plan: ProfileLaunch,
        approve: bool,
    ) -> Result<(), String> {
        if approve {
            if let Err(error) = self.launch_terminal_profile(plan) {
                self.finish_revival();
                return Err(error);
            }
        } else if let Some(revival) = &mut self.bottom.revival {
            revival.skipped += 1;
        }
        self.continue_revival()
    }

    fn finish_revival(&mut self) {
        let panel = &mut self.bottom;
        let Some(Revival {
            layout,
            ids,
            skipped,
            root,
            ..
        }) = panel.revival.take()
        else {
            return;
        };
        if root != self.root {
            return;
        }
        if !ids.is_empty() {
            let before = panel.visible_ids();
            for [l, r] in layout.pairs {
                if let (Some(&left), Some(&right)) = (ids.get(&l), ids.get(&r)) {
                    panel.splits.push([left, right]);
                }
            }
            for old in &layout.mru {
                if let Some(&id) = ids.get(old)
                    && let Some(tab) = panel.tabs.iter().find(|t| t.id == id)
                {
                    let group = location::Group::of(tab);
                    panel.locations.focus(id, group);
                    match group {
                        location::Group::Panel => panel.panel_open = layout.panel_open,
                        location::Group::Left => panel.editor_open = layout.left_open,
                        location::Group::Right => panel.side_editor_open = layout.right_open,
                    }
                }
            }
            let latest = panel.last_terminal_index();
            if let Some(index) = latest
                .filter(|&i| (0..TERM_SIDES).any(|s| panel.visible(s) == Some(i)))
                .or_else(|| panel.preferred_editor_index())
                .or_else(|| panel.panel_index())
                .or(latest)
            {
                panel.active = index;
            }
            panel.reconcile_slots(before);
            panel.measured.fill(None);
            let previous = self.ui.tools.panel_kind.get_untracked();
            if panel.panel_open || previous.is_empty() || previous == "terminal" {
                let visible = panel.panel_open || panel.preferred_editor_index().is_some();
                set(
                    self.ui.tools.panel_kind,
                    if visible {
                        "terminal".to_owned()
                    } else {
                        String::new()
                    },
                );
            }
            self.terminal_tabs();
            self.sync_term_find();
            self.term_bounds();
            self.term_frame();
            self.focus(if layout.focused && self.active_terminal_visible() {
                Focus::Terminal
            } else {
                Focus::Code
            });
            self.render(false);
        }
        if skipped > 0 {
            self.status(format!(
                "Restored {} terminals, skipped {skipped}",
                ids.len()
            ));
        }
    }
}
