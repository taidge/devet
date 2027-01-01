//! Stash actions share the normal SCM approval, document and repository lifecycle.
use super::*;
use git::stash::{Entry, Plan as StashPlan, Request as StashRequest};

const MENU: &[(&str, &str, &str)] = &[
    ("gitStash", "Stash Changes…", "Tracked files"),
    (
        "gitStashIncludeUntracked",
        "Stash Including Untracked…",
        "Also save new files",
    ),
    ("gitStashStaged", "Stash Staged Changes…", "Only the index"),
    ("gitStashView", "View Stash…", "Preview saved changes"),
    ("gitStashApply", "Apply Stash…", "Restore and keep"),
    ("gitStashPop", "Pop Stash…", "Remove after restoring"),
    ("gitStashDrop", "Drop Stash…", "Delete one entry"),
    (
        "gitStashApplyLatest",
        "Apply Latest Stash",
        "Restore and keep",
    ),
    (
        "gitStashPopLatest",
        "Pop Latest Stash",
        "Remove after restoring",
    ),
    ("gitStashDropAll", "Drop All Stashes…", "Delete all entries"),
];

impl App {
    pub(super) fn stash_menu(&mut self) -> Result<(), String> {
        self.repository()?;
        self.choice = 0;
        set(self.ui.filter, String::new());
        set(self.ui.palette, "gitStashMenu".into());
        self.stash_menu_choices("gitStashMenu");
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(super) fn stash_menu_choices(&mut self, mode: &str) -> bool {
        if mode != "gitStashMenu" {
            return false;
        }
        let query = self.ui.filter.get_untracked().to_lowercase();
        let mut rows: Vec<_> = MENU
            .iter()
            .filter(|(_, label, detail)| {
                let haystack = format!("{label} {detail}").to_lowercase();
                query.split_whitespace().all(|part| haystack.contains(part))
            })
            .map(|&(cmd, label, detail)| Item {
                label: label.into(),
                detail: detail.into(),
                icon: "git".into(),
                action: Action::Cmd(cmd.into()),
                depth: 0,
                active: false,
            })
            .collect();
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(super) fn confirm_stash(&mut self, plan: StashPlan) -> Result<(), String> {
        if self.quit || !self.ui.palette.get_untracked().is_empty() {
            return Err("Stash operation cancelled".into());
        }
        let root = self.repository()?.root.clone();
        if plan.request.writing() {
            self.git_preflight(&root)?;
        }
        let body = plan.describe();
        let title = plan.request.title();
        self.review(
            Review::Stash {
                root,
                epoch: self.scm.epoch,
                plan,
            },
            title,
            body,
        );
        Ok(())
    }

    pub(in crate::app) fn apply_stash(
        &mut self,
        epoch: u64,
        root: PathBuf,
        plan: StashPlan,
    ) -> Result<(), String> {
        if self.scm.epoch != epoch || self.repository()?.root != root {
            return Err("Repository changed. Review the stash again.".into());
        }
        if plan.request.writing() {
            self.git_preflight(&root)?;
        }
        self.start_git(Job::Stash(plan))
    }

    pub(super) fn clear_stash_preview(&mut self) {
        self.scm.stash_preview = None;
        set(self.ui.scm.stash_preview, false);
    }
    pub(super) fn show_stash_preview(&mut self, entry: Entry, patch: Patch) {
        self.text_diff(
            format!("stash@{{{}}}  ·  {}", entry.index, entry.message),
            patch,
        );
        self.scm.stash_preview = Some(entry);
        set(self.ui.scm.stash_preview, true);
        if let Some(node) = self.ui.scm.patch_node.get_untracked() {
            let _ = self
                .scope
                .action(glory::render::Action::ScrollTo { node, x: 0., y: 0. });
        }
        self.status("Stash preview · Esc to close");
    }

    pub(super) fn stash_finished(&mut self, request: &StashRequest, warning: Option<String>) {
        // Any deletion can renumber the remaining entries.
        if self.scm.stash_preview.is_some() {
            let _ = self.scm_cmd("closeDiff");
        }
        if let Some(message) = warning {
            set(self.ui.scm.error, message.clone());
            self.status(message);
        } else {
            self.status(format!("Git · {} complete", request.title()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stash_menu_and_preview_actions_are_registered() {
        for cmd in MENU.iter().map(|row| row.0).chain([
            "gitStashMenu",
            "gitStashApplyEditor",
            "gitStashPopEditor",
            "gitStashDropEditor",
        ]) {
            assert_eq!(
                COMMANDS.iter().filter(|row| row.0 == cmd).count(),
                1,
                "{cmd}"
            );
        }
    }
}
