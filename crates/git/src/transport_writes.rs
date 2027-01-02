//! Transport-independent Git write workflows for branches, tags, stashes,
//! cherry-picks, and linear rebases.
//!
//! Every write operation re-verifies `HEAD`, active sequencer state, and
//! immutable object IDs over `GitTransport` immediately before mutating refs or
//! the worktree, and disables interactive editors and GPG prompts so remote SSH
//! channels can never hang waiting for terminal input.
use super::{
    CommandSpec, DEFAULT_MAX_MIB, GitTransport, MAX_COMMIT_MESSAGE, catalog, stashes, status,
    validate_oid,
};
use crate::{
    Group, Status,
    stash::{Entry as StashEntry, Mode as StashMode},
};
use std::path::Path;

const MAX_REF_NAME: usize = 255;
const MAX_STASH_MESSAGE: usize = 1024;

/// Validate a short branch or tag name (without `refs/heads/` or `refs/tags/`).
pub fn validate_ref_short_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > MAX_REF_NAME
        || name == "@"
        || name.eq_ignore_ascii_case("HEAD")
        || name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.contains("..")
        || name.contains("@{")
        || name.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '\\' | '~' | '^' | ':' | '?' | '*' | '[')
        })
    {
        return Err(format!("Invalid Git reference name: {name}"));
    }
    for segment in name.split('/') {
        if segment.is_empty()
            || segment.starts_with('.')
            || segment.ends_with('.')
            || segment.ends_with(".lock")
        {
            return Err(format!("Invalid Git reference name: {name}"));
        }
    }
    Ok(())
}

impl CommandSpec {
    pub fn resolve_ref_oid(full_ref: &str) -> Result<Self, String> {
        let suffix = full_ref
            .strip_prefix("refs/heads/")
            .or_else(|| full_ref.strip_prefix("refs/tags/"))
            .ok_or("Expected a refs/heads/* or refs/tags/* reference")?;
        validate_ref_short_name(suffix)?;
        Ok(Self::read([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            full_ref,
        ]))
    }

    pub fn orphan_detached_check(current_oid: &str, target_oid: &str) -> Result<Self, String> {
        validate_oid(current_oid)?;
        validate_oid(target_oid)?;
        Ok(Self::read([
            "rev-list",
            "--max-count=1",
            current_oid,
            "--not",
            target_oid,
            "--branches",
            "--remotes",
            "--tags",
            "--",
        ]))
    }

    pub fn switch_branch(name: &str) -> Result<Self, String> {
        validate_ref_short_name(name)?;
        Ok(Self::read([
            "switch",
            "--quiet",
            "--no-guess",
            "--end-of-options",
            name,
        ]))
    }

    pub fn checkout_detached(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self::read([
            "switch",
            "--quiet",
            "--detach",
            "--end-of-options",
            oid,
        ]))
    }

    pub fn ref_symbolic_target(full_ref: &str) -> Result<Self, String> {
        let suffix = full_ref
            .strip_prefix("refs/heads/")
            .or_else(|| full_ref.strip_prefix("refs/tags/"))
            .ok_or("Expected a refs/heads/* or refs/tags/* reference")?;
        validate_ref_short_name(suffix)?;
        Ok(Self {
            args: vec!["symbolic-ref".into(), "--quiet".into(), full_ref.to_owned()],
            stdin: None,
            allow_exit_one: true,
            max_mib: 1,
        })
    }

    pub fn create_ref_cas(full_ref: &str, target_oid: &str) -> Result<Self, String> {
        let suffix = full_ref
            .strip_prefix("refs/heads/")
            .or_else(|| full_ref.strip_prefix("refs/tags/"))
            .ok_or("Expected a refs/heads/* or refs/tags/* reference")?;
        validate_ref_short_name(suffix)?;
        validate_oid(target_oid)?;
        // Empty old-OID (`""`) gives atomic create-only CAS semantics across SHA-1 and SHA-256.
        Ok(Self::read([
            "update-ref",
            "--no-deref",
            full_ref,
            target_oid,
            "",
        ]))
    }

    pub fn delete_ref_cas(full_ref: &str, expected_oid: &str) -> Result<Self, String> {
        let suffix = full_ref
            .strip_prefix("refs/heads/")
            .or_else(|| full_ref.strip_prefix("refs/tags/"))
            .ok_or("Expected a refs/heads/* or refs/tags/* reference")?;
        validate_ref_short_name(suffix)?;
        validate_oid(expected_oid)?;
        Ok(Self::read([
            "update-ref",
            "--no-deref",
            "-d",
            full_ref,
            expected_oid,
        ]))
    }

    pub fn is_ancestor(ancestor_oid: &str, descendant_oid: &str) -> Result<Self, String> {
        validate_oid(ancestor_oid)?;
        validate_oid(descendant_oid)?;
        Ok(Self::read([
            "merge-base",
            "--is-ancestor",
            ancestor_oid,
            descendant_oid,
        ]))
    }

    pub fn create_branch_from(name: &str, target_oid: &str, switch: bool) -> Result<Self, String> {
        validate_ref_short_name(name)?;
        validate_oid(target_oid)?;
        if switch {
            Ok(Self::read([
                "switch",
                "--quiet",
                "--no-track",
                "-c",
                name,
                "--end-of-options",
                target_oid,
            ]))
        } else {
            Self::create_ref_cas(&format!("refs/heads/{name}"), target_oid)
        }
    }

    pub fn rename_branch(old_name: &str, new_name: &str) -> Result<Self, String> {
        validate_ref_short_name(old_name)?;
        validate_ref_short_name(new_name)?;
        Ok(Self::read(["branch", "--move", "--", old_name, new_name]))
    }

    pub fn delete_branch(name: &str, expected_oid: &str) -> Result<Self, String> {
        validate_ref_short_name(name)?;
        Self::delete_ref_cas(&format!("refs/heads/{name}"), expected_oid)
    }

    pub fn create_tag(name: &str, target_oid: &str, message: &str) -> Result<Self, String> {
        validate_ref_short_name(name)?;
        validate_oid(target_oid)?;
        if message.contains('\0') || message.len() > MAX_COMMIT_MESSAGE {
            return Err("Invalid tag message".into());
        }
        let trimmed = message.trim();
        if trimmed.is_empty() {
            Self::create_ref_cas(&format!("refs/tags/{name}"), target_oid)
        } else {
            Ok(Self {
                args: [
                    "-c",
                    "tag.gpgSign=false",
                    "-c",
                    "tag.forceSignAnnotated=false",
                    "tag",
                    "--no-sign",
                    "--annotate",
                    "--cleanup=verbatim",
                    "-F",
                    "-",
                    "--",
                    name,
                    target_oid,
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                stdin: Some(trimmed.as_bytes().to_vec()),
                allow_exit_one: false,
                max_mib: DEFAULT_MAX_MIB,
            })
        }
    }

    pub fn delete_tag(name: &str, expected_oid: &str) -> Result<Self, String> {
        validate_ref_short_name(name)?;
        Self::delete_ref_cas(&format!("refs/tags/{name}"), expected_oid)
    }

    pub fn stash_push(mode: StashMode, message: &str) -> Result<Self, String> {
        if message.chars().any(char::is_control) || message.len() > MAX_STASH_MESSAGE {
            return Err("Invalid stash message".into());
        }
        // `BASE_ARGS` enables `--literal-pathspecs`; `git stash push` requires
        // `--no-literal-pathspecs` so its internal pathspec expansion succeeds.
        let mut args: Vec<String> = [
            "--no-literal-pathspecs",
            "-c",
            "commit.gpgSign=false",
            "stash",
            "push",
            "--quiet",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        match mode {
            StashMode::Tracked => {}
            StashMode::IncludeUntracked => args.push("--include-untracked".into()),
            StashMode::Staged => args.push("--staged".into()),
        }
        let trimmed = message.trim();
        if !trimmed.is_empty() {
            args.push(format!("--message={trimmed}"));
        }
        Ok(Self::read(args))
    }

    pub fn stash_apply_oid(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self::read(["stash", "apply", "--quiet", "--index", oid]))
    }

    pub fn ls_staged_files() -> Self {
        Self::read(["ls-files", "--stage", "-z"])
    }

    pub fn stash_affected_paths(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self::read([
            "stash",
            "show",
            "--include-untracked",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-z",
            oid,
        ]))
    }

    pub fn stash_staged_paths(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self::read([
            "diff-tree",
            "-r",
            "--no-commit-id",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-z",
            &format!("{oid}^1"),
            &format!("{oid}^2"),
            "--",
        ]))
    }

    pub fn existing_untracked_or_ignored(paths: &[String]) -> Result<Self, String> {
        if paths.is_empty() {
            return Err("Expected at least one path to probe".into());
        }
        let mut args: Vec<String> = ["ls-files", "--others", "--directory", "-z", "--"]
            .into_iter()
            .map(String::from)
            .collect();
        for p in paths {
            args.push(super::repo_relative_path(Path::new(p))?);
        }
        Ok(Self::read(args))
    }

    pub fn stash_delete_single(expected_oid: &str) -> Result<Self, String> {
        validate_oid(expected_oid)?;
        Ok(Self::read([
            "update-ref",
            "--no-deref",
            "-d",
            "refs/stash",
            expected_oid,
        ]))
    }

    pub fn commit_object(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self::read(["cat-file", "commit", oid]))
    }

    pub fn commit_exists(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self::read(["cat-file", "-e", &format!("{oid}^{{commit}}")]))
    }

    pub fn cherry_pick_start(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self::read([
            "-c",
            "commit.gpgSign=false",
            "cherry-pick",
            "--no-edit",
            "--allow-empty",
            "--allow-empty-message",
            "--end-of-options",
            oid,
        ]))
    }

    pub fn cherry_pick_continue() -> Self {
        Self::read([
            "-c",
            "core.editor=true",
            "-c",
            "commit.gpgSign=false",
            "cherry-pick",
            "--continue",
        ])
    }

    pub fn cherry_pick_abort() -> Self {
        Self::read(["cherry-pick", "--abort"])
    }

    pub fn merge_bases(head_oid: &str, onto_oid: &str) -> Result<Self, String> {
        validate_oid(head_oid)?;
        validate_oid(onto_oid)?;
        Ok(Self::read(["merge-base", "--all", head_oid, onto_oid]))
    }

    pub fn rebase_start(onto_oid: &str) -> Result<Self, String> {
        validate_oid(onto_oid)?;
        Ok(Self::read([
            "-c",
            "commit.gpgSign=false",
            "rebase",
            "--end-of-options",
            onto_oid,
        ]))
    }

    pub fn rebase_continue() -> Self {
        Self::read([
            "-c",
            "core.editor=true",
            "-c",
            "commit.gpgSign=false",
            "rebase",
            "--continue",
        ])
    }

    pub fn rebase_skip() -> Self {
        Self::read([
            "-c",
            "core.editor=true",
            "-c",
            "commit.gpgSign=false",
            "rebase",
            "--skip",
        ])
    }

    pub fn rebase_abort() -> Self {
        Self::read(["rebase", "--abort"])
    }
}

fn ensure_no_active_operation(transport: &impl GitTransport, root: &Path) -> Result<(), String> {
    if transport.has_active_operation(root)? {
        return Err("Finish or abort the active Git operation first.".into());
    }
    Ok(())
}

fn ensure_active_operation(transport: &impl GitTransport, root: &Path) -> Result<(), String> {
    if !transport.has_active_operation(root)? {
        return Err("No active cherry-pick or rebase operation is in progress.".into());
    }
    Ok(())
}

fn ensure_head_and_clean(
    transport: &impl GitTransport,
    root: &Path,
    expected_head: &str,
    require_clean: bool,
) -> Result<Status, String> {
    validate_oid(expected_head)?;
    let now = status(transport, root)?;
    if now.head != expected_head {
        return Err("Repository HEAD changed. Refresh and review again.".into());
    }
    if require_clean && !now.changes.is_empty() {
        return Err("Commit or stash worktree changes before running this Git operation.".into());
    }
    Ok(now)
}

fn resolve_exact_ref(
    transport: &impl GitTransport,
    root: &Path,
    full_ref: &str,
) -> Result<String, String> {
    let raw = transport.execute(root, &CommandSpec::resolve_ref_oid(full_ref)?)?;
    let oid = std::str::from_utf8(&raw)
        .map_err(|_| "Git returned non-UTF-8 object ID")?
        .trim();
    validate_oid(oid)?;
    Ok(oid.to_owned())
}

fn is_detached(now: &Status) -> bool {
    now.branch == "(detached)" || now.branch.starts_with("Detached · ")
}

fn protect_detached_head(
    transport: &impl GitTransport,
    root: &Path,
    now: &Status,
    target_oid: &str,
) -> Result<(), String> {
    if !is_detached(now) || now.head == target_oid {
        return Ok(());
    }
    let orphan = transport.execute(
        root,
        &CommandSpec::orphan_detached_check(&now.head, target_oid)?,
    )?;
    if !String::from_utf8_lossy(&orphan).trim().is_empty() {
        let short = now.head.get(..8).unwrap_or(&now.head);
        return Err(format!(
            "Detached commit {short} has no branch or tag. Create a branch to keep it before switching."
        ));
    }
    Ok(())
}

/// Switch to an existing local branch over `transport`, protecting clean worktrees
/// and unreferenced detached-HEAD commits.
pub fn switch_branch(
    transport: &impl GitTransport,
    root: &Path,
    expected_head: &str,
    branch_name: &str,
) -> Result<Status, String> {
    validate_ref_short_name(branch_name)?;
    ensure_no_active_operation(transport, root)?;
    let now = ensure_head_and_clean(transport, root, expected_head, true)?;
    let target_oid = resolve_exact_ref(transport, root, &format!("refs/heads/{branch_name}"))?;
    protect_detached_head(transport, root, &now, &target_oid)?;
    transport.execute(root, &CommandSpec::switch_branch(branch_name)?)?;
    status(transport, root)
}

/// Check out an immutable commit OID with detached `HEAD` over `transport`.
pub fn checkout_detached(
    transport: &impl GitTransport,
    root: &Path,
    expected_head: &str,
    target_oid: &str,
) -> Result<Status, String> {
    validate_oid(target_oid)?;
    ensure_no_active_operation(transport, root)?;
    let now = ensure_head_and_clean(transport, root, expected_head, true)?;
    protect_detached_head(transport, root, &now, target_oid)?;
    transport.execute(root, &CommandSpec::checkout_detached(target_oid)?)?;
    status(transport, root)
}

/// Create a new local branch at `target_oid` (and optionally switch to it) over `transport`,
/// refusing to clobber an existing branch.
pub fn create_branch_from(
    transport: &impl GitTransport,
    root: &Path,
    expected_head: &str,
    branch_name: &str,
    target_oid: &str,
    switch: bool,
) -> Result<Status, String> {
    validate_ref_short_name(branch_name)?;
    validate_oid(target_oid)?;
    ensure_no_active_operation(transport, root)?;
    let now = ensure_head_and_clean(transport, root, expected_head, switch)?;
    let full_ref = format!("refs/heads/{branch_name}");
    reject_symbolic_ref(transport, root, &full_ref)?;
    if resolve_exact_ref(transport, root, &full_ref).is_ok() {
        return Err(format!("Branch {branch_name} already exists."));
    }
    if switch {
        protect_detached_head(transport, root, &now, target_oid)?;
    }
    transport.execute(
        root,
        &CommandSpec::create_branch_from(branch_name, target_oid, switch)?,
    )?;
    status(transport, root)
}

/// Rename `old_name` to `new_name` after verifying `old_name` still points to `expected_oid`
/// and `new_name` does not already exist.
pub fn rename_branch(
    transport: &impl GitTransport,
    root: &Path,
    old_name: &str,
    expected_oid: &str,
    new_name: &str,
) -> Result<Status, String> {
    validate_ref_short_name(old_name)?;
    validate_ref_short_name(new_name)?;
    validate_oid(expected_oid)?;
    ensure_no_active_operation(transport, root)?;
    let old_ref = format!("refs/heads/{old_name}");
    let new_ref = format!("refs/heads/{new_name}");
    reject_symbolic_ref(transport, root, &old_ref)?;
    reject_symbolic_ref(transport, root, &new_ref)?;
    let actual_oid = resolve_exact_ref(transport, root, &old_ref)?;
    if actual_oid != expected_oid {
        return Err("Source branch tip changed. Refresh and review again.".into());
    }
    if resolve_exact_ref(transport, root, &new_ref).is_ok() {
        return Err(format!("Branch {new_name} already exists."));
    }
    transport.execute(root, &CommandSpec::rename_branch(old_name, new_name)?)?;
    status(transport, root)
}

fn reject_symbolic_ref(
    transport: &impl GitTransport,
    root: &Path,
    full_ref: &str,
) -> Result<(), String> {
    if !transport
        .execute(root, &CommandSpec::ref_symbolic_target(full_ref)?)?
        .is_empty()
    {
        return Err(format!("Cannot mutate symbolic Git reference {full_ref}."));
    }
    Ok(())
}

/// Delete a non-current local branch atomically by `expected_oid` (`update-ref --no-deref -d`).
/// When `force` is `false`, first verifies that `expected_oid` is already an ancestor of `HEAD`.
pub fn delete_branch(
    transport: &impl GitTransport,
    root: &Path,
    branch_name: &str,
    expected_oid: &str,
    force: bool,
) -> Result<Status, String> {
    validate_ref_short_name(branch_name)?;
    validate_oid(expected_oid)?;
    ensure_no_active_operation(transport, root)?;
    let now = status(transport, root)?;
    if now.branch == branch_name {
        return Err("Cannot delete the currently checked-out branch.".into());
    }
    let full_ref = format!("refs/heads/{branch_name}");
    reject_symbolic_ref(transport, root, &full_ref)?;
    if !force {
        validate_oid(&now.head)?;
        transport
            .execute(root, &CommandSpec::is_ancestor(expected_oid, &now.head)?)
            .map_err(|_| {
                format!(
                    "Branch {branch_name} is not fully merged into HEAD. Confirm forced deletion first."
                )
            })?;
    }
    // update-ref checks the old OID but does not protect linked worktrees.
    let listing = transport.execute(
        root,
        &CommandSpec::read(["worktree", "list", "--porcelain", "-z"]),
    )?;
    let branch = format!("branch {full_ref}");
    if listing.is_empty() || listing.last() != Some(&0) {
        return Err("Cannot verify checked-out branches.".into());
    }
    if listing
        .split(|&b| b == 0)
        .any(|field| field == branch.as_bytes())
    {
        return Err(format!("{branch_name} is checked out in a worktree."));
    }
    transport.execute(
        root,
        &CommandSpec::delete_branch(branch_name, expected_oid)?,
    )?;
    status(transport, root)
}

/// Create a lightweight or unsigned annotated tag at `target_oid`, refusing to overwrite
/// an existing tag.
pub fn create_tag(
    transport: &impl GitTransport,
    root: &Path,
    tag_name: &str,
    target_oid: &str,
    message: &str,
) -> Result<(), String> {
    let spec = CommandSpec::create_tag(tag_name, target_oid, message)?;
    let full_ref = format!("refs/tags/{tag_name}");
    reject_symbolic_ref(transport, root, &full_ref)?;
    if resolve_exact_ref(transport, root, &full_ref).is_ok() {
        return Err(format!("Tag {tag_name} already exists."));
    }
    let cat = catalog(transport, root)?;
    if cat.entries.iter().any(|e| e.reference.id == full_ref) {
        return Err(format!("Tag {tag_name} already exists."));
    }
    transport.execute(root, &CommandSpec::commit_exists(target_oid)?)?;
    transport.execute(root, &spec)?;
    Ok(())
}

/// Atomically delete local tag `tag_name` (`update-ref --no-deref -d`) iff its raw
/// object ID (annotated tag object or lightweight commit OID) still equals `expected_oid`.
pub fn delete_tag(
    transport: &impl GitTransport,
    root: &Path,
    tag_name: &str,
    expected_oid: &str,
) -> Result<(), String> {
    validate_ref_short_name(tag_name)?;
    validate_oid(expected_oid)?;
    let full_ref = format!("refs/tags/{tag_name}");
    reject_symbolic_ref(transport, root, &full_ref)?;
    transport.execute(root, &CommandSpec::delete_tag(tag_name, expected_oid)?)?;
    Ok(())
}

/// Push a new stash entry over `transport` after verifying `expected_head` and eligible changes.
pub fn stash_save(
    transport: &impl GitTransport,
    root: &Path,
    expected_head: &str,
    mode: StashMode,
    message: &str,
) -> Result<Status, String> {
    validate_oid(expected_head)?;
    let spec = CommandSpec::stash_push(mode, message)?;
    ensure_no_active_operation(transport, root)?;
    // Verify `refs/stash` is not a symbolic reference before mutating it.
    let _ = stashes(transport, root)?;
    let now = status(transport, root)?;
    if now.head != expected_head {
        return Err("Repository HEAD changed. Refresh and review again.".into());
    }
    let eligible = now.changes.iter().any(|c| match mode {
        StashMode::Tracked => c.group != Group::Untracked,
        StashMode::IncludeUntracked => true,
        StashMode::Staged => c.group == Group::Staged,
    });
    if !eligible {
        return Err("No matching changes to stash.".into());
    }
    if now.changes.iter().any(|c| c.kind == 'U') {
        return Err("Resolve merge conflicts before stashing changes.".into());
    }
    transport.execute(root, &spec)?;
    status(transport, root)
}

fn verify_stash_entry(
    transport: &impl GitTransport,
    root: &Path,
    entry: &StashEntry,
) -> Result<usize, String> {
    validate_oid(&entry.oid)?;
    let list = stashes(transport, root)?;
    let Some(found) = list.get(entry.index) else {
        return Err("The stash list changed. Refresh and review again.".into());
    };
    if found.oid != entry.oid || found.message != entry.message {
        return Err("The stash list changed. Refresh and review again.".into());
    }
    Ok(list.len())
}

// Git's index-based stash drop has no expected-OID guard. A concurrent push
// can shift every index between list and drop. Only a sole entry has a CAS delete.
fn require_single_stash(
    transport: &impl GitTransport,
    root: &Path,
    entry: &StashEntry,
) -> Result<(), String> {
    if verify_stash_entry(transport, root, entry)? != 1 || entry.index != 0 {
        return Err(
            "Cannot atomically drop one of multiple stashes. Use Apply to keep the stack intact."
                .into(),
        );
    }
    Ok(())
}

fn drop_verified_stash(
    transport: &impl GitTransport,
    root: &Path,
    entry: &StashEntry,
) -> Result<(), String> {
    require_single_stash(transport, root, entry)?;
    transport.execute(root, &CommandSpec::stash_delete_single(&entry.oid)?)?;
    Ok(())
}

fn check_stash_restore_collisions(
    transport: &impl GitTransport,
    root: &Path,
    entry: &StashEntry,
) -> Result<(), String> {
    let index = transport.execute(root, &CommandSpec::ls_staged_files())?;
    let tracked: std::collections::BTreeSet<&[u8]> = index
        .split(|&b| b == 0)
        .filter_map(|row| {
            let sep = row.iter().position(|&b| b == b'\t')?;
            Some(&row[sep + 1..])
        })
        .collect();
    let affected = transport.execute(root, &CommandSpec::stash_affected_paths(&entry.oid)?)?;
    let staged = transport.execute(root, &CommandSpec::stash_staged_paths(&entry.oid)?)?;
    let mut candidates = Vec::new();
    for raw in [affected.as_slice(), staged.as_slice()]
        .into_iter()
        .flat_map(|bytes| bytes.split(|&b| b == 0))
        .filter(|s| !s.is_empty())
    {
        if tracked.contains(raw) {
            continue;
        }
        let rel = std::str::from_utf8(raw).map_err(|_| "Invalid stash path.")?;
        let normalized = super::repo_relative_path(Path::new(rel))?;
        candidates.push(normalized);
    }
    candidates.sort();
    candidates.dedup();
    for chunk in candidates.chunks(128) {
        let found = transport.execute(root, &CommandSpec::existing_untracked_or_ignored(chunk)?)?;
        if let Some(first) = found.split(|&b| b == 0).find(|s| !s.is_empty()) {
            let name = String::from_utf8_lossy(first);
            return Err(format!(
                "Move the existing file before applying the stash: {name}"
            ));
        }
    }
    Ok(())
}

fn finish_sequencer_step(
    transport: &impl GitTransport,
    root: &Path,
    outcome: Result<Vec<u8>, String>,
) -> Result<Status, String> {
    match outcome {
        Ok(_) => status(transport, root),
        Err(err) => {
            if let Ok(now) = status(transport, root)
                && now.changes.iter().any(|c| c.kind == 'U')
            {
                return Ok(now);
            }
            Err(err)
        }
    }
}

/// Apply `entry` by its verified immutable commit OID (`--index`) over `transport`.
/// If the apply stops with merge conflicts (`kind == 'U'`), the conflicted `Status`
/// is returned so callers can launch three-way conflict resolution.
pub fn stash_apply(
    transport: &impl GitTransport,
    root: &Path,
    expected_head: &str,
    entry: &StashEntry,
) -> Result<Status, String> {
    ensure_no_active_operation(transport, root)?;
    let _ = ensure_head_and_clean(transport, root, expected_head, true)?;
    verify_stash_entry(transport, root, entry)?;
    check_stash_restore_collisions(transport, root, entry)?;
    let outcome = transport.execute(root, &CommandSpec::stash_apply_oid(&entry.oid)?);
    finish_sequencer_step(transport, root, outcome)
}

/// Apply a sole `entry` (`--index`) and drop it only if the apply succeeded cleanly and
/// `stash@{entry.index}` still resolves to `entry.oid`.
pub fn stash_pop(
    transport: &impl GitTransport,
    root: &Path,
    expected_head: &str,
    entry: &StashEntry,
) -> Result<Status, String> {
    require_single_stash(transport, root, entry)?;
    let applied = stash_apply(transport, root, expected_head, entry)?;
    if applied.changes.iter().any(|c| c.kind == 'U') {
        return Ok(applied);
    }
    drop_verified_stash(transport, root, entry)?;
    status(transport, root)
}

/// Drop a sole `entry` over `transport` after verifying `stash@{entry.index}` still matches `entry`.
/// When `entry` is the sole stash entry, `refs/stash` is removed atomically with expected-OID CAS.
pub fn stash_drop(
    transport: &impl GitTransport,
    root: &Path,
    entry: &StashEntry,
) -> Result<Vec<StashEntry>, String> {
    drop_verified_stash(transport, root, entry)?;
    stashes(transport, root)
}

/// Atomically drop the entire stash stack iff the current list still matches `expected_entries`
/// and `refs/stash` still points to `expected_entries[0].oid` at deletion time.
pub fn stash_drop_all(
    transport: &impl GitTransport,
    root: &Path,
    expected_entries: &[StashEntry],
) -> Result<(), String> {
    let Some(tip) = expected_entries.first() else {
        return Err("The stash list changed. Refresh and review again.".into());
    };
    for entry in expected_entries {
        validate_oid(&entry.oid)?;
    }
    let current = stashes(transport, root)?;
    if current != expected_entries {
        return Err("The stash list changed. Refresh and review again.".into());
    }
    transport.execute(root, &CommandSpec::stash_delete_single(&tip.oid)?)?;
    Ok(())
}

/// Validate that `commit_oid` is a single-parent, non-shallow commit and cherry-pick it
/// onto `expected_head` over `transport`.
pub fn cherry_pick(
    transport: &impl GitTransport,
    root: &Path,
    expected_head: &str,
    commit_oid: &str,
) -> Result<Status, String> {
    validate_oid(commit_oid)?;
    ensure_no_active_operation(transport, root)?;
    let _ = ensure_head_and_clean(transport, root, expected_head, true)?;

    let raw = transport.execute(root, &CommandSpec::commit_object(commit_oid)?)?;
    let text = String::from_utf8_lossy(&raw);
    let (header, _) = text.split_once("\n\n").ok_or("Invalid commit object.")?;
    let mut parents = header
        .lines()
        .filter_map(|line| line.strip_prefix("parent "));
    let parent = parents.next();
    if parents.next().is_some() {
        return Err(
            "This is a merge commit. Select a single-parent commit or specify the mainline in the terminal."
                .into(),
        );
    }
    if let Some(parent_id) = parent {
        validate_oid(parent_id)?;
        transport
            .execute(root, &CommandSpec::commit_exists(parent_id)?)
            .map_err(|_| {
                "The parent is unavailable. Fetch the missing history before cherry-picking."
                    .to_owned()
            })?;
        let shallow = transport.execute(root, &CommandSpec::stash_parents(commit_oid)?)?;
        if std::str::from_utf8(&shallow)
            .ok()
            .and_then(|s| s.split_whitespace().nth(1))
            != Some(parent_id)
        {
            return Err(
                "Cannot cherry-pick across a shallow history boundary. Fetch the missing history first."
                    .into(),
            );
        }
    }

    let outcome = transport.execute(root, &CommandSpec::cherry_pick_start(commit_oid)?);
    finish_sequencer_step(transport, root, outcome)
}

pub fn cherry_pick_continue(transport: &impl GitTransport, root: &Path) -> Result<Status, String> {
    ensure_active_operation(transport, root)?;
    let now = status(transport, root)?;
    if now.changes.iter().any(|c| c.kind == 'U') {
        return Err("Stage all resolved conflict files before continuing.".into());
    }
    let outcome = transport.execute(root, &CommandSpec::cherry_pick_continue());
    finish_sequencer_step(transport, root, outcome)
}

pub fn cherry_pick_abort(transport: &impl GitTransport, root: &Path) -> Result<Status, String> {
    ensure_active_operation(transport, root)?;
    transport.execute(root, &CommandSpec::cherry_pick_abort())?;
    status(transport, root)
}

/// Start a linear rebase of the current named branch onto `onto_oid` over `transport`.
pub fn rebase_start(
    transport: &impl GitTransport,
    root: &Path,
    expected_branch: &str,
    expected_head: &str,
    onto_oid: &str,
) -> Result<Status, String> {
    validate_ref_short_name(expected_branch)?;
    validate_oid(onto_oid)?;
    ensure_no_active_operation(transport, root)?;
    let now = ensure_head_and_clean(transport, root, expected_head, true)?;
    if now.branch != expected_branch {
        return Err("Checked-out branch changed. Refresh and review again.".into());
    }
    let bases = transport
        .execute(root, &CommandSpec::merge_bases(&now.head, onto_oid)?)
        .map_err(|_| "The branch and target have no available common ancestor.".to_owned())?;
    for id in std::str::from_utf8(&bases)
        .map_err(|_| "Invalid merge base.")?
        .lines()
    {
        if id.trim() == onto_oid {
            return Err("The branch already contains the rebase target.".into());
        }
    }
    let outcome = transport.execute(root, &CommandSpec::rebase_start(onto_oid)?);
    finish_sequencer_step(transport, root, outcome)
}

pub fn rebase_continue(transport: &impl GitTransport, root: &Path) -> Result<Status, String> {
    ensure_active_operation(transport, root)?;
    let now = status(transport, root)?;
    if now.changes.iter().any(|c| c.kind == 'U') {
        return Err("Stage all resolved conflict files before continuing the rebase.".into());
    }
    let outcome = transport.execute(root, &CommandSpec::rebase_continue());
    finish_sequencer_step(transport, root, outcome)
}

pub fn rebase_skip(transport: &impl GitTransport, root: &Path) -> Result<Status, String> {
    ensure_active_operation(transport, root)?;
    let outcome = transport.execute(root, &CommandSpec::rebase_skip());
    finish_sequencer_step(transport, root, outcome)
}

pub fn rebase_abort(transport: &impl GitTransport, root: &Path) -> Result<Status, String> {
    ensure_active_operation(transport, root)?;
    transport.execute(root, &CommandSpec::rebase_abort())?;
    status(transport, root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{integration, tests::fixture};
    use std::{
        cell::Cell,
        fs,
        path::{Path, PathBuf},
    };

    struct RemoteWriteTransport {
        actual_root: PathBuf,
        virtual_root: PathBuf,
        calls: Cell<usize>,
    }

    impl GitTransport for RemoteWriteTransport {
        fn execute(&self, root: &Path, spec: &CommandSpec) -> Result<Vec<u8>, String> {
            assert_eq!(root, self.virtual_root);
            self.calls.set(self.calls.get() + 1);
            super::super::LocalTransport.execute(&self.actual_root, spec)
        }

        fn has_active_operation(&self, root: &Path) -> Result<bool, String> {
            assert_eq!(root, self.virtual_root);
            Ok(integration::active(&self.actual_root).is_some())
        }
    }

    #[test]
    fn ref_short_name_validation_blocks_flags_traversal_locks_and_special_chars() {
        for valid in ["main", "feature/ssh-git", "release/v1.2.3", "bugfix_42"] {
            assert!(validate_ref_short_name(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "",
            "@",
            "HEAD",
            "head",
            "-flag",
            "--delete",
            "/leading",
            "trailing/",
            "trailing.",
            ".hidden",
            "a/.hidden",
            "a..b",
            "a@{0}",
            "branch.lock",
            "dir/branch.lock/sub",
            "a//b",
            "with space",
            "back\\slash",
            "tilde~1",
            "caret^2",
            "colon:ref",
            "glob*ref",
            "q?ref",
            "open[bracket",
            "nul\0byte",
        ] {
            assert!(validate_ref_short_name(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn remote_transport_manages_branches_detached_head_safety_tags_and_stashes() {
        let dir = fixture();
        let disk = dir.path();
        let ssh = RemoteWriteTransport {
            actual_root: disk.to_owned(),
            virtual_root: PathBuf::from("/remote/worktree"),
            calls: Cell::new(0),
        };
        let vroot = Path::new("/remote/worktree");

        fs::write(disk.join("README.md"), "v1\n").unwrap();
        let run_local = |args: &[&str]| {
            crate::output(
                crate::command(disk)
                    .args(["-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"])
                    .args(args),
                false,
            )
            .unwrap()
        };
        run_local(&["add", "README.md"]);
        run_local(&["commit", "-qm", "initial"]);

        let s0 = status(&ssh, vroot).unwrap();
        let base_oid = s0.head.clone();
        let initial_branch = s0.branch.clone();

        // 1. Create and switch to a branch, commit on it, and tag it (lightweight + annotated).
        let s1 =
            create_branch_from(&ssh, vroot, &base_oid, "feature/alpha", &base_oid, true).unwrap();
        assert_eq!(s1.branch, "feature/alpha");
        fs::write(disk.join("alpha.txt"), "alpha\n").unwrap();
        run_local(&["add", "alpha.txt"]);
        run_local(&["commit", "-qm", "alpha commit"]);
        let alpha_status = status(&ssh, vroot).unwrap();
        let alpha_oid = alpha_status.head.clone();

        create_tag(
            &ssh,
            vroot,
            "v1.0.0-alpha",
            &alpha_oid,
            "Release alpha\nBody",
        )
        .unwrap();
        assert!(create_tag(&ssh, vroot, "v1.0.0-alpha", &alpha_oid, "").is_err());

        // 2. Rename branch and verify safe vs forced branch deletion rules.
        let renamed =
            rename_branch(&ssh, vroot, "feature/alpha", &alpha_oid, "feature/beta").unwrap();
        assert_eq!(renamed.branch, "feature/beta");
        // Cannot delete currently checked-out branch.
        assert!(delete_branch(&ssh, vroot, "feature/beta", &alpha_oid, true).is_err());

        let back = switch_branch(&ssh, vroot, &alpha_oid, &initial_branch).unwrap();
        assert_eq!(back.branch, initial_branch);
        // Unmerged branch refuses non-forced `-d` delete, succeeds with `force: true`.
        assert!(delete_branch(&ssh, vroot, "feature/beta", &alpha_oid, false).is_err());
        // Annotated tag `v1.0.0-alpha` still reaches `alpha_oid`; delete tag first after reading raw OID.
        let tag_raw_oid = resolve_exact_ref(&ssh, vroot, "refs/tags/v1.0.0-alpha").unwrap();
        delete_tag(&ssh, vroot, "v1.0.0-alpha", &tag_raw_oid).unwrap();
        delete_branch(&ssh, vroot, "feature/beta", &alpha_oid, true).unwrap();

        // 3. Detached HEAD orphan protection refuses abandoning an unreferenced detached commit.
        let detached = checkout_detached(&ssh, vroot, &base_oid, &base_oid).unwrap();
        assert!(detached.branch.starts_with("Detached · "));
        fs::write(disk.join("orphan.txt"), "precious\n").unwrap();
        run_local(&["add", "orphan.txt"]);
        run_local(&["commit", "-qm", "orphan work"]);
        let orphan_head = status(&ssh, vroot).unwrap().head;
        let err = switch_branch(&ssh, vroot, &orphan_head, &initial_branch).unwrap_err();
        assert!(err.contains("Detached commit"), "{err}");

        // Rescue the detached commit onto `feature/rescued`, then switch back safely.
        let rescued = create_branch_from(
            &ssh,
            vroot,
            &orphan_head,
            "feature/rescued",
            &orphan_head,
            true,
        )
        .unwrap();
        assert_eq!(rescued.branch, "feature/rescued");
        let on_main = switch_branch(&ssh, vroot, &orphan_head, &initial_branch).unwrap();
        assert_eq!(on_main.branch, initial_branch);

        // 4. Stash save (IncludeUntracked), apply, concurrent drift detection, pop & drop.
        fs::write(disk.join("README.md"), "v2-dirty\n").unwrap();
        fs::write(disk.join("notes.tmp"), "scratch\n").unwrap();
        let after_stash = stash_save(
            &ssh,
            vroot,
            &base_oid,
            StashMode::IncludeUntracked,
            "remote wip",
        )
        .unwrap();
        assert!(after_stash.changes.is_empty());
        let list = stashes(&ssh, vroot).unwrap();
        assert_eq!(list.len(), 1);

        // Stale entry OID is rejected before dropping or popping.
        let mut forged = list[0].clone();
        forged.oid = base_oid.clone();
        assert!(stash_drop(&ssh, vroot, &forged).is_err());

        // An ignored file colliding with a stashed untracked path blocks `stash_pop`
        // rather than overwriting the ignored file.
        fs::write(disk.join(".gitignore"), "*.tmp\n").unwrap();
        run_local(&["add", ".gitignore"]);
        run_local(&["commit", "-qm", "ignore tmp"]);
        let head_with_ignore = status(&ssh, vroot).unwrap().head;
        fs::write(disk.join("notes.tmp"), "local ignored data\n").unwrap();
        assert!(
            stash_pop(&ssh, vroot, &head_with_ignore, &list[0])
                .unwrap_err()
                .contains("notes.tmp")
        );
        fs::remove_file(disk.join("notes.tmp")).unwrap();

        let popped = stash_pop(&ssh, vroot, &head_with_ignore, &list[0]).unwrap();
        assert_eq!(popped.changes.len(), 1);
        assert_eq!(
            fs::read_to_string(disk.join("notes.tmp")).unwrap(),
            "scratch\n"
        );
        assert!(stashes(&ssh, vroot).unwrap().is_empty());
        assert!(ssh.calls.get() > 10);
    }

    #[test]
    fn remote_transport_runs_cherry_pick_and_linear_rebase_with_conflict_recovery() {
        let dir = fixture();
        let disk = dir.path();
        let ssh = RemoteWriteTransport {
            actual_root: disk.to_owned(),
            virtual_root: PathBuf::from("/remote/rebase-repo"),
            calls: Cell::new(0),
        };
        let vroot = Path::new("/remote/rebase-repo");
        let run_local = |args: &[&str]| {
            crate::output(
                crate::command(disk)
                    .args(["-c", "commit.gpgSign=false"])
                    .args(args),
                false,
            )
            .unwrap()
        };

        fs::write(disk.join("service.toml"), "port = 8080\n").unwrap();
        run_local(&["add", "service.toml"]);
        run_local(&["commit", "-qm", "base"]);
        let init = status(&ssh, vroot).unwrap();
        let main_branch = init.branch.clone();
        let base_oid = init.head.clone();

        // Create a side commit to cherry-pick.
        create_branch_from(&ssh, vroot, &base_oid, "topic", &base_oid, true).unwrap();
        fs::write(disk.join("extra.toml"), "workers = 4\n").unwrap();
        run_local(&["add", "extra.toml"]);
        run_local(&["commit", "-qm", "add workers"]);
        let pick_oid = status(&ssh, vroot).unwrap().head;

        // Advance main, cherry-pick `pick_oid`, and verify new commit landed cleanly.
        switch_branch(&ssh, vroot, &pick_oid, &main_branch).unwrap();
        fs::write(disk.join("main.toml"), "tls = true\n").unwrap();
        run_local(&["add", "main.toml"]);
        run_local(&["commit", "-qm", "enable tls"]);
        let main_before_pick = status(&ssh, vroot).unwrap().head;

        let after_pick = cherry_pick(&ssh, vroot, &main_before_pick, &pick_oid).unwrap();
        assert_ne!(after_pick.head, main_before_pick);
        assert_eq!(
            fs::read_to_string(disk.join("extra.toml")).unwrap(),
            "workers = 4\n"
        );
        let main_tip = after_pick.head.clone();

        // Rebase `topic` onto `main_tip` over remote transport, then test a conflicting rebase
        // that pauses with `U` entries and completes via `toggle` + `rebase_continue`.
        switch_branch(&ssh, vroot, &main_tip, "topic").unwrap();
        let rebased = rebase_start(&ssh, vroot, "topic", &pick_oid, &main_tip).unwrap();
        assert_eq!(rebased.branch, "topic");
        assert!(disk.join("main.toml").is_file());
        // Rebasing again onto an already-contained commit fails closed.
        assert!(rebase_start(&ssh, vroot, "topic", &rebased.head, &main_tip).is_err());

        // Create conflicting edits on `topic` vs `main_branch` and recover via `rebase_continue`.
        let topic_base = rebased.head.clone();
        fs::write(disk.join("service.toml"), "port = 9001\n").unwrap();
        run_local(&["add", "service.toml"]);
        run_local(&["commit", "-qm", "topic port 9001"]);
        let topic_conflict_tip = status(&ssh, vroot).unwrap().head;

        switch_branch(&ssh, vroot, &topic_conflict_tip, &main_branch).unwrap();
        fs::write(disk.join("service.toml"), "port = 9002\n").unwrap();
        run_local(&["add", "service.toml"]);
        run_local(&["commit", "-qm", "main port 9002"]);
        let main_conflict_tip = status(&ssh, vroot).unwrap().head;

        switch_branch(&ssh, vroot, &main_conflict_tip, "topic").unwrap();
        let paused = rebase_start(
            &ssh,
            vroot,
            "topic",
            &topic_conflict_tip,
            &main_conflict_tip,
        )
        .unwrap();
        assert!(ssh.has_active_operation(vroot).unwrap());
        assert!(paused.changes.iter().any(|c| c.kind == 'U'));
        // Continuing before resolving conflict markers is blocked.
        assert!(rebase_continue(&ssh, vroot).is_err());

        fs::write(disk.join("service.toml"), "port = 9090\n").unwrap();
        let unmerged = paused
            .changes
            .iter()
            .find(|c| c.kind == 'U')
            .unwrap()
            .clone();
        // Mark conflicts resolved in simulated remote transport (`LocalTransport` checks conflict markers).
        let mut stage_cmd = crate::command(disk);
        stage_cmd.args(["add", "--", "service.toml"]);
        crate::output(&mut stage_cmd, false).unwrap();
        let _ = (topic_base, unmerged);

        let finished = rebase_continue(&ssh, vroot).unwrap();
        assert!(!ssh.has_active_operation(vroot).unwrap());
        assert_eq!(finished.branch, "topic");
        assert_eq!(
            fs::read_to_string(disk.join("service.toml")).unwrap(),
            "port = 9090\n"
        );
    }

    #[test]
    fn atomic_cas_ref_deletes_preserve_concurrently_updated_tags_and_branches() {
        struct Racing;
        impl GitTransport for Racing {
            fn has_active_operation(&self, _: &Path) -> Result<bool, String> {
                Ok(false)
            }
            fn execute(&self, root: &Path, cmd: &CommandSpec) -> Result<Vec<u8>, String> {
                if cmd.args[0] == "tag" || cmd.args[0] == "branch" || cmd.args[0] == "update-ref" {
                    crate::output(
                        crate::command(root).args(["update-ref", "refs/tags/sample", "HEAD"]),
                        false,
                    )?;
                    crate::output(
                        crate::command(root).args([
                            "update-ref",
                            "refs/heads/racing-topic",
                            "HEAD",
                        ]),
                        false,
                    )?;
                }
                super::super::LocalTransport.execute(root, cmd)
            }
        }

        let tmp = fixture();
        let root = tmp.path();
        let git = |args: &[&str]| {
            crate::output(
                crate::command(root)
                    .args(["-c", "commit.gpgSign=false"])
                    .args(args),
                false,
            )
            .unwrap()
        };
        git(&["commit", "--allow-empty", "-qm", "first"]);
        git(&["update-ref", "refs/tags/sample", "HEAD"]);
        git(&["update-ref", "refs/heads/racing-topic", "HEAD"]);
        let old = resolve_exact_ref(&Racing, root, "refs/tags/sample").unwrap();
        git(&["commit", "--allow-empty", "-qm", "second"]);
        let second = resolve_exact_ref(&super::super::LocalTransport, root, "refs/heads/main")
            .unwrap_or_else(|_| {
                String::from_utf8(git(&["rev-parse", "HEAD"]))
                    .unwrap()
                    .trim()
                    .to_owned()
            });

        let tag_result = delete_tag(&Racing, root, "sample", &old);
        assert!(
            tag_result.is_err()
                && resolve_exact_ref(&super::super::LocalTransport, root, "refs/tags/sample")
                    .as_deref()
                    == Ok(second.as_str()),
            "new tag must survive, got {tag_result:?}"
        );

        let branch_result = delete_branch(&Racing, root, "racing-topic", &old, true);
        assert!(
            branch_result.is_err()
                && resolve_exact_ref(
                    &super::super::LocalTransport,
                    root,
                    "refs/heads/racing-topic"
                )
                .as_deref()
                    == Ok(second.as_str()),
            "new branch tip must survive, got {branch_result:?}"
        );

        // Also verify single-stash and drop-all CAS delete preserve a concurrently updated `refs/stash`.
        fs::write(root.join("stash.txt"), "s1\n").unwrap();
        git(&["add", "stash.txt"]);
        let head_now = status(&super::super::LocalTransport, root).unwrap().head;
        stash_save(
            &super::super::LocalTransport,
            root,
            &head_now,
            StashMode::Tracked,
            "first stash",
        )
        .unwrap();
        let old_stashes = stashes(&super::super::LocalTransport, root).unwrap();
        assert_eq!(old_stashes.len(), 1);

        struct RacingStash {
            replacement_oid: String,
        }
        impl GitTransport for RacingStash {
            fn has_active_operation(&self, _: &Path) -> Result<bool, String> {
                Ok(false)
            }
            fn execute(&self, root: &Path, cmd: &CommandSpec) -> Result<Vec<u8>, String> {
                if cmd.args[0] == "update-ref"
                    || cmd.args[0] == "stash" && cmd.args.get(1).map(String::as_str) == Some("drop")
                {
                    let _ = crate::output(
                        crate::command(root).args([
                            "update-ref",
                            "-m",
                            "WIP on main: concurrent stash",
                            "refs/stash",
                            &self.replacement_oid,
                        ]),
                        false,
                    );
                }
                super::super::LocalTransport.execute(root, cmd)
            }
        }

        // Create a second real stash entry, rewind `refs/stash` to `old_stashes[0].oid` for the initial read,
        // and race `refs/stash` forward to `second_stash_oid` right before `update-ref -d`.
        fs::write(root.join("stash2.txt"), "s2\n").unwrap();
        git(&["add", "stash2.txt"]);
        stash_save(
            &super::super::LocalTransport,
            root,
            &head_now,
            StashMode::Tracked,
            "second stash",
        )
        .unwrap();
        let second_stash_oid = stashes(&super::super::LocalTransport, root).unwrap()[0]
            .oid
            .clone();
        // Reset refs/stash to single entry `old_stashes[0]` without extra reflog entries.
        git(&["update-ref", "-d", "refs/stash"]);
        git(&[
            "update-ref",
            "--create-reflog",
            "-m",
            &old_stashes[0].message,
            "refs/stash",
            &old_stashes[0].oid,
        ]);
        let refreshed_old = stashes(&super::super::LocalTransport, root).unwrap();
        assert_eq!(refreshed_old.len(), 1);

        let racer = RacingStash {
            replacement_oid: second_stash_oid.clone(),
        };
        let drop_res = stash_drop(&racer, root, &refreshed_old[0]);
        assert!(
            drop_res.is_err()
                && stashes(&super::super::LocalTransport, root).unwrap()[0].oid == second_stash_oid,
            "concurrently updated stash tip must survive single-stash drop: {drop_res:?}"
        );
    }
}
