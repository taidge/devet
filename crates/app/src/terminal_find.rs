//! Independent find state per PTY, with one background scan in flight per
//! session. A viewport scroll does not change the content revision.
use super::*;
use crate::terminal::{
    self,
    search::{self, Direction, SearchOptions},
};

pub(in crate::app) struct SearchDone {
    session: u64,
    generation: u64,
    revision: u64,
    matches: Result<Vec<terminal::Hit>, String>,
}

#[derive(Default)]
pub(super) struct Finder {
    open: bool,
    query: String,
    options: SearchOptions,
    generation: u64,
    busy: bool,
    revision: Option<u64>,
    hits: Vec<terminal::Hit>,
    current: Option<usize>,
    request: Option<Direction>,
    error: String,
}

impl Finder {
    pub(super) fn window_changed(&mut self) {
        // In-flight scan completions are addressed to the old window.
        // Retain the query, options and results and let the new owner rescan.
        self.busy = false;
        self.retention_changed();
    }

    pub(super) fn highlights(&self, revision: u64) -> (&[terminal::Hit], Option<usize>) {
        if self.open && self.revision == Some(revision) {
            (&self.hits, self.current)
        } else {
            (&[], None)
        }
    }

    fn invalidate(&mut self) {
        self.generation += 1;
        self.revision = None;
        self.hits.clear();
        self.current = None;
        self.request = None;
        self.error.clear();
    }

    pub(super) fn retention_changed(&mut self) {
        // The normal revision gate hides obsolete hits immediately. Keep the
        // old match as an anchor for the next scan, so a settings edit never
        // jumps to the last match. A pending scan will start its replacement
        // when its response arrives, preserving one worker per terminal.
        self.generation += 1;
        self.request = None;
    }

    fn step(&mut self, direction: Direction) {
        let origin = match direction {
            Direction::Previous => (usize::MAX, 0),
            Direction::Next => (0, 0),
        };
        self.current = search::next_index(&self.hits, self.current, origin, direction);
    }

    fn count(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        if self.busy {
            return "Searching…".into();
        }
        let total = self.hits.len();
        let suffix = if total >= search::HIGHLIGHT_LIMIT {
            "+"
        } else {
            ""
        };
        format!("{} of {total}{suffix}", self.current.map_or(0, |i| i + 1))
    }
}

impl Session {
    fn show_hit(&self, pane_width: f64, metrics: Metrics) {
        let Some(hit) = self.find.current.and_then(|i| self.find.hits.get(i)) else {
            return;
        };
        let frame = self.term.frame();
        if self.find.revision != Some(frame.revision) {
            return;
        }
        self.reveal_hit_columns(*hit, pane_width, metrics);
        let rows = frame.lines.len();
        if hit.start.0 < frame.top || hit.end.0 >= frame.top + rows {
            let margin = rows.saturating_sub(hit.end.0 - hit.start.0 + 1) / 2;
            self.term
                .reveal(hit.start.0.saturating_sub(margin), frame.revision);
        }
    }
}

impl App {
    fn find_feedback(&self) {
        let ui = self.ui.tools.find;
        if let Some(tab) = self.bottom.current() {
            set(ui.count, tab.find.count());
            set(ui.error, tab.find.error.clone());
        }
    }

    pub(super) fn sync_term_find(&mut self) {
        let ui = self.ui.tools.find;
        let Some(tab) = self
            .bottom
            .current()
            .filter(|_| self.active_terminal_visible())
        else {
            set(ui.open, false);
            return;
        };
        set(ui.open, tab.find.open);
        set(ui.query, tab.find.query.clone());
        set(ui.options, tab.find.options);
        self.refresh_term_find(self.bottom.active);
        self.find_feedback();
    }

    pub(in crate::app) fn term_query_changed(&mut self) {
        if !self.active_terminal_visible() {
            return;
        }
        let query = self.ui.tools.find.query.get_untracked();
        let Some(tab) = self.bottom.tabs.get_mut(self.bottom.active) else {
            return;
        };
        if !tab.find.open || query == tab.find.query {
            return;
        }
        tab.term.cancel_smooth_scroll();
        tab.find.query = query;
        tab.find.invalidate();
        if tab.exit.is_some() {
            self.schedule_terminal_timeout();
        }
        self.refresh_term_find(self.bottom.active);
        self.find_feedback();
        self.term_frame();
    }

    pub(super) fn refresh_term_find(&mut self, index: usize) {
        if !self.terminal_index_visible(index) {
            return;
        }
        let Some(tab) = self.bottom.tabs.get_mut(index) else {
            return;
        };
        let find = &mut tab.find;
        if !find.open
            || find.query.is_empty()
            || find.busy
            || find.revision == Some(tab.term.revision())
        {
            return;
        }
        let generation = find.generation;
        let session = tab.id;
        let source = tab.term.source();
        let query = find.query.clone();
        let options = find.options;
        let bus = self.bus.clone();
        find.busy = true;
        let task = thread::Builder::new()
            .name("devet-terminal-find".into())
            .spawn(move || {
                // Coalesce bursts of PTY output before capturing a snapshot.
                thread::sleep(Duration::from_millis(55));
                let mut buffer = source.capture();
                let revision = buffer.revision();
                let matches = search::find_matches(&mut buffer, &query, options);
                bus.post(Message::TermHits(SearchDone {
                    session,
                    generation,
                    revision,
                    matches,
                }));
            });
        if let Err(err) = task {
            find.busy = false;
            find.error = err.to_string();
        }
        if index == self.bottom.active {
            self.find_feedback();
        }
    }

    pub(in crate::app) fn term_search_done(&mut self, result: SearchDone) {
        let Some(index) = self.bottom.tabs.iter().position(|s| s.id == result.session) else {
            return;
        };
        let pane_width = self.bottom.bounds[self.bottom.side()].width;
        let tab = &mut self.bottom.tabs[index];
        let find = &mut tab.find;
        find.busy = false;
        if find.open
            && find.generation == result.generation
            && result.revision == tab.term.revision()
        {
            let previous = find.current.and_then(|i| find.hits.get(i)).copied();
            let reveal = find.revision.is_none() || find.request.is_some();
            find.revision = Some(result.revision);
            find.error.clear();
            find.hits = result.matches.unwrap_or_else(|error| {
                find.error = error;
                vec![]
            });
            find.current = previous.and_then(|hit| find.hits.iter().position(|h| *h == hit));
            if let Some(direction) = find.request.take() {
                find.step(direction);
            } else if find.current.is_none() {
                find.step(Direction::Previous);
            }
            if reveal && self.bottom.active == index {
                tab.show_hit(pane_width, self.bottom.metrics);
            }
        }
        if self.terminal_index_visible(index) {
            self.refresh_term_find(index);
            if self.bottom.active == index {
                self.find_feedback();
            }
            self.term_frame();
        }
    }

    pub(in crate::app) fn term_find_command(&mut self, cmd: &str) -> Result<(), String> {
        if let Some(tab) = self.bottom.current() {
            self.stop_term_scroll(tab);
        }
        if cmd == "termMarkPrev" || cmd == "termMarkNext" {
            return self.jump_term_mark(cmd == "termMarkPrev");
        }
        if !self.active_terminal_visible() {
            if cmd == "termFindClose" {
                return Ok(());
            }
            self.panel_command("showTerminal")?;
            if self.bottom.current().is_none() {
                return Ok(());
            }
        }
        let seed = if cmd == "termFind" {
            self.term_selected_text()
                .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
        } else {
            None
        };
        self.clear_term_selection();
        self.term_query_changed();
        let pane_width = self.bottom.bounds[self.bottom.side()].width;
        let tab = &mut self.bottom.tabs[self.bottom.active];
        let find = &mut tab.find;
        find.open = cmd != "termFindClose";
        match cmd {
            "termFind" => {
                if let Some(text) = seed {
                    find.query = text;
                }
                find.invalidate();
            }
            "termFindClose" => find.invalidate(),
            "termPrev" | "termNext" => {
                let direction = if cmd == "termPrev" {
                    Direction::Previous
                } else {
                    Direction::Next
                };
                if find.revision == Some(tab.term.revision()) {
                    find.step(direction);
                    tab.show_hit(pane_width, self.bottom.metrics);
                } else {
                    find.request = Some(direction);
                }
            }
            _ => {
                match cmd {
                    "termCase" => find.options.case_sensitive ^= true,
                    "termWord" => find.options.whole_word ^= true,
                    "termRegex" => find.options.regex ^= true,
                    _ => return Err("Unknown terminal search command".into()),
                }
                find.invalidate();
            }
        }
        self.sync_term_find();
        self.focus(if cmd == "termFindClose" {
            Focus::Terminal
        } else {
            Focus::TermFind
        });
        self.term_frame();
        Ok(())
    }

    pub(in crate::app) fn reset_term_mark(&mut self, side: usize) {
        if let Some(index) = self.bottom.visible(side) {
            let tab = &mut self.bottom.tabs[index];
            tab.navigation.clear();
            tab.flash = None;
        }
    }

    fn jump_term_mark(&mut self, previous: bool) -> Result<(), String> {
        if self.bottom.term().is_none() {
            return Err("Open a terminal to navigate commands".into());
        }
        if !self.active_terminal_visible() {
            self.panel_command("showTerminal")?;
        }
        self.clear_term_selection();
        let tab = &mut self.bottom.tabs[self.bottom.active];
        let frame = tab.term.frame();
        let target = tab
            .navigation
            .step(&frame, previous)
            .ok_or("No command marks · Requires shell integration")?;
        let mark = frame
            .marks
            .iter()
            .find(|m| m.row == target && tab.navigation.at_command());
        tab.term
            .reveal(target.saturating_sub(frame.lines.len() / 2), frame.revision);
        tab.flash = mark.map(|m| m.row);
        let status = match mark {
            Some(m) => match m.exit {
                Some(code) => format!("Terminal command · Exit {code}"),
                None if m.executed.is_some() => "Terminal command · Running".into(),
                _ => "Terminal prompt".into(),
            },
            None if previous => "Top of terminal history".into(),
            None => "End of terminal history".into(),
        };
        self.flash_term_command();
        self.status(status);
        self.focus(Focus::Terminal);
        Ok(())
    }

    pub(super) fn flash_term_command(&mut self) {
        let tab = &mut self.bottom.tabs[self.bottom.active];
        tab.flash_token += 1;
        let (id, token) = (tab.id, tab.flash_token);
        if tab.flash.is_some() {
            let bus = self.bus.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(800));
                bus.post(Message::TermFlash(id, token));
            });
        }
    }

    pub(in crate::app) fn term_flash_done(&mut self, id: u64, token: u64) {
        if let Some(tab) = self
            .bottom
            .tabs
            .iter_mut()
            .find(|t| t.id == id && t.flash_token == token)
        {
            tab.flash = None;
            self.term_frame();
        }
    }
}
