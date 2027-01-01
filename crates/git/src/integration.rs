//! Reviewed merges, single-commit cherry-picks and linear rebases.
use crate::{Change, RefSource, Status, command, output};
use std::{
    collections::{BTreeSet, hash_map::RandomState},
    fs,
    hash::BuildHasher,
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

#[path = "rebase_state.rs"]
mod rebase;
#[cfg(test)]
#[path = "integration_tests.rs"]
mod tests;

const STALE: &str =
    "Repository, HEAD, source, operation state, files or index changed. Review again.";
const BUSY: &str = "Finish the existing Git operation first. Only single merges, cherry-picks and linear rebases are supported.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Merge,
    CherryPick,
    Rebase,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RebaseProgress {
    pub branch: String,
    pub original: String,
    pub onto: String,
    pub current: String,
    pub step: usize,
    pub total: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Start(Kind, RefSource),
    Continue(Kind),
    Abort(Kind),
    SkipRebase,
}
impl Request {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Start(k, _) | Self::Continue(k) | Self::Abort(k) => *k,
            Self::SkipRebase => Kind::Rebase,
        }
    }
    pub fn title(&self) -> &'static str {
        use Kind::*;
        match self {
            Self::Start(Merge, _) => "Merge Branch",
            Self::Start(CherryPick, _) => "Cherry-pick Commit",
            Self::Continue(Merge) => "Continue Merge",
            Self::Continue(CherryPick) => "Continue Cherry-pick",
            Self::Abort(Merge) => "Abort Merge",
            Self::Abort(CherryPick) => "Abort Cherry-pick",
            Self::Start(Rebase, _) => "Rebase Branch",
            Self::Continue(Rebase) => "Continue Rebase",
            Self::Abort(Rebase) => "Abort Rebase",
            Self::SkipRebase => "Skip Commit",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub request: Request,
    reviewed: Review,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Review {
    action: Request,
    root: PathBuf,
    dir: PathBuf,
    branch: String,
    head: String,
    label: String,
    raw: String,
    commit: String,
    outcome: String,
    fast_forward: bool,
    markers: u64,
    index: u64,
    files: u64,
    changes: Vec<Change>,
    rebase: Option<rebase::Snapshot>,
}

impl Plan {
    pub fn describe(&self) -> String {
        let r = &self.reviewed;
        let mut lines = vec![r.root.display().to_string()];
        if let Some(saved) = &r.rebase {
            let p = &saved.progress;
            lines.push(format!(
                "Rebasing {} · step {}/{}\nOriginal: {}\nOnto: {}\nCurrent HEAD: {}\nReplaying: {}",
                p.branch, p.step, p.total, p.original, p.onto, r.head, p.current
            ));
        } else {
            let (branch, source) = if r.action.kind() == Kind::Rebase {
                ("Rebase", "Onto")
            } else {
                ("Destination", "Source")
            };
            lines.push(format!("{branch}: {} · {}", r.branch, r.head));
            lines.push(if r.commit.starts_with(&r.label) {
                format!("{source}: {}", r.commit)
            } else {
                format!("{source}: {} · {}", r.label, r.commit)
            });
            if r.raw != r.commit {
                lines.push(format!("Tag object: {}", r.raw));
            }
        }
        lines.push(r.outcome.clone());
        for c in &r.changes {
            lines.push(format!(
                "{} · {}  {}",
                c.group.title(),
                c.kind,
                c.path.display()
            ));
        }
        lines.join("\n")
    }
}

pub(super) fn git(root: &Path) -> Command {
    let mut cmd = command(root);
    cmd.env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .env("GIT_EDITOR", ":")
        .env("GIT_SEQUENCE_EDITOR", ":")
        .env_remove("GIT_EXTERNAL_DIFF")
        .args([
            "--no-replace-objects",
            "-c",
            "submodule.recurse=false",
            "-c",
            "merge.autoStash=false",
            "-c",
            "rebase.autoStash=false",
            "-c",
            "rebase.updateRefs=false",
            "-c",
            "rerere.enabled=false",
            "-c",
            "log.showSignature=false",
        ]);
    cmd
}

fn read(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    output(git(root).args(args), false)
}

pub(super) fn oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64)
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && id.bytes().any(|c| c != b'0')
}

fn file(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(BUSY.into()),
    };
    if !meta.is_file() || meta.len() > limit {
        return Err(BUSY.into());
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut data))
        .map_err(|_| BUSY)?;
    if data.len() as u64 > limit {
        return Err(BUSY.into());
    }
    Ok(Some(data))
}

// Linked worktrees have private operation files alongside their own HEAD.
// Never consult the common repository's MERGE_HEAD for a linked checkout.
fn git_dir(root: &Path) -> Result<PathBuf, String> {
    let dot = root.join(".git");
    if fs::symlink_metadata(&dot).is_ok_and(|m| m.is_dir()) {
        return Ok(dot);
    }
    let data = file(&dot, 65536)?.ok_or(STALE)?;
    let path = std::str::from_utf8(&data)
        .map_err(|_| STALE)?
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("gitdir: ")
        .ok_or(STALE)?;
    let dir = root.join(path);
    if path.is_empty() || !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Err(STALE.into());
    }
    Ok(dir)
}

fn operation(dir: &Path, review: bool) -> Result<Option<(Kind, String)>, String> {
    if review && rebase::present(dir)? {
        return Ok(Some((Kind::Rebase, rebase::read_progress(dir)?.current)));
    }
    let merge = file(&dir.join("MERGE_HEAD"), 128)?;
    let pick = file(&dir.join("CHERRY_PICK_HEAD"), 128)?;
    // Fast path for the ordinary status refresh: no Git subprocess.
    if !review && merge.is_none() && pick.is_none() {
        return Ok(None);
    }
    for incompatible in [
        "REVERT_HEAD",
        "REBASE_HEAD",
        "rebase-apply",
        "sequencer",
        "MERGE_AUTOSTASH",
        "BISECT_LOG",
    ] {
        if !matches!(fs::symlink_metadata(dir.join(incompatible)),Err(e) if e.kind()==io::ErrorKind::NotFound)
        {
            return Err(BUSY.into());
        }
    }
    let (kind, raw) = match (merge, pick) {
        (None, None) => return Ok(None),
        (Some(id), None) => (Kind::Merge, id),
        (None, Some(id)) => (Kind::CherryPick, id),
        _ => return Err(BUSY.into()),
    };
    let id = std::str::from_utf8(&raw)
        .map_err(|_| BUSY)?
        .trim_end_matches(['\r', '\n']);
    if !oid(id) {
        return Err(BUSY.into());
    }
    Ok(Some((kind, id.into())))
}

pub(super) fn require_idle(root: &Path) -> Result<(), String> {
    if operation(&git_dir(root)?, true)?.is_some() {
        return Err("Finish the current Git operation before synchronizing.".into());
    }
    Ok(())
}

pub(super) fn active(root: &Path) -> Option<Kind> {
    let dir = git_dir(root).ok()?;
    if rebase::present(&dir).ok()? {
        return Some(Kind::Rebase);
    }
    operation(&dir, false).ok().flatten().map(|(kind, _)| kind)
}

pub(super) fn progress(root: &Path) -> Option<RebaseProgress> {
    rebase::read_progress(&git_dir(root).ok()?).ok()
}

fn stamp(value: impl std::hash::Hash) -> u64 {
    static KEY: OnceLock<RandomState> = OnceLock::new();
    KEY.get_or_init(RandomState::new).hash_one(value)
}

fn markers(dir: &Path) -> Result<u64, String> {
    let mut snapshot = Vec::new();
    for path in [
        "HEAD",
        "ORIG_HEAD",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REBASE_HEAD",
        "MERGE_MODE",
        "MERGE_MSG",
        "AUTO_MERGE",
    ] {
        snapshot.push(file(&dir.join(path), 4 * 1024 * 1024)?);
    }
    Ok(stamp(snapshot))
}

fn inspect_start(
    root: &Path,
    kind: Kind,
    head: &str,
    commit: &str,
    index: &[u8],
) -> Result<(String, bool, u64), String> {
    let mut bases = Vec::new();
    let (outcome, fast_forward) = match kind {
        Kind::Rebase => return crate::rebase_start::inspect(root, head, commit, index),
        Kind::Merge => {
            let ids = read(root, &["merge-base", "--all", head, commit])
                .map_err(|_| "The commits have no available common ancestor.")?;
            for base in std::str::from_utf8(&ids).map_err(|_| STALE)?.lines() {
                if !oid(base) || bases.len() >= 16 {
                    return Err(BUSY.into());
                }
                if base == commit {
                    return Err("The destination already contains this commit.".into());
                }
                bases.push(Some(base.to_owned()));
            }
            if bases.is_empty() {
                return Err("No common ancestor for this merge.".into());
            }
            let ff = bases.iter().any(|b| b.as_deref() == Some(head));
            if ff {
                (
                    "Fast-forward to the source commit and update the worktree without a merge commit."
                        .into(),
                    true,
                )
            } else {
                (
                    "Create a merge commit with two parents. Git will stop for any conflicts."
                        .into(),
                    false,
                )
            }
        }
        Kind::CherryPick => {
            bases.push(None);
            let explanation = crate::cherry_pick::check(root, commit)?;
            (explanation, false)
        }
    };
    let indexed: BTreeSet<_> = index
        .split(|b| *b == 0)
        .filter_map(|s| {
            let i = s.iter().position(|b| *b == b'\t')?;
            Some(&s[i + 1..])
        })
        .collect();
    let mut affected = BTreeSet::new();
    for base in bases {
        let mut cmd = git(root);
        cmd.args([
            "diff-tree",
            "--root",
            "-r",
            "--no-commit-id",
            "--name-only",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
        ]);
        if let Some(base) = base {
            cmd.arg(base);
        }
        let data = output(cmd.args([commit, "--"]), false)?;
        for item in data.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let path = crate::checked_path(
                std::str::from_utf8(item).map_err(|_| "Non-UTF8 incoming file path.")?,
            )?;
            if !indexed.contains(item)
                && !matches!(fs::symlink_metadata(root.join(&path)),Err(e) if e.kind()==io::ErrorKind::NotFound)
            {
                return Err(format!(
                    "Move this existing file before updating the worktree: {}",
                    path.display()
                ));
            }
            affected.insert(path);
        }
    }
    let hash = crate::stash::file_hash(root, affected.iter().map(|p| p.as_path()).collect())?;
    Ok((outcome, fast_forward, stamp((affected, hash))))
}

fn status(root: &Path) -> Result<Status, String> {
    crate::discovery::checked_root(root)?;
    crate::status_with(root, &mut git(root))
}

fn index(root: &Path) -> Result<Vec<u8>, String> {
    read(root, &["ls-files", "--stage", "-v", "-z"])
}

pub(super) fn prepare(
    root: &Path,
    request: &Request,
    branch: &str,
    head: &str,
) -> Result<Plan, String> {
    let now = status(root)?;
    if now.branch != branch || now.head != head {
        return Err(STALE.into());
    }
    if !oid(head) {
        return Err("Create the initial commit before merging, cherry-picking or rebasing.".into());
    }
    let dir = dunce::canonicalize(git_dir(root)?).map_err(|_| STALE)?;
    let op = operation(&dir, true)?;
    if op.as_ref().map(|(kind, _)| *kind) != now.operation {
        return Err(STALE.into());
    }
    let markers = markers(&dir)?;
    let staged = index(root)?;
    // Git prepends branch.<name>.mergeOptions to every merge invocation.
    // Never interpret unreviewed options as additional targets or flags.
    if request.kind() == Kind::Merge && !branch.starts_with("Detached · ") {
        let key = format!("branch.{branch}.mergeoptions");
        let options = output(git(root).args(["config", "--get-all", &key]), true)?;
        if !options.trim_ascii().is_empty() {
            return Err(
                "This branch has custom merge options. Review and run the merge in a terminal."
                    .into(),
            );
        }
    }
    let mut rebase = None;
    let (label, raw, commit, outcome, fast_forward, files) = match request {
        Request::Start(kind, source) => {
            if op.is_some() {
                return Err(BUSY.into());
            }
            if !now.changes.is_empty() {
                return Err("A clean worktree is required. Commit, stash or move local changes and untracked files first.".into());
            }
            if *kind == Kind::Rebase {
                rebase::check_start(root, branch, head)?;
            }
            let (label, raw, commit) = crate::branches::resolve_source(root, source)?;
            if !oid(&commit) {
                return Err(STALE.into());
            }
            let (outcome, fast, files) = inspect_start(root, *kind, head, &commit, &staged)?;
            (label, raw, commit, outcome, fast, files)
        }
        Request::Continue(Kind::Rebase) | Request::Abort(Kind::Rebase) | Request::SkipRebase => {
            let Some((Kind::Rebase, commit)) = op else {
                return Err("No merge-backend rebase is active.".into());
            };
            let (saved, outcome, files) = rebase::review(&dir, &now, request, &staged)?;
            if saved.progress.current != commit {
                return Err(STALE.into());
            }
            rebase = Some(saved);
            (
                "Replayed commit".to_owned(),
                commit.clone(),
                commit,
                outcome,
                false,
                files,
            )
        }
        Request::Continue(kind) | Request::Abort(kind) => {
            let Some((current, commit)) = op else {
                return Err("No matching Git operation is active.".into());
            };
            if current != *kind {
                return Err(BUSY.into());
            }
            // A merge records the pre-merge tip in ORIG_HEAD. A single
            // cherry-pick does not create it and aborts against HEAD. Its
            // pre-existing ORIG_HEAD is still covered by the marker snapshot.
            if *kind == Kind::Merge
                && file(&dir.join("ORIG_HEAD"), 128)?
                    .is_none_or(|bytes| bytes.trim_ascii() != head.as_bytes())
            {
                return Err("ORIG_HEAD no longer matches the pre-merge commit. Review the repository in a terminal.".into());
            }
            let label = match kind {
                Kind::Merge => "MERGE_HEAD",
                Kind::CherryPick => "CHERRY_PICK_HEAD",
                Kind::Rebase => unreachable!(),
            };
            let outcome = if matches!(request, Request::Continue(_)) {
                if now.changes.iter().any(|c| c.kind == 'U')
                    || !read(root, &["ls-files", "--unmerged", "-z"])?.is_empty()
                {
                    return Err("Resolve and stage every conflict before continuing.".into());
                }
                if *kind == Kind::CherryPick && now.staged().next().is_none() {
                    return Err("No changes remain to cherry-pick. Stage the resolution or abort the cherry-pick.".into());
                }
                if read(root, &["cat-file", "-t", &commit])?.trim_ascii() != b"commit" {
                    return Err(STALE.into());
                }
                format!(
                    "Complete the operation with the current commit message and all {} staged paths. Leave unstaged edits in place.",
                    now.staged().count()
                )
            } else {
                "Abort this operation and reset its changes. Conflict resolutions and staging progress will be lost.".into()
            };
            let files =
                crate::stash::files(root, &now.changes, crate::stash::Mode::IncludeUntracked)?;
            (
                label.to_owned(),
                commit.clone(),
                commit,
                outcome,
                false,
                files,
            )
        }
    };
    Ok(Plan {
        request: request.clone(),
        reviewed: Review {
            action: request.clone(),
            root: now.root,
            branch: now.branch,
            head: now.head,
            dir,
            label,
            raw,
            commit,
            outcome,
            fast_forward,
            markers,
            index: stamp(staged),
            files,
            changes: now.changes,
            rebase,
        },
    })
}

fn apply(root: &Path, r: &Review) -> Result<(), String> {
    match &r.action {
        Request::Start(Kind::Rebase, _) => crate::rebase_start::start(root, &r.commit),
        Request::Continue(Kind::Rebase) | Request::Abort(Kind::Rebase) | Request::SkipRebase => {
            rebase::apply(root, &r.dir, &r.action, r.rebase.as_ref().ok_or(STALE)?)
        }
        Request::Start(Kind::CherryPick, _) => crate::cherry_pick::start(root, &r.commit),
        Request::Start(Kind::Merge, _) => {
            let mode = if r.fast_forward {
                "--ff-only"
            } else {
                "--no-ff"
            };
            read(
                root,
                &[
                    "merge",
                    "--no-edit",
                    "--no-autostash",
                    "--no-overwrite-ignore",
                    "--no-squash",
                    "--commit",
                    mode,
                    "--strategy=ort",
                    "--",
                    &r.commit,
                ],
            )
            .map(|_| ())
        }
        Request::Continue(kind) | Request::Abort(kind) => {
            let verb = if *kind == Kind::Merge {
                "merge"
            } else {
                "cherry-pick"
            };
            let step = if matches!(r.action, Request::Continue(_)) {
                "--continue"
            } else {
                "--abort"
            };
            read(root, &[verb, step]).map(|_| ())
        }
    }
}

pub(super) fn execute(root: &Path, plan: &Plan) -> Result<(Status, Option<String>), String> {
    let r = &plan.reviewed;
    if root != r.root
        || plan.request != r.action
        || prepare(root, &plan.request, &r.branch, &r.head)?.reviewed != *r
    {
        return Err(STALE.into());
    }
    let result = apply(root, r);
    let now = status(root)?;
    // A conflict is a committed change to the worktree and index even
    // though the Git process returned nonzero. Publish that state to the UI.
    if now.changes.iter().any(|c| c.kind == 'U') {
        let detail = "Git stopped with conflicts. Resolve and stage each file before continuing, or abort the operation.";
        return Ok((now, Some(detail.into())));
    }
    if let Err(error) = result {
        if now.branch == r.branch
            && now.head == r.head
            && now.changes == r.changes
            && markers(&r.dir).ok() == Some(r.markers)
            && index(root).map(stamp).ok() == Some(r.index)
        {
            return Err(error);
        }
        return Ok((
            now,
            Some(format!(
                "Git stopped after updating the repository. Review the current state. {error}"
            )),
        ));
    }
    let warning = now.operation.map(|_| {
        "The operation is still active. Review the index and worktree before continuing.".to_owned()
    });
    Ok((now, warning))
}
