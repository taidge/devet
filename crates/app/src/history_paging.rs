//! A page belongs to a specific graph and a specific end of that graph.
//! File rows, expanded commits and direction rows do not affect its cursor.
use super::*;

impl App {
    pub(super) fn history_page_key(&self) -> Option<(u64, usize)> {
        let h = self.scm.history.as_ref()?;
        (h.current.is_none()
            && h.older.is_some()
            && !h.page_failed
            && !h.loading_page
            && !self.scm.manual_history
            && !self.scm.busy)
            .then_some((h.view_id, h.commits.len()))
    }

    pub(super) fn toggle_history_paging(&mut self) {
        self.scm.manual_history = !self.scm.manual_history;
        set(self.ui.scm.history_page, self.history_page_key());
        self.status(if self.scm.manual_history {
            "Git history · Click Load older commits for the next page"
        } else {
            "Git history · Load older commits on scroll"
        });
    }

    pub(in crate::app) fn history_end(&mut self, view: u64, loaded: usize) -> Result<(), String> {
        // This may have been queued before the user changed the repository,
        // switched to file details, turned off paging, or clicked Load More.
        if self.panel != "scm"
            || !self.ui.scm.history.get_untracked()
            || self.history_page_key() != Some((view, loaded))
        {
            return Ok(());
        }
        self.load_older_history()
    }

    pub(super) fn load_older_history(&mut self) -> Result<(), String> {
        let Some(h) = self
            .scm
            .history
            .as_ref()
            .filter(|h| h.current.is_none() && !h.loading_page)
        else {
            return Ok(());
        };
        let Some(cursor) = h.older.clone() else {
            return Ok(());
        };
        let read = Read::Log {
            head: h.head.clone(),
            cursor: Some(cursor),
        };
        self.start_git(Job::History(read))?;
        if let Some(h) = &mut self.scm.history {
            h.loading_page = true;
            h.page_failed = false;
        }
        self.history_rows();
        Ok(())
    }
}
