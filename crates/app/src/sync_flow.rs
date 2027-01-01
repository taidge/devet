//! Only the confirmed step is sent to the worker. A new review is created
//! after the workbench has caught up with the result, including history reads.
use super::*;
use git::sync::{Mode, Plan as SyncPlan};

const CHECK: &str = "gitSyncCheck";
const CHANGED: &str = "Repository or branch changed. Start synchronization again.";

impl App {
    pub(super) fn start_sync(&mut self, cmd: &str) -> Result<(), String> {
        let mode = match cmd {
            "gitSync" => Mode::Sync,
            "gitPullRebase" => Mode::PullRebase,
            "gitSyncRebase" => Mode::SyncRebase,
            _ => return Err("Unknown synchronization command".into()),
        };
        let repo = self.repository()?;
        if repo.operation.is_some() {
            return Err("Finish the current Git operation before synchronizing.".into());
        }
        if repo.branch.starts_with("Detached · ") {
            return Err("Switch to a local branch before synchronizing.".into());
        }
        self.git_preflight(&repo.root)?;
        self.start_git(Job::PlanSync(mode, repo.branch.clone(), repo.head.clone()))?;
        self.choice = 0;
        set(self.ui.palette, CHECK.to_owned());
        set(self.ui.filter, String::new());
        self.git_choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(in crate::app) fn dismiss_sync(&mut self) {
        self.scm.sync_pending = None;
        if self.ui.palette.get_untracked() != CHECK {
            return;
        }
        set(self.ui.palette, String::new());
        set(self.ui.filter, String::new());
        set(self.ui.choices, vec![]);
        if self.focus == Focus::Palette {
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
        }
    }

    pub(super) fn cancelled_sync(&mut self, job: &Job) -> bool {
        let Job::PlanSync(_, branch, head) = job else {
            return false;
        };
        let cancelled = self.ui.palette.get_untracked() != CHECK
            || self
                .scm
                .status
                .as_ref()
                .is_none_or(|s| &s.branch != branch || &s.head != head);
        self.dismiss_sync();
        cancelled
    }

    pub(super) fn finish_sync_review(&mut self) {
        if self.scm.busy {
            return;
        }
        let Some(plan) = self.scm.sync_pending.take() else {
            return;
        };
        if self.quit || !self.ui.palette.get_untracked().is_empty() || self.review.is_some() {
            self.status("Git · Sync stopped before the next step");
            return;
        }
        let check = self.repository().and_then(|status| {
            if !plan.current(status) {
                return Err(CHANGED.into());
            }
            self.git_preflight(&status.root)
        });
        if let Err(reason) = check {
            set(self.ui.scm.error, reason.clone());
            self.status(reason);
            return;
        }
        let body = plan.describe();
        let title = plan.title();
        self.review(
            Review::Sync {
                epoch: self.scm.epoch,
                plan,
            },
            title,
            body,
        );
    }

    pub(in crate::app) fn apply_sync(&mut self, epoch: u64, plan: SyncPlan) -> Result<(), String> {
        let now = self.repository()?;
        if self.scm.epoch != epoch || !plan.current(now) {
            return Err(CHANGED.into());
        }
        self.git_preflight(&now.root)?;
        self.start_git(Job::Sync(plan))
    }
}
