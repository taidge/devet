//! File lists are optional graph decorations. Load them off the main SCM job
//! lane so the user can still collapse, filter, navigate or switch repositories.
use super::*;
use std::collections::VecDeque;

const STALE: &str = "History changed. Select the commit again.";

#[derive(Default)]
pub(super) struct Queue {
    // Commit indices remain stable as older pages are appended. Replacing
    // the graph drops this queue. Tokens are unique across repository changes.
    waiting: VecDeque<(Parent, u64)>,
    reading: Option<u64>,
}

impl Parent {
    // Expanded is scoped to one immutable graph. A direction label cannot
    // collide with a hexadecimal commit ID.
    fn key(self, h: &History) -> Result<String, String> {
        Ok(match self {
            Self::Commit(i) => h.commits.get(i).ok_or(STALE)?.oid.clone(),
            Self::Range(direction) => direction.label().into(),
        })
    }

    fn details(self, h: &History) -> Result<Details, String> {
        Ok(match self {
            Self::Commit(i) => Details::Commit(h.commits.get(i).ok_or(STALE)?.clone()),
            Self::Range(direction) => Details::Range(h.snapshot()?.comparison(direction)),
        })
    }

    fn matches(self, action: &Action) -> bool {
        match (self, action) {
            (Self::Commit(i), Action::Scm(Git::HistoryEntry(_, j))) => i == *j,
            (Self::Range(d), Action::Scm(Git::Divergence(_, other))) => d == *other,
            _ => false,
        }
    }
}

impl History {
    pub(super) fn hide_direction(&mut self, direction: Direction) {
        self.inline.collapse(direction.label());
        self.children
            .waiting
            .retain(|(p, _)| *p != Parent::Range(direction));
    }
}

impl App {
    fn inline_graph(&mut self, view: u64) -> Result<&mut History, String> {
        self.scm
            .history
            .as_mut()
            .filter(|h| self.panel == "scm" && h.current.is_none() && h.view_id == view)
            .ok_or_else(|| STALE.into())
    }

    pub(super) fn expand_history_parent(
        &mut self,
        view: u64,
        parent: Parent,
        expand: bool,
    ) -> Result<(), String> {
        if matches!(parent, Parent::Range(_))
            && !self
                .ui
                .scm
                .history_rows
                .with_untracked(|rows| rows.iter().any(|row| parent.matches(&row.action)))
        {
            return Err(STALE.into());
        }
        let token = self.scm.expansion_token + 1;
        let h = self.inline_graph(view)?;
        let key = parent.key(h)?;
        if h.inline.contains(&key) == expand {
            return Err(STALE.into());
        }
        if expand {
            h.inline.expand(&key, token);
            h.children.waiting.push_back((parent, token));
            self.scm.expansion_token = token;
            self.next_history_children();
        } else {
            h.inline.collapse(&key);
            h.children.waiting.retain(|(p, _)| *p != parent);
        }
        self.history_rows();
        Ok(())
    }

    pub(super) fn collapse_history_commits(&mut self) -> Result<(), String> {
        let h = self
            .scm
            .history
            .as_mut()
            .filter(|h| h.current.is_none())
            .ok_or("Open the commit graph first")?;
        h.children.waiting.clear();
        h.inline = Default::default();
        self.history_rows();
        self.status("History commits collapsed");
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn history_children_busy(&self) -> bool {
        self.scm
            .history
            .as_ref()
            .is_some_and(|h| h.children.reading.is_some() || !h.children.waiting.is_empty())
    }

    fn next_history_children(&mut self) {
        let Some(h) = &mut self.scm.history else {
            return;
        };
        if h.children.reading.is_some() {
            return;
        }
        // Only one background diff-tree process per graph, including while
        // its row is being collapsed and immediately expanded again.
        while let Some((parent, token)) = h.children.waiting.pop_front() {
            let Ok(key) = parent.key(h) else { continue };
            if !h.inline.matches(&key, token) {
                continue;
            }
            let details = match parent.details(h) {
                Ok(details) => details,
                Err(message) => {
                    h.inline.finish(&key, token, Err(message));
                    continue;
                }
            };
            let Some(root) = self.scm.status.as_ref().map(|s| s.root.clone()) else {
                h.inline
                    .finish(&key, token, Err("Repository unavailable".into()));
                continue;
            };
            let job = Job::History(details.files());
            let bus = self.bus.clone();
            h.children.reading = Some(token);
            thread::spawn(move || {
                let event = git::run_at(token, &root, job);
                bus.post(Message::HistoryChildren(root, event));
            });
            break;
        }
    }

    pub(in crate::app) fn history_children_ready(&mut self, root: PathBuf, event: git::Event) {
        let Some(h) = self
            .scm
            .history
            .as_mut()
            .filter(|h| h.children.reading == Some(event.id))
        else {
            return;
        };
        h.children.reading = None;
        let mut repaint = false;
        let key = match &event.job {
            Job::History(Read::Files(commit)) => Some(commit.oid.as_str()),
            Job::History(Read::RangeFiles(r))
                if h.snapshot().is_ok_and(|s| s.comparison(r.direction) == *r) =>
            {
                Some(r.direction.label())
            }
            _ => None,
        };
        if self.scm.status.as_ref().is_some_and(|s| s.root == root)
            && let Some(key) = key
        {
            let result = event.result.and_then(|data| match data {
                Outcome::History(Data::Files(files)) => Ok(files),
                _ => Err("Expected a list of changed files".into()),
            });
            repaint = h.inline.finish(key, event.id, result) && h.current.is_none();
        }
        self.next_history_children();
        if repaint {
            self.history_rows();
        }
    }

    pub(super) fn more_history_children(
        &mut self,
        view: u64,
        parent: Parent,
        token: u64,
    ) -> Result<(), String> {
        let h = self.inline_graph(view)?;
        let key = parent.key(h)?;
        h.inline.more(&key, token)?;
        self.history_rows();
        Ok(())
    }

    pub(super) fn inline_history_file(
        &mut self,
        view: u64,
        parent: Parent,
        token: u64,
        file: usize,
        open: bool,
    ) -> Result<(), String> {
        if self.scm.busy {
            return Err("Git is busy".into());
        }
        let h = self.inline_graph(view)?;
        let key = parent.key(h)?;
        let details = parent.details(h)?;
        let file = h.inline.select(&key, token, file)?;
        if open {
            self.inline_history_text(view, details, key, token, file)
        } else {
            let title = format!(
                "{}   ·   {}",
                details.endpoints(),
                file.path.to_string_lossy().replace(char::is_control, "�")
            );
            self.history_patch(Job::History(details.patch(file)), title)
        }
    }

    pub(super) fn reveal_inline_history_file(&mut self, open: bool) -> Result<(), String> {
        let (row, view, parent, token, file) = self
            .ui
            .scm
            .history_rows
            .with_untracked(|rows| {
                rows.iter()
                    .enumerate()
                    .find_map(|(row, item)| match item.action {
                        Action::Scm(Git::HistoryInline {
                            view,
                            commit,
                            token,
                            file,
                            ..
                        }) if item.active => Some((row, view, Parent::Commit(commit), token, file)),
                        Action::Scm(Git::RangeInline {
                            view,
                            direction,
                            token,
                            file,
                            ..
                        }) if item.active => {
                            Some((row, view, Parent::Range(direction), token, file))
                        }
                        _ => None,
                    })
            })
            .ok_or("Select a file in an expanded commit or comparison first")?;
        self.panel = "scm";
        self.layout();
        self.scroll_history(row.saturating_sub(1));
        if open {
            self.inline_history_file(view, parent, token, file, true)?;
        }
        Ok(())
    }

    pub(super) fn scroll_to_parent(&self, parent: Parent) {
        let row = self
            .ui
            .scm
            .history_rows
            .with_untracked(|rows| rows.iter().position(|row| parent.matches(&row.action)));
        if let Some(row) = row {
            self.scroll_history(row.saturating_sub(1));
        }
    }
}
