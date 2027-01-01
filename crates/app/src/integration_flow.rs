//! Transition from the source picker to a reviewed repository mutation.
//! On conflict the existing merge editor owns individual file resolutions.
use super::*;
use git::integration::{Kind, Plan as IntegrationPlan, Request as Integration};

const CHECK: &str = "gitIntegrationCheck";

impl App {
    pub(super) fn resume_integration(&mut self, cmd: &str) -> Result<(), String> {
        let repo = self.repository()?;
        let kind = repo
            .operation
            .ok_or("No Git operation in progress. Refresh Source Control.")?;
        let request = match (cmd, kind) {
            ("gitMergeContinue", Kind::Merge)
            | ("gitRebaseContinue", Kind::Rebase)
            | ("gitCherryPickContinue", Kind::CherryPick)
            | ("gitContinueOperation", _) => Integration::Continue(kind),
            ("gitMergeAbort", Kind::Merge)
            | ("gitRebaseAbort", Kind::Rebase)
            | ("gitCherryPickAbort", Kind::CherryPick)
            | ("gitAbortOperation", _) => Integration::Abort(kind),
            ("gitRebaseSkip", Kind::Rebase) => Integration::SkipRebase,
            _ => return Err("The current Git operation changed. Refresh Source Control.".into()),
        };
        self.git_preflight(&repo.root)?;
        self.start_git(Job::PlanIntegration(
            request,
            repo.branch.clone(),
            repo.head.clone(),
        ))?;
        self.choice = 0;
        set(self.ui.palette, CHECK.to_owned());
        set(self.ui.filter, String::new());
        self.git_choices();
        self.focus(Focus::Palette);
        Ok(())
    }
    pub(in crate::app) fn dismiss_integration(&mut self) {
        if self.ui.palette.get_untracked() != CHECK {
            return;
        }
        set(self.ui.palette, String::new());
        set(self.ui.choices, vec![]);
        set(self.ui.filter, String::new());
        if self.focus == Focus::Palette {
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
        }
    }
    pub(super) fn cancelled_integration(&mut self, job: &Job) -> bool {
        let Job::PlanIntegration(request, branch, head) = job else {
            return false;
        };
        if matches!(request, Integration::Start(..)) {
            return false;
        }
        let cancelled = self.ui.palette.get_untracked() != CHECK
            || self.scm.status.as_ref().is_none_or(|s| {
                &s.head != head || &s.branch != branch || s.operation != Some(request.kind())
            });
        self.dismiss_integration();
        cancelled
    }
    pub(super) fn confirm_integration(&mut self, plan: IntegrationPlan) -> Result<(), String> {
        if self.quit || !self.ui.palette.get_untracked().is_empty() {
            return Err("Git operation cancelled".into());
        }
        let root = self.repository()?.root.clone();
        self.git_preflight(&root)?;
        let title = plan.request.title();
        let body = plan.describe();
        self.review(
            Review::Integration {
                epoch: self.scm.epoch,
                root,
                plan,
            },
            title,
            body,
        );
        Ok(())
    }
    pub(in crate::app) fn apply_integration(
        &mut self,
        epoch: u64,
        root: PathBuf,
        plan: IntegrationPlan,
    ) -> Result<(), String> {
        if self.scm.epoch != epoch || self.repository()?.root != root {
            return Err("Repository changed. Review again.".into());
        }
        self.git_preflight(&root)?;
        self.start_git(Job::Integrate(plan))
    }
    pub(super) fn open_next_conflict(&mut self) -> Result<(), String> {
        let path = self
            .repository()?
            .changes
            .iter()
            .find(|c| c.kind == 'U')
            .ok_or("No unmerged files.")?
            .path
            .clone();
        self.begin_merge(path)
    }
    pub(super) fn integration_status(&mut self, status: &Status) {
        let ui = self.ui.scm;
        set(ui.operation, status.operation);
        set(ui.rebase, status.rebase.clone());
        set(
            ui.conflicts,
            status.changes.iter().filter(|c| c.kind == 'U').count(),
        );
        if status.operation.is_some() && self.focus == Focus::Commit {
            self.focus(Focus::Code);
        }
    }
    pub(super) fn integration_finished(&mut self, request: &Integration, warning: Option<String>) {
        if let Some(message) = warning {
            set(self.ui.scm.error, message.clone());
            self.status(message);
        } else {
            self.status(format!("Git · {} complete", request.title()));
        }
    }
}
