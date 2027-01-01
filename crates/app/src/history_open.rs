//! Versioned file previews use Git objects only. Keep the read request tied
//! to the original graph view and the action that opened it.
use super::*;

pub(super) struct Pending {
    view: u64,
    action: u64,
    title: String,
    inline: Option<(String, u64)>,
}

impl Details {
    fn revision(&self, deleted: bool) -> Result<&str, String> {
        Ok(match (self, deleted) {
            (Self::Commit(c), true) => c.first_parent().ok_or("No parent version for this file")?,
            (Self::Commit(c), false) => &c.oid,
            (Self::Range(r), true) => &r.base,
            (Self::Range(r), false) => &r.target.oid,
            (Self::Pair(p), true) => &p.base.oid,
            (Self::Pair(p), false) => &p.target.oid,
        })
    }
}

impl App {
    pub(super) fn open_selected_history_file(&mut self) -> Result<(), String> {
        if self
            .scm
            .history
            .as_ref()
            .is_some_and(|h| h.current.is_none())
        {
            return self.reveal_inline_history_file(true);
        }
        let h = self
            .scm
            .history
            .as_mut()
            .filter(|h| h.current.is_some())
            .ok_or("Select a commit or comparison first")?;
        let index = h.paths.selected().ok_or("Select a history file first")?;
        let id = h.view_id;
        self.history_files_command("gitHistoryReveal")?;
        self.open_history_file(id, index)
    }

    pub(super) fn open_history_file(&mut self, id: u64, index: usize) -> Result<(), String> {
        if self.scm.busy {
            return Err("Git is busy".into());
        }
        let h = self
            .scm
            .history
            .as_mut()
            .filter(|h| h.view_id == id && self.panel == "scm")
            .ok_or("History changed. Select the file again.")?;
        let current = h
            .current
            .as_ref()
            .ok_or("Select a commit or comparison first")?;
        let file = h
            .files
            .get(index)
            .ok_or("File not in this comparison")?
            .clone();
        let deleted = file.kind == 'D';
        let commit = current.revision(deleted)?.to_owned();
        h.paths.select(index)?;
        self.read_history_text(id, commit, file, None)
    }

    pub(super) fn inline_history_text(
        &mut self,
        id: u64,
        details: Details,
        key: String,
        token: u64,
        file: File,
    ) -> Result<(), String> {
        let revision = details.revision(file.kind == 'D')?.to_owned();
        self.read_history_text(id, revision, file, Some((key, token)))
    }

    fn read_history_text(
        &mut self,
        id: u64,
        commit: String,
        file: File,
        inline: Option<(String, u64)>,
    ) -> Result<(), String> {
        // A rename always belongs to its destination. A deletion only
        // exists on the left side and uses that side's original name.
        let path = file.path;
        let note = if file.kind == 'D' {
            "Before deletion · "
        } else {
            ""
        };
        let title = format!(
            "{note}{:.8} · {}",
            commit,
            path.to_string_lossy().replace(char::is_control, "�")
        );
        let pending = Pending {
            view: id,
            action: self.comparison,
            title,
            inline,
        };
        self.start_git(Job::History(Read::Blob { commit, path }))?;
        self.scm.history.as_mut().unwrap().opening = Some(pending);
        self.history_rows();
        Ok(())
    }

    pub(super) fn history_text_ready(&mut self, text: String) {
        let Some(h) = self.scm.history.as_mut() else {
            return;
        };
        let Some(pending) = h.opening.take() else {
            return;
        };
        let valid = match &pending.inline {
            Some((oid, token)) => h.current.is_none() && h.inline.matches(oid, *token),
            None => h.current.is_some(),
        };
        if pending.view != h.view_id
            || pending.action != self.comparison
            || self.panel != "scm"
            || !valid
            || !self.ui.palette.get_untracked().is_empty()
        {
            return;
        }
        self.hide_find();
        self.hide_suggestions();
        self.open_history_snapshot(pending.title, text);
    }

    pub(super) fn go_to_history_head(&mut self) -> Result<(), String> {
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
        let h = self
            .scm
            .history
            .as_mut()
            .ok_or("Open commit history first")?;
        h.reveal_head = Some(self.comparison);
        if !self.scm.busy {
            self.finish_history_head();
        }
        Ok(())
    }

    pub(super) fn finish_history_head(&mut self) -> bool {
        let Some(h) = self.scm.history.as_mut() else {
            return false;
        };
        let Some(action) = h.reveal_head.take() else {
            return false;
        };
        if action != self.comparison || self.panel != "scm" || h.current.is_some() {
            return false;
        }
        let head = h.head.clone();
        let index = h.commits.iter().position(|c| c.oid == head);
        if let Some(index) = index {
            let status = format!("HEAD · {head:.8} · {}", h.commits[index].subject);
            self.scroll_to_parent(Parent::Commit(index));
            self.status(status);
        } else if h.older.is_some()
            && !matches!(self.scm.filter, Filter::Selected(_))
            && head != "(initial)"
        {
            // In the All/Current layouts the pinned HEAD is a graph root.
            // A new action or a changed worktree cancels this traversal.
            h.reveal_head = Some(action);
            match self.load_older_history() {
                Ok(()) => return true,
                Err(reason) => self.status(reason),
            }
        } else {
            self.status(if head == "(initial)" {
                "No commits yet"
            } else {
                "HEAD is not in the loaded history · Load older commits or change the filter"
            });
        }
        false
    }
}
