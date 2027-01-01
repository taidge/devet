//! Console completion never evaluates an expression. Native caret queries,
//! adapter responses and rendered rows have independent version checks.
use super::*;
use crate::console::{
    SuggestRow,
    suggest::{Candidate, candidates},
};
use glory::render::TextSelection;

const PAGE_SIZE: usize = 5;
#[cfg(test)]
#[path = "debug_console_suggest_tests.rs"]
mod tests;

#[derive(PartialEq, Eq)]
enum Step {
    Caret,
    Adapter,
    Visible,
    Accept(usize),
}

pub(super) struct Session {
    token: u64,
    epoch: u64,
    session: u64,
    at: Option<dap::PausedAt>,
    input: String,
    cursor: usize,
    explicit: bool,
    step: Step,
    rows: u64,
    items: Vec<Candidate>,
    selected: usize,
    top: usize,
}

impl App {
    pub(in crate::app) fn dismiss_console_suggestions(&mut self) {
        if self.console.suggest.take().is_some() {
            set(self.ui.debug.console.suggestions, vec![]);
        }
    }

    fn current_suggestion(&self) -> Option<&Session> {
        let s = self.console.suggest.as_ref()?;
        let state = &self.debug.state;
        (self.focus == Focus::Console
            && self.console_visible()
            && self.ui.palette.get_untracked().is_empty()
            && s.epoch == self.console.epoch
            && s.session == state.session_id
            && s.at == state.paused_at()
            && self
                .ui
                .debug
                .console
                .expression
                .with_untracked(|value| value == &s.input))
        .then_some(s)
    }

    pub(in crate::app) fn request_console_suggestions(&mut self, explicit: bool) {
        self.dismiss_console_suggestions();
        if self.focus != Focus::Console
            || !self.console_visible()
            || !self.ui.palette.get_untracked().is_empty()
        {
            return;
        }
        let input = self.ui.debug.console.expression.get_untracked();
        if input.len() > 4096 || input.contains(['\0', '\r', '\n']) {
            if explicit {
                self.status("Use a single expression of up to 4096 bytes");
            }
            return;
        }
        if !explicit
            && (input.is_empty()
                || (self.debug.history.is_empty() && !self.debug.state.supports_completions))
        {
            return;
        }
        let token = self.console.next_token();
        self.console.suggest = Some(Session {
            token,
            epoch: self.console.epoch,
            session: self.debug.state.session_id,
            at: self.debug.state.paused_at(),
            input,
            cursor: 0,
            explicit,
            step: Step::Caret,
            rows: 0,
            items: vec![],
            selected: 0,
            top: 0,
        });
        if explicit {
            self.query_console_caret(token);
        } else {
            let timer = self
                .console
                .timer
                .get_or_insert_with(|| debounce(self.bus.clone(), 140, Message::ConsoleDue));
            let _ = timer.send(token);
        }
    }

    pub(in crate::app) fn query_console_caret(&mut self, token: u64) {
        if self.current_suggestion().is_none_or(|s| s.token != token) {
            return;
        }
        let bus = self.bus.clone();
        if let Some(node) = self.ui.debug.console.input.get_untracked() {
            let result = self.scope.request(Query::Selection(node), move |reply| {
                let range = match reply {
                    Ok(QueryValue::Selection { start, end }) => Some((start, end)),
                    _ => None,
                };
                bus.send(Action::ConsoleCaret(token, range));
            });
            if result.is_ok() {
                return;
            }
        }
        self.dismiss_console_suggestions();
    }

    pub(in crate::app) fn console_caret(&mut self, token: u64, range: Option<(usize, usize)>) {
        let Some(s) = self.current_suggestion().filter(|s| s.token == token) else {
            return;
        };
        let cursor = range.and_then(|(start, end)| {
            TextSelection {
                start,
                end,
                ..Default::default()
            }
            .byte_range(&s.input)
            .ok()
        });
        let Some(caret) = cursor.filter(|r| r.is_empty()).map(|r| r.start) else {
            if s.explicit {
                self.status("Place the caret in the expression to see suggestions");
            }
            self.dismiss_console_suggestions();
            return;
        };
        if let Step::Accept(index) = s.step {
            if s.cursor != caret {
                self.dismiss_console_suggestions();
                return;
            }
            let item = s.items[index].clone();
            self.apply_suggestion(item);
            return;
        }
        if s.step != Step::Caret {
            return;
        }
        let before = &s.input[..caret];
        let state = &self.debug.state;
        if !s.explicit
            && !before
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            && !state
                .completion_triggers
                .iter()
                .any(|t| !t.is_empty() && before.ends_with(t))
        {
            self.dismiss_console_suggestions();
            return;
        }
        let command =
            s.at.filter(|at| {
                at.frame.is_some()
                    && selected(state).is_some()
                    && state.supports_completions
                    && !state.motion_pending
                    && !self.debug.stopping
            })
            .map(|at| Control::ReplComplete {
                at,
                token,
                text: s.input.clone(),
                column_utf16: before.encode_utf16().count(),
            });
        let s = self.console.suggest.as_mut().unwrap();
        s.cursor = caret;
        s.step = Step::Adapter;
        let waiting = command.is_some_and(|cmd| self.debug_control(cmd).is_ok());
        self.populate_suggestions(&[], waiting, None);
    }

    pub(in crate::app) fn console_suggestions_reply(&mut self) {
        let Some(reply) = self.debug.state.completions.clone() else {
            return;
        };
        if self.current_suggestion().is_some_and(|s| {
            s.step == Step::Adapter && s.token == reply.token && s.at == Some(reply.at)
        }) {
            self.populate_suggestions(&reply.items, false, reply.error.as_deref());
        }
    }

    fn populate_suggestions(
        &mut self,
        adapter: &[dap::ReplItem],
        waiting: bool,
        error: Option<&str>,
    ) {
        let s = self.console.suggest.as_mut().unwrap();
        let selected = s.items.get(s.selected);
        let mut items = candidates(&s.input, s.cursor, adapter, &self.debug.history);
        if !s.explicit {
            items.retain(|c| c.text != s.input);
        }
        if !waiting && items.is_empty() {
            if s.explicit {
                self.status(error.unwrap_or("No matching console suggestions"));
            }
            self.dismiss_console_suggestions();
            return;
        }
        s.selected = selected
            .and_then(|c| items.iter().position(|i| i.text == c.text))
            .unwrap_or(0);
        s.items = items;
        if !waiting {
            s.step = Step::Visible;
        }
        self.render_suggestions();
    }

    fn render_suggestions(&mut self) {
        let epoch = self.console.next_token();
        let s = self.console.suggest.as_mut().unwrap();
        s.rows = epoch;
        s.top = s
            .top
            .min(s.selected)
            .max((s.selected + 1).saturating_sub(PAGE_SIZE));
        let rows = s
            .items
            .iter()
            .enumerate()
            .skip(s.top)
            .take(PAGE_SIZE)
            .map(|(index, item)| SuggestRow {
                epoch,
                index,
                label: item.label.clone(),
                detail: item.detail.clone(),
                history: item.history,
                selected: index == s.selected,
            })
            .collect();
        set(self.ui.debug.console.suggestions, rows);
    }

    pub(in crate::app) fn accept_console_suggestion(&mut self, epoch: u64, index: usize) {
        let Some(s) = self.current_suggestion() else {
            return;
        };
        if s.rows != epoch
            || !matches!(s.step, Step::Adapter | Step::Visible)
            || index >= s.items.len()
            || !(s.top..s.top + PAGE_SIZE).contains(&index)
        {
            return;
        }
        let token = self.console.next_token();
        let s = self.console.suggest.as_mut().unwrap();
        s.token = token;
        s.step = Step::Accept(index);
        // The pointer may have moved the caret with no text change.
        self.query_console_caret(token);
    }

    fn apply_suggestion(&mut self, item: Candidate) {
        self.dismiss_console_suggestions();
        let ui = self.ui.debug.console;
        let selection = TextSelection {
            start: item.text[..item.selection.start].encode_utf16().count(),
            end: item.text[..item.selection.end].encode_utf16().count(),
            ..Default::default()
        };
        self.console.recall = None;
        self.console.draft.clear();
        self.console.draft_epoch = Some(self.console.epoch);
        self.focus(Focus::Console);
        set(ui.expression, item.text.clone());
        self.paint_console(Reveal::Keep);
        if let Some(node) = ui.input.get_untracked() {
            // Sapid reconciles the controlled value on flush. Selecting
            // before this barrier targets the previous input revision.
            let scope = self.scope.clone();
            if self
                .scope
                .request(Query::Selection(node), move |reply| {
                    if reply.is_ok()
                        && ui.input.get_untracked() == Some(node)
                        && ui.expression.with_untracked(|value| value == &item.text)
                    {
                        let _ = scope.set_input_selection(node, selection);
                    }
                })
                .is_err()
            {
                self.status("Suggestion inserted · check the caret before evaluating");
            }
        }
    }

    pub(super) fn console_suggestion_key(
        &mut self,
        key: &Key,
        mods: ModifiersState,
        repeat: bool,
    ) -> bool {
        let Some(s) = self.current_suggestion() else {
            self.dismiss_console_suggestions();
            return false;
        };
        let active = !s.items.is_empty() || s.explicit;
        let n = s.items.len();
        match key {
            Key::Named(K::Escape) => {
                self.dismiss_console_suggestions();
                active
            }
            Key::Named(K::Enter | K::Tab) if active && !mods.shift_key() => {
                if !repeat && n > 0 {
                    self.accept_console_suggestion(s.rows, s.selected);
                }
                true
            }
            Key::Named(k @ (K::ArrowUp | K::ArrowDown | K::PageUp | K::PageDown))
                if n > 0 && !mods.control_key() && !mods.alt_key() =>
            {
                let i = s.selected;
                let next = match k {
                    K::ArrowUp => (i + n - 1) % n,
                    K::ArrowDown => (i + 1) % n,
                    K::PageUp => i.saturating_sub(PAGE_SIZE - 1),
                    _ => (i + PAGE_SIZE - 1).min(n - 1),
                };
                self.console.suggest.as_mut().unwrap().selected = next;
                self.render_suggestions();
                true
            }
            Key::Named(K::Shift | K::Alt | K::Control | K::Meta) => false,
            _ => {
                self.dismiss_console_suggestions();
                false
            }
        }
    }
}
