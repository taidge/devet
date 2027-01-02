//! Repository operations run on the SCM worker. Git paths are literal and
//! repository-relative, including the source of a staged rename.
use std::{
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    thread,
};
pub mod artifacts;
mod branches;
pub use branches::{fetch, sync};
mod cherry_pick;
pub mod discovery;
pub mod divergence;
mod folder;
pub mod integration;
mod rebase_start;
pub mod repositories;
pub mod stash;
mod stash_preview;
pub mod transport;
pub mod tree;
pub use folder::FolderPlan;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    pub root: PathBuf,
    pub branch: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Discovery {
    pub repositories: Vec<Repository>,
    pub truncated: bool,
}
pub mod history;
mod hunks;
pub mod merge;
pub mod merge_alignment;
pub mod merge_batch;
pub mod merge_compare;
pub mod merge_ranges;
pub mod merge_smart;
pub mod merge_sources;
pub mod multi;
pub mod overview;
pub use branches::{Branch, Plan, RemoteInfo, Request, validate_remote_name, validate_remote_url};
pub use hunks::Hunk;

/// Keep full identities for selected refs, including namespace and peeled tip.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RefSource {
    Reference(history::Reference),
    Commit(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RefEdit {
    CheckoutDetached(RefSource),
    BranchFrom {
        source: RefSource,
        name: String,
    },
    Rename {
        source: history::Reference,
        name: String,
    },
    CreateTag {
        source: RefSource,
        name: String,
        message: String,
    },
    DeleteTag(history::Reference),
}

/// Explicit destinations are independent of the current branch's defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RemoteOp {
    Fetch,
    Push,
    Publish,
    Pull,
}

/// Only the explicit Git review may write repository-local remote settings.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum RemoteEdit {
    Add { name: String, url: String },
    Rename { source: RemoteInfo, name: String },
    Remove(RemoteInfo),
}

impl RemoteEdit {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Add { .. } => "Add Remote",
            Self::Rename { .. } => "Rename Remote",
            Self::Remove(_) => "Remove Remote",
        }
    }
}

impl std::fmt::Debug for RemoteEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.title())
    }
}

/// Picker snapshot from local config and tracking refs. Never carry secret
/// URL components into a widget, action or diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
    pub problem: String,
    /// Branch names are relative to this remote, e.g. "feature/ui".
    pub branches: Vec<Branch>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RemoteSpec {
    pub op: RemoteOp,
    pub remote: String,
    pub url: String,
    /// Empty for Fetch.
    pub branch: String,
    /// The selected tracking tip, or None for Fetch or a new branch.
    pub tracked_oid: Option<String>,
}

const PREVIEW_LINES: usize = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Staged,
    Changes,
    Untracked,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Self::Staged => "Staged Changes",
            Self::Changes => "Changes",
            Self::Untracked => "Untracked",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Change {
    // Two worktrees can have identical relative names and index entries.
    // Keep the originating root in equality checks and native widget keys.
    repository: Arc<Path>,
    pub group: Group,
    pub kind: char,
    pub path: PathBuf,
    previous: Option<PathBuf>,
    index: String,
}

impl Change {
    pub fn previous(&self) -> Option<&Path> {
        self.previous.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Divergence(u64, divergence::Direction),
    RangeExpand(u64, divergence::Direction, bool),
    RangeInline {
        view: u64,
        direction: divergence::Direction,
        token: u64,
        file: usize,
        open: bool,
    },
    RangeInlineMore(u64, divergence::Direction, u64),
    RangeInlineNote(u64, divergence::Direction, u64),
    HistoryEntry(u64, usize),
    HistoryOpen(u64, usize),
    /// Graph view, original commit index and requested expanded state.
    HistoryExpand(u64, usize, bool),
    /// Child actions also carry the generation of this particular expansion.
    HistoryInline {
        view: u64,
        commit: usize,
        token: u64,
        file: usize,
        open: bool,
    },
    HistoryInlineMore(u64, usize, u64),
    HistoryInlineNote(u64, usize, u64),
    /// Current graph view, original commit index and expected base OID.
    HistoryPick(u64, usize, String),
    HistoryClear(u64, String),
    HistorySwap(u64),
    /// Snapshot, destination folder, and whether to review its full diff.
    HistoryFolder(u64, PathBuf, bool),
    HistoryAll(u64),
    Section(u64, usize),
    SectionPage(u64, usize, isize),
    FileWindow(isize),
    Collapse,
    HistoryMore(u64),
    HistoryBack,
    Changes,
    Select(u64, Request),
    Message(String),
    Compare(Change),
    Toggle(Change),
    Hunk(u64, usize),
    Open(Change),
    OpenDiff,
    Page(isize),
}

#[derive(Clone, Debug)]
pub struct Status {
    pub operation: Option<integration::Kind>,
    pub rebase: Option<integration::RebaseProgress>,
    pub root: PathBuf,
    pub branch: String,
    pub head: String,
    pub upstream: String,
    pub ahead: usize,
    pub behind: usize,
    pub changes: Vec<Change>,
}

impl Status {
    pub fn staged(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|c| c.group == Group::Staged)
    }

    pub fn commit(&self, message: String) -> Job {
        Job::Commit {
            message,
            branch: self.branch.clone(),
            head: self.head.clone(),
            staged: self.staged().cloned().collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Line {
    pub number: usize,
    pub style: &'static str,
    pub text: String,
    pub hunk: Option<(u64, Group)>,
}

#[derive(Default, Debug)]
pub struct Patch {
    pub lines: Vec<Line>,
    pub additions: usize,
    pub removals: usize,
    source: Option<Arc<hunks::Snapshot>>,
}

pub enum Job {
    PlanSync(sync::Mode, String, String),
    Sync(sync::Plan),
    PlanIntegration(integration::Request, String, String),
    Integrate(integration::Plan),
    StashList,
    StashPreview(stash::Entry),
    PlanStash(stash::Request, String, String),
    Stash(stash::Plan),
    PlanFetch(fetch::Request, String, String),
    Fetch(fetch::Plan, fetch::Control),
    RefSources,
    RemoteList,
    Remotes(RemoteOp),
    Artifacts,
    Folder(FolderPlan),
    Section(multi::Request),
    History(history::Read),
    List(bool),
    Prepare(Request, String, String),
    PrepareReturn {
        branch: String,
        head: String,
        previous: Option<String>,
    },
    PrepareRef {
        reference: history::Reference,
        delete: bool,
        branch: String,
        head: String,
        view: u64,
    },
    Apply(Plan),
    Refresh,
    Diff(Change),
    Toggle(Change),
    Hunk(Hunk),
    Commit {
        message: String,
        branch: String,
        head: String,
        staged: Vec<Change>,
    },
}

pub struct Event {
    pub id: u64,
    pub job: Job,
    pub result: Result<Outcome, String>,
}

pub enum Outcome {
    SyncPlan(sync::Plan),
    Synced(sync::Progress),
    IntegrationPlan(integration::Plan),
    Integrated(Status, Option<String>),
    Stashes(Vec<stash::Entry>),
    StashPreview(Patch),
    StashPlan(stash::Plan),
    Stashed(Status, Option<String>),
    FetchPlan(fetch::Plan),
    Fetched(Status, fetch::Report),
    RefSources(Vec<history::Reference>),
    RemoteList(Vec<RemoteInfo>),
    Remotes(Vec<Remote>),
    Graph(history::Data, Result<divergence::Tracking, String>),
    Artifacts(artifacts::Catalog),
    History(history::Data),
    Choices(Vec<Branch>),
    Ready(Plan),
    Update(Status),
    Diff(Patch),
}

/// Dispatch against an already selected worktree. Git normally walks up
/// from a missing .git directory, which could stage files in a parent.
pub fn run_at(id: u64, root: &Path, job: Job) -> Event {
    if let Err(reason) = discovery::checked_root(root) {
        // A failed config read can include a raw URL in Git's diagnostics.
        let sensitive = match &job {
            Job::RemoteList
            | Job::PlanSync(..)
            | Job::Sync(_)
            | Job::Prepare(Request::ManageRemote(_), ..)
            | Job::PlanFetch(..)
            | Job::Fetch(..) => true,
            Job::Apply(plan) => plan.remote_edit().is_some(),
            _ => false,
        };
        return Event {
            id,
            job,
            result: Err(if sensitive {
                "Cannot verify the Git repository. Refresh Source Control and check local configuration.".into()
            } else {
                reason
            }),
        };
    }
    match &job {
        Job::Refresh => Event {
            id,
            job,
            result: status(root).map(Outcome::Update),
        },
        Job::Toggle(change) | Job::Diff(change) if change.repository.as_ref() != root => Event {
            id,
            job,
            result: Err("This file belongs to another Git repository".into()),
        },
        _ => run(id, root, job),
    }
}

pub fn run(id: u64, root: &Path, job: Job) -> Event {
    let result = match &job {
        Job::PlanSync(mode, branch, head) => {
            sync::prepare(root, *mode, branch, head).map(Outcome::SyncPlan)
        }
        Job::Sync(plan) => sync::execute(root, plan).map(Outcome::Synced),
        Job::PlanIntegration(request, branch, head) => {
            integration::prepare(root, request, branch, head).map(Outcome::IntegrationPlan)
        }
        Job::Integrate(plan) => integration::execute(root, plan)
            .map(|(status, warning)| Outcome::Integrated(status, warning)),
        Job::StashList => stash::list(root).map(Outcome::Stashes),
        Job::StashPreview(entry) => stash_preview::read(root, entry).map(Outcome::StashPreview),
        Job::PlanStash(request, branch, head) => {
            stash::prepare(root, request, branch, head).map(Outcome::StashPlan)
        }
        Job::Stash(plan) => {
            stash::execute(root, plan).map(|(status, warning)| Outcome::Stashed(status, warning))
        }
        Job::PlanFetch(request, branch, head) => {
            fetch::prepare(root, request, branch, head).map(Outcome::FetchPlan)
        }
        Job::Fetch(plan, control) => fetch::execute(root, plan, control)
            .map(|(status, report)| Outcome::Fetched(status, report)),
        Job::RemoteList => branches::remote_list(root).map(Outcome::RemoteList),
        Job::Remotes(op) => branches::remotes(root, *op).map(Outcome::Remotes),
        Job::Artifacts => artifacts::read(root).map(Outcome::Artifacts),
        Job::History(read) => read.workbench(root),
        Job::List(delete) => branches::list(root, *delete).map(Outcome::Choices),
        Job::RefSources => history::references(root).map(Outcome::RefSources),
        Job::Prepare(request, branch, head) => {
            branches::prepare(root, request, branch, head).map(Outcome::Ready)
        }
        Job::PrepareReturn {
            branch,
            head,
            previous,
        } => branches::prepare_return(root, branch, head, previous.as_deref()).map(Outcome::Ready),
        Job::PrepareRef {
            reference,
            delete,
            branch,
            head,
            ..
        } => branches::prepare_ref(root, reference, *delete, branch, head).map(Outcome::Ready),
        Job::Apply(plan) => branches::apply(root, plan).map(Outcome::Update),
        Job::Section(request) => request.load(root, id).map(Outcome::Diff),
        Job::Diff(change) => live_patch(root, change, id, None).map(Outcome::Diff),
        _ => update(root, &job).map(Outcome::Update),
    };
    Event { id, job, result }
}

fn command(root: &Path) -> Command {
    let mut git = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        git.creation_flags(0x08000000);
    }
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        git.env_remove(key);
    }
    git.current_dir(root)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "color.ui=false",
        ]);
    git
}

// Drain both pipes so neither warnings nor large patches can block the child.
fn output(cmd: &mut Command, no_index: bool) -> Result<Vec<u8>, String> {
    communicate(cmd, no_index, None)
}

fn communicate(
    cmd: &mut Command,
    no_index: bool,
    input: Option<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    communicate_limited(cmd, no_index, input, 16)
}

fn communicate_limited(
    cmd: &mut Command,
    no_index: bool,
    input: Option<Vec<u8>>,
    max_mib: u64,
) -> Result<Vec<u8>, String> {
    let max = max_mib * 1024 * 1024;
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound
                && cmd.get_current_dir().is_some_and(Path::is_dir)
            {
                "Git executable not found".to_owned()
            } else {
                format!("Unable to run Git: {e}")
            }
        })?;
    let writer = input.map(|bytes| {
        let mut pipe = child.stdin.take().unwrap();
        thread::spawn(move || pipe.write_all(&bytes))
    });
    let mut stderr = child.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        let mut data = Vec::new();
        let _ = (&mut stderr).take(8192).read_to_end(&mut data);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        data
    });
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(max + 1)
        .read_to_end(&mut data);
    if data.len() as u64 > max || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    let written = writer.map(|w| {
        w.join()
            .map_err(|_| "Git input failed")?
            .map_err(|e| e.to_string())
    });
    read.map_err(|e| e.to_string())?;
    if data.len() as u64 > max {
        return Err(format!("Git output exceeds {max_mib} MiB"));
    }
    if !status.success() && !(no_index && status.code() == Some(1)) {
        let reason = String::from_utf8_lossy(&errors);
        return Err(reason
            .lines()
            .find(|s| s.starts_with("fatal:") || s.starts_with("error:"))
            .or_else(|| reason.lines().last())
            .unwrap_or("Git operation failed")
            .to_owned());
    }
    written.transpose()?;
    Ok(data)
}

fn update(root: &Path, job: &Job) -> Result<Status, String> {
    let mut repo = root.to_owned();
    match job {
        Job::Refresh => {
            let top = output(command(root).args(["rev-parse", "--show-toplevel"]), false)?;
            let path = std::str::from_utf8(&top)
                .map_err(|_| "Invalid Git repository path")?
                .trim_end_matches(['\r', '\n']);
            repo = PathBuf::from(path);
            if !repo.is_absolute() {
                return Err("Not a working tree".into());
            }
        }
        Job::Hunk(hunk) => hunk.apply(root)?,
        Job::Folder(plan) => plan.apply(root)?,
        Job::Toggle(change) => {
            if !status(root)?.changes.contains(change) {
                return Err("The index changed. Refresh and review this file.".into());
            }
            if change.kind == 'U' && merge::has_unresolved_blocks(root, &change.path) {
                return Err("Resolve the conflict markers before staging this file.".into());
            }
            let mut git = command(root);
            if change.group == Group::Staged {
                // Path-limited reset updates only the index, also before the initial commit.
                git.args(["reset", "-q", "--"]);
            } else {
                git.args(["add", "--"]);
            }
            paths(&mut git, change);
            output(&mut git, false)?;
        }
        Job::Commit {
            message,
            branch,
            head,
            staged,
        } => {
            if message.trim().is_empty() || staged.is_empty() {
                return Err("Stage changes and enter a commit message".into());
            }
            let now = status(root)?;
            if now.operation.is_some() {
                return Err("Use Continue to finish the current Git operation.".into());
            }
            if now.branch != *branch || now.head != *head || !now.staged().eq(staged.iter()) {
                return Err("Index changed. Refresh and review the staged changes.".into());
            }
            output(command(root).args(["commit", "-m", message]), false)?;
        }
        Job::RefSources
        | Job::PrepareReturn { .. }
        | Job::StashList
        | Job::PlanIntegration(..)
        | Job::Sync(_)
        | Job::PlanSync(..)
        | Job::Integrate(_)
        | Job::StashPreview(_)
        | Job::PlanStash(..)
        | Job::Stash(_)
        | Job::PlanFetch(..)
        | Job::Fetch(..)
        | Job::RemoteList
        | Job::Remotes(_)
        | Job::Artifacts
        | Job::Section(_)
        | Job::History(_)
        | Job::Diff(_)
        | Job::List(_)
        | Job::Prepare(..)
        | Job::PrepareRef { .. }
        | Job::Apply(_) => {
            unreachable!()
        }
    }
    status(&repo)
}

fn status(root: &Path) -> Result<Status, String> {
    status_with(root, &mut command(root))
}

fn status_with(root: &Path, git: &mut Command) -> Result<Status, String> {
    let data = output(
        git.args([
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--renames",
            "--ignore-submodules=dirty",
        ]),
        false,
    )?;
    parse_status(
        root,
        std::str::from_utf8(&data).map_err(|_| "Git status contains a non-UTF-8 path")?,
    )
}

fn checked_path(s: &str) -> Result<PathBuf, String> {
    let path = Path::new(s);
    if s.is_empty()
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("Invalid Git path".into());
    }
    Ok(path.to_owned())
}

/// A pane belonging to another repository may have no cached status.
/// Ask only about its exact path, and leave ignored files undecorated.
pub fn is_untracked(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    if !rel.components().all(|p| matches!(p, Component::Normal(_))) {
        return false;
    }
    output(
        command(root)
            .args(["ls-files", "--others", "--exclude-standard", "-z", "--"])
            .arg(rel),
        false,
    )
    .is_ok_and(|data| !data.is_empty())
}

/// Read the stage-zero blob, preserving the original BOM and line endings.
/// An explicit stage keeps colon-prefixed paths out of revision syntax.
pub fn index_text(root: &Path, absolute_path: &Path) -> Result<String, String> {
    let relative = absolute_path
        .strip_prefix(root)
        .map_err(|_| "File outside repository")?;
    let path = checked_path(relative.to_str().ok_or("Invalid Git path encoding")?)?;
    let name = path
        .iter()
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let data = communicate_limited(
        command(root).args(["cat-file", "blob", &format!(":0:{name}")]),
        false,
        None,
        2,
    )?;
    if data.contains(&0) {
        return Err("Binary file in index".into());
    }
    String::from_utf8(data).map_err(|_| "Index blob is not UTF-8".into())
}

fn parse_status(root: &Path, data: &str) -> Result<Status, String> {
    let mut status = parse_porcelain_v2(root, data)?;
    status.operation = integration::active(root);
    if status.operation == Some(integration::Kind::Rebase) {
        status.rebase = integration::progress(root);
    }
    Ok(status)
}

/// Parse `git status --porcelain=v2 --branch -z` without accessing a local checkout.
/// The root identifies this snapshot only. Remote hosts must inspect their own
/// operation state (merge, rebase, etc.) before permitting a commit.
pub fn parse_porcelain_v2(root: &Path, data: &str) -> Result<Status, String> {
    let repository: Arc<Path> = Arc::from(root);
    let mut branch = String::new();
    let mut head = String::new();
    let mut upstream = String::new();
    let mut ahead = 0;
    let mut behind = 0;
    let mut changes = Vec::new();
    let mut records = data.split_terminator('\0');
    while let Some(row) = records.next() {
        if let Some(target) = row.strip_prefix("# branch.upstream ") {
            upstream = target.to_owned();
            continue;
        }
        if let Some(counts) = row.strip_prefix("# branch.ab +")
            && let Some((a, b)) = counts.split_once(" -")
        {
            ahead = a.parse().unwrap_or_default();
            behind = b.parse().unwrap_or_default();
            continue;
        }
        if let Some(name) = row.strip_prefix("# branch.head ") {
            branch = name.to_owned();
            continue;
        }
        if let Some(id) = row.strip_prefix("# branch.oid ") {
            head = id.to_owned();
            continue;
        }
        if let Some(path) = row.strip_prefix("? ") {
            changes.push(Change {
                repository: repository.clone(),
                group: Group::Untracked,
                kind: '?',
                path: checked_path(path)?,
                previous: None,
                index: String::new(),
            });
            continue;
        }
        let count = match row.as_bytes().first() {
            Some(b'1') => 9,
            Some(b'2') => 10,
            Some(b'u') => 11,
            _ => continue,
        };
        let fields: Vec<_> = row.splitn(count, ' ').collect();
        if fields.len() != count || fields[1].len() != 2 {
            return Err("Invalid Git status".into());
        }
        let path = checked_path(fields[count - 1])?;
        let previous = if count == 10 {
            let source = checked_path(records.next().ok_or("Missing rename source")?)?;
            fields[8].starts_with('R').then_some(source)
        } else {
            None
        };
        if count == 11 {
            changes.push(Change {
                repository: repository.clone(),
                group: Group::Changes,
                kind: 'U',
                path,
                previous: None,
                index: String::new(),
            });
            continue;
        }
        let xy = fields[1].as_bytes();
        for (group, kind) in [(Group::Staged, xy[0]), (Group::Changes, xy[1])] {
            if kind == b'.' {
                continue;
            }
            changes.push(Change {
                repository: repository.clone(),
                group,
                kind: kind as char,
                path: path.clone(),
                previous: if kind == b'R' { previous.clone() } else { None },
                index: format!("{}:{}", fields[4], fields[7]),
            });
        }
    }
    if branch == "(detached)" {
        branch = format!("Detached · {}", head.chars().take(8).collect::<String>());
    }
    changes.sort_by_key(|change| change.group);
    Ok(Status {
        operation: None,
        rebase: None,
        root: root.into(),
        branch,
        head,
        upstream,
        ahead,
        behind,
        changes,
    })
}

fn paths(git: &mut Command, change: &Change) {
    git.arg(&change.path);
    if let Some(old) = &change.previous {
        git.arg(old);
    }
}

#[cfg(test)]
fn diff(root: &Path, change: &Change) -> Result<Patch, String> {
    live_patch(root, change, 0, None)
}

fn live_patch(
    root: &Path,
    change: &Change,
    id: u64,
    expected: Option<(&str, &str)>,
) -> Result<Patch, String> {
    let now = status(root)?;
    if !now.changes.contains(change)
        || expected.is_some_and(|(branch, head)| branch != now.branch || head != now.head)
    {
        return Err("The file changed. Refresh Source Control.".into());
    }
    let data = raw_diff(root, change)?;
    Ok(parse_editable_patch(id, now, change, data))
}

/// Parse a raw unified diff and attach hunk-staging handles validated against `status`.
pub fn parse_editable_patch(id: u64, status: Status, change: &Change, raw: Vec<u8>) -> Patch {
    let mut patch = parse_patch(&String::from_utf8_lossy(&raw));
    patch.source = hunks::snapshot(status, change, raw);
    if patch.source.is_some() {
        // Never silently stage a hunk cut off by the preview cap.
        let mut complete = patch.lines.len() <= PREVIEW_LINES;
        for line in patch.lines.iter_mut().rev() {
            if line.style == "hunk" {
                if complete {
                    line.hunk = Some((id, change.group));
                }
                complete = true;
            }
        }
    }
    patch
}

fn raw_diff(root: &Path, change: &Change) -> Result<Vec<u8>, String> {
    let mut git = command(root);
    git.args([
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--full-index",
        "--submodule=short",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--unified=3",
    ]);
    let new = change.group == Group::Untracked;
    if new {
        git.args(["--no-index", "--", "/dev/null"]);
    } else {
        if change.group == Group::Staged {
            git.arg("--cached");
        }
        git.arg("--");
    }
    paths(&mut git, change);
    output(&mut git, new)
}

fn line_number(value: &str) -> Option<usize> {
    value.get(1..)?.split(',').next()?.parse().ok()
}

pub fn parse_patch(data: &str) -> Patch {
    let mut patch = Patch::default();
    let mut position = None;
    for (number, line) in data.lines().enumerate() {
        if number == PREVIEW_LINES {
            patch.lines.push(Line {
                number,
                style: "meta",
                hunk: None,
                text: "Preview limited to 50,000 lines".into(),
            });
            break;
        }
        if line.starts_with("diff --git ") {
            position = None;
        }
        let mut style = "meta";
        let mut prefix = String::new();
        if let Some(hunk) = line.strip_prefix("@@ ") {
            let mut fields = hunk.split_whitespace();
            position = fields
                .next()
                .and_then(line_number)
                .zip(fields.next().and_then(line_number));
            style = "hunk";
        } else if let Some((old, new)) = &mut position {
            match line.as_bytes().first() {
                Some(b'+') => {
                    style = "added";
                    prefix = format!("       {new:>5}  ");
                    *new += 1;
                    patch.additions += 1;
                }
                Some(b'-') => {
                    style = "removed";
                    prefix = format!("{old:>5}         ");
                    *old += 1;
                    patch.removals += 1;
                }
                Some(b' ') => {
                    style = "context";
                    prefix = format!("{old:>5}  {new:>5}  ");
                    *old += 1;
                    *new += 1;
                }
                _ => {}
            }
        }
        let mut content = line.chars().take(2001).collect::<String>();
        if content.chars().count() > 2000 {
            content.pop();
            content.push('…');
        }
        patch.lines.push(Line {
            number,
            style,
            hunk: None,
            text: prefix + &content.replace('\t', "    "),
        });
    }
    if patch.lines.is_empty() {
        patch.lines.push(Line {
            number: 0,
            style: "meta",
            hunk: None,
            text: "No textual changes".into(),
        });
    }
    patch
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::{TempDir, tempdir};

    pub(crate) fn fixture() -> TempDir {
        let dir = tempdir().unwrap();
        let root = dir.path();
        output(
            command(root).args(["init", "--quiet", "--initial-branch=main"]),
            false,
        )
        .unwrap();
        for (name, value) in [
            ("user.email", "devet@example.invalid"),
            ("user.name", "Devet tests"),
            ("commit.gpgSign", "false"),
            ("core.hooksPath", ".git/no-hooks"),
            ("core.autocrlf", "false"),
            ("core.safecrlf", "false"),
        ] {
            output(
                command(root).args(["config", "--local", name, value]),
                false,
            )
            .unwrap();
        }
        dir
    }

    fn contains(patch: &Patch, style: &str, value: &str) -> bool {
        patch
            .lines
            .iter()
            .any(|l| l.style == style && l.text.ends_with(value))
    }

    #[test]
    fn index_text_is_bounded_and_independent_of_head_and_worktree() {
        let dir = fixture();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        let text = root.join("src").join("-汉字 [one].txt");
        let staged = "\u{feff}你好\r\nsecond\n";
        fs::write(&text, staged).unwrap();
        assert!(index_text(root, &text).is_err());
        fs::write(root.join("binary"), b"a\0b").unwrap();
        fs::write(root.join("invalid"), [0xff]).unwrap();
        fs::write(root.join("large"), vec![b'a'; 2 * 1024 * 1024 + 1]).unwrap();
        output(command(root).args(["add", "--", "."]), false).unwrap();
        fs::write(&text, "disk only").unwrap();
        assert_eq!(index_text(root, &text).unwrap(), staged);
        assert!(index_text(root, &root.join("binary")).is_err());
        assert!(index_text(root, &root.join("invalid")).is_err());
        assert!(
            index_text(root, &root.join("large"))
                .unwrap_err()
                .contains("2 MiB")
        );
        assert!(index_text(root, &root.join("../outside")).is_err());
        assert!(index_text(root, Path::new("relative")).is_err());
    }

    #[test]
    fn staged_working_tree_and_new_file_have_distinct_diffs() {
        let dir = fixture();
        let root = dir.path();
        let file = root.join("测试 [a] file.txt");
        fs::write(&file, "first\n").unwrap();
        let state = update(root, &Job::Refresh).unwrap();
        assert_eq!(state.branch, "main");
        let new = state.changes[0].clone();
        assert_eq!(new.group, Group::Untracked);
        let added = diff(root, &new).unwrap();
        assert_eq!((added.additions, added.removals), (1, 0));
        assert!(contains(&added, "added", "+first"));
        let state = update(root, &Job::Toggle(new.clone())).unwrap();
        assert_eq!(state.changes[0].group, Group::Staged);
        let unstaged = update(root, &Job::Toggle(state.changes[0].clone())).unwrap();
        assert_eq!(unstaged.changes, [new.clone()]);
        let state = update(root, &Job::Toggle(new)).unwrap();
        let clean = update(root, &state.commit("Initial".into())).unwrap();
        assert!(clean.changes.is_empty());

        fs::write(&file, "second\n").unwrap();
        let state = status(root).unwrap();
        update(root, &Job::Toggle(state.changes[0].clone())).unwrap();
        fs::write(&file, "third\n").unwrap();
        let mixed = status(root).unwrap();
        assert_eq!(mixed.changes.len(), 2);
        let staged = diff(root, &mixed.changes[0]).unwrap();
        let working = diff(root, &mixed.changes[1]).unwrap();
        assert!(contains(&staged, "removed", "-first") && contains(&staged, "added", "+second"));
        assert!(contains(&working, "removed", "-second") && contains(&working, "added", "+third"));
        let committed = update(root, &mixed.commit("Only second".into())).unwrap();
        assert_eq!(committed.changes[0].group, Group::Changes);
        assert_eq!(fs::read_to_string(file).unwrap(), "third\n");
        assert_eq!(
            output(
                command(root).args(["show", "HEAD:测试 [a] file.txt"]),
                false
            )
            .unwrap(),
            b"second\n"
        );
    }

    #[test]
    fn a_stale_commit_does_not_include_a_newly_staged_blob() {
        let dir = fixture();
        let root = dir.path();
        let path = root.join("a.txt");
        fs::write(&path, "initial").unwrap();
        output(command(root).args(["add", "--", "a.txt"]), false).unwrap();
        let pending = status(root).unwrap().commit("Initial".into());
        fs::write(&path, "new contents").unwrap();
        output(command(root).args(["add", "--", "a.txt"]), false).unwrap();
        assert!(
            update(root, &pending)
                .unwrap_err()
                .contains("Index changed")
        );
        assert_eq!(status(root).unwrap().head, "(initial)");
    }

    #[test]
    fn remote_status_never_inherits_local_operation_state() {
        let dir = fixture();
        fs::write(dir.path().join(".git/MERGE_HEAD"), "a".repeat(40)).unwrap();
        let data = "# branch.head feature\0? hello world\0";
        let snapshot = parse_porcelain_v2(dir.path(), data).unwrap();
        assert_eq!(snapshot.branch, "feature");
        assert_eq!(snapshot.changes[0].path, Path::new("hello world"));
        assert!(snapshot.operation.is_none());
        assert!(parse_status(dir.path(), data).unwrap().operation.is_some());
        assert!(parse_porcelain_v2(dir.path(), "? ../outside\0").is_err());
    }

    #[test]
    fn porcelain_handles_rename_pairs_and_conflicts() {
        let s = parse_status(
            Path::new("."),
            concat!(
                "# branch.oid 0123456789abcdef\0# branch.head (detached)\0",
                "2 RM N... 100644 100644 100644 a b R100 new name\0old name\0",
                "u UU N... 100644 100644 100644 100644 a b c conflict.txt\0",
                "? next.txt\0"
            ),
        )
        .unwrap();
        assert_eq!(s.branch, "Detached · 01234567");
        assert_eq!(s.changes.len(), 4);
        assert_eq!(
            s.changes[0].previous.as_deref(),
            Some(Path::new("old name"))
        );
        assert!(s.changes[1].previous.is_none());
        assert_eq!(s.changes[2].kind, 'U');
        assert_eq!(s.changes[3].path, Path::new("next.txt"));
        assert!(parse_status(Path::new("."), "? ../outside\0").is_err());
    }

    #[test]
    fn headers_and_patch_content_have_separate_coloring() {
        let patch = parse_patch("--- a/f\n+++ b/f\n@@ -5,2 +8,2 @@ fn\n same\n---\n+++\n");
        assert_eq!((patch.additions, patch.removals), (1, 1));
        assert_eq!(patch.lines[3].style, "context");
        assert!(patch.lines[4].text.starts_with("    6"));
        assert!(patch.lines[5].text.contains('9'));
    }
}
