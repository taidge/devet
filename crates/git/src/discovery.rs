//! Discover worktrees without reading their index or enumerating changes.
use super::{Discovery, Repository, command, output};
use std::{
    collections::{BTreeSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
};

const MAX_DEPTH: usize = 6;
const MAX_DIRECTORIES: usize = 4096;
const MAX_ENTRIES: usize = 60_000;
// Bound Git processes even when many markers are broken.
const MAX_CANDIDATES: usize = 32;

fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and other reparse points can also redirect directory walks.
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    dunce::canonicalize(path).map_err(|e| format!("{} · {e}", path.display()))
}

fn marker(root: &Path) -> Result<bool, String> {
    let path = root.join(".git");
    match fs::symlink_metadata(&path) {
        // Linked worktrees and initialized submodules have a file here.
        Ok(m) if !link(&m) && (m.is_file() || m.is_dir()) => Ok(true),
        Ok(_) => Err(format!("Invalid Git marker at {}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{} · {e}", path.display())),
    }
}

fn top_level(path: &Path) -> Result<PathBuf, String> {
    let data = output(command(path).args(["rev-parse", "--show-toplevel"]), false)?;
    let text = std::str::from_utf8(&data).map_err(|_| "Invalid Git path encoding")?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    #[cfg(windows)]
    let text = text.strip_suffix('\r').unwrap_or(text);
    let top = Path::new(text);
    if !top.is_absolute() {
        return Err("Git did not return an absolute working tree".into());
    }
    canonical(top)
}

/// Recheck an identity returned by discovery before dispatching a repository
/// operation. In particular, do not let Git climb out of a removed submodule.
pub fn checked_root(root: &Path) -> Result<PathBuf, String> {
    let changed = || {
        format!(
            "Git repository changed at {}. Refresh Source Control.",
            root.display()
        )
    };
    let meta = fs::symlink_metadata(root).map_err(|e| format!("{} · {e}", root.display()))?;
    if !meta.is_dir()
        || link(&meta)
        || !root.is_absolute()
        || canonical(root)? != root
        || !marker(root)?
    {
        return Err(changed());
    }
    let actual = top_level(root)?;
    if actual != root {
        return Err(changed());
    }
    Ok(actual)
}

fn branch(root: &Path) -> Result<String, String> {
    // A symbolic HEAD names a branch even before its first commit. Avoid
    // --short, whose output can change if a tag has the same name.
    let data = output(
        command(root).args(["symbolic-ref", "--quiet", "HEAD"]),
        true,
    )?;
    if !data.is_empty() {
        let name = std::str::from_utf8(&data)
            .map_err(|_| "Invalid Git branch encoding")?
            .trim_end_matches(['\r', '\n']);
        return name
            .strip_prefix("refs/heads/")
            .filter(|b| !b.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "Invalid Git branch name".into());
    }
    let id = output(command(root).args(["rev-parse", "--verify", "HEAD"]), false)?;
    let short = id
        .get(..8)
        .filter(|s| s.iter().all(u8::is_ascii_hexdigit))
        .ok_or("Invalid detached HEAD")?;
    Ok(format!("Detached · {}", String::from_utf8_lossy(short)))
}

fn ignored(name: &std::ffi::OsStr) -> bool {
    [
        ".git",
        ".hg",
        ".svn",
        "node_modules",
        "target",
        "dist",
        "build",
        "out",
        ".next",
        ".cache",
        ".venv",
        "__pycache__",
        ".gradle",
    ]
    .iter()
    .any(|skip| name.eq_ignore_ascii_case(skip))
}

fn repository(dir: &Path) -> Result<Repository, String> {
    let root = checked_root(dir)?;
    Ok(Repository {
        branch: branch(&root)?,
        root,
    })
}

/// Prefer the containing worktree, followed by shallow nested worktrees.
/// Search only the chosen workspace, never the containing repo's siblings.
pub fn discover(workspace: &Path) -> Result<Discovery, String> {
    let workspace = canonical(workspace)?;
    if !workspace.is_dir() {
        return Err(format!("Not a directory: {}", workspace.display()));
    }
    let mut result = Discovery::default();
    let mut seen = BTreeSet::new();
    let mut candidates = 0;
    // Git itself decides which ancestor contains the workspace, including
    // discovery ceilings and filesystem boundaries. A redirect outside the
    // ancestor chain cannot introduce a repository.
    match top_level(&workspace) {
        Ok(root) if workspace.starts_with(&root) => {
            let repo = repository(&root)?;
            seen.insert(root.clone());
            result.repositories.push(repo);
            candidates += 1;
        }
        Ok(_) => result.truncated = true,
        Err(e) => {
            // A normal folder without a repository is valid. Distinguish a
            // missing Git binary without matching localized stderr.
            output(command(&workspace).arg("--version"), false)?;
            if marker(&workspace)? {
                return Err(e);
            }
        }
    }
    let mut queue = VecDeque::from([(workspace, 0)]);
    let mut directories = 1;
    let mut entries = 0;
    while let Some((dir, depth)) = queue.pop_front() {
        if depth > 0 {
            match marker(&dir) {
                Ok(true) => {
                    if candidates == MAX_CANDIDATES {
                        result.truncated = true;
                        break;
                    }
                    candidates += 1;
                    match repository(&dir) {
                        Ok(repo) => {
                            if seen.insert(repo.root.clone()) {
                                result.repositories.push(repo);
                            }
                        }
                        Err(_) => result.truncated = true,
                    }
                }
                Ok(false) => {}
                Err(_) => result.truncated = true,
            }
        }
        if entries == MAX_ENTRIES {
            result.truncated = true;
            continue;
        }
        let listing = match fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(e) if depth == 0 => return Err(format!("{} · {e}", dir.display())),
            Err(_) => {
                result.truncated = true;
                continue;
            }
        };
        let mut children = vec![];
        for entry in listing {
            if entries == MAX_ENTRIES {
                result.truncated = true;
                break;
            }
            entries += 1;
            let Ok(entry) = entry else {
                result.truncated = true;
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                result.truncated = true;
                continue;
            };
            if !kind.is_dir() || ignored(&entry.file_name()) {
                continue;
            }
            #[cfg(windows)]
            match entry.metadata() {
                Ok(m) if link(&m) => continue,
                Err(_) => {
                    result.truncated = true;
                    continue;
                }
                _ => {}
            }
            if depth == MAX_DEPTH || directories == MAX_DIRECTORIES {
                result.truncated = true;
                continue;
            }
            directories += 1;
            children.push(entry.path());
        }
        children.sort_unstable();
        queue.extend(children.into_iter().map(|child| (child, depth + 1)));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fixture;
    use tempfile::tempdir;

    fn init(path: &Path) {
        fs::create_dir_all(path).unwrap();
        output(
            command(path).args(["init", "--quiet", "--initial-branch=topic/new"]),
            false,
        )
        .unwrap();
    }

    fn initial_commit(path: &Path) {
        output(
            command(path).args(["commit", "--quiet", "--allow-empty", "-m", "initial"]),
            false,
        )
        .unwrap();
    }

    #[test]
    fn nearest_ancestor_and_nested_worktrees_only_with_unborn_branch_names() {
        let dir = fixture();
        let root = canonical(dir.path()).unwrap();
        let workspace = root.join("项目 space");
        let child = workspace.join("packages").join("lib");
        init(&child);
        init(&root.join("sibling"));
        init(&workspace.join("target").join("build-repository"));
        init(&workspace.join("node_modules").join("vendor"));
        let found = discover(&workspace).unwrap();
        assert!(!found.truncated);
        assert_eq!(
            found.repositories,
            [
                Repository {
                    root: root.clone(),
                    branch: "main".into()
                },
                Repository {
                    root: child.clone(),
                    branch: "topic/new".into()
                },
            ]
        );
        assert_eq!(
            discover(&child).unwrap().repositories,
            [found.repositories[1].clone()]
        );
        assert_eq!(checked_root(&child).unwrap(), child);
        assert!(checked_root(&workspace).is_err());
        // The directory still exists but Git would now choose the parent.
        fs::rename(child.join(".git"), child.join("metadata")).unwrap();
        assert_eq!(top_level(&child).unwrap(), root);
        assert!(checked_root(&child).is_err());
    }

    #[test]
    fn detached_linked_worktree_and_local_submodule_keep_distinct_roots() {
        let dir = fixture();
        let source = fixture();
        let root = canonical(dir.path()).unwrap();
        initial_commit(&root);
        initial_commit(source.path());
        output(
            command(&root).args(["worktree", "add", "--quiet", "--detach", "linked", "HEAD"]),
            false,
        )
        .unwrap();
        let local = canonical(source.path()).unwrap();
        let url = local.to_str().unwrap().replace('\\', "/");
        output(
            command(&root).args([
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "--quiet",
                "--",
                &url,
                "vendor/library",
            ]),
            false,
        )
        .unwrap();
        let linked = root.join("linked");
        let module = root.join("vendor").join("library");
        assert!(linked.join(".git").is_file() && module.join(".git").is_file());
        let id = output(command(&root).args(["rev-parse", "HEAD"]), false).unwrap();
        let detached = format!("Detached · {}", std::str::from_utf8(&id[..8]).unwrap());
        let found = discover(&root).unwrap();
        assert_eq!(
            found.repositories,
            [
                Repository {
                    root,
                    branch: "main".into()
                },
                Repository {
                    root: linked,
                    branch: detached
                },
                Repository {
                    root: module,
                    branch: "main".into()
                },
            ]
        );
        assert!(!found.truncated);
    }

    #[test]
    fn empty_workspace_and_depth_limit_are_distinguishable() {
        let dir = tempdir().unwrap();
        let workspace = canonical(dir.path()).unwrap();
        assert_eq!(discover(&workspace).unwrap(), Discovery::default());
        let last = (0..MAX_DEPTH).fold(workspace.clone(), |path, _| path.join("d"));
        init(&last);
        init(&last.join("beyond"));
        let found = discover(&workspace).unwrap();
        assert!(found.truncated);
        assert_eq!(
            found.repositories,
            [Repository {
                root: last,
                branch: "topic/new".into()
            }]
        );
    }

    #[test]
    fn invalid_nested_markers_do_not_hide_other_repositories_or_admit_redirects() {
        let dir = fixture();
        let root = canonical(dir.path()).unwrap();
        let broken = root.join("broken");
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join(".git"), "gitdir: ./missing\n").unwrap();
        let good = root.join("good");
        init(&good);
        let redirected = root.join("redirect");
        init(&redirected);
        output(
            command(&redirected)
                .args(["config", "--local", "core.worktree"])
                .arg(&good),
            false,
        )
        .unwrap();
        assert!(checked_root(&redirected).is_err());
        let found = discover(&root).unwrap();
        assert!(found.truncated);
        assert_eq!(found.repositories.len(), 2);
        assert_eq!(found.repositories[1].root, good);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn links_cannot_redirect_or_reenter_the_scan() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir as link_dir;
        let dir = fixture();
        let other = fixture();
        let root = canonical(dir.path()).unwrap();
        let child = root.join("child");
        init(&child);
        assert!(checked_root(&child).is_ok());
        fs::rename(&child, root.join("target")).unwrap();
        if let Err(error) = link_dir(other.path(), &child) {
            // Windows may require Developer Mode or a symlink privilege.
            if cfg!(windows) && error.raw_os_error() == Some(1314) {
                return;
            }
            panic!("{error}");
        }
        link_dir(&root, root.join("loop")).unwrap();
        assert!(checked_root(&child).is_err());
        let found = discover(&root).unwrap();
        assert!(!found.truncated);
        assert_eq!(
            found.repositories,
            [Repository {
                root,
                branch: "main".into()
            }]
        );
    }
}
