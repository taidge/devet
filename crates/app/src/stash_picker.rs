//! The picker binds every callback to a workspace and to a visible stash
//! identity. Only the separate review can change the worktree or stash log.
use super::*;
use git::stash::{Entry, Mode, Request as StashRequest};

const PAGE: usize = 100;
const STALE: &str = "Stash selection changed. Open the action again.";
const WAIT: &str = "Wait for the file operation to finish";

#[derive(Clone, Copy, PartialEq, Eq)]
enum FromEntry {
    List,
    Latest,
    Editor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Save(Mode),
    View,
    Apply(FromEntry),
    Pop(FromEntry),
    Drop(FromEntry),
    DropAll,
}

impl Operation {
    fn parse(cmd: &str) -> Option<Self> {
        Some(match cmd {
            "gitStash" => Self::Save(Mode::Tracked),
            "gitStashIncludeUntracked" => Self::Save(Mode::IncludeUntracked),
            "gitStashStaged" => Self::Save(Mode::Staged),
            "gitStashView" => Self::View,
            "gitStashApply" => Self::Apply(FromEntry::List),
            "gitStashPop" => Self::Pop(FromEntry::List),
            "gitStashDrop" => Self::Drop(FromEntry::List),
            "gitStashApplyLatest" => Self::Apply(FromEntry::Latest),
            "gitStashPopLatest" => Self::Pop(FromEntry::Latest),
            "gitStashDropAll" => Self::DropAll,
            "gitStashApplyEditor" => Self::Apply(FromEntry::Editor),
            "gitStashPopEditor" => Self::Pop(FromEntry::Editor),
            "gitStashDropEditor" => Self::Drop(FromEntry::Editor),
            _ => return None,
        })
    }

    fn origin(self) -> Option<FromEntry> {
        match self {
            Self::Apply(from) | Self::Pop(from) | Self::Drop(from) => Some(from),
            Self::View => Some(FromEntry::List),
            Self::Save(_) | Self::DropAll => None,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Save(Mode::Tracked) => "Tracked changes",
            Self::Save(Mode::IncludeUntracked) => "Tracked and untracked files",
            Self::Save(Mode::Staged) => "Staged changes only",
            Self::View => "Preview changes",
            Self::Apply(_) => "Apply and keep stash",
            Self::Pop(_) => "Apply and drop on success",
            Self::Drop(_) => "Delete without applying",
            Self::DropAll => "Delete all stashes",
        }
    }

    fn select(self, entry: &Entry) -> Result<Pending, String> {
        Ok(match self {
            Self::View => Pending::Preview(entry.clone()),
            Self::Apply(_) => Pending::Plan(StashRequest::Apply(entry.clone())),
            Self::Pop(_) => Pending::Plan(StashRequest::Pop(entry.clone())),
            Self::Drop(_) => Pending::Plan(StashRequest::Drop(entry.clone())),
            _ => return Err(STALE.into()),
        })
    }
}

enum Pending {
    List,
    Preview(Entry),
    Plan(StashRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Submit,
    Entry(usize),
    Page(usize),
    Notice,
}

struct Row(String, String, Pick);

fn notice(text: &str) -> Row {
    Row(text.into(), "Esc to cancel".into(), Pick::Notice)
}

pub(super) struct Dialog {
    mode: String,
    op: Operation,
    root: PathBuf,
    branch: String,
    head: String,
    pending: Option<(u64, Pending)>,
    entries: Vec<Entry>,
    hits: Vec<usize>,
    page: usize,
    query: String,
    picks: Vec<Pick>,
}

fn message(input: &str) -> Result<&str, &'static str> {
    if input.chars().any(char::is_control) {
        return Err("Enter a single-line stash message");
    }
    if input.len() > 4096 {
        return Err("Stash messages must fit in 4,096 UTF-8 bytes");
    }
    Ok(input.trim())
}

impl Dialog {
    fn current(&self, status: Option<&Status>, mode: &str, preview: Option<&Entry>) -> bool {
        self.mode == mode
            && status.is_some_and(|s| {
                s.root == self.root && s.branch == self.branch && s.head == self.head
            })
            && (self.op.origin() != Some(FromEntry::Editor)
                || matches!(&self.pending, Some((_, Pending::Plan(
                    StashRequest::Apply(e) | StashRequest::Pop(e) | StashRequest::Drop(e)
                ))) if Some(e) == preview))
    }

    fn accepts(&self, ticket: u64, job: &Job) -> bool {
        let Some((id, expected)) = &self.pending else {
            return false;
        };
        *id == ticket
            && match (expected, job) {
                (Pending::List, Job::StashList) => true,
                (Pending::Preview(e), Job::StashPreview(actual)) => e == actual,
                (Pending::Plan(request), Job::PlanStash(actual, branch, head)) => {
                    request == actual && branch == &self.branch && head == &self.head
                }
                _ => false,
            }
    }

    fn automatic(&mut self) -> Option<Pending> {
        if self.entries.is_empty() {
            return None;
        }
        if self.op == Operation::DropAll {
            return Some(Pending::Plan(StashRequest::DropAll(std::mem::take(
                &mut self.entries,
            ))));
        }
        if self.op.origin() == Some(FromEntry::Latest) {
            return self.op.select(&self.entries[0]).ok();
        }
        None
    }

    // Cache the original offsets so scrolling through a page does not scan
    // the reflog again. Only the current page needs owned display strings.
    fn search(&mut self) {
        self.hits.clear();
        let filter = self.query.trim().to_lowercase();
        if filter.is_empty() {
            self.hits.extend(0..self.entries.len());
            return;
        }
        for (index, entry) in self.entries.iter().enumerate() {
            let text =
                format!("stash@{{{}}} {} {}", entry.index, entry.oid, entry.message).to_lowercase();
            if filter.split_whitespace().all(|word| text.contains(word)) {
                self.hits.push(index);
            }
        }
    }

    fn rows(&self) -> Vec<Row> {
        if let Some((_, pending)) = &self.pending {
            return vec![notice(match pending {
                Pending::List => "Reading stashes…",
                Pending::Preview(_) => "Loading stash changes…",
                Pending::Plan(_) => "Checking the stash operation…",
            })];
        }
        if let Operation::Save(mode) = self.op {
            return vec![match message(&self.query) {
                Err(reason) => notice(reason),
                Ok(text) => {
                    let title = StashRequest::Save(mode, String::new()).title();
                    let label = if text.is_empty() {
                        format!("{title} · Default message")
                    } else {
                        format!("{title} · {text}")
                    };
                    Row(label, self.op.description().into(), Pick::Submit)
                }
            }];
        }
        if self.entries.is_empty() {
            return vec![notice("No stashes in this repository")];
        }
        let total = self.hits.len();
        let mut rows = Vec::new();
        for &index in self.hits.iter().skip(self.page).take(PAGE) {
            let entry = &self.entries[index];
            rows.push(Row(
                format!("stash@{{{}}} · {}", entry.index, entry.message),
                format!("{:.8} · {}", entry.oid, self.op.description()),
                Pick::Entry(index),
            ));
        }
        let mut page = |label: &str, start: usize| {
            rows.push(Row(
                label.into(),
                format!("{}–{} of {total}", start + 1, (start + PAGE).min(total)),
                Pick::Page(start),
            ));
        };
        if self.page > 0 {
            page("Previous Page", self.page.saturating_sub(PAGE));
        }
        if self.page + PAGE < total {
            page("Next Page", self.page + PAGE);
        }
        if rows.is_empty() {
            rows.push(notice("No matching stashes"));
        }
        rows
    }
}

impl App {
    pub(in crate::app) fn stash_command(&mut self, cmd: &str) -> Result<(), String> {
        let op = Operation::parse(cmd).ok_or("Unknown stash operation")?;
        if self.scm.busy {
            return Err("Git is busy".into());
        }
        if self.files.busy
            && matches!(
                op,
                Operation::Save(_) | Operation::Apply(_) | Operation::Pop(_)
            )
        {
            return Err(WAIT.into());
        }
        let s = self.repository()?;
        let pending = if op.origin() == Some(FromEntry::Editor) {
            Some(
                op.select(
                    self.scm
                        .stash_preview
                        .as_ref()
                        .ok_or("Open a stash preview first")?,
                )?,
            )
        } else if matches!(op, Operation::Save(_)) {
            None
        } else {
            Some(Pending::List)
        };
        self.scm.stash_dialog = Some(Dialog {
            mode: cmd.into(),
            op,
            root: s.root.clone(),
            branch: s.branch.clone(),
            head: s.head.clone(),
            pending: None,
            entries: vec![],
            hits: vec![],
            page: 0,
            query: String::new(),
            picks: vec![],
        });
        self.choice = 0;
        set(self.ui.filter, String::new());
        set(self.ui.palette, cmd.to_owned());
        if let Some(pending) = pending {
            if let Err(err) = self.begin_stash_read(pending) {
                self.dismiss_stash();
                return Err(err);
            }
        } else {
            self.stash_choices(cmd);
        }
        self.focus(Focus::Palette);
        Ok(())
    }

    fn begin_stash_read(&mut self, next: Pending) -> Result<(), String> {
        let d = self.scm.stash_dialog.as_ref().ok_or(STALE)?;
        let job = match &next {
            Pending::List => Job::StashList,
            Pending::Preview(e) => Job::StashPreview(e.clone()),
            Pending::Plan(request) => {
                if request.writing() && self.files.busy {
                    return Err(WAIT.into());
                }
                Job::PlanStash(request.clone(), d.branch.clone(), d.head.clone())
            }
        };
        self.start_git(job)?;
        let d = self.scm.stash_dialog.as_mut().ok_or(STALE)?;
        d.pending = Some((self.scm.id, next));
        d.entries.clear();
        d.hits.clear();
        let mode = d.mode.clone();
        self.choice = 0;
        self.stash_choices(&mode);
        Ok(())
    }

    pub(in crate::app) fn dismiss_stash(&mut self) {
        let Some(d) = self.scm.stash_dialog.take() else {
            return;
        };
        if d.mode == self.ui.palette.get_untracked() {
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

    pub(in crate::app) fn stash_choices(&mut self, mode: &str) -> bool {
        let Some(d) = &mut self.scm.stash_dialog else {
            return false;
        };
        if d.mode != mode {
            return false;
        }
        let query = self.ui.filter.get_untracked();
        let changed = d.query != query;
        if changed {
            d.query = query;
            d.page = 0;
            d.search();
            self.choice = 0;
        }
        let rows = if d.current(
            self.scm.status.as_ref(),
            mode,
            self.scm.stash_preview.as_ref(),
        ) {
            d.rows()
        } else {
            vec![notice(STALE)]
        };
        if changed || !rows.iter().map(|row| row.2).eq(d.picks.iter().copied()) {
            self.scm.stash_token = self.scm.stash_token.wrapping_add(1);
            d.picks = rows.iter().map(|row| row.2).collect();
        }
        self.choice = self.choice.min(rows.len() - 1);
        let token = self.scm.stash_token;
        let items = rows
            .into_iter()
            .enumerate()
            .map(|(i, Row(label, detail, pick))| Item {
                label,
                detail,
                icon: "git".into(),
                action: if pick == Pick::Notice {
                    Action::GitRefNotice
                } else {
                    Action::GitStash(token, i)
                },
                depth: 0,
                active: i == self.choice && pick != Pick::Notice,
            })
            .collect();
        set(self.ui.choices, items);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn choose_stash(&mut self, token: u64, index: usize) -> Result<(), String> {
        let d = self.scm.stash_dialog.as_mut().ok_or(STALE)?;
        if d.pending.is_some()
            || token != self.scm.stash_token
            || d.query != self.ui.filter.get_untracked()
            || !d.current(
                self.scm.status.as_ref(),
                &self.ui.palette.get_untracked(),
                self.scm.stash_preview.as_ref(),
            )
            || !self.ui.choices.with_untracked(|items| {
                items
                    .get(index)
                    .is_some_and(|r| r.action == Action::GitStash(token, index))
            })
        {
            return Err(STALE.into());
        }
        let next = match d.picks.get(index).copied().ok_or(STALE)? {
            Pick::Page(start) => {
                d.page = start;
                self.choice = 0;
                let mode = d.mode.clone();
                self.stash_choices(&mode);
                return Ok(());
            }
            Pick::Entry(i) if d.op.origin() == Some(FromEntry::List) => {
                d.op.select(d.entries.get(i).ok_or(STALE)?)?
            }
            Pick::Submit => {
                let Operation::Save(mode) = d.op else {
                    return Err(STALE.into());
                };
                Pending::Plan(StashRequest::Save(mode, message(&d.query)?.into()))
            }
            _ => return Err(STALE.into()),
        };
        self.begin_stash_read(next)
    }

    pub(in crate::app) fn stashes_ready(&mut self, entries: Vec<Entry>) {
        let Some(d) = &mut self.scm.stash_dialog else {
            return;
        };
        if !d.accepts(self.scm.id, &Job::StashList) {
            return;
        }
        if !d.current(
            self.scm.status.as_ref(),
            &self.ui.palette.get_untracked(),
            self.scm.stash_preview.as_ref(),
        ) {
            self.dismiss_stash();
            return;
        }
        d.pending = None;
        d.entries = entries;
        if let Some(next) = d.automatic() {
            if let Err(reason) = self.begin_stash_read(next) {
                self.dismiss_stash();
                self.status(reason.clone());
                set(self.ui.scm.error, reason);
            }
        } else {
            d.search();
            let mode = d.mode.clone();
            self.stash_choices(&mode);
        }
    }

    pub(in crate::app) fn finish_stash_picker(&mut self, job: &Job) -> bool {
        let Some(d) = &self.scm.stash_dialog else {
            return false;
        };
        if !d.accepts(self.scm.id, job) {
            return false;
        }
        let valid = d.current(
            self.scm.status.as_ref(),
            &self.ui.palette.get_untracked(),
            self.scm.stash_preview.as_ref(),
        );
        self.dismiss_stash();
        valid
    }
}

#[cfg(test)]
mod tests {
    use super::super::repository_tests::{git, init, settle};
    use super::*;

    fn entry(index: usize) -> Entry {
        Entry {
            index,
            oid: format!("{index:040x}"),
            message: format!(
                "On main: {} 草稿",
                if index % 2 == 0 { "one" } else { "two" }
            ),
        }
    }

    fn dialog(cmd: &str) -> Dialog {
        Dialog {
            mode: cmd.into(),
            op: Operation::parse(cmd).unwrap(),
            root: "project".into(),
            branch: "main".into(),
            head: "a".repeat(40),
            pending: None,
            entries: vec![],
            hits: vec![],
            page: 0,
            query: String::new(),
            picks: vec![],
        }
    }

    #[test]
    fn search_and_page_links_retain_the_unfiltered_indices() {
        let mut d = dialog("gitStashView");
        d.entries = (0..207).map(entry).collect();
        d.query = "TWO 草稿".into();
        d.search();
        let first = d.rows();
        assert_eq!(first[0].2, Pick::Entry(1));
        assert_eq!(first[PAGE].2, Pick::Page(PAGE));
        d.page = PAGE;
        let last = d.rows();
        assert_eq!(last[0].2, Pick::Entry(201));
        assert_eq!(last[2].2, Pick::Entry(205));
        assert_eq!(last[3].2, Pick::Page(0));
        d.page = 0;
        d.query = entry(202).oid;
        d.search();
        assert_eq!(d.rows()[0].2, Pick::Entry(202));
        d.query = "stash@{10}".into();
        d.search();
        assert_eq!(d.rows()[0].2, Pick::Entry(10));
        d.query = "missing".into();
        d.search();
        assert_eq!(d.rows()[0].2, Pick::Notice);
    }

    #[test]
    fn latest_and_drop_all_do_not_depend_on_search_or_paging() {
        let mut d = dialog("gitStashApplyLatest");
        assert!(d.automatic().is_none());
        d.entries = (0..123).map(entry).collect();
        d.page = PAGE;
        d.query = "two".into();
        d.search();
        assert!(
            matches!(d.automatic(), Some(Pending::Plan(StashRequest::Apply(e))) if e == entry(0))
        );
        d.op = Operation::parse("gitStashPopLatest").unwrap();
        assert!(
            matches!(d.automatic(), Some(Pending::Plan(StashRequest::Pop(e))) if e == entry(0))
        );
        d.op = Operation::parse("gitStashDropAll").unwrap();
        let expected = d.entries.clone();
        assert!(
            matches!(d.automatic(), Some(Pending::Plan(StashRequest::DropAll(list))) if list == expected)
        );
    }

    #[test]
    fn an_editor_request_requires_the_same_preview_and_a_matching_job() {
        let mut d = dialog("gitStashPopEditor");
        let s = Status {
            operation: None,
            rebase: None,
            root: d.root.clone(),
            branch: d.branch.clone(),
            head: d.head.clone(),
            upstream: String::new(),
            ahead: 0,
            behind: 0,
            changes: vec![],
        };
        d.pending = Some((9, d.op.select(&entry(0)).unwrap()));
        let job = Job::PlanStash(
            StashRequest::Pop(entry(0)),
            d.branch.clone(),
            d.head.clone(),
        );
        assert!(d.current(Some(&s), &d.mode, Some(&entry(0))));
        assert!(!d.current(Some(&s), &d.mode, Some(&entry(1))));
        assert!(!d.current(Some(&s), &d.mode, None));
        assert!(!d.current(Some(&s), "gitStashApplyEditor", Some(&entry(0))));
        assert!(d.accepts(9, &job));
        assert!(!d.accepts(8, &job));
        assert!(!d.accepts(9, &Job::StashPreview(entry(0))));
        let other = Job::PlanStash(
            StashRequest::Pop(entry(1)),
            d.branch.clone(),
            d.head.clone(),
        );
        assert!(!d.accepts(9, &other));
    }

    #[test]
    fn optional_message_is_bounded_and_stale_confirmations_cannot_reopen_review() {
        let temp = tempfile::tempdir().unwrap();
        let root = init(temp.path(), "base");
        std::fs::write(root.join("same.txt"), "local\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("scm").unwrap();
        settle(&mut app);
        app.stash_command("gitStash").unwrap();
        let default = app.ui.choices.get_untracked()[0].action.clone();
        assert!(matches!(default, Action::GitStash(..)));
        for invalid in [
            "multiple\nlines".into(),
            "word\0word".into(),
            "é".repeat(2049),
        ] {
            app.act(Action::Filter(invalid)).unwrap();
            assert!(app.ui.choices.get_untracked()[0].action == Action::GitRefNotice);
        }
        app.act(Action::Filter("new message".into())).unwrap();
        assert!(app.act(default).is_err());
        app.act(Action::Cmd("choose".into())).unwrap();
        assert!(app.scm.busy);
        app.act(Action::Cmd("dismiss".into())).unwrap();
        settle(&mut app);
        assert!(app.review.is_none() && app.ui.palette.get_untracked().is_empty());
        assert!(app.ui.filter.get_untracked().is_empty());
        app.stash_command("gitStashDropAll").unwrap();
        app.act(Action::Cmd("dismiss".into())).unwrap();
        settle(&mut app);
        assert!(app.scm.stash_dialog.is_none() && app.review.is_none());
        assert!(git(&root, &["stash", "list"]).is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("same.txt")).unwrap(),
            "local\n"
        );
    }
}
