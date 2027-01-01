//! Stateful bottom panel. Search and pagination only depend on the bounded
//! transcript. Editing a draft or changing a filter never evaluates code.
use super::*;
use crate::console::{Category, Options, Results, View, filter_entries, search};
use dap::{ConsoleEntry, ConsoleKind};
use wingy::keyboard::{Key, ModifiersState, NamedKey as K};

const PAGE: usize = 100;
const LINE: f64 = 22.;

// Filter and expression edits have separate quiet periods. The worker
// receives only tokens and exits when the owning console state is dropped.
fn debounce(bus: Bus, delay: u64, event: fn(u64) -> Message) -> mpsc::Sender<u64> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(mut token) = rx.recv() {
            loop {
                match rx.recv_timeout(std::time::Duration::from_millis(delay)) {
                    Ok(next) => token = next,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        bus.post(event(token));
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    });
    tx
}
#[path = "debug_console_filter.rs"]
mod filter;
#[path = "debug_console_suggest.rs"]
mod suggest;
#[cfg(test)]
#[path = "debug_console_tests.rs"]
mod tests;

#[derive(Default)]
pub(in crate::app) struct ConsolePanel {
    filters: filter::State,
    sequence: u64,
    timer: Option<mpsc::Sender<u64>>,
    suggest: Option<suggest::Session>,
    epoch: u64,
    cleared: u64,
    options: Options,
    results: Results,
    current: Option<(u64, usize)>,
    error: Option<String>,
    start: usize,
    pinned: bool,
    recall: Option<usize>,
    draft: String,
    draft_epoch: Option<u64>,
}

#[derive(Clone, Copy)]
enum Reveal {
    Keep,
    Tail,
    Hit,
    Top,
}

impl ConsolePanel {
    fn next_token(&mut self) -> u64 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }
    fn default_options() -> Options {
        Options {
            source: true,
            ..Default::default()
        }
    }
    pub(in crate::app) fn new() -> Self {
        Self {
            options: Self::default_options(),
            ..Default::default()
        }
    }
    fn page(&self) -> &[crate::console::Row] {
        let start = self.start.min(self.results.rows.len());
        &self.results.rows[start..(start + PAGE).min(self.results.rows.len())]
    }
    fn current_row(&self) -> Option<usize> {
        let (id, _) = self.current?;
        self.results
            .rows
            .binary_search_by_key(&id, |r| r.entry.id)
            .ok()
    }
    fn find(&mut self, entries: &[ConsoleEntry], query: &str, restart: bool) -> Reveal {
        let anchor = self.page().first().map(|r| r.entry.id);
        self.error = None;
        let entries = filter_entries(entries, &self.filters.saved.value);
        self.results = search(&entries, query, self.options).unwrap_or_else(|err| {
            self.error = Some(err);
            search(&entries, "", self.options).unwrap_or_default()
        });
        self.current = self
            .results
            .navigate(if restart { None } else { self.current }, 0);
        if restart && !query.is_empty() {
            self.start = 0;
            self.pinned = true;
            return if self.current.is_some() {
                Reveal::Hit
            } else {
                Reveal::Top
            };
        }
        if !self.pinned {
            return Reveal::Tail;
        }
        if let Some(id) = anchor {
            self.start = self.results.rows.partition_point(|r| r.entry.id < id);
        }
        self.start = self.start.min(self.results.rows.len().saturating_sub(1));
        Reveal::Keep
    }
    fn message(&self, query: &str) -> String {
        if let Some(error) = &self.error {
            return error.clone();
        }
        let total = self.results.rows.len();
        let count = if total > PAGE {
            format!(
                "{}–{} / {total}",
                self.start + 1,
                self.start + self.page().len()
            )
        } else {
            format!("{total} rows")
        };
        if query.is_empty() {
            return count;
        }
        let i = self
            .current
            .and_then(|key| self.results.hits.binary_search(&key).ok())
            .map_or(0, |i| i + 1);
        format!("{i}/{}  ·  {count}", self.results.hits.len())
    }
}

fn copy_line(entry: &ConsoleEntry) -> String {
    let prefix = match entry.kind {
        ConsoleKind::Input => "> ",
        ConsoleKind::Error => "Error: ",
        _ => "",
    };
    let mut line = format!("{prefix}{}", entry.text);
    if entry.count > 1 {
        line.push_str(&format!(" ×{}", entry.count));
    }
    if let Some(loc) = &entry.source {
        line.push_str(&format!(
            "  {}:{}:{}",
            loc.path.display(),
            loc.line,
            loc.column
        ));
    }
    line
}

impl App {
    pub(in crate::app) fn console_visible(&self) -> bool {
        self.ui.tools.panel_kind.get_untracked() == "console"
    }

    pub(super) fn reset_console(&mut self, workspace: bool) {
        self.dismiss_console_suggestions();
        let ui = self.ui.debug.console;
        let p = &mut self.console;
        *p = ConsolePanel {
            sequence: p.sequence,
            epoch: p.epoch.wrapping_add(1),
            options: if workspace {
                ConsolePanel::default_options()
            } else {
                p.options
            },
            filters: if workspace {
                Default::default()
            } else {
                std::mem::take(&mut p.filters)
            },
            ..Default::default()
        };
        set(ui.expression, String::new());
        if workspace {
            set(ui.query, String::new());
            set(ui.filter_text, String::new());
            set(ui.filter_open, false);
            if self.console_visible() {
                set(self.ui.tools.panel_kind, String::new());
                self.focus(Focus::Code);
            }
        }
        ui.update(View::default());
    }

    pub(super) fn discard_cleared_console(&self, state: &mut dap::Snapshot) {
        if state.console_cleared < self.console.cleared {
            // A snapshot can already be in the UI queue when Clear is pressed.
            // Until the worker acknowledges, even a newer row can contain
            // the old prefix of a partial line. Let the worker split it.
            if state.phase == Phase::Ended {
                Arc::make_mut(&mut state.console).retain(|line| line.id > self.console.cleared);
            } else {
                state.console = self.debug.state.console.clone();
            }
            state.output.clear();
        }
    }

    pub(super) fn console_snapshot(&mut self, changed: bool) {
        if changed {
            self.dismiss_console_suggestions();
            self.console.epoch = self.console.epoch.wrapping_add(1);
        }
        if self.console_visible() {
            let reveal = self.console.find(
                &self.debug.state.console,
                &self.ui.debug.console.query.get_untracked(),
                false,
            );
            self.paint_console(reveal);
        }
    }

    fn paint_console(&mut self, reveal: Reveal) {
        let ui = self.ui.debug.console;
        let p = &mut self.console;
        let total = p.results.rows.len();
        let target = match reveal {
            Reveal::Keep => None,
            Reveal::Top => Some(0),
            Reveal::Tail => {
                p.start = total.saturating_sub(PAGE);
                Some(total.saturating_sub(p.start))
            }
            Reveal::Hit => p.current_row().map(|i| {
                if i < p.start || i >= p.start + PAGE {
                    p.start = i / PAGE * PAGE;
                }
                (i - p.start).saturating_sub(1)
            }),
        };
        let can_eval = selected(&self.debug.state).is_some()
            && !self.debug.state.motion_pending
            && self.debug.client.is_some();
        let stale = p.draft_epoch.is_some_and(|epoch| epoch != p.epoch)
            && ui.expression.with_untracked(|s| !s.is_empty());
        let message = if stale && self.focus == Focus::Console {
            "Frame changed · edit input".into()
        } else {
            p.message(&ui.query.get_untracked())
        };
        ui.update(View {
            epoch: p.epoch,
            rows: p.page().to_vec(),
            options: p.options,
            message,
            error: p.error.is_some() || (stale && self.focus == Focus::Console),
            can_eval: can_eval && !stale,
            can_navigate: p.current.is_some(),
            follow: !p.pinned,
            older: p.start > 0,
            newer: p.start + PAGE < total,
        });
        if let Some(row) = target
            && let Some(node) = ui.list.get_untracked()
        {
            let x = if matches!(reveal, Reveal::Hit) {
                ui.offset()
            } else {
                0.
            };
            let _ = self.scope.action(glory::render::Action::ScrollTo {
                node,
                x,
                y: row as f64 * LINE,
            });
        }
    }

    pub(in crate::app) fn console_changed(&mut self, field: Focus) {
        if !self.console_visible() {
            return;
        }
        let ui = self.ui.debug.console;
        if field == Focus::ConsoleFilter {
            self.queue_console_filter();
        } else if field == Focus::ConsoleFind {
            let query = ui.query.get_untracked();
            if query.is_empty() {
                self.console.pinned = false;
            }
            let reveal = self.console.find(&self.debug.state.console, &query, true);
            self.paint_console(reveal);
        } else {
            let p = &mut self.console;
            p.recall = None;
            p.draft.clear();
            p.draft_epoch = Some(p.epoch);
            self.paint_console(Reveal::Keep);
            self.request_console_suggestions(false);
        }
    }

    pub(super) fn evaluate_console(
        &mut self,
        stop_id: u64,
        frame: i64,
        value: &str,
    ) -> Result<(), String> {
        if value.is_empty() || value.len() > 4096 || value.contains(['\r', '\n', '\0']) {
            return Err("Enter a single expression of up to 4096 bytes".into());
        }
        let state = &self.debug.state;
        if state.motion_pending
            || state.stop_id != stop_id
            || selected(state).is_none_or(|f| f.id != frame)
        {
            return Err("Pause the program and select a stack frame first".into());
        }
        self.debug_control(Control::Console {
            stop_id,
            frame,
            expression: value.to_owned(),
        })?;
        self.debug.history.retain(|s| s != value);
        self.debug.history.insert(0, value.to_owned());
        self.debug.history.truncate(30);
        self.console.recall = None;
        Ok(())
    }

    fn console_history(&mut self, previous: bool) {
        let p = &mut self.console;
        let history = &self.debug.history;
        if history.is_empty() {
            return;
        }
        let ui = self.ui.debug.console;
        p.recall = match (p.recall, previous) {
            (None, true) => {
                p.draft = ui.expression.get_untracked();
                Some(0)
            }
            (None, false) => return,
            (Some(i), true) => Some((i + 1).min(history.len() - 1)),
            (Some(i), false) => i.checked_sub(1),
        };
        set(
            ui.expression,
            p.recall
                .map_or_else(|| p.draft.clone(), |i| history[i].clone()),
        );
        p.draft_epoch = Some(p.epoch);
        self.paint_console(Reveal::Keep);
    }

    fn clear_console(&mut self) -> Result<(), String> {
        let state = &mut self.debug.state;
        let through = state
            .console
            .last()
            .map_or(self.console.cleared, |line| line.id);
        if let Some(client) = &self.debug.client {
            client.send(Control::ClearConsole { through })?;
        }
        self.console.cleared = through;
        self.console.start = 0;
        self.console.current = None;
        self.console.pinned = false;
        state.console = Default::default();
        state.console_cleared = through;
        state.output.clear();
        self.debug_sidebar();
        self.console_snapshot(false);
        Ok(())
    }

    pub(super) fn console_copy_text(&self, id: Option<u64>) -> Result<String, String> {
        let p = &self.console;
        let content = if let Some(id) = id {
            let row = p
                .page()
                .iter()
                .find(|r| r.entry.id == id)
                .ok_or("Console row expired")?;
            copy_line(&row.entry)
        } else {
            let result = search(
                &filter_entries(&self.debug.state.console, &p.filters.saved.value),
                &self.ui.debug.console.query.get_untracked(),
                p.options,
            )?;
            if result.rows.is_empty() {
                return Err("No console output to copy".into());
            }
            result
                .rows
                .iter()
                .map(|row| copy_line(&row.entry))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(content)
    }
    fn copy_console(&self, id: Option<u64>) -> Result<(), String> {
        let content = self.console_copy_text(id)?;
        arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(content))
            .map_err(|e| format!("Clipboard: {e}"))?;
        self.status("Console output copied");
        Ok(())
    }

    pub(in crate::app) fn console_command(&mut self, cmd: &str) -> Result<(), String> {
        self.dismiss_console_suggestions();
        match cmd {
            "debugConsoleClear" => return self.clear_console(),
            "debugConsoleCopy" => return self.copy_console(None),
            _ => (),
        }
        let ui = self.ui.debug.console;
        let find = matches!(
            cmd,
            "debugConsoleFind" | "debugConsoleFuzzy" | "debugConsoleFindFiles"
        );
        if cmd == "debugConsoleFilter" {
            set(ui.filter_open, true);
        }
        if !self.console_visible() {
            self.console.epoch = self.console.epoch.wrapping_add(1);
            // A panel toggle alone does not invalidate a pending expression.
            if self.console.draft_epoch == Some(self.console.epoch.wrapping_sub(1)) {
                self.console.draft_epoch = Some(self.console.epoch);
            }
            set(self.ui.tools.panel_kind, "console".into());
            self.suspend_terminal_panel();
        }
        let reveal = self
            .console
            .find(&self.debug.state.console, &ui.query.get_untracked(), false);
        self.paint_console(if find && self.console.current.is_some() {
            Reveal::Hit
        } else {
            reveal
        });
        self.focus(if cmd == "debugConsoleFilter" {
            Focus::ConsoleFilter
        } else if find {
            Focus::ConsoleFind
        } else {
            Focus::Console
        });
        self.render(false);
        match cmd {
            "debugConsoleSuggest" => self.request_console_suggestions(true),
            "debugConsoleClearFilterHistory" => {
                return self.console_action(self.console.epoch, None, "clearHistory");
            }
            "debugConsoleFuzzy" => return self.console_action(self.console.epoch, None, "fuzzy"),
            "debugConsoleFindFiles" => {
                return self.console_action(self.console.epoch, None, "sourceFind");
            }
            _ => (),
        }
        Ok(())
    }

    pub(in crate::app) fn console_action(
        &mut self,
        epoch: u64,
        id: Option<u64>,
        op: &str,
    ) -> Result<(), String> {
        if self.console.epoch != epoch
            || !self.console_visible()
            || !self.ui.palette.get_untracked().is_empty()
        {
            return Ok(());
        }
        if op == "suggest" {
            self.focus(Focus::Console);
            self.request_console_suggestions(true);
            return Ok(());
        }
        self.dismiss_console_suggestions();
        if matches!(
            op,
            "showFilter"
                | "clearFilter"
                | "clearHistory"
                | "prevFilter"
                | "nextFilter"
                | "applyFilter"
        ) {
            self.console_filter_action(op);
            return Ok(());
        }
        let p = &mut self.console;
        let ui = self.ui.debug.console;
        let mut reveal = Reveal::Keep;
        let mut focus = Focus::ConsoleFind;
        match op {
            "source" => {
                let Some(loc) = p
                    .page()
                    .iter()
                    .find(|r| Some(r.entry.id) == id)
                    .and_then(|r| r.entry.source.clone())
                else {
                    return Ok(());
                };
                if let Some(script) = loc.script {
                    return self.open_console_source(script, loc.line, loc.column);
                }
                let path = self.root.join(loc.path);
                if !path.is_file() {
                    return Err(format!("Source file not found: {}", path.display()));
                }
                let path = dunce::canonicalize(path).map_err(|e| e.to_string())?;
                self.navigate(crate::language::Location {
                    path,
                    line: loc.line.max(1),
                    column: loc.column.max(1),
                });
                return Ok(());
            }
            "copy" => return self.copy_console(id),
            "clear" => {
                self.clear_console()?;
                self.focus(Focus::Console);
                return Ok(());
            }
            "eval" => {
                if p.draft_epoch.is_some_and(|e| e != epoch) {
                    return Err("Stack frame changed. Review and edit the expression first".into());
                }
                let value = ui.expression.get_untracked();
                let state = &self.debug.state;
                let frame = selected(state)
                    .ok_or("Pause the program and select a stack frame first")?
                    .id;
                self.evaluate_console(state.stop_id, frame, value.trim())?;
                set(ui.expression, String::new());
                self.console.draft.clear();
                self.console.draft_epoch = None;
                self.console.pinned = false;
                focus = Focus::Console;
                reveal = Reveal::Tail;
            }
            "prev" | "next" => {
                p.current = p
                    .results
                    .navigate(p.current, if op == "prev" { -1 } else { 1 });
                if p.current.is_some() {
                    p.pinned = true;
                    reveal = Reveal::Hit;
                }
            }
            "older" | "newer" => {
                if op == "older" {
                    p.start = p.start.saturating_sub(PAGE);
                } else if p.start + PAGE < p.results.rows.len() {
                    p.start += PAGE;
                }
                p.pinned = true;
                reveal = Reveal::Top;
            }
            "follow" => {
                p.pinned = !p.pinned;
                if !p.pinned {
                    reveal = Reveal::Tail;
                }
            }
            "case" | "regex" | "filter" | "category" | "fuzzy" | "sourceFind" => {
                let o = &mut p.options;
                match op {
                    "case" => o.case = !o.case,
                    "regex" => {
                        o.regex = !o.regex;
                        o.fuzzy = false;
                    }
                    "fuzzy" => {
                        o.fuzzy = !o.fuzzy;
                        o.regex = false;
                    }
                    "sourceFind" => o.source = !o.source,
                    "filter" => o.filter = !o.filter,
                    _ => {
                        o.category = match o.category {
                            Category::All => Category::Stdout,
                            Category::Stdout => Category::Stderr,
                            Category::Stderr => Category::Console,
                            Category::Console => Category::Repl,
                            Category::Repl => Category::All,
                        }
                    }
                }
                p.start = 0;
                reveal = p.find(&self.debug.state.console, &ui.query.get_untracked(), true);
            }
            _ => return Ok(()),
        }
        self.paint_console(reveal);
        self.focus(focus);
        Ok(())
    }

    pub(in crate::app) fn console_key(
        &mut self,
        key: &Key,
        mods: ModifiersState,
        repeat: bool,
    ) -> bool {
        let find = self.focus == Focus::ConsoleFind;
        let filter = self.focus == Focus::ConsoleFilter;
        if self.focus == Focus::Console && self.console_suggestion_key(key, mods, repeat) {
            return true;
        }
        let ctrl = mods.control_key() || mods.meta_key();
        let shift = mods.shift_key();
        let op = match key {
            Key::Named(K::Enter) if ctrl && find => {
                if !repeat {
                    let id = self.console.current.map(|(id, _)| id);
                    if self
                        .console
                        .page()
                        .iter()
                        .any(|r| Some(r.entry.id) == id && r.entry.source.is_some())
                    {
                        if let Err(e) = self.console_action(self.console.epoch, id, "source") {
                            self.status(e);
                        }
                    } else {
                        self.status("No source location for the selected console match");
                    }
                }
                return true;
            }
            Key::Named(K::Escape) if filter => "showFilter",
            Key::Named(K::Enter) if filter => "applyFilter",
            Key::Named(K::ArrowUp) if filter => "prevFilter",
            Key::Named(K::ArrowDown) if filter => "nextFilter",
            Key::Named(K::Tab) if filter => {
                self.focus(if shift {
                    Focus::ConsoleFind
                } else {
                    Focus::Console
                });
                return true;
            }
            Key::Named(K::Escape) if find => {
                set(self.ui.debug.console.query, String::new());
                self.console_changed(Focus::ConsoleFind);
                self.focus(Focus::Console);
                return true;
            }
            Key::Named(K::Escape) => {
                let _ = self.panel_command("hidePanel");
                return true;
            }
            Key::Named(K::Tab) => {
                self.focus(if find {
                    Focus::Console
                } else {
                    Focus::ConsoleFind
                });
                return true;
            }
            Key::Named(K::ArrowUp | K::ArrowDown) if !find => {
                self.console_history(*key == K::ArrowUp);
                return true;
            }
            Key::Named(K::Enter) if !find => "eval",
            Key::Named(K::Enter | K::F3) => {
                if shift {
                    "prev"
                } else {
                    "next"
                }
            }
            Key::Named(K::PageUp) if ctrl => "older",
            Key::Named(K::PageDown) if ctrl => "newer",
            Key::Character(s) if ctrl && mods.alt_key() && s.eq_ignore_ascii_case("f") => {
                "showFilter"
            }
            Key::Character(s) if ctrl && s.eq_ignore_ascii_case("f") => {
                self.focus(Focus::ConsoleFind);
                return true;
            }
            Key::Character(s) if ctrl && s.eq_ignore_ascii_case("l") => "clear",
            Key::Character(s) if mods.alt_key() && !ctrl && s.eq_ignore_ascii_case("c") => "case",
            Key::Character(s) if mods.alt_key() && !ctrl && s.eq_ignore_ascii_case("r") => "regex",
            Key::Character(s) if mods.alt_key() && !ctrl && s.eq_ignore_ascii_case("f") => "fuzzy",
            Key::Character(s) if mods.alt_key() && !ctrl && s.eq_ignore_ascii_case("s") => {
                "sourceFind"
            }
            _ => return false,
        };
        if !(repeat
            && matches!(
                op,
                "eval"
                    | "clear"
                    | "case"
                    | "regex"
                    | "fuzzy"
                    | "sourceFind"
                    | "showFilter"
                    | "applyFilter"
            ))
            && let Err(e) = self.console_action(self.console.epoch, None, op)
        {
            self.status(e);
        }
        true
    }
}
