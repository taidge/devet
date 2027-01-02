//! Apply only the selected unified hunk to the index. The display has expanded
//! tabs, cropped lines and lossy UTF-8, so it must never be used as patch data.
use super::*;

#[derive(Debug)]
pub(super) struct Snapshot {
    root: PathBuf,
    branch: String,
    head: String,
    change: Change,
    raw: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Hunk {
    source: Arc<Snapshot>,
    line: usize,
}

pub(super) fn snapshot(now: Status, change: &Change, raw: Vec<u8>) -> Option<Arc<Snapshot>> {
    if !matches!(change.kind, 'M' | 'A' | 'D' | '?') || change.previous.is_some() {
        return None;
    }
    // A mode change, submodule or symlink has effects beyond these lines.
    // Keep the existing whole-file action for those and non-text files.
    let mut found = false;
    for line in raw.split(|&b| b == b'\n') {
        if line.starts_with(b"@@ ") {
            found = true;
        } else if line.starts_with(b"old mode ")
            || line.starts_with(b"new mode ")
            || line.starts_with(b"new file mode 1") && !line.starts_with(b"new file mode 100")
            || line.starts_with(b"deleted file mode 1")
                && !line.starts_with(b"deleted file mode 100")
            || line.starts_with(b"index ")
                && (line.ends_with(b" 160000") || line.ends_with(b" 120000"))
            || found && line.starts_with(b"diff --")
        {
            return None;
        }
    }
    found.then(|| {
        Arc::new(Snapshot {
            root: now.root,
            branch: now.branch,
            head: now.head,
            change: change.clone(),
            raw,
        })
    })
}

impl Patch {
    pub fn hunk(&self, id: u64, line: usize) -> Result<Hunk, String> {
        let source = self.source.as_ref().ok_or("This comparison is read-only")?;
        if self.lines.get(line).and_then(|l| l.hunk) != Some((id, source.change.group)) {
            return Err("This diff has changed. Select the hunk again.".into());
        }
        Ok(Hunk {
            source: source.clone(),
            line,
        })
    }

    pub fn hunk_job(&self, id: u64, line: usize) -> Result<Job, String> {
        self.hunk(id, line).map(Job::Hunk)
    }
}

impl Hunk {
    pub fn reverse(&self) -> bool {
        self.source.change.group == Group::Staged
    }

    pub fn change(&self) -> &Change {
        &self.source.change
    }

    /// Extract the coordinate-pinned unified diff payload for `git apply --cached`.
    pub fn patch_bytes(&self) -> Result<Vec<u8>, String> {
        if self.source.change.group == Group::Untracked {
            return Err("Untracked files are staged as complete files".into());
        }
        extract(&self.source.raw, self.line, self.reverse())
    }

    pub(crate) fn matches_snapshot(&self, root: &Path, now: &Status, raw: &[u8]) -> bool {
        root == self.source.root
            && now.branch == self.source.branch
            && now.head == self.source.head
            && now.changes.contains(&self.source.change)
            && raw == self.source.raw
    }

    pub(super) fn apply(&self, root: &Path) -> Result<(), String> {
        let s = &self.source;
        let now = status(root)?;
        let current = raw_diff(root, &s.change)?;
        if !self.matches_snapshot(root, &now, &current) {
            return Err("File or index changed. Review the refreshed diff before retrying.".into());
        }
        if s.change.group == Group::Untracked {
            // --no-index shows one complete file. Use add to honor clean
            // filters, encodings and line-ending normalization for new paths.
            output(command(root).args(["add", "--"]).arg(&s.change.path), false)?;
            return Ok(());
        }
        let bytes = self.patch_bytes()?;
        let mut cmd = command(root);
        cmd.args(["apply", "--cached", "--whitespace=nowarn"]);
        if self.reverse() {
            cmd.arg("--reverse");
        }
        communicate(&mut cmd, false, Some(bytes))?;
        Ok(())
    }
}

fn extract(data: &[u8], number: usize, reverse: bool) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut header = true;
    let mut selected = false;
    for (i, line) in data.split_inclusive(|&b| b == b'\n').enumerate() {
        if line.starts_with(b"@@ ") {
            if selected {
                break;
            }
            header = false;
            selected = i == number;
            if selected {
                // Git starts its context search at the output coordinate.
                // Earlier hunks are omitted, so pin both coordinates to the
                // index side (important when identical context occurs twice).
                let mut parts = line[3..].splitn(3, |&b| b == b' ');
                let mut range = |prefix| -> Result<_, String> {
                    let field = parts
                        .next()
                        .and_then(|s| s.strip_prefix(&[prefix]))
                        .ok_or("Invalid Git hunk range")?;
                    let end = field.iter().position(|b| *b == b',').unwrap_or(field.len());
                    Ok(field.split_at(end))
                };
                let (old, removed) = range(b'-')?;
                let (new, added) = range(b'+')?;
                let suffix = parts.next().ok_or("Invalid Git hunk")?;
                if old == b"0" || new == b"0" {
                    out.extend_from_slice(line);
                } else {
                    let start = if reverse { new } else { old };
                    for bytes in [
                        b"@@ -".as_slice(),
                        start,
                        removed,
                        b" +",
                        start,
                        added,
                        b" ",
                        suffix,
                    ] {
                        out.extend_from_slice(bytes);
                    }
                }
            }
        } else if header || selected {
            out.extend_from_slice(line);
        }
    }
    selected
        .then_some(out)
        .ok_or_else(|| "Hunk no longer available".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fixture;
    use std::fs;

    const NAME: &str = "-汉字 [test].txt";

    fn preview(root: &Path, group: Group) -> Patch {
        let change = status(root)
            .unwrap()
            .changes
            .into_iter()
            .find(|c| c.group == group)
            .unwrap();
        let Outcome::Diff(patch) = run(42, root, Job::Diff(change)).result.unwrap() else {
            panic!()
        };
        patch
    }

    fn choose(patch: &Patch, index: usize) -> Job {
        let line = patch
            .lines
            .iter()
            .filter(|line| line.hunk.is_some())
            .nth(index)
            .unwrap();
        assert!(patch.hunk_job(41, line.number).is_err());
        patch.hunk_job(42, line.number).unwrap()
    }

    fn index(root: &Path) -> Vec<u8> {
        output(command(root).args(["show", &format!(":{NAME}")]), false).unwrap()
    }

    #[test]
    fn stage_and_reverse_only_one_hunk_without_touching_the_worktree() {
        let dir = fixture();
        let root = dir.path();
        let file = root.join(NAME);
        let base = (0..30).map(|n| format!("row {n}\n")).collect::<String>();
        fs::write(&file, &base).unwrap();
        update(root, &choose(&preview(root, Group::Untracked), 0)).unwrap();
        update(root, &choose(&preview(root, Group::Staged), 0)).unwrap();
        assert_eq!(status(root).unwrap().changes[0].group, Group::Untracked);
        output(command(root).args(["add", "--", NAME]), false).unwrap();
        output(command(root).args(["commit", "-m", "root"]), false).unwrap();

        let tail = format!("\t{}汉字", "x".repeat(2300));
        let second = base.replace("row 29\n", &tail);
        let both = format!("first\nextra\n{second}");
        fs::write(&file, &both).unwrap();
        let patch = preview(root, Group::Changes);
        let stale = choose(&patch, 0);
        update(root, &choose(&patch, 1)).unwrap();
        assert_eq!(index(root), second.as_bytes());
        assert!(update(root, &stale).is_err());
        update(root, &choose(&preview(root, Group::Changes), 0)).unwrap();
        assert_eq!(index(root), both.as_bytes());
        update(root, &choose(&preview(root, Group::Staged), 1)).unwrap();
        assert_eq!(index(root), format!("first\nextra\n{base}").as_bytes());
        assert_eq!(fs::read_to_string(&file).unwrap(), both);
        let stale = choose(&preview(root, Group::Changes), 0);
        fs::write(&file, "new external edit").unwrap();
        assert!(update(root, &stale).is_err());
        assert_eq!(index(root), format!("first\nextra\n{base}").as_bytes());
        assert_eq!(fs::read_to_string(file).unwrap(), "new external edit");
    }

    #[test]
    fn selected_hunk_preserves_bytes_and_drops_sibling_hunks() {
        let patch = b"--- a/f\n+++ b/f\n@@ -1 +1,3 @@\n a\n+x\n+y\n@@ -40 +42 @@ fn\n-\xff\r\n+b\n\\ No newline at end of file\n@@ -60 +62 @@\n-c\n+d\n";
        let bytes = extract(patch, 6, false).unwrap();
        assert_eq!(
            bytes,
            b"--- a/f\n+++ b/f\n@@ -40 +40 @@ fn\n-\xff\r\n+b\n\\ No newline at end of file\n"
        );
        assert!(extract(patch, 3, true).is_err());
        assert!(parse_patch("@@ -1 +1 @@\n-1\n+2\n").hunk_job(1, 0).is_err());
    }
}
