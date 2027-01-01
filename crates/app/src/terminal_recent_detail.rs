//! The recent command picker has two independent sources. The grid and its
//! command coordinates are frozen together. The optional shell file is read
//! only on demand and never fed back into the workspace history store.
use super::*;
use crate::terminal::{
    Buffer, Frame,
    history::Entry as Command,
    shell_history::{self, FileHistory},
};

const OUTPUT: &str = "termRecentOutput";
const SOURCE: &str = "termRecentSource";
const MULTILINE: &str = "termRecentMultiline";

pub(super) struct Snapshot {
    buffer: Buffer,
    commands: HashMap<String, Command>,
    preview: Option<(Frame, usize)>,
}

impl Snapshot {
    pub(super) fn new(term: &Terminal) -> Self {
        let mut buffer = term.source().capture();
        let commands = buffer
            .recent_commands()
            .into_iter()
            .filter(|entry| !entry.running)
            .map(|entry| (entry.command.clone(), entry))
            .collect();
        Self {
            buffer,
            commands,
            preview: None,
        }
    }

    fn command(&self, entry: &Entry) -> Option<&Command> {
        self.commands.get(&entry.value)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Page {
    pub(super) mode: &'static str,
    pub(super) index: usize,
    pub(super) previous: usize,
    pub(super) has_output: bool,
    // Captured on entry, so a later prompt cannot inherit a reviewed command.
    prompt: Option<u64>,
}

impl State {
    pub(in crate::app::panel) fn preview(
        &self,
        id: u64,
        active: bool,
        ui: Ui,
    ) -> Option<&(Frame, usize)> {
        let picker = self.picker.as_ref()?;
        if !active
            || picker.session != id
            || !ui.palette.with_untracked(|mode| mode == picker.mode())
        {
            return None;
        }
        picker.snapshot.as_ref()?.preview.as_ref()
    }

    #[cfg(test)]
    pub(super) fn shell_file_path(&self, _: &str) -> Option<PathBuf> {
        // Unit and PTY fixtures never fall back to the logged-in user's files.
        self.history_path.clone()
    }

    #[cfg(not(test))]
    pub(super) fn shell_file_path(&self, shell: &str) -> Option<PathBuf> {
        let home = std::env::home_dir().unwrap_or_default();
        shell_history::default_path(shell, &home, |name| {
            std::env::var_os(name).map(PathBuf::from)
        })
    }
}

impl Picker {
    fn can_read_file(&self) -> bool {
        self.mode() == COMMANDS && self.snapshot.is_some() && shell_history::supports(&self.shell)
    }

    pub(super) fn file_label(&self) -> &'static str {
        if !self.can_read_file() {
            ""
        } else if self.file_path.is_none() {
            "Choose File…"
        } else if self.loading.is_some() {
            "Loading…"
        } else if self.file.is_some() {
            "View Source"
        } else {
            "Load History"
        }
    }

    pub(super) fn source_path(&self) -> String {
        if self.can_read_file()
            && let Some(path) = &self.file_path
            && shell_history::validate_path(&self.shell, path).is_ok()
        {
            return path.display().to_string();
        }
        String::new()
    }

    pub(super) fn rebuild(&mut self, mut entries: Vec<Entry>) {
        // A repeat in another tab can supersede the store's session ID.
        // Prefer the active tab's matching output, without re-importing a
        // removed record from scrollback or the contents of a different PTY.
        if let Some(snapshot) = &self.snapshot {
            for entry in &mut entries {
                if snapshot.command(entry).is_some() {
                    entry.session = Some(self.session);
                }
            }
            entries.sort_by_key(|entry| (!entry.pinned, entry.session != Some(self.session)));
        }
        self.info = entries
            .iter()
            .map(|entry| {
                let cmd = self.snapshot.as_ref().and_then(|s| s.command(entry));
                RecentInfo {
                    file: false,
                    output: cmd.is_some_and(|c| c.output.is_some()),
                    exit: cmd.and_then(|c| c.exit),
                }
            })
            .collect();
        if let Some(file) = &self.file {
            let mut seen: HashSet<_> = entries.iter().map(|e| e.value.clone()).collect();
            for value in &file.commands {
                if !seen.insert(value.clone()) {
                    continue;
                }
                self.info.push(RecentInfo {
                    file: true,
                    ..Default::default()
                });
                entries.push(Entry {
                    value: value.clone(),
                    shell: self.shell.clone(),
                    kind: Kind::Command,
                    session: None,
                    pinned: false,
                });
            }
        }
        self.entries = entries;
    }

    fn replace_file(&mut self, file: Option<FileHistory>) {
        let local = self
            .info
            .iter()
            .position(|i| i.file)
            .unwrap_or(self.entries.len());
        let mut entries = std::mem::take(&mut self.entries);
        entries.truncate(local);
        self.file = file;
        self.rebuild(entries);
    }

    pub(super) fn select_preview(&mut self, row: Option<&Item>) {
        let Some(snapshot) = self.snapshot.as_mut() else {
            return;
        };
        let index = self.editing.as_ref().map(|edit| edit.index).or_else(|| {
            if let Action::TermRecent(_, index, RecentOp::Edit) = row?.action {
                Some(index)
            } else {
                None
            }
        });
        let target = index
            .filter(|&i| !self.info[i].file)
            .and_then(|i| snapshot.command(&self.entries[i]))
            .map(|cmd| cmd.row);
        if snapshot.preview.as_ref().map(|(_, r)| *r) != target {
            snapshot.preview = target.map(|row| (snapshot.buffer.frame(row), row));
        }
    }

    fn output(&mut self, index: usize) -> Option<(&Command, String)> {
        if self.info.get(index)?.file {
            return None;
        }
        let snapshot = self.snapshot.as_mut()?;
        let cmd = snapshot.commands.get(&self.entries.get(index)?.value)?;
        let body = snapshot.buffer.command_output(cmd);
        Some((cmd, body))
    }

    fn document(&mut self, page: Page) -> Option<(String, String)> {
        match page.mode {
            SOURCE => {
                let file = self.file.as_ref()?;
                Some((
                    format!("Shell history · {}", file.path.display()),
                    file.text.clone(),
                ))
            }
            MULTILINE => Some((
                "Shell history · Multiline command".into(),
                self.entries.get(page.index)?.value.clone(),
            )),
            OUTPUT => {
                let (cmd, body) = self.output(page.index)?;
                let title: String = cmd.command.chars().take(96).collect();
                Some((format!("Terminal output · {title}"), body))
            }
            _ => None,
        }
    }
}

impl App {
    /// Keep the original row, including when there is a newer identical
    /// command, history is disabled, or the record has been forgotten.
    pub(in crate::app::panel) fn review_finished_command(
        &mut self,
        buffer: Buffer,
        command: Command,
        prompt: u64,
    ) -> Result<(), String> {
        let text = command.command.clone();
        self.review_fixed_command(buffer, command, prompt, text)
    }

    pub(in crate::app::panel) fn review_fixed_command(
        &mut self,
        buffer: Buffer,
        command: Command,
        prompt: u64,
        text: String,
    ) -> Result<(), String> {
        let tab = self.bottom.current().ok_or("No terminal")?;
        if tab.exit.is_some() || prompt != tab.term.prompt_generation() {
            return Err("Terminal changed. Open the command menu again.".into());
        }
        let session = tab.id;
        let shell = tab.history_shell().to_owned();
        let multiline = text.contains('\n');
        let entry = Entry {
            value: text.clone(),
            shell: shell.clone(),
            kind: Kind::Command,
            session: Some(session),
            pinned: false,
        };
        let mut picker = Picker {
            occurrence: true,
            snapshot: Some(Snapshot {
                buffer,
                commands: HashMap::from([(text.clone(), command)]),
                preview: None,
            }),
            shell,
            page: None,
            info: Vec::new(),
            file_path: None,
            file: None,
            loading: None,
            session,
            kind: Kind::Command,
            entries: Vec::new(),
            focus: Focus::Terminal,
            query: String::new(),
            fuzzy: false,
            token: 0,
            editing: (!multiline).then(|| Edit {
                index: 0,
                previous: 0,
                prompt,
                text: text.clone(),
            }),
        };
        picker.rebuild(vec![entry]);
        self.bottom.recent.picker = Some(picker);
        if multiline {
            self.display_recent_page(
                Page {
                    mode: MULTILINE,
                    index: 0,
                    previous: 0,
                    has_output: false,
                    prompt: Some(prompt),
                },
                text,
            );
        } else {
            self.present_terminal_recent(0);
            self.recent_edit_caret();
        }
        Ok(())
    }

    pub(in crate::app) fn terminal_recent_readonly(&self) -> bool {
        self.bottom
            .recent
            .picker
            .as_ref()
            .is_some_and(|p| p.page.is_some())
            && self.terminal_recent_open()
    }

    pub(in crate::app) fn terminal_recent_page_key(
        &mut self,
        key: &wingy::keyboard::Key,
        repeat: bool,
    ) {
        use wingy::keyboard::{Key, NamedKey as K};
        match key {
            Key::Named(K::Escape) if !repeat => {
                self.cancel_terminal_recent();
            }
            Key::Named(K::Enter) if !repeat => {
                if let Err(error) = self.cmd("choose") {
                    self.status(error);
                }
            }
            Key::Named(
                K::PageDown | K::PageUp | K::Home | K::End | K::Tab | K::ArrowUp | K::ArrowDown,
            ) => self.review_key(key, repeat),
            _ => {}
        }
    }

    fn display_recent_page(&mut self, page: Page, text: String) {
        let picker = self.bottom.recent.picker.as_mut().unwrap();
        picker.page = Some(page);
        picker.loading = None;
        set(self.ui.review, text);
        self.present_terminal_recent(0);
        if let Some(node) = self.ui.review_node.get_untracked() {
            let _ = self
                .scope
                .action(glory::render::Action::ScrollTo { node, x: 0., y: 0. });
        }
    }

    pub(super) fn preview_recent_output(&mut self, index: usize, previous: usize) {
        let Some((cmd, body)) = self
            .bottom
            .recent
            .picker
            .as_mut()
            .and_then(|p| p.output(index))
        else {
            return;
        };
        let exit = cmd
            .exit
            .map_or_else(|| "Unknown exit".to_owned(), |code| format!("Exit {code}"));
        let header = format!("{}\n{exit}\n\n", cmd.command);
        self.display_recent_page(
            Page {
                mode: OUTPUT,
                index,
                previous,
                has_output: !body.is_empty(),
                prompt: None,
            },
            header + &body,
        );
    }

    pub(super) fn preview_recent_multiline(&mut self, index: usize, previous: usize) {
        let text = self.bottom.recent.picker.as_ref().unwrap().entries[index]
            .value
            .clone();
        self.display_recent_page(
            Page {
                mode: MULTILINE,
                index,
                previous,
                has_output: false,
                prompt: self.bottom.term().map(|term| term.prompt_generation()),
            },
            text,
        );
    }

    fn current_file_picker(&self) -> Option<&Picker> {
        let picker = self.bottom.recent.picker.as_ref()?;
        let tab = self.bottom.current()?;
        (picker.session == tab.id
            && picker.can_read_file()
            && self.terminal_recent_open()
            && self.active_terminal_visible()
            && self
                .ui
                .filter
                .with_untracked(|value| value == picker.input()))
        .then_some(picker)
    }

    pub(super) fn choose_recent_file(&mut self) -> Result<(), String> {
        let Some(picker) = self.current_file_picker() else {
            return Ok(());
        };
        let token = picker.token;
        #[cfg(not(test))]
        let file = rfd::FileDialog::new()
            .set_title(format!("Choose {} history file", picker.shell))
            .pick_file();
        // Automated fixtures supply a temporary path directly to the
        // callback. Never open a native picker in the test process.
        #[cfg(test)]
        let file = None;
        self.select_recent_file(token, file)
    }

    pub(in crate::app::panel) fn select_recent_file(
        &mut self,
        token: u64,
        path: Option<PathBuf>,
    ) -> Result<(), String> {
        let Some(picker) = self.current_file_picker().filter(|p| p.token == token) else {
            return Ok(());
        };
        let Some(path) = path else {
            return Ok(());
        };
        shell_history::validate_path(&picker.shell, &path).map_err(|err| err.to_string())?;
        self.start_recent_file(path, 0)
    }

    pub(super) fn show_recent_file(&mut self) -> Result<(), String> {
        let Some(picker) = self.current_file_picker() else {
            return Ok(());
        };
        if picker.file_path.is_none() {
            return self.choose_recent_file();
        }
        if picker.loading.is_some() {
            return Ok(());
        }
        if let Some(file) = &picker.file {
            // A long file stays accessible in the paged read-only editor.
            // Keep the non-virtualized palette text block small.
            let limit = file.text.floor_char_boundary(64 * 1024);
            let more = if limit < file.text.len() {
                "\n… Open in Editor to read the complete file."
            } else {
                ""
            };
            let body = format!("{}\n\n{}{more}", file.path.display(), &file.text[..limit]);
            self.display_recent_page(
                Page {
                    mode: SOURCE,
                    index: usize::MAX,
                    previous: self.choice,
                    has_output: false,
                    prompt: None,
                },
                body,
            );
            Ok(())
        } else {
            self.load_recent_file()
        }
    }

    fn load_recent_file(&mut self) -> Result<(), String> {
        let Some(picker) = self.current_file_picker() else {
            return Ok(());
        };
        let Some(path) = picker.file_path.clone() else {
            return Err("No shell history file configured for this terminal".into());
        };
        self.start_recent_file(path, self.choice)
    }

    fn start_recent_file(&mut self, path: PathBuf, choice: usize) -> Result<(), String> {
        let picker = self.bottom.recent.picker.as_mut().unwrap();
        let shell = picker.shell.clone();
        let session = picker.session;
        let request = picker.token;
        let bus = self.bus.clone();
        let selected = path.clone();
        thread::Builder::new()
            .name("devet-shell-history".into())
            .spawn(move || {
                let result = shell_history::read(&shell, &path).map_err(|e| {
                    format!("Could not load {shell} history ({}): {e}", path.display())
                });
                bus.post(Message::ShellHistory(session, request, result));
            })
            .map_err(|e| e.to_string())?;
        // The new source owns the list as soon as its worker starts. An old
        // file's rows and actions must not survive the change, even on error.
        picker.replace_file(None);
        picker.file_path = Some(selected);
        picker.loading = Some(request);
        self.present_terminal_recent(choice);
        Ok(())
    }

    pub(in crate::app) fn terminal_shell_history_done(
        &mut self,
        session: u64,
        request: u64,
        result: Result<FileHistory, String>,
    ) {
        if !self.terminal_recent_open()
            || self.bottom.current().map(|tab| tab.id) != Some(session)
            || !self.active_terminal_visible()
        {
            return;
        }
        let Some(picker) =
            self.bottom.recent.picker.as_mut().filter(|p| {
                p.session == session && p.can_read_file() && p.loading == Some(request)
            })
        else {
            return;
        };
        if let Ok(file) = &result
            && Some(&file.path) != picker.file_path.as_ref()
        {
            return;
        }
        picker.loading = None;
        let message = match result {
            Ok(file) => {
                picker.replace_file(Some(file));
                let count = picker.info.iter().filter(|i| i.file).count();
                let noun = if count == 1 { "command" } else { "commands" };
                format!(
                    "{count} additional {noun} · Ctrl+H to view source · {}",
                    picker.source_path()
                )
            }
            Err(e) => {
                picker.replace_file(None);
                e
            }
        };
        self.present_terminal_recent(self.choice);
        self.status(message);
    }

    pub(super) fn apply_recent_page(
        &mut self,
        token: u64,
        index: usize,
        op: RecentOp,
    ) -> Result<(), String> {
        let picker = self.bottom.recent.picker.as_mut().unwrap();
        let page = picker.page.unwrap();
        if index != page.index
            || !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|r| r.action == Action::TermRecent(token, index, op))
            })
        {
            return Ok(());
        }
        match op {
            RecentOp::Back => {
                self.cancel_terminal_recent();
            }
            RecentOp::Reload if page.mode == SOURCE => {
                self.cancel_terminal_recent();
                self.load_recent_file()?;
            }
            RecentOp::Open => {
                let Some((title, text)) = picker.document(page) else {
                    return Ok(());
                };
                self.dismiss_terminal_recent();
                self.terminal_document(Some(title), text);
            }
            RecentOp::EditCopy if page.mode == MULTILINE => {
                let text = picker.entries[index].value.clone();
                self.dismiss_terminal_recent();
                self.terminal_document(None, text);
            }
            RecentOp::Insert | RecentOp::Run if page.mode == MULTILINE => {
                let prompt = page.prompt.ok_or("Reopen the preview at a shell prompt")?;
                let value = &picker.entries[index].value;
                if !self.ui.review.with_untracked(|text| text == value) {
                    return Err("The command preview changed. Reopen the command.".into());
                }
                let tab = &mut self.bottom.tabs[self.bottom.active];
                if tab.id != picker.session || tab.exit.is_some() {
                    return Err("The terminal session changed".into());
                }
                tab.term
                    .send_recent_multiline(prompt, value, op == RecentOp::Run)?;
                tab.manual_input();
                self.dismiss_terminal_recent();
                self.reset_term_mark(self.bottom.side());
                self.focus(Focus::Terminal);
            }
            RecentOp::Copy(kind) => {
                let (text, html) = match page.mode {
                    OUTPUT => {
                        let snapshot = picker
                            .snapshot
                            .as_mut()
                            .ok_or("Terminal snapshot unavailable")?;
                        let command = snapshot
                            .commands
                            .get(&picker.entries[index].value)
                            .ok_or("Command not in snapshot")?;
                        history::output_data(
                            &mut snapshot.buffer,
                            command,
                            kind,
                            self.bottom.metrics,
                            self.ui.tools.panes[0].font(),
                        )?
                    }
                    MULTILINE if kind == TerminalCopy::Command => {
                        (picker.entries[index].value.clone(), None)
                    }
                    _ => return Ok(()),
                };
                self.bottom.write_clipboard(text, html)?;
                self.status("Copied from terminal history");
            }
            _ => {}
        }
        Ok(())
    }
}
