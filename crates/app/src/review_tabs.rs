//! Review-scoped read-only editors. Only the visible tab owns a rendered patch.
//! File and edit indices come from the proposal, never from the folded tree.
use super::*;

pub(super) struct Entry {
    file: usize,
    edit: Option<usize>,
    label: String,
    position: Option<usize>,
}

pub(super) struct Document {
    pub(super) file: usize,
    full: String,
    hunks: hunks::Hunks,
}

impl App {
    pub(in crate::app::review) fn invalidate_hunks(&mut self) {
        for tab in &mut self.refactor_view.tabs {
            tab.position = None;
        }
    }

    pub(in crate::app::review) fn publish_review_tabs(&self) {
        let view = &self.refactor_view;
        let active = view.detail.as_ref().map(|d| d.diff.file);
        let id = self.review_id;
        set(
            self.ui.review_tabs,
            view.tabs
                .iter()
                .map(|t| ui::ReviewTab {
                    id,
                    file: t.file,
                    label: t.label.clone(),
                    active: active == Some(t.file),
                })
                .collect(),
        );
        set(
            self.ui.review_hunks,
            view.detail.as_ref().and_then(|d| {
                let (current, total) = d.diff.hunks.position();
                (total > 0).then_some((id, current, total))
            }),
        );
    }

    pub(super) fn diff_key(&self, key: &Key, file: usize) -> Option<Action> {
        let tabs = &self.refactor_view.tabs;
        let id = self.review_id;
        match key {
            Key::Named(K::Tab) if tabs.len() > 1 => {
                let next = (tabs.iter().position(|t| t.file == file)? + 1) % tabs.len();
                Some(Action::ReviewTab(id, tabs[next].file, false))
            }
            Key::Character(c) if c.eq_ignore_ascii_case("w") => {
                Some(Action::ReviewTab(id, file, true))
            }
            Key::Character(c) if c.eq_ignore_ascii_case("n") => Some(Action::ReviewHunk(id, 1)),
            Key::Character(c) if c.eq_ignore_ascii_case("p") => Some(Action::ReviewHunk(id, -1)),
            Key::Character(c) if c.eq_ignore_ascii_case("a") => Some(Action::ReviewHunk(id, 0)),
            _ => None,
        }
    }

    pub(super) fn back_to_tree(&mut self) {
        if let Some(old) = self.refactor_view.detail.take() {
            self.review_id += 1;
            self.choice = old.choice;
            self.show_review_rows(&old.confirm, old.body);
        }
    }

    pub(super) fn step_diff(&mut self, step: i8) {
        if !matches!(step, -1..=1) {
            return;
        }
        let Some(detail) = &mut self.refactor_view.detail else {
            return;
        };
        if detail.diff.hunks.position().1 == 0 {
            return;
        }
        detail.diff.hunks.step(step);
        self.render_diff();
    }

    fn render_diff(&mut self) {
        let Some(detail) = &self.refactor_view.detail else {
            return;
        };
        let doc = &detail.diff;
        if let Some(tab) = self
            .refactor_view
            .tabs
            .iter_mut()
            .find(|t| t.file == doc.file)
        {
            tab.position = Some(doc.hunks.position().0);
        }
        self.review_id += 1;
        self.choice = 0;
        set(self.ui.review_tree, Default::default());
        set(self.ui.review, doc.hunks.render(&doc.full));
        set(
            self.ui.choices,
            vec![Item {
                action: Action::ReviewBack(self.review_id),
                label: "Back to Refactor Preview".into(),
                detail: "Esc".into(),
                active: true,
                depth: 0,
                icon: "back".into(),
            }],
        );
        self.publish_review_tabs();
        self.reset_review_scroll();
        self.reveal_choice();
    }

    pub(super) fn review_tab(&mut self, file: usize, close: bool) -> Result<(), String> {
        let view = &self.refactor_view;
        let Some(index) = view.tabs.iter().position(|t| t.file == file) else {
            return Ok(());
        };
        if close {
            let tabs = &mut self.refactor_view.tabs;
            tabs.remove(index);
            if self
                .refactor_view
                .detail
                .as_ref()
                .is_some_and(|d| d.diff.file == file)
            {
                let Some(next) = tabs.get(index).or_else(|| tabs.last()) else {
                    self.back_to_tree();
                    return Ok(());
                };
                // Closing is always available, even after a file changed on
                // disk and its neighbour can no longer be safely regenerated.
                let (file, edit, position) = (next.file, next.edit, next.position);
                if let Err(e) = self.open_review_tab(file, edit, position, None) {
                    self.back_to_tree();
                    return Err(e);
                }
            } else {
                self.publish_review_tabs();
            }
            return Ok(());
        }
        let entry = &view.tabs[index];
        let restore = if view.detail.is_some() {
            None
        } else {
            let Some(title) = self.ui.choices.with_untracked(|r| {
                r.get(1)
                    .filter(|item| item.action == Action::Review(self.review_id, true))
                    .map(|item| item.label.clone())
            }) else {
                return Ok(());
            };
            Some((title, self.choice))
        };
        self.open_review_tab(file, entry.edit, entry.position, restore)
    }

    pub(super) fn open_review_tab(
        &mut self,
        file: usize,
        edit: Option<usize>,
        position: Option<usize>,
        restore: Option<(String, usize)>,
    ) -> Result<(), String> {
        let ((label, line), full) = match &self.review {
            Some(Review::Refactor(plan)) => (
                plan.tab_info(file, edit)?,
                plan.file_diff(self, file, edit)?,
            ),
            Some(Review::Resources(plan)) => (
                plan.tab_info(file, edit)?,
                plan.file_diff(self, file, edit)?,
            ),
            _ => return Ok(()),
        };
        let mut hunks = hunks::Hunks::new(&full, line);
        if let Some(position) = position {
            hunks.select(position)
        }
        let diff = Document { file, full, hunks };
        let view = &mut self.refactor_view;
        if let Some(detail) = &mut view.detail {
            detail.diff = diff;
        } else if let Some((confirm, choice)) = restore {
            view.detail = Some(ReturnToTree {
                diff,
                confirm,
                choice,
                body: self.ui.review.get_untracked(),
            });
        } else {
            return Ok(());
        }
        let entry = Entry {
            file,
            edit,
            label,
            position: None,
        };
        if let Some(old) = view.tabs.iter_mut().find(|t| t.file == file) {
            *old = entry;
        } else {
            view.tabs.push(entry);
        }
        self.render_diff();
        Ok(())
    }
}
