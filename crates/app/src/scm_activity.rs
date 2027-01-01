//! The selected repository and visible overview already supply full snapshots.
//! Read only the remaining counts, without changing the active diff, draft,
//! selection, or busy state. At most one extra batch can run per workspace.
use super::*;
use crate::app::editor_options::ScmCount;

#[derive(Default)]
pub(super) struct Counts {
    values: HashMap<PathBuf, usize>,
    in_flight: Option<Arc<()>>,
    eligible: HashSet<PathBuf>,
    queued: HashSet<PathBuf>,
}

impl Counts {
    // A newer status, or a notification after a read started, supersedes
    // only this root. Other results from the batch remain usable.
    pub(super) fn record(&mut self, path: &Path, count: usize) {
        self.eligible.remove(path);
        self.queued.remove(path);
        self.values.insert(path.to_owned(), count);
    }

    fn request(&mut self, path: &Path) {
        self.eligible.remove(path);
        self.queued.insert(path.to_owned());
    }
}

impl App {
    pub(super) fn publish_scm_badge(&mut self) {
        let selected = self.scm.catalog.selected();
        let mode = self.editor_options.scm_count;
        let keep = |path: &Path| match mode {
            ScmCount::Off => false,
            ScmCount::Focused => Some(path) == selected,
            ScmCount::All => self.scm.catalog.owner(path) == Some(path),
        };
        let counts = &mut self.scm.badge;
        counts.values.retain(|p, _| keep(p));
        counts.queued.retain(|p| keep(p));
        counts.eligible.retain(|p| keep(p));
        set(self.ui.activity.changes, counts.values.values().sum());
    }

    pub(in crate::app) fn scm_badge_settings_changed(&mut self) {
        if let Some(snapshot) = &self.scm.status {
            self.scm
                .badge
                .record(&snapshot.root, snapshot.changes.len());
        }
        self.publish_scm_badge();
        // The last focused snapshot may predate edits made while counting
        // was off. Read again without disturbing an open review or picker.
        self.scm_badge_refresh(&[]);
    }

    pub(in crate::app) fn scm_badge_paths<'a>(
        &mut self,
        paths: impl IntoIterator<Item = &'a Path>,
    ) {
        if self.editor_options.scm_count == ScmCount::Off {
            return;
        }
        for path in paths {
            if let Some(root) = self.scm.catalog.owner(path) {
                self.scm.badge.request(root);
            }
        }
        self.start_count_batch();
    }

    pub(in crate::app) fn scm_badge_refresh(&mut self, covered: &[PathBuf]) {
        if self.editor_options.scm_count == ScmCount::Off {
            return;
        }
        for root in self.scm.catalog.roots() {
            if covered.iter().any(|p| p == root) {
                self.scm.badge.eligible.remove(root);
                self.scm.badge.queued.remove(root);
            } else {
                self.scm.badge.request(root);
            }
        }
        self.start_count_batch();
    }

    fn start_count_batch(&mut self) {
        self.publish_scm_badge();
        let counts = &mut self.scm.badge;
        if counts.in_flight.is_some() || counts.queued.is_empty() {
            return;
        }
        let token = Arc::new(());
        counts.in_flight = Some(token.clone());
        counts.eligible = std::mem::take(&mut counts.queued);
        let paths = counts.eligible.iter().cloned().collect::<Vec<_>>();
        let bus = self.bus.clone();
        thread::spawn(move || {
            let mut results = Vec::with_capacity(paths.len());
            // Free potentially large status lists as we go. Drop the rest
            // of this scan when the owning workspace has been retired.
            for batch in paths.chunks(4) {
                if Arc::strong_count(&token) == 1 {
                    return;
                }
                results.extend(
                    git::overview::read(batch)
                        .into_iter()
                        .map(|(root, result)| (root, result.map_or(0, |s| s.changes.len()))),
                );
            }
            bus.post(Message::ScmCounts(token, results));
        });
    }

    pub(in crate::app) fn scm_counts_ready(
        &mut self,
        ticket: Arc<()>,
        values: Vec<(PathBuf, usize)>,
    ) {
        let counts = &mut self.scm.badge;
        if !counts
            .in_flight
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &ticket))
        {
            return;
        }
        counts.in_flight = None;
        for (root, n) in values {
            if counts.eligible.remove(&root) {
                counts.values.insert(root, n);
            }
        }
        counts.eligible.clear();
        self.start_count_batch();
    }
}

#[cfg(test)]
mod tests {
    use super::super::repository_tests::{init, settle};
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn wait(app: &mut App) -> usize {
        settle(app);
        let start = Instant::now();
        while app.scm.badge.in_flight.is_some() {
            app.poll();
            assert!(start.elapsed() < Duration::from_secs(30));
            thread::sleep(Duration::from_millis(5));
        }
        app.ui.activity.changes.get_untracked()
    }

    #[test]
    fn hidden_repositories_count_without_changing_overview_or_commit_state() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        let a = init(&work.join("a"), "first");
        let b = init(&work.join("b"), "second");
        fs::write(a.join("same.txt"), "a edit").unwrap();
        fs::write(b.join("same.txt"), "b edit").unwrap();
        fs::write(b.join("additional.txt"), "new").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &work);
        app.cmd("gitOverviewOnly").unwrap();
        assert_eq!(wait(&mut app), 3);
        let only_first = |app: &App| {
            app.ui
                .scm
                .overview
                .rows
                .get_untracked()
                .iter()
                .filter(|row| {
                    matches!(
                        row.entry,
                        git::overview::Entry::Repository { visible: true, .. }
                    )
                })
                .map(|row| row.root.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(only_first(&app), [a.clone()]);
        app.scm_action(Git::Message("my draft".into())).unwrap();
        let options = work.join(".vscode/settings.json");
        fs::create_dir_all(options.parent().unwrap()).unwrap();
        for (mode, expected) in [("focused", 1), ("off", 0), ("all", 3)] {
            fs::write(
                &options,
                serde_json::json!({"scm.countBadge":mode}).to_string(),
            )
            .unwrap();
            app.reload_editor_settings();
            assert_eq!(wait(&mut app), expected);
        }
        let path = b.join("same.txt");
        app.scm_badge_paths([path.as_path()]);
        fs::write(&path, "shared\n").unwrap();
        app.scm_badge_paths([path.as_path()]);
        assert_eq!(wait(&mut app), 2);
        assert_eq!(app.ui.scm.message.get_untracked(), "my draft");
        assert_eq!(app.repository().unwrap().root, a);
        assert_eq!(only_first(&app), [a]);
        assert!(
            app.ui
                .scm
                .overview
                .rows
                .get_untracked()
                .iter()
                .all(|r| r.root != b || !matches!(r.entry, git::overview::Entry::File(_)))
        );
        app.scm_badge_paths([path.as_path()]);
        let ticket = app.scm.badge.in_flight.clone().unwrap();
        app.reset_scm();
        app.scm_counts_ready(ticket, vec![(b, 197)]);
        assert_eq!(app.ui.activity.changes.get_untracked(), 0);
    }
}
