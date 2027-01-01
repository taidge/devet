//! Preview a local, linear rebase and protect files touched by intermediate picks.
use crate::{communicate, integration::git, output};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use crate::integration::oid as valid_id;

pub(super) fn inspect(
    root: &Path,
    head: &str,
    commit: &str,
    index: &[u8],
) -> Result<(String, bool, u64), String> {
    if !valid_id(head) || !valid_id(commit) {
        return Err("The original branch and rebase target must identify commits.".into());
    }
    let base = output(git(root).args(["merge-base", "--all", head, commit]), false)
        .map_err(|_| "The branch and target have no available common ancestor.")?;
    let mut ff = false;
    for id in std::str::from_utf8(&base)
        .map_err(|_| "Invalid merge base.")?
        .lines()
    {
        if id == commit {
            return Err("The branch already contains the rebase target.".into());
        }
        ff |= id == head;
    }
    // diff-tree --stdin compares the first pair, then each candidate to its parent.
    // A path added and removed during replay is invisible in a simple tip diff.
    let mut pairs = format!("{commit} {head}\n");
    let description = if ff {
        "Fast-forward the current branch to the selected commit. No commits will be rewritten."
            .to_owned()
    } else {
        let range = format!("{commit}..{head}");
        let log = output(
            git(root).args([
                "log",
                "--no-decorate",
                "--no-notes",
                "--no-patch",
                "--reverse",
                "--topo-order",
                "--format=%H%x09%P%x09%s",
                &range,
                "--",
            ]),
            false,
        )?;
        let mut commits = Vec::new();
        let mut merges = 0;
        for entry in String::from_utf8_lossy(&log).lines() {
            let mut fields = entry.splitn(3, '\t');
            let oid = fields
                .next()
                .filter(|id| valid_id(id))
                .ok_or("Invalid rebase candidate.")?;
            let parents = fields.next().ok_or("Cannot read rebase parents.")?;
            if parents.split_ascii_whitespace().count() > 1 {
                merges += 1;
                continue;
            }
            if commits.len() >= 4096 {
                return Err("Too many rebase candidates to review in the editor.".into());
            }
            pairs.push_str(oid);
            pairs.push('\n');
            let subject: String = fields
                .next()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(180)
                .collect();
            commits.push(format!("{oid}  {subject}"));
        }
        let mut text = String::from(
            "Rewrite local history. Git may skip equivalent patches or drop changes that become empty. No push will run.",
        );
        if merges > 0 {
            text.push_str(&format!(
                "\nFlatten {merges} merge commit(s). Manual merge resolutions may be lost."
            ));
        }
        text.push_str(&format!(
            "\nReplay candidates ({}) · oldest first\n{}",
            commits.len(),
            commits.join("\n")
        ));
        text
    };
    let raw = communicate(
        git(root).args([
            "diff-tree",
            "--stdin",
            "--root",
            "-r",
            "--no-commit-id",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
        ]),
        false,
        Some(pairs.into_bytes()),
    )?;
    let hash = review_paths(root, index, [raw.as_slice()], BTreeSet::new())?;
    Ok((description, ff, hash))
}

/// Both starting and resuming a rebase can create intermediate files. Verify
/// their ancestors even when the leaf does not yet exist in the worktree.
pub(super) fn review_paths<'a>(
    root: &Path,
    index: &[u8],
    lists: impl IntoIterator<Item = &'a [u8]>,
    mut affected: BTreeSet<PathBuf>,
) -> Result<u64, String> {
    let tracked: BTreeMap<_, _> = index
        .split(|b| *b == 0)
        .filter_map(|row| {
            let tab = row.iter().position(|b| *b == b'\t')?;
            Some((&row[tab + 1..], row[0]))
        })
        .collect();
    let mut checked = BTreeSet::new();
    for name in lists
        .into_iter()
        .flat_map(|raw| raw.split(|b| *b == 0))
        .filter(|s| !s.is_empty())
    {
        let file = std::str::from_utf8(name).map_err(|_| "Non-UTF8 rebase path.")?;
        let path = crate::checked_path(file)?;
        for parent in path
            .ancestors()
            .skip(1)
            .take_while(|p| !p.as_os_str().is_empty())
        {
            if !checked.insert(parent.to_owned()) {
                break;
            }
            let full = root.join(parent);
            match fs::symlink_metadata(&full) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Ok(m)
                    if m.is_dir()
                        && dunce::canonicalize(&full).is_ok_and(|p| p == full)
                        && !full.join(".git").try_exists().unwrap_or(true) =>
                {
                    ()
                }
                _ => return Err(format!("Cannot rebase through {}.", parent.display())),
            }
        }
        match tracked.get(name) {
            Some(b'H' | b'M') => (),
            Some(_) => {
                return Err(format!(
                    "Check the hidden index entry before rebasing: {}",
                    path.display()
                ));
            }
            None if !matches!(fs::symlink_metadata(root.join(&path)), Err(e) if e.kind()==io::ErrorKind::NotFound) =>
            {
                return Err(format!(
                    "Move this existing file before rebasing: {}",
                    path.display()
                ));
            }
            None => (),
        }
        affected.insert(path);
    }
    crate::stash::file_hash(root, affected.iter().map(|p| p.as_path()).collect())
}

pub(super) fn start(root: &Path, oid: &str) -> Result<(), String> {
    if !valid_id(oid) {
        return Err("Invalid rebase target.".into());
    }
    output(
        git(root).args([
            "-c",
            "rebase.abbreviateCommands=false",
            "-c",
            "rebase.instructionFormat=%s",
            "rebase",
            "--merge",
            "--no-fork-point",
            "--no-rebase-merges",
            "--no-autostash",
            "--no-update-refs",
            "--no-autosquash",
            "--empty=drop",
            oid,
        ]),
        false,
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(root: &Path, args: &[&str]) -> String {
        String::from_utf8(output(git(root).args(args), false).unwrap())
            .unwrap()
            .trim()
            .to_owned()
    }
    #[test]
    fn blocked_even_when_ignored_path_exists_only_in_intermediate_pick() {
        let dir = crate::tests::fixture();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let root = root.as_path();
        fs::write(root.join(".gitignore"), "temp file\n").unwrap();
        run(root, &["add", ".gitignore"]);
        run(root, &["commit", "-qm", "base"]);
        run(root, &["switch", "-qc", "target"]);
        fs::write(root.join("next"), "next").unwrap();
        run(root, &["add", "next"]);
        run(root, &["commit", "-qm", "upstream"]);
        let onto = run(root, &["rev-parse", "HEAD"]);
        run(root, &["switch", "-q", "main"]);
        let base = run(root, &["rev-parse", "HEAD"]);
        let index = output(git(root).args(["ls-files", "--stage", "-v", "-z"]), false).unwrap();
        let (_, ff, _) = inspect(root, &base, &onto, &index).unwrap();
        assert!(ff);
        fs::write(root.join("next"), "collision").unwrap();
        assert!(
            inspect(root, &base, &onto, &index)
                .unwrap_err()
                .contains("next")
        );
        fs::remove_file(root.join("next")).unwrap();
        fs::write(root.join("temp file"), "tracked").unwrap();
        run(root, &["add", "-f", "temp file"]);
        run(root, &["commit", "-qm", "temporary addition"]);
        run(root, &["rm", "-q", "temp file"]);
        run(root, &["commit", "-qm", "remove temporary file"]);
        let head = run(root, &["rev-parse", "HEAD"]);
        let index = output(git(root).args(["ls-files", "--stage", "-v", "-z"]), false).unwrap();
        let (summary, ff, _) = inspect(root, &head, &onto, &index).unwrap();
        assert!(!ff);
        assert!(
            summary.find("temporary addition").unwrap()
                < summary.find("remove temporary file").unwrap()
        );
        fs::write(root.join("temp file"), "private").unwrap();
        assert!(
            inspect(root, &head, &onto, &index)
                .unwrap_err()
                .contains("temp file")
        );
        assert_eq!(run(root, &["rev-parse", "HEAD"]), head);
    }
}
