//! Keep Git I/O off the event loop. A session ID prevents a late response from
//! a previous workspace or closed patch from reopening a view.
use super::*;
use crate::git::divergence::{Comparison, Direction, Tracking};
use crate::git::history::{Commit, Cursor, Data, File, Read, graph};
use crate::git::history::{Filter, RefKind, Reference};
#[path = "graph_changes.rs"]
mod graph_changes;
use graph_changes::Details;
#[path = "scm_activity.rs"]
mod activity;
#[path = "artifact_browser.rs"]
mod artifact_browser;
#[path = "commit_input.rs"]
mod commit_input;
#[path = "commit_messages.rs"]
mod commit_messages;
#[path = "compare_actions.rs"]
mod compare_actions;
#[path = "history_compare.rs"]
mod history_compare;
#[path = "history_files.rs"]
mod history_files;
#[path = "history_filter.rs"]
mod history_filter;
#[path = "history_inline.rs"]
mod history_inline;
#[path = "history_inline_actions.rs"]
mod history_inline_actions;
#[path = "history_menu.rs"]
mod history_menu;
pub use history_menu::HistoryCommand;
#[cfg(test)]
#[path = "checkout_fetch_tests.rs"]
mod checkout_fetch_tests;
#[path = "fetch_flow.rs"]
mod fetch_flow;
#[path = "fetch_results.rs"]
mod fetch_results;
#[cfg(test)]
#[path = "fetch_tests.rs"]
mod fetch_tests;
#[path = "history_open.rs"]
mod history_open;
#[path = "history_paging.rs"]
mod history_paging;
#[path = "history_review.rs"]
mod history_review;
#[path = "history_tree.rs"]
mod history_tree;
#[path = "integration_flow.rs"]
mod integration_flow;
#[cfg(test)]
#[path = "integration_tests.rs"]
mod integration_tests;
#[cfg(test)]
#[path = "rebase_tests.rs"]
mod rebase_tests;
#[path = "ref_edit.rs"]
mod ref_edit;
#[cfg(test)]
#[path = "ref_edit_tests.rs"]
mod ref_edit_tests;
#[path = "remote_manage.rs"]
mod remote_manage;
#[cfg(test)]
#[path = "remote_manage_tests.rs"]
mod remote_manage_tests;
#[path = "remote_sync.rs"]
mod remote_sync;
#[cfg(test)]
#[path = "remote_sync_tests.rs"]
mod remote_sync_tests;
#[path = "repository_overview.rs"]
mod repository_overview;
#[path = "repository_switch.rs"]
mod repository_switch;
#[cfg(test)]
#[path = "repository_tests.rs"]
pub(in crate::app) mod repository_tests;
#[path = "scm_tree.rs"]
mod scm_tree;
#[path = "stash_flow.rs"]
mod stash_flow;
#[path = "stash_picker.rs"]
mod stash_picker;
#[cfg(test)]
#[path = "stash_tests.rs"]
mod stash_tests;
#[path = "sync_flow.rs"]
mod sync_flow;
#[cfg(test)]
#[path = "sync_tests.rs"]
mod sync_tests;
use crate::git::multi::Review as MultiDiff;
use crate::git::{
    self, Action as Git, Branch, Change, Group, Job, Outcome, Patch, Plan, Request, Status,
};

// A fast input check only. Git validates the literal name again while
// preparing the plan, including when a tracking branch already exists.
pub(super) fn valid_ref_name(name: &str) -> bool {
    !name.is_empty()
        && name != "@"
        && !name.eq_ignore_ascii_case("HEAD")
        && !name.starts_with('-')
        && !name.starts_with("refs/")
        && !name.contains("..")
        && !name.contains("@{")
        && !name.ends_with('.')
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

const PAGE: usize = 400;
const GROUP_SIZE: usize = 150;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Parent {
    Commit(usize),
    Range(Direction),
}

#[derive(Default)]
struct History {
    review_request: Option<history_review::Pending>,
    inline: history_inline::Expanded,
    children: history_inline_actions::Queue,
    graph_anchor: Option<Parent>,
    // Stable across pagination and patch reads. A file index from an old
    // screen must never be interpreted as a commit index (or vice versa).
    view_id: u64,
    head: String,
    commits: Vec<Commit>,
    older: Option<Cursor>,
    loading_page: bool,
    page_failed: bool,
    tracking: Option<Result<Tracking, String>>,
    requested: Option<(Direction, bool)>,
    reveal_head: Option<u64>,
    opening: Option<history_open::Pending>,
    auto_multi: bool,
    current: Option<Details>,
    files: Vec<File>,
    paths: history_tree::Paths,
}

#[derive(Default)]
pub(super) struct Scm {
    sync_pending: Option<git::sync::Plan>,
    stash_dialog: Option<stash_picker::Dialog>,
    stash_token: u64,
    stash_preview: Option<git::stash::Entry>,
    // Retain the originating local branch through consecutive detached
    // checkouts even for a worktree that has no reflog.
    previous_branches: HashMap<PathBuf, String>,
    fetch_control: Option<git::fetch::Control>,
    fetch_entries: Vec<git::fetch::Entry>,
    fetch_progress: String,
    prune_pending: Option<git::fetch::Plan>,
    auto_prune_review: bool,
    edit_ref: Option<ref_edit::Dialog>,
    edit_token: u64,
    remote: Option<(remote_sync::Dialog, remote_sync::Stage)>,
    remote_token: u64,
    remote_edit: Option<remote_manage::Dialog>,
    remote_edit_token: u64,
    messages: std::collections::BTreeMap<PathBuf, commit_messages::Messages>,
    pub(super) save_messages: bool,
    pub(super) manual_history: bool,
    expansion_token: u64,
    pub(super) hidden_directions: [bool; 2],
    overview: repository_overview::Overview,
    badge: activity::Counts,
    refs: artifact_browser::Browser,
    tree: git::tree::State,
    tree_epoch: u64,
    reveal_change: Option<PathBuf>,
    mode: git::tree::Mode,
    catalog: git::repositories::Catalog,
    terminal_picker: Option<repository_switch::TerminalPicker>,
    epoch: u64,
    scanning: bool,
    scanned: bool,
    rescan: bool,
    by_name: bool,
    mutating: bool,
    preferred: Option<PathBuf>,
    saved_refs: std::collections::BTreeMap<PathBuf, Vec<String>>,
    id: u64,
    busy: bool,
    refresh: bool,
    status: Option<Status>,
    selected: Option<Change>,
    text_mode: bool,
    patch: Patch,
    page: usize,
    branches: Vec<Branch>,
    writing: Option<PathBuf>,
    history: Option<History>,
    comparison: history_compare::Selection,
    history_tree: bool,
    filter: Filter,
    ref_menu: Option<history_filter::Picker>,
    history_loading: bool,
    multi: Option<MultiDiff>,
    section_read: Option<u64>,
}

impl App {
    fn history_rows(&self) {
        let Some(h) = &self.scm.history else { return };
        let ui = self.ui.scm;
        let id = h.view_id;
        set(ui.comparison, self.comparison_view());
        set(ui.history_tree, self.scm.history_tree);
        let mut rows = Vec::new();
        let row = |icon: &str, label: String, detail: String, index: usize| Item {
            icon: icon.to_owned(),
            label,
            detail,
            depth: 0,
            active: false,
            action: Action::Scm(Git::HistoryEntry(id, index)),
        };
        set(
            ui.history_notice,
            h.notice(&self.scm.filter, self.scm.hidden_directions),
        );
        let (title, more) = if let Some(current) = &h.current {
            set(ui.history_graph, vec![]);
            set(ui.history_branch_menus, vec![]);
            if !h.files.is_empty() {
                rows.push(Item {
                    icon: "all".into(),
                    label: "View All Changes".into(),
                    detail: current.summary(h.files.len()),
                    depth: 0,
                    active: false,
                    action: Action::Scm(Git::HistoryAll(id)),
                });
            }
            rows.extend(h.file_rows());
            (current.title(h.files.len()), h.paths.more())
        } else {
            set(ui.history_graph, graph(&h.commits));
            set(
                ui.history_branch_menus,
                self.scm
                    .status
                    .as_ref()
                    .map(|s| history_menu::branch_menus(&h.commits, &s.branch))
                    .unwrap_or_default(),
            );
            for (i, c) in h.commits.iter().enumerate() {
                let subject = if c.subject.is_empty() {
                    "(no subject)".to_owned()
                } else {
                    c.subject.clone()
                };
                let refs = if c.refs.is_empty() {
                    String::new()
                } else {
                    format!("{} · ", c.refs.join(", "))
                };
                let mut item = row(
                    if c.merge { "merge" } else { "commit" },
                    subject,
                    format!("{refs}{:.8} · {} · {}", c.oid, c.date, c.author),
                    i,
                );
                item.active = c.oid == h.head;
                rows.push(item);
            }
            h.insert_directions(&mut rows, &self.scm.filter, self.scm.hidden_directions);
            h.inline.insert_rows(&mut rows, &h.commits, id);
            let label = if h.commits.is_empty() {
                "No commits yet".to_owned()
            } else {
                format!(
                    "{} {}",
                    h.commits.len(),
                    if h.commits.len() == 1 {
                        "commit"
                    } else {
                        "commits"
                    }
                )
            };
            (label, h.older.is_some())
        };
        if more {
            let label = if h.current.is_some() {
                "Show more files"
            } else if h.loading_page {
                "Loading older commits…"
            } else if h.page_failed {
                "Retry loading older commits"
            } else {
                "Load older commits"
            };
            rows.push(Item {
                icon: "more".into(),
                label: label.into(),
                detail: String::new(),
                depth: 0,
                active: false,
                action: Action::Scm(Git::HistoryMore(id)),
            });
        }
        set(ui.history_title, title);
        set(ui.history_filter, history_filter::label(&self.scm.filter));
        set(ui.history_back, h.current.is_some());
        set(ui.history_rows, rows);
        set(ui.history_page, self.history_page_key());
    }

    fn history_entry(&mut self, id: u64, index: usize) -> Result<(), String> {
        let Some(h) = &mut self.scm.history else {
            return Ok(());
        };
        if id != h.view_id {
            return Err("History changed. Select the entry again.".into());
        }
        if let Some(current) = &h.current {
            if self.scm.busy {
                return Err("Git is busy".into());
            }
            let file = h
                .files
                .get(index)
                .ok_or("History file unavailable")?
                .clone();
            let title = format!("{}   ·   {}", current.endpoints(), file.path.display());
            h.paths.select(index)?;
            let job = Job::History(current.patch(file));
            self.history_patch(job, title)?;
        } else {
            let commit = h.commits.get(index).ok_or("Commit unavailable")?.clone();
            self.read_history_files(Details::Commit(commit), false)?;
            self.scm.history.as_mut().unwrap().graph_anchor = Some(Parent::Commit(index));
        }
        Ok(())
    }

    fn history_patch(&mut self, job: Job, title: String) -> Result<(), String> {
        self.start_git(job)?;
        self.history_rows();
        self.text_diff(title, Patch::default());
        self.scm.history_loading = true;
        set(self.ui.scm.stats, "Loading…".into());
        Ok(())
    }

    fn history_result(&mut self, data: Data) -> Option<Read> {
        match data {
            Data::Blob(text) => self.history_text_ready(text),
            Data::Refs(refs) => return self.history_refs_ready(refs),
            Data::Patch(patch) => {
                if std::mem::take(&mut self.scm.history_loading) {
                    self.scm.patch = patch;
                    self.patch_page();
                    self.status("Commit diff · Esc to close");
                }
            }
            Data::Log(mut rows, older) => {
                if let Some(h) = &mut self.scm.history
                    && !h.head.is_empty()
                {
                    h.commits.append(&mut rows);
                    h.older = older;
                    h.loading_page = false;
                    h.page_failed = false;
                }
            }
            Data::Files(files) => {
                if self.complete_graph_review(&files) {
                    return None;
                }
                if let Some(h) = &mut self.scm.history
                    && h.current.is_some()
                {
                    h.files = files;
                    h.paths.reset(&h.files, self.scm.history_tree);
                    if let Some(Details::Pair(pair)) = &h.current
                        && let Some(repo) = &self.scm.status
                    {
                        self.scm.comparison.pin(&repo.root, &pair.base);
                        if h.files.is_empty() && self.panel == "scm" {
                            set(
                                self.ui.status,
                                format!(
                                    "{:.8} → {:.8} · No file changes",
                                    pair.base.oid, pair.target.oid
                                ),
                            );
                        }
                    }
                    if std::mem::take(&mut h.auto_multi)
                        && !h.files.is_empty()
                        && self.panel == "scm"
                    {
                        let review = h
                            .current
                            .as_ref()
                            .unwrap()
                            .review(h.paths.ordered_files(&h.files));
                        self.start_multi(review);
                    }
                }
            }
        }
        None
    }

    fn changes_view(&mut self) {
        self.hide_overview();
        self.hide_artifacts();
        self.scm.history = None;
        set(self.ui.scm.comparison, Default::default());
        set(self.ui.scm.history, false);
        set(self.ui.scm.history_page, None);
        set(self.ui.scm.history_position, 0.);
        set(self.ui.scm.history_notice, String::new());
        set(self.ui.scm.history_graph, vec![]);
        set(self.ui.scm.history_branch_menus, vec![]);
        set(self.ui.scm.history_rows, vec![]);
    }

    pub(super) fn git_writing(&self) -> bool {
        self.scm.mutating
    }

    pub(super) fn git_choices(&mut self) -> bool {
        let mode = self.ui.palette.get_untracked();
        if !mode.starts_with("git") {
            return false;
        }
        if matches!(
            mode.as_str(),
            "gitReturnBranch" | "gitIntegrationCheck" | "gitSyncCheck"
        ) {
            set(
                self.ui.choices,
                vec![Item {
                    label: if mode == "gitSyncCheck" {
                        "Checking the local branch and upstream…"
                    } else if mode == "gitIntegrationCheck" {
                        "Checking files and index…"
                    } else {
                        "Checking the previous branch…"
                    }
                    .into(),
                    detail: "Esc to cancel".into(),
                    action: Action::GitRefNotice,
                    icon: "git".into(),
                    depth: 0,
                    active: false,
                }],
            );
            return true;
        }
        if self.stash_menu_choices(&mode)
            || self.stash_choices(&mode)
            || self.remote_choices(&mode)
            || self.fetch_result_choices(&mode)
            || self.remote_edit_choices(&mode)
            || self.ref_edit_choices(&mode)
        {
            return true;
        }
        if mode == "gitRepositories" {
            self.repository_choices();
            return true;
        }
        if mode == "gitHistoryRefs" {
            self.history_ref_choices();
            return true;
        }
        if mode == "gitCompareCommits" {
            self.compare_choices();
            return true;
        }
        let filter = self.ui.filter.get_untracked();
        let query = filter.to_lowercase();
        let id = self.scm.id;
        let item = |label: String, detail: String, request: Request| Item {
            label,
            detail,
            icon: "git".into(),
            depth: 0,
            active: false,
            action: Action::Scm(Git::Select(id, request)),
        };
        let mut rows = Vec::new();
        if mode == "gitCreate" {
            if !filter.is_empty() {
                rows.push(item(
                    filter.clone(),
                    "Create and switch".into(),
                    Request::Create(filter),
                ));
            }
        } else if let Some(status) = &self.scm.status {
            for b in &self.scm.branches {
                if !b.name.to_lowercase().contains(&query) {
                    continue;
                }
                let current = !b.remote && b.name == status.branch;
                let (detail, request) = if mode == "gitDelete" {
                    if current || b.remote {
                        continue;
                    }
                    ("Merged into HEAD".into(), Request::Delete(b.clone()))
                } else {
                    let source = if current {
                        "Current"
                    } else if b.remote {
                        "Remote"
                    } else {
                        "Local"
                    };
                    let detail = if b.upstream.is_empty() {
                        format!("{source} · {:.8}", b.oid)
                    } else {
                        format!("{source} · {}", b.upstream)
                    };
                    (detail, Request::Switch(b.clone()))
                };
                rows.push(item(b.name.clone(), detail, request));
                if rows.len() == 250 {
                    break;
                }
            }
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        true
    }

    fn git_picker(&mut self, mode: &str) -> Result<(), String> {
        self.repository()?;
        if self.scm.busy {
            return Err("Git is busy".into());
        }
        self.scm.branches.clear();
        if mode != "gitCreate" {
            self.start_git(Job::List(mode == "gitDelete"))?;
        }
        set(self.ui.palette, mode.to_owned());
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.git_choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    fn plan_git(&mut self, request: Request) -> Result<(), String> {
        let repo = self.repository()?;
        self.start_git(Job::Prepare(
            request,
            repo.branch.clone(),
            repo.head.clone(),
        ))
    }

    fn return_branch(&mut self) -> Result<(), String> {
        let repo = self.repository()?;
        if !repo.branch.starts_with("Detached · ") {
            return Err("HEAD is already on a branch".into());
        }
        self.git_preflight(&repo.root)?;
        self.start_git(Job::PrepareReturn {
            branch: repo.branch.clone(),
            head: repo.head.clone(),
            previous: self.scm.previous_branches.get(&repo.root).cloned(),
        })?;
        self.choice = 0;
        set(self.ui.filter, String::new());
        set(self.ui.palette, "gitReturnBranch".into());
        self.git_choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(in crate::app) fn dismiss_return_branch(&mut self) {
        if self.ui.palette.get_untracked() == "gitReturnBranch" {
            set(self.ui.filter, String::new());
            set(self.ui.palette, String::new());
            set(self.ui.choices, vec![]);
            if self.focus == Focus::Palette {
                self.focus(if self.diff_open() {
                    Focus::Diff
                } else {
                    Focus::Code
                });
            }
        }
    }

    fn confirm_git(&mut self, plan: Plan) -> Result<(), String> {
        if !self.ui.palette.get_untracked().is_empty() || self.quit {
            return Err("Git operation cancelled".into());
        }
        let root = &self.repository()?.root;
        if plan.writing() {
            self.git_preflight(root)?;
        }
        let body = plan.describe(root);
        let title = plan.title();
        self.review(
            Review::Git {
                root: root.clone(),
                plan,
            },
            title,
            body,
        );
        Ok(())
    }

    fn remote_edit_applied(&mut self, root: &Path, change: &git::RemoteEdit) {
        let (old, new) = match change {
            git::RemoteEdit::Add { .. } => return,
            git::RemoteEdit::Rename { source, name } => (&source.name, Some(name.as_str())),
            git::RemoteEdit::Remove(source) => (&source.name, None),
        };
        history_filter::remote_changed(&mut self.scm.filter, old, new);
        set(
            self.ui.scm.history_filter,
            history_filter::label(&self.scm.filter),
        );
        if let Some(tree) = self.scm.refs.trees.get_mut(root) {
            tree.remote_changed(old, new);
        }
        self.scm.branches.clear();
    }
    pub(super) fn apply_git(&mut self, root: PathBuf, plan: Plan) -> Result<(), String> {
        if self.repository()?.root != root {
            return Err("Repository changed".into());
        }
        if plan.writing() {
            self.git_preflight(&root)?;
        }
        self.start_git(Job::Apply(plan))
    }
    pub(super) fn diff_open(&self) -> bool {
        self.standalone_snapshot_open()
            || self.merge_open()
            || self.scm.text_mode
            || self.scm.selected.is_some()
    }

    fn clear_multi(&mut self) {
        self.scm.multi = None;
        set(self.ui.scm.multi, false);
        set(self.ui.scm.sections, vec![]);
    }

    fn start_multi(&mut self, review: MultiDiff) {
        self.text_diff(review.title(), Patch::default());
        self.scm.multi = Some(review);
        set(self.ui.scm.multi, true);
        self.render_multi(true);
        self.status("File changes · Alt+PageUp / PageDown to navigate · Esc to close");
    }

    fn multi_mut(&mut self) -> Result<&mut MultiDiff, String> {
        self.scm
            .multi
            .as_mut()
            .ok_or_else(|| "Open a multi-file diff first".into())
    }

    fn render_multi(&mut self, reveal: bool) {
        let Some(review) = &mut self.scm.multi else {
            return;
        };
        let ui = self.ui.scm;
        set(ui.stats, review.position());
        set(ui.file_range, review.range());
        set(ui.can_open, review.change().is_some_and(|c| c.kind != 'D'));
        let sections = review.sections();
        let scroll = ui
            .section_node
            .get_untracked()
            .filter(|_| reveal)
            .map(|node| {
                let mut y = 0.;
                for section in sections.iter().take_while(|s| !s.active) {
                    y += 34.;
                    for line in &section.lines {
                        y += if line.hunk.is_some() { 32. } else { 22. };
                    }
                }
                glory::render::Action::ScrollTo { node, x: 0., y }
            });
        set(ui.sections, sections);
        if let Some(action) = scroll {
            let _ = self.scope.action(action);
        }
        // Only one read in flight, independent of the mutation queue. A late
        // response must match both this worker and an expanded section.
        if self.scm.section_read.is_none()
            && let Some(status) = &self.scm.status
            && let Some((id, job)) = review.next_read()
        {
            let root = status.root.clone();
            let bus = self.bus.clone();
            self.scm.section_read = Some(id);
            thread::spawn(move || bus.post(Message::Scm(git::run_at(id, &root, job))));
        }
    }

    pub(super) fn text_diff(&mut self, title: String, patch: Patch) {
        self.clear_local_preview();
        self.clear_stash_preview();
        self.drop_merge();
        self.clear_multi();
        self.batch.showing = false;
        self.scm.history_loading = false;
        self.scm.selected = None;
        self.scm.text_mode = true;
        self.scm.patch = patch;
        self.scm.page = 0;
        set(self.ui.scm.title, title);
        set(self.ui.scm.can_open, false);
        self.patch_page();
        self.hide_find();
        self.hide_suggestions();
        self.layout();
        self.focus(Focus::Diff);
        self.status("Read-only comparison · Esc to close");
    }

    pub(super) fn reset_scm(&mut self) {
        self.dismiss_sync();
        set(self.ui.scm.sync_busy, false);
        self.dismiss_integration();
        set(self.ui.scm.operation, None);
        set(self.ui.scm.rebase, None);
        set(self.ui.scm.conflicts, 0);
        self.dismiss_stash();
        self.clear_stash_preview();
        self.dismiss_return_branch();
        self.reset_fetch();
        self.dismiss_remote_picker();
        self.dismiss_remote_edit();
        self.dismiss_ref_edit();
        self.drop_merge();
        self.clear_multi();
        self.scm = Scm {
            stash_token: self.scm.stash_token,
            edit_token: self.scm.edit_token,
            remote_token: self.scm.remote_token,
            remote_edit_token: self.scm.remote_edit_token,
            expansion_token: self.scm.expansion_token,
            id: self.scm.id + 1,
            epoch: self.scm.epoch.wrapping_add(1),
            tree_epoch: self.scm.tree_epoch.wrapping_add(1),
            ..Default::default()
        };
        self.repository_rows();
        set(self.ui.activity.changes, 0);
        set(self.ui.branch, String::new());
        set(self.ui.scm.message, String::new());
        set(self.ui.scm.lines, vec![]);
        set(self.ui.scm.summary, String::new());
        set(self.ui.scm.error, String::new());
        set(self.ui.scm.tracking, String::new());
        set(self.ui.scm.detached, false);
        self.changes_view();
        self.scm_rows();
    }

    pub(super) fn scm_cmd(&mut self, cmd: &str) -> Result<(), String> {
        let ui = self.ui.scm;
        match cmd {
            "gitStashMenu" => self.stash_menu()?,
            cmd if cmd.starts_with("gitStash") => self.stash_command(cmd)?,
            cmd if cmd.starts_with("gitOverview") => self.overview_command(cmd)?,
            cmd if cmd.starts_with("gitRefs") => self.artifact_command(cmd)?,
            "gitToggleTree" | "gitTree" | "gitList" | "gitCompactFolders" | "gitSortChanges"
            | "gitSortName" | "gitSortPath" | "gitSortStatus" | "gitCollapseFolders"
            | "gitExpandFolders" | "gitRevealChange" => self.tree_command(cmd)?,
            "gitRepositories" | "gitRescan" | "gitSortRepositories" | "gitFileRepository" => {
                self.repository_command(cmd)?
            }
            "gitDiffAll" | "gitDiffStaged" => {
                self.start_multi(MultiDiff::working(cmd == "gitDiffStaged"));
                self.scm_cmd("gitRefresh")?;
            }
            "gitDiffNext" | "gitDiffPrev" => {
                self.multi_mut()?
                    .navigate(if cmd == "gitDiffNext" { 1 } else { -1 }, false)?;
                self.render_multi(true);
            }
            "gitHistoryFilter" => self.open_history_filter()?,
            "gitHistoryPageOnScroll" => self.toggle_history_paging(),
            "gitPreviousCommitMessage"
            | "gitNextCommitMessage"
            | "gitClearCommitMessages"
            | "gitSaveCommitMessages" => self.commit_message_command(cmd)?,
            "gitCollapseCommits" => self.collapse_history_commits()?,
            "gitHistoryHead" => self.go_to_history_head()?,
            "gitHistoryOpen" => self.open_selected_history_file()?,
            "gitCompareCommits" | "gitClearComparison" | "gitSwapCommits" => {
                self.compare_command(cmd)?
            }
            "gitHistoryTree" | "gitHistoryList" | "gitHistoryCollapse" | "gitHistoryExpand"
            | "gitHistoryReveal" => self.history_files_command(cmd)?,
            "gitIncoming" | "gitOutgoing" | "gitIncomingDiff" | "gitOutgoingDiff"
            | "gitToggleIncoming" | "gitToggleOutgoing" => self.direction_command(cmd)?,
            "gitHistoryCurrent" | "gitHistoryAll" => {
                self.scm.filter = if cmd == "gitHistoryAll" {
                    Filter::All
                } else {
                    Filter::Current
                };
                self.scm_cmd("gitHistory")?;
            }
            "gitHistory" => {
                self.hide_overview();
                self.hide_artifacts();
                self.panel = "scm";
                self.scm.history = Some(History::default());
                set(ui.history_page, None);
                set(ui.history_position, 0.);
                set(ui.comparison, Default::default());
                set(ui.history_filter, history_filter::label(&self.scm.filter));
                set(ui.history, true);
                set(ui.history_notice, String::new());
                set(ui.history_back, false);
                set(ui.history_rows, vec![]);
                set(ui.history_title, "Loading commits…".into());
                self.layout();
                if !self.diff_open() {
                    self.focus(Focus::Code);
                }
                self.scm_cmd("gitRefresh")?;
            }
            "gitBranches" | "gitCreate" | "gitDelete" => self.git_picker(cmd)?,
            "gitReturnBranch" => self.return_branch()?,
            "gitRebaseContinue"
            | "gitRebaseSkip"
            | "gitRebaseAbort"
            | "gitMergeContinue"
            | "gitMergeAbort"
            | "gitCherryPickContinue"
            | "gitCherryPickAbort"
            | "gitContinueOperation"
            | "gitAbortOperation" => self.resume_integration(cmd)?,
            "gitResolveConflict" => self.open_next_conflict()?,
            "gitBranchFrom"
            | "gitRebase"
            | "gitMerge"
            | "gitCherryPick"
            | "gitCheckoutDetached"
            | "gitRenameBranch"
            | "gitCreateTag"
            | "gitDeleteTag" => self.ref_edit_command(cmd)?,
            "gitRemotes" | "gitFetchFrom" | "gitFetchAll" | "gitFetchPrune" | "gitFetchRef"
            | "gitPushTo" | "gitPullFrom" | "gitPublish" => self.remote_command(cmd)?,
            "gitFetchResults" => self.show_fetch_results()?,
            "gitCancelFetch" => self.stop_fetch(self.scm.id)?,
            "gitReviewPrune" => self.review_prune()?,
            "gitAddRemote" | "gitRenameRemote" | "gitRemoveRemote" => {
                self.remote_edit_command(cmd)?
            }
            "gitSync" | "gitSyncRebase" | "gitPullRebase" => self.start_sync(cmd)?,
            "gitPush" => self.plan_git(Request::Push)?,
            "gitPull" => self.plan_git(Request::Pull)?,
            "gitFetch" => self.plan_git(Request::Fetch)?,
            "scm" if self.scm.overview.preferred => self.overview_command("gitOverview")?,
            "scm" => {
                self.changes_view();
                self.panel = "scm";
                self.layout();
                if !self.diff_open() && ui.operation.get_untracked().is_none() {
                    self.focus(Focus::Commit);
                }
                self.scm_cmd("gitRefresh")?;
            }
            "gitRefresh" => {
                if self.scm.busy {
                    self.scm.refresh = true;
                } else {
                    self.start_git(Job::Refresh)?;
                }
            }
            "gitCommit" => {
                if self.repository()?.operation.is_some() {
                    return Err("Use Continue to finish the current Git operation.".into());
                }
                let message = ui.message.get_untracked();
                if message.trim().is_empty() {
                    return Err("Enter a commit message".into());
                }
                let status = self.repository()?;
                if status.staged().next().is_none() {
                    return Err("Stage a file before committing".into());
                }
                self.start_git(status.commit(message))?;
            }
            "closeDiff" => {
                self.clear_stash_preview();
                self.clear_multi();
                self.batch.showing = false;
                if self.diff_open() {
                    self.drop_merge();
                    self.scm.history_loading = false;
                    self.scm.text_mode = false;
                    self.scm.selected = None;
                    self.scm.patch = Patch::default();
                    set(ui.lines, vec![]);
                    self.layout();
                    if self.focus == Focus::Diff {
                        self.focus(if ui.overview.open.get_untracked() && self.panel == "scm" {
                            Focus::Overview
                        } else {
                            Focus::Code
                        });
                    }
                    self.status(if self.tabs.current().is_some_and(Document::dirty) {
                        "Modified"
                    } else {
                        "Ready"
                    });
                    self.render(false);
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn repository(&self) -> Result<&Status, String> {
        self.scm
            .status
            .as_ref()
            .ok_or_else(|| "No Git repository".into())
    }

    fn start_git(&mut self, job: Job) -> Result<(), String> {
        if self.scm.busy {
            return Err("Git is busy".into());
        }
        let root = if matches!(&job, Job::Refresh) {
            let Some(root) = self.scm.catalog.selected() else {
                return self.scan_repositories();
            };
            root.to_owned()
        } else {
            self.repository()?.root.clone()
        };
        self.scm.busy = true;
        set(self.ui.scm.sync_busy, true);
        set(self.ui.scm.history_page, None);
        self.scm.mutating = matches!(
            &job,
            Job::Toggle(_)
                | Job::Folder(_)
                | Job::Apply(_)
                | Job::Stash(_)
                | Job::Integrate(_)
                | Job::Sync(_)
                | Job::Fetch(..)
                | Job::Hunk(_)
                | Job::Commit { .. }
        );
        if matches!(&job,Job::Apply(plan) if plan.writing())
            || matches!(&job, Job::Integrate(_))
            || matches!(&job, Job::Sync(plan) if plan.writing())
            || matches!(&job,Job::Stash(plan) if plan.request.writing())
        {
            self.scm.writing = Some(root.clone());
        }
        if !matches!(&job, Job::Refresh | Job::Diff(_)) {
            set(self.ui.scm.error, String::new());
        }
        self.scm.id += 1;
        let (id, bus) = (self.scm.id, self.bus.clone());
        set(self.ui.scm.can_commit, false);
        set(
            self.ui.scm.summary,
            match &job {
                Job::Artifacts | Job::RefSources => "Reading branches and tags…",
                Job::StashList => "Reading stashes…",
                Job::PlanIntegration(..) => "Checking Git operation…",
                Job::PlanSync(..) => "Checking upstream…",
                Job::Sync(plan) => plan.title(),
                Job::Integrate(plan) => plan.request.title(),
                Job::StashPreview(_) => "Reading stash diff…",
                Job::PlanStash(..) => "Checking stash…",
                Job::Stash(plan) => plan.request.title(),
                Job::Section(_) => "Loading file diff…",
                Job::History(Read::Refs) => "Reading branches and tags…",
                Job::History(Read::Blob { .. }) => "Reading file at commit…",
                Job::History(Read::Log { .. } | Read::Filtered { .. } | Read::Pinned { .. }) => {
                    "Reading commits…"
                }
                Job::History(Read::Files(_) | Read::RangeFiles(_) | Read::PairFiles(_)) => {
                    "Reading commit files…"
                }
                Job::History(Read::Patch(..) | Read::RangePatch(..) | Read::PairPatch(..)) => {
                    "Reading commit diff…"
                }
                Job::List(_) => "Reading branches…",
                Job::PrepareReturn { .. } => "Checking the previous branch…",
                Job::Remotes(_) | Job::RemoteList => "Reading Git remotes…",
                Job::PlanFetch(..) => "Checking Git remotes…",
                Job::Fetch(plan, _) => plan.title(),
                Job::Prepare(..) | Job::PrepareRef { .. } => "Checking Git target…",
                Job::Apply(plan) => plan.title(),
                Job::Refresh => "Checking repository…",
                Job::Diff(_) => "Loading diff…",
                Job::Hunk(h) if h.reverse() => "Unstaging hunk…",
                Job::Hunk(_) => "Staging hunk…",
                Job::Toggle(c) if c.group == Group::Staged => "Unstaging…",
                Job::Toggle(_) => "Staging…",
                Job::Folder(plan) => plan.title(),
                Job::Commit { .. } => "Committing…",
            }
            .to_owned(),
        );
        if matches!(job, Job::Refresh) && self.ui.scm.overview.open.get_untracked() {
            self.start_overview(id);
        } else {
            if matches!(job, Job::Refresh) {
                self.scm_badge_refresh(std::slice::from_ref(&root));
            }
            thread::spawn(move || bus.post(Message::Scm(git::run_at(id, &root, job))));
        }
        Ok(())
    }

    pub(super) fn scm_action(&mut self, action: Git) -> Result<(), String> {
        let ui = self.ui.scm;
        match action {
            Git::Changes => {
                self.changes_view();
            }
            Git::HistoryEntry(id, index) => self.history_entry(id, index)?,
            Git::HistoryExpand(view, index, expand) => {
                self.expand_history_parent(view, Parent::Commit(index), expand)?
            }
            Git::RangeExpand(view, direction, expand) => {
                self.expand_history_parent(view, Parent::Range(direction), expand)?
            }
            Git::HistoryInline {
                view,
                commit,
                token,
                file,
                open,
            } => {
                self.inline_history_file(view, Parent::Commit(commit), token, file, open)?;
            }
            Git::RangeInline {
                view,
                direction,
                token,
                file,
                open,
            } => {
                self.inline_history_file(view, Parent::Range(direction), token, file, open)?;
            }
            Git::HistoryInlineMore(view, index, token) => {
                self.more_history_children(view, Parent::Commit(index), token)?
            }
            Git::RangeInlineMore(view, direction, token) => {
                self.more_history_children(view, Parent::Range(direction), token)?
            }
            Git::HistoryInlineNote(..) | Git::RangeInlineNote(..) => {}
            Git::HistoryOpen(id, index) => self.open_history_file(id, index)?,
            Git::HistoryPick(id, index, base) => self.pick_commit(id, index, &base)?,
            Git::HistoryClear(id, base) => self.clear_comparison(id, &base)?,
            Git::HistorySwap(id) => self.swap_comparison(id)?,
            Git::HistoryFolder(id, path, review) => self.history_folder(id, &path, review)?,
            Git::Divergence(id, direction) => self.open_direction(id, direction, None)?,
            Git::HistoryAll(id) => {
                let h = self
                    .scm
                    .history
                    .as_ref()
                    .filter(|h| h.view_id == id && !h.files.is_empty())
                    .ok_or("Commit file list changed")?;
                let details = h.current.as_ref().ok_or("Select a comparison first")?;
                self.start_multi(details.review(h.paths.ordered_files(&h.files)));
            }
            Git::Section(id, index) => {
                self.multi_mut()?.toggle(id, index)?;
                self.render_multi(false);
            }
            Git::SectionPage(id, index, direction) => {
                self.multi_mut()?.page(id, index, direction)?;
                self.render_multi(true);
            }
            Git::FileWindow(delta) => {
                self.multi_mut()?.navigate(delta, true)?;
                self.render_multi(true);
            }
            Git::Collapse => {
                self.multi_mut()?.collapse();
                self.render_multi(true);
            }
            Git::HistoryBack => {
                if let Some(h) = &mut self.scm.history {
                    h.view_id = self.scm.id * 2 + 1;
                    h.current = None;
                    h.auto_multi = false;
                    h.opening = None;
                    h.files.clear();
                    h.paths = Default::default();
                    let anchor = h.graph_anchor.take();
                    self.history_rows();
                    if let Some(parent) = anchor {
                        self.scroll_to_parent(parent);
                    }
                }
            }
            Git::HistoryMore(id) => {
                if let Some(h) = &mut self.scm.history
                    && id == h.view_id
                {
                    if h.current.is_some() {
                        h.paths.extend();
                        self.history_rows();
                    } else {
                        self.load_older_history()?;
                    }
                }
            }
            Git::Select(id, request) => {
                set(self.ui.palette, String::new());
                if self.focus == Focus::Palette {
                    self.focus(Focus::Code);
                }
                if id != self.scm.id {
                    return Err("The branch list changed. Please reopen it.".into());
                }
                self.plan_git(request)?;
            }
            Git::Message(value) => {
                set(ui.message, value);
                self.commit_state();
            }
            Git::Toggle(c) => {
                self.check_change(&c)?;
                if c.kind == 'U' {
                    let path = self.repository()?.root.join(&c.path);
                    if self.merge_open()
                        || self
                            .tabs
                            .docs
                            .iter()
                            .any(|d| d.path.as_ref() == Some(&path) && d.dirty())
                    {
                        return Err("Finish the merge and save the file before staging".into());
                    }
                }
                self.start_git(Job::Toggle(c))?;
            }
            Git::Hunk(id, line) => {
                let job = if let Some(review) = &mut self.scm.multi {
                    let job = review.hunk(id, line)?;
                    self.render_multi(false);
                    job
                } else {
                    let change = self.scm.selected.as_ref().ok_or("This diff was closed")?;
                    self.check_change(change)?;
                    self.scm.patch.hunk_job(id, line)?
                };
                self.start_git(job)?;
            }
            Git::Compare(c) => {
                self.check_change(&c)?;
                if c.kind == 'U' {
                    return self.begin_merge(c.path);
                }
                self.start_git(Job::Diff(c.clone()))?;
                self.clear_stash_preview();
                self.drop_merge();
                self.clear_multi();
                let mut title = format!("{}   ·   {}", c.group.title(), c.path.display());
                if ui.overview.open.get_untracked()
                    && let Some(repo) = self
                        .scm
                        .catalog
                        .rows(&self.root, "", false)
                        .into_iter()
                        .find(|r| r.selected)
                {
                    title = format!("{}   ·   {title}", repo.label);
                }
                set(ui.title, title);
                set(ui.lines, vec![]);
                set(ui.stats, "Loading…".into());
                set(ui.page, String::new());
                self.scm.page = 0;
                self.scm.patch = Patch::default();
                self.scm.text_mode = false;
                self.batch.showing = false;
                set(ui.can_open, c.kind != 'D');
                self.scm.selected = Some(c);
                self.hide_find();
                self.hide_suggestions();
                self.layout();
                self.focus(Focus::Diff);
            }
            Git::Open(c) => {
                self.check_change(&c)?;
                self.open(self.repository()?.root.join(c.path), None)?;
            }
            Git::OpenDiff => {
                if let Some(c) = self
                    .scm
                    .multi
                    .as_ref()
                    .and_then(MultiDiff::change)
                    .or(self.scm.selected.as_ref())
                    .cloned()
                {
                    self.scm_action(Git::Open(c))?;
                }
            }
            Git::Page(step) => {
                self.scm.page = self.scm.page.saturating_add_signed(step);
                self.patch_page();
            }
        }
        Ok(())
    }

    fn check_change(&self, c: &Change) -> Result<(), String> {
        self.repository()?
            .changes
            .contains(c)
            .then_some(())
            .ok_or_else(|| "Refresh Source Control".into())
    }

    pub(super) fn clear_merge_patch(&mut self) {
        self.clear_stash_preview();
        set(self.ui.scm.merge_side, None);
        self.scm.patch = Patch::default();
        self.scm.page = 0;
        set(self.ui.scm.lines, vec![]);
        set(self.ui.scm.page, String::new());
        set(self.ui.scm.stats, String::new());
        set(self.ui.scm.title, String::new());
    }

    pub(super) fn show_merge_patch(&mut self, mut patch: Patch, focus: usize) {
        if let Some(target) = patch.lines.get_mut(focus) {
            target.style = match target.style {
                "added" => "added diff-focus",
                "removed" => "removed diff-focus",
                _ => "context diff-focus",
            };
        }
        self.scm.patch = patch;
        self.scm.page = focus / PAGE;
        self.patch_page();
        if let Some(node) = self.ui.scm.patch_node.get_untracked() {
            let y = (focus % PAGE).saturating_sub(4) as f64 * 22.;
            let _ = self
                .scope
                .action(glory::render::Action::ScrollTo { node, x: 0., y });
        }
    }

    fn patch_page(&mut self) {
        let patch = &self.scm.patch;
        let pages = patch.lines.len().div_ceil(PAGE).max(1);
        self.scm.page = self.scm.page.min(pages - 1);
        let start = self.scm.page * PAGE;
        let ui = self.ui.scm;
        set(
            ui.page,
            if pages > 1 {
                format!("{} / {pages}", self.scm.page + 1)
            } else {
                String::new()
            },
        );
        set(
            ui.stats,
            format!("+{}  −{}", patch.additions, patch.removals),
        );
        set(
            ui.lines,
            patch.lines[start..].iter().take(PAGE).cloned().collect(),
        );
    }

    fn commit_state(&self) {
        let ui = self.ui.scm;
        set(
            ui.can_commit,
            !self.scm.busy
                && ui.operation.get_untracked().is_none()
                && ui.counts[0].get_untracked() > 0
                && ui.message.with_untracked(|s| !s.trim().is_empty()),
        );
    }

    // Partial fetches may have updated some refs even when another remote failed.
    // Every successful status read feeds the same history, tree and diff refresh.
    fn update_scm_status(&mut self, status: Status, job: &Job) -> (Option<Read>, Option<Change>) {
        let ui = self.ui.scm;
        let mut update_diff = None;
        let mut load_log = None;
        let detached = status.branch.starts_with("Detached · ");
        self.integration_status(&status);
        set(ui.detached, detached);
        if !detached {
            self.scm.previous_branches.remove(&status.root);
        }
        if let Job::Apply(plan) = job {
            if let Some(edit) = plan.edit() {
                if detached {
                    match edit {
                        git::RefEdit::CheckoutDetached(_) => {
                            if let Some(previous) = self.scm.status.as_ref()
                                && previous.root == status.root
                                && !previous.branch.starts_with("Detached · ")
                            {
                                self.scm
                                    .previous_branches
                                    .insert(status.root.clone(), previous.branch.clone());
                            }
                        }
                        git::RefEdit::Rename { source, name } => {
                            if let Some(old) = self.scm.previous_branches.get_mut(&status.root)
                                && *old == source.name
                            {
                                *old = name.clone();
                            }
                        }
                        _ => {}
                    }
                }
                self.ref_edit_applied(edit);
            }
            if let Some(edit) = plan.remote_edit() {
                self.remote_edit_applied(&status.root, edit);
            }
        }
        self.scm.badge.record(&status.root, status.changes.len());
        self.publish_scm_badge();
        self.overview_status(&status);
        self.scm.catalog.branch(&status.root, &status.branch);
        self.repository_rows();
        if let Some(h) = &mut self.scm.history
            && (h.head != status.head
                || matches!(
                    job,
                    Job::Apply(_) | Job::Fetch(..) | Job::Integrate(_) | Job::Sync(_)
                )
                || self.scm.status.as_ref().is_some_and(|s| {
                    s.branch != status.branch
                        || s.upstream != status.upstream
                        || s.ahead != status.ahead
                        || s.behind != status.behind
                }))
        {
            *h = History {
                view_id: self.scm.id * 2,
                head: status.head.clone(),
                requested: h.requested.take(),
                reveal_head: h.reveal_head.take(),
                ..Default::default()
            };
            load_log = Some(match &self.scm.filter {
                Filter::Selected(_) => Read::Refs,
                filter => Read::Filtered {
                    head: h.head.clone(),
                    filter: filter.clone(),
                },
            });
        }
        set(
            self.ui.branch,
            status.rebase.as_ref().map_or_else(
                || status.branch.clone(),
                |r| format!("{} · Rebase {}/{}", r.branch, r.step, r.total),
            ),
        );
        set(
            ui.tracking,
            if status.upstream.is_empty() {
                String::new()
            } else {
                format!(
                    "{}   ↑{}   ↓{}",
                    status.upstream, status.ahead, status.behind
                )
            },
        );
        if let Job::Apply(plan) = job {
            self.status(format!("Git · {} complete", plan.title()));
        }
        if let Job::Folder(plan) = job {
            self.status(format!(
                "Git · {} · {} files",
                plan.title(),
                plan.changes().len()
            ));
        }
        if let Job::Commit { message, .. } = job {
            if ui.message.get_untracked() == *message {
                set(ui.message, String::new());
            }
            self.scm
                .messages
                .entry(status.root.clone())
                .or_default()
                .submitted(message.clone(), ui.message.get_untracked());
            self.status("Committed staged changes");
        }
        if let Some(old) = &self.scm.selected {
            update_diff = status
                .changes
                .iter()
                .find(|c| c.path == old.path && c.group == old.group)
                .cloned();
            if update_diff.is_none() {
                let _ = self.scm_cmd("closeDiff");
            }
        }
        self.scm.status = Some(status);
        self.request_artifacts();
        if let Some(review) = &mut self.scm.multi
            && review.live()
        {
            if review.reload(self.scm.status.as_ref().unwrap()) {
                self.render_multi(true);
            } else {
                let title = review.title();
                let _ = self.scm_cmd("closeDiff");
                self.status(format!("{title} · No changes"));
            }
        }
        self.reset_quick_diff();
        self.scm_rows();
        self.finish_reveal_change();
        (load_log, update_diff)
    }

    pub(super) fn scm_event(&mut self, event: git::Event) {
        if matches!(event.job, Job::Section(_)) {
            if self.scm.section_read == Some(event.id) {
                self.scm.section_read = None;
                if let Some(review) = &mut self.scm.multi {
                    review.finish(
                        event.id,
                        event.result.and_then(|outcome| match outcome {
                            Outcome::Diff(patch) => Ok(patch),
                            _ => Err("Unexpected Git result".into()),
                        }),
                    );
                    self.render_multi(false);
                }
            }
            return;
        }
        if event.id != self.scm.id {
            return;
        }
        self.scm.mutating = false;
        if let Some(root) = self.scm.writing.take() {
            self.git_reloaded(&root);
        }
        self.scm.busy = false;
        set(self.ui.scm.sync_busy, false);
        let ui = self.ui.scm;
        let mut update_diff = None;
        let mut load_log = None;
        let cancelled_switch = self.scm.refs.switch.take().is_some_and(|(ticket, epoch)| {
            ticket == event.id
                && (self.panel != "scm"
                    || !ui.artifacts.open.get_untracked()
                    || epoch != ui.artifacts.epoch.get_untracked())
        });
        let cancelled_remote = self.cancelled_remote_job(&event.job, event.id);
        let cancelled_management = self.cancelled_remote_edit(&event.job, event.id);
        let cancelled_edit = self.cancelled_ref_edit(&event.job, event.id);
        let cancelled_integration = self.cancelled_integration(&event.job);
        let cancelled_sync = self.cancelled_sync(&event.job);
        let cancelled_stash = (matches!(&event.job, Job::PlanStash(..) | Job::StashPreview(_))
            || matches!(&event.job, Job::StashList) && event.result.is_err())
            && !self.finish_stash_picker(&event.job);
        let mut cancelled_return = false;
        if let Job::PrepareReturn { branch, head, .. } = &event.job {
            cancelled_return = self.ui.palette.get_untracked() != "gitReturnBranch"
                || self
                    .scm
                    .status
                    .as_ref()
                    .is_none_or(|s| &s.branch != branch || &s.head != head);
            self.dismiss_return_branch();
        }
        match event.result {
            _ if cancelled_remote
                || cancelled_sync
                || cancelled_integration
                || cancelled_edit
                || cancelled_management
                || cancelled_return
                || cancelled_stash => {}
            Ok(Outcome::SyncPlan(plan)) => self.scm.sync_pending = Some(plan),
            Ok(Outcome::Synced(progress)) => {
                if progress.status.operation.is_some() {
                    self.changes_view();
                    self.panel = "scm";
                    self.layout();
                }
                (load_log, update_diff) = self.update_scm_status(progress.status, &event.job);
                if let Some(error) = progress.warning {
                    set(ui.error, error.clone());
                    self.status(error);
                } else {
                    self.status(format!("Git · {}", progress.message));
                    self.scm.sync_pending = progress.next;
                }
            }
            Ok(Outcome::IntegrationPlan(plan)) => {
                if let Err(error) = self.confirm_integration(plan) {
                    set(ui.error, error.clone());
                    self.status(error);
                }
            }
            Ok(Outcome::Integrated(status, warning)) => {
                if status.operation.is_some() {
                    self.changes_view();
                    self.panel = "scm";
                    self.layout();
                }
                (load_log, update_diff) = self.update_scm_status(status, &event.job);
                if let Job::Integrate(plan) = &event.job {
                    self.integration_finished(&plan.request, warning);
                }
            }
            Ok(Outcome::Stashes(entries)) => {
                self.stashes_ready(entries);
                if self.scm.busy {
                    return;
                }
            }
            Ok(Outcome::StashPreview(patch)) => {
                if let Job::StashPreview(entry) = event.job {
                    self.show_stash_preview(entry, patch);
                }
            }
            Ok(Outcome::StashPlan(plan)) => {
                if let Err(error) = self.confirm_stash(plan) {
                    self.status(error.clone());
                    set(ui.error, error);
                }
            }
            Ok(Outcome::Stashed(status, warning)) => {
                (load_log, update_diff) = self.update_scm_status(status, &event.job);
                if let Job::Stash(plan) = &event.job {
                    self.stash_finished(&plan.request, warning);
                }
            }
            Ok(Outcome::RefSources(refs)) => self.ref_sources_ready(refs),
            Ok(Outcome::Remotes(remotes)) => self.remotes_ready(remotes),
            Ok(Outcome::RemoteList(remotes)) => self.remote_list_ready(remotes),
            Ok(Outcome::FetchPlan(plan)) => {
                if let Err(error) = self.confirm_fetch(plan, false) {
                    self.status(error.clone());
                    set(ui.error, error);
                }
            }
            Ok(Outcome::Artifacts(catalog)) => self.artifacts_ready(catalog),
            Ok(Outcome::History(data)) => load_log = self.history_result(data),
            Ok(Outcome::Graph(data, tracking)) => {
                if let Job::History(Read::Pinned { head, reference }) = &event.job {
                    self.artifact_history(event.id, head, reference, data);
                } else {
                    load_log = self.history_result(data);
                }
                if let Some(h) = &mut self.scm.history
                    && !h.head.is_empty()
                {
                    h.tracking = Some(tracking);
                }
            }
            Ok(Outcome::Choices(branches)) => {
                self.scm.branches = branches;
                self.git_choices();
            }
            Ok(Outcome::Ready(_)) if cancelled_switch => self.status("Switch cancelled"),
            Ok(Outcome::Ready(_))
                if matches!(&event.job, Job::PrepareRef {view, ..}
                if !self.history_branch_visible(*view)) =>
            {
                self.status("History changed · Git operation cancelled")
            }
            Ok(Outcome::Ready(plan)) => match self.confirm_git(plan) {
                Ok(()) if self.scm.busy => return,
                Err(error) => {
                    self.status(error.clone());
                    set(ui.error, error);
                }
                _ => {}
            },
            Ok(Outcome::Fetched(status, report)) => {
                // Resolve any removed refs before deciding which history to reload.
                self.finish_fetch(report);
                (load_log, update_diff) = self.update_scm_status(status, &event.job);
            }
            Ok(Outcome::Update(status)) => {
                (load_log, update_diff) = self.update_scm_status(status, &event.job);
            }
            Ok(Outcome::Diff(patch)) => {
                if self.scm.selected.is_some() {
                    self.scm.patch = patch;
                    self.patch_page();
                    self.status("Git diff · Esc to close");
                }
            }
            Err(err) => {
                let reviewing = self.scm.multi.is_some();
                match &event.job {
                    Job::Remotes(_) => self.dismiss_remote_picker(),
                    Job::RemoteList => self.dismiss_remote_edit(),
                    Job::Fetch(plan, _) => {
                        self.fetch_failed(plan.title(), &err);
                        self.scm.refresh = true;
                    }
                    Job::PlanFetch(..) => self.dismiss_remote_picker(),
                    Job::PlanIntegration(..) => {
                        self.dismiss_ref_edit();
                        self.scm.refresh = true;
                    }
                    Job::StashList | Job::StashPreview(_) | Job::PlanStash(..) => {}
                    Job::RefSources => self.dismiss_ref_edit(),
                    Job::Artifacts => self.artifact_error(&err),
                    Job::History(Read::Log {
                        cursor: Some(_), ..
                    }) => {
                        if let Some(h) = &mut self.scm.history {
                            h.loading_page = false;
                            h.page_failed = true;
                            h.reveal_head = None;
                        }
                    }
                    Job::History(Read::Blob { .. }) => {
                        if let Some(h) = &mut self.scm.history {
                            h.opening = None;
                        }
                    }
                    Job::History(Read::Pinned { .. }) => {
                        if self.scm.refs.history == Some(event.id) {
                            self.scm.refs.history = None;
                            self.request_artifacts();
                        }
                    }
                    Job::History(Read::Patch(..) | Read::RangePatch(..) | Read::PairPatch(..)) => {
                        if self.scm.history_loading {
                            let _ = self.scm_cmd("closeDiff");
                        }
                    }
                    Job::History(Read::Refs)
                        if self
                            .scm
                            .ref_menu
                            .as_ref()
                            .is_some_and(|m| m.ticket == event.id) =>
                    {
                        self.scm.ref_menu = None;
                        if self.ui.palette.get_untracked() == "gitHistoryRefs" {
                            set(self.ui.palette, String::new());
                            self.focus(Focus::Code);
                        }
                    }
                    Job::History(Read::Files(_))
                        if self
                            .scm
                            .history
                            .as_ref()
                            .is_some_and(|h| h.review_request.is_some()) =>
                    {
                        // This read never left the graph. Keep its generation,
                        // pin and expanded file callbacks available for retry.
                        if let Some(h) = &mut self.scm.history {
                            h.review_request = None;
                        }
                    }
                    Job::History(_) => {
                        if let Some(h) = &mut self.scm.history {
                            h.view_id = self.scm.id * 2 + 1;
                            h.current = None;
                            h.auto_multi = false;
                            h.requested = None;
                            h.reveal_head = None;
                            h.files.clear();
                            h.paths = Default::default();
                        }
                    }
                    Job::Refresh => {
                        self.dismiss_stash();
                        set(ui.operation, None);
                        set(ui.rebase, None);
                        set(ui.conflicts, 0);
                        self.reset_fetch();
                        self.scm.reveal_change = None;
                        if ui.overview.open.get_untracked() {
                            self.overview_failure(&err);
                        } else {
                            self.changes_view();
                        }
                        self.scm.status = None;
                        if let Some(path) = self.scm.catalog.selected() {
                            self.scm.badge.record(path, 0);
                        }
                        self.publish_scm_badge();
                        set(ui.detached, false);
                        self.reset_quick_diff();
                        set(self.ui.branch, String::new());
                        set(ui.tracking, String::new());
                        self.scm_rows();
                        if self.scm.selected.is_some()
                            || self.scm.stash_preview.is_some()
                            || self.scm.multi.is_some()
                            || self.merge_open()
                        {
                            let _ = self.scm_cmd("closeDiff");
                        }
                    }
                    Job::Diff(_) => {
                        if self.scm.selected.is_some() {
                            let _ = self.scm_cmd("closeDiff");
                        }
                    }
                    Job::List(_) => {
                        if self.ui.palette.get_untracked().starts_with("git") {
                            set(self.ui.palette, String::new());
                            self.focus(Focus::Code);
                        }
                    }
                    _ => self.scm.refresh = true,
                }
                if !matches!(event.job, Job::Refresh) {
                    set(ui.error, err.clone());
                    self.status(err.clone());
                } else if self.panel == "scm" || reviewing {
                    self.status(err.clone());
                }
                set(
                    ui.summary,
                    if err.contains("not a git repository") {
                        "No Git repository".to_owned()
                    } else {
                        err
                    },
                );
            }
        }
        if let Some(s) = &self.scm.status {
            let detached = s.branch.starts_with("Detached · ");
            set(
                ui.summary,
                format!(
                    "{}  ·  {}",
                    if let Some(r) = &s.rebase {
                        &r.branch
                    } else if detached {
                        "Detached"
                    } else {
                        &s.branch
                    },
                    if detached && s.changes.is_empty() {
                        "Clean".to_string()
                    } else if s.changes.is_empty() {
                        "Working tree clean".to_string()
                    } else if s.changes.len() == 1 {
                        "1 change".to_string()
                    } else {
                        format!("{} changes", s.changes.len())
                    }
                ),
            );
        }
        self.commit_state();
        if let Some(read) = load_log {
            set(ui.comparison, Default::default());
            set(ui.history_notice, String::new());
            set(ui.history_rows, vec![]);
            set(ui.history_title, "Loading commits…".into());
            set(ui.history_back, false);
            let _ = self.start_git(Job::History(read));
            return;
        }
        self.history_rows();
        self.check_remote_picker();
        self.check_remote_edit();
        self.check_ref_edit();
        if self.ui.palette.get_untracked() == "gitCompareCommits" {
            self.compare_choices();
        }
        if self.finish_direction_command() {
            return;
        }
        if self.finish_history_head() {
            return;
        }
        if std::mem::take(&mut self.scm.rescan) {
            let _ = self.scan_repositories();
        } else if std::mem::take(&mut self.scm.refresh) {
            let _ = self.start_git(Job::Refresh);
        } else if let Some(c) = update_diff {
            self.scm.selected = Some(c.clone());
            let _ = self.start_git(Job::Diff(c));
        } else if std::mem::take(&mut self.scm.refs.pending) && ui.artifacts.open.get_untracked() {
            let _ = self.start_git(Job::Artifacts);
        }
        self.finish_prune_review();
        self.finish_sync_review();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_diff_mounts_navigates_and_discards_late_sections() {
        use std::{
            fs,
            process::Command,
            time::{Duration, Instant},
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut init = Command::new("git");
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
        ] {
            init.env_remove(key);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            init.creation_flags(0x08000000);
        }
        assert!(
            init.current_dir(root)
                .args(["init", "--quiet"])
                .status()
                .unwrap()
                .success()
        );
        for file in ["first.rs", "second.rs"] {
            fs::write(root.join(file), "fn main() {}\n").unwrap();
        }
        let window = WindowApp::new();
        window.renderer().set_viewport(1024, 720, 1.).unwrap();
        let mut app = create(&window, root);
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        let settle = || {
            window
                .app()
                .settle(glory::App::DEFAULT_SETTLE_PASSES)
                .unwrap()
        };
        let wait = |app: &mut App| {
            let start = Instant::now();
            while app.scm.busy || app.scm.section_read.is_some() {
                app.poll();
                settle();
                assert!(
                    start.elapsed() < Duration::from_secs(15),
                    "Git review did not settle"
                );
                thread::sleep(Duration::from_millis(5));
            }
            settle();
        };
        settle();
        app.panel = "scm";
        app.scm_cmd("gitDiffAll").unwrap();
        wait(&mut app);
        let ui = app.ui.scm;
        let files = ui.sections.get_untracked();
        assert_eq!(files.len(), 2);
        assert!(
            files
                .iter()
                .all(|s| s.lines.iter().any(|line| line.hunk.is_some()))
        );
        let (tx, rx) = mpsc::channel();
        app.scope.request(Query::Bounds(ui.section_node.get_untracked().unwrap()),move |response|{
            let _=tx.send(matches!(response,Ok(QueryValue::Bounds(r)) if r.height>60. && r.width>100.));
        }).unwrap();
        settle();
        assert_eq!(rx.try_recv(), Ok(true));
        app.scm_cmd("gitDiffNext").unwrap();
        settle();
        assert!(ui.sections.get_untracked()[1].active);
        app.scm_cmd("gitDiffPrev").unwrap();
        wait(&mut app);
        let line = files[0].lines.iter().find(|l| l.hunk.is_some()).unwrap();
        assert!(
            app.scm_action(Git::Hunk(line.hunk.unwrap().0, line.number))
                .is_err()
        );
        app.scm_action(Git::Collapse).unwrap();
        settle();
        assert!(ui.sections.get_untracked().iter().all(|s| !s.expanded));
        app.scm_action(Git::Section(files[1].view, 1)).unwrap();
        app.scm_cmd("closeDiff").unwrap();
        wait(&mut app);
        assert!(!app.diff_open());
        assert!(ui.sections.get_untracked().is_empty());
    }

    #[test]
    fn graph_and_hunk_controls_mount_and_reject_old_clicks() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(1024, 720, 1.).unwrap();
        let mut app = create(&window, root.path());
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        let settle = || {
            window
                .app()
                .settle(glory::App::DEFAULT_SETTLE_PASSES)
                .unwrap()
        };
        settle();
        app.panel = "scm";
        app.scm.text_mode = true;
        app.layout();
        let ui = app.ui.scm;
        set(ui.history, true);
        set(
            ui.history_graph,
            vec![
                git::history::GraphRow {
                    node: 0,
                    incoming: vec![],
                    outgoing: vec![0, 1],
                    parents: vec![0, 1],
                },
                git::history::GraphRow {
                    node: 1,
                    incoming: vec![0, 1],
                    outgoing: vec![0],
                    parents: vec![0],
                },
            ],
        );
        set(
            ui.history_rows,
            (0..2)
                .map(|i| Item {
                    label: format!("Commit {i}"),
                    detail: "HEAD · main".into(),
                    icon: if i == 0 { "merge" } else { "commit" }.into(),
                    depth: 0,
                    active: i == 0,
                    action: Action::Scm(Git::HistoryEntry(1, i)),
                })
                .collect(),
        );
        set(
            ui.lines,
            vec![git::Line {
                number: 4,
                text: "@@ -4,6 +4,7 @@".into(),
                style: "hunk",
                hunk: Some((5, Group::Changes)),
            }],
        );
        settle();
        assert!(app.scm_action(Git::Hunk(5, 4)).is_err());
        assert!(!app.scm.busy);
        app.scm_cmd("closeDiff").unwrap();
        settle();
    }
}
