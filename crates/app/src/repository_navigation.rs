//! Keyboard/mouse gestures and the transition between the overview and an
//! individual worktree. Only row identities from the current generation apply.
use super::*;

impl App {
    fn show_overview(&mut self, cmd: &str) -> Result<(), String> {
        let ui = self.ui.scm.overview;
        let opening = !ui.open.get_untracked();
        let mode = match cmd {
            "gitOverviewAll" => Some(Selection::All),
            "gitOverviewOnly" => Some(Selection::Only),
            _ => None,
        };
        let reveal = if cmd == "gitOverviewFile" {
            let path = self
                .tabs
                .current()
                .and_then(|d| d.path.clone())
                .ok_or("Open a saved file first")?;
            if self.scm.scanned && self.repository_owner(&path).is_none() {
                return Err("Active file is outside the discovered repositories".into());
            }
            Some(path)
        } else {
            None
        };
        if opening {
            self.changes_view();
            set(ui.open, true);
        }
        self.panel = "scm";
        self.scm.overview.preferred = true;
        self.layout();
        self.focus(Focus::Overview);
        if let Some(path) = reveal {
            if let Some(root) = self.repository_owner(&path).map(Path::to_owned) {
                self.activate_repository(self.scm.epoch, &root)?;
                self.repository_rows();
            }
            self.scm.overview.reveal = Some(path);
        }
        if mode.is_some() {
            self.scm.overview.pending = mode;
            self.scm.overview.selected = None;
            set(ui.query, String::new());
        }
        self.sync_overview();
        self.scm_cmd("gitRefresh")
    }

    pub(in crate::app) fn overview_command(&mut self, cmd: &str) -> Result<(), String> {
        let ui = self.ui.scm.overview;
        if matches!(
            cmd,
            "gitOverview" | "gitOverviewAll" | "gitOverviewOnly" | "gitOverviewFile"
        ) {
            return self.show_overview(cmd);
        }
        if !ui.open.get_untracked() {
            return Ok(());
        }
        match cmd {
            "gitOverviewEscape" if !ui.query.get_untracked().is_empty() => {
                set(ui.query, String::new());
                self.paint_overview();
                return Ok(());
            }
            "gitOverviewClose" | "gitOverviewEscape" => {
                self.scm.overview.preferred = false;
                return self.scm_cmd("scm");
            }
            "gitOverviewFilter" => {
                self.scm.overview.filtered_folds.clear();
                self.paint_overview();
                return Ok(());
            }
            _ => {}
        }
        let Some((index, verb)) = ui.rows.with_untracked(|rows| navigation(rows, cmd)) else {
            return Ok(());
        };
        self.overview_row(ui.epoch.get_untracked(), index, verb)
    }

    fn set_overview_selection(
        &mut self,
        root: &Path,
        mode: Selection,
        selected: Key,
    ) -> Result<(), String> {
        if self.scm.busy {
            return Err("Wait for Git to finish".into());
        }
        let mut next = self.scm.overview.visible.clone();
        let active = next.apply(root, mode)?;
        let switching = self.scm.catalog.selected() != Some(active.as_path());
        self.activate_repository(self.scm.epoch, &active)?;
        self.scm.overview.selected = Some(selected);
        self.scm.overview.visible = next;
        self.scm
            .overview
            .batch
            .retain(|p, _| self.scm.overview.visible.contains(p));
        self.repository_rows();
        if switching && let Some(status) = self.scm.overview.batch.get(&active).cloned() {
            // Reuse the very same snapshot as the clicked row. All writes
            // still pass through run_at, index validation and review.
            self.scm_event(git::Event {
                id: self.scm.id,
                job: Job::Refresh,
                result: status.map(Outcome::Update),
            });
        } else {
            self.paint_overview();
        }
        if self
            .scm
            .overview
            .visible
            .visible()
            .iter()
            .any(|p| !self.scm.overview.batch.contains_key(p))
        {
            self.scm_cmd("gitRefresh")?;
        }
        Ok(())
    }

    pub(in crate::app) fn overview_row(
        &mut self,
        epoch: u64,
        index: usize,
        verb: &str,
    ) -> Result<(), String> {
        let ui = self.ui.scm.overview;
        let stale = "Repository overview changed. Select the row again.";
        if self.panel != "scm"
            || !ui.open.get_untracked()
            || epoch != ui.epoch.get_untracked()
            || !self.ui.palette.get_untracked().is_empty()
        {
            return Err(stale.into());
        }
        let row = ui
            .rows
            .with_untracked(|rows| rows.get(index).cloned())
            .ok_or(stale)?;
        if self.scm.catalog.owner(&row.root) != Some(row.root.as_path()) {
            return Err(stale.into());
        }
        let selected = key(&row);
        if verb == "select" {
            self.scm.overview.selected = Some(selected);
            self.focus(Focus::Overview);
            ui.rows.revise(|rows| {
                for (i, r) in rows.iter_mut().enumerate() {
                    r.selected = i == index;
                }
            });
            ui.scroll(&self.scope);
            return Ok(());
        }
        if matches!(verb, "fold" | "open") && matches!(row.entry, Entry::Group(..))
            || (verb == "fold" && matches!(row.entry, Entry::Repository { visible: true, .. }))
        {
            self.scm.overview.selected = Some(selected);
            self.focus(Focus::Overview);
            let id = (
                row.root,
                match row.entry {
                    Entry::Group(g, _) => Some(g),
                    _ => None,
                },
            );
            let folds = if ui.query.get_untracked().trim().is_empty() {
                &mut self.scm.overview.folds
            } else {
                &mut self.scm.overview.filtered_folds
            };
            if !folds.remove(&id) {
                folds.insert(id);
            }
            self.paint_overview();
            return Ok(());
        }
        match row.entry {
            Entry::Repository { visible: true, .. } if verb == "rebase" => {
                if !self
                    .scm
                    .overview
                    .batch
                    .get(&row.root)
                    .and_then(|s| s.as_ref().ok())
                    .is_some_and(|s| s.root == row.root)
                {
                    return Err(stale.into());
                }
                self.set_overview_selection(&row.root, Selection::Activate, selected)?;
                if self.repository()?.root != row.root {
                    return Err(stale.into());
                }
                self.ref_edit_command("gitRebase")?;
                self.scm.overview.preferred = false;
                self.changes_view();
                self.layout();
                Ok(())
            }
            Entry::Repository { .. } if verb == "manage" => {
                self.activate_repository(self.scm.epoch, &row.root)?;
                self.scm.overview.selected = Some(selected);
                self.sync_overview();
                self.repository_rows();
                self.overview_command("gitOverviewClose")
            }
            Entry::Repository { .. } => {
                let mode = match verb {
                    "range" => Selection::Range,
                    "toggle" => Selection::Toggle,
                    "open" if self.scm.overview.shift => Selection::Range,
                    "open" if self.scm.overview.ctrl => Selection::Toggle,
                    "open" => Selection::Only,
                    _ => return Err(stale.into()),
                };
                self.set_overview_selection(&row.root, mode, selected)?;
                self.focus(Focus::Overview);
                Ok(())
            }
            Entry::File(change) => {
                if self.scm.busy {
                    return Err("Wait for Git to finish".into());
                }
                if !self.scm.overview.visible.contains(&row.root)
                    || !self
                        .scm
                        .overview
                        .batch
                        .get(&row.root)
                        .and_then(|s| s.as_ref().ok())
                        .is_some_and(|s| s.root == row.root && s.changes.contains(&change))
                {
                    return Err(stale.into());
                }
                let action = match verb {
                    "open" => Git::Compare(change),
                    "file" if change.kind != 'D' => Git::Open(change),
                    "toggle" => Git::Toggle(change),
                    _ => return Err("Choose a valid file action".into()),
                };
                if self.scm.catalog.selected() != Some(row.root.as_path()) {
                    self.set_overview_selection(&row.root, Selection::Activate, selected)?;
                } else {
                    self.scm.overview.selected = Some(selected);
                    self.paint_overview();
                }
                self.focus(Focus::Overview);
                self.comparison += 1;
                self.scm_action(action)
            }
            _ => Err(stale.into()),
        }
    }
}

fn navigation(rows: &[Row], cmd: &str) -> Option<(usize, &'static str)> {
    let index = rows.iter().position(|r| r.selected)?;
    let row = &rows[index];
    let repo = |r: &Row| matches!(r.entry, Entry::Repository { .. });
    let last = rows.len() - 1;
    let expanded = match row.entry {
        Entry::Repository {
            visible: true,
            expanded,
            ..
        }
        | Entry::Group(_, expanded) => Some(expanded),
        _ => None,
    };
    let next = match cmd {
        "gitOverviewOpen" => return Some((index, "open")),
        "gitOverviewToggle" => {
            return Some((
                index,
                if matches!(row.entry, Entry::Group(..)) {
                    "fold"
                } else {
                    "toggle"
                },
            ));
        }
        "gitOverviewRange" if repo(row) => return Some((index, "range")),
        "gitOverviewManage" => {
            return Some((
                index,
                match row.entry {
                    Entry::Repository { .. } => "manage",
                    Entry::File(_) => "file",
                    _ => "fold",
                },
            ));
        }
        "gitOverviewRangeUp" => return Some((rows[..index].iter().rposition(repo)?, "range")),
        "gitOverviewRangeDown" => {
            return Some((
                index + 1 + rows[index + 1..].iter().position(repo)?,
                "range",
            ));
        }
        "gitOverviewFirst" => 0,
        "gitOverviewLast" => last,
        "gitOverviewUp" => index.saturating_sub(1),
        "gitOverviewDown" => (index + 1).min(last),
        "gitOverviewPageUp" => index.saturating_sub(10),
        "gitOverviewPageDown" => (index + 10).min(last),
        "gitOverviewLeft" if expanded == Some(true) => return Some((index, "fold")),
        "gitOverviewLeft" if !repo(row) => rows[..index].iter().rposition(|p| {
            if matches!(row.entry, Entry::File(_)) {
                matches!(p.entry, Entry::Group(..))
            } else {
                repo(p)
            }
        })?,
        "gitOverviewRight" if expanded == Some(false) => return Some((index, "fold")),
        "gitOverviewRight"
            if expanded == Some(true)
                && rows.get(index + 1).is_some_and(|r| {
                    if repo(row) {
                        matches!(r.entry, Entry::Group(..))
                    } else {
                        matches!(r.entry, Entry::File(_))
                    }
                }) =>
        {
            index + 1
        }
        _ => return None,
    };
    Some((next, "select"))
}
