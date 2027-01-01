//! Explicit scrollback navigation always belongs to the active pane. It uses
//! the live grid size even while the rendered frame still reflects a resize.
use super::*;

fn distance(command: &str, rows: usize) -> Option<isize> {
    let page = isize::try_from(rows.max(1)).ok()?;
    Some(match command {
        "termScrollUp" => 1,
        "termScrollDown" => -1,
        "termScrollUpPage" => page,
        "termScrollDownPage" => -page,
        "termScrollToTop" => isize::MAX,
        "termScrollToBottom" => isize::MIN,
        _ => return None,
    })
}

impl App {
    /// Stop at the displayed row before taking a selection or search snapshot.
    pub(super) fn stop_term_scroll(&self, tab: &Session) {
        tab.term.cancel_smooth_scroll();
        if tab.exit.is_some() {
            self.schedule_terminal_timeout();
        }
    }

    pub(in crate::app) fn term_scroll_command(&mut self, command: &str) -> Result<(), String> {
        let state = self
            .bottom
            .term()
            .ok_or("No active terminal")?
            .mouse_state();
        if state.alternate() {
            return Err("Scrollback is unavailable in the alternate terminal screen".into());
        }
        let delta = distance(command, state.rows).ok_or("Unknown terminal scroll command")?;
        self.close_terminal_menu();
        self.hide_term_suggest();
        self.dismiss_terminal_history();
        if !self.active_terminal_visible() {
            // The existing session was checked above. Never launch a shell
            // merely because a scroll command came from the command palette.
            self.panel_command("showTerminal")?;
        }
        self.hover_terminal_link(None);
        self.clear_term_selection();
        self.reset_term_mark(self.bottom.side());
        let tab = &mut self.bottom.tabs[self.bottom.active];
        tab.mouse.reset_wheel();
        tab.term.scroll(delta);
        if tab.exit.is_some() {
            self.schedule_terminal_timeout();
        }
        self.focus(Focus::Terminal);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_commands_use_the_live_page_size_and_exact_endpoints() {
        for rows in [2, 7, 24, 61, 200] {
            assert_eq!(distance("termScrollUp", rows), Some(1));
            assert_eq!(distance("termScrollDown", rows), Some(-1));
            assert_eq!(distance("termScrollUpPage", rows), Some(rows as isize));
            assert_eq!(distance("termScrollDownPage", rows), Some(-(rows as isize)));
            assert_eq!(distance("termScrollToTop", rows), Some(isize::MAX));
            assert_eq!(distance("termScrollToBottom", rows), Some(isize::MIN));
            assert_eq!(distance("termMarkPrev", rows), None);
        }
    }
}
