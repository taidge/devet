//! Send a sequence to a single terminal without adding a newline.
use super::*;
use crate::terminal::commands::unescape_sequence;

const MODE: &str = "termSendSequence";

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    picker: Option<Picker>,
}

struct Picker {
    session: u64,
    previous: Focus,
    raw: String,
}

// Match send_text(false): a pasted CRLF and an escaped LF each represent one
// Return. An explicit CR stays intact, including multiple consecutive CRs.
fn sequence(raw: &str) -> String {
    unescape_sequence(raw)
        .replace("\r\n", "\r")
        .replace('\n', "\r")
}

fn preview(text: &str) -> String {
    use std::fmt::Write;
    let mut display = String::new();
    for c in text.chars() {
        if display.len() >= 4096 {
            display.push_str("… (preview shortened)");
            break;
        }
        match c {
            '\r' => display.push_str(r"\r"),
            '\\' => display.push_str(r"\\"),
            c if c.is_control() => {
                let _ = write!(display, "\\x{:02X}", c as u32);
            }
            '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}' => display.extend(c.escape_unicode()),
            _ => display.push(c),
        }
    }
    display
}

impl App {
    pub(in crate::app) fn show_terminal_send(&mut self) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Err("Close the current dialog first".into());
        }
        let tab = self.bottom.current().ok_or("Open a terminal first")?;
        if tab.exit.is_some() {
            return Err("The terminal has exited".into());
        }
        if tab.pending_run.is_some() {
            return Err("Wait for the pending editor command before sending a sequence".into());
        }
        let session = tab.id;
        let previous = if self.focus == Focus::Palette {
            Focus::Code
        } else {
            self.focus
        };
        self.close_terminal_menu();
        self.dismiss_terminal_history();
        self.dismiss_terminal_profiles();
        self.dismiss_terminal_appearance();
        self.hide_suggestions();
        self.hide_term_suggest();
        self.hover_terminal_link(None);
        self.bottom.send.serial += 1;
        self.bottom.send.picker = Some(Picker {
            session,
            previous,
            raw: String::new(),
        });
        self.choice = 0;
        set(self.ui.filter, String::new());
        set(self.ui.palette, MODE.into());
        self.focus(Focus::Palette);
        self.terminal_send_choices();
        Ok(())
    }

    pub(in crate::app) fn terminal_send_open(&self) -> bool {
        self.bottom.send.picker.is_some() && self.ui.palette.with_untracked(|mode| mode == MODE)
    }

    pub(in crate::app) fn terminal_send_choices(&mut self) -> bool {
        if !self.terminal_send_open() {
            return false;
        }
        let picker = self.bottom.send.picker.as_ref().unwrap();
        let Some(tab) = self.bottom.current().filter(|tab| {
            tab.id == picker.session && tab.exit.is_none() && tab.pending_run.is_none()
        }) else {
            self.cancel_terminal_send();
            return true;
        };
        let target = format!(
            "{} · {}",
            self.bottom.active + 1,
            tab.label_pair(&self.bottom.labels).0
        );
        let state = &mut self.bottom.send;
        let picker = state.picker.as_mut().unwrap();
        let raw = self.ui.filter.get_untracked();
        if picker.raw != raw {
            state.serial += 1;
            picker.raw = raw;
        }
        let text = sequence(&picker.raw);
        let empty = text.is_empty();
        let description = if empty {
            format!(r"Terminal {target}   ·   Use \n, \r or \xHH. No newline is added.")
        } else {
            let note = if text.contains('\r') {
                "Includes Return. Commands may run."
            } else {
                "No newline added."
            };
            format!("Terminal {target}\n{note}\nPreview   “{}”", preview(&text))
        };
        let row = Item {
            label: if empty {
                "Enter a sequence"
            } else {
                "Send Sequence"
            }
            .into(),
            detail: match text.len() {
                0 => String::new(),
                1 => "1 byte".into(),
                n => format!("{n} bytes"),
            },
            icon: "terminal".into(),
            action: if empty {
                Action::TerminalHistoryNotice
            } else {
                Action::TerminalSend(state.serial)
            },
            active: !empty,
            depth: 0,
        };
        self.choice = 0;
        set(self.ui.review, description);
        set(self.ui.choices, vec![row]);
        true
    }

    pub(in crate::app) fn cancel_terminal_send(&mut self) -> bool {
        if !self.terminal_send_open() {
            return false;
        }
        let previous = self.bottom.send.picker.as_ref().unwrap().previous;
        self.dismiss_terminal_send();
        self.focus(previous);
        true
    }

    pub(in crate::app) fn dismiss_terminal_send(&mut self) {
        if self.terminal_send_open() {
            self.choice = 0;
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.review, String::new());
            set(self.ui.choices, vec![]);
        }
        self.bottom.send.picker = None;
    }

    pub(in crate::app) fn apply_terminal_send(&mut self, token: u64) -> Result<(), String> {
        if !self.terminal_send_open() || token != self.bottom.send.serial {
            return Ok(());
        }
        let picker = self.bottom.send.picker.as_ref().unwrap();
        if picker.raw.is_empty()
            || self.ui.filter.with_untracked(|raw| raw != &picker.raw)
            || !self.ui.choices.with_untracked(|rows| {
                rows.first()
                    .is_some_and(|row| row.active && row.action == Action::TerminalSend(token))
            })
        {
            return Ok(());
        }
        let Some(tab) = self.bottom.current().filter(|tab| {
            tab.id == picker.session && tab.exit.is_none() && tab.pending_run.is_none()
        }) else {
            self.cancel_terminal_send();
            return Ok(());
        };
        let text = sequence(&picker.raw);
        tab.term.write(text.as_bytes())?;
        self.bottom.tabs[self.bottom.active].manual_input();
        // The active generation was checked above. Do not open the panel
        // before that check, as showTerminal creates a shell when empty.
        self.dismiss_terminal_send();
        self.reset_term_mark(self.bottom.side());
        self.panel_command("revealTerm")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_preserves_spaces_and_escapes_without_adding_a_return() {
        assert_eq!(sequence(""), "");
        assert_eq!(sequence("  "), "  ");
        assert_eq!(sequence(r"  中\x20文\x1B[1~ "), "  中 文\x1b[1~ ");
        assert_eq!(
            sequence(r"one\r\ntwo\nthree\x0a\r\r"),
            "one\rtwo\rthree\r\r\r"
        );
        assert_eq!(sequence("A\r\nB\n"), "A\rB\r");
        assert_eq!(sequence(r"\x00\xFF\xQZ\z"), "\0ÿ\\xQZ\\z");
        assert_eq!(sequence(r"\x5cn"), "\\n");
    }

    #[test]
    fn preview_keeps_controls_distinct_from_literals_and_limits_only_display() {
        assert_eq!(
            preview(&sequence(r"\n\x1b\x00\x7F\x09")),
            r"\r\x1B\x00\x7F\x09"
        );
        assert_eq!(preview(&sequence(r"\x5cr")), r"\\r");
        assert_eq!(preview("abc\u{202e}xyz"), r"abc\u{202e}xyz");
        let long = sequence(&"测试".repeat(5000));
        assert!(preview(&long).ends_with("(preview shortened)"));
        assert_eq!(long.chars().count(), 10000);
    }

    #[test]
    fn stale_and_canceled_pickers_never_start_a_replacement_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        assert!(app.show_terminal_send().is_err());
        assert!(app.bottom.tabs.is_empty());
        // Model the old session disappearing before a queued activation.
        app.bottom.send = State {
            serial: 8,
            picker: Some(Picker {
                session: 55,
                previous: Focus::Code,
                raw: r"abc\n".into(),
            }),
        };
        set(app.ui.palette, MODE.into());
        set(app.ui.filter, r"abc\n".into());
        set(app.ui.review, "Preview".into());
        set(
            app.ui.choices,
            vec![Item {
                label: "Send Sequence".into(),
                detail: "4 bytes".into(),
                action: Action::TerminalSend(8),
                icon: "terminal".into(),
                active: true,
                depth: 0,
            }],
        );
        app.act(Action::TerminalSend(7)).unwrap();
        assert!(app.terminal_send_open());
        // Sapid has a new value but FieldChanged has not reached the app yet.
        set(app.ui.filter, "changed".into());
        app.act(Action::TerminalSend(8)).unwrap();
        assert!(app.terminal_send_open());
        set(app.ui.filter, r"abc\n".into());
        app.act(Action::TerminalSend(8)).unwrap();
        assert!(!app.terminal_send_open() && app.bottom.tabs.is_empty());
        assert!(app.ui.filter.get_untracked().is_empty());
        assert!(app.ui.review.get_untracked().is_empty());
        assert!(app.ui.choices.get_untracked().is_empty());
        assert!(app.focus == Focus::Code);
        app.bottom.send.picker = Some(Picker {
            session: 56,
            previous: Focus::Code,
            raw: "draft".into(),
        });
        set(app.ui.palette, MODE.into());
        set(app.ui.filter, "draft".into());
        app.act(Action::Cmd("dismiss".into())).unwrap();
        assert!(!app.terminal_send_open() && app.bottom.send.picker.is_none());
        app.act(Action::TerminalSend(8)).unwrap();
        assert!(app.bottom.tabs.is_empty());
    }
}
