//! Explicit remote workflow. Bind every row to the current picker revision
//! and the active worktree. Only the existing Git review may apply a plan.
use super::*;
use git::fetch::Request as FetchRequest;
use git::{Remote, RemoteOp, RemoteSpec};

#[path = "remote_picker.rs"]
mod picker;

// Keep the host and project visible together in the single-line picker.
// Filtering and final confirmation still use the full sanitized address.
pub(super) fn address_preview(url: &str, left: usize, right: usize) -> String {
    let count = url.chars().count();
    if count <= left + right + 1 {
        return url.into();
    }
    let prefix: String = url.chars().take(left).collect();
    let suffix: String = url.chars().skip(count - right).collect();
    format!("{prefix}…{suffix}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Pick {
    Remote(usize),
    Branch(String),
    Back,
    Page(usize),
    Notice,
}

struct Entry {
    label: String,
    detail: String,
    pick: Pick,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FetchMode {
    Single,
    All,
    Prune,
    Branch,
}

pub(super) struct Dialog {
    root: PathBuf,
    head: String,
    branch: String,
    upstream: String,
    op: RemoteOp,
    fetch: FetchMode,
    remotes: Vec<Remote>,
    selected: Option<usize>,
    start: usize,
    query: String,
    ticket: u64,
    rows: Vec<Pick>,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) enum Stage {
    Reading,
    Selecting,
    Preparing,
}

const STALE: &str = "Remote selection changed. Reopen Remote Actions.";
const MENU: &str = "gitRemotes";
const FETCH_ALL: &str = "gitFetchAll";
const FETCH_PRUNE: &str = "gitFetchPrune";
const FETCH_REF: &str = "gitFetchRef";
const FETCH_BRANCH: &str = "gitFetchBranch";
const OPERATIONS: [(RemoteOp, &str, &str); 4] = [
    (RemoteOp::Fetch, "gitFetchFrom", "Fetch From…"),
    (
        RemoteOp::Pull,
        "gitPullFrom",
        "Pull From (Fast-forward Only)…",
    ),
    (RemoteOp::Push, "gitPushTo", "Push To…"),
    (RemoteOp::Publish, "gitPublish", "Publish Branch…"),
];

fn remote_mode(mode: &str) -> bool {
    matches!(
        mode,
        MENU | FETCH_ALL
            | FETCH_PRUNE
            | FETCH_REF
            | FETCH_BRANCH
            | "gitPushTarget"
            | "gitPullSource"
            | "gitPublishTarget"
    ) || OPERATIONS.iter().any(|(_, name, _)| mode == *name)
}

impl Dialog {
    fn needs_branch(&self) -> bool {
        self.op != RemoteOp::Fetch || self.fetch == FetchMode::Branch
    }

    fn mode(&self) -> &'static str {
        match (self.op, self.selected) {
            (RemoteOp::Fetch, Some(_)) if self.fetch == FetchMode::Branch => FETCH_BRANCH,
            (RemoteOp::Fetch, None) if self.fetch == FetchMode::Branch => FETCH_REF,
            (RemoteOp::Fetch, _) if self.fetch == FetchMode::All => FETCH_ALL,
            (RemoteOp::Fetch, _) if self.fetch == FetchMode::Prune => FETCH_PRUNE,
            (RemoteOp::Pull, Some(_)) => "gitPullSource",
            (RemoteOp::Push, Some(_)) => "gitPushTarget",
            (RemoteOp::Publish, Some(_)) => "gitPublishTarget",
            _ => OPERATIONS.iter().find(|(op, ..)| *op == self.op).unwrap().1,
        }
    }

    fn matches(&self, status: Option<&Status>) -> bool {
        status.is_some_and(|s| {
            s.root == self.root
                && s.head == self.head
                && s.branch == self.branch
                && s.upstream == self.upstream
        })
    }

    fn request(&self, index: usize, branch: String) -> Result<RemoteSpec, String> {
        let r = self
            .remotes
            .get(index)
            .filter(|r| r.problem.is_empty())
            .ok_or(STALE)?;
        let valid_branch = if self.needs_branch() {
            super::valid_ref_name(&branch)
        } else {
            branch.is_empty()
        };
        if !valid_branch {
            return Err("Choose a valid destination".into());
        }
        let tracked_oid = r
            .branches
            .iter()
            .find(|b| b.name == branch)
            .map(|b| b.oid.clone());
        Ok(RemoteSpec {
            op: self.op,
            remote: r.name.clone(),
            url: r.url.clone(),
            branch,
            tracked_oid,
        })
    }

    fn pending(&self, job: &Job, stage: Stage, ticket: u64) -> bool {
        if self.ticket != ticket {
            return false;
        }
        match job {
            Job::Remotes(op) => {
                stage == Stage::Reading && *op == self.op && self.fetch != FetchMode::All
            }
            Job::Prepare(Request::Remote(spec), branch, head) => {
                stage == Stage::Preparing
                    && self.fetch == FetchMode::Single
                    && spec.op == self.op
                    && branch == &self.branch
                    && head == &self.head
            }
            Job::PlanFetch(request, branch, head) => {
                stage == Stage::Preparing
                    && self.op == RemoteOp::Fetch
                    && branch == &self.branch
                    && head == &self.head
                    && match request {
                        FetchRequest::All => self.fetch == FetchMode::All,
                        FetchRequest::Prune(spec) => {
                            self.fetch == FetchMode::Prune && spec.op == RemoteOp::Fetch
                        }
                        FetchRequest::Branch(spec) => {
                            self.fetch == FetchMode::Branch
                                && spec.op == RemoteOp::Fetch
                                && self.selected.is_some_and(|index| {
                                    self.request(index, spec.branch.clone())
                                        .is_ok_and(|selected| &selected == spec)
                                })
                        }
                    }
            }
            _ => false,
        }
    }
}

fn row(label: String, detail: String, action: Action) -> Item {
    Item {
        label,
        detail,
        action,
        icon: "git".into(),
        depth: 0,
        active: false,
    }
}

fn menu(status: &Status, query: &str) -> Vec<Item> {
    let filter = query.to_lowercase();
    let sync = !status.upstream.is_empty()
        && status.head != "(initial)"
        && !status.branch.starts_with("Detached · ")
        && status.operation.is_none();
    let matches = |label: &str, detail: &str| {
        let search = format!("{label} {detail}").to_lowercase();
        filter.split_whitespace().all(|q| search.contains(q))
    };
    OPERATIONS
        .into_iter()
        .filter_map(|(op, cmd, label)| {
            let tracked = !status.upstream.is_empty();
            let disabled = if op != RemoteOp::Fetch
                && (status.branch.starts_with("Detached · ") || status.head == "(initial)")
            {
                Some("Choose a local branch with a commit")
            } else if op == RemoteOp::Publish && tracked {
                Some("This branch already tracks an upstream")
            } else {
                None
            };
            let detail = disabled.unwrap_or(match op {
                RemoteOp::Fetch => "Update remote-tracking branches",
                RemoteOp::Push => "Push once and keep current tracking",
                RemoteOp::Publish => "Push and set upstream",
                RemoteOp::Pull => "Keep current upstream",
            });
            let context = if tracked {
                format!("{} → {}", status.branch, status.upstream)
            } else {
                status.branch.clone()
            };
            let detail = format!("{context} · {detail}");
            matches(label, &detail).then(|| {
                row(
                    label.into(),
                    detail,
                    if disabled.is_some() {
                        Action::GitRemoteNotice
                    } else {
                        Action::Cmd(cmd.into())
                    },
                )
            })
        })
        .chain(
            [
                (
                    "gitAddRemote",
                    "Add Remote…",
                    "Connect a repository by URL or path",
                ),
                (
                    "gitRenameRemote",
                    "Rename Remote…",
                    "Rename a local remote and its tracking branches",
                ),
                (
                    "gitRemoveRemote",
                    "Remove Remote…",
                    "Remove local tracking without deleting the server repository",
                ),
                (
                    FETCH_ALL,
                    "Fetch All…",
                    "Update all eligible remotes in this repository",
                ),
                (
                    FETCH_PRUNE,
                    "Fetch and Prune…",
                    "Fetch one remote, then review stale tracking branches",
                ),
                (
                    FETCH_REF,
                    "Fetch Branch…",
                    "Update a single remote-tracking branch",
                ),
            ]
            .into_iter()
            .chain(
                [
                    (
                        "gitPullRebase",
                        "Pull with Rebase…",
                        "Rebase locally on the upstream",
                    ),
                    ("gitSync", "Sync…", "Pull, then review the push"),
                    (
                        "gitSyncRebase",
                        "Sync with Rebase…",
                        "Rebase, then review the push",
                    ),
                ]
                .into_iter()
                .filter(|_| sync),
            )
            .filter_map(|(cmd, label, detail)| {
                matches(label, detail)
                    .then(|| row(label.into(), detail.into(), Action::Cmd(cmd.into())))
            }),
        )
        .collect()
}

impl App {
    pub(super) fn remote_command(&mut self, cmd: &str) -> Result<(), String> {
        let s = self.repository()?;
        if self.scm.busy {
            return Err("Git is busy".into());
        }
        if cmd == MENU {
            self.scm.remote = None;
        } else {
            let (op, fetch) = match cmd {
                FETCH_ALL => (RemoteOp::Fetch, FetchMode::All),
                FETCH_PRUNE => (RemoteOp::Fetch, FetchMode::Prune),
                FETCH_REF => (RemoteOp::Fetch, FetchMode::Branch),
                _ => (
                    OPERATIONS
                        .iter()
                        .find(|(_, name, _)| *name == cmd)
                        .ok_or("Unknown remote operation")?
                        .0,
                    FetchMode::Single,
                ),
            };
            if op != RemoteOp::Fetch {
                if s.head == "(initial)" {
                    return Err("Create the first commit before pushing or pulling.".into());
                }
                if s.branch.starts_with("Detached · ") {
                    return Err("Switch to a local branch before pushing or pulling.".into());
                }
            }
            if op == RemoteOp::Publish && !s.upstream.is_empty() {
                return Err(format!(
                    "{} already tracks {}. Use Push To for a different destination.",
                    s.branch, s.upstream
                ));
            }
            let mut dialog = Dialog {
                root: s.root.clone(),
                head: s.head.clone(),
                branch: s.branch.clone(),
                upstream: s.upstream.clone(),
                op,
                fetch,
                remotes: vec![],
                selected: None,
                start: 0,
                query: String::new(),
                ticket: 0,
                rows: vec![],
            };
            let stage = if fetch == FetchMode::All {
                self.start_git(Job::PlanFetch(
                    FetchRequest::All,
                    dialog.branch.clone(),
                    dialog.head.clone(),
                ))?;
                Stage::Preparing
            } else {
                self.start_git(Job::Remotes(op))?;
                Stage::Reading
            };
            dialog.ticket = self.scm.id;
            self.scm.remote = Some((dialog, stage));
        }
        self.open_remote_step(cmd);
        Ok(())
    }

    fn open_remote_step(&mut self, mode: &str) {
        self.choice = 0;
        set(self.ui.filter, String::new());
        set(self.ui.palette, mode.to_owned());
        self.remote_choices(mode);
        self.focus(Focus::Palette);
    }

    pub(in crate::app) fn dismiss_remote_picker(&mut self) {
        self.scm.remote = None;
        if remote_mode(&self.ui.palette.get_untracked()) {
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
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

    pub(super) fn check_remote_picker(&mut self) {
        if let Some((d, _)) = &self.scm.remote
            && (!d.matches(self.scm.status.as_ref()) || self.ui.palette.get_untracked() != d.mode())
        {
            self.dismiss_remote_picker();
        }
    }

    // Escape during either asynchronous read revokes that ticket. A late
    // plan may not open a review, even if no other palette has opened yet.
    pub(super) fn cancelled_remote_job(&mut self, job: &Job, ticket: u64) -> bool {
        let preparing = match job {
            Job::Remotes(_) => false,
            Job::Prepare(Request::Remote(_), ..) | Job::PlanFetch(..) => true,
            _ => return false,
        };
        let valid = self.scm.remote.as_ref().is_some_and(|(d, current)| {
            d.pending(job, *current, ticket)
                && d.matches(self.scm.status.as_ref())
                && self.ui.palette.get_untracked() == d.mode()
        });
        if preparing && valid {
            self.dismiss_remote_picker();
        }
        !valid
    }

    pub(super) fn remotes_ready(&mut self, remotes: Vec<Remote>) {
        let Some((d, stage)) = &mut self.scm.remote else {
            return;
        };
        d.remotes = remotes;
        *stage = Stage::Selecting;
        let mode = d.mode();
        self.remote_choices(mode);
    }

    pub(super) fn remote_choices(&mut self, mode: &str) -> bool {
        if !remote_mode(mode) {
            return false;
        }
        let filter = self.ui.filter.get_untracked();
        let note = |text: &str| row(text.into(), "Esc to cancel".into(), Action::GitRemoteNotice);
        let mut rows = if mode == MENU {
            self.scm
                .status
                .as_ref()
                .map(|s| menu(s, &filter))
                .unwrap_or_default()
        } else if let Some((d, stage)) = &mut self.scm.remote
            && mode == d.mode()
            && d.matches(self.scm.status.as_ref())
        {
            let changed = d.query != filter;
            if changed {
                d.query = filter;
                d.start = 0;
                self.choice = 0;
            }
            match stage {
                Stage::Reading => vec![note("Reading local Git configuration…")],
                Stage::Preparing => vec![note(match d.fetch {
                    FetchMode::All => "Checking configured remotes…",
                    FetchMode::Prune => "Checking the remote before fetching…",
                    FetchMode::Branch => "Checking the selected remote branch…",
                    FetchMode::Single => "Checking the selected Git target…",
                })],
                Stage::Selecting if d.remotes.is_empty() => vec![note("No configured Git remotes")],
                Stage::Selecting => {
                    let entries = picker::rows(d);
                    // Highlight changes can rerender the same slice. Invalidate
                    // callbacks only when the selection or search has changed.
                    if changed || !entries.iter().map(|e| &e.pick).eq(d.rows.iter()) {
                        self.scm.remote_token = self.scm.remote_token.wrapping_add(1);
                        d.rows = entries.iter().map(|e| e.pick.clone()).collect();
                    }
                    entries
                        .into_iter()
                        .enumerate()
                        .map(|(i, e)| {
                            let action = if e.pick == Pick::Notice {
                                Action::GitRemoteNotice
                            } else {
                                Action::GitRemote(self.scm.remote_token, i)
                            };
                            row(e.label, e.detail, action)
                        })
                        .collect()
                }
            }
        } else {
            vec![note(STALE)]
        };
        if rows.is_empty() {
            rows.push(note("No matching results"));
        }
        self.choice = self.choice.min(rows.len() - 1);
        rows[self.choice].active = rows[self.choice].action != Action::GitRemoteNotice;
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn choose_remote(&mut self, token: u64, index: usize) -> Result<(), String> {
        let Some((d, Stage::Selecting)) = self.scm.remote.as_mut() else {
            return Err(STALE.into());
        };
        if self.scm.remote_token != token
            || self.ui.palette.get_untracked() != d.mode()
            || !d.matches(self.scm.status.as_ref())
            || d.query != self.ui.filter.get_untracked()
            || !self.ui.choices.with_untracked(|items| {
                items
                    .get(index)
                    .is_some_and(|i| i.action == Action::GitRemote(token, index))
            })
        {
            return Err(STALE.into());
        }
        let request = match d.rows.get(index).cloned().ok_or(STALE)? {
            Pick::Remote(i) if d.selected.is_none() => {
                if !d.needs_branch() {
                    d.request(i, String::new())?
                } else {
                    if !d.remotes.get(i).is_some_and(|r| r.problem.is_empty()) {
                        return Err(STALE.into());
                    }
                    d.selected = Some(i);
                    d.start = 0;
                    let mode = d.mode();
                    self.open_remote_step(mode);
                    return Ok(());
                }
            }
            Pick::Back => {
                d.selected = None;
                d.start = 0;
                let mode = d.mode();
                self.open_remote_step(mode);
                return Ok(());
            }
            Pick::Page(start) => {
                d.start = start;
                self.choice = 0;
                let mode = d.mode();
                self.remote_choices(mode);
                return Ok(());
            }
            Pick::Branch(name) => d.request(d.selected.ok_or(STALE)?, name)?,
            _ => return Err(STALE.into()),
        };
        if self.files.busy && d.op == RemoteOp::Pull {
            return Err("Wait for the file operation to finish".into());
        }
        match d.fetch {
            FetchMode::Prune | FetchMode::Branch => {
                let job = Job::PlanFetch(
                    if d.fetch == FetchMode::Branch {
                        FetchRequest::Branch(request)
                    } else {
                        FetchRequest::Prune(request)
                    },
                    d.branch.clone(),
                    d.head.clone(),
                );
                self.start_git(job)?;
            }
            FetchMode::Single => self.plan_git(Request::Remote(request))?,
            FetchMode::All => return Err(STALE.into()),
        }
        let (d, stage) = self.scm.remote.as_mut().ok_or(STALE)?;
        d.ticket = self.scm.id;
        *stage = Stage::Preparing;
        let mode = d.mode();
        self.remote_choices(mode);
        Ok(())
    }
}
