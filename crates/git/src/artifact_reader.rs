//! Local-only SCM resource snapshots. Ref names are never revision arguments.
use super::{Artifact, Catalog};
use crate::{
    Branch, command, communicate,
    history::{self, RefKind, Reference},
    output,
};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

pub(crate) const FOR_EACH_REF_ARGS: [&str; 6] = [
    "for-each-ref",
    "--sort=refname",
    concat!(
        "--format=%(refname)%09%(symref)%09%(objectname)%09%(objecttype)",
        "%00%(HEAD)%09%(upstream:short)%09%(upstream:track,nobracket)"
    ),
    "refs/heads/",
    "refs/remotes/",
    "refs/tags/",
];

pub(crate) const COMMIT_METADATA_ARGS: [&str; 10] = [
    "-c",
    "log.showSignature=false",
    "log",
    "--no-walk=unsorted",
    "--no-decorate",
    "--no-notes",
    "--no-patch",
    "--encoding=UTF-8",
    "-z",
    "--format=tformat:%H%x00%ct%x00%s",
];

pub fn read(root: &Path) -> Result<Catalog, String> {
    let snapshot = refs(root)?;
    catalog(root, &snapshot)
}

fn catalog(root: &Path, snapshot: &str) -> Result<Catalog, String> {
    build_catalog_from_snapshot(
        snapshot,
        |input| {
            communicate(
                command(root)
                    .env("GIT_NO_LAZY_FETCH", "1")
                    .args(["cat-file", "--batch-check=%(objectname) %(objecttype)"]),
                false,
                Some(input),
            )
        },
        |stdin| {
            communicate(
                command(root)
                    .env("GIT_NO_LAZY_FETCH", "1")
                    .args(COMMIT_METADATA_ARGS)
                    .arg("--stdin"),
                false,
                Some(stdin),
            )
        },
        || refs(root),
    )
}

fn refs(root: &Path) -> Result<String, String> {
    // The first four fields match the history picker. Capture the raw object
    // name and upstream for switching in the very same observation as HEAD.
    let bytes = output(
        command(root)
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("LC_ALL", "C")
            .args(FOR_EACH_REF_ARGS),
        false,
    )?;
    String::from_utf8(bytes).map_err(|_| "Git returned a non-UTF-8 reference".into())
}

pub(crate) fn read_catalog_with(
    mut read_refs: impl FnMut() -> Result<String, String>,
    peel_tags: impl FnOnce(Vec<u8>) -> Result<Vec<u8>, String>,
    load_commits: impl FnOnce(Vec<u8>) -> Result<Vec<u8>, String>,
) -> Result<Catalog, String> {
    let snapshot = read_refs()?;
    build_catalog_from_snapshot(&snapshot, peel_tags, load_commits, read_refs)
}

fn build_catalog_from_snapshot(
    snapshot: &str,
    peel_tags: impl FnOnce(Vec<u8>) -> Result<Vec<u8>, String>,
    load_commits: impl FnOnce(Vec<u8>) -> Result<Vec<u8>, String>,
    mut reread_refs: impl FnMut() -> Result<String, String>,
) -> Result<Catalog, String> {
    let mut details = HashMap::new();
    let mut rows = Vec::new();
    for row in snapshot.lines() {
        let (raw, extra) = row.split_once('\0').ok_or("Incomplete Git reference")?;
        let mut fields = raw.split('\t');
        let id = fields.next().ok_or("Missing Git reference")?;
        let oid = fields.nth(1).ok_or("Missing Git object ID")?;
        let mut extra = extra.split('\t');
        let (Some(head), Some(upstream), Some(tracking), None) =
            (extra.next(), extra.next(), extra.next(), extra.next())
        else {
            return Err("Incomplete Git branch details".into());
        };
        if details
            .insert(id, (oid, head, upstream, tracking))
            .is_some()
        {
            return Err("Duplicate Git reference".into());
        }
        rows.push(raw);
    }
    let references = history::parse_references_with(rows.into_iter(), peel_tags)?;
    let metadata = commits_with(&references, load_commits)?;
    // A concurrent fetch, checkout or upstream change can make a previously
    // valid action target stale even if its peeled commit is unchanged.
    if reread_refs()? != snapshot {
        return Err("Git references changed while reading. Refresh to try again.".into());
    }

    let mut entries = Vec::with_capacity(references.len());
    // Many lightweight tags may alias one commit with an unusually long title.
    let mut remaining = 16usize * 1024 * 1024;
    for reference in references {
        let (timestamp, subject) = metadata
            .get(&reference.oid)
            .ok_or("Missing Git target commit")?;
        remaining = remaining
            .checked_sub(subject.len())
            .ok_or("Git resource titles exceed 16 MiB")?;
        let (oid, head, upstream, tracking) = details[reference.id.as_str()];
        let branch = (reference.kind != RefKind::Tag).then(|| Branch {
            name: reference.name.clone(),
            remote: reference.kind == RefKind::Remote,
            oid: oid.into(),
            upstream: upstream.into(),
        });
        entries.push(Artifact {
            current: head == "*" && reference.kind == RefKind::Local,
            reference,
            branch,
            timestamp: *timestamp,
            tracking: tracking.into(),
            subject: subject.clone(),
        });
    }
    Ok(Catalog { entries })
}

fn commits_with(
    references: &[Reference],
    load_commits: impl FnOnce(Vec<u8>) -> Result<Vec<u8>, String>,
) -> Result<HashMap<String, (i64, String)>, String> {
    let mut metadata = HashMap::new();
    if references.is_empty() {
        return Ok(metadata);
    }
    // One input per distinct peeled commit, independent of the length of
    // Windows command lines. --no-walk also works for unrelated histories.
    let mut unique = HashSet::new();
    let mut input = Vec::new();
    for reference in references {
        if unique.insert(&reference.oid) {
            input.extend_from_slice(reference.oid.as_bytes());
            input.push(b'\n');
        }
    }
    let bytes = load_commits(input)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut fields = text.split_terminator('\0');
    while let Some(oid) = fields.next() {
        let date = fields
            .next()
            .and_then(|s| s.parse::<i64>().ok())
            .ok_or("Invalid commit date")?;
        let subject = fields.next().ok_or("Missing commit subject")?;
        metadata.insert(oid.to_owned(), (date, subject.to_owned()));
    }
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        branches,
        history::{Data, Read},
        tests::fixture,
    };

    fn git(root: &Path, args: &[&str]) {
        output(
            command(root)
                .env("GIT_COMMITTER_DATE", "@1700000000 +0000")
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

    fn assert_consistent(root: &Path) -> Catalog {
        let all = read(root).unwrap();
        let Data::Refs(refs) = Read::Refs.run(root).unwrap() else {
            panic!("Expected a reference snapshot");
        };
        assert!(all.entries.iter().map(|e| &e.reference).eq(&refs));
        assert!(
            all.entries
                .iter()
                .filter_map(|e| e.branch.as_ref())
                .eq(&branches::list(root, false).unwrap())
        );
        all
    }

    fn entry<'a>(all: &'a Catalog, id: &str) -> &'a Artifact {
        all.entries.iter().find(|e| e.reference.id == id).unwrap()
    }

    #[test]
    fn same_named_refs_nested_tags_and_detached_head_use_target_commit_metadata() {
        let dir = fixture();
        let root = dir.path();
        assert!(assert_consistent(root).entries.is_empty());
        git(root, &["commit", "--allow-empty", "-m", "Base\t版本"]);
        git(root, &["tag", "light"]);
        git(root, &["tag", "-a", "-m", "annotation", "release"]);
        git(
            root,
            &[
                "tag",
                "-a",
                "-m",
                "outer annotation",
                "v/outer",
                "refs/tags/release",
            ],
        );
        git(root, &["tag", "tree", "HEAD^{tree}"]);
        git(
            root,
            &["tag", "-a", "-m", "tree", "tree2", "refs/tags/tree"],
        );
        git(root, &["commit", "--allow-empty", "-m", "New head"]);
        git(root, &["branch", "release"]);
        let all = assert_consistent(root);
        assert_eq!(all.entries.len(), 5);
        let main = entry(&all, "refs/heads/main");
        assert!(main.current);
        assert_eq!(main.subject, "New head");
        assert!(!entry(&all, "refs/heads/release").current);
        let light = entry(&all, "refs/tags/light");
        assert_ne!(light.reference.oid, main.reference.oid);
        for id in ["refs/tags/light", "refs/tags/release", "refs/tags/v/outer"] {
            let tag = entry(&all, id);
            assert!(tag.branch.is_none() && !tag.current && tag.tracking.is_empty());
            assert_eq!(tag.reference.oid, light.reference.oid);
            assert_eq!(tag.timestamp, 1_700_000_000);
            assert_eq!(tag.subject, "Base\t版本");
        }
        let old = refs(root).unwrap();
        git(root, &["switch", "--detach", "HEAD"]);
        assert!(catalog(root, &old).is_err());
        assert!(assert_consistent(root).entries.iter().all(|e| !e.current));
    }

    #[test]
    fn local_tracking_uses_short_upstream_and_rejects_stale_snapshots() {
        let dir = fixture();
        let root = dir.path();
        git(root, &["commit", "--allow-empty", "-m", "First"]);
        git(root, &["remote", "add", "origin", "."]);
        git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(
            root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        git(root, &["config", "branch.main.remote", "origin"]);
        git(root, &["config", "branch.main.merge", "refs/heads/main"]);
        git(root, &["commit", "--allow-empty", "-m", "Second"]);
        let all = assert_consistent(root);
        assert_eq!(all.entries.len(), 2);
        let local = entry(&all, "refs/heads/main");
        assert_eq!(local.branch.as_ref().unwrap().upstream, "origin/main");
        assert_eq!(local.tracking, "ahead 1");
        let remote = entry(&all, "refs/remotes/origin/main");
        assert!(remote.branch.as_ref().unwrap().remote && !remote.current);
        assert_eq!(remote.subject, "First");
        let old = refs(root).unwrap();
        git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        assert!(catalog(root, &old).is_err());
        assert!(
            entry(&assert_consistent(root), "refs/heads/main")
                .tracking
                .is_empty()
        );
        git(root, &["update-ref", "-d", "refs/remotes/origin/main"]);
        assert_eq!(
            entry(&assert_consistent(root), "refs/heads/main").tracking,
            "gone"
        );
    }
}
