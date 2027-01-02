//! A stash stores both an index snapshot and a worktree snapshot. A single
//! base-to-worktree comparison can hide staged changes that were undone on disk.
use crate::{
    Patch, output, parse_patch,
    stash::{self, Entry, git},
};
use std::path::Path;

pub(crate) const DIFF_TREE_PREFIX: [&str; 13] = [
    "-c",
    "core.quotePath=false",
    "diff-tree",
    "--root",
    "-r",
    "--no-commit-id",
    "--patch",
    "--no-color",
    "--no-textconv",
    "--no-ext-diff",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--ignore-submodules=none",
];

pub(super) fn read(root: &Path, entry: &Entry) -> Result<Patch, String> {
    read_with(
        entry,
        || stash::list(root),
        |id| {
            output(
                git(root).args(["rev-list", "--parents", "-1", id, "--"]),
                false,
            )
        },
        |revs| output(git(root).args(DIFF_TREE_PREFIX).args(revs).arg("--"), false),
    )
}

pub(crate) fn read_with(
    entry: &Entry,
    list_stashes: impl FnOnce() -> Result<Vec<Entry>, String>,
    rev_parents: impl FnOnce(&str) -> Result<Vec<u8>, String>,
    mut diff_section: impl FnMut(&[&str]) -> Result<Vec<u8>, String>,
) -> Result<Patch, String> {
    // Resolve the mutable index once. Every subsequent read uses the commit
    // object, so concurrent pushes cannot mix contents from different entries.
    if list_stashes()?.get(entry.index) != Some(entry) {
        return Err("Stash list changed. Select the entry again.".into());
    }
    let id = entry.oid.as_str();
    let parents = rev_parents(id)?;
    let parts: Vec<_> = std::str::from_utf8(&parents)
        .map_err(|_| "Invalid stash metadata")?
        .split_whitespace()
        .collect();
    let (base, index, extra) = match parts.as_slice() {
        [commit, base, index] if *commit == id => (*base, *index, None),
        [commit, base, index, extra] if *commit == id => (*base, *index, Some(*extra)),
        _ => return Err("The selected entry is not a stash commit.".into()),
    };
    let mut preview = String::new();
    let mut section = |title: &str, args: &[&str]| -> Result<(), String> {
        let bytes = diff_section(args)?;
        if !bytes.is_empty() {
            preview.push_str(title);
            preview.push('\n');
            preview.push_str(&String::from_utf8_lossy(&bytes));
        }
        Ok(())
    };
    section("Staged changes", &[base, index])?;
    section("Unstaged changes", &[index, id])?;
    if let Some(untracked) = extra {
        section("Untracked files", &[untracked])?;
    }
    let mut patch = parse_patch(&preview);
    for line in &mut patch.lines {
        if line.style == "meta"
            && matches!(
                line.text.as_str(),
                "Staged changes" | "Unstaged changes" | "Untracked files"
            )
        {
            line.style = "stash-section";
        }
    }
    Ok(patch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn separate_snapshots_keep_opposing_edits_and_untracked_files_visible() {
        let dir = crate::tests::fixture();
        let root = &dunce::canonicalize(dir.path()).unwrap();
        let git = |args: &[&str]| output(crate::command(root).args(args), false).unwrap();
        let file = root.join("example.txt");
        fs::write(&file, "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "initial"]);
        fs::write(&file, "in index\n").unwrap();
        git(&["add", "."]);
        fs::write(&file, "base\n").unwrap();
        fs::write(root.join("notes.txt"), "untracked notes\n").unwrap();
        git(&[
            "--no-literal-pathspecs",
            "stash",
            "push",
            "-u",
            "-m",
            "before",
        ]);
        assert!(!root.join("notes.txt").exists());
        let entry = stash::list(root).unwrap().remove(0);
        let patch = read(root, &entry).unwrap();
        for (style, suffix) in [
            ("stash-section", "Staged changes"),
            ("added", "+in index"),
            ("stash-section", "Unstaged changes"),
            ("removed", "-in index"),
            ("stash-section", "Untracked files"),
            ("added", "+untracked notes"),
        ] {
            assert!(
                patch
                    .lines
                    .iter()
                    .any(|line| line.style == style && line.text.ends_with(suffix)),
                "{suffix}"
            );
        }
        assert!(patch.lines.iter().all(|line| line.hunk.is_none()));
        assert_eq!((patch.additions, patch.removals), (3, 2));
        assert_eq!(stash::list(root).unwrap(), [entry.clone()]);
        fs::write(&file, "new value\n").unwrap();
        git(&["stash", "push", "-m", "newer"]);
        assert!(read(root, &entry).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "base\n");
    }
}
