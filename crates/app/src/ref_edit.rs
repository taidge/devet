//! The palette owns a single draft. Actions are scoped to the visible rows,
//! while the worker rechecks the selected Git identity before review and apply.
use super::*;
use crate::git::integration::{Kind, Request as IntegrationRequest};
use crate::git::{RefEdit, RefSource};

const CHANGED: &str = "Branch or tag selection changed. Open the action again.";
const PAGE: usize = 100;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Operation {
    Branch,
    CheckoutDetached,
    Integrate(Kind),
    Rename,
    Tag,
    Delete,
}

impl Operation {
    fn parse(cmd: &str) -> Option<Self> {
        Some(match cmd {
            "gitBranchFrom" => Self::Branch,
            "gitCheckoutDetached" => Self::CheckoutDetached,
            "gitMerge" => Self::Integrate(Kind::Merge),
            "gitRebase" => Self::Integrate(Kind::Rebase),
            "gitCherryPick" => Self::Integrate(Kind::CherryPick),
            "gitRenameBranch" => Self::Rename,
            "gitCreateTag" => Self::Tag,
            "gitDeleteTag" => Self::Delete,
            _ => return None,
        })
    }

    fn accepts(self, source: &RefSource) -> bool {
        match self {
            Self::Branch | Self::Tag | Self::CheckoutDetached | Self::Integrate(_) => true,
            Self::Rename => matches!(source, RefSource::Reference(r) if r.kind == RefKind::Local),
            Self::Delete => matches!(source, RefSource::Reference(r) if r.kind == RefKind::Tag),
        }
    }

    fn writes_worktree(self) -> bool {
        matches!(
            self,
            Self::Branch | Self::CheckoutDetached | Self::Integrate(_)
        )
    }

    fn check_start(self, status: &Status) -> Result<(), &'static str> {
        let Self::Integrate(kind) = self else {
            return Ok(());
        };
        if let Some(active) = status.operation {
            return Err(match active {
                Kind::Merge => "Continue or abort the current merge first.",
                Kind::CherryPick => "Continue or abort the current cherry-pick first.",
                Kind::Rebase => "Continue, skip or abort the current rebase first.",
            });
        }
        if kind == Kind::Rebase && status.branch.starts_with("Detached · ") {
            return Err("Switch to a local branch before rebasing.");
        }
        Ok(())
    }

    fn needs_name(self) -> bool {
        matches!(self, Self::Branch | Self::Tag | Self::Rename)
    }

    fn mode(self, step: Step) -> &'static str {
        match (self, step) {
            (_, Step::Message) => "gitTagMessage",
            (Self::Branch, Step::Name) => "gitBranchFromName",
            (Self::Rename, Step::Name) => "gitRenameBranchName",
            (Self::Tag, Step::Name) => "gitCreateTagName",
            (Self::Delete, _) => "gitDeleteTag",
            (Self::CheckoutDetached, _) => "gitCheckoutDetached",
            (Self::Integrate(Kind::Merge), _) => "gitMerge",
            (Self::Integrate(Kind::Rebase), _) => "gitRebase",
            (Self::Integrate(Kind::CherryPick), _) => "gitCherryPick",
            (Self::Branch, _) => "gitBranchFrom",
            (Self::Rename, _) => "gitRenameBranch",
            (Self::Tag, _) => "gitCreateTag",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Source,
    Name,
    Message,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Read(u64),
    Prepare(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Head,
    Hash,
    Reference(usize),
    Submit,
    Page(usize),
    Back,
    Notice,
}

struct Row(String, String, Pick);

fn notice(text: &str, detail: &str) -> Row {
    Row(text.into(), detail.into(), Pick::Notice)
}

pub(super) struct Dialog {
    root: PathBuf,
    head: String,
    branch: String,
    op: Operation,
    step: Step,
    pending: Option<Pending>,
    refs: Option<Vec<Reference>>,
    source: Option<RefSource>,
    tag: String,
    query: String,
    page: usize,
    picks: Vec<Pick>,
}

impl Dialog {
    fn new(status: &Status, op: Operation) -> Self {
        Self {
            root: status.root.clone(),
            head: status.head.clone(),
            branch: status.branch.clone(),
            op,
            step: Step::Source,
            pending: None,
            refs: None,
            source: None,
            tag: String::new(),
            query: String::new(),
            page: 0,
            picks: Vec::new(),
        }
    }

    fn mode(&self) -> &'static str {
        self.op.mode(self.step)
    }

    fn current(&self, status: Option<&Status>, mode: &str) -> bool {
        mode == self.mode()
            && status.is_some_and(|s| {
                s.root == self.root
                    && s.head == self.head
                    && s.branch == self.branch
                    && self.op.check_start(s).is_ok()
            })
    }

    fn sources(&self) -> Vec<Row> {
        let query = self.query.trim().to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        let mut matches = vec![];
        let mut result = vec![];
        let integrating = matches!(self.op, Operation::Integrate(_));
        let commit = matches!(
            self.op,
            Operation::Branch
                | Operation::Tag
                | Operation::CheckoutDetached
                | Operation::Integrate(_)
        );
        if commit
            && !integrating
            && self.head != "(initial)"
            && self.page == 0
            && (words.is_empty() || query == "head")
        {
            result.push(Row(
                "HEAD".into(),
                format!("{} · {:.8}", self.branch, self.head),
                Pick::Head,
            ));
        }
        let hash = commit
            && (7..=64).contains(&query.len())
            && query.bytes().all(|b| b.is_ascii_hexdigit());
        for (i, r) in self.refs.iter().flatten().enumerate() {
            let kind = match r.kind {
                RefKind::Local => "Local",
                RefKind::Remote => "Remote",
                RefKind::Tag => "Tag",
            };
            let current = r.kind == RefKind::Local && r.name == self.branch;
            if (self.op == Operation::Rename && r.kind != RefKind::Local)
                || (self.op == Operation::Delete && r.kind != RefKind::Tag)
            {
                continue;
            }
            // Prefer other tips over reapplying the checked-out commit. An
            // exact name still wins, including an explicitly selected alias.
            let mut rank = if integrating && r.oid == self.head {
                3
            } else {
                2
            };
            if !words.is_empty() {
                let text = format!("{kind} {} {}", r.id, r.oid).to_lowercase();
                if !words.iter().all(|word| text.contains(word)) {
                    continue;
                }
                if r.name == self.query || r.id == self.query {
                    rank = 0;
                } else if r.name.to_lowercase() == query || r.id.to_lowercase() == query {
                    rank = 1;
                }
            }
            matches.push(((rank, !current, r.kind, r.name.as_str()), i, r, kind));
        }
        matches.sort_unstable_by_key(|m| m.0);
        if hash && self.page == 0 {
            // A hex-looking branch and a literal object ID are distinct choices.
            result.push(Row(query, "Commit ID · resolve locally".into(), Pick::Hash));
        }
        let total = matches.len();
        for ((_, other, ..), i, r, kind) in matches.into_iter().skip(self.page).take(PAGE) {
            let label = if other { kind } else { "Current" };
            result.push(Row(
                r.name.clone(),
                format!("{label} · {} · {:.8}", r.id, r.oid),
                Pick::Reference(i),
            ));
        }
        let mut link = |label: &str, start: usize| {
            result.push(Row(
                label.into(),
                format!("{}–{} of {total}", start + 1, (start + PAGE).min(total)),
                Pick::Page(start),
            ))
        };
        if self.page > 0 {
            link("Previous Page", self.page.saturating_sub(PAGE));
        }
        if self.page + PAGE < total {
            link("Next Page", self.page + PAGE);
        }
        if result.is_empty() {
            result.push(notice(
                if self.op == Operation::Delete {
                    "No matching local tags"
                } else {
                    "No matching references"
                },
                if commit {
                    "Search refs or enter a commit ID (7+ hex digits)"
                } else {
                    "Esc to cancel"
                },
            ));
        }
        result
    }

    fn rows(&self) -> Vec<Row> {
        if let Some(pending) = self.pending {
            return vec![notice(
                match pending {
                    Pending::Read(_) => "Reading branches and tags…",
                    Pending::Prepare(_) if self.op == Operation::Integrate(Kind::Rebase) => {
                        "Checking commits to replay…"
                    }
                    Pending::Prepare(_) => "Checking the selected Git target…",
                },
                "Esc to cancel",
            )];
        }
        if self.step == Step::Source {
            return self.sources();
        }
        let from = match self.source.as_ref() {
            Some(RefSource::Reference(r)) => format!("{} · {:.8}", r.id, r.oid),
            Some(RefSource::Commit(id)) => format!("Commit {:.12}", id),
            None => return vec![notice(CHANGED, "Esc to cancel")],
        };
        let row = if self.step == Step::Message {
            let title = if self.query.trim().is_empty() {
                "Lightweight tag"
            } else {
                "Annotated tag"
            };
            Row(format!("{title} · {}", self.tag), from, Pick::Submit)
        } else if self.query.is_empty() {
            notice(
                if self.op == Operation::Tag {
                    "Enter a tag name"
                } else {
                    "Enter a new branch name"
                },
                &from,
            )
        } else if !valid_ref_name(&self.query) {
            notice("Invalid Git reference name", &from)
        } else if self.op == Operation::Rename
            && matches!(&self.source, Some(RefSource::Reference(r)) if r.name == self.query)
        {
            notice("Enter a different branch name", &from)
        } else {
            Row(self.query.clone(), from, Pick::Submit)
        };
        let mut rows = vec![row];
        if self.step == Step::Message {
            rows.push(Row("Change Tag Name".into(), self.tag.clone(), Pick::Back));
        } else if self.refs.is_some() {
            rows.push(Row(
                "Back to References".into(),
                "Choose another source".into(),
                Pick::Back,
            ));
        }
        rows
    }

    fn request(&self) -> Result<Request, String> {
        let source = self.source.clone().ok_or(CHANGED)?;
        let name = self.query.clone();
        Ok(Request::Edit(match (self.op, source) {
            (Operation::Branch, source) => RefEdit::BranchFrom { source, name },
            (Operation::CheckoutDetached, source) => RefEdit::CheckoutDetached(source),
            (Operation::Rename, RefSource::Reference(source)) => RefEdit::Rename { source, name },
            (Operation::Tag, source) if self.step == Step::Message => RefEdit::CreateTag {
                source,
                name: self.tag.clone(),
                message: if name.trim().is_empty() {
                    String::new()
                } else {
                    name
                },
            },
            (Operation::Delete, RefSource::Reference(source)) => RefEdit::DeleteTag(source),
            _ => return Err(CHANGED.into()),
        }))
    }

    fn integration_job(&self) -> Result<Job, String> {
        let Operation::Integrate(kind) = self.op else {
            return Err(CHANGED.into());
        };
        Ok(Job::PlanIntegration(
            IntegrationRequest::Start(kind, self.source.clone().ok_or(CHANGED)?),
            self.branch.clone(),
            self.head.clone(),
        ))
    }
}

impl App {
    fn edit_dialog(&self, cmd: &str) -> Result<Dialog, String> {
        let op = Operation::parse(cmd).ok_or(CHANGED)?;
        if self.scm.busy {
            return Err("Git is busy".into());
        }
        if op.writes_worktree() && self.files.busy {
            return Err("Wait for the file operation to finish".into());
        }
        let status = self.repository()?;
        op.check_start(status)?;
        Ok(Dialog::new(status, op))
    }

    pub(super) fn ref_edit_command(&mut self, cmd: &str) -> Result<(), String> {
        let mut draft = self.edit_dialog(cmd)?;
        self.start_git(Job::RefSources)?;
        draft.pending = Some(Pending::Read(self.scm.id));
        self.scm.edit_ref = Some(draft);
        self.show_ref_step(Step::Source, String::new());
        Ok(())
    }

    /// A validated tree or history action already identifies its start point.
    pub(super) fn start_ref_edit(&mut self, cmd: &str, source: RefSource) -> Result<(), String> {
        if !self.ui.palette.get_untracked().is_empty() {
            return Err(CHANGED.into());
        }
        let draft = self.edit_dialog(cmd)?;
        if !draft.op.accepts(&source) {
            return Err(CHANGED.into());
        }
        self.scm.edit_ref = Some(draft);
        self.edit_from_source(source)
    }

    fn edit_from_source(&mut self, source: RefSource) -> Result<(), String> {
        let d = self.scm.edit_ref.as_mut().ok_or(CHANGED)?;
        if !d.op.accepts(&source) {
            return Err(CHANGED.into());
        }
        d.source = Some(source);
        if d.op.needs_name() {
            self.show_ref_step(Step::Name, String::new());
            Ok(())
        } else {
            self.prepare_ref_edit()
        }
    }

    fn show_ref_step(&mut self, step: Step, query: String) {
        let Some(d) = &mut self.scm.edit_ref else {
            return;
        };
        d.step = step;
        d.page = 0;
        d.picks.clear();
        self.choice = 0;
        let mode = d.mode();
        set(self.ui.filter, query);
        set(self.ui.palette, mode.into());
        self.ref_edit_choices(mode);
        self.focus(Focus::Palette);
    }

    pub(super) fn ref_sources_ready(&mut self, refs: Vec<Reference>) {
        let Some(d) = &mut self.scm.edit_ref else {
            return;
        };
        d.pending = None;
        d.refs = Some(refs);
        let mode = d.mode();
        self.ref_edit_choices(mode);
    }

    fn prepare_ref_edit(&mut self) -> Result<(), String> {
        let d = self.scm.edit_ref.as_ref().ok_or(CHANGED)?;
        if d.op.writes_worktree() && self.files.busy {
            return Err("Wait for the file operation to finish".into());
        }
        if matches!(d.op, Operation::Integrate(_)) {
            d.op.check_start(self.repository()?)?;
            let job = d.integration_job()?;
            self.start_git(job)?;
        } else {
            self.plan_git(d.request()?)?;
        }
        let d = self.scm.edit_ref.as_mut().ok_or(CHANGED)?;
        d.pending = Some(Pending::Prepare(self.scm.id));
        let mode = d.mode();
        set(self.ui.palette, mode.into());
        self.ref_edit_choices(mode);
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(in crate::app) fn dismiss_ref_edit(&mut self) {
        if let Some(d) = self.scm.edit_ref.take()
            && self.ui.palette.get_untracked() == d.mode()
        {
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.choices, vec![]);
            if self.focus == Focus::Palette {
                self.focus(
                    if self.ui.scm.artifacts.open.get_untracked() && self.panel == "scm" {
                        Focus::Refs
                    } else if self.diff_open() {
                        Focus::Diff
                    } else {
                        Focus::Code
                    },
                );
            }
        }
    }

    pub(super) fn check_ref_edit(&mut self) {
        if let Some(d) = &self.scm.edit_ref
            && !d.current(self.scm.status.as_ref(), &self.ui.palette.get_untracked())
        {
            self.dismiss_ref_edit();
        }
    }

    pub(super) fn cancelled_ref_edit(&mut self, job: &Job, id: u64) -> bool {
        let pending = match job {
            Job::RefSources => Pending::Read(id),
            Job::Prepare(Request::Edit(_), ..) => Pending::Prepare(id),
            Job::PlanIntegration(IntegrationRequest::Start(..), ..) => Pending::Prepare(id),
            _ => return false,
        };
        let valid = self.scm.edit_ref.as_ref().is_some_and(|d| {
            d.pending == Some(pending)
                && d.current(self.scm.status.as_ref(), &self.ui.palette.get_untracked())
                && match job {
                    Job::PlanIntegration(IntegrationRequest::Start(kind, source), branch, head) => {
                        branch == &d.branch
                            && head == &d.head
                            && d.op == Operation::Integrate(*kind)
                            && d.source.as_ref() == Some(source)
                    }
                    Job::Prepare(Request::Edit(edit), branch, head) => {
                        branch == &d.branch
                            && head == &d.head
                            && !matches!(d.op, Operation::Integrate(_))
                            && match edit {
                                RefEdit::CheckoutDetached(source) => {
                                    d.op == Operation::CheckoutDetached
                                        && d.source.as_ref() == Some(source)
                                }
                                _ => d.op != Operation::CheckoutDetached,
                            }
                    }
                    _ => true,
                }
        });
        if valid && matches!(pending, Pending::Prepare(_)) {
            self.dismiss_ref_edit();
        }
        !valid
    }

    pub(super) fn ref_edit_choices(&mut self, mode: &str) -> bool {
        let Some(d) = &mut self.scm.edit_ref else {
            return false;
        };
        if d.mode() != mode {
            return false;
        }
        let query = self.ui.filter.get_untracked();
        let changed = query != d.query;
        if changed {
            d.query = query;
            d.page = 0;
            self.choice = 0;
        }
        let rows = d.rows();
        if changed || !rows.iter().map(|r| r.2).eq(d.picks.iter().copied()) {
            self.scm.edit_token = self.scm.edit_token.wrapping_add(1);
            d.picks = rows.iter().map(|r| r.2).collect();
        }
        let token = self.scm.edit_token;
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        let items = rows
            .into_iter()
            .enumerate()
            .map(|(idx, Row(label, detail, pick))| {
                let action = if pick == Pick::Notice {
                    Action::GitRefNotice
                } else {
                    Action::GitRefEdit(token, idx)
                };
                Item {
                    label,
                    detail,
                    icon: "git".into(),
                    active: idx == self.choice && pick != Pick::Notice,
                    action,
                    depth: 0,
                }
            })
            .collect();
        set(self.ui.choices, items);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn choose_ref_edit(
        &mut self,
        token: u64,
        index: usize,
    ) -> Result<(), String> {
        let Some(d) = &mut self.scm.edit_ref else {
            return Err(CHANGED.into());
        };
        if d.pending.is_some()
            || token != self.scm.edit_token
            || !d.current(self.scm.status.as_ref(), &self.ui.palette.get_untracked())
            || d.query != self.ui.filter.get_untracked()
            || !self.ui.choices.with_untracked(|rows| {
                rows.get(index)
                    .is_some_and(|r| r.action == Action::GitRefEdit(token, index))
            })
        {
            return Err(CHANGED.into());
        }
        let source = match d.picks.get(index).copied().ok_or(CHANGED)? {
            Pick::Notice => return Err(CHANGED.into()),
            Pick::Page(next) => {
                d.page = next;
                self.choice = 0;
                let mode = d.mode();
                self.ref_edit_choices(mode);
                return Ok(());
            }
            Pick::Back => {
                if d.step == Step::Message {
                    let name = std::mem::take(&mut d.tag);
                    self.show_ref_step(Step::Name, name);
                } else {
                    d.source = None;
                    self.show_ref_step(Step::Source, String::new());
                }
                return Ok(());
            }
            Pick::Submit if d.op == Operation::Tag && d.step == Step::Name => {
                d.tag = d.query.clone();
                self.show_ref_step(Step::Message, String::new());
                return Ok(());
            }
            Pick::Submit => return self.prepare_ref_edit(),
            Pick::Head => RefSource::Commit(d.head.clone()),
            Pick::Hash => RefSource::Commit(d.query.trim().to_ascii_lowercase()),
            Pick::Reference(i) => RefSource::Reference(
                d.refs
                    .as_ref()
                    .and_then(|refs| refs.get(i))
                    .ok_or(CHANGED)?
                    .clone(),
            ),
        };
        self.edit_from_source(source)
    }

    pub(super) fn ref_edit_applied(&mut self, edit: &RefEdit) {
        let reveal = match edit {
            RefEdit::Rename { name, .. } | RefEdit::BranchFrom { name, .. } => {
                Some(format!("refs/heads/{name}"))
            }
            RefEdit::CreateTag { name, .. } => Some(format!("refs/tags/{name}")),
            RefEdit::CheckoutDetached(RefSource::Reference(source)) => Some(source.id.clone()),
            RefEdit::CheckoutDetached(RefSource::Commit(_)) | RefEdit::DeleteTag(_) => None,
        };
        if let Filter::Selected(ids) = &mut self.scm.filter {
            match edit {
                RefEdit::Rename { source, name } => {
                    for id in ids.iter_mut().filter(|id| **id == source.id) {
                        *id = format!("refs/heads/{name}");
                    }
                    ids.sort();
                    ids.dedup();
                }
                RefEdit::DeleteTag(source) => ids.retain(|id| *id != source.id),
                _ => {}
            }
            if ids.is_empty() {
                self.scm.filter = Filter::Current;
            }
            set(
                self.ui.scm.history_filter,
                history_filter::label(&self.scm.filter),
            );
        }
        if self.ui.scm.artifacts.open.get_untracked() {
            self.scm.refs.reveal = reveal;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::repository_tests::{approve, git, init, settle};
    use super::*;

    #[test]
    fn integrations_pin_the_reference_or_commit_and_skip_the_name_step() {
        let mut status = Status {
            operation: None,
            rebase: None,
            root: "work".into(),
            branch: "main".into(),
            head: "a".repeat(40),
            upstream: String::new(),
            ahead: 0,
            behind: 0,
            changes: vec![],
        };
        for (cmd, kind) in [
            ("gitMerge", Kind::Merge),
            ("gitRebase", Kind::Rebase),
            ("gitCherryPick", Kind::CherryPick),
        ] {
            let op = Operation::parse(cmd).unwrap();
            assert!(op.writes_worktree() && !op.needs_name());
            let mut d = Dialog::new(&status, op);
            assert_eq!(d.mode(), cmd);
            let other = Reference {
                id: "refs/tags/abcdef12".into(),
                name: "abcdef12".into(),
                kind: RefKind::Tag,
                oid: "b".repeat(40),
            };
            d.refs = Some(vec![
                Reference {
                    id: "refs/heads/main".into(),
                    name: "main".into(),
                    kind: RefKind::Local,
                    oid: status.head.clone(),
                },
                other.clone(),
            ]);
            assert_eq!(d.rows()[0].2, Pick::Reference(1));
            d.query = "main".into();
            assert_eq!(d.rows()[0].2, Pick::Reference(0));
            d.query = "abcdef12".into();
            let rows = d.rows();
            assert_eq!(rows[0].2, Pick::Hash);
            assert_eq!(rows[1].2, Pick::Reference(1));
            for source in [
                RefSource::Reference(other),
                RefSource::Commit("abcdef12".into()),
            ] {
                assert!(op.accepts(&source));
                d.source = Some(source.clone());
                let Job::PlanIntegration(IntegrationRequest::Start(actual, target), branch, head) =
                    d.integration_job().unwrap()
                else {
                    panic!("expected an integration plan")
                };
                assert_eq!(actual, kind);
                assert_eq!(target, source);
                assert_eq!(branch, status.branch);
                assert_eq!(head, status.head);
            }
            status.operation = Some(kind);
            assert!(!d.current(Some(&status), cmd));
            status.operation = None;
        }
    }

    #[test]
    fn rebase_cannot_start_from_a_detached_picker_or_context_action() {
        let temp = tempfile::tempdir().unwrap();
        let root = init(temp.path(), "base");
        let oid = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["checkout", "--detach", "-q", "HEAD"]);
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("scm").unwrap();
        settle(&mut app);
        assert!(app.repository().unwrap().branch.starts_with("Detached · "));
        let source = RefSource::Commit(oid.clone());
        assert!(
            app.ref_edit_command("gitRebase")
                .unwrap_err()
                .contains("local branch")
        );
        assert!(
            app.start_ref_edit("gitRebase", source)
                .unwrap_err()
                .contains("local branch")
        );
        assert!(app.ui.palette.get_untracked().is_empty());
        assert!(app.scm.edit_ref.is_none() && app.review.is_none() && !app.scm.busy);
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), oid);
    }

    #[test]
    fn integration_start_does_not_handle_continue_abort_or_stale_sources() {
        let temp = tempfile::tempdir().unwrap();
        let root = init(temp.path(), "base");
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("scm").unwrap();
        settle(&mut app);
        let source = RefSource::Commit(app.repository().unwrap().head.clone());
        for active in [Kind::Merge, Kind::CherryPick, Kind::Rebase] {
            app.scm.status.as_mut().unwrap().operation = Some(active);
            assert!(app.ref_edit_command("gitMerge").is_err());
            assert!(app.ref_edit_command("gitRebase").is_err());
            assert!(app.start_ref_edit("gitCherryPick", source.clone()).is_err());
        }
        app.scm.status.as_mut().unwrap().operation = None;
        app.files.busy = true;
        assert!(app.start_ref_edit("gitMerge", source.clone()).is_err());
        app.files.busy = false;
        app.start_ref_edit("gitMerge", source.clone()).unwrap();
        let id = app.scm.id;
        let status = app.repository().unwrap();
        let branch = status.branch.clone();
        let head = status.head.clone();
        let job = |r| Job::PlanIntegration(r, branch.clone(), head.clone());
        assert!(!app.cancelled_ref_edit(&job(IntegrationRequest::Continue(Kind::Merge)), id));
        assert!(!app.cancelled_ref_edit(&job(IntegrationRequest::Abort(Kind::CherryPick)), id));
        assert!(!app.cancelled_ref_edit(&job(IntegrationRequest::Continue(Kind::Rebase)), id));
        assert!(!app.cancelled_ref_edit(&job(IntegrationRequest::Abort(Kind::Rebase)), id));
        assert!(!app.cancelled_ref_edit(&job(IntegrationRequest::SkipRebase), id));
        assert!(app.cancelled_ref_edit(
            &job(IntegrationRequest::Start(Kind::Rebase, source.clone())),
            id
        ));
        assert!(app.cancelled_ref_edit(
            &job(IntegrationRequest::Start(Kind::CherryPick, source.clone())),
            id
        ));
        let other = RefSource::Commit("b".repeat(40));
        assert!(app.cancelled_ref_edit(&job(IntegrationRequest::Start(Kind::Merge, other)), id));
        let start = job(IntegrationRequest::Start(Kind::Merge, source));
        assert!(app.cancelled_ref_edit(&start, id + 1));
        assert_eq!(app.ui.palette.get_untracked(), "gitMerge");
        app.dismiss_ref_edit();
        assert!(app.cancelled_ref_edit(&start, id));
        settle(&mut app);
        assert!(app.review.is_none() && app.ui.palette.get_untracked().is_empty());
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    }

    #[test]
    fn detached_sources_accept_head_ref_or_commit_without_a_name_prompt() {
        let status = Status {
            operation: None,
            rebase: None,
            root: "work".into(),
            branch: "main".into(),
            head: "a".repeat(40),
            upstream: String::new(),
            ahead: 0,
            behind: 0,
            changes: vec![],
        };
        let op = Operation::parse("gitCheckoutDetached").unwrap();
        assert!(op.writes_worktree() && !op.needs_name());
        let mut d = Dialog::new(&status, op);
        assert_eq!(d.mode(), "gitCheckoutDetached");
        assert_eq!(d.rows()[0].2, Pick::Head);
        d.query = "ABCDEF12".into();
        assert_eq!(d.rows()[0].2, Pick::Hash);
        for source in [
            RefSource::Commit(status.head.clone()),
            RefSource::Commit("abcdef12".into()),
            RefSource::Reference(Reference {
                id: "refs/remotes/origin/main".into(),
                kind: RefKind::Remote,
                name: "origin/main".into(),
                oid: "b".repeat(40),
            }),
            RefSource::Reference(Reference {
                id: "refs/tags/release".into(),
                kind: RefKind::Tag,
                name: "release".into(),
                oid: "c".repeat(40),
            }),
        ] {
            assert!(op.accepts(&source));
            d.source = Some(source.clone());
            assert_eq!(
                d.request().unwrap(),
                Request::Edit(RefEdit::CheckoutDetached(source))
            );
        }
    }

    #[test]
    fn detached_checkout_checks_file_operations_and_revokes_direct_history_requests() {
        let temp = tempfile::tempdir().unwrap();
        let root = init(temp.path(), "base");
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("scm").unwrap();
        settle(&mut app);
        let source = RefSource::Commit(git(&root, &["rev-parse", "HEAD"]));
        let command = "gitCheckoutDetached";
        app.files.busy = true;
        assert!(app.start_ref_edit(command, source.clone()).is_err());
        assert!(!app.scm.busy);
        app.files.busy = false;
        app.ref_edit_command(command).unwrap();
        settle(&mut app);
        let old = app.ui.choices.get_untracked()[0].action.clone();
        app.files.busy = true;
        assert!(app.act(old.clone()).is_err());
        assert!(!app.scm.busy);
        app.files.busy = false;
        app.act(Action::Cmd("dismiss".into())).unwrap();
        app.start_ref_edit(command, source).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), command);
        assert!(app.scm.busy);
        assert!(app.act(old).is_err());
        app.act(Action::Cmd("dismiss".into())).unwrap();
        settle(&mut app);
        assert!(app.review.is_none() && app.ui.palette.get_untracked().is_empty());
        assert_eq!(git(&root, &["symbolic-ref", "--short", "HEAD"]), "main");
    }

    #[test]
    fn search_keeps_absolute_indexes_across_pages_and_separates_hash_from_name() {
        let status = Status {
            operation: None,
            rebase: None,
            root: "work".into(),
            branch: "main".into(),
            head: "c".repeat(40),
            upstream: String::new(),
            ahead: 0,
            behind: 0,
            changes: vec![],
        };
        let mut d = Dialog::new(&status, Operation::Branch);
        let mut refs = (0..207)
            .rev()
            .map(|i| Reference {
                id: format!("refs/heads/topic-{i:03}"),
                name: format!("topic-{i:03}"),
                oid: "d".repeat(40),
                kind: RefKind::Local,
            })
            .collect::<Vec<_>>();
        refs.push(Reference {
            id: "refs/tags/abcdef12".into(),
            name: "abcdef12".into(),
            oid: "b".repeat(40),
            kind: RefKind::Tag,
        });
        d.refs = Some(refs);
        d.query = "local topic".into();
        let rows = d.rows();
        assert_eq!(rows[0].2, Pick::Reference(206));
        assert_eq!(rows[PAGE].2, Pick::Page(100));
        d.page = 200;
        let rows = d.rows();
        assert_eq!(rows[6].2, Pick::Reference(0));
        assert_eq!(rows[7].2, Pick::Page(100));
        d.page = 0;
        d.query = "abcdef12".into();
        let rows = d.rows();
        assert_eq!(rows[0].2, Pick::Hash);
        assert_eq!(rows[1].2, Pick::Reference(207));
        d.op = Operation::Delete;
        let rows = d.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].2, Pick::Reference(207));
    }

    #[test]
    fn cancel_revokes_both_worker_steps_and_name_edits_revoke_stale_clicks() {
        let temp = tempfile::tempdir().unwrap();
        let root = init(temp.path(), "base");
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("scm").unwrap();
        settle(&mut app);
        app.cmd("gitCreateTag").unwrap();
        app.act(Action::Cmd("dismiss".into())).unwrap();
        settle(&mut app);
        assert!(app.ui.palette.get_untracked().is_empty());
        app.cmd("gitCreateTag").unwrap();
        settle(&mut app);
        app.act(Action::Cmd("choose".into())).unwrap();
        app.act(Action::Filter("v1".into())).unwrap();
        let stale = app.ui.choices.get_untracked()[0].action.clone();
        app.act(Action::Filter("v..2".into())).unwrap();
        assert!(app.ui.choices.get_untracked()[0].action == Action::GitRefNotice);
        app.act(Action::Filter("v2".into())).unwrap();
        assert!(app.act(stale).is_err());
        app.act(Action::Cmd("choose".into())).unwrap();
        let back = app.ui.choices.get_untracked()[1].action.clone();
        app.act(back).unwrap();
        assert_eq!(app.ui.filter.get_untracked(), "v2");
        app.act(Action::Cmd("choose".into())).unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        assert!(app.scm.busy);
        app.act(Action::Cmd("dismiss".into())).unwrap();
        settle(&mut app);
        assert!(app.ui.palette.get_untracked().is_empty() && app.review.is_none());
        assert_eq!(git(&root, &["tag", "--list"]), "");
    }

    #[test]
    fn successful_rename_and_deletion_update_only_selected_reference_ids() {
        let temp = tempfile::tempdir().unwrap();
        let root = init(temp.path(), "base");
        git(&root, &["tag", "main"]);
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("gitHistory").unwrap();
        settle(&mut app);
        app.scm.filter = Filter::Selected(vec!["refs/heads/main".into(), "refs/tags/main".into()]);
        app.cmd("gitRenameBranch").unwrap();
        settle(&mut app);
        app.act(Action::Cmd("choose".into())).unwrap();
        app.act(Action::Filter("topic/new".into())).unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        settle(&mut app);
        approve(&mut app, &root);
        assert_eq!(
            app.saved_history_filter().unwrap(),
            ["refs/heads/topic/new", "refs/tags/main"]
        );
        app.cmd("gitDeleteTag").unwrap();
        settle(&mut app);
        app.act(Action::Cmd("choose".into())).unwrap();
        settle(&mut app);
        approve(&mut app, &root);
        assert_eq!(
            app.saved_history_filter().unwrap(),
            ["refs/heads/topic/new"]
        );
        assert_eq!(app.ui.scm.history_filter.get_untracked(), "topic/new");
    }
}
