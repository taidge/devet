//! Review immutable object IDs, not revision expressions. The caller runs
//! prepare again immediately before applying the reviewed local change.
use super::{RefEdit, RefKind, Reference, Status, command, config, output};
use crate::{Change, RefSource, communicate, history};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(PartialEq, Eq)]
pub(super) struct Review {
    root: PathBuf,
    source: String,
    commit: String,
    raw: String,
    tracking: Option<(Option<String>, Option<String>)>,
    current_upstream: String,
    changes: Vec<Change>,
}

impl Review {
    pub(super) fn describe(&self, edit: &RefEdit) -> String {
        let mut from = format!("Source: {}\nCommit: {}", self.source, self.commit);
        if self.raw != self.commit {
            from.push_str(&format!("\nTag object: {}", self.raw));
        }
        let action = match edit {
            RefEdit::CheckoutDetached(_) => {
                "Check out this commit with a detached HEAD. No branch will move.\nUse Git: Create Branch to keep new commits or Git: Return to Previous Branch to go back.".into()
            }
            RefEdit::BranchFrom { name, .. } => {
                format!("Create refs/heads/{name} and switch to it with no upstream.")
            }
            RefEdit::Rename { name, .. } => format!(
                "Rename {} → refs/heads/{name}. Keep the existing upstream.",
                self.source
            ),
            RefEdit::CreateTag { name, message, .. } if message.is_empty() => {
                format!("Create lightweight tag refs/tags/{name} locally.")
            }
            RefEdit::CreateTag { name, message, .. } => {
                format!("Create unsigned annotated tag refs/tags/{name} locally.\n\n{message}")
            }
            RefEdit::DeleteTag(_) => format!(
                "Delete local tag {}. Remote tags stay unchanged.",
                self.source
            ),
        };
        format!("{from}\n{action}")
    }
}

fn local(root: &Path) -> Command {
    let mut git = command(root);
    git.env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    git
}

fn read(root: &Path, args: &[&str]) -> Result<String, String> {
    let bytes = output(local(root).args(args), false)?;
    String::from_utf8(bytes).map_err(|_| "Git returned non-UTF-8 reference metadata.".into())
}

/// Leaving a detached tip is safe if the destination includes it, or a
/// named branch or tag still reaches it. HEAD's own reflog is not a backup.
pub(super) fn protect_detached(root: &Path, current: &str, target: &str) -> Result<(), String> {
    if current == target {
        return Ok(());
    }
    let orphan = read(
        root,
        &[
            "rev-list",
            "--max-count=1",
            current,
            "--not",
            target,
            "--branches",
            "--remotes",
            "--tags",
            "--",
        ],
    )?;
    if !orphan.trim().is_empty() {
        return Err(format!(
            "Detached commit {} has no branch or tag. Use Git: Create Branch to keep it before switching.",
            super::short(current)
        ));
    }
    Ok(())
}

pub(super) fn previous(root: &Path) -> Result<String, String> {
    // Git resolves checkout history in the selected worktree. Skip earlier
    // detached positions without guessing a default branch or parsing logs.
    for n in 1..=32 {
        let Ok(name) = read(
            root,
            &[
                "rev-parse",
                "--verify",
                "--symbolic-full-name",
                "--end-of-options",
                &format!("@{{-{n}}}"),
            ],
        ) else {
            break;
        };
        if let Some(branch) = name.trim_end().strip_prefix("refs/heads/") {
            return Ok(branch.to_owned());
        }
        if !name.trim().is_empty() {
            break;
        }
    }
    Err("No previous local branch found. Select a branch from Git: Switch Branch.".into())
}

fn commit_id(root: &Path, input: &str) -> Result<String, String> {
    if !(7..=64).contains(&input.len()) || !input.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Enter 7–64 hexadecimal characters of a commit ID.".into());
    }
    // rev-parse <abbrev> would prefer a branch or tag with the same name.
    // Enumerate the object database directly and reject ambiguity of any type.
    let prefix = input.to_ascii_lowercase();
    let ids = read(root, &["rev-parse", &format!("--disambiguate={prefix}")])?;
    let mut lines = ids.lines();
    let oid = lines
        .next()
        .ok_or("No local object matches this commit ID.")?;
    if lines.next().is_some()
        || !matches!(oid.len(), 40 | 64)
        || !oid.starts_with(&prefix)
        || !oid.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err("Ambiguous object ID. Enter a longer commit ID.".into());
    }
    if read(root, &["cat-file", "-t", oid])?.trim() != "commit" {
        return Err("The object ID must identify a commit.".into());
    }
    Ok(oid.into())
}

fn source_ref(root: &Path, refs: &str, reference: &Reference) -> Result<(String, String), String> {
    let changed = "The selected reference changed or is symbolic. Refresh Git and try again.";
    let row = refs
        .lines()
        .find(|line| line.split('\t').next() == Some(reference.id.as_str()))
        .ok_or(changed)?;
    // Use the same Git row to validate namespace, exact name and peeled
    // commit, and retain the unpeeled object to catch re-annotated tags.
    let resolved = history::parse_references(root, std::iter::once(row))?;
    if resolved.first() != Some(reference) {
        return Err(changed.into());
    }
    let raw = row.split('\t').nth(2).ok_or(changed)?;
    if reference.kind != RefKind::Tag && raw != reference.oid {
        return Err(changed.into());
    }
    Ok((reference.id.clone(), raw.to_owned()))
}

fn overlaps(left: &str, right: &str) -> bool {
    left == right
        || left.strip_prefix(right).is_some_and(|s| s.starts_with('/'))
        || right.strip_prefix(left).is_some_and(|s| s.starts_with('/'))
}

fn destination(root: &Path, refs: &str, prefix: &str, name: &str) -> Result<String, String> {
    let id = format!("{prefix}{name}");
    if name.is_empty()
        || name.starts_with('-')
        || name.starts_with("refs/")
        || name == "@"
        || name.eq_ignore_ascii_case("HEAD")
        || name.chars().any(char::is_control)
        || read(root, &["check-ref-format", &id]).is_err()
    {
        return Err("Invalid Git reference name.".into());
    }
    // Include non-commit refs: for example a tag of a blob must not be
    // overwritten merely because the history picker doesn't display it.
    let occupied = refs
        .lines()
        .filter_map(|line| line.split('\t').next())
        .any(|other| {
            #[cfg(windows)]
            if overlaps(&other.to_lowercase(), &id.to_lowercase()) {
                return true;
            }
            overlaps(other, &id)
        });
    // Dangling symbolic refs do not appear in for-each-ref.
    if occupied
        || !output(
            local(root).args(["symbolic-ref", "--quiet", "--no-recurse", &id]),
            true,
        )?
        .is_empty()
    {
        return Err(format!(
            "{id} already exists or conflicts with another reference."
        ));
    }
    Ok(id)
}

fn worktrees(
    root: &Path,
    current: &str,
    source: Option<&Reference>,
    dest: &str,
) -> Result<(), String> {
    let listing = read(root, &["worktree", "list", "--porcelain", "-z"])?;
    let mut worktree = None;
    let mut own = false;
    for field in listing.split_terminator('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            worktree = Some(path);
            continue;
        }
        let Some(id) = field.strip_prefix("branch ") else {
            continue;
        };
        if id == dest {
            return Err(format!("{dest} is in use by a worktree."));
        }
        let Some(source) = source.filter(|r| r.id == id) else {
            continue;
        };
        let this_worktree = worktree
            .and_then(|p| dunce::canonicalize(p).ok())
            .is_some_and(|p| p == root);
        if own || source.name != current || !this_worktree {
            return Err(format!("{} is checked out in another worktree.", source.id));
        }
        own = true;
    }
    if source.is_some_and(|s| s.name == current) && !own {
        return Err("Unable to verify the current worktree.".into());
    }
    Ok(())
}

fn tracking(root: &Path, name: &str) -> Result<(Option<String>, Option<String>), String> {
    Ok((
        config(root, &format!("branch.{name}.remote"))?,
        config(root, &format!("branch.{name}.merge"))?,
    ))
}

fn reference_rows(root: &Path) -> Result<String, String> {
    read(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%09%(symref)%09%(objectname)%09%(objecttype)",
            "refs/heads/",
            "refs/remotes/",
            "refs/tags/",
        ],
    )
}

fn resolve(
    root: &Path,
    refs: &str,
    source: &RefSource,
) -> Result<(String, String, String), String> {
    match source {
        RefSource::Commit(input) => {
            let oid = commit_id(root, input)?;
            Ok((input.clone(), oid.clone(), oid))
        }
        RefSource::Reference(r) => {
            let (id, raw) = source_ref(root, refs, r)?;
            Ok((id, raw, r.oid.clone()))
        }
    }
}

pub(crate) fn resolve_source(
    root: &Path,
    source: &RefSource,
) -> Result<(String, String, String), String> {
    let rows = if matches!(source, RefSource::Reference(_)) {
        reference_rows(root)?
    } else {
        String::new()
    };
    resolve(root, &rows, source)
}

pub(super) fn prepare(root: &Path, edit: &RefEdit, now: Status) -> Result<Review, String> {
    let refs = reference_rows(root)?;
    let (source, raw, commit) = match edit {
        RefEdit::CheckoutDetached(source)
        | RefEdit::BranchFrom { source, .. }
        | RefEdit::CreateTag { source, .. } => resolve(root, &refs, source)?,
        RefEdit::Rename { source: r, .. } | RefEdit::DeleteTag(r) => {
            let (id, raw) = source_ref(root, &refs, r)?;
            (id, raw, r.oid.clone())
        }
    };
    let mut upstream = None;
    if matches!(
        edit,
        RefEdit::CheckoutDetached(_) | RefEdit::BranchFrom { .. }
    ) && now.branch.starts_with("Detached · ")
    {
        protect_detached(root, &now.head, &commit)?;
    }
    match edit {
        RefEdit::CheckoutDetached(_) => {
            if now.head == "(initial)" {
                return Err("Create the first commit before detaching HEAD.".into());
            }
            if now.head == commit && now.branch.starts_with("Detached · ") {
                return Err("HEAD is already detached at this commit.".into());
            }
        }
        RefEdit::BranchFrom { name, .. } | RefEdit::Rename { name, .. } => {
            let dest = destination(root, &refs, "refs/heads/", name)?;
            let from = if let RefEdit::Rename { source, .. } = edit {
                if source.kind != RefKind::Local {
                    return Err("Only a local branch can be renamed.".into());
                }
                upstream = Some(tracking(root, &source.name)?);
                Some(source)
            } else {
                None
            };
            worktrees(root, &now.branch, from, &dest)?;
            if tracking(root, name)? != (None, None) {
                return Err("An upstream is already configured for this branch name.".into());
            }
        }
        RefEdit::CreateTag { name, message, .. } => {
            destination(root, &refs, "refs/tags/", name)?;
            if message.contains('\0') {
                return Err("Tag messages cannot contain NUL.".into());
            }
        }
        RefEdit::DeleteTag(r) => {
            if r.kind != RefKind::Tag {
                return Err("Select a local tag to delete.".into());
            }
        }
    }
    Ok(Review {
        root: root.to_owned(),
        source,
        commit,
        raw,
        tracking: upstream,
        current_upstream: now.upstream,
        changes: now.changes,
    })
}

pub(super) fn apply(root: &Path, edit: &RefEdit, review: &Review) -> Result<(), String> {
    let mut git = local(root);
    match edit {
        RefEdit::CheckoutDetached(_) => {
            git.args([
                "checkout",
                "--detach",
                "--no-guess",
                "--no-overwrite-ignore",
                "--no-recurse-submodules",
                &review.commit,
                "--",
            ]);
        }
        RefEdit::BranchFrom { name, .. } => {
            git.args([
                "checkout",
                "--no-guess",
                "--no-overwrite-ignore",
                "--no-recurse-submodules",
                "--no-track",
                "-b",
                name,
                &review.commit,
            ]);
        }
        RefEdit::Rename { source, name } => {
            // branch -m moves the reflog and branch.<name> configuration too.
            git.args(["branch", "--move", "--", &source.name, name]);
        }
        RefEdit::CreateTag { name, message, .. } if message.is_empty() => {
            // Requiring the old value to be absent gives atomic create-only semantics.
            git.args([
                "update-ref",
                "--no-deref",
                &format!("refs/tags/{name}"),
                &review.commit,
                "",
            ]);
        }
        RefEdit::CreateTag { name, message, .. } => {
            git.args([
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
                &review.commit,
            ]);
            communicate(&mut git, false, Some(message.as_bytes().to_vec()))?;
            return Ok(());
        }
        RefEdit::DeleteTag(source) => {
            // Compare the tag object, not its peeled commit. Never delete
            // through a symbolic reference even if it changed after review.
            git.args(["update-ref", "--no-deref", "-d", &source.id, &review.raw]);
        }
    }
    output(&mut git, false)?;
    Ok(())
}
