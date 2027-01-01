//! Native suggestion state is bound to both a PTY generation and its live
//! prompt. UI actions carry a serial so a stale click cannot select a new row.
use super::*;
use crate::terminal::{
    Directory,
    completion::{self, Item as Candidate, Kind, Prompt},
};
use serde_json::{Map, Value};
use wingy::keyboard::{Key, NamedKey as K};

#[path = "terminal_suggest_sources.rs"]
mod sources;

#[cfg(test)]
#[path = "terminal_suggest_policy_tests.rs"]
mod policy_tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Inline {
    Off,
    Always,
    ExceptExact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunOnEnter {
    Never,
    Always,
    Exact,
    ExactIgnoreExtension,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Select {
    Always,
    Partial,
    Never,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Settings {
    enabled: bool,
    commands: bool,
    files: bool,
    history: bool,
    quick_command: bool,
    quick_argument: bool,
    triggers: bool,
    trailing: bool,
    inline: Inline,
    run: RunOnEnter,
    select: Select,
}

impl Default for Settings {
    fn default() -> Self {
        Self::load(&Map::new())
    }
}

impl Settings {
    fn load(map: &Map<String, Value>) -> Self {
        let setting = |key: &str| map.get(&format!("terminal.integrated.suggest.{key}"));
        let flag = |key, default| setting(key).and_then(Value::as_bool).unwrap_or(default);
        let quick = |key: &str| {
            setting("quickSuggestions").is_some_and(|v| {
                v.as_bool() == Some(true) || v.get(key).is_some_and(|n| n == "on" || n == true)
            })
        };
        let provider = |name: &str| {
            setting("providers")
                .and_then(|v| v.get(name))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };
        Self {
            enabled: flag("enabled", true),
            commands: provider("commands"),
            files: provider("files"),
            history: provider("history"),
            quick_command: quick("commands"),
            quick_argument: quick("arguments"),
            triggers: flag("suggestOnTriggerCharacters", false),
            trailing: flag("insertTrailingSpace", false),
            inline: match setting("inlineSuggestion").and_then(Value::as_str) {
                Some("off") => Inline::Off,
                Some("alwaysOnTopExceptExactMatch") => Inline::ExceptExact,
                _ => Inline::Always,
            },
            run: match setting("runOnEnter").and_then(Value::as_str) {
                Some("always") => RunOnEnter::Always,
                Some("exactMatch") => RunOnEnter::Exact,
                Some("exactMatchIgnoreExtension") => RunOnEnter::ExactIgnoreExtension,
                _ => RunOnEnter::Never,
            },
            select: match setting("selectionMode").and_then(Value::as_str) {
                Some("always") => Select::Always,
                Some("never") => Select::Never,
                _ => Select::Partial,
            },
        }
    }
}

impl RunOnEnter {
    fn matches(self, prompt: &Prompt, item: &Candidate) -> bool {
        if self == Self::Never || item.kind == Kind::Inline || item.insert.is_empty() {
            return false;
        }
        let Some(typed) = prompt.text.get(item.replace.start..prompt.cursor) else {
            return false;
        };
        if prompt.cursor > item.replace.end || prompt.text.get(item.replace.clone()).is_none() {
            return false;
        }
        if self == Self::Always {
            return true;
        }
        // Compare the actual shell word. A basename alone must not make an
        // added path, quoting change or invocation operator an exact match.
        let typed = typed.to_lowercase();
        let insert = item.insert.to_lowercase();
        if typed == insert {
            return true;
        }
        if self != Self::ExactIgnoreExtension || item.kind != Kind::File {
            return false;
        }
        let Some((stem, ext)) = item.label.rsplit_once('.') else {
            return false;
        };
        if stem.is_empty() || ext.is_empty() {
            return false;
        }
        let (path, quote) = insert
            .strip_suffix('\'')
            .map_or((insert.as_str(), ""), |s| (s, "'"));
        path.strip_suffix(&format!(".{}", ext.to_lowercase()))
            .is_some_and(|base| typed.strip_suffix(quote) == Some(base))
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) serial: u64,
    pub(super) items: Vec<Candidate>,
    pub(super) selected: Option<usize>,
    pub(super) prompt: Option<Prompt>,
    settings: Settings,
    worker: Option<sources::Worker>,
    session: Option<u64>,
    explicit: bool,
    navigated: bool,
    details: bool,
    partial: bool,
    awaiting: Option<Echo>,
}

struct Echo {
    before: Prompt,
    force: bool,
    at: Instant,
}

impl App {
    pub(super) fn reset_term_suggest_settings(&mut self) {
        self.hide_term_suggest();
        self.bottom.suggest.settings = Settings::default();
    }

    pub(super) fn term_suggest_settings(&mut self, map: &Map<String, Value>) {
        let next = Settings::load(map);
        if next != self.bottom.suggest.settings {
            self.hide_term_suggest();
            self.bottom.suggest.settings = next;
        }
    }

    pub(in crate::app) fn hide_term_suggest(&mut self) {
        let state = &mut self.bottom.suggest;
        if state.session.take().is_none() {
            return;
        }
        state.serial += 1;
        state.items.clear();
        state.selected = None;
        state.prompt = None;
        state.awaiting = None;
        state.partial = false;
        state.explicit = false;
        state.navigated = false;
        if let Some(worker) = &state.worker {
            worker.replace(None);
        }
        set(self.ui.term_suggest, None);
    }

    fn term_suggest_active(&self) -> bool {
        let state = &self.bottom.suggest;
        state.session.is_some()
            && self.focus == Focus::Terminal
            && self
                .bottom
                .current()
                .is_some_and(|tab| Some(tab.id) == state.session && tab.exit.is_none())
            && self.bottom.selection.is_none()
            && self.ui.palette.with_untracked(String::is_empty)
            && self.active_terminal_visible()
            && self.ui.tools.menu.with_untracked(Option::is_none)
            && !self.process_open()
    }

    pub(in crate::app) fn check_term_suggest(&mut self) {
        if self.bottom.suggest.session.is_some() && !self.term_suggest_active() {
            self.hide_term_suggest();
        }
    }

    pub(in crate::app) fn trigger_term_suggest(&mut self) -> Result<(), String> {
        self.hide_term_suggest();
        if !self.bottom.suggest.settings.enabled {
            return Err("Terminal suggestions are disabled".into());
        }
        if self.bottom.term().is_none() {
            return Err("Open a terminal to request suggestions".into());
        }
        if !self.active_terminal_visible() {
            self.panel_command("showTerminal")?;
        }
        self.close_terminal_menu();
        self.clear_term_selection();
        self.hover_terminal_link(None);
        let prompt = self
            .bottom
            .term()
            .and_then(|term| term.completion_prompt())
            .ok_or("Suggestions need a live shell prompt with shell integration")?;
        self.focus(Focus::Terminal);
        self.dismiss_terminal_initial_hint();
        self.request_term_suggest(prompt, true)
    }

    fn request_term_suggest(&mut self, prompt: Prompt, explicit: bool) -> Result<(), String> {
        let tab = self.bottom.current().ok_or("No active terminal")?;
        let id = tab.id;
        let shell = tab.history_shell().to_string();
        let root = tab.root.clone();
        let directory = match tab.term.directory() {
            Directory::Launch => Some(tab.launch_dir.clone()),
            Directory::Local(path) => Some((*path).clone()),
            Directory::Unavailable => None,
        };
        let word = sources::word(&prompt, &shell);
        let settings = self.bottom.suggest.settings.clone();
        let history = if settings.history {
            self.history_for_root(&root)
                .ok()
                .map(|history| {
                    history
                        .entries(devet_storage::recent::Kind::Command, &shell, id)
                        .into_iter()
                        .map(|entry| entry.value)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            vec![]
        };
        self.hide_term_suggest();
        let state = &mut self.bottom.suggest;
        if state.worker.is_none() {
            state.worker = Some(sources::Worker::spawn(self.bus.clone())?);
        }
        state.serial += 1;
        state.session = Some(id);
        state.prompt = Some(prompt.clone());
        state.explicit = explicit;
        state.worker.as_ref().unwrap().replace(Some(sources::Job {
            serial: state.serial,
            shell,
            directory,
            word,
            prompt,
            history,
            explicit,
            settings,
        }));
        Ok(())
    }

    /// Observe the next shell echo, never the raw bytes of a paste or a
    /// password field. The actual query is reconstructed from the grid.
    pub(super) fn term_suggest_input(&mut self, bytes: &[u8]) {
        let state = &self.bottom.suggest;
        let options = &state.settings;
        let edit = matches!(bytes, b"\x7f" | b"\x08" | b"\x1b[3~")
            || std::str::from_utf8(bytes)
                .is_ok_and(|s| !s.is_empty() && !s.chars().any(char::is_control));
        let refresh = state.prompt.is_some() || state.awaiting.as_ref().is_some_and(|e| e.force);
        let trigger = options.triggers && (bytes.ends_with(b"/") || bytes.ends_with(b"\\"));
        let explicit = state.explicit;
        let listen = options.enabled
            && edit
            && self.focus == Focus::Terminal
            && (refresh || trigger || options.quick_command || options.quick_argument);
        let input = self
            .bottom
            .current()
            .filter(|_| listen)
            .and_then(|tab| tab.term.completion_prompt().map(|p| (tab.id, p)));
        if listen && input.is_none() && state.awaiting.is_some() && self.term_suggest_active() {
            // Another key during a repaint belongs to the same pending
            // echo. Never start a new request from a hidden prompt.
            return;
        }
        self.hide_term_suggest();
        if let Some((id, before)) = input {
            let state = &mut self.bottom.suggest;
            state.session = Some(id);
            state.explicit = explicit;
            state.awaiting = Some(Echo {
                before,
                force: refresh || trigger,
                at: Instant::now(),
            });
        }
    }

    pub(super) fn sync_term_suggest(&mut self) {
        if !self.term_suggest_active() {
            self.hide_term_suggest();
            return;
        }
        let tab = self.bottom.current().unwrap();
        let state = &self.bottom.suggest;
        let Some(p) = tab.term.completion_prompt() else {
            // PSReadLine can hide the caret for a whole PTY frame. No
            // menu is visible while awaiting echo. Wait for it to finish
            // painting, then validate the prompt generation again.
            if !state
                .awaiting
                .as_ref()
                .is_some_and(|echo| echo.at.elapsed() <= Duration::from_secs(3))
            {
                self.hide_term_suggest();
            }
            return;
        };
        if let Some(echo) = &state.awaiting {
            if p.generation != echo.before.generation || echo.at.elapsed() > Duration::from_secs(3)
            {
                self.hide_term_suggest();
                return;
            }
            if p.revision == echo.before.revision
                || (p.text == echo.before.text
                    && p.cursor == echo.before.cursor
                    && p.prediction == echo.before.prediction)
            {
                return;
            }
            let word = sources::word(&p, tab.history_shell());
            let quick = if word.command {
                state.settings.quick_command
            } else {
                state.settings.quick_argument
            };
            if !echo.force && (!quick || word.prefix.is_empty()) {
                self.hide_term_suggest();
                return;
            }
        } else if let Some(old) = &state.prompt {
            if old == &p {
                return;
            }
            if p.generation != old.generation || p.text != old.text || p.cursor != old.cursor {
                self.hide_term_suggest();
                return;
            }
            // A color/cursor repaint can publish the same logical input in
            // a newer revision. A click on its predecessor is still stale.
        } else {
            return;
        }
        if let Err(e) = self.request_term_suggest(p, state.explicit) {
            self.status(e);
        }
    }

    pub(in crate::app) fn term_suggestions_ready(&mut self, id: u64, items: Vec<Candidate>) {
        if self.bottom.suggest.serial != id {
            return;
        }
        if !self.term_suggest_active()
            || self.bottom.term().and_then(|term| term.completion_prompt())
                != self.bottom.suggest.prompt
        {
            // A shell can paint its prediction while providers are still
            // collecting. Requery the same input, invalidate real edits.
            self.sync_term_suggest();
            return;
        }
        let state = &mut self.bottom.suggest;
        if items.is_empty() {
            if state.explicit {
                self.status("No terminal suggestions");
            }
            self.hide_term_suggest();
            return;
        }
        state.items = items;
        state.selected = (state.explicit || state.settings.select != Select::Never).then_some(0);
        state.partial = !state.explicit && state.settings.select == Select::Partial;
        self.show_term_suggest();
    }

    fn show_term_suggest(&mut self) {
        let state = &self.bottom.suggest;
        let Some(prompt) = state.prompt.as_ref() else {
            return;
        };
        let grid = self.bottom.bounds[self.bottom.side()];
        let Some(mut view) = ui::TermSuggest::new(
            state.serial,
            grid,
            self.bottom.metrics,
            (prompt.row, prompt.col),
            grid.x - self.bottom.grid_bounds(self.bottom.side()).x,
            &state.items,
            state.selected,
            state.partial,
            state.details,
        ) else {
            self.hide_term_suggest();
            return;
        };
        // Workspace settings can enable both automatic suggestions and
        // initial selection. Require a user gesture before Enter can run
        // the suggested text in place of what the user typed.
        view.run_on_enter = view.footer
            && (state.explicit || state.navigated)
            && !state.partial
            && state
                .selected
                .and_then(|i| state.items.get(i))
                .is_some_and(|item| state.settings.run.matches(prompt, item));
        set(self.ui.term_suggest, Some(view));
    }

    pub(in crate::app) fn term_suggest_details(&mut self, id: u64) {
        if self.bottom.suggest.serial != id || !self.term_suggest_active() {
            return;
        }
        self.bottom.suggest.details = !self.bottom.suggest.details;
        self.show_term_suggest();
        self.focus(Focus::Terminal);
    }

    pub(in crate::app) fn move_term_suggest(&mut self, delta: isize) {
        let state = &mut self.bottom.suggest;
        let len = state.items.len();
        if len == 0 {
            return;
        }
        let index = match state.selected {
            Some(i) if delta.unsigned_abs() == 1 => {
                (i as isize + delta).rem_euclid(len as isize) as usize
            }
            Some(i) => i.saturating_add_signed(delta).min(len - 1),
            None if delta < 0 => len - 1,
            None => 0,
        };
        state.selected = Some(index);
        state.navigated = true;
        state.partial = false;
        self.show_term_suggest();
    }

    pub(in crate::app) fn accept_term_suggest(&mut self, id: u64, index: usize) {
        self.apply_term_suggest(id, index, false);
    }

    fn apply_term_suggest(&mut self, id: u64, index: usize, enter: bool) {
        let state = &self.bottom.suggest;
        if state.serial != id || !self.term_suggest_active() {
            return;
        }
        let (Some(prompt), Some(item)) = (&state.prompt, state.items.get(index)) else {
            return;
        };
        let Some(term) = self.bottom.term() else {
            return;
        };
        // Enter is allowed to submit only the row advertised as runnable.
        // Tab and mouse actions always take the insertion path.
        let run = enter
            && self.ui.term_suggest.with_untracked(|view| {
                view.as_ref()
                    .is_some_and(|v| v.serial == id && v.selected == Some(index) && v.run_on_enter)
            });
        let trailing = !run && item.kind != Kind::Inline && state.settings.trailing;
        let more = trailing || (!run && item.kind == Kind::Folder);
        let echo = more.then(|| Echo {
            before: prompt.clone(),
            force: true,
            at: Instant::now(),
        });
        let session = state.session;
        let result = term.accept_completion(prompt, item, trailing, run);
        if result.is_ok() {
            self.bottom.tabs[self.bottom.active].manual_input();
        }
        self.hide_term_suggest();
        match result {
            Ok(()) if more => {
                self.bottom.suggest.session = session;
                self.bottom.suggest.awaiting = echo;
            }
            Ok(()) => {}
            Err(e) => self.status(e),
        }
        self.focus(Focus::Terminal);
    }

    pub(in crate::app) fn term_suggest_key(&mut self, key: &Key, repeat: bool) -> bool {
        if key == &Key::Named(K::Escape) && self.bottom.suggest.session.is_some() {
            self.hide_term_suggest();
            return true;
        }
        let Some((id, page)) = self.ui.term_suggest.with_untracked(|view| {
            view.as_ref()
                .map(|v| (v.serial, v.rows.len().max(1) as isize))
        }) else {
            return false;
        };
        match key {
            Key::Named(K::ArrowDown) => self.move_term_suggest(1),
            Key::Named(K::ArrowUp) => self.move_term_suggest(-1),
            Key::Named(K::PageDown) => self.move_term_suggest(page),
            Key::Named(K::PageUp) => self.move_term_suggest(-page),
            Key::Named(k @ (K::Tab | K::Enter)) => {
                let enter = *k == K::Enter;
                let state = &self.bottom.suggest;
                if let Some(i) = state.selected
                    && (!enter || !state.partial)
                {
                    if !repeat {
                        self.apply_term_suggest(id, i, enter);
                    }
                } else {
                    self.hide_term_suggest();
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    pub(in crate::app) fn term_suggest_shortcut(&mut self, repeat: bool) -> bool {
        if !self.bottom.suggest.settings.enabled {
            return false;
        }
        if let Some(id) = self
            .ui
            .term_suggest
            .with_untracked(|v| v.as_ref().map(|s| s.serial))
        {
            if !repeat {
                self.term_suggest_details(id);
            }
        } else if self
            .bottom
            .term()
            .and_then(|term| term.completion_prompt())
            .is_some()
        {
            if !repeat && let Err(e) = self.trigger_term_suggest() {
                self.status(e);
            }
        } else {
            return false;
        }
        true
    }
}
