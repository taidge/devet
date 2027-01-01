//! The graph and the keyboard picker use the same snapshot and original
//! commit indices. A pinned OID can outlive a page or a reference filter.
use super::*;
use git::history::Pair;
use ui::CompareView;

const PICKER: &str = "gitCompareCommits";
const EXPIRED: &str = "History changed. Select the commits again.";

impl App {
    pub(super) fn comparison_view(&self) -> CompareView {
        let (Some(h), Some(repo)) = (&self.scm.history, &self.scm.status) else {
            return CompareView::default();
        };
        let pair = match &h.current {
            Some(Details::Pair(pair)) => Some(pair),
            Some(_) => return CompareView::default(),
            None => None,
        };
        self.scm
            .comparison
            .view(&repo.root, h.view_id, &h.commits, pair)
    }

    pub(super) fn compare_choices(&mut self) {
        let query = self.ui.filter.get_untracked();
        let mut rows = Vec::new();
        if let Some(h) = self.scm.history.as_ref().filter(|h| h.current.is_none()) {
            let view = self.comparison_view();
            rows = history_compare::choices(&view, &h.commits, &query);
            if h.older.is_some() {
                rows.push(Item {
                    icon: "more".into(),
                    label: "Load older commits".into(),
                    detail: format!("{} loaded", h.commits.len()),
                    depth: 0,
                    active: false,
                    action: Action::Scm(Git::HistoryMore(h.view_id)),
                });
            }
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        for (i, row) in rows.iter_mut().enumerate() {
            row.active = i == self.choice;
        }
        set(self.ui.choices, rows);
    }

    fn dismiss_comparison_picker(&mut self) {
        if self.ui.palette.get_untracked() == PICKER {
            set(self.ui.palette, String::new());
            if self.focus == Focus::Palette {
                self.focus(if self.diff_open() {
                    Focus::Diff
                } else {
                    Focus::Code
                });
            }
        }
    }

    pub(super) fn compare_command(&mut self, cmd: &str) -> Result<(), String> {
        match cmd {
            "gitSwapCommits" => self.swap_comparison(self.comparison_view().view_id),
            "gitClearComparison" => {
                let base = self
                    .scm
                    .comparison
                    .base(&self.repository()?.root)
                    .ok_or("Pin a comparison base first")?
                    .oid
                    .clone();
                self.clear_comparison(self.comparison_view().view_id, &base)
            }
            PICKER => {
                if self.scm.history.is_none() {
                    self.scm_cmd("gitHistory")?;
                } else {
                    if self
                        .scm
                        .history
                        .as_ref()
                        .is_some_and(|h| h.current.is_some())
                    {
                        self.scm_action(Git::HistoryBack)?;
                    }
                    self.panel = "scm";
                    self.layout();
                }
                set(self.ui.palette, PICKER.into());
                set(self.ui.filter, String::new());
                self.choice = 0;
                self.compare_choices();
                self.focus(Focus::Palette);
                Ok(())
            }
            _ => Err("Unknown commit comparison command".into()),
        }
    }

    pub(super) fn pick_commit(
        &mut self,
        id: u64,
        index: usize,
        expected: &str,
    ) -> Result<(), String> {
        let h = self
            .scm
            .history
            .as_ref()
            .filter(|h| h.current.is_none() && h.view_id == id && self.panel == "scm")
            .ok_or(EXPIRED)?;
        let root = self.repository()?.root.clone();
        let pair = self
            .scm
            .comparison
            .pick(&root, &h.commits, index, expected)?;
        if let Some(pair) = pair {
            self.open_pair(pair)?;
            self.dismiss_comparison_picker();
        } else {
            let c = &h.commits[index];
            self.scm.comparison.pin(&root, c);
            self.status(format!(
                "Base {:.8} pinned · Choose a commit to compare",
                c.oid
            ));
            self.history_rows();
            if self.ui.palette.get_untracked() == PICKER {
                set(self.ui.filter, String::new());
                self.choice = 0;
                self.compare_choices();
                // Enter twice should choose another commit, not unpin the base.
                if self.ui.choices.with_untracked(|rows| {
                    rows.len() > 1 && matches!(rows[0].action, Action::Scm(Git::HistoryClear(..)))
                }) {
                    self.choice = 1;
                    self.compare_choices();
                }
            }
        }
        Ok(())
    }

    fn open_pair(&mut self, pair: Pair) -> Result<(), String> {
        // Swap opens a fresh read. Do not show a previous direction's patch
        // under the new endpoints while loading, or on an empty comparison.
        self.read_history_files(Details::Pair(pair), true)?;
        if self.scm.text_mode && !self.merge_open() {
            self.scm_cmd("closeDiff")?;
        }
        Ok(())
    }

    pub(super) fn swap_comparison(&mut self, id: u64) -> Result<(), String> {
        let h = self
            .scm
            .history
            .as_ref()
            .filter(|h| h.view_id == id)
            .ok_or("Compare two commits before swapping")?;
        let Some(Details::Pair(pair)) = &h.current else {
            return Err("Compare two commits before swapping".into());
        };
        let reversed = Pair {
            base: pair.target.clone(),
            target: pair.base.clone(),
        };
        self.panel = "scm";
        self.layout();
        self.open_pair(reversed)
    }

    pub(super) fn clear_comparison(&mut self, id: u64, expected: &str) -> Result<(), String> {
        let current = self.comparison_view();
        let root = &self.repository()?.root;
        if id != current.view_id
            || self
                .scm
                .comparison
                .base(root)
                .is_none_or(|c| c.oid != expected)
        {
            return Err(EXPIRED.into());
        }
        self.scm.comparison.clear();
        self.dismiss_comparison_picker();
        if !current.target.is_empty() {
            if self.scm.text_mode && !self.merge_open() {
                self.scm_cmd("closeDiff")?;
            }
            self.scm_action(Git::HistoryBack)?;
        } else {
            self.history_rows();
        }
        self.status("Comparison base cleared");
        Ok(())
    }
}
