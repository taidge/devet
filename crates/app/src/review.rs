//! Keep review and execution separate. Cancel is always the first choice.
#[path = "review_tree.rs"]
mod tree;
use super::*;
pub(super) use tree::RefactorView;

pub(super) enum Review {
    WaitingFiles,
    Participant(Box<services::FileReviewPlan>),
    TextHistory(workspace_undo::Plan),
    TerminalProfile(Box<panel::ProfileLaunch>),
    TerminalReplies(panel::ReplyPlan),
    TerminalPaste(panel::PastePlan),
    TerminalLink(panel::TerminalReview),
    TerminalFix(panel::FixReview),
    Sync {
        epoch: u64,
        plan: crate::git::sync::Plan,
    },
    Integration {
        epoch: u64,
        root: PathBuf,
        plan: crate::git::integration::Plan,
    },
    Stash {
        epoch: u64,
        root: PathBuf,
        plan: crate::git::stash::Plan,
    },
    Fetch {
        plan: crate::git::fetch::Plan,
        prune: bool,
    },
    DiscardMerge(u64, bool),
    MergeUpdate(u64, crate::git::merge_batch::Batch),
    MergeReopen(u64, usize),
    GitFolder {
        epoch: u64,
        plan: crate::git::FolderPlan,
    },
    Links(services::LinkReview),
    Run(Box<tasks::Proposal>),
    Continuous(Box<tasks::WatchReview>),
    ReplaceFiles(u64),
    Refactor(Box<services::RefactorPreview>),
    Resources(Box<services::ResourceReview>),
    Files(explorer::FileReview),
    LocalHistory(local_history::Decision),
    LocalRestore(Box<local_history::Restore>),
    Attach {
        pid: u32,
        expected: Option<devet_processes::Identity>,
        adapter: PathBuf,
    },
    Launch(Box<debugger::LaunchPlan>),
    Restart(Box<debugger::RestartPlan>),
    RestartAnyway(u64),
    DebugAnyway(u64),
    Git {
        root: PathBuf,
        plan: crate::git::Plan,
    },
}

fn remember_row(id: u64, checked: bool, active: bool) -> Item {
    Item {
        action: Action::PasteRemember(id),
        icon: if checked { "ref-on" } else { "ref-off" }.into(),
        label: "Do not ask me again".into(),
        detail: "In this workspace".into(),
        depth: 0,
        active,
    }
}

impl Review {
    fn all_selected(&self) -> bool {
        match self {
            Self::Refactor(plan) => plan.all_selected(),
            Self::Resources(plan) => plan.all_selected(),
            _ => false,
        }
    }

    fn failed_task(&self) -> Option<(u64, bool)> {
        match self {
            Self::DebugAnyway(ticket) => Some((*ticket, false)),
            Self::RestartAnyway(ticket) => Some((*ticket, true)),
            _ => None,
        }
    }
}

impl App {
    pub(super) fn review(&mut self, op: Review, title: &str, body: String) {
        self.cancel_file_participants();
        self.dismiss_terminal_history();
        self.close_processes();
        self.review_id += 1;
        // Replacing the prompt must reject any outstanding server request.
        self.server_edit = None;
        self.review = Some(op);
        self.init_refactor_tree();
        self.hide_suggestions();
        set(self.ui.palette, "review".into());
        self.choice = 0;
        self.focus(Focus::Palette);
        self.show_review_rows(title, body);
    }

    pub(super) fn refresh_server_review(&self) {
        self.show_review_rows("Apply Workspace Changes", self.ui.review.get_untracked());
    }

    pub(super) fn dismiss_server_review(&mut self) {
        if self.server_edit.take().is_none() {
            return;
        }
        self.review_id += 1;
        self.review = None;
        self.init_refactor_tree();
        set(self.ui.review, String::new());
        if self.ui.palette.get_untracked() == "review" {
            set(self.ui.palette, String::new());
            set(self.ui.choices, vec![]);
            self.focus(Focus::Code);
        }
        self.status("Language server edit withdrawn");
    }

    fn reset_review_scroll(&self) {
        if let Some(node) = self.ui.review_node.get_untracked() {
            let _ = self
                .scope
                .action(glory::render::Action::ScrollTo { node, x: 0., y: 0. });
        }
    }

    fn show_review_rows(&self, title: &str, body: String) {
        self.publish_review_tabs();
        set(self.ui.review, body);
        self.reset_review_scroll();
        let entry = |approve: bool, label: &str, detail: &str| Item {
            action: Action::Review(self.review_id, approve),
            icon: if approve { "command" } else { "back" }.into(),
            label: label.into(),
            detail: detail.into(),
            depth: 0,
            active: !approve,
        };
        let mut rows = vec![entry(false, "Cancel", "Esc"), entry(true, title, "Confirm")];
        if matches!(self.review, Some(Review::WaitingFiles)) {
            rows.truncate(1);
        }
        if let Some(review) = self.review.as_ref()
            && let Some(edits) = review.edit_rows(self.ui, self.review_id)
        {
            let resources = matches!(review, Review::Resources(_));
            let partial = self.server_edit.is_some() && !review.all_selected();
            if partial || !review.can_confirm() {
                rows[1].icon = if resources {
                    "workspace-edit-disabled"
                } else {
                    "review-disabled"
                }
                .into();
                rows[1].detail = if partial {
                    "Select all server changes"
                } else {
                    "No changes selected"
                }
                .into();
            } else if resources {
                rows[1].icon = "workspace-edit".into();
                rows[1].detail = "Confirm file operations".into();
            } else if self.server_edit.is_some() {
                rows[1].detail = "Confirm all server changes".into();
            }
            rows.extend(edits);
            for (index, row) in rows.iter_mut().enumerate() {
                row.active = index == self.choice;
            }
        } else if let Some(Review::TextHistory(plan)) = self.review.as_ref() {
            if !plan.available() {
                rows[1].icon = "review-disabled".into();
                rows[1].detail = "History differs".into();
            }
            rows.push(plan.single_button(self.review_id));
        } else if let Some(Review::TerminalPaste(plan)) = self.review.as_ref() {
            rows.push(Item {
                action: Action::PasteOneLine(self.review_id),
                icon: "terminal".into(),
                label: "Paste as One Line".into(),
                detail: "Remove line breaks".into(),
                depth: 0,
                active: false,
            });
            rows.push(remember_row(self.review_id, plan.remember, false));
        } else if let Some((_, restart)) = self.review.as_ref().and_then(Review::failed_task) {
            rows.push(Item {
                action: Action::ReviewProblems(self.review_id),
                icon: "problems".into(),
                label: "Show Errors".into(),
                detail: if restart {
                    "Cancel restart and open Problems"
                } else {
                    "Cancel launch and open Problems"
                }
                .into(),
                depth: 0,
                active: false,
            });
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
    }

    pub(super) fn review_edit(&mut self, id: u64, key: usize) -> Result<(), String> {
        if id != self.review_id || self.ui.palette.get_untracked() != "review" {
            return Ok(());
        }
        let Some((index, title)) = self.ui.choices.with_untracked(|rows| {
            let index = rows
                .iter()
                .position(|row| row.action == Action::ReviewEdit(id, key))?;
            let confirm = rows
                .iter()
                .find(|row| row.action == Action::Review(id, true))?;
            Some((index, confirm.label.clone()))
        }) else {
            return Ok(());
        };
        // The preview validates against the live workspace. Keep the plan
        // available for cancellation even when that validation fails.
        let Some(mut review) = self.review.take() else {
            return Ok(());
        };
        let result = match &mut review {
            Review::Refactor(plan) => plan.toggle(self, key),
            Review::Resources(plan) => plan.toggle(self, key),
            _ => {
                self.review = Some(review);
                return Ok(());
            }
        };
        self.review = Some(review);
        // Regenerate *all* actions, including Confirm. A queued click must never
        // apply a different subset from the one the user saw. On failure this
        // also rolls back an optimistic native checkbox to its committed state.
        self.review_id += 1;
        self.choice = index;
        match result {
            Ok(body) => {
                self.invalidate_hunks();
                self.show_review_rows(&title, body);
                Ok(())
            }
            Err(error) => {
                self.show_review_rows(&title, self.ui.review.get_untracked());
                Err(error)
            }
        }
    }

    fn paste_review_mut(&mut self, id: u64) -> Option<&mut panel::PastePlan> {
        if id != self.review_id || self.ui.palette.get_untracked() != "review" {
            return None;
        }
        match self.review.as_mut()? {
            Review::TerminalPaste(plan) => Some(plan),
            _ => None,
        }
    }

    pub(super) fn review_paste_one_line(&mut self, id: u64) -> Result<(), String> {
        let Some(plan) = self.paste_review_mut(id) else {
            return Ok(());
        };
        plan.one_line = true;
        self.finish_review(id, true)
    }

    pub(super) fn review_paste_remember(&mut self, id: u64) -> Result<(), String> {
        let Some(index) = self.ui.choices.with_untracked(|rows| {
            rows.iter()
                .position(|row| row.action == Action::PasteRemember(id))
        }) else {
            return Ok(());
        };
        let Some(plan) = self.paste_review_mut(id) else {
            return Ok(());
        };
        // Keep the preference provisional. Only the approved paste can
        // persist it. Toggling must not dismiss or reset the preview.
        plan.remember = !plan.remember;
        let checked = plan.remember;
        self.choice = index;
        self.ui.choices.revise(|rows| {
            for row in rows.iter_mut() {
                row.active = false;
            }
            rows[index] = remember_row(id, checked, true);
        });
        self.reveal_choice();
        Ok(())
    }

    pub(super) fn review_problems(&mut self, id: u64) -> Result<(), String> {
        if id != self.review_id || self.ui.palette.get_untracked() != "review" {
            return Ok(());
        }
        let Some((ticket, restart)) = self.review.as_ref().and_then(Review::failed_task) else {
            return Ok(());
        };
        // A task can finish or be stopped while its review is still visible.
        // Do not dismiss a newer decision or move focus for a stale ticket.
        if !self.task_decision_current(ticket, restart) {
            return Ok(());
        }
        self.finish_review(id, false)?;
        self.panel_command("showProblems")
    }

    pub(super) fn finish_review(&mut self, id: u64, approve: bool) -> Result<(), String> {
        if id != self.review_id || self.ui.palette.get_untracked() != "review" {
            return Ok(());
        }
        if matches!(self.review, Some(Review::WaitingFiles)) {
            if approve {
                return Err("Waiting for language servers".into());
            }
            self.cancel_file_participants();
        }
        if self.refactor_view.detail.is_some() {
            if !approve {
                self.refactor_action(Action::ReviewBack(id))?;
            }
            return Ok(());
        }
        if approve && matches!(&self.review,Some(Review::TextHistory(plan)) if !plan.can_replay()) {
            return Err("Undo newer edits first, or choose This File.".into());
        }
        if approve
            && self.server_edit.is_some()
            && !self.review.as_ref().is_some_and(Review::all_selected)
        {
            return Err("Select all changes to accept the language server edit, or cancel.".into());
        }
        if approve
            && self
                .review
                .as_ref()
                .is_some_and(|review| !review.can_confirm())
        {
            return Err("Select at least one change to apply.".into());
        }
        let Some(review) = self.review.take() else {
            return Ok(());
        };
        set(self.ui.palette, String::new());
        set(self.ui.review, String::new());
        self.init_refactor_tree();
        set(self.ui.choices, vec![]);
        self.focus(
            if matches!(&review, Review::Files(explorer::FileReview::Change(change)) if change.editor.is_none())
                && self.panel == "explorer"
            {
                Focus::Explorer
            } else if let Review::TerminalPaste(plan) = &review {
                self.terminal_paste_focus(plan)
            } else if let Review::TerminalReplies(plan) = &review {
                plan.focus
            } else if let Review::TerminalProfile(plan) = &review {
                plan.focus
            } else if matches!(&review, Review::TerminalFix(_)) && self.active_terminal_visible() {
                Focus::Terminal
            } else if let Review::TerminalLink(plan) = &review {
                self.terminal_review_focus(plan)
            } else if matches!(
                review,
                Review::DiscardMerge(..) | Review::MergeUpdate(..) | Review::MergeReopen(..)
            ) && self.merge_open()
            {
                Focus::Diff
            } else if matches!(
                review,
                Review::Stash { .. } | Review::Integration { .. } | Review::Sync { .. }
            ) && self.diff_open()
            {
                Focus::Diff
            } else if matches!(
                review,
                Review::Git { .. }
                    | Review::Sync { .. }
                    | Review::Fetch { .. }
                    | Review::Stash { .. }
                    | Review::Integration { .. }
            ) && self.panel == "scm"
                && self.ui.scm.artifacts.open.get_untracked()
            {
                Focus::Refs
            } else if matches!(
                review,
                Review::Git { .. }
                    | Review::Sync { .. }
                    | Review::Fetch { .. }
                    | Review::Stash { .. }
                    | Review::Integration { .. }
            ) && self.panel == "scm"
                && self.ui.scm.overview.open.get_untracked()
            {
                Focus::Overview
            } else {
                Focus::Code
            },
        );
        if let Some(server) = self.server_edit.take() {
            return server.resolve(self, review, approve);
        }
        if let Review::DebugAnyway(ticket) = review {
            return self.decide_launch(ticket, approve);
        }
        if let Review::RestartAnyway(ticket) = review {
            return self.decide_restart(ticket, approve);
        }
        let review = match review {
            Review::TerminalProfile(plan) if plan.restoring() => {
                return self.finish_terminal_revival_review(*plan, approve);
            }
            other => other,
        };
        if !approve {
            if let Review::Fetch { plan, prune: true } = review {
                self.defer_prune(plan);
                return Ok(());
            }
            self.status("Cancelled");
            return Ok(());
        }
        match review {
            Review::WaitingFiles => Err("File request is still pending".into()),
            Review::Participant(plan) => plan.commit(self),
            Review::TextHistory(plan) => plan.apply(self),
            Review::DiscardMerge(id, exit) => self.discard_merge(id, exit),
            Review::MergeUpdate(id, op) => self.commit_merge_operation(id, op),
            Review::MergeReopen(id, index) => self.reopen_block(id, index),
            Review::Links(plan) => self.follow_reviewed_links(plan),
            Review::Refactor(plan) => plan.commit(self),
            Review::Resources(plan) => plan.commit(self),
            Review::TerminalPaste(plan) => self.deliver_terminal_paste(plan),
            Review::TerminalProfile(plan) => self.launch_terminal_profile(*plan),
            Review::TerminalReplies(plan) => self.apply_auto_replies(plan),
            Review::TerminalLink(plan) => self.open_reviewed_terminal_link(plan),
            Review::TerminalFix(plan) => self.approve_terminal_fix(plan),
            Review::Run(proposal) => self.start_job(*proposal),
            Review::Continuous(reviewed) => self.confirm_continuous(*reviewed),
            Review::ReplaceFiles(id) => self.check_replacements(id),
            Review::Files(op) => self.review_file(op),
            Review::LocalHistory(op) => self.local_decide(op),
            Review::LocalRestore(plan) => self.local_restore(*plan),
            Review::Attach {
                pid,
                adapter,
                expected,
            } => self.review_attach(pid, adapter, expected),
            Review::Launch(plan) => self.approve_launch(plan),
            Review::Restart(plan) => self.approve_restart(plan),
            Review::RestartAnyway(_) => unreachable!(),
            Review::DebugAnyway(_) => unreachable!(),
            Review::Git { root, plan } => self.apply_git(root, plan),
            Review::Sync { epoch, plan } => self.apply_sync(epoch, plan),
            Review::Integration { epoch, root, plan } => self.apply_integration(epoch, root, plan),
            Review::Stash { epoch, root, plan } => self.apply_stash(epoch, root, plan),
            Review::Fetch { plan, prune } => self.apply_fetch(plan, prune),
            Review::GitFolder { epoch, plan } => self.apply_git_folder(epoch, plan),
        }
    }

    pub(super) fn review_key(&mut self, key: &wingy::keyboard::Key, repeat: bool) {
        use wingy::keyboard::{Key, NamedKey as K};
        if let Key::Named(k @ (K::PageDown | K::PageUp | K::Home | K::End)) = *key {
            if let Some(node) = self.ui.review_node.get_untracked() {
                let scope = self.scope.clone();
                let _ = self
                    .scope
                    .request(Query::ScrollMetrics(node), move |result| {
                        if let Ok(QueryValue::ScrollMetrics(m)) = result {
                            let page = (m.viewport_height - 40.).max(1.);
                            let y = match k {
                                K::PageDown => m.y + page,
                                K::PageUp => m.y - page,
                                K::End => m.content_height,
                                _ => 0.,
                            };
                            let _ = scope.action(glory::render::Action::ScrollTo {
                                node,
                                x: m.x,
                                y: y.clamp(0., (m.content_height - m.viewport_height).max(0.)),
                            });
                        }
                    });
            }
            return;
        }
        if repeat {
            return;
        }
        if let Some(action) = self.refactor_key(key) {
            if let Err(error) = self.refactor_action(action) {
                self.status(error);
            }
            return;
        }
        let space = matches!(key, Key::Character(s) if s.as_str() == " ");
        match key {
            Key::Named(k @ (K::ArrowDown | K::ArrowUp | K::Tab)) => {
                let len = self.ui.choices.with_untracked(Vec::len);
                if len == 0 {
                    return;
                }
                self.choice = if *k == K::ArrowUp {
                    (self.choice + len - 1) % len
                } else {
                    (self.choice + 1) % len
                };
                self.choices();
                self.reveal_choice();
            }
            _ if *key == K::Enter || *key == K::Escape || space => {
                let result =
                    if *key == K::Escape {
                        self.finish_review(self.review_id, false)
                    } else {
                        // Use the same rendered action and generation as a click.
                        match self.ui.choices.with_untracked(|rows| {
                            rows.get(self.choice).map(|row| row.action.clone())
                        }) {
                            Some(Action::PasteRemember(id)) => self.review_paste_remember(id),
                            Some(Action::ReviewEdit(id, key)) => self.review_edit(id, key),
                            _ if space => return,
                            Some(Action::PasteOneLine(id)) => self.review_paste_one_line(id),
                            Some(Action::Review(id, approve)) => self.finish_review(id, approve),
                            Some(Action::ReviewSingle(id)) => self.review_single(id),
                            Some(Action::ReviewProblems(id)) => self.review_problems(id),
                            _ => return,
                        }
                    };
                if let Err(error) = result {
                    self.status(error);
                }
            }
            _ => (),
        }
    }
}

#[cfg(test)]
#[path = "review_edit_tests.rs"]
mod edit_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use wingy::keyboard::{Key, NamedKey as K};

    fn paste() -> Review {
        Review::TerminalPaste(panel::PastePlan::for_test("first\nsecond"))
    }

    #[test]
    fn paste_keys_keep_the_preference_local_until_approval() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        app.review(paste(), "Paste", "Preview".into());
        let rows = app.ui.choices.get_untracked();
        assert_eq!(
            rows.iter()
                .map(|row| row.label.as_str())
                .collect::<Vec<_>>(),
            [
                "Cancel",
                "Paste",
                "Paste as One Line",
                "Do not ask me again"
            ]
        );
        assert!(rows[0].active && !rows[1..].iter().any(|row| row.active));
        assert!(rows[1].action == Action::Review(app.review_id, true));
        assert!(rows[2].action == Action::PasteOneLine(app.review_id));
        assert!(rows[3].action == Action::PasteRemember(app.review_id));
        assert_eq!(rows[3].detail, "In this workspace");
        app.review_key(&Key::Named(K::ArrowUp), false);
        let space = Key::Character(" ".into());
        for (key, repeat, checked) in [
            (&space, false, true),
            (&space, true, true),
            (&Key::Named(K::Enter), false, false),
        ] {
            app.review_key(key, repeat);
            assert_eq!(app.choice, 3);
            assert!(
                matches!(app.review.as_ref(),Some(Review::TerminalPaste(p)) if p.remember==checked && !p.one_line)
            );
            assert!(
                app.ui
                    .choices
                    .with_untracked(|rows| rows[3].active && (rows[3].icon == "ref-on") == checked)
            );
        }
        app.review_key(&Key::Named(K::Tab), false);
        assert_eq!(app.choice, 0);
        app.review_key(&Key::Named(K::Enter), false);
        assert!(app.review.is_none());
        assert_eq!(app.ui.status.get_untracked(), "Cancelled");
    }

    #[test]
    fn paste_actions_cannot_cross_dialogs_or_activate_on_repeat() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        app.review(paste(), "Paste", "First".into());
        let old = app.review_id;
        app.review(paste(), "Paste", "Second".into());
        app.act(Action::PasteRemember(old)).unwrap();
        app.act(Action::PasteOneLine(old)).unwrap();
        app.review_key(&Key::Named(K::Tab), false);
        app.review_key(&Key::Named(K::Tab), false);
        assert_eq!(app.choice, 2);
        app.review_key(&Key::Named(K::Enter), true);
        app.review_key(&Key::Character(" ".into()), false);
        assert!(
            matches!(app.review.as_ref(),Some(Review::TerminalPaste(p)) if !p.one_line && !p.remember)
        );
        // There is no PTY in the fixture. A deliberate non-repeating
        // activation must reach the session guard and surface its failure.
        app.review_key(&Key::Named(K::Enter), false);
        assert!(app.review.is_none());
        assert!(app.ui.status.get_untracked().contains("terminal"));
        assert!(app.ui.review.get_untracked().is_empty());
        assert_eq!(app.focus, Focus::Code);
        app.review(Review::Launch(Box::default()), "Run", "Program".into());
        app.act(Action::PasteRemember(app.review_id)).unwrap();
        app.act(Action::PasteOneLine(app.review_id)).unwrap();
        assert!(matches!(app.review, Some(Review::Launch(_))));
        assert_eq!(app.ui.choices.with_untracked(Vec::len), 2);
    }

    #[test]
    fn narrow_terminal_paste_preview_reserves_all_four_rows_and_clicks_toggle_only() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(390, 400, 1.).unwrap();
        let mut app = create(&window, temp.path());
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        let body = "Are you sure you want to paste 8 lines of text into the terminal?\nPreview:\nfirst\nsecond\nthird\n…";
        app.review(paste(), "Paste", body.into());
        let host = window.app();
        let settle = || host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let ui = app.ui;
        let choices = ui.choices_node.get_untracked().unwrap();
        let named = |name: &str| {
            let tree = host.tree();
            let mut stack = vec![choices];
            while let Some(id) = stack.pop() {
                let node = tree.node(id).unwrap();
                if node.descriptor.view().name.as_deref() == Some(name) {
                    return id;
                }
                stack.extend_from_slice(&node.children);
            }
            panic!("missing {name}");
        };
        let bounds = |id| {
            let (tx, rx) = std::sync::mpsc::channel();
            host.scope()
                .request(Query::Bounds(id), move |result| {
                    if let Ok(QueryValue::Bounds(r)) = result {
                        let _ = tx.send(r);
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        let preview = bounds(ui.review_node.get_untracked().unwrap());
        let list = bounds(choices);
        assert!(
            preview.height >= 36. && preview.y + preview.height <= list.y + 1.,
            "{preview:?} {list:?}"
        );
        let mut end = list.y;
        for row in ui.choices.get_untracked() {
            let r = bounds(named(&row.label));
            assert!(
                r.x >= 0. && r.x + r.width <= 391. && r.width > 200.,
                "{r:?}"
            );
            assert!(
                r.y >= end - 1.
                    && (r.height - 32.).abs() <= 1.
                    && r.y + r.height <= list.y + list.height + 1.,
                "{list:?} {r:?}"
            );
            end = r.y + r.height;
        }
        assert!(end <= 401.);
        host.dispatch(named("Do not ask me again"), glory::render::Event::Activate)
            .unwrap();
        app.poll();
        settle();
        assert!(
            matches!(app.review.as_ref(),Some(Review::TerminalPaste(p)) if p.remember && !p.one_line)
        );
        assert_eq!(ui.review.get_untracked(), body);
        assert_eq!(ui.choices.get_untracked()[3].icon, "ref-on");
        app.review_key(&Key::Named(K::Escape), false);
        assert!(app.review.is_none());
    }

    #[test]
    fn task_failure_choices_wrap_in_both_directions_and_escape_always_cancels() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(960, 620, 1.).unwrap();
        let mut app = create(&window, temp.path());
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        for (op, title, restart) in [
            (Review::DebugAnyway(51), "Debug Anyway", false),
            (Review::RestartAnyway(51), "Continue Restart", true),
        ] {
            assert_eq!(op.failed_task(), Some((51, restart)));
            app.review(op, title, "Task failed".into());
            window
                .app()
                .settle(glory::App::DEFAULT_SETTLE_PASSES)
                .unwrap();
            let rows = app.ui.choices.get_untracked();
            assert_eq!(
                rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
                ["Cancel", title, "Show Errors"]
            );
            assert!(rows[0].action == Action::Review(app.review_id, false));
            assert!(rows[1].action == Action::Review(app.review_id, true));
            assert!(rows[2].action == Action::ReviewProblems(app.review_id));
            assert!(rows[0].active && !rows[1].active && !rows[2].active);
            for (key, index) in [
                (K::ArrowUp, 2),
                (K::ArrowDown, 0),
                (K::Tab, 1),
                (K::Tab, 2),
                (K::Tab, 0),
                (K::ArrowUp, 2),
            ] {
                app.review_key(&Key::Named(key), false);
                assert_eq!(app.choice, index);
                assert!(app.ui.choices.with_untracked(|r| {
                    r.iter()
                        .enumerate()
                        .all(|(i, row)| row.active == (i == index))
                }));
            }
            app.review_key(&Key::Named(K::Enter), true);
            assert!(app.review.is_some());
            // There is no live ticket. Enter and the exact rendered action
            // must both leave the review in place and the panel untouched.
            let panel = app.ui.tools.panel_kind.get_untracked();
            app.review_key(&Key::Named(K::Enter), false);
            app.act(rows[2].action.clone()).unwrap();
            assert_eq!(app.ui.palette.get_untracked(), "review");
            assert!(app.review.is_some());
            app.review_key(&Key::Named(K::Escape), false);
            assert!(app.review.is_none());
            assert_eq!(app.ui.tools.panel_kind.get_untracked(), panel);
        }
    }

    #[test]
    fn stale_and_wrong_kind_show_errors_cannot_close_a_normal_review() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        app.review(
            Review::DebugAnyway(42),
            "Debug Anyway",
            "Task failed".into(),
        );
        let old = app.ui.choices.get_untracked()[2].action.clone();
        app.review(Review::Launch(Box::default()), "Run", "Program".into());
        let panel = app.ui.tools.panel_kind.get_untracked();
        app.act(old).unwrap();
        app.act(Action::ReviewProblems(app.review_id)).unwrap();
        assert_eq!(app.ui.tools.panel_kind.get_untracked(), panel);
        assert!(matches!(app.review, Some(Review::Launch(_))));
        assert_eq!(app.ui.choices.with_untracked(Vec::len), 2);
        app.review_key(&Key::Named(K::ArrowUp), false);
        assert_eq!(app.choice, 1);
        app.review_key(&Key::Named(K::Tab), false);
        assert_eq!(app.choice, 0);
        app.review_key(&Key::Named(K::Enter), false);
        assert_eq!(app.ui.status.get_untracked(), "Cancelled");
    }

    #[test]
    fn long_review_can_be_read_without_selecting_confirm() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(1000, 680, 1.).unwrap();
        let mut app = create(&window, temp.path());
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        let settle = || {
            window
                .app()
                .settle(glory::App::DEFAULT_SETTLE_PASSES)
                .unwrap()
        };
        let body = "Task with arguments and a working directory\n".repeat(70);
        app.review(Review::Launch(Box::default()), "Run", body.clone());
        settle();
        let offset = |app: &App| {
            let (tx, rx) = std::sync::mpsc::channel();
            let node = app.ui.review_node.get_untracked().unwrap();
            app.scope
                .request(Query::Scroll(node), move |result| {
                    if let Ok(QueryValue::Scroll { y, .. }) = result {
                        let _ = tx.send(y);
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        assert_eq!(offset(&app), 0.);
        app.review_key(&Key::Named(K::PageDown), false);
        settle();
        let first = offset(&app);
        assert!(first > 0.);
        app.review_key(&Key::Named(K::PageUp), false);
        settle();
        assert_eq!(offset(&app), 0.);
        app.review_key(&Key::Named(K::End), false);
        settle();
        assert!(offset(&app) > first);
        assert_eq!(app.choice, 0);
        app.review_key(&Key::Named(K::Escape), false);
        app.review(Review::Launch(Box::default()), "Run", body);
        settle();
        assert_eq!(offset(&app), 0.);
    }

    #[test]
    fn escape_enter_repeat_and_stale_clicks_cannot_authorize_a_new_review() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(1000, 680, 1.).unwrap();
        let mut app = create(&window, temp.path());
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        let launch = || Review::Launch(Box::default());
        app.review(launch(), "Run", "Program\nFolder".into());
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        let old = app.ui.choices.get_untracked()[1].action.clone();
        app.review_key(&Key::Named(K::Enter), false);
        assert_eq!(app.ui.status.get_untracked(), "Cancelled");
        app.review(launch(), "Run", "Other".into());
        app.act(old).unwrap();
        app.review_key(&Key::Named(K::ArrowDown), false);
        assert_eq!(app.choice, 1);
        app.review_key(&Key::Named(K::Enter), true);
        assert!(app.review.is_some());
        app.review_key(&Key::Named(K::Escape), false);
        assert!(app.review.is_none());
        assert_eq!(app.ui.status.get_untracked(), "Cancelled");
    }
}
