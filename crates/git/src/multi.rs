//! A multi-file review keeps a bounded number of raw patches. A fresh ticket
//! identifies each expansion, including reopening the same file after a
//! collapse. Old responses and old hunk buttons cannot target another patch.
use super::{
    Change, Group, Job, Line, Patch, Status,
    divergence::Comparison,
    history::{Commit, Data, File, Pair, Read},
    live_patch,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const FILES: usize = 40;
const LINES: usize = 120;
const EXPANDED: usize = 3;

fn ticket() -> u64 {
    // Separate this namespace from ordinary single-file diff job IDs.
    static NEXT: AtomicU64 = AtomicU64::new(1 << 63);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

enum Revision {
    Commit(Commit),
    Range(Comparison),
    Pair(Pair),
}

enum Source {
    Live {
        staged: bool,
        scope: Option<(Group, PathBuf)>,
        branch: String,
        head: String,
        changes: Vec<Change>,
    },
    Snapshot {
        revision: Revision,
        files: Vec<File>,
    },
}

pub enum Request {
    Live(Change, String, String),
    Snapshot(Commit, File),
    Range(Comparison, File),
    Pair(Pair, File),
}

impl Request {
    pub(super) fn load(&self, root: &Path, id: u64) -> Result<Patch, String> {
        let read = match self {
            Self::Live(change, branch, head) => {
                return live_patch(root, change, id, Some((branch, head)));
            }
            Self::Snapshot(commit, file) => Read::Patch(commit.clone(), file.clone()),
            Self::Range(comparison, file) => Read::RangePatch(comparison.clone(), file.clone()),
            Self::Pair(pair, file) => Read::PairPatch(pair.clone(), file.clone()),
        };
        let Data::Patch(patch) = read.run(root)? else {
            unreachable!()
        };
        Ok(patch)
    }
}

struct Expanded {
    index: usize,
    ticket: u64,
    queued: bool,
    page: usize,
    result: Option<Result<Patch, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Section {
    pub view: u64,
    pub index: usize,
    pub path: String,
    pub kind: char,
    pub active: bool,
    pub expanded: bool,
    pub stats: String,
    pub page: usize,
    pub pages: usize,
    pub lines: Vec<Line>,
}

pub struct Review {
    source: Source,
    view: u64,
    active: usize,
    expanded: Vec<Expanded>,
}

impl Review {
    pub fn working(staged: bool) -> Self {
        Self {
            source: Source::Live {
                staged,
                scope: None,
                branch: String::new(),
                head: String::new(),
                changes: vec![],
            },
            view: ticket(),
            active: 0,
            expanded: vec![],
        }
    }

    /// Keep the group and directory filter when a hunk changes the index.
    pub fn scoped(group: Group, path: PathBuf) -> Self {
        let mut review = Self::working(group == Group::Staged);
        if let Source::Live { scope, .. } = &mut review.source {
            *scope = Some((group, path));
        }
        review
    }

    pub fn snapshot(commit: Commit, files: Vec<File>) -> Self {
        Self::pinned(Revision::Commit(commit), files)
    }

    pub fn comparison(comparison: Comparison, files: Vec<File>) -> Self {
        Self::pinned(Revision::Range(comparison), files)
    }

    pub fn pair(pair: Pair, files: Vec<File>) -> Self {
        Self::pinned(Revision::Pair(pair), files)
    }

    fn pinned(revision: Revision, files: Vec<File>) -> Self {
        let mut review = Self {
            source: Source::Snapshot { revision, files },
            view: ticket(),
            active: 0,
            expanded: vec![],
        };
        review.expand_first();
        review
    }

    pub fn live(&self) -> bool {
        matches!(self.source, Source::Live { .. })
    }

    pub fn title(&self) -> String {
        match &self.source {
            Source::Live {
                scope: Some((group, path)),
                ..
            } => {
                if path.as_os_str().is_empty() {
                    group.title().into()
                } else {
                    format!("{} · {}", group.title(), path.display())
                }
            }
            Source::Live { staged: true, .. } => "Staged Changes".into(),
            Source::Live { .. } => "Working Tree".into(),
            Source::Snapshot {
                revision: Revision::Commit(commit),
                ..
            } => format!("{:.8} · {}", commit.oid, commit.subject),
            Source::Snapshot {
                revision: Revision::Range(range),
                ..
            } => format!(
                "{} · {:.8} → {:.8} · {}",
                range.direction.label(),
                range.base,
                range.target.oid,
                range.target.name
            ),
            Source::Snapshot {
                revision: Revision::Pair(pair),
                ..
            } => format!("Compare · {:.8} → {:.8}", pair.base.oid, pair.target.oid),
        }
    }

    fn len(&self) -> usize {
        match &self.source {
            Source::Live { changes, .. } => changes.len(),
            Source::Snapshot { files, .. } => files.len(),
        }
    }

    pub fn position(&self) -> String {
        match self.len() {
            0 if !self.live() => "No changes".into(),
            0 => "Loading…".into(),
            n => format!("{} / {n}", self.active + 1),
        }
    }

    fn first(&self) -> usize {
        self.active / FILES * FILES
    }

    pub fn range(&self) -> String {
        if self.len() <= FILES {
            return String::new();
        }
        format!(
            "{}–{}",
            self.first() + 1,
            (self.first() + FILES).min(self.len())
        )
    }

    pub fn change(&self) -> Option<&Change> {
        match &self.source {
            Source::Live { changes, .. } => changes.get(self.active),
            _ => None,
        }
    }

    /// Keep the active path after a partial stage. If the last hunk removed
    /// that file from this group, select its successor or the last survivor.
    pub fn reload(&mut self, status: &Status) -> bool {
        let Source::Live {
            staged,
            scope,
            branch,
            head,
            changes,
        } = &mut self.source
        else {
            return true;
        };
        let initial = changes.is_empty();
        let old = std::mem::take(changes);
        *changes = status
            .changes
            .iter()
            .filter(|c| {
                scope
                    .as_ref()
                    .map_or((c.group == Group::Staged) == *staged, |(group, path)| {
                        c.group == *group && (path.as_os_str().is_empty() || c.in_folder(path))
                    })
            })
            .cloned()
            .collect();
        *branch = status.branch.clone();
        *head = status.head.clone();
        self.view = ticket();
        let previous = std::mem::take(&mut self.expanded);
        if changes.is_empty() {
            return false;
        }
        let locate = |index: usize| {
            let path = &old.get(index)?.path;
            changes.iter().position(|c| &c.path == path)
        };
        let active = locate(self.active);
        self.active = active.unwrap_or_else(|| self.active.min(changes.len() - 1));
        let mut slots = vec![];
        for panel in previous {
            if let Some(i) = locate(panel.index)
                && i / FILES == self.active / FILES
            {
                slots.push((i, panel.page));
            }
        }
        if initial {
            self.expand_first();
        } else {
            for (i, page) in slots {
                self.expand(i, page);
            }
            if active.is_none() {
                self.expand(self.active, 0);
            }
        }
        true
    }

    fn expand_first(&mut self) {
        for index in 0..self.len().min(2) {
            self.expand(index, 0);
        }
    }

    fn expand(&mut self, index: usize, page: usize) {
        if self.expanded.iter().any(|e| e.index == index) {
            return;
        }
        if self.expanded.len() == EXPANDED {
            self.expanded.remove(0);
        }
        self.expanded.push(Expanded {
            index,
            ticket: ticket(),
            queued: false,
            page,
            result: None,
        });
    }

    pub fn collapse(&mut self) {
        self.expanded.clear();
    }

    pub fn toggle(&mut self, view: u64, index: usize) -> Result<(), String> {
        self.validate(view, index)?;
        self.active = index;
        if let Some(at) = self.expanded.iter().position(|e| e.index == index) {
            self.expanded.remove(at);
        } else {
            self.expand(index, 0);
        }
        Ok(())
    }

    pub fn navigate(&mut self, delta: isize, window: bool) -> Result<(), String> {
        if self.len() == 0 {
            return Err(if self.live() {
                "File list is loading"
            } else {
                "No changes"
            }
            .into());
        }
        let (size, current, unit) = if window {
            (self.len().div_ceil(FILES), self.active / FILES, FILES)
        } else {
            (self.len(), self.active, 1)
        };
        self.active = (current as isize + delta.signum()).rem_euclid(size as isize) as usize * unit;
        self.expanded.retain(|e| e.index == self.active);
        self.expand(self.active, 0);
        Ok(())
    }

    fn validate(&self, view: u64, index: usize) -> Result<(), String> {
        if self.view != view || index >= self.len() || index / FILES != self.active / FILES {
            return Err("File list changed. Select the file again.".into());
        }
        Ok(())
    }

    pub fn page(&mut self, view: u64, index: usize, delta: isize) -> Result<(), String> {
        self.validate(view, index)?;
        let e = self
            .expanded
            .iter_mut()
            .find(|e| e.index == index)
            .ok_or("File is collapsed")?;
        let Some(Ok(patch)) = &e.result else {
            return Err("Diff unavailable".into());
        };
        e.page = e
            .page
            .saturating_add_signed(delta)
            .min(patch.lines.len().saturating_sub(1) / LINES);
        self.active = index;
        Ok(())
    }

    pub fn hunk(&mut self, id: u64, line: usize) -> Result<Job, String> {
        if !self.live() {
            return Err("History comparisons are read-only".into());
        }
        for e in &self.expanded {
            if e.ticket == id
                && e.page == line / LINES
                && let Some(Ok(patch)) = &e.result
            {
                let job = patch.hunk_job(id, line)?;
                self.active = e.index;
                return Ok(job);
            }
        }
        Err("Diff changed. Review this hunk again.".into())
    }

    pub fn next_read(&mut self) -> Option<(u64, Job)> {
        let slot = self
            .expanded
            .iter_mut()
            .filter(|e| !e.queued)
            .min_by_key(|e| e.index != self.active)?;
        slot.queued = true;
        let request = match &self.source {
            Source::Live {
                changes,
                branch,
                head,
                ..
            } => Request::Live(changes[slot.index].clone(), branch.clone(), head.clone()),
            Source::Snapshot { revision, files } => match revision {
                Revision::Commit(commit) => {
                    Request::Snapshot(commit.clone(), files[slot.index].clone())
                }
                Revision::Range(range) => Request::Range(range.clone(), files[slot.index].clone()),
                Revision::Pair(pair) => Request::Pair(pair.clone(), files[slot.index].clone()),
            },
        };
        Some((slot.ticket, Job::Section(request)))
    }

    pub fn finish(&mut self, id: u64, result: Result<Patch, String>) {
        if let Some(slot) = self
            .expanded
            .iter_mut()
            .find(|e| e.ticket == id && e.queued && e.result.is_none())
        {
            if let Ok(patch) = &result {
                slot.page = slot.page.min(patch.lines.len().saturating_sub(1) / LINES);
            }
            slot.result = Some(result);
        }
    }

    pub fn sections(&self) -> Vec<Section> {
        (self.first()..(self.first() + FILES).min(self.len()))
            .map(|index| {
                let (kind, path, previous) = match &self.source {
                    Source::Live { changes, .. } => {
                        let c = &changes[index];
                        (c.kind, &c.path, c.previous.as_ref())
                    }
                    Source::Snapshot { files, .. } => {
                        let f = &files[index];
                        (f.kind, &f.path, f.previous.as_ref())
                    }
                };
                let path = if let Some(old) = previous {
                    format!("{} → {}", old.display(), path.display())
                } else {
                    path.display().to_string()
                };
                let mut section = Section {
                    view: self.view,
                    index,
                    path,
                    kind,
                    active: self.active == index,
                    expanded: false,
                    stats: String::new(),
                    page: 0,
                    pages: 0,
                    lines: vec![],
                };
                if let Some(slot) = self.expanded.iter().find(|e| e.index == index) {
                    section.expanded = true;
                    match &slot.result {
                        None => section.stats = "Loading…".into(),
                        Some(Err(e)) => section.lines.push(Line {
                            number: 0,
                            text: e.clone(),
                            style: "error",
                            hunk: None,
                        }),
                        Some(Ok(patch)) => {
                            section.stats = format!("+{}  −{}", patch.additions, patch.removals);
                            section.page = slot.page;
                            section.pages = patch.lines.len().div_ceil(LINES);
                            section.lines = patch
                                .lines
                                .iter()
                                .skip(slot.page * LINES)
                                .take(LINES)
                                .cloned()
                                .collect();
                        }
                    }
                }
                section
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Outcome, command,
        divergence::Direction,
        history::{RefKind, Reference},
        output, run, status,
        tests::fixture,
        update,
    };
    use std::fs;

    fn git(root: &Path, args: &[&str]) {
        output(command(root).args(args), false).unwrap();
    }

    fn fill(root: &Path, review: &mut Review) {
        while let Some((ticket, job)) = review.next_read() {
            let Outcome::Diff(patch) = run(ticket, root, job).result.unwrap() else {
                panic!()
            };
            review.finish(ticket, Ok(patch));
        }
    }

    fn hunk(section: &Section, n: usize) -> (u64, usize) {
        let line = section
            .lines
            .iter()
            .filter(|l| l.hunk.is_some())
            .nth(n)
            .unwrap();
        (line.hunk.unwrap().0, line.number)
    }

    fn incoming(base: &str, tip: &str) -> Comparison {
        Comparison {
            direction: Direction::Incoming,
            base: base.to_owned(),
            target: Reference {
                id: "refs/remotes/origin/main".into(),
                name: "origin/main".into(),
                oid: tip.to_owned(),
                kind: RefKind::Remote,
            },
            count: 2,
        }
    }

    #[test]
    fn pair_review_tracks_both_sides_of_a_fork_and_reverses_renames_and_hunks() {
        let dir = fixture();
        let root = dir.path();
        let old = "旧 [2].txt";
        let new = "-renamed [10].txt";
        let work = root.join("work.txt");
        let tip = || {
            let read = Read::Filtered {
                head: status(root).unwrap().head,
                filter: crate::history::Filter::Current,
            };
            let Data::Log(mut commits, _) = read.run(root).unwrap() else {
                panic!()
            };
            commits.remove(0)
        };
        fs::write(root.join(old), "rename me\n").unwrap();
        fs::write(&work, "ancestor\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-m", "shared"]);
        git(root, &["branch", "topic"]);
        fs::write(&work, "left\n").unwrap();
        fs::write(root.join("left.txt"), "only here\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-m", "main only"]);
        let base = tip();
        git(root, &["checkout", "topic"]);
        git(root, &["mv", "--", old, new]);
        fs::write(&work, "right\n").unwrap();
        git(root, &["commit", "-am", "topic only"]);
        let target = tip();

        // Neither the moving branch nor the real index and working file
        // should be consulted by a delayed comparison of the captured pair.
        fs::write(&work, "newer tip\n").unwrap();
        git(root, &["commit", "-am", "later"]);
        fs::write(&work, "staged\n").unwrap();
        git(root, &["add", "work.txt"]);
        fs::write(&work, "working\n").unwrap();
        fs::write(root.join(".gitattributes"), "work.txt -diff\n").unwrap();
        git(root, &["replace", &target.oid, &base.oid]);

        let mut stale = None;
        for reverse in [false, true] {
            let mut pair = Pair {
                base: base.clone(),
                target: target.clone(),
            };
            let (from, to, removed, added, side) = if reverse {
                std::mem::swap(&mut pair.base, &mut pair.target);
                (new, old, "-right", "+left", 'A')
            } else {
                (old, new, "-left", "+right", 'D')
            };
            let Data::Files(files) = Read::PairFiles(pair.clone()).run(root).unwrap() else {
                panic!()
            };
            assert_eq!(files.len(), 3);
            let rename = files.iter().find(|f| f.kind == 'R').unwrap();
            assert_eq!(rename.path, Path::new(to));
            assert_eq!(rename.previous.as_deref(), Some(Path::new(from)));
            let expected = format!("{} → {}", &pair.base.oid[..8], &pair.target.oid[..8]);
            let mut review = Review::pair(pair, files);
            assert!(review.title().contains(&expected));
            assert!(!review.live() && review.change().is_none());
            let view = review.sections()[0].view;
            review.toggle(view, 2).unwrap();
            if let Some((id, job)) = stale.take() {
                let Outcome::Diff(patch) = run(id, root, job).result.unwrap() else {
                    panic!()
                };
                review.finish(id, Ok(patch));
                assert!(review.sections().iter().all(|s| s.stats == "Loading…"));
            }
            fill(root, &mut review);
            let sections = review.sections();
            let renamed = sections.iter().find(|s| s.kind == 'R').unwrap();
            assert_eq!(renamed.path, format!("{from} → {to}"));
            assert!(
                renamed
                    .lines
                    .iter()
                    .any(|l| l.text.starts_with("rename from "))
            );
            assert!(
                sections
                    .iter()
                    .any(|s| s.kind == side && s.path == "left.txt")
            );
            let work = sections.iter().find(|s| s.path == "work.txt").unwrap();
            assert!(work.lines.iter().any(|line| line.text.ends_with(removed)));
            assert!(work.lines.iter().any(|line| line.text.ends_with(added)));
            assert!(
                sections
                    .iter()
                    .flat_map(|s| &s.lines)
                    .all(|line| line.hunk.is_none())
            );
            assert!(review.hunk(view, 0).is_err());
            if !reverse {
                review.collapse();
                review.toggle(view, work.index).unwrap();
                stale = Some(review.next_read().unwrap());
            }
        }
        assert_eq!(fs::read_to_string(&work).unwrap(), "working\n");
        assert_eq!(
            output(command(root).args(["show", ":work.txt"]), false).unwrap(),
            b"staged\n"
        );
    }

    #[test]
    fn comparison_uses_both_captured_commits_even_after_refs_and_files_move() {
        let dir = fixture();
        let root = dir.path();
        let old = "old [a].txt";
        let new = "-new [测试].txt";
        let work = root.join("work.txt");
        let binary = root.join("icon.bin");
        fs::write(root.join(old), "rename this file\n").unwrap();
        fs::write(&work, "base\n").unwrap();
        fs::write(&binary, b"\x00old").unwrap();
        git(root, &["add", "--", "."]);
        git(root, &["commit", "-m", "base"]);
        let base = status(root).unwrap().head;
        fs::rename(root.join(old), root.join(new)).unwrap();
        fs::write(&work, "captured\n").unwrap();
        git(root, &["add", "-A", "--", "."]);
        git(root, &["commit", "-m", "rename and edit"]);
        fs::write(&binary, b"\x00new").unwrap();
        git(root, &["add", "--", "."]);
        git(root, &["commit", "-m", "binary only"]);
        let tip = status(root).unwrap().head;
        let comparison = incoming(&base, &tip);
        git(root, &["update-ref", &comparison.target.id, &tip]);

        // Move both branch tips before requesting the file list. Comparing
        // the captured tip to its first parent would only show the icon.
        git(root, &["update-ref", &comparison.target.id, &base]);
        fs::write(&work, "later commit\n").unwrap();
        git(root, &["commit", "-am", "moved HEAD"]);
        let Data::Files(files) = Read::RangeFiles(comparison.clone()).run(root).unwrap() else {
            panic!()
        };
        assert_eq!(files.len(), 3);
        let renamed = files.iter().find(|file| file.kind == 'R').unwrap();
        assert_eq!(renamed.previous.as_deref(), Some(Path::new(old)));
        assert_eq!(renamed.path, Path::new(new));
        let Data::Patch(rename) = Read::RangePatch(comparison.clone(), renamed.clone())
            .run(root)
            .unwrap()
        else {
            panic!()
        };
        assert!(
            rename
                .lines
                .iter()
                .any(|l| l.text.starts_with("rename from "))
        );
        assert!(
            rename
                .lines
                .iter()
                .any(|l| l.text.starts_with("rename to "))
        );

        // Changes after reading the list must not affect the section jobs.
        fs::write(&work, "index only\n").unwrap();
        git(root, &["add", "--", "work.txt"]);
        fs::write(&work, "worktree only\n").unwrap();
        git(root, &["replace", &tip, &base]);
        let mut review = Review::comparison(comparison, files);
        assert!(!review.live() && review.change().is_none());
        assert!(review.title().contains("Incoming Changes"));
        assert!(review.title().contains(&base[..8]));
        assert!(review.title().contains(&tip[..8]));
        assert!(review.title().contains("origin/main"));
        let view = review.sections()[0].view;
        review.toggle(view, 2).unwrap();
        fill(root, &mut review);
        let sections = review.sections();
        assert!(sections.iter().all(|s| s.expanded));
        assert!(sections.iter().any(|s| s.path == format!("{old} → {new}")));
        assert!(
            sections
                .iter()
                .flat_map(|s| &s.lines)
                .all(|l| l.hunk.is_none())
        );
        let text = sections.iter().find(|s| s.path == "work.txt").unwrap();
        assert_eq!(text.stats, "+1  −1");
        assert!(text.lines.iter().any(|l| l.text.ends_with("-base")));
        assert!(text.lines.iter().any(|l| l.text.ends_with("+captured")));
        let icon = sections.iter().find(|s| s.path == "icon.bin").unwrap();
        assert_eq!(icon.stats, "+0  −0");
        assert!(icon.lines.iter().any(|l| l.text.contains("Binary files")));
        assert!(review.hunk(view, 0).is_err());
        assert_eq!(fs::read_to_string(&work).unwrap(), "worktree only\n");
        assert_eq!(
            output(command(root).args(["show", ":work.txt"]), false).unwrap(),
            b"index only\n"
        );
    }

    #[test]
    fn identical_endpoints_are_an_empty_read_only_outgoing_review() {
        let dir = fixture();
        let root = dir.path();
        git(root, &["commit", "--allow-empty", "-m", "base"]);
        let tip = status(root).unwrap().head;
        let mut comparison = incoming(&tip, &tip);
        comparison.direction = Direction::Outgoing;
        comparison.count = 0;
        comparison.target.kind = RefKind::Local;
        comparison.target.name = "main".into();
        comparison.target.id = "refs/heads/main".into();
        let Data::Files(files) = Read::RangeFiles(comparison.clone()).run(root).unwrap() else {
            panic!()
        };
        assert!(files.is_empty());
        let mut review = Review::comparison(comparison, files);
        assert!(review.title().contains("Outgoing Changes"));
        assert_eq!(review.position(), "No changes");
        assert!(review.sections().is_empty());
        assert!(review.next_read().is_none());
        assert!(review.navigate(1, false).is_err());
    }

    #[test]
    fn comparison_rejects_symbolic_or_malformed_endpoints() {
        let dir = fixture();
        let root = dir.path();
        let oid = "a".repeat(40);
        for comparison in [
            incoming("HEAD", &oid),
            incoming(&oid, "--all"),
            incoming(&oid, &"b".repeat(64)),
        ] {
            let error = Read::RangeFiles(comparison).run(root).err().unwrap();
            assert!(error.contains("object ID"), "{error}");
        }
    }

    #[test]
    fn worktree_and_index_reload_after_hunks_and_reject_expired_reads() {
        let dir = fixture();
        let root = dir.path();
        let base = (0..30).map(|n| format!("line {n}\n")).collect::<String>();
        let file = root.join("a.rs");
        fs::write(&file, &base).unwrap();
        fs::write(root.join("b.rs"), "base\n").unwrap();
        git(root, &["add", "--", "."]);
        git(root, &["commit", "-m", "root"]);
        let edited = format!("inserted\n{base}end\n");
        fs::write(&file, &edited).unwrap();
        fs::write(root.join("b.rs"), "staged only\n").unwrap();
        git(root, &["add", "--", "b.rs"]);
        fs::write(root.join("-new [测试].rs"), "new\n").unwrap();

        let mut working = Review::working(false);
        assert!(working.reload(&status(root).unwrap()));
        let list = working.sections();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].path, "a.rs");
        assert_eq!(list[1].kind, '?');
        let (late, _) = working.next_read().unwrap();
        working.toggle(list[0].view, 0).unwrap();
        working.toggle(list[0].view, 0).unwrap();
        working.finish(late, Err("stale".into()));
        fill(root, &mut working);
        let (ticket, line) = hunk(&working.sections()[0], 1);
        let state = update(root, &working.hunk(ticket, line).unwrap()).unwrap();
        assert!(working.reload(&state));
        assert_eq!(working.change().unwrap().path, Path::new("a.rs"));
        assert!(working.hunk(ticket, line).is_err());
        assert!(working.toggle(list[0].view, 0).is_err());
        assert_eq!(
            output(command(root).args(["show", ":a.rs"]), false).unwrap(),
            format!("{base}end\n").as_bytes()
        );
        fill(root, &mut working);
        let (ticket, line) = hunk(&working.sections()[0], 0);
        let state = update(root, &working.hunk(ticket, line).unwrap()).unwrap();
        assert!(working.reload(&state));
        assert_eq!(working.change().unwrap().kind, '?');
        assert_eq!(working.sections().len(), 1);
        let (id, old_request) = working.next_read().unwrap();

        let mut staged = Review::working(true);
        assert!(staged.reload(&state));
        assert_eq!(staged.sections().len(), 2);
        fill(root, &mut staged);
        let (ticket, line) = hunk(&staged.sections()[0], 0);
        let state = update(root, &staged.hunk(ticket, line).unwrap()).unwrap();
        assert!(staged.reload(&state));
        assert!(staged.hunk(ticket, line).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
        git(root, &["commit", "-m", "advance head"]);
        assert!(run(id, root, old_request).result.is_err());
        assert!(!staged.reload(&status(root).unwrap()));
    }

    #[test]
    fn history_is_pinned_read_only_and_navigable_across_pages() {
        let dir = fixture();
        let root = dir.path();
        for i in 0..FILES + 2 {
            let text = if i == 0 {
                "old\n".repeat(LINES + 1)
            } else {
                format!("file {i}\n")
            };
            fs::write(root.join(format!("f{i:02}.txt")), text).unwrap();
        }
        git(root, &["add", "--", "."]);
        git(root, &["commit", "-m", "root"]);
        let head = status(root).unwrap().head;
        let Data::Log(mut commits, _) = (Read::Log { head, cursor: None }).run(root).unwrap()
        else {
            panic!()
        };
        let commit = commits.remove(0);
        let Data::Files(files) = Read::Files(commit.clone()).run(root).unwrap() else {
            panic!()
        };
        fs::write(root.join("f00.txt"), "edited\n").unwrap();
        let mut review = Review::snapshot(commit, files);
        fill(root, &mut review);
        let list = review.sections();
        assert_eq!(list.len(), FILES);
        assert_eq!(list[0].pages, 2);
        assert!(list[0].lines.iter().any(|line| line.text.ends_with("+old")));
        assert!(list[0].lines.iter().all(|line| line.hunk.is_none()));
        review.page(list[0].view, 0, 1).unwrap();
        assert_eq!(review.sections()[0].page, 1);
        review.navigate(-1, false).unwrap();
        assert_eq!(review.sections()[1].path, "f41.txt");
        assert!(review.sections()[1].active);
        assert!(review.toggle(list[0].view, 0).is_err());
        review.navigate(1, true).unwrap();
        assert!(review.sections()[0].active);
        review.collapse();
        assert!(review.next_read().is_none());
        for i in 0..5 {
            review.toggle(list[0].view, i).unwrap();
        }
        assert_eq!(
            review.sections().iter().filter(|s| s.expanded).count(),
            EXPANDED
        );
        assert!(review.change().is_none());
    }
}
