//! Workspace rules never become terminal input without explicit review.
//! Reload can only remove permissions from already-running sessions.
use super::*;
use crate::terminal::auto_replies::Rules;

pub(super) const SETTING: &str = "terminal.integrated.autoReplies";

pub(in crate::app) struct Plan {
    id: u64,
    root: PathBuf,
    rules: Rules,
    pub(in crate::app) focus: Focus,
}

pub(super) fn load(root: &Path) -> Result<Rules, String> {
    Rules::from_setting(devet_config::settings::load(root)?.get(SETTING))
}

impl App {
    pub(super) fn reconcile_auto_replies(&self, current: &Rules) {
        let mut changed = false;
        for tab in &self.bottom.tabs {
            if tab.root == self.root && tab.exit.is_none() {
                changed |= tab.term.retain_auto_replies(current);
            }
        }
        if changed {
            self.terminal_tabs();
            self.status(
                "Changed or removed auto replies stopped. Review new replies before applying them.",
            );
        }
    }

    pub(in crate::app) fn review_auto_replies(&mut self) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Err("Close the current dialog first".into());
        }
        let tab = self
            .bottom
            .current()
            .filter(|t| t.exit.is_none())
            .ok_or("Select a running terminal first")?;
        let rules = load(&tab.root).inspect_err(|_| {
            if tab.term.retain_auto_replies(&Rules::default()) {
                self.terminal_tabs();
            }
        })?;
        if tab.term.retain_auto_replies(&rules) {
            self.terminal_tabs();
        }
        if rules.is_empty() {
            return Err(format!(
                "No auto replies configured. Set {SETTING} in the terminal workspace."
            ));
        }
        let body = format!(
            "Terminal {} · {}\nWorkspace {}\n\n{}",
            self.bottom.active + 1,
            serde_json::json!(tab.title),
            serde_json::json!(tab.root.to_string_lossy()),
            profiles::reply_description(&rules),
        );
        let plan = Plan {
            id: tab.id,
            root: tab.root.clone(),
            rules,
            focus: if self.focus == Focus::Palette {
                Focus::Terminal
            } else {
                self.focus
            },
        };
        self.close_terminal_menu();
        self.hide_term_suggest();
        self.review(Review::TerminalReplies(plan), "Apply Auto Replies", body);
        Ok(())
    }

    pub(in crate::app) fn apply_auto_replies(&mut self, plan: Plan) -> Result<(), String> {
        let tab = self
            .bottom
            .current()
            .filter(|t| t.id == plan.id && t.root == plan.root && t.exit.is_none())
            .ok_or("The terminal changed. Review auto replies again.")?;
        let configured = load(&plan.root);
        if configured.as_ref().ok() != Some(&plan.rules) {
            tab.term
                .retain_auto_replies(&configured.unwrap_or_default());
            self.terminal_tabs();
            return Err("Terminal auto replies changed. Review the new settings.".into());
        }
        tab.term.set_auto_replies(plan.rules)?;
        self.terminal_tabs();
        self.status("Auto replies enabled for this terminal");
        Ok(())
    }

    pub(in crate::app) fn disable_auto_replies(&mut self) -> Result<(), String> {
        let tab = self.bottom.current().ok_or("Select a terminal first")?;
        tab.term.set_auto_replies(Rules::default())?;
        self.terminal_tabs();
        self.status("Auto replies disabled for this terminal");
        Ok(())
    }
}
