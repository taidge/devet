//! Per-session command fixes. A menu refers to an exact command occurrence.
use super::*;
use crate::terminal::{
    Frame,
    links::View,
    marks::Mark,
    quick_fix::{Fix, QuickFix},
};

const MODE: &str = "termShowQuickFixes";
#[derive(Default)]
pub(super) struct Cache {
    last: std::cell::RefCell<Option<(Mark, Vec<QuickFix>)>>,
}

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    picker: Option<Picker>,
}

struct Picker {
    target: Target,
    token: u64,
    fixes: Vec<QuickFix>,
    filter: String,
    loading: Option<u16>,
}

#[derive(Clone)]
struct Target {
    session: u64,
    root: PathBuf,
    view: View,
    row: usize,
    prompt: u64,
}

use devet_processes::ports::{self, Listener};

pub(in crate::app) struct FixReview {
    target: Target,
    fix: Fix,
    listener: Option<Listener>,
}

impl Target {
    fn current(&self, app: &App) -> bool {
        self.root == app.root
            && app.active_terminal_visible()
            && app.bottom.selection.is_none()
            && app.bottom.current().is_some_and(|tab| {
                tab.id == self.session
                    && tab.exit.is_none()
                    && app.bottom.session_id(app.bottom.side()) == Some(tab.id)
                    && tab.term.prompt_generation() == self.prompt
                    && tab.term.matches_command_view(self.view)
            })
    }
}

fn latest(frame: &Frame) -> Option<(&Mark, usize)> {
    let last = frame.marks.last()?;
    let (mark, prompt) = if last.executed.is_none() && last.end.is_none() {
        (frame.marks.iter().rev().nth(1)?, last.row)
    } else {
        (last, last.end?)
    };
    mark.executed?;
    mark.exit?;
    (prompt >= mark.end? && prompt > mark.row).then_some((mark, prompt))
}

impl Session {
    pub(super) fn last_fix_row(&self) -> Option<usize> {
        self.fixes
            .last
            .borrow()
            .as_ref()
            .filter(|(_, f)| !f.is_empty())
            .map(|(mark, _)| mark.row)
    }
    pub(super) fn fix_row(&self, frame: &Frame) -> Option<usize> {
        if frame.alternate || !self.decorations.gutter || self.exit.is_some() {
            return None;
        }
        let (mark, prompt) = latest(frame)?;
        let offset = prompt.checked_sub(frame.top)?;
        if offset >= frame.lines.len() {
            return None;
        }
        let mut cache = self.fixes.last.borrow_mut();
        if cache.as_ref().is_none_or(|(last, _)| last != mark) {
            let fixes = self.term.quick_fixes(frame.into(), mark.row)?;
            *cache = Some((mark.clone(), fixes));
        }
        cache
            .as_ref()
            .filter(|(_, fixes)| !fixes.is_empty())
            .map(|_| offset)
    }
}

impl App {
    pub(in crate::app) fn terminal_fixes_open(&self) -> bool {
        self.bottom.fixes.picker.is_some() && self.ui.palette.with_untracked(|m| m == MODE)
    }

    pub(in crate::app) fn show_terminal_fixes(
        &mut self,
        origin: Option<(View, usize)>,
    ) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Ok(());
        }
        let Some(tab) = self.bottom.current().filter(|t| {
            t.exit.is_none() && self.active_terminal_visible() && self.bottom.selection.is_none()
        }) else {
            self.status("No live terminal command selected");
            return Ok(());
        };
        let frame = tab.term.frame();
        let view = View::from(&frame);
        let row = if let Some((painted, row)) = origin {
            if painted != view {
                return Ok(());
            }
            row
        } else if let Some((mark, _)) = latest(&frame) {
            mark.row
        } else {
            self.status("No quick fixes for the last command");
            return Ok(());
        };
        let Some(fixes) = tab.term.quick_fixes(view, row) else {
            return Ok(());
        };
        if fixes.is_empty() {
            self.status("No quick fixes for this command");
            return Ok(());
        }
        let target = Target {
            session: tab.id,
            root: self.root.clone(),
            view,
            row,
            prompt: tab.term.prompt_generation(),
        };
        self.stop_term_scroll(tab);
        self.close_terminal_menu();
        self.hover_terminal_guide(None);
        self.hover_terminal_link(None);
        self.hide_term_suggest();
        self.bottom.fixes.serial += 1;
        self.bottom.fixes.picker = Some(Picker {
            target,
            token: self.bottom.fixes.serial,
            fixes,
            filter: String::new(),
            loading: None,
        });
        set(self.ui.palette, MODE.into());
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.focus(Focus::Palette);
        self.choices();
        Ok(())
    }

    pub(in crate::app) fn terminal_fix_choices(&mut self) -> bool {
        if !self.terminal_fixes_open() {
            return false;
        }
        let state = &mut self.bottom.fixes;
        let picker = state.picker.as_mut().unwrap();
        let filter = self.ui.filter.get_untracked();
        if picker.filter != filter {
            picker.filter = filter;
            picker.loading = None;
            state.serial += 1;
            picker.token = state.serial;
            self.choice = 0;
        }
        let mut rows = ui::terminal_fix_rows(&picker.fixes, &picker.filter, picker.token);
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn dismiss_terminal_fixes(&mut self) {
        if self.terminal_fixes_open() {
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.choices, Vec::new());
            self.choice = 0;
        }
        self.bottom.fixes.picker = None;
    }

    pub(in crate::app) fn cancel_terminal_fixes(&mut self) -> bool {
        if !self.terminal_fixes_open() {
            return false;
        }
        self.dismiss_terminal_fixes();
        self.focus(if self.active_terminal_visible() {
            Focus::Terminal
        } else {
            Focus::Code
        });
        true
    }

    pub(in crate::app) fn check_terminal_fixes(&mut self) {
        if self.terminal_fixes_open()
            && self
                .bottom
                .fixes
                .picker
                .as_ref()
                .is_some_and(|p| !p.target.current(self))
        {
            self.cancel_terminal_fixes();
            self.status("Terminal changed. Reopen Quick Fixes.");
        }
    }

    pub(in crate::app) fn apply_terminal_fix(
        &mut self,
        token: u64,
        index: usize,
    ) -> Result<(), String> {
        self.check_terminal_fixes();
        let Some(p) = self.bottom.fixes.picker.as_ref() else {
            return Ok(());
        };
        if p.token != token
            || p.loading.is_some()
            || !self.terminal_fixes_open()
            || !self.ui.filter.with_untracked(|s| s == &p.filter)
            || !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|row| row.action == Action::TerminalFix(token, index))
            })
        {
            return Ok(());
        }
        let target = p.target.clone();
        let fix = p.fixes[index].fix.clone();
        let tab = self.bottom.current().unwrap();
        if !tab
            .term
            .quick_fixes(target.view, target.row)
            .is_some_and(|items| items.iter().any(|q| q.fix == fix))
        {
            self.cancel_terminal_fixes();
            return Ok(());
        }
        match fix {
            Fix::FreePort(port) => {
                let bus = self.bus.clone();
                thread::Builder::new()
                    .name("devet-check-listener".into())
                    .spawn(move || {
                        bus.post(Message::TerminalListener(token, port, ports::inspect(port)));
                    })
                    .map_err(|e| e.to_string())?;
                self.bottom.fixes.picker.as_mut().unwrap().loading = Some(port);
                self.status(format!("Checking local TCP port {port}…"));
            }
            Fix::Command(text) => {
                let buffer = tab.term.source().capture();
                let command = buffer.finished_command(target.row);
                self.dismiss_terminal_fixes();
                if let Some(entry) = command
                    && target.current(self)
                {
                    self.review_fixed_command(buffer, entry, target.prompt, text)?;
                }
            }
            Fix::Open(ref link) => {
                let url = services::checked_web_url(link)?;
                let body = format!(
                    "Open pull request form in the default browser\n{}",
                    url.as_str()
                );
                self.dismiss_terminal_fixes();
                self.review(
                    Review::TerminalFix(FixReview {
                        target,
                        fix,
                        listener: None,
                    }),
                    "Open link",
                    body,
                );
            }
        }
        Ok(())
    }

    pub(in crate::app) fn listener_ready(
        &mut self,
        token: u64,
        port: u16,
        result: Result<Listener, String>,
    ) {
        self.check_terminal_fixes();
        if !self.terminal_fixes_open() {
            return;
        }
        let Some(p) = self.bottom.fixes.picker.as_mut().filter(|p| {
            p.token == token
                && p.loading == Some(port)
                && self.ui.filter.with_untracked(|s| s == &p.filter)
        }) else {
            return;
        };
        p.loading = None;
        let target = p.target.clone();
        let listener = match result {
            Ok(item) if item.port == port => item,
            Ok(_) => return,
            Err(error) => {
                self.cancel_terminal_fixes();
                self.status(error);
                return;
            }
        };
        self.dismiss_terminal_fixes();
        let body = format!(
            "Stop {} (PID {}) listening on local TCP port {}?\n\nThis can interrupt other work and discard unsaved data. The original command will be inserted without running it if the shell is still ready.",
            listener.name, listener.id.pid, port
        );
        self.review(
            Review::TerminalFix(FixReview {
                target,
                fix: Fix::FreePort(port),
                listener: Some(listener),
            }),
            "Stop listener",
            body,
        );
    }

    pub(in crate::app) fn approve_terminal_fix(&mut self, review: FixReview) -> Result<(), String> {
        let FixReview {
            target,
            fix,
            listener,
        } = review;
        if !target.current(self) {
            return Err("Terminal changed. Review the quick fix again.".into());
        }
        let tab = self.bottom.current().unwrap();
        if !tab
            .term
            .quick_fixes(target.view, target.row)
            .is_some_and(|items| items.iter().any(|q| q.fix == fix))
        {
            return Err("The quick fix changed".into());
        }
        match (fix, listener) {
            (Fix::Open(url), None) => services::open_browser(&services::checked_web_url(&url)?),
            (Fix::FreePort(port), Some(item)) if port == item.port => {
                let command = tab
                    .term
                    .source()
                    .capture()
                    .finished_command(target.row)
                    .ok_or("Command expired")?
                    .command;
                if !target.current(self) {
                    return Err("Terminal changed".into());
                }
                let bus = self.bus.clone();
                let (session, prompt) = (target.session, target.prompt);
                thread::Builder::new()
                    .name("devet-stop-listener".into())
                    .spawn(move || {
                        let result = ports::stop(&item).map(|()| command);
                        bus.post(Message::ListenerStopped(session, prompt, result));
                    })
                    .map_err(|e| e.to_string())?;
                self.status(format!("Stopping listener on TCP {port}…"));
                Ok(())
            }
            _ => Err("Invalid terminal review".into()),
        }
    }

    pub(in crate::app) fn listener_stopped(
        &mut self,
        session: u64,
        prompt: u64,
        result: Result<String, String>,
    ) {
        let command = match result {
            Ok(value) => value,
            Err(error) => {
                self.status(error);
                return;
            }
        };
        if self.focus == Focus::Terminal
            && self.ui.palette.with_untracked(String::is_empty)
            && self.active_terminal_visible()
            && self.bottom.selection.is_none()
            && let Some(tab) = self.bottom.tabs.get_mut(self.bottom.active)
            && tab.id == session
            && tab.exit.is_none()
            && prompt != 0
            && tab.term.send_recent(prompt, &command, false).is_ok()
        {
            tab.manual_input();
            self.status("Stop requested. Original command inserted without running.");
        } else {
            self.status("Stop requested. Terminal changed or is busy, command not inserted.");
        }
    }
}
