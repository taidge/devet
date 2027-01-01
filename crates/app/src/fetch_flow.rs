//! Network fetches and local ref removal are separate reviewed jobs.
//! The results palette can be hidden while a batch continues in the worker.
use super::*;
use git::fetch::{Control, Entry, Plan as FetchPlan, Report, ResultKind};

const RESULTS: &str = "gitFetchResults";

fn remove_pruned_refs(filter: &mut Filter, removed: &[String]) {
    if let Filter::Selected(refs) = filter {
        let gone: HashSet<_> = removed.iter().collect();
        refs.retain(|id| !gone.contains(id));
        if refs.is_empty() {
            *filter = Filter::Current;
        }
    }
}

impl App {
    pub(super) fn reset_fetch(&mut self) {
        if let Some(run) = self.scm.fetch_control.take() {
            run.cancel();
        }
        self.dismiss_fetch_results();
        self.scm.fetch_entries.clear();
        self.scm.fetch_progress.clear();
        self.scm.prune_pending = None;
        self.scm.auto_prune_review = false;
    }

    pub(super) fn confirm_fetch(&mut self, plan: FetchPlan, prune: bool) -> Result<(), String> {
        if self.quit || !self.ui.palette.get_untracked().is_empty() || self.review.is_some() {
            return Err("Fetch review cancelled".into());
        }
        if self.repository()?.root != plan.root() {
            return Err("Active Git repository changed".into());
        }
        let title = plan.title();
        let body = plan.describe();
        self.review(Review::Fetch { plan, prune }, title, body);
        Ok(())
    }

    pub(in crate::app) fn apply_fetch(
        &mut self,
        plan: FetchPlan,
        prune: bool,
    ) -> Result<(), String> {
        if self.repository()?.root != plan.root() {
            return Err("Active Git repository changed".into());
        }
        if self.scm.busy {
            if prune {
                self.defer_prune(plan);
            }
            return Err("Git is busy. Review the operation again when it finishes.".into());
        }
        let id = self.scm.id + 1;
        let bus = self.bus.clone();
        let control = Control::new(move |label| bus.post(Message::FetchProgress(id, label)));
        let title = plan.title();
        self.start_git(Job::Fetch(plan, control.clone()))?;
        if !prune {
            self.scm.fetch_entries.clear();
        } else {
            // The proposal has already been reviewed. Preserve the fetch
            // outcome without prompting a second time after this transaction.
            for entry in &mut self.scm.fetch_entries {
                if entry.kind == ResultKind::Fetched {
                    entry.detail = "Fetched tracking branches.".into();
                }
            }
        }
        self.scm.fetch_progress = format!("{title}…");
        self.scm.fetch_control = Some(control);
        self.scm.prune_pending = None;
        self.scm.auto_prune_review = false;
        self.show_fetch_results()
    }

    pub(in crate::app) fn fetch_progress(&mut self, id: u64, label: String) {
        if self.scm.id != id
            || self
                .scm
                .fetch_control
                .as_ref()
                .is_none_or(|c| c.cancelled())
        {
            return;
        }
        self.scm.fetch_progress = label.clone();
        set(self.ui.scm.summary, label);
        self.fetch_result_choices(&self.ui.palette.get_untracked());
    }

    pub(in crate::app) fn stop_fetch(&mut self, id: u64) -> Result<(), String> {
        let control = self
            .scm
            .fetch_control
            .as_ref()
            .filter(|_| id == self.scm.id)
            .ok_or("This fetch is no longer running")?;
        control.cancel();
        self.scm.fetch_progress = "Stopping after the current Git operation…".into();
        set(self.ui.scm.summary, self.scm.fetch_progress.clone());
        self.status(self.scm.fetch_progress.clone());
        self.fetch_result_choices(&self.ui.palette.get_untracked());
        Ok(())
    }

    pub(super) fn finish_fetch(&mut self, report: Report) {
        let stopped = self.scm.fetch_control.take().is_some_and(|c| c.cancelled());
        self.scm.fetch_progress.clear();
        self.scm.branches.clear();
        if !report.removed.is_empty() {
            remove_pruned_refs(&mut self.scm.filter, &report.removed);
            set(
                self.ui.scm.history_filter,
                history_filter::label(&self.scm.filter),
            );
        }
        self.scm.fetch_entries.extend(report.entries);
        self.scm.prune_pending = if stopped { None } else { report.prune };
        let mode = self.ui.palette.get_untracked();
        self.scm.auto_prune_review = self.scm.prune_pending.is_some() && mode == RESULTS;
        let count = |kind| {
            self.scm
                .fetch_entries
                .iter()
                .filter(|e| e.kind == kind)
                .count()
        };
        let mut summary = format!(
            "Git · {} fetched · {} skipped · {} failed",
            count(ResultKind::Fetched),
            count(ResultKind::Skipped),
            count(ResultKind::Failed)
        );
        if stopped || count(ResultKind::Cancelled) > 0 {
            summary.push_str(" · Stopped");
        }
        if !report.removed.is_empty() {
            summary.push_str(&format!(" · {} pruned", report.removed.len()));
        } else if self.scm.prune_pending.is_some() {
            summary.push_str(" · Review stale tracking branches");
        }
        self.status(summary);
        self.fetch_result_choices(&mode);
    }

    pub(super) fn fetch_failed(&mut self, title: &str, reason: &str) {
        self.scm.fetch_control = None;
        self.scm.fetch_progress.clear();
        self.scm.prune_pending = None;
        self.scm.auto_prune_review = false;
        self.scm.fetch_entries.push(Entry {
            remote: title.into(),
            kind: ResultKind::Failed,
            detail: reason.into(),
        });
        self.fetch_result_choices(&self.ui.palette.get_untracked());
    }

    // Wait for the refreshed graph and refs before offering the second
    // confirmation. Never replace an unrelated palette or reopen a closed one.
    pub(super) fn finish_prune_review(&mut self) {
        if self.scm.busy || !std::mem::take(&mut self.scm.auto_prune_review) {
            return;
        }
        if self.ui.palette.get_untracked() == RESULTS
            && !self.quit
            && let Err(reason) = self.review_prune()
        {
            self.status(reason);
        }
    }

    pub(super) fn review_prune(&mut self) -> Result<(), String> {
        if self.scm.busy {
            return Err("Wait for the Git refresh to finish".into());
        }
        let plan = self
            .scm
            .prune_pending
            .as_ref()
            .ok_or("No stale tracking branches to review")?;
        if plan.root() != self.repository()?.root {
            return Err("Active Git repository changed".into());
        }
        self.dismiss_fetch_results();
        self.scm.auto_prune_review = false;
        let plan = self.scm.prune_pending.take().unwrap();
        self.confirm_fetch(plan, true)
    }

    pub(in crate::app) fn defer_prune(&mut self, plan: FetchPlan) {
        if self
            .scm
            .status
            .as_ref()
            .is_some_and(|s| s.root == plan.root())
        {
            self.scm.prune_pending = Some(plan);
            self.status("Fetch complete · No branches pruned · Use Git: Review Stale Tracking Branches to resume");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_fetch_results_keeps_the_worker_and_ignores_other_tickets() {
        let tmp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, tmp.path());
        let control = Control::default();
        app.scm.fetch_control = Some(control.clone());
        let id = app.scm.id;
        app.fetch_progress(id, "Fetching origin".into());
        app.fetch_progress(id + 1, "Wrong repository".into());
        assert_eq!(app.scm.fetch_progress, "Fetching origin");
        app.cmd("gitFetchResults").unwrap();
        let stop = app.ui.choices.get_untracked()[0].action.clone();
        assert!(stop == Action::GitStopFetch(id));
        app.act(Action::Cmd("dismiss".into())).unwrap();
        app.fetch_progress(id, "Fetching backup".into());
        assert!(app.ui.palette.get_untracked().is_empty());
        assert!(!control.cancelled());
        assert!(app.act(Action::GitStopFetch(id + 1)).is_err());
        assert!(!control.cancelled());
        app.cmd("gitFetchResults").unwrap();
        assert!(
            app.ui
                .choices
                .get_untracked()
                .iter()
                .any(|i| i.label == "Fetching backup")
        );
        app.act(stop).unwrap();
        assert!(control.cancelled());
        app.fetch_progress(id, "Ignored after stop".into());
        assert!(app.scm.fetch_progress.contains("Stopping"));
        app.reset_fetch();
        assert!(app.cmd("gitFetchResults").is_err());
    }

    #[test]
    fn pruning_removes_only_exact_ref_ids_from_the_history_scope() {
        let ids = [
            "refs/remotes/a/topic",
            "refs/remotes/aa/topic",
            "refs/remotes/a/topic2",
            "refs/tags/a/topic",
            "refs/heads/a/topic",
        ]
        .map(str::to_owned);
        let mut filter = Filter::Selected(ids.to_vec());
        remove_pruned_refs(&mut filter, &ids[..1]);
        assert_eq!(filter, Filter::Selected(ids[1..].to_vec()));
        remove_pruned_refs(&mut filter, &ids);
        assert_eq!(filter, Filter::Current);
        filter = Filter::All;
        remove_pruned_refs(&mut filter, &ids);
        assert_eq!(filter, Filter::All);
    }
}
