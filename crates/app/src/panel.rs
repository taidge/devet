//! Each session owns its PTY. Pairs refer to stable generation IDs so switching
//! tabs preserves split groups and delayed worker messages cannot be redirected.
use super::*;
use crate::terminal_metrics::{Metrics, Wheel};
#[path = "terminal_auto_replies.rs"]
mod auto_replies;
pub(super) use auto_replies::Plan as ReplyPlan;
#[path = "terminal_appearance.rs"]
mod appearance;
#[cfg(test)]
#[path = "terminal_appearance_tests.rs"]
mod appearance_tests;
#[cfg(test)]
#[path = "terminal_auto_replies_tests.rs"]
mod auto_replies_tests;
#[path = "terminal_bell.rs"]
mod bell;
#[cfg(test)]
#[path = "terminal_bell_tests.rs"]
mod bell_tests;
#[cfg(test)]
#[path = "terminal_coexist_tests.rs"]
mod coexist_tests;

// A session keeps the same physical grid when focus crosses locations.
pub(super) const EDITOR_SIDE: usize = 2;
pub(super) const SIDE_EDITOR: usize = 3;
pub(super) const TERM_SIDES: usize = 4;
#[cfg(test)]
#[path = "terminal_colors_tests.rs"]
mod colors_tests;
#[path = "terminal_command_actions.rs"]
mod command_actions;
#[cfg(test)]
#[path = "terminal_notification_tests.rs"]
mod notification_tests;
#[path = "terminal_notifications.rs"]
mod notifications;
#[cfg(test)]
#[path = "terminal_overlay_tests.rs"]
mod overlay_tests;
#[path = "terminal_persistence.rs"]
mod persistence;
#[cfg(test)]
#[path = "terminal_persistence_tests.rs"]
mod persistence_tests;
#[path = "terminal_quick_fix.rs"]
mod quick_fix;
#[cfg(test)]
#[path = "terminal_side_tests.rs"]
mod side_tests;
#[path = "terminal_signal_output.rs"]
mod signal_output;
#[cfg(test)]
#[path = "terminal_signal_tests.rs"]
mod signal_tests;
#[cfg(test)]
#[path = "terminal_theme_tests.rs"]
mod theme_tests;
#[path = "terminal_timer.rs"]
mod timer;
#[cfg(test)]
#[path = "terminal_tools_tests.rs"]
mod tools_tests;
pub(super) use quick_fix::FixReview;
#[cfg(test)]
#[path = "terminal_command_actions_tests.rs"]
mod command_actions_tests;
#[path = "terminal_cursor.rs"]
mod cursor;
#[cfg(test)]
#[path = "terminal_cursor_tests.rs"]
mod cursor_tests;
#[cfg(test)]
#[path = "terminal_cwd_tests.rs"]
mod cwd_tests;
#[path = "terminal_decorations.rs"]
mod decorations;
#[cfg(test)]
#[path = "terminal_decorations_tests.rs"]
mod decorations_tests;
#[path = "terminal_editor.rs"]
mod editor;
#[cfg(test)]
#[path = "terminal_editor_tests.rs"]
mod editor_tests;
#[path = "terminal_execute.rs"]
mod execute;
#[cfg(test)]
#[path = "terminal_execute_tests.rs"]
mod execute_tests;
#[cfg(test)]
#[path = "terminal_exit_scroll_tests.rs"]
mod exit_scroll_tests;
#[cfg(test)]
#[path = "terminal_font_tests.rs"]
mod font_tests;
#[path = "terminal_guidance.rs"]
mod guidance;
#[cfg(test)]
#[path = "terminal_guidance_tests.rs"]
mod guidance_tests;
#[path = "terminal_labels.rs"]
mod labels;
#[cfg(test)]
#[path = "terminal_launch_tests.rs"]
mod launch_tests;
#[path = "terminal_location.rs"]
mod location;
#[path = "terminal_picks.rs"]
mod picks;
#[cfg(test)]
#[path = "terminal_powerline_tests.rs"]
mod powerline_tests;
#[path = "terminal_quick.rs"]
mod quick;
#[cfg(test)]
#[path = "terminal_quick_fix_tests.rs"]
mod quick_fix_tests;
#[cfg(test)]
#[path = "terminal_quick_tests.rs"]
mod quick_tests;
#[cfg(test)]
#[path = "terminal_rendition_tests.rs"]
mod rendition_tests;
#[path = "terminal_scroll.rs"]
mod scroll;
#[cfg(test)]
#[path = "terminal_scroll_tests.rs"]
mod scroll_tests;
#[path = "terminal_scrollback.rs"]
mod scrollback;
#[cfg(test)]
#[path = "terminal_scrollback_tests.rs"]
mod scrollback_tests;
#[path = "terminal_send.rs"]
mod send;
#[path = "terminal_slider.rs"]
mod slider;
#[cfg(test)]
#[path = "terminal_slider_tests.rs"]
mod slider_tests;
#[cfg(test)]
#[path = "terminal_spacing_tests.rs"]
mod spacing_tests;
#[path = "terminal_sticky.rs"]
mod sticky;
#[cfg(test)]
#[path = "terminal_sticky_tests.rs"]
mod sticky_tests;
#[path = "terminal_suggest.rs"]
mod suggest;
#[cfg(test)]
#[path = "terminal_suggest_tests.rs"]
mod suggest_tests;
#[path = "terminal_width.rs"]
mod width;
#[cfg(test)]
#[path = "terminal_width_tests.rs"]
mod width_tests;
#[path = "terminal_zoom.rs"]
mod zoom;
#[cfg(test)]
#[path = "terminal_zoom_tests.rs"]
mod zoom_tests;
use crate::terminal::{Event, Terminal};
use crate::terminal::{mouse::Modifiers, selection::Kind};
use std::time::{Duration, Instant};
#[path = "terminal_copy.rs"]
mod copy;
#[cfg(test)]
#[path = "terminal_copy_tests.rs"]
mod copy_tests;
#[cfg(test)]
#[path = "terminal_file_history_tests.rs"]
mod file_history_tests;
#[path = "terminal_find.rs"]
mod find;
#[cfg(test)]
#[path = "terminal_foreground_tests.rs"]
mod foreground_tests;
#[path = "terminal_history.rs"]
mod history;
#[cfg(test)]
#[path = "terminal_history_tests.rs"]
mod history_tests;
#[cfg(test)]
#[path = "terminal_link_tests.rs"]
mod link_tests;
#[path = "terminal_links.rs"]
mod links;
#[path = "terminal_menu.rs"]
mod menu;
#[path = "terminal_mouse.rs"]
mod mouse;
#[path = "terminal_paste.rs"]
mod paste;
#[path = "terminal_profiles.rs"]
mod profiles;
pub(super) use profiles::Launch as ProfileLaunch;
#[cfg(test)]
#[path = "terminal_profiles_tests.rs"]
mod profiles_tests;
#[path = "terminal_recent.rs"]
mod recent;
#[cfg(test)]
#[path = "terminal_recent_tests.rs"]
mod recent_tests;
pub(super) use paste::PastePlan;
#[cfg(test)]
#[path = "terminal_paste_tests.rs"]
mod paste_tests;
pub(super) use find::SearchDone;
pub(super) use links::TerminalReview;
pub(super) use mouse::MouseCapture;
#[cfg(test)]
#[path = "terminal_selection_tests.rs"]
pub(super) mod selection_tests;

#[path = "terminal_resources.rs"]
mod resources;
#[cfg(test)]
#[path = "terminal_resources_tests.rs"]
mod resources_tests;
#[path = "terminal_transfer.rs"]
mod transfer;
#[cfg(test)]
#[path = "terminal_window_tests.rs"]
mod window_tests;

struct Session {
    events: transfer::Events,
    in_editor: bool,
    // Assigned once per editor placement. Panel splits continue to use pairs.
    side_editor: bool,
    cursor_initialized: std::cell::Cell<bool>,
    decorations: crate::terminal::decorations::Settings,
    fixes: quick_fix::Cache,
    notices: crate::terminal::osc99::Osc99,
    guidance: std::cell::RefCell<crate::terminal::guidance::State>,
    fixed_cols: Option<u16>,
    scroll_x: std::cell::Cell<f64>,
    pending_run: Option<execute::Pending>,
    awaiting_powershell: bool,
    launch_dir: PathBuf,
    split_cwd: crate::terminal::launch::Split,
    profile: Option<crate::terminal::profiles::Profile>,
    directory: crate::terminal::Directory,
    style: crate::terminal_style::TabStyle,
    mouse: mouse::Pointer,
    zoom_remainder: f64,
    find: find::Finder,
    navigation: crate::terminal::marks::Navigation,
    flash: Option<usize>,
    flash_token: u64,
    id: u64,
    root: PathBuf,
    title: String,
    foreground: crate::terminal::Foreground,
    dynamic_title: Option<String>,
    exit: Option<String>,
    unread: bool,
    bell_since: Option<Instant>,
    announcement_since: Option<Instant>,
    term: Terminal,
}

#[derive(Default)]
pub(super) struct Panel {
    decorations: decorations::State,
    command_actions: command_actions::State,
    fixes: quick_fix::State,
    notices: notifications::State,
    colors: crate::terminal::colors::Settings,
    themes: crate::terminal::theme::Themes,
    guidance: guidance::State,
    bell: bell::State,
    signal_output: signal_output::Output,
    timer: timer::Timer,
    cursor: cursor::State,
    slider: slider::State,
    quick: quick::State,
    send: send::State,
    profiles: profiles::State,
    revival: Option<persistence::Revival>,
    pub(super) preserve_saved: bool,
    suggest: suggest::State,
    sticky: sticky::Settings,
    recent: recent::State,
    labels: labels::Settings,
    appearance: Option<appearance::Picker>,
    appearance_serial: u64,
    pub(super) metrics: Metrics,
    wheel: mouse::WheelSettings,
    smooth_scrolling: bool,
    zoom: zoom::Zoom,
    #[cfg(test)]
    pub(super) clipboard_sink: Option<Box<dyn FnMut(String, Option<String>) -> Result<(), String>>>,
    pub(super) paste_never: bool,
    history: Option<history::Picker>,
    history_serial: u64,
    menu_serial: u64,
    hot_link: Option<links::HotLink>,
    pub(super) bounds: [Rect; TERM_SIDES],
    measured: [Option<(u64, bool)>; TERM_SIDES],
    panel_open: bool,
    editor_open: bool,
    side_editor_open: bool,
    tabs: Vec<Session>,
    active: usize,
    locations: location::Recent,
    serial: u64,
    splits: Vec<[u64; 2]>,
    selection: Option<ui::TerminalSelection>,
    // Only an unfinished pointer gesture can trigger copy-on-selection.
    selection_owner: Option<u64>,
    clipboard: Option<arboard::Clipboard>,
    edge: Option<Arc<()>>,
    pointer: (f64, f64),
    closing: Vec<mpsc::Receiver<()>>,
}

impl Panel {
    fn current(&self) -> Option<&Session> {
        self.tabs.get(self.active)
    }
    fn pair(&self) -> Option<[u64; 2]> {
        let id = self.current().filter(|tab| !tab.in_editor)?.id;
        self.splits.iter().find(|pair| pair.contains(&id)).copied()
    }
    pub(super) fn panel_index(&self) -> Option<usize> {
        self.panel_open
            .then(|| self.recent_index(location::Group::Panel))
            .flatten()
    }
    pub(super) fn editor_index(&self) -> Option<usize> {
        self.editor_open
            .then(|| self.recent_index(location::Group::Left))
            .flatten()
    }
    pub(super) fn side_editor_index(&self) -> Option<usize> {
        self.side_editor_open
            .then(|| self.recent_index(location::Group::Right))
            .flatten()
    }
    pub(super) fn preferred_editor_index(&self) -> Option<usize> {
        let group = self
            .locations
            .preferred_editor(self.editor_open, self.side_editor_open)?;
        self.recent_index(group)
    }
    pub(super) fn panel_pair(&self) -> Option<[u64; 2]> {
        let id = self.tabs[self.panel_index()?].id;
        self.splits.iter().find(|pair| pair.contains(&id)).copied()
    }
    pub(super) fn split(&self) -> bool {
        self.pair().is_some()
    }
    pub(super) fn side(&self) -> usize {
        if let Some(tab) = self.current().filter(|tab| tab.in_editor) {
            if tab.side_editor {
                SIDE_EDITOR
            } else {
                EDITOR_SIDE
            }
        } else {
            usize::from(
                self.pair()
                    .is_some_and(|pair| pair[1] == self.tabs[self.active].id),
            )
        }
    }
    fn visible(&self, side: usize) -> Option<usize> {
        match side {
            EDITOR_SIDE => self.editor_index(),
            SIDE_EDITOR => self.side_editor_index(),
            0 | 1 => match self.panel_pair() {
                Some(pair) => self.tabs.iter().position(|tab| tab.id == pair[side]),
                None if side == 0 => self.panel_index(),
                None => None,
            },
            _ => None,
        }
    }
    fn over_sibling(&self, (x, y): (f64, f64), panel_visible: bool) -> bool {
        self.bounds.iter().enumerate().any(|(side, r)| {
            x >= r.x
                && x < r.x + r.width
                && y >= r.y
                && y < r.y + r.height
                && (side >= EDITOR_SIDE || panel_visible)
                && self.visible(side).is_some_and(|index| index != self.active)
        })
    }
    pub(super) fn term(&self) -> Option<&Terminal> {
        self.current().map(|t| &t.term)
    }
    pub(super) fn at(&self, side: usize) -> Option<&Terminal> {
        Some(&self.tabs[self.visible(side)?].term)
    }
    pub(super) fn session_id(&self, side: usize) -> Option<u64> {
        Some(self.tabs[self.visible(side)?].id)
    }
    pub(super) fn selecting(&self) -> bool {
        self.selection.is_some()
    }
    pub(super) fn has_selection(&self) -> bool {
        self.selection.as_ref().is_some_and(|s| !s.empty())
    }
    pub(super) fn clipboard(&mut self) -> Result<&mut arboard::Clipboard, String> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
        }
        Ok(self.clipboard.as_mut().unwrap())
    }
    fn resize(&self, side: usize) {
        let mut r = self.bounds[side];
        if r.height > 0.
            && let Some(index) = self.visible(side)
        {
            let tab = &self.tabs[index];
            if tab.fixed_cols.is_some() {
                r.height -= width::RESERVED;
            }
            let (rows, cols) = self.metrics.grid(r);
            tab.term.resize(rows, tab.fixed_cols.unwrap_or(cols));
        }
    }
    fn reset_gesture(&mut self) {
        self.slider.cancel();
        self.edge = None;
        self.selection_owner = None;
        self.selection = None;
        self.hot_link = None;
    }
    fn visible_ids(&self) -> [Option<u64>; TERM_SIDES] {
        std::array::from_fn(|side| self.session_id(side))
    }
    fn reconcile_slots(&mut self, before: [Option<u64>; TERM_SIDES]) {
        let after = self.visible_ids();
        let split_changed = before[1].is_some() != after[1].is_some();
        let side_changed = before[SIDE_EDITOR].is_some() != after[SIDE_EDITOR].is_some();
        for (side, old) in before.into_iter().enumerate() {
            let layout_changed = match side {
                0 | 1 => split_changed,
                EDITOR_SIDE => side_changed,
                _ => false,
            };
            if old == after[side] && !layout_changed {
                continue;
            }
            self.measured[side] = None;
            if let Some(id) = old
                && let Some(tab) = self.tabs.iter().find(|tab| tab.id == id)
            {
                tab.term.cancel_smooth_scroll();
            }
            if let Some(index) = self.visible(side) {
                self.tabs[index].unread = false;
                // A tab switch can reuse the same slot's geometry. Opening
                // a surface or changing split layout needs a fresh measure.
                if old.is_some() && !layout_changed {
                    self.resize(side);
                }
            }
        }
    }
    fn select(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let (id, group) = (tab.id, location::Group::of(tab));
        let before = self.visible_ids();
        self.reset_gesture();
        self.active = index;
        self.locations.focus(id, group);
        self.open_group(group);
        self.tabs[index].unread = false;
        self.reconcile_slots(before);
    }
    fn retire(&mut self, session: Session) {
        // Restart has already replaced the tab and any split membership.
        // Keep the same slot selected throughout the generation change so
        // an unrelated MRU tab is never briefly treated as visible.
        if let Some(id) = self.current().map(|tab| tab.id) {
            self.locations.replace(session.id, id);
        }
        self.release_session(session);
    }
    fn release_session(&mut self, session: Session) {
        self.forget_session(session.id);
        self.close_detached(session);
    }
    fn forget_session(&mut self, retired: u64) {
        for slot in &mut self.measured {
            if slot.is_some_and(|(id, _)| id == retired) {
                *slot = None;
            }
        }
        self.signal_output.cancel(Some(retired));
        self.notices.forget(retired);
        self.locations.forget(retired);
    }
    fn close_detached(&mut self, session: Session) {
        self.closing
            .retain(|done| matches!(done.try_recv(), Err(mpsc::TryRecvError::Empty)));
        self.closing.push(session.term.close());
    }
    fn unpair(&mut self) -> Option<u64> {
        let pair = self.pair()?;
        self.invalidate_panel_layout();
        let peer = pair[1 - self.side()];
        self.splits.retain(|p| *p != pair);
        Some(peer)
    }
    fn invalidate_panel_layout(&mut self) {
        self.measured[..EDITOR_SIDE].fill(None);
        for side in 0..EDITOR_SIDE {
            if let Some(term) = self.at(side) {
                term.cancel_smooth_scroll();
            }
        }
    }
    fn cancel_visible_scroll(&self) {
        self.slider.cancel();
        for side in 0..TERM_SIDES {
            if let Some(term) = self.at(side) {
                term.cancel_smooth_scroll();
            }
        }
    }
    fn close_all(&mut self) {
        self.revival = None;
        self.signal_output.cancel(None);
        self.notices.clear();
        self.slider.cancel();
        self.edge = None;
        self.selection_owner = None;
        self.splits.clear();
        self.locations = Default::default();
        self.panel_open = false;
        self.editor_open = false;
        self.side_editor_open = false;
        self.measured.fill(None);
        self.hot_link = None;
        self.selection = None;
        for tab in self.tabs.drain(..) {
            self.closing.push(tab.term.close());
        }
        self.active = 0;
        let deadline = Instant::now() + Duration::from_secs(3);
        for done in self.closing.drain(..) {
            let _ = done.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.close_all();
    }
}

impl App {
    // Panel::visible remembers the selected grids even under another bottom
    // tool. Input, output painting and delayed callbacks need actual visibility.
    pub(super) fn visible_terminal_index(&self, side: usize) -> Option<usize> {
        if side < EDITOR_SIDE && !self.terminal_panel_visible() {
            return None;
        }
        self.bottom.visible(side)
    }

    pub(super) fn terminal_panel_visible(&self) -> bool {
        self.bottom.panel_open && self.ui.tools.panel_kind.with_untracked(|k| k == "terminal")
    }

    pub(super) fn active_terminal_visible(&self) -> bool {
        self.visible_terminal_index(self.bottom.side()) == Some(self.bottom.active)
    }

    pub(super) fn any_terminal_visible(&self) -> bool {
        self.terminal_panel_visible() || self.bottom.preferred_editor_index().is_some()
    }

    fn terminal_index_visible(&self, index: usize) -> bool {
        (0..TERM_SIDES).any(|side| self.visible_terminal_index(side) == Some(index))
    }

    // A different bottom tool has taken the panel. Keep the old grid and
    // group choice for re-entry, but retire any interaction using its geometry.
    pub(super) fn suspend_terminal_panel(&mut self) {
        if self.terminal_panel_visible() || self.bottom.tabs.is_empty() {
            return;
        }
        self.bottom.invalidate_panel_layout();
        self.end_terminal_slider_drag();
        self.close_terminal_menu();
        self.clear_terminal_hint();
        self.hide_term_suggest();
        if self.bottom.side() < EDITOR_SIDE {
            self.bottom.reset_gesture();
            if let Some(index) = self.bottom.preferred_editor_index() {
                self.bottom.select_fallback(index);
            }
        }
        self.terminal_tabs();
        self.sync_term_find();
        self.term_bounds();
        self.term_frame();
    }

    pub(super) fn open_inspector(&mut self) {
        set(self.ui.tools.panel_kind, "inspect".into());
        self.suspend_terminal_panel();
        self.focus(if self.diff_open() {
            Focus::Diff
        } else {
            Focus::Code
        });
        self.render(false);
    }
    pub(super) fn close_inspector(&mut self) {
        if self.ui.tools.panel_kind.get_untracked() == "inspect" {
            set(self.ui.tools.panel_kind, String::new());
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
            self.render(false);
        }
    }
    pub(super) fn term_bounds(&self) {
        for (side, pane) in self.ui.tools.panes.into_iter().enumerate() {
            let Some(id) = self
                .visible_terminal_index(side)
                .map(|index| self.bottom.tabs[index].id)
            else {
                continue;
            };
            let editor = side >= EDITOR_SIDE;
            let Some(node) = pane.grid.get_untracked() else {
                continue;
            };
            let bus = self.bus.clone();
            let _ = self.scope.request(Query::Bounds(node), move |v| {
                if let Ok(QueryValue::Bounds(r)) = v
                    && r.height > 0.
                    && r.width > 0.
                {
                    bus.post(Message::TermBounds(side, id, editor, r));
                }
            });
        }
    }

    pub(super) fn term_resize(&mut self, side: usize, r: Rect) {
        let Some(id) = self
            .visible_terminal_index(side)
            .map(|index| self.bottom.tabs[index].id)
        else {
            return;
        };
        let owner = Some((id, side >= EDITOR_SIDE));
        if self.bottom.bounds[side] == r && self.bottom.measured[side] == owner {
            return;
        }
        self.end_terminal_slider_drag();
        self.bottom.measured[side] = owner;
        self.clear_terminal_hint();
        if self.bottom.side() == side {
            self.hide_term_suggest();
            self.clear_term_selection();
        }
        self.bottom.bounds[side] = r;
        self.bottom.resize(side);
        if self
            .bottom
            .visible(side)
            .is_some_and(|i| self.bottom.tabs[i].exit.is_some())
        {
            self.schedule_terminal_timeout();
        }
        // The hint fits the visible area even if the PTY size is fixed.
        self.term_frame();
    }

    pub(super) fn start_term_selection(
        &mut self,
        side: usize,
        pointer: (f64, f64),
        clicks: u8,
        mods: Modifiers,
    ) {
        self.close_terminal_menu();
        self.hover_terminal_link(None);
        let Some(index) = self.visible_terminal_index(side) else {
            return;
        };
        let tab = &self.bottom.tabs[index];
        self.stop_term_scroll(tab);
        let state = tab.term.mouse_state();
        let reporting = tab.exit.is_none() && state.reporting() && state.offset == 0;
        // A forced local selection in a mouse-aware program always starts
        // fresh. In an ordinary shell Shift extends the original snapshot.
        if clicks == 1
            && mods.shift
            && !mods.alt
            && !reporting
            && self.bottom.active == index
            && self.bottom.has_selection()
        {
            self.bottom.selection_owner = Some(tab.id);
            self.extend_term_selection(pointer);
            self.focus(Focus::Terminal);
            return;
        }
        let kind = match clicks {
            2 => Kind::Semantic,
            3.. => Kind::Lines,
            _ if mods.alt && mods.shift => Kind::Block,
            _ => Kind::Simple,
        };
        let activate = index != self.bottom.active || self.focus != Focus::Terminal;
        if activate {
            self.bottom.select(index);
            self.sync_term_find();
        }
        self.bottom.edge = None;
        let tab = &self.bottom.tabs[index];
        self.bottom.selection_owner = Some(tab.id);
        self.bottom.pointer = pointer;
        let mut buffer = tab.term.source().capture();
        let font = self.ui.tools.panes[side].font();
        buffer.set_html_font(font.families, font.normal, font.bold);
        let bounds = self.bottom.grid_bounds(side);
        self.bottom.selection = Some(ui::TerminalSelection::with_metrics(
            buffer,
            bounds,
            pointer,
            kind,
            self.bottom.metrics,
        ));
        if activate {
            self.terminal_tabs();
            self.focus(Focus::Terminal);
            self.render(false);
        } else {
            self.term_frame();
        }
    }
    pub(super) fn extend_term_selection(&mut self, pointer: (f64, f64)) {
        // Local selection keeps its last endpoint when the sibling receives
        // a move or release. A TUI capture has separate edge-clamped rules.
        if self
            .bottom
            .over_sibling(pointer, self.terminal_panel_visible())
        {
            self.bottom.edge = None;
            return;
        }
        if let Some(s) = &mut self.bottom.selection {
            s.extend(pointer);
            self.bottom.pointer = pointer;
            if s.edge(pointer.1) == 0 {
                self.bottom.edge = None;
            } else if self.bottom.edge.is_none() {
                // Only one timer lives for a drag outside the grid. Dropping
                // its owner also invalidates queued ticks after a pane switch.
                let owner = Arc::new(());
                let token = Arc::downgrade(&owner);
                self.bottom.edge = Some(owner);
                let bus = self.bus.clone();
                thread::spawn(move || {
                    loop {
                        thread::sleep(Duration::from_millis(68));
                        if token.strong_count() == 0 {
                            break;
                        }
                        bus.post(Message::TermDrag(token.clone()));
                    }
                });
            }
            self.term_frame();
        }
    }
    pub(super) fn scroll_term_selection(&mut self, delta: isize, pointer: (f64, f64)) -> bool {
        let pointer = if self
            .bottom
            .over_sibling(pointer, self.terminal_panel_visible())
        {
            self.bottom.pointer
        } else {
            pointer
        };
        let Some(sel) = self.bottom.selection.as_mut() else {
            return false;
        };
        sel.scroll(delta, pointer);
        self.term_frame();
        true
    }
    pub(super) fn term_drag_tick(&mut self, token: std::sync::Weak<()>) {
        if token.strong_count() == 0 {
            return;
        }
        let pointer = self.bottom.pointer;
        if let Some(sel) = self.bottom.selection.as_mut()
            && sel.scroll(sel.edge(pointer.1), pointer)
        {
            self.term_frame();
        } else {
            self.bottom.edge = None;
        }
    }
    pub(super) fn finish_term_selection(&mut self) {
        self.bottom.selection_owner = None;
        self.bottom.edge = None;
        if self
            .bottom
            .selection
            .as_ref()
            .is_some_and(ui::TerminalSelection::empty)
        {
            self.clear_term_selection();
        } else if self.bottom.selection.is_some() {
            if let (Some(term), Some(sel)) = (self.bottom.term(), self.bottom.selection.as_ref()) {
                term.reveal(sel.frame.top, sel.frame.revision);
            }
            self.status("Selection paused · Ctrl+Shift+C to copy · Esc to resume");
        }
    }
    pub(super) fn clear_term_selection(&mut self) -> bool {
        self.bottom.selection_owner = None;
        self.bottom.edge = None;
        if self.bottom.selection.take().is_some() {
            self.term_frame();
            self.status("Ready");
            true
        } else {
            false
        }
    }
    pub(super) fn term_selected_text(&mut self) -> Option<String> {
        self.bottom
            .selection
            .as_mut()
            .filter(|s| !s.empty())
            .map(ui::TerminalSelection::text)
    }
    pub(super) fn term_selection_command(&mut self, cmd: &str) -> Result<(), String> {
        self.close_terminal_menu();
        if cmd == "termClearSelection" {
            self.clear_term_selection();
            if self.active_terminal_visible() {
                self.focus(Focus::Terminal);
            }
            return Ok(());
        }
        if self.bottom.term().is_none() {
            return Err("No active terminal".into());
        }
        if !self.active_terminal_visible() {
            if cmd != "termSelectAll" {
                return Err("No visible terminal selection".into());
            }
            self.panel_command("showTerminal")?;
        }
        self.hover_terminal_link(None);
        self.bottom.edge = None;
        self.focus(Focus::Terminal);
        if cmd == "termSelectAll" {
            self.stop_term_scroll(self.bottom.current().unwrap());
            if let Some(selection) = self.bottom.selection.as_mut() {
                selection.select_all();
            } else {
                let mut buffer = self.bottom.term().unwrap().source().capture();
                let font = self.ui.tools.panes[self.bottom.side()].font();
                buffer.set_html_font(font.families, font.normal, font.bold);
                let bounds = self.bottom.grid_bounds(self.bottom.side());
                let mut selection = ui::TerminalSelection::with_metrics(
                    buffer,
                    bounds,
                    (bounds.x, bounds.y),
                    Kind::Simple,
                    self.bottom.metrics,
                );
                selection.select_all();
                self.bottom.selection = Some(selection);
            }
            self.term_frame();
            self.finish_term_selection();
            return Ok(());
        }
        if cmd == "termCopySelectionAsHtml" {
            let html = self
                .bottom
                .selection
                .as_ref()
                .ok_or("Select terminal text to copy")?
                .html()
                .map_err(|error| format!("{error}. Use Copy for plain text."))?;
            self.copy_term_selection(false, |panel, text| panel.write_clipboard(text, Some(html)))?;
            self.status("Terminal selection copied as HTML and plain text · Esc to resume");
            return Ok(());
        }
        self.copy_term_selection(cmd == "termCopyAndClear", |panel, text| {
            panel.write_clipboard(text, None)
        })
    }

    fn copy_term_selection(
        &mut self,
        clear: bool,
        write: impl FnOnce(&mut Panel, String) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(text) = self.term_selected_text().filter(|text| !text.is_empty()) else {
            return Err("Select terminal text to copy".into());
        };
        // Preserve the selection if the system clipboard is unavailable.
        write(&mut self.bottom, text)?;
        if clear {
            self.clear_term_selection();
            self.status("Terminal selection copied");
        } else {
            self.status("Terminal selection copied · Esc to resume");
        }
        Ok(())
    }
    fn terminal_tabs(&self) {
        self.sync_terminal_bells();
        self.sync_terminal_notices();
        // Exit hands the last PTY frame to the workbench. Switching, closing
        // or replacing tabs can also remove the earliest animation deadline.
        self.schedule_terminal_timeout();
        self.bottom.quick.dirty.set(true);
        let panel_index = self.bottom.panel_index();
        set(self.ui.tools.panel_open, panel_index.is_some());
        set(self.ui.tools.focus_side, self.bottom.side());
        set(
            self.ui.tools.split_focus,
            self.bottom.panel_pair().map(|pair| {
                usize::from(panel_index.is_some_and(|i| self.bottom.tabs[i].id == pair[1]))
            }),
        );
        set(
            self.ui.tools.tab_styles,
            self.bottom
                .tabs
                .iter()
                .map(|tab| (tab.id, tab.style.clone()))
                .collect(),
        );
        let editor_id = self.terminal_editor_id();
        let side_editor_id = self.side_terminal_editor_id();
        set(self.ui.tools.side_editor_id, side_editor_id);
        if self
            .ui
            .tools
            .editor_sessions
            .with_untracked(|items| items.iter().any(|item| item.active))
            != editor_id.is_some()
        {
            self.labels();
        }
        set(self.ui.tools.editor_id, editor_id);
        let mut tabs = Vec::new();
        let mut editors = Vec::new();
        let mut side_editors = Vec::new();
        for (index, tab) in self.bottom.tabs.iter().enumerate() {
            let icon = if tab.exit.is_some() {
                "warning"
            } else if tab.unread {
                "info"
            } else {
                "terminal"
            };
            let (label, mut detail) = tab.label_pair(&self.bottom.labels);
            if tab.exit.is_some() {
                detail = "Exited".into();
            } else if let Some(pair) = self
                .bottom
                .splits
                .iter()
                .find(|pair| pair.contains(&tab.id))
            {
                let side = if pair[0] == tab.id { "L" } else { "R" };
                detail = if detail.is_empty() {
                    side.into()
                } else {
                    format!("{side} · {detail}")
                };
            }
            if tab.exit.is_none() && tab.term.has_auto_replies() {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str("Auto replies");
            }
            if tab.in_editor {
                let (group, selected) = if tab.side_editor {
                    (&mut side_editors, side_editor_id)
                } else {
                    (&mut editors, editor_id)
                };
                group.push(Item {
                    label,
                    detail,
                    icon: icon.into(),
                    action: Action::Cmd(format!("termEditorSelect:{}", tab.id)),
                    depth: 0,
                    active: selected == Some(tab.id),
                });
            } else {
                tabs.push(Item {
                    label: format!("{}  {label}", tabs.len() + 1),
                    detail,
                    icon: icon.into(),
                    action: Action::Cmd(format!("termSelect:{}", tab.id)),
                    depth: 0,
                    active: panel_index == Some(index),
                });
            }
        }
        set(self.ui.tools.editor_sessions, editors);
        set(self.ui.tools.side_editor_sessions, side_editors);
        set(self.ui.tools.sessions, tabs);
    }

    pub(super) fn term_frame(&self) {
        self.refresh_terminal_scrollbar();
        if !self.any_terminal_visible() {
            self.bottom.cursor.stop();
            self.hover_terminal_guide(None);
            self.bottom.cancel_visible_scroll();
            self.schedule_terminal_timeout();
            for pane in self.ui.tools.panes {
                pane.set_guidance(None, None);
                pane.set_sticky(0, None);
            }
            self.clear_terminal_hint();
            return;
        }
        let mut blink = None;
        for (side, pane) in self.ui.tools.panes.into_iter().enumerate() {
            let Some(index) = self.visible_terminal_index(side) else {
                pane.hover_command_guide(None);
                pane.set_quick_fix(None);
                pane.set_guidance(None, None);
                pane.set_sticky(0, None);
                pane.show_link(None);
                set(pane.title_tab, None);
                continue;
            };
            let tab = &self.bottom.tabs[index];
            if self
                .bottom
                .hot_link
                .as_ref()
                .is_some_and(|hot| hot.side == side && hot.session != tab.id)
            {
                pane.show_link(None);
            }
            let active = index == self.bottom.active;
            let selection = if active {
                self.bottom.selection.as_ref()
            } else {
                None
            };
            let preview = self
                .bottom
                .history
                .as_ref()
                .filter(|history| {
                    history.session == tab.id
                        && active
                        && self.ui.palette.get_untracked().starts_with("termHistory")
                })
                .and_then(|history| history.preview.as_ref())
                .or_else(|| self.bottom.recent.preview(tab.id, active, self.ui));
            let mut frame = preview
                .map(|(frame, _)| frame.clone())
                .or_else(|| selection.map(|s| s.frame.clone()))
                .unwrap_or_else(|| tab.term.frame());
            if preview.is_some() {
                // Release the coalesced repaint even while displaying a frozen preview.
                tab.term.acknowledge_frame();
            }
            let (label, description) = tab.label_pair(&self.bottom.labels);
            let title = if let Some(message) = &tab.exit {
                format!("{label}  ·  {message}  ·  Enter to restart")
            } else {
                let suffix = if selection.is_some_and(|s| !s.empty()) {
                    " · Selection".into()
                } else if frame.scrollback > 0 {
                    format!("   ↑ {}", frame.scrollback)
                } else {
                    String::new()
                };
                if description.is_empty() {
                    format!("{label}{suffix}")
                } else {
                    format!("{label}  ·  {description}{suffix}")
                }
            };
            set(pane.title_tab, Some((tab.id, tab.style.clone())));
            // The title and the switcher must count the same set of tabs.
            let position = self.bottom.tabs[..=index]
                .iter()
                .filter(|other| {
                    other.in_editor == tab.in_editor && other.side_editor == tab.side_editor
                })
                .count();
            set(pane.title, format!("{position}   {title}"));
            if Some(index) == self.bottom.panel_index()
                || (active && !self.terminal_panel_visible())
            {
                set(self.ui.tools.title_tab, Some((tab.id, tab.style.clone())));
                let count = if tab.side_editor {
                    self.ui.tools.side_editor_sessions
                } else if tab.in_editor {
                    self.ui.tools.editor_sessions
                } else {
                    self.ui.tools.sessions
                }
                .with_untracked(Vec::len);
                set(
                    self.ui.tools.title,
                    if count > 1 {
                        format!("{position} / {count}   {title}")
                    } else {
                        title
                    },
                );
            }
            let (hits, current) = tab.find.highlights(frame.revision);
            let sticky = if preview.is_none() && selection.is_none() {
                self.bottom
                    .sticky
                    .project(tab, (&frame).into())
                    .filter(|overlay| {
                        // Keep a search result or navigation target in plain view.
                        let covered = overlay.view.top..overlay.view.top + overlay.lines.len();
                        !tab.flash.is_some_and(|row| covered.contains(&row))
                            && !current.and_then(|i| hits.get(i)).is_some_and(|hit| {
                                hit.start.0 < covered.end && hit.end.0 >= covered.start
                            })
                    })
            } else {
                None
            };
            let live = preview.is_none() && selection.is_none() && tab.exit.is_none();
            let (initial, dimensions) = if live {
                self.terminal_guidance(side, tab, &frame)
            } else {
                (None, None)
            };
            let focused = active && live && self.terminal_has_focus();
            if live && (focused || frame.alternate) {
                tab.cursor_initialized.set(true);
            }
            if !live || !tab.cursor_initialized.get() || frame.scrollback != 0 {
                frame.cursor = None;
            }
            if focused {
                blink = cursor::Target::new(tab.id, side, &frame);
            }
            let mut decorations = tab.decorations;
            // A picker or selection owns a frozen snapshot of the grid.
            decorations.guide &= preview.is_none() && selection.is_none();
            pane.set_decoration_settings(decorations, self.bottom.slider.modern);
            let bulb = if live { tab.fix_row(&frame) } else { None };
            let palette = frame.overrides.apply(self.bottom.themes.at(tab.in_editor));
            pane.set_terminal_theme(palette, active && self.terminal_has_focus());
            self.bottom.colors.paint_with(&mut frame, palette);
            pane.decorated_frame(
                frame,
                focused,
                selection,
                hits,
                current,
                preview.map(|(_, row)| *row).or(tab.flash),
            );
            pane.set_guidance(initial, dimensions);
            pane.set_quick_fix(bulb);
            pane.set_sticky_colors(self.bottom.colors);
            pane.set_sticky(tab.id, sticky);
        }
        self.refresh_terminal_guide();
        self.sync_terminal_blink(blink);
    }

    pub(super) fn term_event(&mut self, id: u64, event: Event) {
        if matches!(event, Event::Changed) {
            let Some(tab) = self.bottom.tabs.iter().find(|tab| tab.id == id) else {
                return;
            };
            let pending = tab.events.take();
            if !pending.is_empty() {
                for event in pending {
                    self.apply_terminal_event(id, event);
                }
                return;
            }
        }
        self.apply_terminal_event(id, event);
    }

    fn apply_terminal_event(&mut self, id: u64, event: Event) {
        let Some(index) = self.bottom.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let visible = self.terminal_index_visible(index);
        let tab = &mut self.bottom.tabs[index];
        if let Event::Process(info) = event {
            if tab.exit.is_some() || tab.foreground == info {
                return;
            }
            let before = tab.label_pair(&self.bottom.labels);
            tab.foreground = info;
            if before != tab.label_pair(&self.bottom.labels) {
                self.terminal_tabs();
                if visible {
                    self.term_frame();
                }
            }
            return;
        }
        // Retain the latest OSC title even under a user alias. Resetting the
        // alias can then reveal the current title without waiting for output.
        let title = tab.term.dynamic_title();
        let directory = tab.term.directory();
        // The description can reference both values even with an explicit name.
        let mut refresh_tabs = tab.dynamic_title != title || tab.directory != directory;
        tab.dynamic_title = title;
        tab.directory = directory;
        match event {
            Event::Exit(message) => {
                self.bottom.signal_output.cancel(Some(id));
                tab.foreground = Default::default();
                tab.exit = Some(message);
                refresh_tabs = true;
            }
            Event::AutoRepliesStopped => {
                self.terminal_tabs();
                self.status(format!(
                    "Terminal {} could not queue a reply. Auto replies stopped.",
                    index + 1
                ));
                return;
            }
            Event::Changed if !visible && !tab.unread => {
                tab.unread = true;
                refresh_tabs = true;
            }
            Event::Changed | Event::Process(_) => {}
        }
        self.receive_terminal_bell(index);
        self.receive_terminal_notices(index, visible);
        self.record_terminal_activity(index, false);
        self.try_pending_run(index);
        if refresh_tabs {
            self.terminal_tabs();
        }
        if visible {
            self.refresh_term_find(index);
            self.term_frame();
            if index == self.bottom.active {
                self.sync_term_suggest();
            }
        }
    }

    pub(super) fn term_write(&mut self, bytes: &[u8]) {
        if !self.active_terminal_visible() {
            return;
        }
        if !bytes.is_empty()
            && let Some(tab) = self.bottom.tabs.get_mut(self.bottom.active)
        {
            tab.manual_input();
            self.hide_initial_hint_view(self.bottom.side());
        }
        self.clear_term_selection();
        self.reset_term_mark(self.bottom.side());
        self.term_suggest_input(bytes);
        if let Some(t) = self.bottom.term()
            && let Err(e) = t.write(bytes)
        {
            self.hide_term_suggest();
            self.status(e);
        }
    }

    pub(super) fn term_exited(&self) -> bool {
        self.bottom.current().is_some_and(|s| s.exit.is_some())
    }

    fn clear_grids(&self) {
        self.hover_terminal_guide(None);
        self.bottom.cursor.stop();
        for pane in self.ui.tools.panes {
            pane.set_horizontal(Default::default());
            pane.set_guidance(None, None);
            pane.frame(Default::default(), false, None);
            pane.set_sticky(0, None);
            set(pane.title, String::new());
            set(pane.title_tab, None);
        }
        set(self.ui.tools.title_tab, None);
        set(self.ui.tools.tab_styles, Vec::new());
        set(self.ui.tools.title, String::new());
    }

    pub(super) fn kill_term(&mut self) {
        self.drain_terminal_activity();
        self.close_terminal_menu();
        self.dismiss_terminal_appearance();
        self.dismiss_terminal_history();
        self.dismiss_terminal_profiles();
        self.dismiss_terminal_send();
        self.bottom.close_all();
        self.terminal_tabs();
        self.clear_grids();
    }

    fn spawn_term(
        &mut self,
        restart: bool,
        split: bool,
        launch: Option<profiles::Approved>,
    ) -> Result<(), String> {
        let location = if split {
            profiles::Location::split_target(self.bottom.side())
        } else if restart && self.bottom.side() == SIDE_EDITOR {
            profiles::Location::SideEditor
        } else if restart && self.bottom.side() == EDITOR_SIDE {
            profiles::Location::Editor
        } else {
            profiles::Location::Panel
        };
        self.spawn_term_at(restart, split, launch, location)
    }

    // Bind the initial palette before a new shell can query its background.
    fn spawn_term_at(
        &mut self,
        restart: bool,
        split: bool,
        launch: Option<profiles::Approved>,
        location: profiles::Location,
    ) -> Result<(), String> {
        self.start_term(restart, split, launch, location, None, None)
    }

    fn start_term(
        &mut self,
        restart: bool,
        split: bool,
        launch: Option<profiles::Approved>,
        location: profiles::Location,
        mut restored: Option<&mut devet_storage::terminal::Tab>,
        directory: Option<&Path>,
    ) -> Result<(), String> {
        let in_editor = location.editor();
        if restart {
            self.drain_terminal_activity();
        }
        let panel = &mut self.bottom;
        let root = if (restart || split)
            && let Some(tab) = panel.current()
        {
            tab.root.clone()
        } else {
            self.root.clone()
        };
        let side = if restart {
            panel.side()
        } else if matches!(location, profiles::Location::SideEditor) {
            SIDE_EDITOR
        } else if in_editor {
            EDITOR_SIDE
        } else {
            usize::from(split)
        };
        let (rows, cols) = if let Some(saved) = &restored {
            (saved.rows, saved.fixed_cols.unwrap_or(saved.cols))
        } else if panel.bounds[side].height > 0. {
            panel.metrics.grid(panel.bounds[side])
        } else {
            (10, 110)
        };
        panel.serial = panel
            .serial
            .checked_add(1)
            .ok_or("No terminal session IDs left")?;
        let id = panel.serial;
        let events = transfer::Events::new(self.bus.clone(), id);
        // A terminal can outlive its workspace. Read this launch-only option
        // from the owning root, never from the active editor or the shell cwd.
        let shell_integration = launch.as_ref().map_or_else(
            || profiles::shell_integration(&root),
            |approved| approved.shell_integration,
        );
        let (scrollback, interaction, decorations) = scrollback::for_launch(&root, || {
            if (restart || split)
                && let Some(source) = panel.current()
            {
                (
                    source.term.scrollback(),
                    source.term.interaction(),
                    source.decorations,
                )
            } else {
                Default::default()
            }
        });
        let auto_replies = if let Some(approved) = &launch {
            approved.auto_replies.clone()
        } else if (restart || split)
            && let Some(tab) = panel.current()
        {
            // Reuse only previously approved, still configured pairs. The
            // child gets independent match positions, permission and timers.
            let configured = auto_replies::load(&root).unwrap_or_default();
            tab.term.retain_auto_replies(&configured);
            tab.term.auto_replies()
        } else {
            Default::default()
        };
        let (profile, launch_dir, split_cwd) = if let Some(launch) = launch {
            (Some(launch.profile), launch.cwd, launch.split_cwd)
        } else if (restart || split)
            && let Some(tab) = panel.current()
        {
            let cwd = if restart {
                tab.launch_dir.clone()
            } else {
                tab.split_directory(tab.split_cwd)
            };
            (tab.profile.clone(), cwd, tab.split_cwd)
        } else {
            let cwd = restored
                .as_ref()
                .map_or_else(|| root.clone(), |tab| tab.cwd.clone());
            (None, cwd, Default::default())
        };
        let launch_dir = directory.map_or(launch_dir, Path::to_owned);
        let route = events.clone();
        let notify = move |event| route.push(event);
        let term = Terminal::spawn_with_options(
            &launch_dir,
            rows,
            cols,
            notify,
            crate::terminal::SpawnOptions {
                profile: profile.clone(),
                fixture: cfg!(test),
                replay: restored.as_mut().map(|tab| std::mem::take(&mut tab.replay)),
                shell_integration,
                notifications: panel.notices.enabled && root == self.root,
                palette: panel.themes.at(in_editor),
                auto_replies,
                scrollback,
                interaction,
            },
        )?;
        if root == self.root {
            panel.preserve_saved = false;
        }
        let session = Session {
            events,
            in_editor,
            side_editor: side == SIDE_EDITOR,
            cursor_initialized: Default::default(),
            decorations,
            fixes: Default::default(),
            notices: Default::default(),
            guidance: std::cell::RefCell::new(
                crate::terminal::guidance::State::new(Instant::now()),
            ),
            fixed_cols: restored.as_ref().and_then(|tab| tab.fixed_cols),
            scroll_x: Default::default(),
            pending_run: None,
            awaiting_powershell: execute::wait_for_prompt(term.title(), profile.as_ref()),
            launch_dir,
            split_cwd,
            directory: Default::default(),
            style: if let Some(saved) = &restored {
                persistence::style(saved)
            } else if restart {
                panel
                    .current()
                    .map(|tab| tab.style.clone())
                    .unwrap_or_default()
            } else {
                profile
                    .as_ref()
                    .map(crate::terminal_style::TabStyle::from_profile)
                    .unwrap_or_default()
            },
            profile,
            mouse: Default::default(),
            zoom_remainder: 0.,
            find: Default::default(),
            navigation: Default::default(),
            flash: None,
            flash_token: 0,
            id,
            root,
            title: term.title().to_owned(),
            foreground: Default::default(),
            dynamic_title: None,
            exit: None,
            unread: false,
            bell_since: None,
            announcement_since: None,
            term,
        };
        if restart && panel.current().is_some() {
            let old = std::mem::replace(&mut panel.tabs[panel.active], session);
            for slot in panel.splits.iter_mut().flatten() {
                if *slot == old.id {
                    *slot = id;
                }
            }
            panel.retire(old);
            panel.select(panel.active);
        } else {
            if split
                && !in_editor
                && let Some(left) = panel.current().map(|t| t.id)
            {
                panel.invalidate_panel_layout();
                panel.splits.push([left, id]);
            }
            panel.tabs.push(session);
            panel.select(panel.tabs.len() - 1);
        }
        self.record_terminal_activity(self.bottom.active, true);
        Ok(())
    }

    /// A toolbar targets its own visible session even if another grid last
    /// received keyboard input. Never create a shell for a retired control.
    pub(super) fn terminal_toolbar(&mut self, side: usize, cmd: &str) -> Result<(), String> {
        if !matches!(
            cmd,
            "prevTerm"
                | "nextTerm"
                | "termFind"
                | "termToEditor"
                | "termToEditorSide"
                | "termToWindow"
                | "termToPanel"
                | "termSelectAll"
                | "termHistory"
                | "splitTerm"
                | "joinTerm"
                | "clearTerm"
                | "restartTerm"
                | "killTerm"
        ) {
            return Err("Unknown terminal toolbar action".into());
        }
        let index = if side < EDITOR_SIDE && self.terminal_panel_visible() {
            self.bottom.panel_index()
        } else {
            self.visible_terminal_index(side)
        };
        let Some(index) = index else {
            return Ok(());
        };
        if index != self.bottom.active || !matches!(self.focus, Focus::Terminal | Focus::TermFind) {
            let target = if side >= EDITOR_SIDE {
                "termEditorSelect"
            } else {
                "termSelect"
            };
            self.panel_command(&format!("{target}:{}", self.bottom.tabs[index].id))?;
        }
        self.cmd(cmd)
    }

    fn hide_terminal_panel(&mut self) -> &'static str {
        if let Some(index) = self.bottom.preferred_editor_index() {
            self.bottom.invalidate_panel_layout();
            self.bottom.panel_open = false;
            self.bottom.select(index);
            "terminal"
        } else {
            ""
        }
    }

    pub(super) fn panel_command(&mut self, cmd: &str) -> Result<(), String> {
        let parse_id = |raw: &str| {
            raw.parse::<u64>()
                .map_err(|_| "Invalid terminal ID".to_owned())
        };
        if let Some(raw) = cmd.strip_prefix("termEditorClose:") {
            return self.close_editor_tab(parse_id(raw)?);
        }
        if matches!(
            cmd,
            "termNewEditor" | "termNewEditorSide" | "newPanelTerm" | "newTerm"
        ) {
            return self.create_terminal_at(cmd);
        }
        let selection = if let Some((raw, editor)) = cmd
            .strip_prefix("termEditorSelect:")
            .map(|s| (s, true))
            .or_else(|| cmd.strip_prefix("termSelect:").map(|s| (s, false)))
        {
            let id = parse_id(raw)?;
            let Some(i) = self
                .bottom
                .tabs
                .iter()
                .position(|s| s.id == id && s.in_editor == editor)
            else {
                return Ok(());
            };
            Some(i)
        } else {
            None
        };
        let was_editor = self.terminal_editor_id().is_some();
        self.hide_term_suggest();
        self.dismiss_terminal_profiles();
        self.dismiss_terminal_send();
        if cmd == "killTerm" {
            self.drain_terminal_activity();
        }
        self.close_terminal_menu();
        self.dismiss_terminal_appearance();
        self.dismiss_terminal_history();
        self.clear_terminal_hint();
        self.clear_term_selection();
        let kind = self.ui.tools.panel_kind.get_untracked();
        if let Some(index) = selection {
            self.bottom.select(index);
        }
        let mut return_to_file = false;
        let target = match cmd {
            "hidePanel" if kind == "terminal" => self.hide_terminal_panel(),
            "hidePanel" => "",
            "terminal"
                if self.terminal_panel_visible()
                    && self.bottom.side() < EDITOR_SIDE
                    && matches!(self.focus, Focus::Terminal | Focus::TermFind) =>
            {
                self.hide_terminal_panel()
            }
            "focusTerminal" => {
                // A file or a different tool may temporarily route keyboard
                // operations to another slot. Reveal the last chosen session.
                let index = if self.active_terminal_visible()
                    && matches!(self.focus, Focus::Terminal | Focus::TermFind)
                {
                    Some(self.bottom.active)
                } else {
                    self.bottom.last_terminal_index()
                };
                if let Some(index) = index {
                    self.bottom.select(index);
                }
                "terminal"
            }
            "termToEditorSide" => {
                if self.bottom.current().is_none_or(|t| t.side_editor) {
                    return Err("Select a terminal outside the side editor first".into());
                }
                self.bottom.set_editor_group(true, true);
                "terminal"
            }
            "termToEditor" | "termToPanel" => {
                let editor = cmd == "termToEditor";
                if !self.bottom.current().is_some_and(|t| t.in_editor != editor) {
                    return Err(if editor {
                        "Select a panel terminal first"
                    } else {
                        "Select a terminal editor first"
                    }
                    .into());
                }
                self.bottom.set_editor_location(editor);
                "terminal"
            }
            "showTerminal" | "terminal" => {
                if !self.bottom.select_panel() {
                    if let Some(profile) = self.default_terminal_profile()? {
                        return self.request_profile_launch(profile, false);
                    }
                    self.spawn_term(false, false, None)?;
                }
                "terminal"
            }
            "splitTerm" => {
                if self.bottom.split() {
                    return Err("Unsplit the current pair before splitting it again".into());
                }
                if self.bottom.term().is_none() {
                    if let Some(profile) = self.default_terminal_profile()? {
                        return self.request_profile_launch(profile, true);
                    }
                    self.spawn_term(false, false, None)?;
                }
                self.spawn_term(false, true, None)?;
                "terminal"
            }
            "joinTerm" => {
                self.bottom.unpair().ok_or("No split terminal to join")?;
                "terminal"
            }
            "leftTerm" | "rightTerm" => {
                let index = self
                    .bottom
                    .visible(usize::from(cmd == "rightTerm"))
                    .ok_or("Terminal pane not available")?;
                self.bottom.select(index);
                "terminal"
            }
            "killTerm" => {
                let in_editor = self.bottom.current().is_some_and(|s| s.in_editor);
                self.bottom.close_current();
                return_to_file = in_editor && self.bottom.preferred_editor_index().is_none();
                if self.bottom.panel_index().is_some()
                    || self.bottom.preferred_editor_index().is_some()
                {
                    "terminal"
                } else {
                    self.clear_grids();
                    ""
                }
            }
            "clearTerm" => {
                self.reset_term_mark(self.bottom.side());
                if let Some(t) = self.bottom.term() {
                    t.clear();
                }
                "terminal"
            }
            "restartTerm" => {
                if self.bottom.term().is_none()
                    && let Some(profile) = self.default_terminal_profile()?
                {
                    return self.request_profile_launch(profile, false);
                }
                self.spawn_term(true, false, None)?;
                "terminal"
            }
            "nextTerm" | "prevTerm" => {
                self.bottom.cycle_location(cmd == "prevTerm");
                "terminal"
            }
            _ if selection.is_some() => "terminal",
            "problems" if kind == "problems" => "",
            "problems" | "showProblems" => "problems",
            _ => "terminal",
        };
        if target == "terminal" && self.bottom.term().is_none() {
            if let Some(profile) = self.default_terminal_profile()? {
                return self.request_profile_launch(profile, false);
            }
            self.spawn_term(false, false, None)?;
        }
        let reveal = target == "terminal" && !return_to_file;
        if reveal && self.bottom.visible(self.bottom.side()) != Some(self.bottom.active) {
            self.bottom.select(self.bottom.active);
        }
        let editor_action = reveal && self.bottom.side() >= EDITOR_SIDE;
        if editor_action && kind.is_empty() {
            self.bottom.panel_open = false;
        }
        let target = if editor_action || return_to_file {
            location::editor_provider(&kind, target, return_to_file)
        } else {
            target
        };
        set(self.ui.tools.panel_kind, target.into());
        if kind == "terminal" && target != "terminal" && !self.bottom.tabs.is_empty() {
            self.suspend_terminal_panel();
        } else {
            self.terminal_tabs();
            if self.any_terminal_visible() {
                self.term_bounds();
            }
            self.sync_term_find();
        }
        let is_editor = self.terminal_editor_id().is_some();
        if is_editor || was_editor {
            self.hide_suggestions();
        }
        let focus = if reveal && self.active_terminal_visible() {
            if self.ui.tools.find.open.get_untracked() {
                Focus::TermFind
            } else {
                Focus::Terminal
            }
        } else if !return_to_file && target == "problems" {
            self.prepare_problem_panel();
            Focus::Problems
        } else {
            Focus::Code
        };
        // Background previews and kills must never divert keyboard input
        // from the picker into a live PTY, even for a single host tick.
        let picking = self.terminal_quick_open();
        if !picking {
            self.focus(focus);
        }
        if picking || focus == Focus::TermFind || return_to_file {
            self.term_frame();
        }
        self.render(false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_session_events_do_not_reopen_the_panel() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        app.term_event(94, Event::Exit("old".into()));
        app.panel_command("termSelect:94").unwrap();
        assert!(app.ui.tools.panel_kind.get_untracked().is_empty());
        assert!(app.bottom.term().is_none());
        assert!(!app.term_exited());
    }

    #[test]
    #[ignore = "launches terminal pairs in a temporary workspace"]
    fn native_split_routes_input_and_preserves_pair_order() {
        let temp = tempfile::tempdir().unwrap();
        for (file, marker) in [("a.txt", "OUTPUT-LEFT"), ("b.txt", "OUTPUT-RIGHT")] {
            std::fs::write(temp.path().join(file), marker).unwrap();
        }
        let win = WindowApp::new();
        win.renderer().set_viewport(1280, 850, 1.).unwrap();
        let mut app = create(&win, temp.path());
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        app.cmd("splitTerm").unwrap();
        settle();
        app.term_bounds();
        settle();
        app.poll();
        let [left, right, ..] = app.bottom.bounds;
        assert!(
            left.width > 150.
                && right.width > 150.
                && left.height > 75.
                && right.x >= left.x + left.width - 1.,
            "{left:?} {right:?}"
        );
        let pair = app.bottom.pair().unwrap();
        assert_eq!(app.bottom.side(), 1);
        let wait = |term: &Terminal, needle: &str| {
            let deadline = Instant::now() + Duration::from_secs(25);
            loop {
                let frame = term.frame();
                let text = frame
                    .lines
                    .iter()
                    .flatten()
                    .map(|s| s.text.as_str())
                    .collect::<String>();
                if !text.trim().is_empty() && text.contains(needle) {
                    break text;
                }
                assert!(Instant::now() < deadline, "Missing {needle} in {text:?}");
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        for (cmd, file) in [("rightTerm", "b.txt"), ("leftTerm", "a.txt")] {
            app.cmd(cmd).unwrap();
            wait(app.bottom.term().unwrap(), "");
            let read = if cfg!(windows) { "Get-Content" } else { "cat" };
            app.term_write(format!("{read} {file}\r").as_bytes());
        }
        assert!(!wait(app.bottom.at(0).unwrap(), "OUTPUT-LEFT").contains("OUTPUT-RIGHT"));
        assert!(!wait(app.bottom.at(1).unwrap(), "OUTPUT-RIGHT").contains("OUTPUT-LEFT"));
        app.term_event(pair[1], Event::Changed);
        assert!(!app.bottom.tabs[1].unread);
        app.cmd("newTerm").unwrap();
        assert!(!app.bottom.split());
        app.cmd("prevTerm").unwrap();
        assert_eq!(app.bottom.pair(), Some(pair));
        app.cmd("restartTerm").unwrap();
        assert_ne!(app.bottom.current().unwrap().id, pair[1]);
        assert_eq!(app.bottom.side(), 1);
        app.term_event(pair[1], Event::Exit("stale".into()));
        assert!(!app.term_exited());
        app.cmd("killTerm").unwrap();
        assert_eq!(app.bottom.current().unwrap().id, pair[0]);
        assert!(!app.bottom.split());
        app.cmd("splitTerm").unwrap();
        app.cmd("joinTerm").unwrap();
        assert_eq!(app.bottom.tabs.len(), 3);
        assert!(!app.bottom.split());
        app.kill_term();
        assert!(app.bottom.splits.is_empty());
    }

    #[test]
    #[ignore = "uses two interactive PTYs, real scrollback and the mounted find strip"]
    fn search_scroll_navigate_and_switch_real_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let data = (0..55)
            .map(|n| match n {
                1 => "Cobalt / first".to_string(),
                28 => "cobalt / middle".to_string(),
                54 => "COBALT / last".to_string(),
                _ => format!("parcel-{n:02}"),
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(tmp.path().join("samples.txt"), data).unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1280, 850, 1.).unwrap();
        let mut app = create(&win, tmp.path());
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let wait = |app: &mut App, why: &str, ready: &dyn Fn(&App) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(22);
            loop {
                win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
                app.poll();
                if ready(app) {
                    return;
                }
                let find = app.ui.tools.find;
                assert!(
                    Instant::now() < deadline,
                    "{why}, count={}, error={}, focus={:?}, output={:?}",
                    find.count.get_untracked(),
                    find.error.get_untracked(),
                    app.focus,
                    app.bottom.term().map(|t| t
                        .frame()
                        .lines
                        .into_iter()
                        .flatten()
                        .map(|s| s.text)
                        .collect::<String>())
                );
                thread::sleep(Duration::from_millis(20));
            }
        };
        let contains = |app: &App, text: &str| {
            app.bottom
                .term()
                .unwrap()
                .frame()
                .lines
                .iter()
                .flatten()
                .map(|s| s.text.as_str())
                .collect::<String>()
                .contains(text)
        };
        let query = |app: &mut App, text: &str| {
            set(app.ui.tools.find.query, text.to_owned());
            app.act(Action::FieldChanged(Focus::TermFind)).unwrap();
        };
        app.cmd("splitTerm").unwrap();
        wait(&mut app, "right prompt", &|a| {
            a.bottom.bounds[1].height > 60.
                && !a
                    .bottom
                    .term()
                    .unwrap()
                    .frame()
                    .lines
                    .iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .is_empty()
        });
        app.term_write(if cfg!(windows) {
            b"Get-Content samples.txt\r"
        } else {
            b"cat samples.txt\r"
        });
        wait(&mut app, "last row", &|a| contains(a, "COBALT / last"));
        let grids_before = app.bottom.bounds;
        app.cmd("termFind").unwrap();
        let ui = app.ui.tools.find;
        assert!(ui.open.get_untracked());
        assert_eq!(app.focus, Focus::TermFind);
        query(&mut app, "parcel");
        query(&mut app, "cobalt");
        wait(&mut app, "incremental search", &|_| {
            ui.count.get_untracked() == "3 of 3"
        });
        assert_eq!(
            app.bottom.bounds, grids_before,
            "searching should not resize either PTY"
        );
        app.cmd("termNext").unwrap();
        wait(&mut app, "wrap to first", &|a| {
            ui.count.get_untracked() == "1 of 3" && contains(a, "Cobalt / first")
        });
        let term = app.bottom.term().unwrap();
        assert!(term.frame().scrollback > 20);
        assert!(app.bottom.at(0).unwrap().frame().scrollback == 0);
        app.cmd("termPrev").unwrap();
        wait(&mut app, "wrap to last", &|a| {
            ui.count.get_untracked() == "3 of 3" && contains(a, "COBALT / last")
        });
        app.cmd("termCase").unwrap();
        app.cmd("termWord").unwrap();
        wait(&mut app, "case sensitive", &|a| {
            ui.count.get_untracked() == "1 of 1" && contains(a, "cobalt / middle")
        });
        app.cmd("termRegex").unwrap();
        query(&mut app, "[");
        wait(&mut app, "regex error", &|_| {
            !ui.error.get_untracked().is_empty()
        });
        query(&mut app, "parcel-1[0-9]");
        wait(&mut app, "regex recovery", &|_| {
            ui.count.get_untracked() == "10 of 10" && ui.error.get_untracked().is_empty()
        });
        app.cmd("leftTerm").unwrap();
        assert!(!ui.open.get_untracked());
        app.cmd("termFind").unwrap();
        query(&mut app, "cobalt");
        wait(&mut app, "left side empty", &|_| {
            ui.count.get_untracked() == "0 of 0"
        });
        app.cmd("rightTerm").unwrap();
        assert_eq!(ui.query.get_untracked(), "parcel-1[0-9]");
        assert!(ui.options.get_untracked().regex);
        app.cmd("termFindClose").unwrap();
        assert_eq!(app.focus, Focus::Terminal);
        assert!(!ui.open.get_untracked());
        if app
            .bottom
            .term()
            .unwrap()
            .frame()
            .marks
            .iter()
            .any(|mark| mark.exit == Some(0))
        {
            app.cmd("termMarkPrev").unwrap();
            wait(&mut app, "previous command anchor", &|a| {
                contains(a, "samples.txt")
            });
            app.cmd("termMarkNext").unwrap();
            wait(&mut app, "back to shell", &|a| {
                a.bottom.term().unwrap().frame().scrollback == 0
            });
        }
        app.term_write(b"echo DEVET_AFTER_FIND\r");
        wait(&mut app, "shell after closing search", &|a| {
            contains(a, "DEVET_AFTER_FIND")
        });
        app.cmd("termFind").unwrap();
        query(&mut app, "parcel-2");
        app.cmd("restartTerm").unwrap();
        wait(&mut app, "fresh shell", &|a| {
            a.bottom
                .term()
                .unwrap()
                .frame()
                .lines
                .iter()
                .any(|line| !line.is_empty())
        });
        assert!(ui.query.get_untracked().is_empty());
        assert!(!ui.open.get_untracked());
        eprintln!(
            "Terminal find: 55 rows, split sessions, search wrap, case, regex recovery, restart isolation verified"
        );
        app.kill_term();
    }

    #[test]
    #[ignore = "starts real PTYs for workbench lifecycle checks"]
    fn native_tabs_keep_sessions_across_workspace_changes() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, a.path());
        app.panel_command("showTerminal").unwrap();
        let first = app.bottom.current().unwrap().id;
        app.root = b.path().to_owned();
        app.panel_command("newTerm").unwrap();
        let second = app.bottom.current().unwrap().id;
        window.renderer().set_viewport(1200, 720, 1.).unwrap();
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(app.bottom.current().unwrap().root, b.path());
        // Sampling a hidden shell must not switch focus or claim new output.
        let active_title = app.ui.tools.title.get_untracked();
        let update = || {
            Event::Process(crate::terminal::Foreground {
                name: Some("worker".into()),
                pid: Some(949),
                has_children: true,
            })
        };
        app.term_event(first, update());
        assert_eq!(app.bottom.tabs[0].process_name(), "worker");
        assert!(!app.bottom.tabs[0].unread);
        assert_eq!(app.ui.tools.title.get_untracked(), active_title);
        assert_eq!(app.bottom.current().unwrap().id, second);
        app.term_event(first, Event::Changed);
        assert!(app.bottom.tabs[0].unread);
        app.panel_command("nextTerm").unwrap();
        assert!(!app.bottom.tabs[0].unread);
        assert_eq!(app.bottom.current().unwrap().id, first);
        app.panel_command("prevTerm").unwrap();
        assert_eq!(app.bottom.current().unwrap().id, second);
        app.panel_command(&format!("termSelect:{first}")).unwrap();
        app.panel_command("restartTerm").unwrap();
        let renewed = app.bottom.current().unwrap();
        assert_ne!(renewed.id, first);
        assert_eq!(renewed.root, a.path());
        app.term_event(first, update());
        assert_eq!(app.bottom.current().unwrap().foreground, Default::default());
        app.term_event(first, Event::Exit("old session".into()));
        assert!(!app.term_exited());
        app.panel_command("hidePanel").unwrap();
        assert_eq!(app.bottom.tabs.len(), 2);
        app.panel_command("showTerminal").unwrap();
        app.panel_command("killTerm").unwrap();
        assert_eq!(app.bottom.current().unwrap().id, second);
        assert_eq!(app.ui.tools.panel_kind.get_untracked(), "terminal");
        app.term_event(second, update());
        assert_eq!(app.bottom.current().unwrap().process_name(), "worker");
        app.term_event(second, Event::Exit("Finished".into()));
        app.term_event(second, update());
        let exited = app.bottom.current().unwrap();
        assert_eq!(exited.foreground, Default::default());
        assert_eq!(exited.process_name(), exited.title);
        app.panel_command("newTerm").unwrap();
        app.kill_term();
        assert!(app.bottom.term().is_none());
        assert!(app.bottom.tabs.is_empty());
        assert!(app.bottom.closing.is_empty());
    }
}
