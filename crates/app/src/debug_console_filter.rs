//! Workspace output filtering is separate from transient Find and REPL input.
use super::*;
use devet_storage::ConsoleFilter;

fn valid_filter(value: &str) -> bool {
    value.len() <= 4096 && !value.contains(['\r', '\n', '\0'])
}

#[derive(Default)]
pub(super) struct State {
    pub(super) saved: ConsoleFilter,
    timer: Option<mpsc::Sender<u64>>,
    pending: Option<u64>,
    // Recalling history must not reorder it or lose a partially typed filter.
    navigation: Option<(usize, String)>,
}

impl State {
    fn recall(&mut self, previous: bool, draft: String) -> Option<String> {
        let history = &self.saved.history;
        if history.is_empty() {
            return None;
        }
        let (index, original) = match (self.navigation.take(), previous) {
            (None, false) => return None,
            (None, true) => {
                let i = usize::from(history.first() == Some(&draft));
                if i == history.len() {
                    return None;
                }
                (i, draft)
            }
            (Some((i, draft)), true) => ((i + 1).min(history.len() - 1), draft),
            (Some((0, draft)), false) => return Some(draft),
            (Some((i, draft)), false) => (i - 1, draft),
        };
        self.navigation = Some((index, original));
        Some(history[index].clone())
    }
}

impl App {
    pub(in crate::app) fn saved_console_filter(&self) -> ConsoleFilter {
        let filters = &self.console.filters;
        let mut saved = filters.saved.clone();
        if filters.pending.is_some() {
            let value = self.ui.debug.console.filter_text.get_untracked();
            if valid_filter(&value) {
                saved.record(&value);
            }
        }
        saved
    }

    pub(in crate::app) fn restore_console_filter(&mut self, saved: ConsoleFilter) {
        let ui = self.ui.debug.console;
        set(ui.filter_text, saved.value.clone());
        set(ui.filter_open, !saved.value.is_empty());
        self.console.filters = State {
            saved,
            ..Default::default()
        };
        if self.console_visible() {
            self.refilter_console();
        }
    }

    pub(super) fn queue_console_filter(&mut self) {
        let ui = self.ui.debug.console;
        if !ui.filter_open.get_untracked() {
            return;
        }
        let token = self.console.next_token();
        let filters = &mut self.console.filters;
        filters.navigation = None;
        filters.pending = Some(token);
        if ui.filter_text.with_untracked(String::is_empty) {
            self.console_filter_due(token);
            return;
        }
        let _ = filters
            .timer
            .get_or_insert_with(|| debounce(self.bus.clone(), 300, Message::ConsoleFilterDue))
            .send(token);
    }

    pub(in crate::app) fn console_filter_due(&mut self, token: u64) {
        let filters = &mut self.console.filters;
        if filters.pending != Some(token) {
            return;
        }
        filters.pending = None;
        let ui = self.ui.debug.console;
        let value = ui.filter_text.get_untracked();
        if !valid_filter(&value) {
            set(ui.filter_text, filters.saved.value.clone());
            self.status("Filter unchanged · use one line of up to 4096 bytes");
            return;
        }
        filters.saved.record(&value);
        self.refilter_console();
    }

    fn refilter_console(&mut self) {
        if !self.console_visible() {
            return;
        }
        let query = self.ui.debug.console.query.get_untracked();
        let panel = &mut self.console;
        panel.start = 0;
        panel.pinned = !query.is_empty();
        let reveal = panel.find(&self.debug.state.console, &query, true);
        self.paint_console(reveal);
    }

    pub(super) fn console_filter_action(&mut self, op: &str) {
        let ui = self.ui.debug.console;
        match op {
            "showFilter" => {
                let open = !ui.filter_open.get_untracked();
                if !open && let Some(token) = self.console.filters.pending {
                    self.console_filter_due(token);
                }
                set(ui.filter_open, open);
                self.focus(if open {
                    Focus::ConsoleFilter
                } else {
                    Focus::Console
                });
                return;
            }
            "prevFilter" | "nextFilter" => {
                let filters = &mut self.console.filters;
                let draft = ui.filter_text.get_untracked();
                if !valid_filter(&draft) {
                    return;
                }
                let Some(value) = filters.recall(op == "prevFilter", draft) else {
                    return;
                };
                filters.pending = None;
                filters.saved.value = value.clone();
                set(ui.filter_text, value);
                self.refilter_console();
            }
            "clearHistory" | "clearFilter" => {
                let filters = &mut self.console.filters;
                filters.pending = None;
                filters.navigation = None;
                if op == "clearHistory" {
                    filters.saved.clear();
                } else {
                    filters.saved.record("");
                }
                set(ui.filter_text, String::new());
                self.refilter_console();
                if op == "clearHistory" {
                    self.remember();
                    self.status("Console output filter history cleared");
                }
            }
            "applyFilter" => {
                let token = self.console.next_token();
                self.console.filters.pending = Some(token);
                self.console.filters.navigation = None;
                self.console_filter_due(token);
            }
            _ => return,
        }
        set(ui.filter_open, true);
        self.focus(Focus::ConsoleFilter);
    }
}
