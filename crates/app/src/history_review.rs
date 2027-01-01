//! Review a commit directly from the graph, independently of the pinned
//! comparison and the commit-details sidebar.
use super::*;

pub(super) struct Pending {
    ticket: u64,
    action: u64,
    root: PathBuf,
    view: u64,
    index: usize,
    commit: Commit,
}

impl App {
    pub(super) fn open_graph_review(&mut self, view: u64, index: usize) -> Result<(), String> {
        let history = self
            .scm
            .history
            .as_ref()
            .filter(|h| {
                self.panel == "scm"
                    && self.ui.scm.history.get_untracked()
                    && h.view_id == view
                    && h.current.is_none()
            })
            .ok_or("History changed. Select the commit again.")?;
        let commit = history
            .commits
            .get(index)
            .ok_or("Commit unavailable")?
            .clone();
        let root = self.repository()?.root.clone();
        // Files and subsequent section reads use the same immutable commit.
        // Git compares merges to parent #1 and root commits to the empty tree.
        self.start_git(Job::History(Read::Files(commit.clone())))?;
        let history = self.scm.history.as_mut().ok_or("History closed")?;
        history.review_request = Some(Pending {
            ticket: self.scm.id,
            action: self.comparison,
            root,
            view,
            index,
            commit,
        });
        Ok(())
    }

    // A consumed graph request, even a stale one, must never populate the
    // sidebar's file list. Ordinary commit and comparison reads pass through.
    pub(super) fn complete_graph_review(&mut self, files: &[File]) -> bool {
        let Some(history) = self.scm.history.as_mut() else {
            return false;
        };
        let Some(request) = history.review_request.take() else {
            return false;
        };
        if request.ticket != self.scm.id
            || request.action != self.comparison
            || self.panel != "scm"
            || !self.ui.scm.history.get_untracked()
            || !self.ui.palette.get_untracked().is_empty()
            || self
                .scm
                .status
                .as_ref()
                .is_none_or(|s| s.root != request.root)
            || history.view_id != request.view
            || history.current.is_some()
            || history
                .commits
                .get(request.index)
                .is_none_or(|c| c.oid != request.commit.oid)
        {
            return true;
        }
        if files.is_empty() {
            if self.diff_open() {
                let _ = self.scm_cmd("closeDiff");
            }
            self.status(format!("{:.8} · No file changes", request.commit.oid));
        } else {
            // Match the ordering of View All Changes in the file browser,
            // including numeric names and files beyond the current page.
            let mut paths = history_tree::Paths::default();
            paths.reset(files, self.scm.history_tree);
            self.start_multi(MultiDiff::snapshot(
                request.commit,
                paths.ordered_files(files),
            ));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(window: &WindowApp, root: &Path) -> App {
        let mut app = create(window, root);
        app.panel = "scm";
        set(app.ui.scm.history, true);
        set(app.ui.scm.history_position, 480.);
        // Reserve the section worker so tests can inspect the exact Git
        // request queued by MultiDiff without starting a real process.
        app.scm.section_read = Some(u64::MAX);
        app.scm.id = 41;
        let mut pin = Commit::default();
        pin.oid = "a".repeat(40);
        let mut target = Commit::default();
        target.oid = "b".repeat(40);
        target.subject = "target".into();
        app.scm.status = Some(Status {
            operation: None,
            rebase: None,
            root: root.to_owned(),
            branch: "main".into(),
            head: pin.oid.clone(),
            upstream: String::new(),
            ahead: 0,
            behind: 0,
            changes: vec![],
        });
        app.scm.comparison.pin(root, &pin);
        let mut history = History {
            view_id: 17,
            commits: vec![pin, target.clone()],
            review_request: Some(Pending {
                ticket: app.scm.id,
                action: app.comparison,
                root: root.to_owned(),
                view: 17,
                index: 1,
                commit: target.clone(),
            }),
            ..Default::default()
        };
        history.inline.expand(&target.oid, 27);
        app.scm.history = Some(history);
        app
    }

    #[test]
    fn snapshot_uses_graph_commit_and_preserves_pin_expansion_and_position() {
        let tmp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = fixture(&window, tmp.path());
        let files = [File {
            kind: 'R',
            path: "new.rs".into(),
            previous: Some("old.rs".into()),
        }];
        assert!(app.complete_graph_review(&files));
        assert!(!app.complete_graph_review(&files));
        let review = app.scm.multi.as_mut().unwrap();
        assert!(!review.live());
        assert_eq!(review.title(), "bbbbbbbb · target");
        let Some((_, Job::Section(git::multi::Request::Snapshot(commit, file)))) =
            review.next_read()
        else {
            panic!("expected a single-commit read")
        };
        assert_eq!(commit.oid, "b".repeat(40));
        assert_eq!(file.path, files[0].path);
        assert_eq!(file.previous, files[0].previous);
        let h = app.scm.history.as_ref().unwrap();
        assert_eq!(h.view_id, 17);
        assert!(h.current.is_none() && h.files.is_empty());
        assert!(h.inline.matches(&commit.oid, 27));
        assert_eq!(
            app.scm.comparison.base(tmp.path()).unwrap().oid,
            "a".repeat(40)
        );
        assert_eq!(app.ui.scm.history_position.get_untracked(), 480.);
    }

    #[test]
    fn empty_commit_closes_an_old_diff_but_a_late_response_does_not() {
        let tmp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = fixture(&window, tmp.path());
        app.text_diff("Earlier".into(), Patch::default());
        assert!(app.complete_graph_review(&[]));
        assert!(!app.diff_open());
        assert_eq!(app.ui.status.get_untracked(), "bbbbbbbb · No file changes");

        let mut app = fixture(&window, tmp.path());
        app.comparison += 1;
        app.text_diff("Newer".into(), Patch::default());
        assert!(app.complete_graph_review(&[]));
        assert!(app.diff_open());
        assert_eq!(app.ui.scm.title.get_untracked(), "Newer");
    }

    #[test]
    fn review_error_keeps_graph_and_its_expanded_files_available() {
        let tmp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = fixture(&window, tmp.path());
        let target = app.scm.history.as_ref().unwrap().commits[1].clone();
        app.scm_event(git::Event {
            id: app.scm.id,
            job: Job::History(Read::Files(target.clone())),
            result: Err("missing object".into()),
        });
        let h = app.scm.history.as_ref().unwrap();
        assert!(h.review_request.is_none());
        assert_eq!(h.view_id, 17);
        assert!(h.inline.matches(&target.oid, 27));
        assert_eq!(app.ui.scm.error.get_untracked(), "missing object");
        assert_eq!(app.ui.scm.history_position.get_untracked(), 480.);
    }

    #[test]
    fn stale_graph_or_repository_cannot_open_or_retarget_a_review() {
        let tmp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = fixture(&window, tmp.path());
        assert!(app.open_graph_review(15, 1).is_err());
        assert!(app.open_graph_review(17, 2).is_err());
        assert!(!app.scm.busy);
        app.scm.history.as_mut().unwrap().commits.swap(0, 1);
        assert!(app.complete_graph_review(&[]));
        assert!(!app.ui.status.get_untracked().contains("No file changes"));

        let mut app = fixture(&window, tmp.path());
        app.scm.status.as_mut().unwrap().root.push("other");
        assert!(app.complete_graph_review(&[]));
        assert!(!app.ui.status.get_untracked().contains("No file changes"));
    }
}
