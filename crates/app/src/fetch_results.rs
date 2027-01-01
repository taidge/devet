//! Read-only fetch report. Closing this view leaves the worker and any
//! pending prune review intact. Only the explicit Stop action cancels.
use super::*;
use git::fetch::{Entry, ResultKind};

const MODE: &str = "gitFetchResults";
const CANDIDATE_LIMIT: usize = 50;

fn item(label: impl Into<String>, detail: impl Into<String>, icon: &str) -> Item {
    Item {
        label: label.into(),
        detail: detail.into(),
        icon: icon.into(),
        action: Action::GitRemoteNotice,
        depth: 0,
        active: false,
    }
}

fn status(kind: ResultKind) -> (&'static str, &'static str) {
    match kind {
        ResultKind::Failed => ("Failed", "error"),
        ResultKind::Skipped => ("Skipped", "warning"),
        ResultKind::Cancelled => ("Cancelled", "stop"),
        ResultKind::Fetched => ("Fetched", "ref-on"),
        ResultKind::Pruned => ("Pruned", "trash"),
    }
}

fn rows<'a>(
    entries: &[Entry],
    running: Option<(u64, bool)>,
    progress: &str,
    candidates: impl Iterator<Item = &'a str>,
    query: &str,
) -> Vec<Item> {
    let mut out = Vec::new();
    let filter = query.trim().to_lowercase();
    let matches = |value: &str| {
        let value = value.to_lowercase();
        filter.split_whitespace().all(|part| value.contains(part))
    };
    if let Some((id, stopping)) = running {
        if stopping {
            out.push(item(
                "Stopping fetch…",
                "Waiting for the current remote",
                "stop",
            ));
        } else {
            let mut stop = item("Stop Fetch", "After the current remote", "stop");
            stop.action = Action::GitStopFetch(id);
            out.push(stop);
        }
        if !progress.is_empty() {
            out.push(item(progress, "Esc to hide", "refresh"));
        }
    }

    // Preview a bounded slice, but search the entire proposal. Review always
    // applies to the complete set, even if only one candidate matched.
    let mut preview = Vec::new();
    let mut total = 0;
    let mut matched = 0;
    for reference in candidates {
        total += 1;
        if filter.is_empty() || matches(&format!("stale tracking branch {reference}")) {
            matched += 1;
            if preview.len() < CANDIDATE_LIMIT {
                let display = reference.strip_prefix("refs/remotes/").unwrap_or(reference);
                preview.push(item(display, "Stale tracking branch", "warning"));
            }
        }
    }
    if running.is_none() && total != 0 && (matched > 0 || matches("review prune tracking branches"))
    {
        let mut review = item(
            "Review Prune…",
            if total == 1 {
                "Review 1 stale tracking branch".to_owned()
            } else {
                format!("Review all {total} stale tracking branches")
            },
            "trash",
        );
        review.action = Action::Cmd("gitReviewPrune".into());
        out.push(review);
    }

    let kinds = [
        ResultKind::Failed,
        ResultKind::Skipped,
        ResultKind::Cancelled,
        ResultKind::Fetched,
        ResultKind::Pruned,
    ];
    if filter.is_empty() && !entries.is_empty() {
        let counts = kinds
            .iter()
            .filter_map(|&kind| {
                let n = entries.iter().filter(|entry| entry.kind == kind).count();
                (n != 0).then(|| format!("{n} {}", status(kind).0.to_lowercase()))
            })
            .collect::<Vec<_>>();
        out.push(item("Fetch results", counts.join(" · "), "info"));
    }
    for kind in kinds {
        let (label, icon) = status(kind);
        for e in entries.iter().filter(|entry| entry.kind == kind) {
            if filter.is_empty() || matches(&format!("{label} {} {}", e.remote, e.detail)) {
                out.push(item(format!("{label} · {}", e.remote), &e.detail, icon));
            }
        }
    }
    if matched > preview.len() {
        out.push(item(
            format!("Showing {} of {matched} stale refs", preview.len()),
            "Type to narrow the list",
            "info",
        ));
    }
    out.extend(preview);
    if out.is_empty() {
        out.push(item(
            "No matching results",
            "Try a remote, status or message",
            "info",
        ));
    }
    out
}

impl App {
    pub(super) fn show_fetch_results(&mut self) -> Result<(), String> {
        if self.scm.fetch_entries.is_empty()
            && self.scm.fetch_control.is_none()
            && self.scm.prune_pending.is_none()
        {
            return Err("No fetch results for this repository".into());
        }
        self.choice = 0;
        set(self.ui.filter, String::new());
        set(self.ui.palette, MODE.into());
        self.fetch_result_choices(MODE);
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(super) fn fetch_result_choices(&mut self, mode: &str) -> bool {
        if mode != MODE || self.ui.palette.get_untracked() != MODE {
            return false;
        }
        let running = self
            .scm
            .fetch_control
            .as_ref()
            .map(|control| (self.scm.id, control.cancelled()));
        let mut items = rows(
            &self.scm.fetch_entries,
            running,
            &self.scm.fetch_progress,
            self.scm
                .prune_pending
                .iter()
                .flat_map(|plan| plan.candidates()),
            &self.ui.filter.get_untracked(),
        );
        self.choice = self.choice.min(items.len() - 1);
        for row in &mut items {
            if row.action == Action::GitRemoteNotice {
                row.action = Action::GitFetchDetail(row.label.clone(), row.detail.clone());
            }
        }
        // Read-only entries are still browsable. The palette uses this row
        // to show the full message for clipped remote names and errors.
        items[self.choice].active = true;
        set(self.ui.choices, items);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn dismiss_fetch_results(&mut self) {
        if self.ui.palette.get_untracked() != MODE {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_first_search_includes_full_detail_and_status() {
        let entries = [
            Entry {
                remote: "origin".into(),
                kind: ResultKind::Fetched,
                detail: "Updated main".into(),
            },
            Entry {
                remote: "backup".into(),
                kind: ResultKind::Failed,
                detail: "Could not contact server".into(),
            },
            Entry {
                remote: "other".into(),
                kind: ResultKind::Skipped,
                detail: "Disabled by config".into(),
            },
        ];
        let view = |query| rows(&entries, None, "", std::iter::empty(), query);
        let all = view("");
        assert!(all[0].detail.contains("1 failed"));
        assert!(all[0].detail.contains("1 fetched"));
        assert_eq!(all[1].label, "Failed · backup");
        assert!(all.iter().all(|row| row.action == Action::GitRemoteNotice));
        let filtered = view("server BACKUP failed");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].detail, "Could not contact server");
        assert_eq!(view("missing")[0].label, "No matching results");
    }

    #[test]
    fn stop_action_is_bound_to_the_running_job() {
        let view = |stopping| {
            rows(
                &[],
                Some((87, stopping)),
                "Fetching origin",
                std::iter::empty(),
                "",
            )
        };
        let running = view(false);
        assert!(running[0].action == Action::GitStopFetch(87));
        assert_eq!(running[1].label, "Fetching origin");
        assert!(
            view(true)
                .iter()
                .all(|i| i.action == Action::GitRemoteNotice)
        );
    }

    #[test]
    fn preview_filters_all_candidates_but_review_always_covers_the_full_set() {
        let refs = (0..=CANDIDATE_LIMIT)
            .map(|i| format!("refs/remotes/origin/topic-{i}"))
            .collect::<Vec<_>>();
        let view = |query| rows(&[], None, "", refs.iter().map(String::as_str), query);
        let full = view("");
        assert_eq!(full.len(), CANDIDATE_LIMIT + 2);
        assert!(full[0].action == Action::Cmd("gitReviewPrune".into()));
        let filtered = view("topic-50");
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].detail, full[0].detail);
        assert_eq!(filtered[1].label, "origin/topic-50");
    }
}
