//! The merge backend persists per-worktree state. Only the small progress
//! files are read by status; validating replay instructions belongs to review.
use super::*;
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "rebase_state_tests.rs"]
mod tests;

const UNSUPPORTED: &str =
    "Only a linear rebase paused on a pick is supported. Inspect the operation in a terminal.";
const MOVED: &str = "The original branch moved or is no longer a direct local branch. Review the rebase in a terminal.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub(super) progress: RebaseProgress,
    state: u64,
}

pub(super) fn present(dir: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(dir.join("rebase-merge")) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        _ => Err(UNSUPPORTED.into()),
    }
}

fn field(dir: &Path, name: &str) -> Result<Option<String>, String> {
    file(&dir.join(name), 4096)?
        .map(|raw| {
            let value = std::str::from_utf8(&raw)
                .map_err(|_| UNSUPPORTED)?
                .trim_end_matches(['\r', '\n']);
            if value.is_empty() || value.chars().any(char::is_control) {
                return Err(UNSUPPORTED.into());
            }
            Ok(value.to_owned())
        })
        .transpose()
}

pub(super) fn read_progress(dir: &Path) -> Result<RebaseProgress, String> {
    if !present(dir)? {
        return Err(UNSUPPORTED.into());
    }
    let state = dir.join("rebase-merge");
    let required = |name| field(&state, name)?.ok_or_else(|| UNSUPPORTED.to_owned());
    let head = required("head-name")?;
    let branch = head
        .strip_prefix("refs/heads/")
        .filter(|s| !s.is_empty())
        .ok_or(UNSUPPORTED)?
        .to_owned();
    let original = required("orig-head")?;
    let onto = required("onto")?;
    let current = match (field(&state, "stopped-sha")?, field(dir, "REBASE_HEAD")?) {
        (Some(a), Some(b)) if a != b => return Err(STALE.into()),
        (Some(id), _) | (_, Some(id)) => id,
        _ => return Err(UNSUPPORTED.into()),
    };
    let step = required("msgnum")?
        .parse::<usize>()
        .map_err(|_| UNSUPPORTED)?;
    let total = required("end")?.parse::<usize>().map_err(|_| UNSUPPORTED)?;
    if step == 0
        || step > total
        || ![&original, &onto, &current]
            .iter()
            .all(|id| oid(id) && id.len() == original.len())
    {
        return Err(UNSUPPORTED.into());
    }
    Ok(RebaseProgress {
        branch,
        original,
        onto,
        current,
        step,
        total,
    })
}

fn verify_branch(root: &Path, branch: &str, original: &str) -> Result<(), String> {
    let name = format!("refs/heads/{branch}");
    read(root, &["check-ref-format", &name]).map_err(|_| MOVED)?;
    if !output(
        git(root).args(["symbolic-ref", "--quiet", "--no-recurse", &name]),
        true,
    )?
    .is_empty()
        || read(root, &["show-ref", "--verify", "--hash", "--", &name])
            .map_err(|_| MOVED)?
            .trim_ascii()
            != original.as_bytes()
    {
        return Err(MOVED.into());
    }
    Ok(())
}

pub(super) fn check_start(root: &Path, branch: &str, head: &str) -> Result<(), String> {
    let current = output(
        git(root).args(["symbolic-ref", "--quiet", "--no-recurse", "HEAD"]),
        true,
    )?;
    if current.trim_ascii() != format!("refs/heads/{branch}").as_bytes() {
        return Err("Switch to a local branch before rebasing.".into());
    }
    verify_branch(root, branch, head)
}

type Files = BTreeMap<String, Vec<u8>>;

fn capture(dir: &Path) -> Result<Files, String> {
    for marker in [
        "MERGE_HEAD",
        "MERGE_AUTOSTASH",
        "REVERT_HEAD",
        "sequencer",
        "rebase-apply",
        "BISECT_LOG",
    ] {
        if !matches!(fs::symlink_metadata(dir.join(marker)),Err(e) if e.kind()==io::ErrorKind::NotFound)
        {
            return Err(UNSUPPORTED.into());
        }
    }
    if !present(dir)? {
        return Err(STALE.into());
    }
    let mut remaining = 32 * 1024 * 1024;
    let mut snapshot = Files::new();
    for entry in fs::read_dir(dir.join("rebase-merge")).map_err(|_| UNSUPPORTED)? {
        let entry = entry.map_err(|_| UNSUPPORTED)?;
        let name = entry.file_name().into_string().map_err(|_| UNSUPPORTED)?;
        if snapshot.len() >= 96
            || name.ends_with(".lock")
            || matches!(
                name.as_str(),
                "autostash"
                    | "update-refs"
                    | "refs-to-delete"
                    | "amend"
                    | "squash-onto"
                    | "message-squash"
                    | "message-fixup"
                    | "current-fixups"
                    | "strategy_opts"
                    | "strategy-opts"
                    | "rebase-merges"
            )
        {
            return Err(UNSUPPORTED.into());
        }
        let data = file(&entry.path(), remaining)?.ok_or(STALE)?;
        if name == "strategy" && data.trim_ascii() != b"ort" {
            return Err(UNSUPPORTED.into());
        }
        remaining -= data.len() as u64;
        snapshot.insert(name, data);
    }
    Ok(snapshot)
}

// Parse only the command and ID. Commit subjects are opaque, and a word
// such as "exec" there must never be interpreted as another instruction.
fn picks(data: &[u8]) -> Result<Vec<&str>, String> {
    if data.contains(&0) {
        return Err(UNSUPPORTED.into());
    }
    let mut ids = Vec::new();
    for line in data.split(|b| *b == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let mut words = line
            .split(u8::is_ascii_whitespace)
            .filter(|w| !w.is_empty());
        let verb = words.next().ok_or(UNSUPPORTED)?;
        if verb != b"pick" && verb != b"p" {
            return Err(UNSUPPORTED.into());
        }
        let id = std::str::from_utf8(words.next().ok_or(UNSUPPORTED)?).map_err(|_| UNSUPPORTED)?;
        if !oid(id) || ids.len() >= 100_000 {
            return Err(UNSUPPORTED.into());
        }
        ids.push(id);
    }
    Ok(ids)
}

fn check_sequence(
    root: &Path,
    head: &str,
    p: &RebaseProgress,
    data: &Files,
) -> Result<Vec<u8>, String> {
    let done = picks(data.get("done").ok_or(UNSUPPORTED)?)?;
    let todo = picks(data.get("git-rebase-todo").ok_or(UNSUPPORTED)?)?;
    if done.len() != p.step
        || todo.len() + done.len() != p.total
        || done.last().copied() != Some(p.current.as_str())
    {
        return Err(UNSUPPORTED.into());
    }
    // The ordinary backend may omit patch-equivalent commits. Every listed
    // pick must still come from the original branch, in its original order.
    let range = format!("{}..{}", p.onto, p.original);
    let original = read(
        root,
        &[
            "rev-list",
            "--reverse",
            "--topo-order",
            "--no-merges",
            &range,
            "--",
        ],
    )?;
    let mut order = original.split(|b| *b == b'\n').map(|s| s.trim_ascii());
    for id in done.iter().chain(&todo) {
        if !order.any(|actual| actual == id.as_bytes()) {
            return Err(UNSUPPORTED.into());
        }
    }
    read(root, &["merge-base", "--is-ancestor", &p.onto, head]).map_err(|_| STALE)?;
    let replayed = read(
        root,
        &["rev-list", "--count", &format!("{}..{head}", p.onto), "--"],
    )?;
    let count = std::str::from_utf8(replayed.trim_ascii())
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or(STALE)?;
    if count >= p.step {
        return Err("Unexpected commits appeared on the detached rebase HEAD.".into());
    }
    let mut input = Vec::new();
    for id in todo {
        input.extend_from_slice(id.as_bytes());
        input.push(b'\n');
    }
    Ok(input)
}

fn affected(
    now: &Status,
    index: &[u8],
    p: &RebaseProgress,
    action: &Request,
    todo: Vec<u8>,
) -> Result<u64, String> {
    let root = &now.root;
    let mut paths = BTreeSet::new();
    for c in &now.changes {
        paths.insert(c.path.clone());
        if let Some(old) = c.previous() {
            paths.insert(old.to_owned());
        }
    }
    let mut cmd = git(root);
    cmd.args([
        "diff-tree",
        "--no-commit-id",
        "--root",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--name-only",
        "-r",
        "-z",
    ]);
    let changes = if matches!(action, Request::Abort(_)) {
        output(
            cmd.args([now.head.as_str(), p.original.as_str(), "--"]),
            false,
        )?
    } else if todo.is_empty() {
        Vec::new()
    } else {
        crate::communicate(cmd.arg("--stdin"), false, Some(todo))?
    };
    let removed = read(
        root,
        &[
            "diff",
            "--cached",
            "--diff-filter=D",
            "--no-renames",
            "--name-only",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--",
        ],
    )?;
    crate::rebase_start::review_paths(root, index, [changes.as_slice(), removed.as_slice()], paths)
}

pub(super) fn review(
    dir: &Path,
    now: &Status,
    request: &Request,
    index: &[u8],
) -> Result<(Snapshot, String, u64), String> {
    let p = read_progress(dir)?;
    if now.rebase.as_ref() != Some(&p)
        || field(dir, "HEAD")?.as_deref() != Some(now.head.as_str())
        || field(dir, "CHERRY_PICK_HEAD")?.is_some_and(|id| id != p.current)
    {
        return Err(STALE.into());
    }
    verify_branch(&now.root, &p.branch, &p.original)?;
    let data = capture(dir)?;
    let todo = check_sequence(&now.root, &now.head, &p, &data)?;
    let outcome = match request {
        Request::Continue(Kind::Rebase) => {
            if now.changes.iter().any(|c| c.group == crate::Group::Changes)
                || !read(&now.root, &["ls-files", "--unmerged", "-z"])?.is_empty()
            {
                return Err("Resolve and stage all conflicts and edits before continuing.".into());
            }
            if now.staged().next().is_none() {
                return Err(
                    "No staged changes remain. Skip this commit or abort the rebase.".into(),
                );
            }
            "Commit the staged resolution and replay the remaining commits."
        }
        Request::SkipRebase => {
            "Skip this commit. Its changes, staged edits and conflict resolutions will be lost."
        }
        Request::Abort(Kind::Rebase) => {
            "Return to the original branch and commit. Replayed commits and resolution progress will be lost."
        }
        _ => return Err(UNSUPPORTED.into()),
    };
    let files = affected(now, index, &p, request, todo)?;
    Ok((
        Snapshot {
            progress: p,
            state: stamp(data),
        },
        outcome.to_owned(),
        files,
    ))
}

pub(super) fn apply(
    root: &Path,
    dir: &Path,
    request: &Request,
    saved: &Snapshot,
) -> Result<(), String> {
    let option = match request {
        Request::Continue(Kind::Rebase) => "--continue",
        Request::SkipRebase => "--skip",
        Request::Abort(Kind::Rebase) => "--abort",
        _ => return Err(UNSUPPORTED.into()),
    };
    verify_branch(root, &saved.progress.branch, &saved.progress.original)?;
    if read_progress(dir)? != saved.progress || stamp(capture(dir)?) != saved.state {
        return Err(STALE.into());
    }
    read(root, &["rebase", option]).map(|_| ())
}
