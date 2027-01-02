//! Reviewed stash operations for a single worktree.
use crate::{Change, Group, Status, command, output};
use std::{
    collections::{BTreeSet, hash_map::RandomState},
    fs,
    hash::{BuildHasher, Hash, Hasher},
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

#[cfg(test)]
#[path = "stash_tests.rs"]
mod tests;

const CHANGED: &str =
    "The repository, HEAD, stash list, index or files changed. Refresh and review again.";
const INVALID: &str = "Unable to verify the complete Git stash list.";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    pub index: usize,
    pub oid: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Tracked,
    IncludeUntracked,
    Staged,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Request {
    Save(Mode, String),
    Apply(Entry),
    Pop(Entry),
    Drop(Entry),
    DropAll(Vec<Entry>),
}
impl Request {
    pub fn writing(&self) -> bool {
        !matches!(self, Self::Drop(_) | Self::DropAll(_))
    }
    pub fn title(&self) -> &'static str {
        match self {
            Self::Save(Mode::Tracked, _) => "Stash Changes",
            Self::Save(Mode::IncludeUntracked, _) => "Stash Including Untracked",
            Self::Save(Mode::Staged, _) => "Stash Staged Changes",
            Self::Apply(_) => "Apply Stash",
            Self::Pop(_) => "Pop Stash",
            Self::Drop(_) => "Drop Stash",
            Self::DropAll(_) => "Drop All Stashes",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    root: PathBuf,
    branch: String,
    head: String,
    entries: Vec<Entry>,
    changes: Vec<Change>,
    index: u64,
    files: u64,
    request: u64,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub request: Request,
    reviewed: Snapshot,
}

fn short(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

fn label(row: &Entry) -> String {
    format!(
        "stash@{{{}}} · {} · {}",
        row.index,
        short(&row.oid),
        row.message
    )
}

fn included(mode: Mode, change: &Change) -> bool {
    match mode {
        Mode::Tracked => change.group != Group::Untracked,
        Mode::IncludeUntracked => true,
        Mode::Staged => change.group == Group::Staged,
    }
}

impl Plan {
    pub fn describe(&self) -> String {
        let now = &self.reviewed;
        let mut lines = vec![
            now.root.display().to_string(),
            format!("{} · {}", now.branch, short(&now.head)),
        ];
        match &self.request {
            Request::Save(mode, message) => {
                lines.push(match mode{
                    Mode::Tracked=>"Save staged and unstaged changes. Leave untracked files in place.",
                    Mode::IncludeUntracked=>"Save staged, unstaged and untracked files. Leave ignored files in place.",
                    Mode::Staged=>"Save staged changes only. Overlapping edits may prevent Git from removing them.",
                }.into());
                if !message.trim().is_empty() {
                    lines.push(message.trim().to_owned());
                }
                for c in now.changes.iter().filter(|c| included(*mode, c)) {
                    let path = match c.previous() {
                        Some(old) => format!("{} → {}", old.display(), c.path.display()),
                        None => c.path.display().to_string(),
                    };
                    lines.push(format!("{} · {}  {path}", c.group.title(), c.kind));
                }
            }
            Request::Apply(row) | Request::Pop(row) => {
                lines.push(label(row));
                lines.push("Restore both staged and unstaged changes (--index).".into());
                let intent = if matches!(self.request, Request::Pop(_)) {
                    "Remove the stash only after a successful apply. Conflicts keep the stash."
                } else {
                    "Keep the stash. Conflicts may require manual resolution."
                };
                lines.push(intent.into());
            }
            Request::Drop(row) => {
                lines.push(label(row));
                lines.push("Permanently remove this stash without applying its changes.".into());
            }
            Request::DropAll(entries) => {
                lines.push(format!(
                    "Permanently remove all {} stashes in this repository without applying them.",
                    entries.len()
                ));
                lines.extend(entries.iter().map(label));
            }
        }
        lines.join("\n")
    }
}

pub(super) fn git(root: &Path) -> Command {
    let mut cmd = command(root);
    cmd.env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_EXTERNAL_DIFF")
        .args([
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "submodule.recurse=false",
            "-c",
            "stash.index=false",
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

pub(crate) const STASH_LIST_ARGS: [&str; 7] = [
    "stash",
    "list",
    "--no-patch",
    "--no-color",
    "--no-decorate",
    "--no-notes",
    "--format=%H%x09%gs",
];

pub(crate) fn parse_list(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let mut result = Vec::new();
    for (index, line) in std::str::from_utf8(bytes)
        .map_err(|_| INVALID)?
        .lines()
        .enumerate()
    {
        let (oid, message) = line.split_once('\t').ok_or(INVALID)?;
        if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(INVALID.into());
        }
        result.push(Entry {
            index,
            oid: oid.to_owned(),
            message: message.replace(char::is_control, " "),
        });
    }
    Ok(result)
}

pub fn list(root: &Path) -> Result<Vec<Entry>, String> {
    crate::discovery::checked_root(root)?;
    // Reject a symbolic refs/stash, including a dangling one, before
    // running a command which might dereference it.
    if !output(
        git(root).args(["symbolic-ref", "--quiet", "refs/stash"]),
        true,
    )?
    .is_empty()
    {
        return Err("Cannot manage a symbolic stash reference.".into());
    }
    let bytes = read(root, &STASH_LIST_ARGS)?;
    parse_list(&bytes)
}

fn key() -> &'static RandomState {
    static KEY: OnceLock<RandomState> = OnceLock::new();
    KEY.get_or_init(RandomState::new)
}

// Git status does not distinguish a second edit to an already dirty file.
// Stream the actual bytes (including binary/untracked files) without running
// a diff driver, invoking filters or storing file contents in the review.
pub(super) fn files(root: &Path, changes: &[Change], mode: Mode) -> Result<u64, String> {
    let mut paths = BTreeSet::new();
    for c in changes.iter().filter(|c| included(mode, c)) {
        paths.insert(c.path.as_path());
        paths.extend(c.previous());
    }
    file_hash(root, paths)
}

pub(super) fn file_hash(root: &Path, paths: BTreeSet<&Path>) -> Result<u64, String> {
    let mut hash = key().build_hasher();
    let mut buf = [0; 64 * 1024];
    for path in paths {
        path.hash(&mut hash);
        let full = root.join(path);
        let meta = match fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                hash.write_u8(0);
                continue;
            }
            Err(_) => return Err(format!("Cannot verify {}.", path.display())),
        };
        let parent = full.parent().ok_or(CHANGED)?;
        if !dunce::canonicalize(parent).is_ok_and(|p| p == parent) {
            return Err("Cannot stash a file through a linked directory.".into());
        }
        if meta.is_symlink() {
            hash.write_u8(1);
            fs::read_link(&full).map_err(|_| CHANGED)?.hash(&mut hash);
        } else if meta.is_file() {
            hash.write_u8(2);
            hash.write_u64(meta.len());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                hash.write_u32(meta.permissions().mode());
            }
            let mut file = fs::File::open(&full).map_err(|_| CHANGED)?;
            let mut left = meta.len();
            while left > 0 {
                let count = left.min(buf.len() as u64) as usize;
                file.read_exact(&mut buf[..count]).map_err(|_| CHANGED)?;
                hash.write(&buf[..count]);
                left -= count as u64;
            }
            if file.read(&mut buf[..1]).map_err(|_| CHANGED)? != 0 {
                return Err(CHANGED.into());
            }
        } else {
            return Err(format!(
                "Cannot stash a nested repository or special file: {}",
                path.display()
            ));
        }
    }
    Ok(hash.finish())
}

fn index(root: &Path) -> Result<Vec<u8>, String> {
    read(root, &["ls-files", "--stage", "-z"])
}

fn check_restore(root: &Path, entry: &Entry, index: &[u8]) -> Result<(), String> {
    // A clean porcelain status can still hide an ignored file which would
    // be replaced by a tracked addition from the stash.
    let tracked: BTreeSet<_> = index
        .split(|b| *b == 0)
        .filter_map(|row| {
            let sep = row.iter().position(|b| *b == b'\t')?;
            Some(&row[sep + 1..])
        })
        .collect();
    let affected = read(
        root,
        &[
            "stash",
            "show",
            "--include-untracked",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-z",
            &entry.oid,
        ],
    )?;
    // A staged addition removed again on disk is absent from stash show.
    let staged = read(
        root,
        &[
            "diff-tree",
            "-r",
            "--no-commit-id",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-z",
            &format!("{}^1", entry.oid),
            &format!("{}^2", entry.oid),
            "--",
        ],
    )?;
    for bytes in [affected, staged]
        .iter()
        .flat_map(|data| data.split(|b| *b == 0))
        .filter(|s| !s.is_empty())
    {
        if tracked.contains(bytes) {
            continue;
        }
        let path =
            crate::checked_path(std::str::from_utf8(bytes).map_err(|_| "Invalid stash path.")?)?;
        if !matches!(fs::symlink_metadata(root.join(&path)),Err(e) if e.kind()==io::ErrorKind::NotFound)
        {
            return Err(format!(
                "Move the existing file before applying the stash: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn check_workspace(root: &Path, status: &Status) -> Result<(), String> {
    if status.head == "(initial)" || status.head.is_empty() {
        return Err("Create a commit before using stashes in this worktree.".into());
    }
    if status.changes.iter().any(|c| c.kind == 'U') {
        return Err("Resolve the current conflicts before using a stash.".into());
    }
    let dir = read(root, &["rev-parse", "--absolute-git-dir"])?;
    let dir = Path::new(
        std::str::from_utf8(&dir)
            .map_err(|_| CHANGED)?
            .trim_end_matches(['\r', '\n']),
    );
    if !dir.is_absolute()
        || [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
        ]
        .iter()
        .any(|file| dir.join(file).try_exists().unwrap_or(true))
    {
        return Err("Finish the current Git operation before using a stash.".into());
    }
    Ok(())
}

fn check_save(now: &Status, mode: Mode, message: &str) -> Result<u64, String> {
    if message.len() > 4096 || message.chars().any(char::is_control) {
        return Err("Enter a single-line stash message up to 4096 bytes.".into());
    }
    if !now.changes.iter().any(|c| included(mode, c)) {
        return Err(match mode {
            Mode::Tracked => "No tracked changes to stash.",
            Mode::IncludeUntracked => "No changes to stash.",
            Mode::Staged => "No staged changes to stash.",
        }
        .into());
    }
    // A hard reset inside stash push may overwrite a file recreated at a
    // staged deletion's original path, even when that file is ignored.
    for change in now.staged() {
        let removed = if change.kind == 'D' {
            Some(change.path.as_path())
        } else {
            change.previous()
        };
        if let Some(path) = removed
            && !matches!(fs::symlink_metadata(now.root.join(path)),Err(e) if e.kind()==io::ErrorKind::NotFound)
        {
            return Err(format!(
                "Move the replacement file before stashing: {}",
                path.display()
            ));
        }
    }
    files(&now.root, &now.changes, mode)
}

pub fn prepare(root: &Path, request: &Request, branch: &str, head: &str) -> Result<Plan, String> {
    crate::discovery::checked_root(root)?;
    let now = crate::status_with(root, &mut git(root))?;
    if now.branch != branch || now.head != head {
        return Err(CHANGED.into());
    }
    if request.writing() {
        check_workspace(root, &now)?;
    }
    let staged = index(root)?;
    let entries = list(root)?;
    let files = match request {
        Request::Save(mode, message) => check_save(&now, *mode, message)?,
        Request::DropAll(expected) => {
            if entries.is_empty() || expected != &entries {
                return Err(CHANGED.into());
            }
            0
        }
        Request::Apply(row) | Request::Pop(row) | Request::Drop(row) => {
            if entries.get(row.index) != Some(row) {
                return Err(CHANGED.into());
            }
            if request.writing() {
                if !now.changes.is_empty() {
                    return Err("Apply requires a clean worktree. Commit, stash or move local changes and untracked files first.".into());
                }
                check_restore(root, row, &staged)?;
            }
            0
        }
    };
    Ok(Plan {
        request: request.clone(),
        reviewed: Snapshot {
            root: now.root,
            branch: now.branch,
            head: now.head,
            changes: now.changes,
            entries,
            index: key().hash_one(staged),
            files,
            request: key().hash_one(request),
        },
    })
}

fn remove(root: &Path, before: &Snapshot, one: Option<&Entry>) -> Result<(), String> {
    let now = crate::status_with(root, &mut git(root))?;
    if now.branch != before.branch || now.head != before.head || list(root)? != before.entries {
        return Err(CHANGED.into());
    }
    if let Some(row) = one
        && before.entries.len() > 1
    {
        // Git identifies a reflog slot by ordinal, not by object ID. Only
        // issue this command immediately after checking the complete list.
        read(
            root,
            &[
                "stash",
                "drop",
                "--quiet",
                &format!("refs/stash@{{{}}}", row.index),
            ],
        )?;
    } else {
        let tip = before.entries.first().ok_or(CHANGED)?;
        read(
            root,
            &["update-ref", "--no-deref", "-d", "refs/stash", &tip.oid],
        )?;
    }
    Ok(())
}

fn save(root: &Path, mode: Mode, message: &str) -> Result<(), String> {
    let mut cmd = git(root);
    // There are no user-supplied paths here. Git's own cleanup uses a
    // pathspec which must be interpreted, or push -u can silently leave
    // every untracked file on disk despite returning success.
    cmd.args(["--no-literal-pathspecs", "stash", "push", "--quiet"]);
    match mode {
        Mode::Tracked => {}
        Mode::IncludeUntracked => {
            cmd.arg("--include-untracked");
        }
        Mode::Staged => {
            cmd.arg("--staged");
        }
    }
    if !message.trim().is_empty() {
        cmd.args(["--message", message.trim()]);
    }
    output(&mut cmd, false).map(|_| ())
}

fn after(root: &Path) -> Result<Status, String> {
    crate::discovery::checked_root(root)?;
    crate::status_with(root, &mut git(root))
}

fn warning(status: Status, message: &str) -> Result<(Status, Option<String>), String> {
    Ok((status, Some(message.to_owned())))
}

pub fn execute(root: &Path, plan: &Plan) -> Result<(Status, Option<String>), String> {
    let before = &plan.reviewed;
    if root != before.root
        || key().hash_one(&plan.request) != before.request
        || prepare(root, &plan.request, &before.branch, &before.head)?.reviewed != *before
    {
        return Err(CHANGED.into());
    }
    match &plan.request {
        Request::Save(mode, message) => {
            let result = save(root, *mode, message);
            let now = after(root)?;
            let entries = list(root);
            // Inserting a new stash shifts every previous ordinal by one.
            let added = entries.as_ref().is_ok_and(|v| {
                v.len() == before.entries.len() + 1
                    && v[1..]
                        .iter()
                        .zip(&before.entries)
                        .all(|(a, b)| a.oid == b.oid && a.message == b.message)
            });
            if result.is_ok() && added && !now.changes.iter().any(|c| included(*mode, c)) {
                return Ok((now, None));
            }
            if added {
                return warning(
                    now,
                    "Git saved the stash but could not remove all changes. Review the remaining files and index before retrying.",
                );
            }
            if now.changes != before.changes
                || entries.as_ref() != Ok(&before.entries)
                || files(root, &now.changes, *mode).ok() != Some(before.files)
                || index(root).map(|i| key().hash_one(i)).ok() != Some(before.index)
            {
                return warning(
                    now,
                    "The stash list, files or index changed during the save. Review them before retrying.",
                );
            }
            result?;
            Err("Git did not create a stash.".into())
        }
        Request::Apply(row) | Request::Pop(row) => {
            // Apply by the approved immutable object, never by a movable
            // reflog index. A pop can remove an entry only after success.
            // A net-zero file diff can still carry unique staged content.
            // Never drop that snapshot after a worktree-only restore.
            let result = read(root, &["stash", "apply", "--index", "--quiet", &row.oid]);
            let now = after(root)?;
            if now.changes.iter().any(|c| c.kind == 'U') {
                return warning(
                    now,
                    "Stash applied with conflicts. The stash was kept. Resolve the conflicts before continuing.",
                );
            }
            if let Err(error) = result {
                if !now.changes.is_empty()
                    || index(root).map(|i| key().hash_one(i)).ok() != Some(before.index)
                {
                    return warning(
                        now,
                        "Git only applied part of the stash. The stash was kept. Review the worktree and index.",
                    );
                }
                return Err(error);
            }
            if matches!(plan.request, Request::Pop(_)) && remove(root, before, Some(row)).is_err() {
                return warning(
                    after(root)?,
                    "Changes applied. Could not safely drop the stash. Review the stash list before deleting anything.",
                );
            }
            Ok((now, None))
        }
        Request::Drop(row) => {
            remove(root, before, Some(row))?;
            Ok((after(root)?, None))
        }
        Request::DropAll(_) => {
            remove(root, before, None)?;
            Ok((after(root)?, None))
        }
    }
}
