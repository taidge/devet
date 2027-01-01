//! Native window actions are consumed on the desktop event loop.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowAction {
    New,
    Move(u64),
    Return(u64),
}

// Compact windows have no file editor or bottom tool provider. Their local
// new-session commands must always create a visible terminal editor.
pub(super) fn palette_entry(cmd: &str) -> bool {
    if matches!(
        cmd,
        "termRunSelected"
            | "termRunFile"
            | "newPanelTerm"
            | "termProfilePanel"
            | "termToEditor"
            | "termProfileDefault"
    ) {
        return false;
    }
    cmd.starts_with("term")
        || matches!(
            cmd,
            "newTerm"
                | "prevTerm"
                | "nextTerm"
                | "splitTerm"
                | "joinTerm"
                | "leftTerm"
                | "rightTerm"
                | "clearTerm"
                | "restartTerm"
                | "killTerm"
                | "focusTerminal"
        )
}

pub(super) fn auxiliary_command(cmd: &str) -> Result<&str, String> {
    Ok(match cmd {
        "newTerm" | "newPanelTerm" => "termNewEditor",
        "termProfileNew" | "termProfilePanel" => "termProfileEditor",
        "quick" => "termQuick",
        "terminal" | "showTerminal" => "focusTerminal",
        "commands" | "choose" | "dismiss" | "exit" | "close" | "find" | "next" | "prev" => cmd,
        _ if palette_entry(cmd) || cmd.starts_with("workbench.action.terminal.") => cmd,
        _ => return Err("Use the main window for this command".into()),
    })
}

impl App {
    pub(super) fn terminal_document(&mut self, title: Option<String>, text: String) {
        if let Some(main) = &self.main_bus {
            main.send(Action::TerminalDocument { title, text });
            self.focus(Focus::Terminal);
        } else if let Some(title) = title {
            self.open_terminal_snapshot(title, text);
        } else {
            self.tabs.new_draft(&text);
            self.show(None);
            self.status("Opened an editable copy of the command in a new tab");
        }
    }
    pub(super) fn request_terminal_window(&mut self, cmd: &str) -> Result<(), String> {
        if self.window_action.is_some() || self.review.is_some() || self.quit {
            return Err("Finish the current window action first".into());
        }
        let action = match cmd {
            "termNewWindow" => WindowAction::New,
            "termToWindow" | "termToPanel" => {
                let id = self.window_terminal_id().ok_or("Select a terminal first")?;
                if cmd == "termToPanel" {
                    WindowAction::Return(id)
                } else {
                    WindowAction::Move(id)
                }
            }
            _ => return Err("Unknown terminal window action".into()),
        };
        self.window_action = Some(action);
        Ok(())
    }

    // Mount before removing a session from its owner. If creating the view
    // fails the source still owns its grid, process, focus and split pair.
    pub(super) fn prepare_terminal_window(
        &mut self,
        action: WindowAction,
        main_bus: Bus,
    ) -> Result<(WindowApp, App), String> {
        let root = match action {
            WindowAction::New => self.root.clone(),
            WindowAction::Move(id) => self.window_terminal_root(id).ok_or("Terminal closed")?,
            WindowAction::Return(_) => return Err("Cannot return to an auxiliary window".into()),
        };
        let window = desktop_window();
        let mut child =
            create_with_themes(&window, &root, self.theme_library.clone(), self.host_theme);
        child.auxiliary = true;
        child.bus.wake = self.bus.wake.clone();
        child.main_bus = Some(main_bus);
        child.user_settings = self.user_settings.clone();
        child.open_terminal_settings();
        if self.root == root {
            child.restore_terminal_profile(self.preferred_terminal_profile());
        }
        set(child.ui.root, name(&root));
        window
            .mount(ui::terminal_window(child.ui, child.bus.clone()))
            .map_err(|e| e.to_string())?;
        match action {
            WindowAction::New => child.cmd("termNewEditor")?,
            WindowAction::Move(id) => {
                self.transfer_terminal(&mut child, id, true)?;
            }
            WindowAction::Return(_) => unreachable!(),
        }
        Ok((window, child))
    }
}
