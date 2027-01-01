//! Preview and navigate recent commands in the originating terminal.
use super::*;
use crate::terminal::history::Entry;
use crate::terminal::{Buffer, Frame};

pub(super) struct Picker {
    token: u64,
    pub(super) session: u64,
    pub(super) preview: Option<(Frame, usize)>,
    buffer: Buffer,
    entries: Vec<Entry>,
    previous: Focus,
    list_choice: usize,
    // Snapshot index, not the filtered row index or the active copy action.
    output_index: Option<usize>,
    query: String,
}

const LIST: &str = "termHistory";
const OUTPUT: &str = "termHistoryOutput";

impl App {
    pub(in crate::app) fn show_terminal_history(&mut self) -> Result<(), String> {
        self.dismiss_terminal_recent();
        if self.review.is_some() {
            return Err("Close the current review first".into());
        }
        if self.bottom.current().is_none() || !self.active_terminal_visible() {
            self.panel_command("showTerminal")?;
            if self.bottom.current().is_none() {
                return Ok(());
            }
        }
        self.hover_terminal_link(None);
        self.clear_term_selection();
        let tab = self.bottom.current().ok_or("Open a terminal first")?;
        self.stop_term_scroll(tab);
        let session = tab.id;
        let mut buffer = tab.term.source().capture();
        let entries = buffer.recent_commands();
        self.bottom.history_serial += 1;
        self.bottom.history = Some(Picker {
            token: self.bottom.history_serial,
            session,
            preview: None,
            buffer,
            entries,
            previous: if self.focus == Focus::TermFind {
                Focus::TermFind
            } else {
                Focus::Terminal
            },
            list_choice: 0,
            output_index: None,
            query: String::new(),
        });
        self.hide_suggestions();
        set(self.ui.palette, LIST.to_owned());
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.focus(Focus::Palette);
        self.choices();
        Ok(())
    }

    pub(in crate::app) fn terminal_history_choices(&mut self) -> bool {
        match self.ui.palette.get_untracked().as_str() {
            OUTPUT => {
                self.ui.choices.revise(|rows| {
                    for (index, row) in rows.iter_mut().enumerate() {
                        row.active = index == self.choice;
                    }
                });
                self.reveal_choice();
                return true;
            }
            LIST => {}
            _ => return false,
        }
        let Some(history) = self.bottom.history.as_mut() else {
            return true;
        };
        let query = self.ui.filter.get_untracked();
        if history.query != query {
            self.bottom.history_serial += 1;
            history.token = self.bottom.history_serial;
            history.query = query;
        }
        let mut rows = ui::terminal_history_rows(&history.entries, &history.query, history.token);
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        history.list_choice = self.choice;
        history.preview = None;
        if let Some(item) = rows.get_mut(self.choice) {
            item.active = true;
            if let Action::TerminalHistory(_, index) = item.action {
                let row = history.entries[index].row;
                history.preview = Some((history.buffer.frame(row), row));
            }
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        self.term_frame();
        true
    }

    pub(in crate::app) fn dismiss_terminal_history(&mut self) {
        self.dismiss_terminal_recent();
        if self.bottom.history.take().is_none() {
            return;
        }
        let mode = self.ui.palette.get_untracked();
        if mode == LIST || mode == OUTPUT {
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.review, String::new());
            set(self.ui.choices, vec![]);
            self.choice = 0;
        }
        self.term_frame();
    }

    pub(in crate::app) fn cancel_terminal_history(&mut self) -> bool {
        let Some(history) = self.bottom.history.as_ref() else {
            return false;
        };
        match self.ui.palette.get_untracked().as_str() {
            OUTPUT => self.back_terminal_history(history.token),
            LIST => {
                let focus = history.previous;
                self.dismiss_terminal_history();
                self.focus(focus);
            }
            _ => return false,
        }
        true
    }

    pub(in crate::app) fn back_terminal_history(&mut self, token: u64) {
        if self.ui.palette.get_untracked() != OUTPUT {
            return;
        }
        let Some(history) = self.bottom.history.as_mut().filter(|h| h.token == token) else {
            return;
        };
        self.bottom.history_serial += 1;
        history.token = self.bottom.history_serial;
        history.output_index = None;
        self.choice = history.list_choice;
        set(self.ui.review, String::new());
        set(self.ui.palette, LIST.into());
        set(self.ui.filter, history.query.clone());
        self.focus(Focus::Palette);
        self.choices();
    }

    pub(in crate::app) fn show_terminal_output(&mut self) -> Result<(), String> {
        if self.ui.palette.get_untracked() != LIST {
            return Ok(());
        }
        let selected = self
            .ui
            .choices
            .with_untracked(|rows| rows.get(self.choice).map(|row| row.action.clone()));
        let Some(Action::TerminalHistory(token, index)) = selected else {
            return Ok(());
        };
        let current = self.bottom.current().map(|tab| tab.id);
        let Some(history) = self
            .bottom
            .history
            .as_mut()
            .filter(|h| h.token == token && current == Some(h.session))
        else {
            return Ok(());
        };
        let Some(entry) = history.entries.get(index) else {
            return Ok(());
        };
        let output = history.buffer.command_output(entry);
        let has_output = !output.is_empty();
        history.output_index = Some(index);
        let state = match (entry.running, entry.exit) {
            (true, _) => "Running".to_owned(),
            (_, Some(code)) => format!("Exit {code}"),
            _ => "Unknown exit".to_owned(),
        };
        let output = if output.is_empty() {
            "No output"
        } else {
            &output
        };
        set(
            self.ui.review,
            format!("{}\n{state}\n\n{output}", entry.command),
        );
        set(self.ui.palette, OUTPUT.into());
        self.choice = 0;
        set(
            self.ui.choices,
            ui::terminal_output_rows(token, index, has_output),
        );
        if let Some(node) = self.ui.review_node.get_untracked() {
            let _ = self
                .scope
                .action(glory::render::Action::ScrollTo { node, x: 0., y: 0. });
        }
        self.reveal_choice();
        Ok(())
    }

    pub(in crate::app) fn terminal_output_key(&mut self, key: &wingy::keyboard::Key, repeat: bool) {
        use wingy::keyboard::{Key, NamedKey as K};
        if self.ui.palette.get_untracked() != OUTPUT {
            return;
        }
        match key {
            Key::Named(K::PageDown | K::PageUp | K::Home | K::End) => self.review_key(key, repeat),
            Key::Named(k @ (K::ArrowDown | K::ArrowUp | K::Tab)) => {
                let len = self.ui.choices.with_untracked(Vec::len);
                if len == 0 {
                    return;
                }
                self.choice = if *k == K::ArrowUp {
                    (self.choice + len - 1) % len
                } else {
                    (self.choice + 1) % len
                };
                self.terminal_history_choices();
            }
            Key::Named(K::Escape) if !repeat => {
                self.cancel_terminal_history();
            }
            Key::Named(K::Enter) if !repeat => {
                let action = self
                    .ui
                    .choices
                    .with_untracked(|rows| rows.get(self.choice).map(|r| r.action.clone()));
                if let Some(a @ (Action::TerminalHistoryBack(_) | Action::TerminalHistoryCopy(..))) =
                    action
                    && let Err(error) = self.act(a)
                {
                    self.status(error);
                }
            }
            _ => {}
        }
    }

    pub(in crate::app) fn copy_terminal_history(
        &mut self,
        token: u64,
        index: usize,
        kind: TerminalCopy,
    ) -> Result<(), String> {
        if self.ui.palette.get_untracked() != OUTPUT || !self.active_terminal_visible() {
            return Ok(());
        }
        let Some(session) = self.bottom.current().map(|tab| tab.id) else {
            return Ok(());
        };
        let Some(history) =
            self.bottom.history.as_mut().filter(|h| {
                h.session == session && h.token == token && h.output_index == Some(index)
            })
        else {
            return Ok(());
        };
        let Some(entry) = history.entries.get(index) else {
            return Ok(());
        };
        // Output can keep streaming after the picker opens. Both clipboard
        // formats must reflect the same frozen rows the user is reading.
        let (text, html) = output_data(
            &mut history.buffer,
            entry,
            kind,
            self.bottom.metrics,
            self.ui.tools.panes[0].font(),
        )?;
        if let Some(choice) = self.ui.choices.with_untracked(|rows| {
            rows.iter()
                .position(|r| r.action == Action::TerminalHistoryCopy(token, index, kind))
        }) && self.choice != choice
        {
            self.choice = choice;
            self.terminal_history_choices();
        }
        self.bottom.write_clipboard(text, html)?;
        self.status(match kind {
            TerminalCopy::Command => "Copied terminal command",
            TerminalCopy::CommandAndOutput => "Copied command and output",
            TerminalCopy::Output => "Copied command output",
            TerminalCopy::OutputAsHtml => "Copied command output as HTML",
        });
        Ok(())
    }

    pub(in crate::app) fn jump_terminal_history(
        &mut self,
        token: u64,
        index: usize,
    ) -> Result<(), String> {
        if self.ui.palette.get_untracked() != LIST {
            return Ok(());
        }
        let Some(history) = self.bottom.history.as_ref().filter(|h| h.token == token) else {
            return Ok(());
        };
        let Some(entry) = history.entries.get(index) else {
            return Ok(());
        };
        let row = entry.row;
        let revision = history.buffer.revision();
        let Some(tab) = self
            .bottom
            .tabs
            .get_mut(self.bottom.active)
            .filter(|tab| tab.id == history.session)
        else {
            return Ok(());
        };
        if tab.term.revision() != revision {
            self.dismiss_terminal_history();
            self.focus(Focus::Terminal);
            return Err(
                "Terminal changed. Reopen Recent Commands to select the current output.".into(),
            );
        }
        tab.navigation.select(row);
        tab.term.reveal(row, revision);
        tab.flash = Some(row);
        if tab.exit.is_some() {
            self.schedule_terminal_timeout();
        }
        self.flash_term_command();
        self.dismiss_terminal_history();
        self.focus(Focus::Terminal);
        self.status("Revealed terminal command");
        Ok(())
    }
}

pub(super) fn output_data(
    buffer: &mut Buffer,
    entry: &Entry,
    kind: TerminalCopy,
    metrics: Metrics,
    font: crate::terminal_font::Font,
) -> Result<(String, Option<String>), String> {
    if kind == TerminalCopy::Command {
        return Ok((entry.command.clone(), None));
    }
    // command_output already bounds the data at the last printed glyph.
    // Keep even a space at the snapshot byte limit identical to the HTML.
    let text = buffer.command_output(entry);
    if text.is_empty() {
        return Err("No command output to copy".into());
    }
    if kind == TerminalCopy::CommandAndOutput {
        return Ok((format!("{}\n{text}", entry.command), None));
    }
    let html = if kind == TerminalCopy::OutputAsHtml {
        buffer.set_html_font(font.families, font.normal, font.bold);
        Some(
            buffer
                .command_output_html_with_metrics(entry, metrics.html())
                .map_err(|error| format!("{error}. Use Copy Output for plain text."))?,
        )
    } else {
        None
    };
    Ok((text, html))
}
