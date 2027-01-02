//! Read-only history. Pagination is pinned to reference tips, and all file and
//! patch queries use tree objects so working copy changes cannot leak in.
use super::{Patch, checked_path, command, communicate, output, parse_patch};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

const PAGE: usize = 60;

#[path = "history_blob.rs"]
mod blob;
pub use blob::read_blob;

#[derive(Clone, Debug, Default)]
pub struct Commit {
    pub oid: String,
    pub date: String,
    pub author: String,
    pub subject: String,
    pub merge: bool,
    /// Display labels, including the synthetic HEAD decoration.
    pub refs: Vec<String>,
    /// Real references at the first graph read, with tags peeled to commits.
    pub references: Vec<Reference>,
    parents: Vec<String>,
}

impl Commit {
    pub fn first_parent(&self) -> Option<&str> {
        self.parents.first().map(String::as_str)
    }
}

#[derive(Clone)]
pub struct Cursor {
    snapshot: Arc<Snapshot>,
    skip: usize,
}

struct Snapshot {
    // Traversal is filtered, decorations are not. Both are frozen at page 1.
    roots: Vec<u8>,
    head: String,
    references: BTreeMap<String, Vec<Reference>>,
}

/// Columns are stable across adjacent rows. An existing parent lane is
/// joined, never duplicated. Vacated columns can be reused by other branches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphRow {
    pub node: usize,
    pub incoming: Vec<usize>,
    pub outgoing: Vec<usize>,
    pub parents: Vec<usize>,
}

pub fn graph(commits: &[Commit]) -> Vec<GraphRow> {
    fn vacant(lanes: &mut Vec<Option<&str>>) -> usize {
        if let Some(i) = lanes.iter().position(Option::is_none) {
            return i;
        }
        lanes.push(None);
        lanes.len() - 1
    }
    fn active(lanes: &[Option<&str>]) -> Vec<usize> {
        lanes
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.is_some().then_some(i))
            .collect()
    }
    let mut lanes = Vec::new();
    let mut graph = Vec::with_capacity(commits.len());
    for commit in commits {
        let incoming = active(&lanes);
        let node = lanes
            .iter()
            .position(|s| *s == Some(commit.oid.as_str()))
            .unwrap_or_else(|| vacant(&mut lanes));
        lanes[node] = None;
        let mut parents = Vec::new();
        for parent in &commit.parents {
            let lane = lanes
                .iter()
                .position(|s| *s == Some(parent.as_str()))
                .unwrap_or_else(|| {
                    if parents.is_empty() {
                        node
                    } else {
                        vacant(&mut lanes)
                    }
                });
            lanes[lane] = Some(parent.as_str());
            parents.push(lane);
        }
        graph.push(GraphRow {
            node,
            incoming,
            outgoing: active(&lanes),
            parents,
        });
    }
    graph
}

#[derive(Clone, Debug)]
pub struct File {
    pub path: PathBuf,
    pub previous: Option<PathBuf>,
    pub kind: char,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Current,
    Selected(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Reference {
    pub id: String,
    pub name: String,
    pub oid: String,
    pub kind: RefKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefKind {
    Local,
    Remote,
    Tag,
}

/// Fixed commit endpoints, with no implicit merge base or branch lookup.
#[derive(Clone, Debug)]
pub struct Pair {
    pub base: Commit,
    pub target: Commit,
}

pub enum Read {
    Blob {
        commit: String,
        path: PathBuf,
    },
    PairFiles(Pair),
    PairPatch(Pair, File),
    RangeFiles(crate::divergence::Comparison),
    RangePatch(crate::divergence::Comparison, File),
    Pinned {
        head: String,
        reference: Reference,
    },
    Refs,
    Filtered {
        head: String,
        filter: Filter,
    },
    Log {
        head: String,
        cursor: Option<Cursor>,
    },
    Files(Commit),
    Patch(Commit, File),
}

pub enum Data {
    Blob(String),
    Refs(Vec<Reference>),
    Log(Vec<Commit>, Option<Cursor>),
    Files(Vec<File>),
    Patch(Patch),
}

impl Read {
    /// Track both tips against exactly the same reference list as the first
    /// graph page. Older pages and file reads keep their original object IDs.
    pub(super) fn workbench(&self, root: &Path) -> Result<super::Outcome, String> {
        use super::{
            Outcome,
            divergence::{self, Tracking},
        };
        let head = match self {
            Self::Filtered { head, .. } | Self::Pinned { head, .. } => head,
            _ => return self.run(root).map(Outcome::History),
        };
        let refs = references(root)?;
        let tracking = divergence::read(root).and_then(|state| {
            if let Tracking::Tracked(s) = &state
                && (s.local.oid != *head || !refs.contains(&s.local) || !refs.contains(&s.upstream))
            {
                return Err("Branch tips changed. Refresh history to compare.".into());
            }
            Ok(state)
        });
        self.first_page(root, refs)
            .map(|data| Outcome::Graph(data, tracking))
    }

    fn first_page(&self, root: &Path, refs: Vec<Reference>) -> Result<Data, String> {
        match self {
            Self::Pinned { head, reference } => {
                if !refs.contains(reference) {
                    return Err("Branch or tag changed. Refresh and select it again.".into());
                }
                let filter = Filter::Selected(vec![reference.id.clone()]);
                page(root, cursor_from(refs, head, &filter)?)
            }
            Self::Filtered { head, filter } => page(root, cursor_from(refs, head, filter)?),
            _ => unreachable!("only first-page reads have a new reference snapshot"),
        }
    }

    pub(super) fn run(&self, root: &Path) -> Result<Data, String> {
        match self {
            Self::Blob { commit, path } => read_blob(root, commit, path).map(Data::Blob),
            Self::Refs => references(root).map(Data::Refs),
            Self::Pinned { .. } | Self::Filtered { .. } => self.first_page(root, references(root)?),
            Self::Log { head, cursor } => log(root, head, cursor.clone()),
            Self::PairFiles(pair) => compare_pair(root, pair, None),
            Self::PairPatch(pair, file) => compare_pair(root, pair, Some(file)),
            Self::RangeFiles(c) => range(root, &c.base, &c.target.oid, None),
            Self::RangePatch(c, file) => range(root, &c.base, &c.target.oid, Some(file)),
            Self::Files(commit) => files(&tree(root, commit, None)?).map(Data::Files),
            Self::Patch(commit, file) => Ok(Data::Patch(parse_patch(&String::from_utf8_lossy(
                &tree(root, commit, Some(file))?,
            )))),
        }
    }
}

fn oid(value: &str) -> Result<&str, String> {
    if matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(value)
    } else {
        Err("Invalid Git object ID".into())
    }
}

pub(crate) fn references(root: &Path) -> Result<Vec<Reference>, String> {
    // Git refnames cannot contain tabs or newlines. Use the full refname,
    // never an ambiguous branch/tag shorthand or a symbolic remote HEAD.
    let bytes = output(
        command(root).env("GIT_NO_LAZY_FETCH", "1").args([
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%09%(symref)%09%(objectname)%09%(objecttype)",
            "refs/heads/",
            "refs/remotes/",
            "refs/tags/",
        ]),
        false,
    )?;
    let text =
        std::str::from_utf8(&bytes).map_err(|_| "Git history contains a non-UTF-8 reference")?;
    parse_references(root, text.lines())
}

pub(super) fn parse_references<'a>(
    root: &Path,
    rows: impl Iterator<Item = &'a str>,
) -> Result<Vec<Reference>, String> {
    parse_references_with(rows, |input| {
        communicate(
            command(root)
                .env("GIT_NO_LAZY_FETCH", "1")
                .args(["cat-file", "--batch-check=%(objectname) %(objecttype)"]),
            false,
            Some(input),
        )
    })
}

pub(crate) fn parse_references_with<'a>(
    rows: impl Iterator<Item = &'a str>,
    peel_tags: impl FnOnce(Vec<u8>) -> Result<Vec<u8>, String>,
) -> Result<Vec<Reference>, String> {
    let mut refs = Vec::new();
    let mut tags = Vec::new();
    let mut input = Vec::new();
    for row in rows {
        let mut fields = row.split('\t');
        let (Some(id), Some(alias), Some(hash), Some(object), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err("Incomplete Git reference metadata".into());
        };
        if !alias.is_empty() || !matches!(object, "commit" | "tag") {
            continue;
        }
        let (kind, name) = if let Some(name) = id.strip_prefix("refs/heads/") {
            (RefKind::Local, name)
        } else if let Some(name) = id.strip_prefix("refs/remotes/") {
            (RefKind::Remote, name)
        } else if let Some(name) = id.strip_prefix("refs/tags/") {
            (RefKind::Tag, name)
        } else {
            continue;
        };
        let hash = oid(hash)?;
        if object == "tag" {
            // Peel recursively, including annotated tags pointing at tags.
            // Use the captured object ID to avoid a second lookup by name.
            tags.push(refs.len());
            input.extend_from_slice(hash.as_bytes());
            input.extend_from_slice(b"^{}\n");
        }
        refs.push(Reference {
            id: id.to_owned(),
            name: name.to_owned(),
            oid: hash.to_owned(),
            kind,
        });
    }
    if !tags.is_empty() {
        let peeled = peel_tags(input)?;
        let text = std::str::from_utf8(&peeled).map_err(|_| "Invalid Git tag metadata")?;
        let mut answers = text.lines();
        for i in tags {
            let (hash, kind) = answers
                .next()
                .and_then(|s| s.split_once(' '))
                .ok_or("Incomplete Git tag metadata")?;
            if kind == "commit" {
                oid(hash)?.clone_into(&mut refs[i].oid);
            } else {
                // Tags can point to trees or blobs as well as commits.
                refs[i].oid.clear();
            }
        }
        refs.retain(|r| !r.oid.is_empty());
    }
    Ok(refs)
}

fn tips(root: &Path, head: &str, filter: &Filter) -> Result<Cursor, String> {
    cursor_from(references(root)?, head, filter)
}

fn cursor_from(refs: Vec<Reference>, head: &str, filter: &Filter) -> Result<Cursor, String> {
    let mut wanted: BTreeSet<&str> = match filter {
        Filter::Selected(ids) if ids.is_empty() => {
            return Err("Select at least one history reference".into());
        }
        Filter::Selected(ids) => ids.iter().map(String::as_str).collect(),
        _ => BTreeSet::new(),
    };
    let mut references: BTreeMap<String, Vec<Reference>> = BTreeMap::new();
    let mut starts = BTreeSet::new();
    if head != "(initial)" {
        let hash = oid(head)?;
        if !matches!(filter, Filter::Selected(_)) {
            starts.insert(hash.to_owned());
        }
    }
    for reference in refs {
        if matches!(filter, Filter::All) || wanted.remove(reference.id.as_str()) {
            starts.insert(reference.oid.clone());
        }
        references
            .entry(reference.oid.clone())
            .or_default()
            .push(reference);
    }
    if let Some(missing) = wanted.first() {
        return Err(format!(
            "History reference {missing} is no longer available. Refresh the reference list."
        ));
    }
    // Object IDs on stdin avoid command length limits for large selections.
    let mut roots = Vec::new();
    for hash in starts {
        roots.extend_from_slice(hash.as_bytes());
        roots.push(b'\n');
    }
    Ok(Cursor {
        snapshot: Arc::new(Snapshot {
            roots,
            head: head.to_owned(),
            references,
        }),
        skip: 0,
    })
}

fn log(root: &Path, head: &str, cursor: Option<Cursor>) -> Result<Data, String> {
    let cursor = match cursor {
        Some(cursor) => cursor,
        None => tips(root, head, &Filter::All)?,
    };
    page(root, cursor)
}

fn page(root: &Path, mut cursor: Cursor) -> Result<Data, String> {
    if cursor.snapshot.roots.is_empty() {
        return Ok(Data::Log(vec![], None));
    }
    let bytes = communicate(
        pinned(root).args(log_args(cursor.skip)).arg("--stdin"),
        false,
        Some(cursor.snapshot.roots.clone()),
    )?;
    let (mut commits, more) = parse_log(&bytes)?;
    for entry in &mut commits {
        let hash = &entry.oid;
        let references = cursor
            .snapshot
            .references
            .get(hash)
            .cloned()
            .unwrap_or_default();
        let mut refs = Vec::new();
        if hash == &cursor.snapshot.head {
            refs.push("HEAD".into());
        }
        refs.extend(references.iter().map(|r| match r.kind {
            RefKind::Tag => format!("tag: {}", r.name),
            _ => r.name.clone(),
        }));
        entry.refs = refs;
        entry.references = references;
    }
    cursor.skip += commits.len();
    Ok(Data::Log(commits, more.then_some(cursor)))
}

fn log_args(skip: usize) -> Vec<String> {
    let mut args = vec![
        "-c",
        "log.showSignature=false",
        "log",
        "--topo-order",
        "--no-notes",
        "--no-patch",
        "--encoding=UTF-8",
        "-z",
        "--format=tformat:%H%x00%P%x00%as%x00%an%x00%s",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>();
    args.extend([
        format!("--skip={skip}"),
        format!("--max-count={}", PAGE + 1),
    ]);
    args
}

/// Read-only Git arguments for native or remote transports. Pass as separate
/// arguments, with lazy fetch and replacement objects disabled.
pub enum Query<'a> {
    Page { head: &'a str, skip: usize },
    Diff(&'a Commit),
}
impl Query<'_> {
    pub fn args(&self) -> Result<Vec<String>, String> {
        let mut args = match self {
            Self::Page { head, skip } => {
                let mut args = log_args(*skip);
                args.push(oid(head)?.to_owned());
                args
            }
            Self::Diff(entry) => {
                let mut args = [
                    "diff-tree",
                    "-r",
                    "--root",
                    "--no-commit-id",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--find-renames",
                    "--patch",
                    "--unified=3",
                ]
                .map(String::from)
                .to_vec();
                if let Some(base) = entry.first_parent() {
                    args.push(oid(base)?.to_owned());
                }
                args.push(oid(&entry.oid)?.to_owned());
                args
            }
        };
        args.push("--".into());
        Ok(args)
    }
    pub fn read(&self, root: &Path) -> Result<Vec<u8>, String> {
        output(pinned(root).args(self.args()?), false)
    }
}

/// Decode a page and indicate whether another page is available.
pub fn parse_log(bytes: &[u8]) -> Result<(Vec<Commit>, bool), String> {
    let text = String::from_utf8_lossy(bytes);
    let mut fields = text.split_terminator('\0');
    let mut commits = Vec::new();
    while let Some(hash) = fields.next() {
        let mut next = || fields.next().ok_or("Incomplete commit metadata");
        let parents = next()?
            .split_whitespace()
            .map(|s| oid(s).map(str::to_owned))
            .collect::<Result<Vec<_>, _>>()?;
        commits.push(Commit {
            oid: oid(hash)?.to_owned(),
            merge: parents.len() > 1,
            parents,
            refs: vec![],
            references: vec![],
            date: next()?.to_owned(),
            author: next()?.to_owned(),
            subject: next()?.to_owned(),
        });
    }
    let more = commits.len() > PAGE;
    commits.truncate(PAGE);
    Ok((commits, more))
}

#[test]
fn transport_pages_validate_objects_and_bound_results() {
    let hash = "a".repeat(40);
    let record = format!("{hash}\0\x002026-10-01\0Ada\0A title\0");
    let (rows, more) = parse_log(record.repeat(PAGE + 1).as_bytes()).unwrap();
    assert!(more);
    assert_eq!(rows.len(), PAGE);
    assert_eq!(rows[0].subject, "A title");
    assert!(parse_log(hash.as_bytes()).is_err());
    assert!(
        Query::Page {
            head: "--all",
            skip: 0
        }
        .args()
        .is_err()
    );
    assert!(Query::Diff(&rows[0]).args().unwrap().contains(&hash));
}

fn tree(root: &Path, commit: &Commit, file: Option<&File>) -> Result<Vec<u8>, String> {
    // An explicit first parent compares merges just like ordinary commits.
    // For a root commit --root compares with the empty tree.
    // Use the same unreplaced objects as log and the full-text viewer.
    let mut cmd = pinned(root);
    cmd.env("GIT_ATTR_SOURCE", oid(&commit.oid)?);
    diff_tree(cmd, commit.first_parent(), &commit.oid, file)
}

fn pinned(root: &Path) -> std::process::Command {
    let mut cmd = command(root);
    cmd.args(["--git-dir=.git", "--work-tree=."])
        .env("LC_ALL", "C")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    cmd
}

fn validate_commits(root: &Path, ids: &[&str]) -> Result<(), String> {
    // diff-tree accepts trees and tags too. Verify the exact names and types
    // in this repository on each job, including a delayed section expansion.
    // In a SHA-256 repository a 40-digit name could be a unique abbreviation.
    let mut input = Vec::new();
    for &id in ids {
        input.extend_from_slice(oid(id)?.as_bytes());
        input.push(b'\n');
    }
    let result = communicate(
        pinned(root).args(["cat-file", "--batch-check=%(objectname) %(objecttype)"]),
        false,
        Some(input),
    )?;
    let mut lines = std::str::from_utf8(&result)
        .map_err(|_| "Invalid Git object metadata")?
        .lines();
    for &expected in ids {
        let actual = lines.next().and_then(|line| line.strip_suffix(" commit"));
        if !actual.is_some_and(|hash| hash.eq_ignore_ascii_case(expected)) {
            return Err(format!(
                "Commit {expected:.8} is unavailable in this repository"
            ));
        }
    }
    Ok(())
}

fn compare_pair(root: &Path, pair: &Pair, file: Option<&File>) -> Result<Data, String> {
    validate_commits(root, &[&pair.base.oid, &pair.target.oid])?;
    range(root, &pair.base.oid, &pair.target.oid, file)
}

// Both tracking and manual comparisons use the two captured trees directly.
// Do not resolve HEAD, branch names or a merge base while expanding files.
fn range(root: &Path, base: &str, target: &str, file: Option<&File>) -> Result<Data, String> {
    let base = oid(base)?;
    let target = oid(target)?;
    if base.len() != target.len() {
        return Err("Mismatched Git object IDs".into());
    }
    let mut cmd = pinned(root);
    cmd.env("GIT_ATTR_SOURCE", target);
    let bytes = diff_tree(cmd, Some(base), target, file)?;
    if file.is_some() {
        Ok(Data::Patch(parse_patch(&String::from_utf8_lossy(&bytes))))
    } else {
        files(&bytes).map(Data::Files)
    }
}

fn diff_tree(
    mut cmd: std::process::Command,
    base: Option<&str>,
    target: &str,
    file: Option<&File>,
) -> Result<Vec<u8>, String> {
    cmd.env("GIT_NO_LAZY_FETCH", "1").args([
        "diff-tree",
        "-r",
        "--root",
        "--no-commit-id",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--find-renames",
    ]);
    if file.is_some() {
        cmd.args(["--patch", "--unified=3"]);
    } else {
        cmd.args(["--name-status", "-z"]);
    }
    if let Some(parent) = base {
        cmd.arg(oid(parent)?);
    }
    cmd.arg(oid(target)?).arg("--");
    if let Some(file) = file {
        for path in std::iter::once(&file.path).chain(&file.previous) {
            cmd.arg(checked_path(path.to_str().ok_or("Invalid history path")?)?);
        }
    }
    output(&mut cmd, false)
}

fn files(data: &[u8]) -> Result<Vec<File>, String> {
    let mut fields = std::str::from_utf8(data)
        .map_err(|_| "History contains non-UTF-8 paths")?
        .split_terminator('\0');
    let mut changes = Vec::new();
    while let Some(code) = fields.next() {
        let kind = code.chars().next().ok_or("Missing Git file status")?;
        let mut path = || checked_path(fields.next().ok_or("Missing Git file path")?);
        let previous = if matches!(kind, 'C' | 'R') {
            Some(path()?)
        } else {
            None
        };
        changes.push(File {
            path: path()?,
            previous,
            kind,
        });
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{status, tests::fixture};
    use std::fs;

    fn git(root: &Path, args: &[&str]) {
        output(
            command(root)
                .args([
                    "-c",
                    "tag.gpgSign=false",
                    "-c",
                    "tag.forceSignAnnotated=false",
                ])
                .args(args),
            false,
        )
        .unwrap();
    }

    fn selected(ids: &[&str]) -> Filter {
        Filter::Selected(ids.iter().map(|s| s.to_string()).collect())
    }

    fn filtered(root: &Path, head: &str, filter: Filter) -> Vec<Commit> {
        let read = Read::Filtered {
            head: head.into(),
            filter,
        };
        let Data::Log(commits, None) = read.run(root).unwrap() else {
            panic!()
        };
        commits
    }

    #[test]
    fn expanding_a_commit_after_git_replace_keeps_the_original_paths_and_patch() {
        let dir = fixture();
        let root = dir.path();
        fs::write(root.join("path.txt"), "original\n").unwrap();
        git(root, &["add", "path.txt"]);
        git(root, &["commit", "-m", "original"]);
        let head = status(root).unwrap().head;
        let first = filtered(root, &head, Filter::Current).remove(0);
        fs::write(root.join("path.txt"), "different\n").unwrap();
        fs::write(root.join("extra.txt"), "unrelated\n").unwrap();
        git(root, &["add", "-A"]);
        git(root, &["commit", "-m", "second"]);
        git(root, &["replace", &head, "HEAD"]);
        let Data::Files(files) = Read::Files(first.clone()).run(root).unwrap() else {
            panic!()
        };
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, Path::new("path.txt"));
        assert_eq!(files[0].kind, 'A');
        let Data::Patch(patch) = Read::Patch(first, files[0].clone()).run(root).unwrap() else {
            panic!()
        };
        assert!(patch.lines.iter().any(|l| l.text.contains("original")));
        assert!(!patch.lines.iter().any(|l| l.text.contains("different")));
        assert_eq!(
            read_blob(root, &head, Path::new("path.txt")).unwrap(),
            "original\n"
        );
    }

    #[test]
    fn pair_requires_two_complete_commit_objects_in_the_selected_repository() {
        let dir = fixture();
        let root = dir.path();
        fs::write(root.join("note"), "note").unwrap();
        git(root, &["add", "note"]);
        git(root, &["commit", "-m", "one"]);
        git(root, &["tag", "-a", "-m", "annotation", "annotated"]);
        let head = status(root).unwrap().head;
        let tip = filtered(root, &head, Filter::Current).remove(0);
        let pair = Pair {
            base: tip.clone(),
            target: tip.clone(),
        };
        let file = File {
            path: "note".into(),
            previous: None,
            kind: 'M',
        };
        let object = |spec: &str| {
            String::from_utf8(output(command(root).args(["rev-parse", spec]), false).unwrap())
                .unwrap()
                .trim()
                .to_owned()
        };
        for invalid in [
            object("HEAD^{tree}"),
            object("HEAD:note"),
            object("refs/tags/annotated"),
            "0".repeat(head.len()),
            "HEAD".into(),
            "--all".into(),
            head[..12].to_owned(),
        ] {
            let mut bad = pair.clone();
            bad.base.oid.clone_from(&invalid);
            assert!(Read::PairFiles(bad.clone()).run(root).is_err(), "{invalid}");
            std::mem::swap(&mut bad.base, &mut bad.target);
            assert!(
                Read::PairPatch(bad, file.clone()).run(root).is_err(),
                "{invalid}"
            );
        }
        // A stale nested repository must not fall back to the containing one.
        let nested = root.join("gone");
        fs::create_dir(&nested).unwrap();
        assert!(Read::PairFiles(pair.clone()).run(&nested).is_err());
        let other = fixture();
        assert!(
            Read::PairPatch(pair.clone(), file.clone())
                .run(other.path())
                .is_err()
        );
        let escape = File {
            previous: Some("../note".into()),
            ..file
        };
        assert!(Read::PairPatch(pair, escape).run(root).is_err());
    }

    #[test]
    fn pair_with_identical_trees_has_no_implicit_parent_diff() {
        let dir = fixture();
        let root = dir.path();
        fs::write(root.join("note"), "contents").unwrap();
        git(root, &["add", "note"]);
        git(root, &["commit", "-m", "root"]);
        git(root, &["commit", "--allow-empty", "-m", "no change"]);
        let commits = filtered(root, &status(root).unwrap().head, Filter::Current);
        for base in &commits {
            let pair = Pair {
                base: base.clone(),
                target: commits[1].clone(),
            };
            let Data::Files(files) = Read::PairFiles(pair.clone()).run(root).unwrap() else {
                panic!()
            };
            assert!(files.is_empty());
            let mut review = crate::multi::Review::pair(pair, files);
            assert_eq!(review.position(), "No changes");
            assert!(!review.live() && review.next_read().is_none());
        }
    }

    #[test]
    fn reference_picker_peels_tags_and_distinguishes_same_named_refs() {
        let dir = fixture();
        let root = dir.path();
        assert!(matches!(Read::Refs.run(root).unwrap(), Data::Refs(items) if items.is_empty()));
        assert!(filtered(root, "(initial)", Filter::Current).is_empty());
        git(root, &["commit", "--allow-empty", "-m", "base"]);
        let base = status(root).unwrap().head;
        git(root, &["branch", "release"]);
        git(root, &["commit", "--allow-empty", "-m", "tip"]);
        let head = status(root).unwrap().head;
        git(root, &["tag", "light", "HEAD"]);
        git(root, &["tag", "-a", "-m", "release", "release", "HEAD"]);
        git(
            root,
            &["tag", "-a", "-m", "nested", "outer", "refs/tags/release"],
        );
        git(root, &["tag", "tree", "HEAD^{tree}"]);
        git(
            root,
            &["tag", "-a", "-m", "tree", "tree-annotated", "HEAD^{tree}"],
        );
        git(
            root,
            &["update-ref", "refs/remotes/upstream/release", "HEAD"],
        );
        git(
            root,
            &[
                "symbolic-ref",
                "refs/remotes/upstream/HEAD",
                "refs/remotes/upstream/release",
            ],
        );
        let Data::Refs(refs) = Read::Refs.run(root).unwrap() else {
            panic!()
        };
        let names: Vec<_> = refs.iter().map(|r| (r.kind, r.name.as_str())).collect();
        assert_eq!(
            names,
            [
                (RefKind::Local, "main"),
                (RefKind::Local, "release"),
                (RefKind::Remote, "upstream/release"),
                (RefKind::Tag, "light"),
                (RefKind::Tag, "outer"),
                (RefKind::Tag, "release"),
            ]
        );
        assert_eq!(refs[1].oid, base);
        assert!(
            refs.iter()
                .enumerate()
                .all(|(i, r)| i == 1 || r.oid == head)
        );
        assert_eq!(refs[1].id, "refs/heads/release");
        assert_eq!(refs[5].id, "refs/tags/release");
        let only_base = filtered(root, &head, selected(&["refs/heads/release"]));
        assert_eq!(only_base.len(), 1);
        assert_eq!(only_base[0].oid, base);
        assert_eq!(only_base[0].refs, ["release"]);
        assert_eq!(only_base[0].references, [refs[1].clone()]);
        for id in [
            "refs/tags/release",
            "refs/tags/outer",
            "refs/remotes/upstream/release",
        ] {
            let items = filtered(root, &head, selected(&[id]));
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].oid, head);
            assert_eq!(
                items[0].refs,
                [
                    "HEAD",
                    "main",
                    "upstream/release",
                    "tag: light",
                    "tag: outer",
                    "tag: release"
                ]
            );
            assert_eq!(items[1].refs, ["release"]);
            assert_eq!(
                items[0].references,
                refs.iter()
                    .filter(|r| r.oid == head)
                    .cloned()
                    .collect::<Vec<_>>()
            );
            assert_eq!(items[1].references, [refs[1].clone()]);
        }
        for ids in [
            &[][..],
            &["release"],
            &["--all"],
            &["refs/tags/tree"],
            &["refs/remotes/upstream/HEAD"],
            &["refs/heads/main", "refs/heads/gone"],
        ] {
            let read = Read::Filtered {
                head: head.clone(),
                filter: selected(ids),
            };
            assert!(read.run(root).is_err(), "{ids:?}");
        }
    }

    #[test]
    fn current_follows_merges_and_selected_is_a_union_without_implicit_head() {
        let dir = fixture();
        let root = dir.path();
        git(root, &["commit", "--allow-empty", "-m", "base"]);
        let base = status(root).unwrap().head;
        git(root, &["checkout", "-b", "topic"]);
        git(root, &["commit", "--allow-empty", "-m", "feature"]);
        git(root, &["checkout", "main"]);
        git(root, &["merge", "--no-ff", "-m", "merged", "topic"]);
        git(root, &["checkout", "--detach", &base]);
        git(root, &["commit", "--allow-empty", "-m", "tag only"]);
        git(root, &["tag", "-a", "-m", "archive", "archive"]);
        git(root, &["checkout", "main"]);
        let head = status(root).unwrap().head;
        let all = filtered(root, &head, Filter::default());
        assert_eq!(all.len(), 4);
        assert!(all.iter().any(|c| c.subject == "tag only"));
        let current = filtered(root, &head, Filter::Current);
        assert_eq!(current.len(), 3);
        assert!(current[0].merge);
        assert_eq!(graph(&current)[0].parents, [0, 1]);
        assert_eq!(current[1].refs, ["topic"]);
        let subset = filtered(
            root,
            &head,
            selected(&["refs/tags/archive", "refs/heads/topic", "refs/heads/topic"]),
        );
        let mut subjects: Vec<_> = subset.iter().map(|c| c.subject.as_str()).collect();
        subjects.sort_unstable();
        assert_eq!(subjects, ["base", "feature", "tag only"]);
        assert!(subset.iter().all(|c| c.oid != head));
    }

    #[test]
    fn filtered_pagination_pins_both_walk_and_decorations_when_references_change() {
        use std::fmt::Write;
        let dir = fixture();
        let root = dir.path();
        git(root, &["commit", "--allow-empty", "-m", "unrelated"]);
        let head = status(root).unwrap().head;
        // Create a disjoint history longer than a page in one Git process.
        let mut stream = String::new();
        for i in 1..=PAGE + 3 {
            let message = format!("archive {i}");
            writeln!(stream, "commit refs/heads/archive\nmark :{i}\ncommitter Devet <devet@example.invalid> 1700000000 +0000\ndata {}\n{message}", message.len()).unwrap();
            if i > 1 {
                writeln!(stream, "from :{}", i - 1).unwrap();
            }
            stream.push('\n');
        }
        stream.push_str("done\n");
        communicate(
            command(root).args(["fast-import", "--quiet", "--done"]),
            false,
            Some(stream.into_bytes()),
        )
        .unwrap();
        git(
            root,
            &[
                "tag",
                "-a",
                "-m",
                "saved",
                "saved",
                &format!("refs/heads/archive~{PAGE}"),
            ],
        );
        git(
            root,
            &[
                "branch",
                "--no-track",
                "old",
                &format!("refs/heads/archive~{}", PAGE + 1),
            ],
        );
        let read = Read::Filtered {
            head,
            filter: selected(&["refs/heads/archive"]),
        };
        let Data::Log(first, Some(cursor)) = read.run(root).unwrap() else {
            panic!()
        };
        assert_eq!(first.len(), PAGE);
        assert_eq!(first.last().unwrap().subject, "archive 4");
        assert_eq!(first[0].refs, ["archive"]);
        assert_eq!(first[0].references[0].id, "refs/heads/archive");

        git(root, &["update-ref", "refs/heads/archive", "HEAD"]);
        git(root, &["update-ref", "refs/heads/old", "HEAD"]);
        git(root, &["tag", "-d", "saved"]);
        git(root, &["commit", "--allow-empty", "-m", "new head"]);
        let head = status(root).unwrap().head;
        let next = Read::Log {
            head: head.clone(),
            cursor: Some(cursor),
        };
        let Data::Log(tail, None) = next.run(root).unwrap() else {
            panic!()
        };
        assert_eq!(
            tail.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(),
            ["archive 3", "archive 2", "archive 1"]
        );
        assert_eq!(tail[0].refs, ["tag: saved"]);
        for (commit, kind, id) in [
            (&tail[0], RefKind::Tag, "refs/tags/saved"),
            (&tail[1], RefKind::Local, "refs/heads/old"),
        ] {
            assert_eq!(commit.references.len(), 1);
            assert_eq!(commit.references[0].id, id);
            assert_eq!(commit.references[0].kind, kind);
            assert_eq!(commit.references[0].oid, commit.oid);
        }
        assert_eq!(first.last().unwrap().parents[0], tail[0].oid);
        let refreshed = filtered(root, &head, selected(&["refs/heads/archive"]));
        assert_eq!(refreshed.len(), 1);
        assert_eq!(refreshed[0].subject, "unrelated");
        let stale = Read::Filtered {
            head,
            filter: selected(&["refs/tags/saved"]),
        };
        assert!(matches!(stale.run(root), Err(e) if e.contains("refs/tags/saved")));
    }

    #[test]
    fn empty_root_rename_and_historical_diff() {
        let dir = fixture();
        let root = dir.path();
        assert!(
            matches!(log(root,&status(root).unwrap().head,None).unwrap(),Data::Log(items,None) if items.is_empty())
        );
        let a = "汉字 [one].txt";
        let b = "-renamed [two].txt";
        fs::write(root.join(a), "first\n").unwrap();
        git(root, &["add", "--", a]);
        git(root, &["commit", "-m", "第一条记录"]);
        let base = status(root).unwrap().head;
        git(root, &["mv", "--", a, b]);
        git(root, &["commit", "-m", "rename"]);
        let top = status(root).unwrap().head;
        fs::write(root.join(b), "uncaptured edit\n").unwrap();
        git(root, &["add", "--", b]);

        let mut cursor = tips(root, &top, &Filter::All).unwrap();
        let Data::Log(items, None) = log(root, &top, Some(cursor.clone())).unwrap() else {
            panic!()
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].subject, "第一条记录");
        assert_eq!(items[1].oid, base);
        assert_eq!(items[1].first_parent(), None);
        assert_eq!(items[0].first_parent(), Some(base.as_str()));
        for (commit, path) in [(&base, a), (&top, b)] {
            let read = Read::Blob {
                commit: commit.clone(),
                path: path.into(),
            };
            assert!(matches!(read.workbench(root).unwrap(),
                crate::Outcome::History(Data::Blob(text)) if text == "first\n"));
        }
        assert!(read_blob(root, &top, Path::new(a)).is_err());
        let rows = graph(&items);
        assert_eq!(rows[0].outgoing, rows[1].incoming);
        assert_eq!(rows[0].parents, [0]);
        assert!(rows[1].outgoing.is_empty());
        let Data::Files(added) = Read::Files(items[1].clone()).run(root).unwrap() else {
            panic!()
        };
        assert_eq!(added[0].kind, 'A');
        assert_eq!(added[0].path, Path::new(a));
        let Data::Patch(patch) = Read::Patch(items[1].clone(), added[0].clone())
            .run(root)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(patch.additions, 1);
        assert!(patch.lines.iter().any(|l| l.text.ends_with("+first")));
        let Data::Files(renamed) = Read::Files(items[0].clone()).run(root).unwrap() else {
            panic!()
        };
        assert_eq!(renamed[0].kind, 'R');
        assert_eq!(renamed[0].previous.as_deref(), Some(Path::new(a)));
        assert_eq!(renamed[0].path, Path::new(b));
        let patch = tree(root, &items[0], Some(&renamed[0])).unwrap();
        let patch = String::from_utf8_lossy(&patch);
        assert!(patch.contains("rename from") && !patch.contains("uncaptured"));
        git(root, &["commit", "-m", "edit after snapshot"]);
        cursor.skip = 1;
        let Data::Log(tail, None) = log(root, &top, Some(cursor)).unwrap() else {
            panic!()
        };
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].oid, base);
    }

    #[test]
    fn merge_uses_first_parent_tree() {
        let dir = fixture();
        let root = dir.path();
        git(root, &["commit", "--allow-empty", "-m", "root"]);
        git(root, &["checkout", "-b", "topic"]);
        fs::write(root.join("topic.txt"), "feature\n").unwrap();
        git(root, &["add", "--", "topic.txt"]);
        git(root, &["commit", "-m", "feature"]);
        git(root, &["checkout", "main"]);
        git(root, &["merge", "--no-ff", "-m", "merge topic", "topic"]);
        let head = status(root).unwrap().head;
        let Data::Log(entries, _) = log(root, &head, None).unwrap() else {
            panic!()
        };
        assert!(entries[0].merge);
        let rows = graph(&entries);
        assert_eq!(rows[0].parents, [0, 1]);
        assert!(rows[0].incoming.is_empty());
        assert_eq!(rows[1].incoming, [0, 1]);
        assert_eq!(rows[1].node, 1);
        assert_eq!(rows[1].parents, [0]);
        assert!(rows[2].outgoing.is_empty());
        let changes = files(&tree(root, &entries[0], None).unwrap()).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, Path::new("topic.txt"));
        assert_eq!(changes[0].kind, 'A');
    }

    #[test]
    fn graph_includes_unmerged_local_and_remote_branches() {
        let dir = fixture();
        let root = dir.path();
        git(root, &["commit", "--allow-empty", "-m", "base"]);
        git(root, &["checkout", "-b", "other"]);
        git(root, &["commit", "--allow-empty", "-m", "unmerged"]);
        git(
            root,
            &["update-ref", "refs/remotes/upstream/unmerged", "HEAD"],
        );
        git(root, &["checkout", "main"]);
        git(root, &["commit", "--allow-empty", "-m", "local"]);
        let head = status(root).unwrap().head;
        let Data::Log(entries, None) = log(root, &head, None).unwrap() else {
            panic!()
        };
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries.iter().find(|c| c.subject == "local").unwrap().refs,
            ["HEAD", "main"]
        );
        assert_eq!(
            entries
                .iter()
                .find(|c| c.subject == "unmerged")
                .unwrap()
                .refs,
            ["other", "upstream/unmerged"]
        );
        let rows = graph(&entries);
        assert_eq!(rows[0].node, 0);
        assert_eq!(rows[1].node, 1);
        assert_eq!(rows[1].parents, [0]);
        assert_eq!(rows[2].incoming, [0]);
        assert!(rows[2].outgoing.is_empty());
    }

    #[test]
    fn nul_fields_preserve_whitespace_and_reject_malformed_paths() {
        let parsed = files(b"M\0tab\tname\0D\0two\nlines\0").unwrap();
        assert_eq!(parsed[0].path, Path::new("tab\tname"));
        assert_eq!(parsed[1].path, Path::new("two\nlines"));
        assert!(files(b"R100\0from\0").is_err());
        assert!(files(b"A\0../outside\0").is_err());
        assert!(oid("--all").is_err());
    }
}
