//! Run text from the active editor in an existing or newly created terminal.
use super::*;
use crate::terminal::commands;
use crate::terminal::{Frame, profiles::Profile};
use unicode_width::UnicodeWidthStr;

#[derive(PartialEq)]
enum Source {
    Text(String),
    File(PathBuf),
}

#[derive(PartialEq)]
pub(super) struct Request {
    document: u64,
    revision: u64,
    source: Source,
}

pub(super) struct Pending {
    run: Request,
    deadline: Instant,
    _cancel: std::sync::mpsc::Sender<()>,
}

pub(super) fn wait_for_prompt(title: &str, profile: Option<&Profile>) -> bool {
    // Never infer the executable from a user-supplied profile display name.
    let program = profile
        .and_then(|p| p.path.file_name()?.to_str())
        .unwrap_or(title);
    labels::shell_type(program) == "pwsh"
}

// Without OSC integration the stock PowerShell prompt still has a recognizable
// shape. Check the actual cursor line, not an earlier banner or startup log.
fn plain_prompt(frame: &Frame) -> bool {
    if frame.alternate || frame.scrollback != 0 || !frame.marks.is_empty() {
        return false;
    }
    let Some((row, col)) = frame
        .cursor
        .filter(|&(r, c)| r < frame.lines.len() && c < frame.cols)
    else {
        return false;
    };
    let mut start = row;
    while start > 0 && frame.wrapped.get(start - 1) == Some(&true) {
        start -= 1;
    }
    let mut line = String::new();
    let mut end = None;
    for y in start..=row {
        for span in &frame.lines[y] {
            let text = span.text.trim_end();
            if text.is_empty() {
                continue;
            }
            if let Some((last_row, last_col)) = end
                && last_row == y
                && last_col < span.col
            {
                line.push(' ');
            }
            line.push_str(text);
            end = Some((y, span.col + text.width()));
        }
    }
    let Some((last_row, last_col)) = end else {
        return false;
    };
    let cursor = (row - last_row) * frame.cols + col;
    matches!(cursor.checked_sub(last_col), Some(0 | 1))
        && (line == "PS>" || (line.starts_with("PS ") && line.ends_with('>')))
}

impl Session {
    pub(super) fn manual_input(&mut self) {
        self.guidance.get_mut().dismiss();
        self.cursor_initialized.set(true);
        self.awaiting_powershell = false;
        self.pending_run = None;
    }

    fn check_initial_prompt(&mut self) {
        if self.awaiting_powershell
            && (self.exit.is_some()
                || self.term.completion_prompt().is_some()
                || plain_prompt(&self.term.frame()))
        {
            self.awaiting_powershell = false;
        }
    }
}

fn selection(text: &str, anchor: usize, head: usize) -> Result<&str, String> {
    let invalid = "Editor selection has changed";
    let selected = if anchor == head {
        let before = text.get(..head).ok_or(invalid)?;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        text[start..].split('\n').next().unwrap_or_default().trim()
    } else {
        text.get(anchor.min(head)..anchor.max(head))
            .ok_or(invalid)?
    };
    if selected.trim().is_empty() {
        return Err("Select some text or move to a non-empty line".into());
    }
    Ok(selected)
}

impl Request {
    fn capture(app: &App, file: bool) -> Result<Self, String> {
        let doc = app.tabs.current().ok_or("Open an editor first")?;
        let source = if file {
            let path = doc
                .path
                .as_ref()
                .filter(|p| p.is_absolute() && p.is_file())
                .ok_or("Save the active file before running it in a terminal")?;
            Source::File(path.clone())
        } else {
            let (anchor, head) = app
                .editors
                .get(&doc.id)
                .map_or((0, 0), |ed| (ed.anchor, ed.head));
            Source::Text(selection(&doc.text, anchor, head)?.to_owned())
        };
        Ok(Self {
            document: doc.id,
            revision: doc.revision,
            source,
        })
    }

    pub(super) fn validate(&self, app: &App) -> Result<(), String> {
        if self != &Self::capture(app, matches!(self.source, Source::File(_)))? {
            return Err("Active document or selection changed. Run again.".into());
        }
        Ok(())
    }

    fn description(&self) -> String {
        match &self.source {
            Source::Text(text) => format!(
                "Run editor text after starting the terminal:\n{}",
                serde_json::json!(text)
            ),
            Source::File(path) => format!(
                "Run saved file after starting the terminal:\n{}",
                path.display()
            ),
        }
    }

    fn send(&self, tab: &Session) -> Result<(), String> {
        if tab.exit.is_some() {
            return Err("Shell has exited. Restart the terminal first.".into());
        }
        if tab
            .term
            .completion_prompt()
            .is_some_and(|p| !p.text.is_empty())
        {
            return Err("Clear the current terminal input before running editor text".into());
        }
        match &self.source {
            Source::Text(text) => tab.term.run_text(text, true),
            Source::File(path) => {
                let process = tab.process_name();
                let shell = if labels::shell_type(process) == "pwsh" {
                    "pwsh"
                } else {
                    process
                };
                let command = commands::prepare_path(shell, path)?;
                tab.term.run_text(&command, false)
            }
        }
    }
}

impl App {
    pub(in crate::app) fn run_from_editor(&mut self, file: bool) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Err("Close the current dialog first".into());
        }
        let run = Request::capture(self, file)?;
        if self
            .bottom
            .current()
            .is_some_and(|tab| tab.exit.is_some() || tab.pending_run.is_some())
        {
            return Err("Wait for a live terminal prompt or create a new terminal".into());
        }
        self.panel_command("showTerminal")?;
        if let Some(Review::TerminalProfile(plan)) = &mut self.review {
            let body = format!(
                "{}\n\n{}",
                self.ui.review.get_untracked(),
                run.description()
            );
            set(self.ui.review, body);
            plan.run = Some(run);
            return Ok(());
        }
        self.send_editor_run(run)
    }

    pub(super) fn send_editor_run(&mut self, run: Request) -> Result<(), String> {
        let tab = self
            .bottom
            .tabs
            .get_mut(self.bottom.active)
            .ok_or("No active terminal")?;
        // PSReadLine may discard input sent before the initial prompt.
        // Queue it on the owning PTY only, not in the workspace or a shared input field.
        tab.check_initial_prompt();
        if tab.awaiting_powershell {
            let deadline = Instant::now() + Duration::from_secs(20);
            let (cancel, rx) = std::sync::mpsc::channel();
            let id = tab.id;
            let bus = self.bus.clone();
            std::thread::Builder::new()
                .name("devet-terminal-startup".into())
                .spawn(move || {
                    if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    {
                        bus.post(Message::TermRunTimeout(id));
                    }
                })
                .map_err(|e| e.to_string())?;
            tab.pending_run = Some(Pending {
                run,
                deadline,
                _cancel: cancel,
            });
            self.try_pending_run(self.bottom.active);
            return Ok(());
        }
        run.send(tab)
    }

    pub(in crate::app) fn terminal_run_timeout(&mut self, id: u64) {
        if let Some(tab) = self.bottom.tabs.iter_mut().find(|tab| tab.id == id)
            && tab.pending_run.take().is_some()
        {
            self.status("PowerShell prompt not detected. Check the terminal before running again.");
        }
    }

    pub(super) fn try_pending_run(&mut self, index: usize) {
        let tab = &mut self.bottom.tabs[index];
        tab.check_initial_prompt();
        let Some(pending) = tab.pending_run.take() else {
            return;
        };
        if tab.exit.is_some() || index != self.bottom.active || Instant::now() >= pending.deadline {
            self.status("Terminal changed or did not become ready. Run again.");
            return;
        }
        if tab.awaiting_powershell {
            tab.pending_run = Some(pending);
            return;
        }
        if let Err(e) = pending
            .run
            .validate(self)
            .and_then(|_| pending.run.send(&self.bottom.tabs[index]))
        {
            self.status(e);
        }
    }
}

#[test]
fn primary_selection_is_literal_and_a_blank_cursor_uses_its_trimmed_line() {
    let text = "one\n  echo 早  \n\nlast";
    let start = text.find("  echo").unwrap();
    let end = text.find("\n\n").unwrap();
    assert_eq!(selection(text, start + 2, start + 2).unwrap(), "echo 早");
    assert_eq!(selection(text, end, start).unwrap(), "  echo 早  ");
    assert_eq!(selection(text, 0, end + 1).unwrap(), &text[..end + 1]);
    assert!(selection(text, end + 1, end + 1).is_err());
    assert!(selection(text, 0, text.len() + 1).is_err());
    assert_eq!(selection(text, text.len(), text.len()).unwrap(), "last");
}

#[test]
fn only_powershell_executables_wait_for_the_first_prompt() {
    for shell in [
        "pwsh",
        "PWSH.EXE",
        "PowerShell.exe",
        "pwsh-preview",
        "pwsh-preview.exe",
    ] {
        assert!(wait_for_prompt(shell, None), "{shell}");
    }
    for shell in [
        "bash",
        "zsh",
        "fish",
        "cmd",
        "powershell_ise.exe",
        "pwsh-test",
    ] {
        assert!(!wait_for_prompt(shell, None), "{shell}");
    }
    let mut profile = Profile {
        name: "PowerShell".into(),
        path: PathBuf::from("bash"),
        args: vec![],
        env: Default::default(),
        icon: None,
        color: None,
        override_name: true,
        configured: true,
    };
    assert!(!wait_for_prompt("PowerShell", Some(&profile)));
    profile.path = PathBuf::from("pwsh-preview");
    assert!(wait_for_prompt("Custom", Some(&profile)));
}

#[test]
fn unmarked_prompt_must_end_at_the_visible_caret_and_can_wrap() {
    let frame =
        |s: &str| crate::terminal::Buffer::from_ansi(8, 24, 10, s.as_bytes(), 0, 1).frame(0);
    for text in [
        "PowerShell 7.5.4",
        "Windows PowerShell\r\nCopyright Microsoft Corporation",
        "PS /work> \r\nInitializing...",
        "PS /work> unfinished",
        "PS /work> \x1b[5D",
        "PS /work> \x1b[?25l",
        "\x1b[?1049hPS /work> ",
        "\x1b]633;A\x07PS /work> ",
    ] {
        assert!(!plain_prompt(&frame(text)), "{text:?}");
    }
    for text in [
        "PowerShell 7.5\r\nPS C:\\work> ",
        "PS /home/alice/项目/long folder name> ",
        "PS \x1b[32m/tmp\x1b[0m> ",
        "PS> ",
    ] {
        assert!(plain_prompt(&frame(text)), "{text:?}");
    }
}
