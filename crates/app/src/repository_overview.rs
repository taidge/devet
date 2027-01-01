//! An overview is a projection of independently validated worktree snapshots.
//! Only the active repository owns the commit field, patch, and Git commands.
use super::*;
use git::overview::{self, Batch, Entry, Row, Selection, Visibility};
use std::collections::BTreeSet;
#[path = "repository_navigation.rs"]
mod navigation;

const GROUPS: [Group; 3] = [Group::Staged, Group::Changes, Group::Untracked];
type Fold = (PathBuf, Option<Group>);
type Key = (PathBuf, Option<Group>, Option<PathBuf>);

#[derive(Default)]
pub(super) struct Overview {
    pub(super) preferred: bool,
    visible: Visibility,
    restored: Option<Vec<PathBuf>>,
    folds: BTreeSet<Fold>,
    filtered_folds: BTreeSet<Fold>,
    pub(super) selected: Option<Key>,
    pub(super) reveal: Option<PathBuf>,
    pending: Option<Selection>,
    batch: Batch,
    ctrl: bool,
    shift: bool,
}

fn key(row: &Row) -> Key {
    let (group, path) = match &row.entry {
        Entry::Repository { .. } => (None, None),
        Entry::Group(g, _) => (Some(*g), None),
        Entry::File(c) => (Some(c.group), Some(c.path.clone())),
    };
    (row.root.clone(), group, path)
}

fn title(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .replace(char::is_control, "�")
}

impl Overview {
    fn rows(&self, repos: Vec<git::repositories::Row>, query: &str) -> Vec<Row> {
        let query = query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        let folds = if terms.is_empty() {
            &self.folds
        } else {
            &self.filtered_folds
        };
        let mut rows = vec![];
        for repo in repos {
            let root = repo.root;
            let visible = self.visible.contains(&root);
            let expanded = visible && !folds.contains(&(root.clone(), None));
            let snapshot = self.batch.get(&root);
            let detail = match snapshot {
                _ if !visible => format!("Hidden · {}", repo.detail),
                Some(Ok(s)) if s.changes.is_empty() => format!("{} · clean", s.branch),
                Some(Ok(s)) => s.branch.clone(),
                Some(Err(e)) => format!("Unavailable · {e}"),
                None => format!("{} · loading…", repo.detail),
            };
            let matches = |s: &str| terms.iter().all(|term| s.contains(term));
            let search = format!("{} {detail}", repo.label).to_lowercase();
            let all = matches(&search);
            let changes = snapshot
                .and_then(|s| s.as_ref().ok())
                .map(|s| s.changes.as_slice())
                .unwrap_or_default();
            let repo_name = repo.label.clone();
            let at = rows.len();
            rows.push(Row {
                root: root.clone(),
                label: repo.label,
                detail,
                entry: Entry::Repository {
                    visible,
                    active: repo.selected,
                    expanded,
                },
                selected: false,
                count: if visible { changes.len() } else { 0 },
            });
            if expanded || (visible && !all) {
                let mut total = 0;
                for group in GROUPS {
                    let open = !folds.contains(&(root.clone(), Some(group)));
                    let matching: Vec<_> = changes
                        .iter()
                        .filter(|c| {
                            c.group == group
                                && (all
                                    || matches(
                                        &format!(
                                            "{search} {} {} {}",
                                            group.title(),
                                            title(&c.path),
                                            c.previous().map(title).unwrap_or_default()
                                        )
                                        .to_lowercase(),
                                    ))
                        })
                        .collect();
                    total += matching.len();
                    if matching.is_empty() || !expanded {
                        continue;
                    }
                    rows.push(Row {
                        root: root.clone(),
                        entry: Entry::Group(group, open),
                        label: group.title().into(),
                        detail: String::new(),
                        count: matching.len(),
                        selected: false,
                    });
                    if open {
                        rows.extend(matching.into_iter().map(|c| {
                            Row {
                                root: root.clone(),
                                entry: Entry::File(c.clone()),
                                label: title(Path::new(c.path.file_name().unwrap_or_default())),
                                detail: c
                                    .previous()
                                    .map(|p| {
                                        format!("{repo_name} · {} → {}", title(p), title(&c.path))
                                    })
                                    .unwrap_or_else(|| {
                                        c.path
                                            .parent()
                                            .map(title)
                                            .filter(|p| !p.is_empty())
                                            .map(|p| format!("{repo_name} · {p}"))
                                            .unwrap_or_else(|| repo_name.clone())
                                    }),
                                selected: false,
                                count: 0,
                            }
                        }));
                    }
                }
                rows[at].count = total;
                if !all && total == 0 {
                    rows.truncate(at)
                }
            } else if !all {
                rows.truncate(at)
            }
        }
        // A refresh can move a file between groups. Fall back to its own
        // repository, never to the same path in another checkout.
        let index = self
            .selected
            .as_ref()
            .and_then(|id| {
                rows.iter()
                    .position(|r| key(r) == *id)
                    .or_else(|| {
                        rows.iter().position(|r| {
                            r.root == id.0
                                && matches!(&r.entry,Entry::File(c) if Some(&c.path)==id.2.as_ref())
                        })
                    })
                    .or_else(|| {
                        rows.iter().position(|r| {
                            r.root == id.0 && matches!(r.entry,Entry::Group(g,_) if Some(g)==id.1)
                        })
                    })
                    .or_else(|| rows.iter().position(|r| r.root == id.0))
            })
            .or_else(|| {
                rows.iter()
                    .position(|r| matches!(r.entry, Entry::Repository { active: true, .. }))
            })
            .unwrap_or(0);
        if let Some(row) = rows.get_mut(index) {
            row.selected = true;
        }
        rows
    }
}

impl App {
    pub(in crate::app) fn overview_modifiers(&mut self, ctrl: bool, shift: bool) {
        self.scm.overview.ctrl = ctrl;
        self.scm.overview.shift = shift;
    }

    pub(super) fn save_overview(&self, session: &mut devet_storage::Session) {
        let state = &self.scm.overview;
        session.git_overview = state.preferred;
        let visible = state.visible.visible();
        if let Some(saved) = &state.restored {
            session.git_visible = saved.clone();
        } else if visible.len() < self.scm.catalog.rows(&self.root, "", false).len() {
            session.git_visible = visible;
        }
        session.git_overview_folds = state
            .folds
            .iter()
            .map(|(root, g)| {
                (
                    root.clone(),
                    g.and_then(|group| GROUPS.iter().position(|v| *v == group).map(|i| i as u8)),
                )
            })
            .collect();
    }

    pub(in crate::app) fn restore_overview(
        &mut self,
        preferred: bool,
        visible: Vec<PathBuf>,
        folds: Vec<(PathBuf, Option<u8>)>,
    ) {
        let state = &mut self.scm.overview;
        state.preferred = preferred;
        state.restored = Some(visible);
        state.folds = folds
            .into_iter()
            .filter_map(|(root, index)| {
                let group = match index {
                    None => None,
                    Some(i) => Some(*GROUPS.get(i as usize)?),
                };
                Some((root, group))
            })
            .collect();
        if self.scm.scanned {
            self.sync_overview()
        }
    }

    pub(super) fn sync_overview(&mut self) {
        let active = self.scm.catalog.selected();
        let roots: Vec<_> = self
            .scm
            .catalog
            .rows(&self.root, "", self.scm.by_name)
            .into_iter()
            .map(|r| r.root)
            .collect();
        let state = &mut self.scm.overview;
        state.visible.sync(&roots, active);
        if !roots.is_empty()
            && let Some(saved) = state.restored.take()
        {
            state.visible.restore(&saved, active);
        }
        if let Some(root) = active
            && let Some(mode) = state.pending.take()
        {
            let _ = state.visible.apply(root, mode);
        }
        state.batch.retain(|r, _| state.visible.contains(r));
        // Opening the pane during startup precedes discovery. An empty
        // catalog at that point cannot invalidate restored fold identities.
        if self.scm.scanned && !self.scm.catalog.truncated() && !roots.is_empty() {
            state.folds.retain(|(r, _)| roots.contains(r));
            state.filtered_folds.retain(|(r, _)| roots.contains(r));
        }
        self.paint_overview();
    }

    pub(super) fn hide_overview(&mut self) {
        let ui = self.ui.scm.overview;
        if ui.open.get_untracked() {
            set(ui.open, false);
            set(ui.rows, vec![]);
            set(ui.epoch, ui.epoch.get_untracked().wrapping_add(1));
            self.scm.overview.batch.clear();
            self.scm.overview.reveal = None;
            self.scm.overview.pending = None;
            if self.focus == Focus::Overview {
                self.focus(if self.diff_open() {
                    Focus::Diff
                } else {
                    Focus::Code
                });
            }
        }
    }

    fn paint_overview(&self) {
        let ui = self.ui.scm.overview;
        if !ui.open.get_untracked() {
            return;
        }
        let repos = self.scm.catalog.rows(&self.root, "", self.scm.by_name);
        let count = repos.len();
        let state = &self.scm.overview;
        let rows = state.rows(repos, &ui.query.get_untracked());
        let errors = state.batch.values().filter(|s| s.is_err()).count();
        let mut message = if count == 0 {
            if self.scm.scanned && !self.scm.scanning {
                "No Git repositories"
            } else {
                "Finding repositories…"
            }
            .to_owned()
        } else if rows.is_empty() {
            "No matching repositories or changes".into()
        } else {
            format!("{} of {count} visible", state.visible.visible().len())
        };
        if errors > 0 {
            message.push_str(&format!(" · {errors} unavailable"));
        }
        if self.scm.catalog.truncated() {
            message.push_str(" · partial scan");
        }
        set(ui.message, message);
        set(ui.epoch, ui.epoch.get_untracked().wrapping_add(1));
        set(ui.rows, rows);
        ui.scroll(&self.scope);
    }

    pub(super) fn start_overview(&mut self, id: u64) {
        let roots = self.scm.overview.visible.visible();
        self.scm_badge_refresh(&roots);
        let bus = self.bus.clone();
        set(
            self.ui.scm.overview.message,
            format!("Checking {} repositories…", roots.len()),
        );
        thread::spawn(move || bus.post(Message::Overview(id, overview::read(&roots))));
    }

    pub(in crate::app) fn overview_ready(&mut self, id: u64, batch: Batch) {
        if self.scm.id != id || !self.scm.busy {
            return;
        }
        let Some(active) = self.scm.catalog.selected().map(Path::to_owned) else {
            return;
        };
        for (path, value) in &batch {
            self.scm
                .badge
                .record(path, value.as_ref().map_or(0, |s| s.changes.len()));
        }
        self.publish_scm_badge();
        let result = batch
            .get(&active)
            .cloned()
            .unwrap_or_else(|| Err("Active repository changed".into()));
        if self.ui.scm.overview.open.get_untracked() {
            for (root, value) in &batch {
                if let Ok(s) = value {
                    self.scm.catalog.branch(root, &s.branch);
                }
            }
            self.scm.overview.batch = batch;
        }
        self.scm_event(git::Event {
            id,
            job: Job::Refresh,
            result: result.map(Outcome::Update),
        });
    }

    pub(super) fn overview_failure(&mut self, error: &str) {
        if let Some(root) = self.scm.catalog.selected() {
            self.scm
                .overview
                .batch
                .insert(root.to_owned(), Err(error.into()));
        }
        self.scm.overview.reveal = None;
        self.paint_overview();
    }

    pub(super) fn overview_status(&mut self, status: &Status) {
        let ui = self.ui.scm.overview;
        if !ui.open.get_untracked() {
            return;
        }
        let state = &mut self.scm.overview;
        state.batch.insert(status.root.clone(), Ok(status.clone()));
        if let Some(path) = state.reveal.take() {
            let root = &status.root;
            let change = status.changes.iter().find(|c| root.join(&c.path) == path);
            let group = change.map(|c| c.group);
            state.folds.remove(&(root.clone(), None));
            state.folds.remove(&(root.clone(), group));
            state.selected = Some((root.clone(), group, change.map(|c| c.path.clone())));
            set(ui.query, String::new());
            if change.is_none() {
                self.status("Active file has no changes");
            }
        }
        self.paint_overview();
    }
}
