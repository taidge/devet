//! The graph compares local commit objects, never a remote URL or a short ref.
use super::{Snapshot, Tracking};
use crate::{
    command,
    history::{self, RefKind, Reference},
    output,
};
use std::path::Path;

fn git(root: &Path, args: &[&str], allow_one: bool) -> Result<String, String> {
    let data = output(
        command(root)
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["--git-dir=.git", "--work-tree=."])
            .args(args),
        allow_one,
    )?;
    String::from_utf8(data).map_err(|_| "Git returned non-UTF-8 tracking information".into())
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Inactive(Tracking),
    Pair {
        local: Reference,
        configured: String,
        upstream: Reference,
    },
}

/// Keep the same ref and commit identity as the history picker. In particular,
/// do not reconstruct the upstream from a remote and branch name: Git applies
/// the fetch refspec and can also track another branch in this worktree.
fn capture(root: &Path) -> Result<State, String> {
    let listing = git(
        root,
        &[
            "for-each-ref",
            "--format=%(HEAD)%00%(upstream)%00%(refname)%09%(symref)%09%(objectname)%09%(objecttype)",
            "refs/heads/",
            "refs/remotes/",
        ],
        false,
    )?;
    let mut branches = std::collections::HashMap::new();
    let mut current = None;
    for row in listing.lines() {
        let (head, tail) = row.split_once('\0').ok_or("Invalid Git HEAD")?;
        let (upstream, raw) = tail.split_once('\0').ok_or("Invalid Git upstream")?;
        let (id, tail) = raw.split_once('\t').ok_or("Invalid Git branch")?;
        let (alias, _) = tail
            .split_once('\t')
            .ok_or("Invalid Git symbolic reference")?;
        if branches.insert(id, (raw, alias)).is_some() {
            return Err("Duplicate Git branch".into());
        }
        if head == "*" && current.replace((raw, upstream)).is_some() {
            return Err("Git HEAD changed while reading branches".into());
        }
    }
    let Some((local, configured)) = current else {
        // A detached HEAD gives status 1. A symbolic branch without a ref
        // has no commits yet, even when other branches already have commits.
        let name = git(root, &["symbolic-ref", "--quiet", "HEAD"], true)?;
        let name = name.trim_end_matches(['\r', '\n']);
        return if name.is_empty() {
            Ok(State::Inactive(Tracking::Detached))
        } else if name.starts_with("refs/heads/") && !branches.contains_key(name) {
            Ok(State::Inactive(Tracking::Unborn))
        } else {
            Err("Git HEAD changed or does not name a local branch".into())
        };
    };
    if configured.is_empty() {
        return Ok(State::Inactive(Tracking::NoUpstream));
    }
    if !configured.starts_with("refs/heads/") && !configured.starts_with("refs/remotes/") {
        return Err("The configured Git upstream is not a branch".into());
    }
    let Some(&(mut upstream, alias)) = branches.get(configured) else {
        return Ok(State::Inactive(Tracking::Gone(configured.into())));
    };
    if !alias.is_empty() {
        // A symbolic remote HEAD must be pinned to its real branch.
        upstream = branches.get(alias).ok_or("Missing upstream branch")?.0;
    }
    if !local.ends_with("\tcommit") || !upstream.ends_with("\tcommit") {
        return Err("A Git tracking endpoint does not point to a commit".into());
    }
    let references = history::parse_references(root, [local, upstream].into_iter())?;
    let [local, upstream]: [Reference; 2] = references
        .try_into()
        .map_err(|_| "A Git tracking endpoint does not point to a commit")?;
    if local.kind != RefKind::Local {
        return Err("Git HEAD is not a local branch".into());
    }
    Ok(State::Pair {
        local,
        configured: configured.into(),
        upstream,
    })
}

pub fn read(root: &Path) -> Result<Tracking, String> {
    read_from(root, capture(root)?)
}

fn read_from(root: &Path, state: State) -> Result<Tracking, String> {
    let result = match &state {
        State::Inactive(reason) => return Ok(reason.clone()),
        State::Pair {
            local, upstream, ..
        } => compare(root, local, upstream)?,
    };
    if capture(root)? != state {
        return Err("Git tracking references changed. Refresh history and try again.".into());
    }
    Ok(result)
}

fn compare(root: &Path, local: &Reference, upstream: &Reference) -> Result<Tracking, String> {
    let (base, incoming, outgoing) = if local.oid == upstream.oid {
        (local.oid.clone(), 0, 0)
    } else {
        // merge-base exits 1 without output for unrelated histories. Other
        // errors (including missing objects) must remain visible as failures.
        let base = git(root, &["merge-base", &local.oid, &upstream.oid], true)?;
        let base = base.trim_end_matches(['\r', '\n']);
        if base.is_empty() {
            return Ok(Tracking::Unrelated);
        }
        if base.len() != local.oid.len() || !base.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid Git merge base".into());
        }
        // The symmetric difference excludes all shared commits, even
        // when criss-cross merges have more than one best common ancestor.
        let range = format!("{}...{}", local.oid, upstream.oid);
        let counts = git(
            root,
            &["rev-list", "--left-right", "--count", &range],
            false,
        )?;
        let mut counts = counts.split_whitespace();
        let mut next = || {
            counts
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or("Invalid Git commit count")
        };
        let outgoing = next()?;
        let incoming = next()?;
        if counts.next().is_some() {
            return Err("Unexpected Git commit counts".into());
        }
        (base.to_owned(), incoming, outgoing)
    };
    Ok(Tracking::Tracked(Snapshot {
        local: local.clone(),
        upstream: upstream.clone(),
        base,
        incoming,
        outgoing,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fixture;

    fn run(root: &Path, args: &[&str]) -> String {
        let bytes = output(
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
        String::from_utf8(bytes).unwrap().trim_end().to_owned()
    }

    fn commit(root: &Path, subject: &str) -> String {
        run(root, &["commit", "--quiet", "--allow-empty", "-m", subject]);
        run(root, &["rev-parse", "--verify", "HEAD"])
    }

    fn next(root: &Path, parent: &str, subject: &str) -> String {
        run(
            root,
            &["commit-tree", "HEAD^{tree}", "-p", parent, "-m", subject],
        )
    }

    fn mapped(root: &Path) {
        // Configure a nonstandard fetch mapping, without a fetch or a server.
        run(root, &["config", "remote.source.url", "."]);
        run(
            root,
            &[
                "config",
                "remote.source.fetch",
                "+refs/heads/*:refs/remotes/cache/*",
            ],
        );
        run(root, &["config", "branch.main.remote", "source"]);
        run(root, &["config", "branch.main.merge", "refs/heads/main"]);
    }

    fn tracked(root: &Path, base: &str, incoming: usize, outgoing: usize) -> Snapshot {
        let Tracking::Tracked(snapshot) = read(root).unwrap() else {
            panic!("Expected a tracked branch");
        };
        assert_eq!(snapshot.base, base);
        assert_eq!(snapshot.incoming, incoming);
        assert_eq!(snapshot.outgoing, outgoing);
        snapshot
    }

    #[test]
    fn local_tracking_and_head_states_do_not_confuse_namesake_tags() {
        let dir = fixture();
        let root = dir.path();
        assert_eq!(read(root).unwrap(), Tracking::Unborn);
        let first = commit(root, "base");
        assert_eq!(read(root).unwrap(), Tracking::NoUpstream);
        run(root, &["branch", "peer"]);
        let tip = commit(root, "local");
        run(root, &["tag", "peer", &tip]);
        run(root, &["tag", "main", &first]);
        run(root, &["config", "branch.main.remote", "."]);
        run(root, &["config", "branch.main.merge", "refs/heads/peer"]);
        let snapshot = tracked(root, &first, 0, 1);
        assert_eq!(snapshot.local.id, "refs/heads/main");
        assert_eq!(snapshot.local.oid, tip);
        assert_eq!(snapshot.upstream.id, "refs/heads/peer");
        assert_eq!(snapshot.upstream.oid, first);
        assert_eq!(snapshot.upstream.kind, RefKind::Local);
        run(root, &["switch", "--detach", "HEAD"]);
        assert_eq!(read(root).unwrap(), Tracking::Detached);
    }

    #[test]
    fn custom_mapping_equal_ahead_behind_diverged_and_gone() {
        let dir = fixture();
        let root = dir.path();
        let first = commit(root, "base");
        mapped(root);
        let remote = "refs/remotes/cache/main";
        run(root, &["tag", "cache/main", &first]);
        assert_eq!(read(root).unwrap(), Tracking::Gone(remote.into()));
        run(root, &["update-ref", remote, &first]);
        let snapshot = tracked(root, &first, 0, 0);
        assert_eq!(snapshot.upstream.id, remote);
        assert_eq!(snapshot.upstream.name, "cache/main");
        assert_eq!(snapshot.upstream.kind, RefKind::Remote);
        commit(root, "local 1");
        let tip = commit(root, "local 2");
        tracked(root, &first, 0, 2);
        let ahead = next(root, &tip, "ahead");
        run(root, &["update-ref", remote, &ahead]);
        tracked(root, &tip, 1, 0);
        let fork = next(root, &first, "fork");
        run(root, &["update-ref", remote, &fork]);
        let snapshot = tracked(root, &first, 1, 2);
        assert_eq!(snapshot.local.oid, tip);
        assert_eq!(snapshot.upstream.oid, fork);
        run(root, &["update-ref", "-d", remote]);
        assert_eq!(read(root).unwrap(), Tracking::Gone(remote.into()));
    }

    #[test]
    fn unrelated_histories_invalid_objects_and_missing_worktrees_are_distinct() {
        let dir = fixture();
        let root = dir.path();
        commit(root, "local root");
        mapped(root);
        let orphan = run(root, &["commit-tree", "HEAD^{tree}", "-m", "other root"]);
        let remote = "refs/remotes/cache/main";
        run(root, &["update-ref", remote, &orphan]);
        assert_eq!(read(root).unwrap(), Tracking::Unrelated);
        run(root, &["update-ref", remote, "HEAD^{tree}"]);
        assert!(read(root).is_err());
        let nested = root.join("removed");
        std::fs::create_dir(&nested).unwrap();
        assert!(read(&nested).is_err());
    }

    #[test]
    fn late_results_are_rejected_for_either_tip_or_upstream_mapping_changes() {
        let dir = fixture();
        let root = dir.path();
        let first = commit(root, "base");
        mapped(root);
        let remote = "refs/remotes/cache/main";
        run(root, &["update-ref", remote, &first]);
        let before = capture(root).unwrap();
        let tip = commit(root, "new");
        assert!(read_from(root, before).is_err());
        let before = capture(root).unwrap();
        run(root, &["update-ref", remote, &tip]);
        assert!(read_from(root, before).is_err());
        run(root, &["update-ref", "refs/remotes/cache/other", &tip]);
        let before = capture(root).unwrap();
        run(root, &["config", "branch.main.merge", "refs/heads/other"]);
        assert!(read_from(root, before).is_err());
        assert_eq!(tracked(root, &tip, 0, 0).upstream.name, "cache/other");
    }
}
