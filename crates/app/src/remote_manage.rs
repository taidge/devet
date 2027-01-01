//! Manage local remote configuration through a cancellable read and review.
use super::*;
use git::{RemoteEdit, RemoteInfo};
use remote_sync::Stage;

const STALE: &str = "Remote selection changed. Reopen Remote Actions.";
const PAGE: usize = 50;

enum Step {
    Add,
    Url(String),
    Rename,
    Name(usize),
    Remove,
}

impl Step {
    fn mode(&self) -> &'static str {
        match self {
            Self::Add => "gitAddRemote",
            Self::Url(_) => "gitAddRemoteUrl",
            Self::Rename => "gitRenameRemote",
            Self::Name(_) => "gitRenameRemoteName",
            Self::Remove => "gitRemoveRemote",
        }
    }
}

fn is_edit(mode: &str) -> bool {
    matches!(
        mode,
        "gitAddRemote"
            | "gitAddRemoteUrl"
            | "gitRenameRemote"
            | "gitRenameRemoteName"
            | "gitRemoveRemote"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Notice,
    Submit,
    Remote(usize),
    Page(usize),
}

pub(super) struct Dialog {
    root: PathBuf,
    branch: String,
    head: String,
    upstream: String,
    ticket: u64,
    stage: Stage,
    step: Step,
    list: Vec<RemoteInfo>,
    start: usize,
    query: String,
    rows: Vec<Pick>,
}

fn row(label: impl Into<String>, detail: impl Into<String>, pick: Pick) -> (Item, Pick) {
    (
        Item {
            label: label.into(),
            detail: detail.into(),
            icon: "git".into(),
            action: Action::GitRemoteNotice,
            depth: 0,
            active: false,
        },
        pick,
    )
}

fn notice(label: &str) -> (Item, Pick) {
    row(label, "Esc to cancel", Pick::Notice)
}

fn remote_rows(list: &[RemoteInfo], query: &str, start: usize) -> Vec<(Item, Pick)> {
    if list.is_empty() {
        return vec![notice("No configured Git remotes")];
    }
    let filter = query.trim().to_lowercase();
    let mut matches = Vec::new();
    for (index, r) in list.iter().enumerate() {
        let separate = !r.push_url.is_empty() && r.push_url != r.url;
        let detail = if !r.problem.is_empty() {
            r.problem.clone()
        } else {
            let count = r.upstreams.len();
            let plural = if count == 1 { "" } else { "s" };
            let address = if separate {
                format!(
                    "{} · split URLs",
                    remote_sync::address_preview(&r.url, 6, 10)
                )
            } else {
                remote_sync::address_preview(&r.url, 13, 13)
            };
            format!(
                "{} tracking · {count} upstream{plural} · {address}",
                r.tracking
            )
        };
        let search = format!(
            "{} {detail} {} {} {}",
            r.name,
            r.url,
            r.push_url,
            r.upstreams.join(" ")
        )
        .to_lowercase();
        if filter.split_whitespace().all(|part| search.contains(part)) {
            let pick = if r.problem.is_empty() {
                Pick::Remote(index)
            } else {
                Pick::Notice
            };
            matches.push(row(&r.name, detail, pick));
        }
    }
    if matches.is_empty() {
        return vec![notice("No matching remotes")];
    }
    matches.sort_by_cached_key(|(item, _)| {
        (
            item.label != query.trim(),
            item.label.to_lowercase() != filter,
            item.label != "origin",
            item.label.clone(),
        )
    });
    let count = matches.len();
    let mut rows: Vec<_> = matches.into_iter().skip(start).take(PAGE).collect();
    if start + PAGE < count {
        rows.push(row(
            "Next remotes…",
            format!("{} remaining", count - start - PAGE),
            Pick::Page(start + PAGE),
        ));
    }
    if start > 0 {
        rows.push(row(
            "Previous remotes…",
            "Return to the previous page",
            Pick::Page(start.saturating_sub(PAGE)),
        ));
    }
    rows
}

impl Dialog {
    fn current(&self, status: Option<&Status>, mode: &str) -> bool {
        mode == self.step.mode()
            && status.is_some_and(|s| {
                s.root == self.root
                    && s.branch == self.branch
                    && s.head == self.head
                    && s.upstream == self.upstream
            })
    }

    fn rows(&self, text: &str) -> Vec<(Item, Pick)> {
        match self.stage {
            Stage::Reading => return vec![notice("Reading local Git configuration…")],
            Stage::Preparing => return vec![notice("Checking the selected remote…")],
            Stage::Selecting => {}
        }
        let item = match &self.step {
            Step::Remove | Step::Rename => return remote_rows(&self.list, text, self.start),
            Step::Url(name) => {
                // Never echo the input or include it in a palette action or error.
                if git::validate_remote_url(text).is_ok() {
                    row(
                        format!("Add remote {name}"),
                        "Review the remote address",
                        Pick::Submit,
                    )
                } else {
                    row(
                        format!("Address for {name}"),
                        "Enter a URL or absolute path without credentials",
                        Pick::Notice,
                    )
                }
            }
            Step::Add | Step::Name(_) => {
                if text.is_empty() {
                    notice("Enter a new remote name")
                } else if git::validate_remote_name(text).is_err() {
                    notice("Enter a valid Git remote name")
                } else if self.list.iter().any(|r| r.name.eq_ignore_ascii_case(text)) {
                    notice("This remote name is already in use")
                } else if let Step::Name(index) = self.step {
                    let Ok(source) = self.source(index) else {
                        return vec![notice(STALE)];
                    };
                    row(
                        format!("Rename {} to {text}", source.name),
                        "Review changes to local tracking",
                        Pick::Submit,
                    )
                } else {
                    row(
                        format!("Add remote {text}"),
                        "Continue to remote address",
                        Pick::Submit,
                    )
                }
            }
        };
        vec![item]
    }

    fn source(&self, index: usize) -> Result<&RemoteInfo, String> {
        self.list
            .get(index)
            .filter(|r| r.problem.is_empty())
            .ok_or_else(|| STALE.into())
    }
}

impl App {
    pub(super) fn remote_edit_command(&mut self, cmd: &str) -> Result<(), String> {
        let step = match cmd {
            "gitAddRemote" => Step::Add,
            "gitRenameRemote" => Step::Rename,
            "gitRemoveRemote" => Step::Remove,
            _ => return Err("Unknown remote operation".into()),
        };
        let s = self.repository()?;
        let mut dialog = Dialog {
            root: s.root.clone(),
            head: s.head.clone(),
            branch: s.branch.clone(),
            upstream: s.upstream.clone(),
            ticket: 0,
            stage: Stage::Reading,
            step,
            list: vec![],
            start: 0,
            query: String::new(),
            rows: vec![],
        };
        self.start_git(Job::RemoteList)?;
        dialog.ticket = self.scm.id;
        self.scm.remote_edit = Some(dialog);
        self.open_remote_edit(cmd);
        Ok(())
    }

    fn open_remote_edit(&mut self, mode: &str) {
        self.choice = 0;
        set(self.ui.filter, String::new());
        set(self.ui.palette, mode.to_owned());
        self.remote_edit_choices(mode);
        self.focus(Focus::Palette);
    }

    pub(in crate::app) fn dismiss_remote_edit(&mut self) {
        let dialog = self.scm.remote_edit.take();
        let mode = self.ui.palette.get_untracked();
        if is_edit(&mode) || (mode.is_empty() && dialog.is_some()) {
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

    pub(super) fn check_remote_edit(&mut self) {
        if let Some(d) = &self.scm.remote_edit
            && !d.current(self.scm.status.as_ref(), &self.ui.palette.get_untracked())
        {
            self.dismiss_remote_edit();
        }
    }

    pub(super) fn cancelled_remote_edit(&mut self, job: &Job, id: u64) -> bool {
        let stage = match job {
            Job::RemoteList => Stage::Reading,
            Job::Prepare(Request::ManageRemote(_), ..) => Stage::Preparing,
            _ => return false,
        };
        let valid = self.scm.remote_edit.as_ref().is_some_and(|d| {
            d.ticket == id
                && d.stage == stage
                && d.current(self.scm.status.as_ref(), &self.ui.palette.get_untracked())
        });
        if valid && stage == Stage::Preparing {
            self.dismiss_remote_edit();
        }
        !valid
    }

    pub(super) fn remote_list_ready(&mut self, list: Vec<RemoteInfo>) {
        let Some(d) = &mut self.scm.remote_edit else {
            return;
        };
        d.list = list;
        d.stage = Stage::Selecting;
        let mode = d.step.mode();
        self.remote_edit_choices(mode);
    }

    pub(super) fn remote_edit_choices(&mut self, mode: &str) -> bool {
        if !is_edit(mode) {
            return false;
        }
        let mut items = if let Some(d) = &mut self.scm.remote_edit
            && d.current(self.scm.status.as_ref(), mode)
        {
            let query = self.ui.filter.get_untracked();
            let changed = d.query != query;
            if changed {
                d.start = 0;
                self.choice = 0;
            }
            let rows = d.rows(&query);
            if changed || !rows.iter().map(|(_, pick)| pick).eq(d.rows.iter()) {
                self.scm.remote_edit_token = self.scm.remote_edit_token.wrapping_add(1);
                d.rows = rows.iter().map(|(_, pick)| *pick).collect();
                // Discard invalid names and addresses. Keep searches for paging.
                d.query = if !matches!(d.step, Step::Rename | Step::Remove)
                    && !d.rows.contains(&Pick::Submit)
                {
                    String::new()
                } else {
                    query
                };
            }
            rows.into_iter()
                .enumerate()
                .map(|(i, (mut item, pick))| {
                    if pick != Pick::Notice {
                        item.action = Action::GitRemoteEdit(self.scm.remote_edit_token, i);
                    }
                    item
                })
                .collect::<Vec<_>>()
        } else {
            vec![notice(STALE).0]
        };
        self.choice = self.choice.min(items.len() - 1);
        items[self.choice].active = items[self.choice].action != Action::GitRemoteNotice;
        set(self.ui.choices, items);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn choose_remote_edit(
        &mut self,
        token: u64,
        index: usize,
    ) -> Result<(), String> {
        let d = self.scm.remote_edit.as_mut().ok_or(STALE)?;
        if token != self.scm.remote_edit_token
            || d.stage != Stage::Selecting
            || !d.current(self.scm.status.as_ref(), &self.ui.palette.get_untracked())
            || d.query != self.ui.filter.get_untracked()
            || !self.ui.choices.with_untracked(|items| {
                items
                    .get(index)
                    .is_some_and(|i| i.action == Action::GitRemoteEdit(token, index))
            })
        {
            return Err(STALE.into());
        }
        let pick = *d.rows.get(index).ok_or(STALE)?;
        let edit = match (&d.step, pick) {
            (_, Pick::Page(start)) => {
                d.start = start;
                self.choice = 0;
                let mode = d.step.mode();
                self.remote_edit_choices(mode);
                return Ok(());
            }
            (Step::Add, Pick::Submit) | (Step::Rename, Pick::Remote(_)) => {
                d.step = if let Pick::Remote(i) = pick {
                    d.source(i)?;
                    Step::Name(i)
                } else {
                    Step::Url(std::mem::take(&mut d.query))
                };
                d.start = 0;
                d.rows.clear();
                let mode = d.step.mode();
                self.open_remote_edit(mode);
                return Ok(());
            }
            (Step::Url(name), Pick::Submit) => RemoteEdit::Add {
                name: name.clone(),
                url: d.query.clone(),
            },
            (Step::Name(i), Pick::Submit) => RemoteEdit::Rename {
                source: d.source(*i)?.clone(),
                name: d.query.clone(),
            },
            (Step::Remove, Pick::Remote(i)) => RemoteEdit::Remove(d.source(i)?.clone()),
            _ => return Err(STALE.into()),
        };
        self.plan_git(Request::ManageRemote(edit))?;
        let d = self.scm.remote_edit.as_mut().ok_or(STALE)?;
        d.ticket = self.scm.id;
        d.stage = Stage::Preparing;
        d.query.clear();
        set(self.ui.filter, String::new());
        let mode = d.step.mode();
        self.remote_edit_choices(mode);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str) -> RemoteInfo {
        let mut r = RemoteInfo::default();
        r.name = name.into();
        r.url = "https://example.org/team/repo.git".into();
        r.push_url = r.url.clone();
        r
    }

    fn dialog(step: Step) -> Dialog {
        Dialog {
            root: "repo".into(),
            branch: "main".into(),
            head: "head".into(),
            upstream: "origin/main".into(),
            ticket: 7,
            stage: Stage::Selecting,
            step,
            list: vec![remote("origin")],
            start: 0,
            query: String::new(),
            rows: vec![],
        }
    }

    #[test]
    fn input_rejects_duplicates_and_never_echoes_addresses() {
        for step in [Step::Add, Step::Name(0)] {
            let d = dialog(step);
            for text in ["", "--bad", "invalid name", "origin"] {
                assert_eq!(d.rows(text)[0].1, Pick::Notice);
            }
            assert_eq!(d.rows("mirror")[0].1, Pick::Submit);
        }
        let d = dialog(Step::Url("mirror".into()));
        for (url, expected) in [
            ("https://alice:secret@host/path", Pick::Notice),
            ("https://host/path?token=secret", Pick::Notice),
            ("https://host/path", Pick::Submit),
        ] {
            let rows = d.rows(url);
            let (item, pick) = &rows[0];
            assert_eq!(*pick, expected);
            assert!(item.action == Action::GitRemoteNotice);
            for word in ["secret", "alice", "host", "path?"] {
                assert!(!item.label.contains(word) && !item.detail.contains(word));
            }
        }
    }

    #[test]
    fn compact_address_preserves_the_project_and_searches_hidden_components() {
        let mut r = remote("origin");
        r.url = "https://example.org/hidden-directory/some/team/shared.git".into();
        r.push_url = r.url.clone();
        r.tracking = 1;
        r.upstreams.push("main".into());
        let rows = remote_rows(&[r], "hidden-directory", 0);
        let (item, pick) = &rows[0];
        assert_eq!(*pick, Pick::Remote(0));
        assert_eq!(item.label, "origin");
        assert!(item.detail.starts_with("1 tracking · 1 upstream · "));
        assert!(item.detail.contains('…') && item.detail.ends_with("shared.git"));
        assert!(!item.detail.contains("hidden-directory"));
    }

    #[test]
    fn search_preserves_original_indices_and_blocks_unsafe_sources() {
        let mut list = vec![remote("origin-backup"), remote("origin"), remote("archive")];
        list[0].push_url = "ssh://host/dest".into();
        list[0].upstreams.push("topic".into());
        list[2].problem = "Unavailable settings".into();
        assert_eq!(remote_rows(&list, "", 0)[0].1, Pick::Remote(1));
        assert_eq!(remote_rows(&list, "topic DEST", 0)[0].1, Pick::Remote(0));
        assert_eq!(remote_rows(&list, "archive", 0)[0].1, Pick::Notice);
        assert_eq!(remote_rows(&list, "missing", 0)[0].1, Pick::Notice);
        assert_eq!(remote_rows(&[], "", 0)[0].1, Pick::Notice);
        let many = (0..=PAGE)
            .map(|i| remote(&format!("repo{i:03}")))
            .collect::<Vec<_>>();
        let first = remote_rows(&many, "", 0);
        let second = remote_rows(&many, "", PAGE);
        assert_eq!(first[PAGE].1, Pick::Page(PAGE));
        assert_eq!(second[0].1, Pick::Remote(PAGE));
        assert_eq!(second[1].1, Pick::Page(0));
    }

    #[test]
    fn dialog_is_bound_to_repository_head_tracking_and_step() {
        let mut d = dialog(Step::Rename);
        let mut s = Status {
            operation: None,
            rebase: None,
            root: d.root.clone(),
            branch: d.branch.clone(),
            head: d.head.clone(),
            upstream: d.upstream.clone(),
            ahead: 0,
            behind: 0,
            changes: vec![],
        };
        assert!(d.current(Some(&s), "gitRenameRemote"));
        assert!(!d.current(None, "gitRenameRemote"));
        assert!(!d.current(Some(&s), "gitRemoveRemote"));
        d.stage = Stage::Reading;
        assert_eq!(d.rows("origin")[0].1, Pick::Notice);
        d.stage = Stage::Preparing;
        assert_eq!(d.rows("origin")[0].1, Pick::Notice);
        s.upstream.clear();
        assert!(!d.current(Some(&s), "gitRenameRemote"));
        s.upstream = d.upstream.clone();
        s.head = "new".into();
        assert!(!d.current(Some(&s), "gitRenameRemote"));
        s.head = d.head.clone();
        s.root = "other".into();
        assert!(!d.current(Some(&s), "gitRenameRemote"));
    }
}
