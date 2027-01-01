//! Read only the visible repositories, keyed by their full discovery paths.
use super::Batch;
use crate::{Status, command, discovery::checked_root, status_with};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
};

const MAX_WORKERS: usize = 4;

pub fn read(roots: &[PathBuf]) -> Batch {
    read_with(roots, |root| {
        let root = checked_root(root)?;
        let snapshot = pinned_status(&root)?;
        // Do not publish changes if the worktree disappeared or was
        // redirected while the index and working tree were being read.
        checked_root(&root)?;
        Ok(snapshot)
    })
}

fn pinned_status(root: &Path) -> Result<Status, String> {
    // Git must fail if a nested .git disappears between checked_root and
    // process startup. Normal upward discovery would report the parent.
    status_with(
        root,
        command(root)
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["--git-dir=.git", "--work-tree=."]),
    )
}

fn read_with(roots: &[PathBuf], inspect: impl Fn(&Path) -> Result<Status, String> + Sync) -> Batch {
    // The map deduplicates paths before any Git calls. Each worker takes
    // exclusive ownership of one result slot at a time, without holding
    // the queue lock during disk I/O.
    let mut result: Batch = roots
        .iter()
        .cloned()
        .map(|p| (p, Err(String::new())))
        .collect();
    let workers = result.len().min(MAX_WORKERS);
    if workers < 2 {
        for (root, slot) in &mut result {
            *slot = inspect(root);
        }
        return result;
    }
    {
        let jobs = Mutex::new(result.iter_mut());
        let work = || loop {
            let next = jobs.lock().unwrap().next();
            let Some((root, slot)) = next else { break };
            *slot = inspect(root);
        };
        thread::scope(|scope| {
            for _ in 1..workers {
                if thread::Builder::new().spawn_scoped(scope, &work).is_err() {
                    break;
                }
            }
            // The calling SCM worker also drains jobs, even if the OS refused
            // to allocate an additional thread.
            work();
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Group, output, tests::fixture};
    use std::{
        collections::HashSet,
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };

    fn nested(root: &Path, path: &str) -> PathBuf {
        let dir = root.join(path);
        fs::create_dir_all(&dir).unwrap();
        output(
            command(&dir).args(["init", "--quiet", "--initial-branch=topic"]),
            false,
        )
        .unwrap();
        output(
            command(&dir).args(["config", "--local", "core.hooksPath", ".git/no-hooks"]),
            false,
        )
        .unwrap();
        dir
    }

    #[test]
    fn nested_namesakes_keep_identical_changes_separate() {
        let dir = fixture();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let a = nested(&root, "left/common");
        let b = nested(&root, "right/common");
        for child in [&a, &b] {
            fs::write(child.join("same.txt"), "index").unwrap();
            output(command(child).args(["add", "-f", "--", "same.txt"]), false).unwrap();
            fs::write(child.join("same.txt"), "changed in worktree").unwrap();
        }
        let all = read(&[a.clone(), root.clone(), b.clone(), a.clone()]);
        assert_eq!(all.len(), 3);
        assert_eq!(all[&root].as_ref().unwrap().branch, "main");
        for child in [&a, &b] {
            let status = all[child].as_ref().unwrap();
            assert_eq!(&status.root, child);
            assert_eq!(status.branch, "topic");
            assert_eq!(status.changes.len(), 2);
            assert_eq!(status.changes[0].group, Group::Staged);
            assert_eq!(status.changes[1].group, Group::Changes);
            for change in &status.changes {
                assert_eq!(change.path, Path::new("same.txt"));
                assert_eq!(change.repository.as_ref(), child.as_path());
            }
        }
        assert_ne!(
            all[&a].as_ref().unwrap().changes,
            all[&b].as_ref().unwrap().changes
        );
        let only = read(std::slice::from_ref(&a));
        assert_eq!(only.len(), 1);
        assert!(only[&a].is_ok());
    }

    #[test]
    fn missing_marker_removed_root_and_corrupt_index_fail_independently() {
        let dir = fixture();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let child = nested(&root, "child");
        let moved = nested(&root, "moved");
        let broken = nested(&root, "broken");
        let valid = nested(&root, "valid");
        // Simulate a removal just after the worker's initial validation.
        let checked = checked_root(&child).unwrap();
        fs::rename(child.join(".git"), root.join("saved-marker")).unwrap();
        assert!(pinned_status(&checked).is_err());
        fs::rename(&moved, root.join("elsewhere")).unwrap();
        fs::write(broken.join(".git/index"), "broken").unwrap();
        let all = read(&[child.clone(), moved.clone(), broken.clone(), valid.clone()]);
        assert_eq!(all.len(), 4);
        for failed in [&child, &moved, &broken] {
            assert!(!all[failed].as_ref().unwrap_err().is_empty());
        }
        assert_eq!(all[&valid].as_ref().unwrap().root, valid);
        assert!(!all.contains_key(&root));
    }

    #[test]
    fn linked_worktree_is_valid_but_a_redirected_worktree_is_not() {
        let dir = fixture();
        let root = dunce::canonicalize(dir.path()).unwrap();
        output(
            command(&root).args(["commit", "--quiet", "--allow-empty", "-m", "base"]),
            false,
        )
        .unwrap();
        output(
            command(&root).args(["worktree", "add", "--quiet", "--detach", "linked", "HEAD"]),
            false,
        )
        .unwrap();
        let linked = root.join("linked");
        assert!(linked.join(".git").is_file());
        let redirected = nested(&root, "redirected");
        output(
            command(&redirected)
                .args(["config", "--local", "core.worktree"])
                .arg(&root),
            false,
        )
        .unwrap();
        let all = read(&[linked.clone(), redirected.clone()]);
        assert!(all[&redirected].is_err());
        assert_eq!(all[&linked].as_ref().unwrap().root, linked);
        assert!(
            all[&linked]
                .as_ref()
                .unwrap()
                .branch
                .starts_with("Detached")
        );
        assert!(!all.contains_key(&root));
    }

    #[test]
    fn bounded_workers_take_each_unique_job_once() {
        assert!(read(&[]).is_empty());
        let paths: Vec<PathBuf> = (0..200)
            .map(|n| format!("repo-{}", n % 31).into())
            .collect();
        let workers = Mutex::new(HashSet::new());
        let calls = AtomicUsize::new(0);
        let all = read_with(&paths, |path| {
            workers.lock().unwrap().insert(thread::current().id());
            calls.fetch_add(1, Ordering::Relaxed);
            thread::yield_now();
            Err(path.display().to_string())
        });
        assert!((1..=4).contains(&workers.into_inner().unwrap().len()));
        assert_eq!(calls.load(Ordering::Relaxed), 31);
        assert_eq!(all.len(), 31);
        for (path, result) in all {
            assert_eq!(result.unwrap_err(), path.display().to_string());
        }
    }
}
