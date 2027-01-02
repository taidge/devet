//! Transport-independent Git command specifications and verified SCM workflows.
//! Native hosts use `LocalTransport`; SSH or WSL hosts can execute `CommandSpec`
//! over a remote channel while sharing hunk extraction and index verification.
use crate::{
    Change, Group, Hunk, Patch, Status,
    artifacts::{self, Catalog},
    command, communicate_limited, integration,
    merge::{self, Merge},
    parse_editable_patch, parse_porcelain_v2,
    stash::{self, Entry as StashEntry},
    stash_preview,
};
use std::path::{Component, Path};

#[path = "transport_writes.rs"]
mod writes;
pub use writes::*;

pub const DEFAULT_MAX_MIB: u64 = 16;
pub const BLOB_MAX_MIB: u64 = 2;
pub const MAX_COMMIT_MESSAGE: usize = 65_536;

/// Environment variables that must be unset so Git operates strictly on the target worktree.
pub const CLEARED_ENV: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// Non-interactive, network-disabled environment defaults for headless Git commands.
pub const FIXED_ENV: [(&str, &str); 9] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_NO_REPLACE_OBJECTS", "1"),
    ("GIT_ALLOW_PROTOCOL", ""),
    ("GIT_MERGE_AUTOEDIT", "no"),
    ("GIT_EDITOR", ":"),
    ("GIT_SEQUENCE_EDITOR", ":"),
    ("LC_ALL", "C"),
];

/// Global flags prepended before subcommand arguments.
pub const BASE_ARGS: [&str; 6] = [
    "--no-pager",
    "--literal-pathspecs",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "color.ui=false",
];

/// A single Git invocation free of shell quoting or host `std::process::Command` state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    /// Subcommand and arguments to pass after `BASE_ARGS`.
    pub args: Vec<String>,
    /// Optional standard input payload (for `commit -F -` or `apply --cached`).
    pub stdin: Option<Vec<u8>>,
    /// Permit exit code 1 (`git diff --no-index` returns 1 when differences exist).
    pub allow_exit_one: bool,
    /// Upper bound on captured stdout in MiB.
    pub max_mib: u64,
}

fn repo_relative_path(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        let Component::Normal(part) = component else {
            return Err("Invalid Git path".into());
        };
        let text = part.to_str().ok_or("Invalid Git path encoding")?;
        if text.is_empty() || text.contains(['/', '\0']) {
            return Err("Invalid Git path".into());
        }
        parts.push(text);
    }
    if parts.is_empty() {
        return Err("Invalid Git path".into());
    }
    Ok(parts.join("/"))
}

fn push_change_paths(args: &mut Vec<String>, change: &Change) -> Result<(), String> {
    args.push(repo_relative_path(&change.path)?);
    if let Some(old) = change.previous() {
        args.push(repo_relative_path(old)?);
    }
    Ok(())
}

impl CommandSpec {
    fn read(args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            args: args.into_iter().map(Into::into).collect(),
            stdin: None,
            allow_exit_one: false,
            max_mib: DEFAULT_MAX_MIB,
        }
    }

    /// Full argument vector including `BASE_ARGS`, ready for `Command::args` or POSIX quoting.
    pub fn full_args(&self) -> Vec<String> {
        BASE_ARGS
            .iter()
            .copied()
            .map(String::from)
            .chain(self.args.iter().cloned())
            .collect()
    }

    pub fn toplevel() -> Self {
        Self::read(["rev-parse", "--show-toplevel"])
    }

    pub fn status() -> Self {
        Self::read([
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--renames",
            "--ignore-submodules=dirty",
        ])
    }

    pub fn diff(change: &Change) -> Result<Self, String> {
        let mut args: Vec<String> = [
            "-c",
            "diff.suppressBlankEmpty=false",
            "diff",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--full-index",
            "--submodule=short",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--unified=3",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let untracked = change.group == Group::Untracked;
        if untracked {
            args.extend(["--no-index".into(), "--".into(), "/dev/null".into()]);
        } else {
            if change.group == Group::Staged {
                args.push("--cached".into());
            }
            args.push("--".into());
        }
        push_change_paths(&mut args, change)?;
        Ok(Self {
            args,
            stdin: None,
            allow_exit_one: untracked,
            max_mib: DEFAULT_MAX_MIB,
        })
    }

    pub fn toggle(change: &Change) -> Result<Self, String> {
        let mut args: Vec<String> = if change.group == Group::Staged {
            vec!["reset".into(), "-q".into(), "--".into()]
        } else {
            vec!["add".into(), "--".into()]
        };
        push_change_paths(&mut args, change)?;
        Ok(Self::read(args))
    }

    pub fn apply_hunk(hunk: &Hunk) -> Result<Self, String> {
        if hunk.change().group == Group::Untracked {
            let mut args = vec!["add".into(), "--".into()];
            args.push(repo_relative_path(&hunk.change().path)?);
            return Ok(Self::read(args));
        }
        let patch = hunk.patch_bytes()?;
        let mut args = vec![
            "apply".to_owned(),
            "--cached".to_owned(),
            "--whitespace=nowarn".to_owned(),
        ];
        if hunk.reverse() {
            args.push("--reverse".into());
        }
        Ok(Self {
            args,
            stdin: Some(patch),
            allow_exit_one: false,
            max_mib: DEFAULT_MAX_MIB,
        })
    }

    pub fn commit(message: &str) -> Result<Self, String> {
        if message.trim().is_empty() || message.contains('\0') || message.len() > MAX_COMMIT_MESSAGE
        {
            return Err("Stage changes and enter a valid commit message".into());
        }
        Ok(Self {
            args: vec!["commit".into(), "-F".into(), "-".into()],
            stdin: Some(message.as_bytes().to_vec()),
            allow_exit_one: false,
            max_mib: DEFAULT_MAX_MIB,
        })
    }

    pub fn index_blob(relative_path: &Path) -> Result<Self, String> {
        let name = repo_relative_path(relative_path)?;
        Ok(Self {
            args: vec!["cat-file".into(), "blob".into(), format!(":0:{name}")],
            stdin: None,
            allow_exit_one: false,
            max_mib: BLOB_MAX_MIB,
        })
    }

    pub fn for_each_ref() -> Self {
        Self::read(artifacts::reader::FOR_EACH_REF_ARGS)
    }

    pub fn peel_tags(tags_stdin: Vec<u8>) -> Self {
        Self {
            args: vec![
                "cat-file".into(),
                "--batch-check=%(objectname) %(objecttype)".into(),
            ],
            stdin: Some(tags_stdin),
            allow_exit_one: false,
            max_mib: DEFAULT_MAX_MIB,
        }
    }

    pub fn commit_metadata(oids_stdin: Vec<u8>) -> Self {
        let mut args: Vec<String> = artifacts::reader::COMMIT_METADATA_ARGS
            .into_iter()
            .map(String::from)
            .collect();
        args.push("--stdin".into());
        Self {
            args,
            stdin: Some(oids_stdin),
            allow_exit_one: false,
            max_mib: DEFAULT_MAX_MIB,
        }
    }

    pub fn stash_symbolic_ref() -> Self {
        Self {
            args: vec!["symbolic-ref".into(), "--quiet".into(), "refs/stash".into()],
            stdin: None,
            allow_exit_one: true,
            max_mib: 1,
        }
    }

    pub fn stash_list() -> Self {
        let mut args: Vec<String> = [
            "-c",
            "submodule.recurse=false",
            "-c",
            "stash.index=false",
            "-c",
            "rerere.enabled=false",
            "-c",
            "log.showSignature=false",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        args.extend(stash::STASH_LIST_ARGS.into_iter().map(String::from));
        Self::read(args)
    }

    pub fn stash_parents(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self::read([
            "-c",
            "log.showSignature=false",
            "rev-list",
            "--parents",
            "-1",
            oid,
            "--",
        ]))
    }

    pub fn stash_diff_tree(revs: &[&str]) -> Result<Self, String> {
        if revs.is_empty() || revs.len() > 2 {
            return Err("Invalid stash diff-tree revision arity".into());
        }
        for rev in revs {
            validate_oid(rev)?;
        }
        let mut args: Vec<String> = stash_preview::DIFF_TREE_PREFIX
            .into_iter()
            .map(String::from)
            .collect();
        args.extend(revs.iter().copied().map(String::from));
        args.push("--".into());
        Ok(Self::read(args))
    }

    pub fn unmerged_index(relative_path: &Path) -> Result<Self, String> {
        let name = repo_relative_path(relative_path)?;
        Ok(Self::read([
            "ls-files",
            "--unmerged",
            "--full-name",
            "-z",
            "--",
            &name,
        ]))
    }

    pub fn blob_oid(oid: &str) -> Result<Self, String> {
        validate_oid(oid)?;
        Ok(Self {
            args: vec!["cat-file".into(), "blob".into(), oid.to_owned()],
            stdin: None,
            allow_exit_one: false,
            max_mib: BLOB_MAX_MIB,
        })
    }
}

fn validate_oid(oid: &str) -> Result<(), String> {
    if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid Git object ID".into());
    }
    Ok(())
}

/// Execution backend for Git commands against a local or remote worktree.
pub trait GitTransport {
    fn execute(&self, root: &Path, spec: &CommandSpec) -> Result<Vec<u8>, String>;

    /// Return whether an active merge, cherry-pick, revert, rebase or sequencer state
    /// exists in `.git`, preventing ordinary commits until finished or aborted.
    fn has_active_operation(&self, root: &Path) -> Result<bool, String>;

    /// Return whether an unmerged (`U`) path still contains unresolved conflict markers.
    /// Remote transports default to blocking staging until resolved externally.
    fn has_unresolved_conflicts(
        &self,
        _root: &Path,
        _relative_path: &Path,
    ) -> Result<bool, String> {
        Ok(true)
    }
}

/// Native `std::process::Command` transport sharing Devet's bounded pipe reader.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalTransport;

impl GitTransport for LocalTransport {
    fn execute(&self, root: &Path, spec: &CommandSpec) -> Result<Vec<u8>, String> {
        let mut cmd = command(root);
        cmd.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_MERGE_AUTOEDIT", "no")
            .env("GIT_EDITOR", ":")
            .env("GIT_SEQUENCE_EDITOR", ":")
            .env_remove("GIT_EXTERNAL_DIFF")
            .env("LC_ALL", "C")
            .args(&spec.args);
        communicate_limited(
            &mut cmd,
            spec.allow_exit_one,
            spec.stdin.clone(),
            spec.max_mib,
        )
    }

    fn has_active_operation(&self, root: &Path) -> Result<bool, String> {
        Ok(integration::active(root).is_some())
    }

    fn has_unresolved_conflicts(&self, root: &Path, relative_path: &Path) -> Result<bool, String> {
        Ok(merge::has_unresolved_blocks(root, relative_path))
    }
}

/// Read and parse `git status --porcelain=v2` over `transport`.
pub fn status(transport: &impl GitTransport, root: &Path) -> Result<Status, String> {
    let bytes = transport.execute(root, &CommandSpec::status())?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "Git status contains a non-UTF-8 path")?;
    parse_porcelain_v2(root, text)
}

/// Produce a hunk-stageable `Patch` after verifying that `change` is still current.
pub fn diff(
    transport: &impl GitTransport,
    root: &Path,
    id: u64,
    change: &Change,
    expected: Option<(&str, &str)>,
) -> Result<Patch, String> {
    let now = status(transport, root)?;
    if !now.changes.contains(change)
        || expected.is_some_and(|(branch, head)| branch != now.branch || head != now.head)
    {
        return Err("The file changed. Refresh Source Control.".into());
    }
    let raw = transport.execute(root, &CommandSpec::diff(change)?)?;
    Ok(parse_editable_patch(id, now, change, raw))
}

/// Stage or unstage `change` over `transport` after re-verifying index and conflict state.
pub fn toggle(
    transport: &impl GitTransport,
    root: &Path,
    change: &Change,
) -> Result<Status, String> {
    let now = status(transport, root)?;
    if !now.changes.contains(change) {
        return Err("The index changed. Refresh and review this file.".into());
    }
    if change.kind == 'U' && transport.has_unresolved_conflicts(root, &change.path)? {
        return Err("Resolve the conflict markers before staging this file.".into());
    }
    transport.execute(root, &CommandSpec::toggle(change)?)?;
    status(transport, root)
}

/// Stage or unstage a single unified diff `Hunk` over `transport` after verifying
/// that the repository head, index entry, and raw diff bytes have not drifted.
pub fn apply_hunk(
    transport: &impl GitTransport,
    root: &Path,
    hunk: &Hunk,
) -> Result<Status, String> {
    let now = status(transport, root)?;
    let raw = transport.execute(root, &CommandSpec::diff(hunk.change())?)?;
    if !hunk.matches_snapshot(root, &now, &raw) {
        return Err("File or index changed. Review the refreshed diff before retrying.".into());
    }
    transport.execute(root, &CommandSpec::apply_hunk(hunk)?)?;
    status(transport, root)
}

/// Commit staged changes via stdin (`commit -F -`) after checking operation state and staged set.
pub fn commit(
    transport: &impl GitTransport,
    root: &Path,
    branch: &str,
    head: &str,
    staged: &[Change],
    message: &str,
) -> Result<Status, String> {
    if staged.is_empty() {
        return Err("Stage changes and enter a commit message".into());
    }
    let spec = CommandSpec::commit(message)?;
    if transport.has_active_operation(root)? {
        return Err("Use Continue to finish the current Git operation.".into());
    }
    let now = status(transport, root)?;
    if now.branch != branch || now.head != head || !now.staged().eq(staged.iter()) {
        return Err("Index changed. Refresh and review the staged changes.".into());
    }
    transport.execute(root, &spec)?;
    status(transport, root)
}

/// Read the UTF-8 stage-zero index blob for `relative_path` (up to 2 MiB) over `transport`.
pub fn index_text(
    transport: &impl GitTransport,
    root: &Path,
    relative_path: &Path,
) -> Result<String, String> {
    let data = transport.execute(root, &CommandSpec::index_blob(relative_path)?)?;
    decode_utf8_blob(data, "Index blob")
}

fn decode_utf8_blob(data: Vec<u8>, kind: &str) -> Result<String, String> {
    if data.contains(&0) {
        return Err(format!("Binary file in {kind}"));
    }
    String::from_utf8(data).map_err(|_| format!("{kind} is not UTF-8"))
}

/// Read the race-verified branch, remote-branch, and tag `Catalog` over `transport`.
pub fn catalog(transport: &impl GitTransport, root: &Path) -> Result<Catalog, String> {
    let read_refs = || {
        let bytes = transport.execute(root, &CommandSpec::for_each_ref())?;
        String::from_utf8(bytes).map_err(|_| "Git returned a non-UTF-8 reference".into())
    };
    artifacts::reader::read_catalog_with(
        read_refs,
        |tags_stdin| transport.execute(root, &CommandSpec::peel_tags(tags_stdin)),
        |stdin| transport.execute(root, &CommandSpec::commit_metadata(stdin)),
    )
}

/// List all stash entries over `transport`, rejecting symbolic `refs/stash` refs.
pub fn stashes(transport: &impl GitTransport, root: &Path) -> Result<Vec<StashEntry>, String> {
    if !transport
        .execute(root, &CommandSpec::stash_symbolic_ref())?
        .is_empty()
    {
        return Err("Cannot manage a symbolic stash reference.".into());
    }
    let bytes = transport.execute(root, &CommandSpec::stash_list())?;
    stash::parse_list(&bytes)
}

/// Render a three-section (`Staged changes`, `Unstaged changes`, `Untracked files`)
/// unified diff `Patch` for a `StashEntry` over `transport`.
pub fn stash_patch(
    transport: &impl GitTransport,
    root: &Path,
    entry: &StashEntry,
) -> Result<Patch, String> {
    stash_preview::read_with(
        entry,
        || stashes(transport, root),
        |id| transport.execute(root, &CommandSpec::stash_parents(id)?),
        |revs| transport.execute(root, &CommandSpec::stash_diff_tree(revs)?),
    )
}

/// Load a three-way `Merge` conflict snapshot (stages 1, 2, 3, recovered ancestor,
/// and smart/side projection anchors) over `transport` given the remote worktree's
/// conflicted UTF-8 `worktree_text` (fetched via SFTP or VFS).
pub fn load_merge(
    transport: &impl GitTransport,
    root: &Path,
    relative_path: &Path,
    worktree_text: &str,
) -> Result<Merge, String> {
    if worktree_text.contains('\0') {
        return Err("Cannot merge binary files".into());
    }
    if worktree_text.len() as u64 > BLOB_MAX_MIB * 1024 * 1024 {
        return Err("Conflict exceeds 2 MiB".into());
    }
    let rel_str = repo_relative_path(relative_path)?;
    let relative = std::path::PathBuf::from(&rel_str);
    let index = transport.execute(root, &CommandSpec::unmerged_index(&relative)?)?;
    if index.is_empty() {
        return Err("This file is no longer conflicted in the index".into());
    }
    let ids = merge::stages_for(&index, &relative)?;
    let read_stage = |oid: &str| -> Result<String, String> {
        let raw = transport.execute(root, &CommandSpec::blob_oid(oid)?)?;
        decode_utf8_blob(raw, "Conflict stage")
    };
    let current = read_stage(ids[1].ok_or("Missing current file in index")?)?;
    let incoming = read_stage(ids[2].ok_or("Missing incoming file in index")?)?;
    let base_text = ids[0].map(read_stage).transpose()?;
    let full_path = root.join(&relative);
    merge::assemble(
        root,
        relative,
        full_path,
        index,
        worktree_text.to_owned(),
        base_text,
        current,
        incoming,
    )
}

/// Verify that neither the remote worktree conflict file nor its unmerged index
/// stages changed before saving a resolved `Merge`.
pub fn verify_merge(
    transport: &impl GitTransport,
    merge: &Merge,
    current_worktree_text: &str,
) -> Result<(), String> {
    let current_index = transport.execute(
        merge.root(),
        &CommandSpec::unmerged_index(merge.relative_path())?,
    )?;
    if current_index.is_empty() {
        return Err("Conflict stages changed. Reopen the merge editor.".into());
    }
    merge.verify_against(current_worktree_text, &current_index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fixture;
    use std::{cell::Cell, fs, path::PathBuf};

    /// Simulates an SSH transport where the client sees a virtual remote POSIX path
    /// (`/remote/repo`) while the actual Git process runs inside a remote directory.
    struct SimulatedSshTransport {
        actual_root: PathBuf,
        virtual_root: PathBuf,
        active_operation: Cell<bool>,
        calls: Cell<usize>,
    }

    impl GitTransport for SimulatedSshTransport {
        fn execute(&self, root: &Path, spec: &CommandSpec) -> Result<Vec<u8>, String> {
            assert_eq!(root, self.virtual_root);
            self.calls.set(self.calls.get() + 1);
            LocalTransport.execute(&self.actual_root, spec)
        }

        fn has_active_operation(&self, root: &Path) -> Result<bool, String> {
            assert_eq!(root, self.virtual_root);
            Ok(self.active_operation.get())
        }
    }

    #[test]
    fn remote_transport_stages_individual_hunks_reads_index_blobs_and_commits_via_stdin() {
        let dir = fixture();
        let disk = dir.path();
        let file = disk.join("-汉字 [remote].txt");
        fs::write(
            &file,
            "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
        )
        .unwrap();
        let ssh = SimulatedSshTransport {
            actual_root: disk.to_owned(),
            virtual_root: PathBuf::from("/srv/remote-repo"),
            active_operation: Cell::new(false),
            calls: Cell::new(0),
        };
        let vroot = Path::new("/srv/remote-repo");

        let s = status(&ssh, vroot).unwrap();
        assert_eq!(s.root, vroot);
        assert_eq!(s.changes[0].group, Group::Untracked);
        let untracked_patch = diff(&ssh, vroot, 9, &s.changes[0], None).unwrap();
        assert!(
            untracked_patch
                .lines
                .iter()
                .any(|l| l.hunk == Some((9, Group::Untracked)))
        );

        let s = toggle(&ssh, vroot, &s.changes[0]).unwrap();
        let staged: Vec<_> = s.staged().cloned().collect();
        let s = commit(
            &ssh,
            vroot,
            &s.branch,
            &s.head,
            &staged,
            "Initial\n\nBody line",
        )
        .unwrap();
        assert!(s.changes.is_empty());

        // Modify two separated regions (>6 lines apart for --unified=3) and stage only the second hunk.
        fs::write(
            &file,
            "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
        )
        .unwrap();
        let s = status(&ssh, vroot).unwrap();
        let patch = diff(&ssh, vroot, 42, &s.changes[0], Some((&s.branch, &s.head))).unwrap();
        let hunk_lines: Vec<usize> = patch
            .lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| (l.hunk == Some((42, Group::Changes))).then_some(i))
            .collect();
        assert_eq!(hunk_lines.len(), 2);

        let second_hunk = patch.hunk(42, hunk_lines[1]).unwrap();
        let after_stage = apply_hunk(&ssh, vroot, &second_hunk).unwrap();
        assert_eq!(after_stage.changes.len(), 2);
        assert_eq!(
            index_text(&ssh, vroot, Path::new("-汉字 [remote].txt")).unwrap(),
            "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n"
        );

        // Unstage the staged hunk in reverse, then stage it again before testing drift.
        let staged_change = after_stage
            .changes
            .iter()
            .find(|c| c.group == Group::Staged)
            .unwrap();
        let staged_patch = diff(&ssh, vroot, 43, staged_change, None).unwrap();
        let staged_line = staged_patch
            .lines
            .iter()
            .position(|l| l.hunk == Some((43, Group::Staged)))
            .unwrap();
        let unstage_hunk = staged_patch.hunk(43, staged_line).unwrap();
        assert!(unstage_hunk.reverse());
        let after_unstage = apply_hunk(&ssh, vroot, &unstage_hunk).unwrap();
        assert_eq!(after_unstage.changes.len(), 1);
        let after_stage = apply_hunk(&ssh, vroot, &second_hunk).unwrap();

        // Concurrent disk drift invalidates the old hunk handle.
        let first_hunk = patch.hunk(42, hunk_lines[0]).unwrap();
        fs::write(
            &file,
            "CHANGED\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
        )
        .unwrap();
        assert!(apply_hunk(&ssh, vroot, &first_hunk).is_err());

        // Active remote merge/rebase blocks ordinary commits.
        ssh.active_operation.set(true);
        let staged_now: Vec<_> = after_stage.staged().cloned().collect();
        assert!(
            commit(
                &ssh,
                vroot,
                &after_stage.branch,
                &after_stage.head,
                &staged_now,
                "Blocked"
            )
            .unwrap_err()
            .contains("Continue")
        );
        ssh.active_operation.set(false);
        let committed = commit(
            &ssh,
            vroot,
            &after_stage.branch,
            &after_stage.head,
            &staged_now,
            "Second hunk only",
        )
        .unwrap();
        assert_eq!(committed.changes.len(), 1);
        assert_eq!(committed.changes[0].group, Group::Changes);
        assert!(ssh.calls.get() > 0);
    }

    #[test]
    fn command_specs_reject_traversal_nul_bytes_and_empty_messages() {
        assert!(CommandSpec::index_blob(Path::new("")).is_err());
        assert!(CommandSpec::index_blob(Path::new("../secret")).is_err());
        assert!(CommandSpec::index_blob(Path::new("/etc/passwd")).is_err());
        assert!(CommandSpec::commit("   ").is_err());
        assert!(CommandSpec::commit("bad\0msg").is_err());
        assert!(CommandSpec::blob_oid("--flag").is_err());
        assert!(CommandSpec::stash_parents("not-an-oid").is_err());
        assert!(CommandSpec::stash_diff_tree(&[]).is_err());
        assert!(
            CommandSpec::toplevel()
                .full_args()
                .starts_with(&["--no-pager".to_owned(), "--literal-pathspecs".to_owned()])
        );
    }

    #[test]
    fn remote_transport_reads_ref_catalog_stash_previews_and_three_way_merge_conflicts() {
        let dir = fixture();
        let disk = dir.path();
        let run_git = |args: &[&str]| {
            crate::output(
                crate::command(disk)
                    .args(["-c", "tag.gpgSign=false", "-c", "commit.gpgSign=false"])
                    .args(args),
                false,
            )
            .unwrap()
        };

        fs::create_dir_all(disk.join("src")).unwrap();
        let app_file = disk.join("src/app.rs");
        fs::write(&app_file, "fn port() -> u16 {\n    80\n}\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-qm", "base commit"]);
        run_git(&["tag", "v0.1.0"]);
        run_git(&["tag", "-a", "-m", "release tag", "v0.2.0"]);

        let ssh = SimulatedSshTransport {
            actual_root: disk.to_owned(),
            virtual_root: PathBuf::from("/srv/remote-repo"),
            active_operation: Cell::new(false),
            calls: Cell::new(0),
        };
        let vroot = Path::new("/srv/remote-repo");

        // 1. Catalog over remote transport.
        let cat = catalog(&ssh, vroot).unwrap();
        let ref_names: Vec<&str> = cat
            .entries
            .iter()
            .map(|e| e.reference.name.as_str())
            .collect();
        assert!(ref_names.contains(&"v0.1.0"), "{ref_names:?}");
        assert!(ref_names.contains(&"v0.2.0"), "{ref_names:?}");
        assert!(cat.entries.iter().any(|e| e.current));

        // 2. Stash list and 3-section preview over remote transport.
        fs::write(&app_file, "fn port() -> u16 {\n    443\n}\n").unwrap();
        run_git(&["add", "src/app.rs"]);
        fs::write(&app_file, "fn port() -> u16 {\n    8443\n}\n").unwrap();
        fs::write(disk.join("extra.txt"), "untracked\n").unwrap();
        run_git(&[
            "--no-literal-pathspecs",
            "stash",
            "push",
            "-u",
            "-m",
            "wip remote",
        ]);
        let list = stashes(&ssh, vroot).unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].message.contains("wip remote"));
        let preview = stash_patch(&ssh, vroot, &list[0]).unwrap();
        let sections: Vec<&str> = preview
            .lines
            .iter()
            .filter(|l| l.style == "stash-section")
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(
            sections,
            ["Staged changes", "Unstaged changes", "Untracked files"]
        );

        // 3. Three-way merge conflict snapshot & verification over remote transport.
        run_git(&["checkout", "-qb", "topic"]);
        fs::write(&app_file, "fn port() -> u16 {\n    9000\n}\n").unwrap();
        run_git(&["commit", "-qam", "topic port"]);
        run_git(&["checkout", "-q", "-"]);
        fs::write(&app_file, "fn port() -> u16 {\n    8080\n}\n").unwrap();
        run_git(&["commit", "-qam", "main port"]);
        let _ = crate::command(disk).args(["merge", "topic"]).output();

        let conflicted_text = fs::read_to_string(&app_file).unwrap();
        assert!(merge::has_conflict_markers(&conflicted_text));
        let loaded = load_merge(&ssh, vroot, Path::new("src/app.rs"), &conflicted_text).unwrap();
        assert_eq!(loaded.conflicts.len(), 1);
        assert!(loaded.base_text.as_deref().unwrap().contains("80"));
        assert!(loaded.current_text.contains("8080"));
        assert!(loaded.incoming_text.contains("9000"));
        verify_merge(&ssh, &loaded, &conflicted_text).unwrap();
        assert!(verify_merge(&ssh, &loaded, "tampered").is_err());

        let resolved = loaded.render(&[Some(merge::Choice::Incoming)]).unwrap();
        assert!(!merge::has_conflict_markers(&resolved));
        assert!(resolved.contains("9000"));
    }
}
