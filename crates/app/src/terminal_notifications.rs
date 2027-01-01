//! A notification is scoped by session and protocol key. Every replacement
//! gets a new workbench token, invalidating the previous controls.
use super::*;
use crate::terminal::osc99::{Effect, Env};
use std::cell::Cell;
use ui::{Notice, NoticeOp};

pub(super) const SETTING: &str = "terminal.integrated.enableNotifications";
const MAX_VISIBLE_AND_QUEUED: usize = 64;

struct Entry {
    item: Notice,
    deadline: Option<Instant>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) enabled: bool,
    entries: Vec<Entry>,
    changed: Cell<bool>,
    next: u64,
    pub(super) deadline: Cell<Option<Instant>>,
    #[cfg(test)]
    pub(super) replies: Vec<(u64, String)>,
}

impl State {
    fn remove(&mut self, session: u64, key: Option<u64>) {
        let n = self.entries.len();
        self.entries
            .retain(|e| e.item.session != session || key.is_some_and(|k| k != e.item.shown.key));
        if n != self.entries.len() {
            self.changed.set(true)
        }
    }
    pub(super) fn forget(&mut self, session: u64) {
        self.remove(session, None)
    }
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.changed.set(true);
    }
}

impl App {
    pub(super) fn sync_terminal_notices(&self) {
        let state = &self.bottom.notices;
        if !state.changed.replace(false) {
            return;
        }
        set(
            self.ui.notices.rows,
            state.entries.iter().map(|e| e.item.clone()).collect(),
        );
        let next = state.entries.iter().filter_map(|e| e.deadline).min();
        if state.deadline.replace(next) != next {
            self.schedule_terminal_timeout();
        }
    }

    pub(super) fn set_terminal_notifications(&mut self, enabled: bool) {
        if self.bottom.notices.enabled == enabled {
            return;
        }
        self.bottom.notices.enabled = enabled;
        self.bottom.notices.clear();
        for tab in &mut self.bottom.tabs {
            tab.term
                .enable_notifications(enabled && tab.root == self.root && tab.exit.is_none());
            tab.notices = Default::default();
        }
        self.sync_terminal_notices();
    }

    pub(in crate::app) fn save_terminal_notifications(
        &mut self,
        enabled: bool,
    ) -> Result<(), String> {
        let current = self.bottom.notices.enabled;
        self.persist_workspace_setting(SETTING, serde_json::Value::Bool(enabled), |map| {
            map.get(SETTING)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true)
                == current
        })?;
        self.status(if enabled {
            "Terminal notifications enabled in this workspace"
        } else {
            "Terminal notifications disabled in this workspace"
        });
        Ok(())
    }

    pub(super) fn receive_terminal_notices(&mut self, index: usize, visible: bool) {
        if !self.bottom.notices.enabled {
            return;
        }
        let tab = &self.bottom.tabs[index];
        let session = tab.id;
        if tab.exit.is_some() || tab.root != self.root {
            self.bottom.notices.forget(session);
            self.sync_terminal_notices();
            return;
        }
        let packets = match tab.term.take_notifications() {
            Ok(p) => p,
            Err(error) => {
                self.bottom.notices.forget(session);
                self.bottom.tabs[index].notices = Default::default();
                self.sync_terminal_notices();
                self.status(error);
                return;
            }
        };
        if packets.is_empty() {
            return;
        }
        let env = Env {
            enabled: true,
            window_focused: self.terminal_window_focused(),
            terminal_visible: visible,
        };
        for packet in packets {
            let effects = self.bottom.tabs[index].notices.handle(&packet, &env);
            self.apply_notice_effects(session, effects);
        }
        self.sync_terminal_notices();
    }

    fn apply_notice_effects(&mut self, session: u64, effects: Vec<Effect>) {
        let Some(index) = self
            .bottom
            .tabs
            .iter()
            .position(|t| t.id == session && t.exit.is_none() && t.root == self.root)
        else {
            return;
        };
        for effect in effects {
            match effect {
                Effect::Show(shown) | Effect::Update(shown) => {
                    let tab = &mut self.bottom.tabs[index];
                    let state = &mut self.bottom.notices;
                    state.remove(session, Some(shown.key));
                    if state.entries.len() >= MAX_VISIBLE_AND_QUEUED {
                        tab.notices.dismissed(shown.key);
                        let closed = tab.notices.closed(shown.key);
                        self.apply_notice_effects(session, closed);
                        continue;
                    }
                    let deadline = shown
                        .auto_close_ms
                        .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
                    state.next = state.next.wrapping_add(1);
                    // Use the launch name. A process can freely set its OSC title.
                    let source = format!("Terminal {} · {}", index + 1, tab.title);
                    let item = Notice {
                        session,
                        source,
                        shown,
                        token: state.next,
                    };
                    state.entries.push(Entry { deadline, item });
                    state.changed.set(true);
                }
                Effect::Close(key) => {
                    self.bottom.notices.remove(session, Some(key));
                    let closed = self.bottom.tabs[index].notices.closed(key);
                    self.apply_notice_effects(session, closed);
                }
                Effect::Focus => {
                    let select = if self.bottom.tabs[index].in_editor {
                        "termEditorSelect"
                    } else {
                        "termSelect"
                    };
                    if let Err(err) = self.panel_command(&format!("{select}:{session}")) {
                        self.status(err);
                    }
                }
                Effect::Write(reply) => {
                    #[cfg(test)]
                    self.bottom.notices.replies.push((session, reply));
                    #[cfg(not(test))]
                    if let Err(e) = self.bottom.tabs[index].term.notification_reply(&reply) {
                        self.status(e)
                    }
                }
            }
        }
    }

    pub(in crate::app) fn terminal_notice_action(
        &mut self,
        token: u64,
        op: NoticeOp,
    ) -> Result<(), String> {
        if !self.bottom.notices.enabled
            || self.review.is_some()
            || self.process_open()
            || !self.ui.palette.with_untracked(String::is_empty)
        {
            return Ok(());
        }
        let Some((session, key)) = self
            .bottom
            .notices
            .entries
            .iter()
            .find(|e| e.item.token == token)
            .map(|e| (e.item.session, e.item.shown.key))
        else {
            return Ok(());
        };
        let Some(index) = self
            .bottom
            .tabs
            .iter()
            .position(|t| t.id == session && t.exit.is_none() && t.root == self.root)
        else {
            return Ok(());
        };
        let visible = self.terminal_index_visible(index);
        self.receive_terminal_notices(index, visible);
        if !self
            .bottom
            .notices
            .entries
            .iter()
            .any(|e| e.item.token == token && e.deadline.is_none_or(|d| d > Instant::now()))
        {
            return Ok(());
        }
        let handler = &mut self.bottom.tabs[index].notices;
        let effects = match op {
            NoticeOp::Button(n) => handler.button(key, n),
            NoticeOp::Dismiss => handler.dismissed(key),
            NoticeOp::Close => {
                self.bottom.notices.remove(session, Some(key));
                handler.closed(key)
            }
            NoticeOp::Disable => {
                // Saving revokes every handler. Keep the selected one until
                // the save succeeds so a failed save loses no buttons.
                let mut previous = std::mem::take(handler);
                if let Err(err) = self.save_terminal_notifications(false) {
                    if self.bottom.notices.enabled {
                        self.bottom.tabs[index].notices = previous;
                    }
                    return Err(err);
                }
                previous.dismissed(key);
                previous.closed(key)
            }
        };
        self.apply_notice_effects(session, effects);
        self.sync_terminal_notices();
        Ok(())
    }

    pub(super) fn expire_terminal_notices(&mut self, at: Instant) {
        let state = &self.bottom.notices;
        if state.deadline.get() != Some(at) {
            return;
        }
        state.deadline.set(None);
        state.changed.set(true);
        let now = Instant::now();
        let due: Vec<_> = state
            .entries
            .iter()
            .filter(|e| e.deadline.is_some_and(|d| d <= now))
            .map(|e| (e.item.session, e.item.shown.key, e.item.token))
            .collect();
        for (session, key, token) in due {
            if let Some(index) = self.bottom.tabs.iter().position(|tab| tab.id == session) {
                let visible = self.terminal_index_visible(index);
                self.receive_terminal_notices(index, visible);
                if self
                    .bottom
                    .notices
                    .entries
                    .iter()
                    .any(|e| e.item.token == token)
                {
                    let effects = self.bottom.tabs[index].notices.auto_closed(key);
                    self.apply_notice_effects(session, effects);
                }
            } else {
                self.bottom.notices.forget(session)
            }
        }
        self.sync_terminal_notices();
    }
}
