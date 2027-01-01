//! Folder actions use one literal pathspec per reviewed file. In particular,
//! adding tracked modifications must not pick up untracked siblings.
use super::*;

impl Change {
    pub fn in_folder(&self, folder: &Path) -> bool {
        self.path.parent().is_some_and(|p| p.starts_with(folder))
    }
}

pub struct FolderPlan {
    root: PathBuf,
    folder: PathBuf,
    group: Group,
    branch: String,
    head: String,
    changes: Vec<Change>,
}

impl FolderPlan {
    pub fn new(status: &Status, group: Group, folder: PathBuf) -> Result<Self, String> {
        if folder.as_os_str().is_empty()
            || !folder
                .components()
                .all(|p| matches!(p, Component::Normal(_)))
        {
            return Err("Select a change folder".into());
        }
        let changes: Vec<_> = status
            .changes
            .iter()
            .filter(|c| c.group == group && c.in_folder(&folder))
            .cloned()
            .collect();
        if changes.is_empty() {
            return Err("Folder has no changes in this group".into());
        }
        if changes.iter().any(|c| c.kind == 'U') {
            return Err(
                "Resolve and stage conflicted files individually before staging this folder".into(),
            );
        }
        Ok(Self {
            root: status.root.clone(),
            branch: status.branch.clone(),
            head: status.head.clone(),
            folder,
            group,
            changes,
        })
    }

    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn title(&self) -> &'static str {
        if self.group == Group::Staged {
            "Unstage Folder"
        } else {
            "Stage Folder"
        }
    }
    pub fn describe(&self) -> String {
        use std::fmt::Write;
        let mut body = format!(
            "{}\n{} · {} · {} files\n",
            self.root.display(),
            self.folder.display(),
            self.group.title(),
            self.changes.len()
        );
        if self.group == Group::Staged {
            body.push_str("Reset these index entries and keep files on disk.\n");
        } else {
            body.push_str(
                "Stage the full files from disk, including any remaining unstaged edits.\n",
            );
        }
        for c in self.changes.iter().take(12) {
            let _ = write!(body, "\n{}  ", c.kind);
            if let Some(old) = c.previous() {
                let _ = write!(body, "{} → ", old.display());
            }
            let _ = write!(body, "{}", c.path.display());
        }
        if self.changes.len() > 12 {
            let _ = write!(body, "\n… and {} more", self.changes.len() - 12);
        }
        body
    }

    pub(super) fn apply(&self, root: &Path) -> Result<(), String> {
        if root != self.root {
            return Err("Repository changed".into());
        }
        let now = status(root)?;
        if now.branch != self.branch
            || now.head != self.head
            || !now
                .changes
                .iter()
                .filter(|c| c.group == self.group && c.in_folder(&self.folder))
                .eq(self.changes.iter())
        {
            return Err("Folder contents or index changed. Review these files again.".into());
        }
        let mut data = Vec::new();
        for c in &self.changes {
            // A pathspec that now names a directory could recursively stage
            // unreviewed content. Submodules also need an individual action.
            if self.group != Group::Staged
                && root
                    .join(&c.path)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
            {
                return Err(
                    "Stage directory replacements or nested repositories individually".into(),
                );
            }
            for path in std::iter::once(c.path.as_path()).chain(c.previous()) {
                let name = path.to_str().ok_or("Invalid path encoding")?;
                data.extend_from_slice(name.as_bytes());
                data.push(0);
            }
        }
        let mut cmd = command(root);
        if self.group == Group::Staged {
            cmd.args(["reset", "-q"]);
        } else {
            cmd.arg("add");
        }
        cmd.args(["--pathspec-from-file=-", "--pathspec-file-nul"]);
        communicate(&mut cmd, false, Some(data))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fixture;
    use std::fs;

    #[test]
    fn literal_paths_unborn_branch_and_stale_folder_are_handled_as_one_batch() {
        let temp = fixture();
        let root = temp.path();
        for path in ["a/-one", "a/[x]", "a/nested/雪 file", "ab/other"] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), "first").unwrap();
        }
        let plan = |group| FolderPlan::new(&status(root).unwrap(), group, "a".into()).unwrap();
        let stale = plan(Group::Untracked);
        fs::write(root.join("a/x"), "second").unwrap();
        assert!(stale.apply(root).is_err());
        assert_eq!(status(root).unwrap().staged().count(), 0);
        plan(Group::Untracked).apply(root).unwrap();
        assert_eq!(status(root).unwrap().staged().count(), 4);
        plan(Group::Staged).apply(root).unwrap();
        let after = status(root).unwrap();
        assert_eq!(after.changes.len(), 5);
        assert!(after.changes.iter().all(|c| c.group == Group::Untracked));
    }

    #[test]
    fn tracked_edits_exclude_untracked_and_renames_unstage_both_sides() {
        let temp = fixture();
        let root = temp.path();
        fs::create_dir(root.join("a")).unwrap();
        fs::write(root.join("a/old"), "old\n").unwrap();
        fs::write(root.join("outside"), "original\n").unwrap();
        output(command(root).args(["add", "."]), false).unwrap();
        output(command(root).args(["commit", "-qm", "initial"]), false).unwrap();
        fs::write(root.join("a/old"), "edit\n").unwrap();
        fs::write(root.join("a/new"), "untracked\n").unwrap();
        let plan = FolderPlan::new(&status(root).unwrap(), Group::Changes, "a".into()).unwrap();
        assert!(plan.apply(root.join("a").as_path()).is_err());
        plan.apply(root).unwrap();
        assert_eq!(status(root).unwrap().staged().count(), 1);
        output(command(root).args(["mv", "outside", "a/renamed"]), false).unwrap();
        let undo = FolderPlan::new(&status(root).unwrap(), Group::Staged, "a".into()).unwrap();
        assert!(undo.describe().contains("outside"));
        undo.apply(root).unwrap();
        assert_eq!(status(root).unwrap().staged().count(), 0);
        assert_eq!(
            fs::read_to_string(root.join("a/renamed")).unwrap(),
            "original\n"
        );
    }
}
