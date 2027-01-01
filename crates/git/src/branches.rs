//! Plan locally, confirm in the workbench, then recompute the plan before
//! changing a branch, a worktree or a remote ref. No remote lookup occurs
//! while constructing the confirmation dialog.
use super::history::{RefKind, Reference};
use super::{RefEdit, Remote, RemoteOp, RemoteSpec, Status, command, output, status};
use std::path::Path;

#[cfg(test)]
#[path = "branch_edit_tests.rs"]
mod edit_tests;
#[path = "branch_edits.rs"]
mod edits;
pub(super) use edits::resolve_source;
#[path = "fetch.rs"]
pub mod fetch;
#[path = "remote_management.rs"]
mod management;
#[path = "branch_remotes.rs"]
mod remote;
#[path = "sync.rs"]
pub mod sync;
#[path = "sync_transport.rs"]
mod sync_transport;
pub use management::{RemoteInfo, validate_remote_name, validate_remote_url};

pub(super) fn remote_list(root: &Path) -> Result<Vec<RemoteInfo>, String> {
    management::list(root)
}
#[cfg(test)]
#[path = "branch_remote_tests.rs"]
mod remote_tests;

pub(super) fn remotes(root: &Path, op: RemoteOp) -> Result<Vec<Remote>, String> {
    remote::list(root, op)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Branch {
    pub name: String,
    pub remote: bool,
    pub oid: String,
    pub upstream: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Request {
    Edit(crate::RefEdit),
    ManageRemote(crate::RemoteEdit),
    Remote(RemoteSpec),
    Switch(Branch),
    Create(String),
    Delete(Branch),
    Push,
    Pull,
    Fetch,
}

#[derive(PartialEq, Eq)]
struct Target {
    remote: String,
    url: String,
    branch: String,
    publish: bool,
    review: Option<Box<remote::Review>>,
}

#[derive(PartialEq, Eq)]
pub struct Plan {
    request: Request,
    branch: String,
    head: String,
    target: Option<Target>,
    edit_review: Option<Box<edits::Review>>,
    remote_review: Option<Box<management::Review>>,
    local: String,
}

impl Plan {
    pub fn remote_edit(&self) -> Option<&crate::RemoteEdit> {
        match &self.request {
            Request::ManageRemote(edit) => Some(edit),
            _ => None,
        }
    }

    pub fn edit(&self) -> Option<&RefEdit> {
        match &self.request {
            Request::Edit(edit) => Some(edit),
            _ => None,
        }
    }

    pub fn writing(&self) -> bool {
        matches!(
            self.request,
            Request::Switch(_)
                | Request::Create(_)
                | Request::Edit(RefEdit::BranchFrom { .. })
                | Request::Edit(RefEdit::CheckoutDetached(_))
                | Request::Pull
                | Request::Remote(RemoteSpec {
                    op: RemoteOp::Pull,
                    ..
                })
        )
    }

    pub fn title(&self) -> &'static str {
        match self.request {
            Request::ManageRemote(ref edit) => edit.title(),
            Request::Edit(ref edit) => match edit {
                RefEdit::BranchFrom { .. } => "Create Branch From",
                RefEdit::CheckoutDetached(_) => "Checkout Detached",
                RefEdit::Rename { .. } => "Rename Branch",
                RefEdit::CreateTag { .. } => "Create Tag",
                RefEdit::DeleteTag(_) => "Delete Local Tag",
            },
            Request::Remote(ref spec) => match spec.op {
                RemoteOp::Fetch => "Fetch From Remote",
                RemoteOp::Push => "Push to Branch",
                RemoteOp::Publish => "Publish Branch",
                RemoteOp::Pull => "Pull From Branch (Fast-forward Only)",
            },
            Request::Switch(_) => "Switch Branch",
            Request::Create(_) => "Create and Switch Branch",
            Request::Delete(_) => "Delete Merged Branch",
            Request::Push => "Push",
            Request::Pull => "Pull (Fast-forward Only)",
            Request::Fetch => "Fetch",
        }
    }

    pub fn describe(&self, root: &Path) -> String {
        let detail = match &self.request {
            Request::ManageRemote(edit) => self.remote_review.as_ref().unwrap().describe(edit),
            Request::Edit(edit) => self.edit_review.as_ref().unwrap().describe(edit),
            Request::Remote(spec) => remote::describe(self, spec),
            Request::Switch(b) if b.remote => format!(
                "Create local {} tracking {} at {}.",
                self.local,
                b.name,
                short(&b.oid)
            ),
            Request::Switch(b) => format!("Switch to {} at {}.", b.name, short(&b.oid)),
            Request::Create(name) => format!("Create {name} here and switch to it."),
            Request::Delete(b) => format!(
                "Delete merged local branch {} at {}.",
                b.name,
                short(&b.oid)
            ),
            request => {
                let t = self.target.as_ref().unwrap();
                let dest = format!("{}/{}", t.remote, t.branch);
                let action = match request {
                    Request::Push if t.publish => format!("Push to {dest} and set it as upstream."),
                    Request::Push => format!("Push to {dest}."),
                    Request::Pull => format!("Fast-forward from {dest}."),
                    _ => format!("Fetch branch updates from {}.", t.remote),
                };
                format!("{action}\n{}", display_url(&t.url))
            }
        };
        format!(
            "{}\n{}\n\n{detail}",
            root.display(),
            current_position(&self.branch, &self.head)
        )
    }
}

fn current_position(branch: &str, head: &str) -> String {
    if branch.starts_with("Detached · ") {
        format!("Detached HEAD: {}", short(head))
    } else {
        format!("Current branch: {branch} ({})", short(head))
    }
}

fn short(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

fn display_url(raw: &str) -> String {
    // Drop query and fragment first: either can itself contain '@' or a URL.
    let value = raw.split(['?', '#']).next().unwrap_or_default();
    if let Some((scheme, address)) = value.split_once("://") {
        if !scheme
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
        {
            return "[hidden address]".into();
        }
        let authority = address.split('/').next().unwrap_or_default();
        let path = &address[authority.len()..];
        let host = authority.rsplit('@').next().unwrap_or_default();
        if !host.starts_with('[')
            && host
                .split_once(':')
                .is_some_and(|(_, port)| port.parse::<u16>().is_err())
        {
            return format!("{scheme}://[hidden address]");
        }
        return format!("{scheme}://{host}{path}");
    }
    value.rsplit('@').next().unwrap_or_default().to_owned()
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let data = output(command(root).args(args), false)?;
    String::from_utf8(data).map_err(|_| "Git returned a non-UTF-8 ref or URL".to_owned())
}

pub(super) fn list(root: &Path, merged: bool) -> Result<Vec<Branch>, String> {
    let mut args = vec![
        "for-each-ref",
        "--sort=refname",
        "--format=%(refname)%09%(objectname)%09%(upstream:short)%09%(objecttype)%09%(symref)",
    ];
    if merged {
        args.extend(["--merged=HEAD", "refs/heads/"]);
    } else {
        args.extend(["refs/heads/", "refs/remotes/"]);
    }
    let mut branches = Vec::new();
    for line in git(root, &args)?.lines() {
        let mut fields = line.split('\t');
        let (Some(reference), Some(oid), Some(upstream), Some("commit"), Some("")) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        let (remote, name) = if let Some(local) = reference.strip_prefix("refs/heads/") {
            (false, local)
        } else if let Some(track) = reference.strip_prefix("refs/remotes/") {
            (true, track)
        } else {
            continue;
        };
        branches.push(Branch {
            name: name.into(),
            remote,
            oid: oid.into(),
            upstream: upstream.into(),
        });
    }
    Ok(branches)
}

fn config(root: &Path, key: &str) -> Result<Option<String>, String> {
    let result = command(root)
        .args(["config", "--get-all", key])
        .output()
        .map_err(|e| e.to_string())?;
    if result.status.code() == Some(1) && result.stdout.is_empty() {
        return Ok(None);
    }
    let data = String::from_utf8(result.stdout).map_err(|_| format!("Invalid {key}"))?;
    if !result.status.success() || data.lines().count() != 1 || data.trim().is_empty() {
        return Err(format!("Expected a single valid {key}"));
    }
    Ok(Some(data.trim_end_matches(['\r', '\n']).to_owned()))
}

fn target(root: &Path, current: &str, request: &Request) -> Result<Target, String> {
    let fetch = matches!(request, Request::Fetch);
    let push = matches!(request, Request::Push);
    let remote = config(root, &format!("branch.{current}.remote"))?;
    let merge = config(root, &format!("branch.{current}.merge"))?;
    let (remote, branch, publish) = match (remote, merge) {
        (r, _) if fetch => (r.unwrap_or_else(|| "origin".into()), String::new(), false),
        (Some(r), Some(reference)) => (
            r,
            reference
                .strip_prefix("refs/heads/")
                .ok_or("Upstream must be a branch")?
                .to_owned(),
            false,
        ),
        (None, None) if push => ("origin".to_owned(), current.to_owned(), true),
        _ => return Err("No valid upstream. Set a tracking branch first.".to_owned()),
    };
    if remote.starts_with('-')
        || remote == "."
        || !git(root, &["remote"])?.lines().any(|name| name == remote)
    {
        return Err("No configured Git remote for this operation.".into());
    }
    if !fetch {
        validate(root, &branch)?;
    }
    let mut args = vec!["remote", "get-url", "--all"];
    if push {
        args.push("--push");
        let preferred = config(root, &format!("branch.{current}.pushRemote"))?
            .or(config(root, "remote.pushDefault")?);
        if preferred.as_ref().is_some_and(|r| r != &remote) {
            return Err(
                "The push remote differs from the upstream. Resolve it in Git first.".into(),
            );
        }
        if config(root, &format!("remote.{remote}.mirror"))?
            .is_some_and(|v| !v.eq_ignore_ascii_case("false"))
        {
            return Err("Mirrored pushes are not supported".into());
        }
    }
    args.push(&remote);
    let urls = git(root, &args).map_err(|_| "Unable to resolve the Git remote address.")?;
    let url = urls.lines().next().unwrap_or_default();
    if urls.lines().count() != 1
        || url.is_empty()
        || url.chars().any(char::is_control)
        || url.contains("::") && !url.contains("://")
    {
        return Err("Expected one ordinary Git remote URL".into());
    }
    Ok(Target {
        remote,
        branch,
        url: url.to_owned(),
        publish,
        review: None,
    })
}

fn validate(root: &Path, name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.starts_with('-')
        || name.eq_ignore_ascii_case("HEAD")
        || git(root, &["check-ref-format", &format!("refs/heads/{name}")]).is_err()
    {
        return Err(format!("Invalid branch name: {name}"));
    }
    Ok(())
}

/// Resolve the full graph identity against current branches. The display
/// labels can coincide across namespaces and don't contain the upstream.
pub(super) fn prepare_ref(
    root: &Path,
    reference: &Reference,
    delete: bool,
    branch: &str,
    head: &str,
) -> Result<Plan, String> {
    let (prefix, remote) = match reference.kind {
        RefKind::Local => ("refs/heads/", false),
        RefKind::Remote if delete => return Err("Only local branches can be deleted.".into()),
        RefKind::Remote => ("refs/remotes/", true),
        RefKind::Tag => return Err("Select a branch instead of a tag.".into()),
    };
    if reference.id.strip_prefix(prefix) != Some(reference.name.as_str())
        || reference.name.is_empty()
    {
        return Err("Invalid history branch reference.".into());
    }
    let target = list(root, false)?
        .into_iter()
        .find(|b| b.remote == remote && b.name == reference.name && b.oid == reference.oid)
        .ok_or("Branch changed. Refresh history and select it again.")?;
    let request = if delete {
        Request::Delete(target)
    } else {
        Request::Switch(target)
    };
    prepare(root, &request, branch, head)
}

pub(super) fn prepare_return(
    root: &Path,
    branch: &str,
    head: &str,
    previous: Option<&str>,
) -> Result<Plan, String> {
    if !branch.starts_with("Detached · ") {
        return Err("HEAD is not detached.".into());
    }
    let name = match previous {
        Some(name) => name.to_owned(),
        None => edits::previous(root)?,
    };
    let target = list(root, false)?
        .into_iter()
        .find(|b| !b.remote && b.name == name)
        .ok_or("Previous branch no longer exists. Select another local branch.")?;
    prepare(root, &Request::Switch(target), branch, head)
}

pub(super) fn prepare(
    root: &Path,
    request: &Request,
    branch: &str,
    head: &str,
) -> Result<Plan, String> {
    let now = if matches!(
        request,
        Request::Remote(_) | Request::Edit(_) | Request::ManageRemote(_)
    ) {
        remote::status(root)?
    } else {
        status(root)?
    };
    if now.branch != branch || now.head != head {
        return Err("Branch or HEAD changed. Refresh Git and try again.".into());
    }
    let fetching = matches!(
        request,
        Request::Fetch
            | Request::Remote(RemoteSpec {
                op: RemoteOp::Fetch,
                ..
            })
    );
    if head == "(initial)"
        && !fetching
        && !matches!(request, Request::Edit(_) | Request::ManageRemote(_))
    {
        return Err("Create the first commit before working with branches.".into());
    }
    if branch.starts_with("Detached · ")
        && !fetching
        && matches!(request, Request::Pull | Request::Push | Request::Remote(_))
    {
        return Err("Switch to a local branch before pushing or pulling.".into());
    }
    let mut plan = Plan {
        request: request.clone(),
        branch: branch.into(),
        head: head.into(),
        target: None,
        edit_review: None,
        remote_review: None,
        local: String::new(),
    };
    if plan.writing() && now.operation.is_some() {
        return Err(
            "Continue or abort the current Git operation before switching or pulling.".into(),
        );
    }
    if plan.writing() && !now.changes.is_empty() {
        return Err(
            "Commit or stash changes and move untracked files before switching or pulling.".into(),
        );
    }
    match request {
        Request::ManageRemote(edit) => {
            plan.remote_review = Some(Box::new(management::prepare(root, edit, &now)?));
        }
        Request::Edit(edit) => {
            plan.edit_review = Some(Box::new(edits::prepare(root, edit, now)?));
        }
        Request::Remote(spec) => {
            plan.target = Some(remote::target(root, spec, &now)?);
        }
        Request::Switch(b) | Request::Delete(b) => {
            let delete = matches!(request, Request::Delete(_));
            if !b.remote && b.name == branch {
                return Err("This is the current branch.".into());
            }
            let choices = list(root, delete)?;
            if !choices.contains(b) {
                return Err("Branch changed or is not merged into HEAD. Refresh the list.".into());
            }
            if !delete && branch.starts_with("Detached · ") {
                edits::protect_detached(root, head, &b.oid)?;
            }
            if b.remote {
                let remotes = git(root, &["remote"])?;
                let mut names = remotes
                    .lines()
                    .filter_map(|r| b.name.strip_prefix(r)?.strip_prefix('/'));
                let name = names.next().ok_or("No matching remote")?;
                if names.next().is_some() {
                    return Err("Ambiguous remote branch".into());
                }
                validate(root, name)?;
                if choices.iter().any(|x| !x.remote && x.name == name) {
                    return Err(format!("Local branch {name} exists. Select it directly."));
                }
                plan.local = name.into();
            } else {
                validate(root, &b.name)?;
            }
        }
        Request::Create(name) => {
            validate(root, name)?;
            if list(root, false)?
                .iter()
                .any(|b| !b.remote && b.name == *name)
            {
                return Err("Branch already exists.".into());
            }
        }
        _ => {
            plan.target = Some(target(root, branch, request)?);
        }
    }
    Ok(plan)
}

pub(super) fn apply(root: &Path, plan: &Plan) -> Result<Status, String> {
    let fresh = prepare(root, &plan.request, &plan.branch, &plan.head)?;
    if fresh != *plan {
        return Err("Git target changed since confirmation. Please review it again.".into());
    }
    let mut cmd = command(root);
    match &plan.request {
        Request::ManageRemote(edit) => {
            management::apply(root, edit, plan.remote_review.as_ref().unwrap())?;
            return remote::status(root);
        }
        Request::Edit(edit) => {
            edits::apply(root, edit, plan.edit_review.as_ref().unwrap())?;
            return remote::status(root);
        }
        Request::Switch(_) | Request::Create(_) => {
            cmd.args([
                "checkout",
                "--no-guess",
                "--no-overwrite-ignore",
                "--no-recurse-submodules",
            ]);
            match &plan.request {
                Request::Switch(b) if b.remote => {
                    cmd.args([
                        "--track",
                        "-b",
                        &plan.local,
                        &format!("refs/remotes/{}", b.name),
                    ]);
                }
                Request::Switch(b) => {
                    // Never let checkout reinterpret a vanished ref as a file.
                    cmd.arg(&b.name).arg("--");
                }
                Request::Create(name) => {
                    cmd.args(["--no-track", "-b", name, &plan.head]);
                }
                _ => unreachable!(),
            }
        }
        Request::Delete(b) => {
            cmd.args(["branch", "-d", "--", &b.name]);
        }
        action => {
            let t = plan.target.as_ref().unwrap();
            cmd.env("GIT_ALLOW_PROTOCOL", "file:https:http:ssh:git")
                .args([
                    "-c",
                    "fetch.prune=false",
                    "-c",
                    "fetch.pruneTags=false",
                    "-c",
                    "push.followTags=false",
                    "-c",
                    "push.autoSetupRemote=false",
                ]);
            let op = match action {
                Request::Remote(spec) => spec.op,
                Request::Fetch => RemoteOp::Fetch,
                Request::Push if t.publish => RemoteOp::Publish,
                Request::Push => RemoteOp::Push,
                Request::Pull => RemoteOp::Pull,
                _ => unreachable!(),
            };
            match op {
                RemoteOp::Fetch => {
                    cmd.args([
                        "fetch",
                        "--no-prune",
                        "--no-tags",
                        "--no-recurse-submodules",
                        "--refmap=",
                        "--",
                        &t.remote,
                        &format!("refs/heads/*:refs/remotes/{}/*", t.remote),
                    ]);
                    if let Some(review) = &t.review {
                        cmd.args(&review.excludes);
                    }
                }
                RemoteOp::Push | RemoteOp::Publish => {
                    cmd.args(["push", "--recurse-submodules=no"]);
                    if t.publish {
                        cmd.arg("--set-upstream");
                    }
                    cmd.args([
                        "--",
                        &t.remote,
                        &format!("refs/heads/{}:refs/heads/{}", plan.branch, t.branch),
                    ]);
                }
                RemoteOp::Pull => {
                    cmd.args([
                        "pull",
                        "--ff-only",
                        "--no-rebase",
                        "--no-autostash",
                        "--no-squash",
                        "--no-prune",
                        "--no-recurse-submodules",
                        "--no-tags",
                        "--",
                        &t.remote,
                        &format!("refs/heads/{}", t.branch),
                    ]);
                }
            }
        }
    }
    output(&mut cmd, false).map_err(|e| {
        if plan.target.is_some() {
            // A transport can echo credentials or a rewritten URL on stderr.
            return remote::failure(plan, &e);
        }
        e
    })?;
    if matches!(plan.request, Request::Remote(_)) {
        remote::status(root)
    } else {
        status(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};
    use tempfile::{TempDir, tempdir};

    pub(super) fn fixture() -> (TempDir, PathBuf, PathBuf) {
        let temp = tempdir().unwrap();
        let root = temp.path();
        git(
            root,
            &[
                "-c",
                "core.hooksPath=disabled",
                "init",
                "--bare",
                "--initial-branch=main",
                "shared.git",
            ],
        )
        .unwrap();
        git(
            &root.join("shared.git"),
            &["config", "--local", "core.hooksPath", "disabled"],
        )
        .unwrap();
        let first = root.join("one");
        let second = root.join("two");
        for name in ["one", "two"] {
            let clone = root.join(name);
            git(
                root,
                &[
                    "-c",
                    "core.hooksPath=disabled",
                    "clone",
                    "--",
                    "shared.git",
                    name,
                ],
            )
            .unwrap();
            for (k, v) in [
                ("user.name", "Devet Git tests"),
                ("user.email", "editor@example.invalid"),
                ("core.hooksPath", ".git/no-hooks"),
                ("commit.gpgSign", "false"),
                ("push.gpgSign", "false"),
                ("core.autocrlf", "false"),
                ("core.safecrlf", "false"),
            ] {
                git(&clone, &["config", "--local", k, v]).unwrap();
            }
            if name == "one" {
                git(&clone, &["symbolic-ref", "HEAD", "refs/heads/main"]).unwrap();
                commit(&clone, "initial");
                git(&clone, &["push", "--set-upstream", "origin", "main"]).unwrap();
            }
        }
        (temp, first, second)
    }

    pub(super) fn commit(dir: &Path, text: &str) {
        fs::write(dir.join("sample.txt"), text).unwrap();
        git(dir, &["add", "--", "sample.txt"]).unwrap();
        git(dir, &["commit", "-m", text]).unwrap();
    }

    pub(super) fn plan(dir: &Path, request: Request) -> Result<Plan, String> {
        let current = status(dir)?;
        prepare(dir, &request, &current.branch, &current.head)
    }

    fn execute(dir: &Path, request: Request) -> Status {
        apply(dir, &plan(dir, request).unwrap()).unwrap()
    }

    fn branch(dir: &Path, name: &str) -> Branch {
        list(dir, false)
            .unwrap()
            .into_iter()
            .find(|b| b.name == name)
            .unwrap()
    }

    #[test]
    fn graph_jobs_resolve_same_named_branches_with_upstream_and_reject_tags() {
        use crate::{
            Job, Outcome,
            history::{Data, Filter, Read},
        };
        let (_temp, root, _) = fixture();
        git(&root, &["branch", "--no-track", "origin/release"]).unwrap();
        git(
            &root,
            &["update-ref", "refs/remotes/origin/release", "HEAD"],
        )
        .unwrap();
        git(&root, &["update-ref", "refs/tags/origin/release", "HEAD"]).unwrap();
        git(&root, &["config", "branch.origin/release.remote", "origin"]).unwrap();
        git(
            &root,
            &[
                "config",
                "branch.origin/release.merge",
                "refs/heads/release",
            ],
        )
        .unwrap();
        let now = status(&root).unwrap();
        let read = Read::Filtered {
            head: now.head.clone(),
            filter: Filter::Current,
        };
        let Data::Log(items, _) = read.run(&root).unwrap() else {
            panic!()
        };
        let reference = |kind| {
            items[0]
                .references
                .iter()
                .find(|r| r.kind == kind && r.name == "origin/release")
                .unwrap()
                .clone()
        };
        let prepare = |reference, delete| {
            let event = crate::run(
                12,
                &root,
                Job::PrepareRef {
                    reference,
                    delete,
                    branch: now.branch.clone(),
                    head: now.head.clone(),
                    view: 9,
                },
            );
            assert!(matches!(event.job, Job::PrepareRef { view: 9, .. }));
            event.result.map(|outcome| match outcome {
                Outcome::Ready(plan) => plan,
                _ => panic!("branch action bypassed confirmation"),
            })
        };
        let local = reference(RefKind::Local);
        let remote = reference(RefKind::Remote);
        let target = branch(&root, &local.name);
        assert!(!target.remote && !target.upstream.is_empty());
        assert_eq!(
            prepare(local.clone(), false).unwrap().request,
            Request::Switch(target.clone())
        );
        assert_eq!(
            prepare(local.clone(), true).unwrap().request,
            Request::Delete(target)
        );
        let remote_plan = prepare(remote.clone(), false).unwrap();
        assert_eq!(remote_plan.local, "release");
        assert!(
            matches!(remote_plan.request, Request::Switch(b) if b.remote && b.name == remote.name)
        );
        assert!(prepare(remote.clone(), true).is_err());
        for delete in [true, false] {
            assert!(prepare(reference(RefKind::Tag), delete).is_err());
        }
        assert!(
            prepare(
                Reference {
                    id: remote.id,
                    ..local.clone()
                },
                false
            )
            .is_err()
        );
        assert!(
            prepare(
                Reference {
                    name: "main".into(),
                    ..local.clone()
                },
                false
            )
            .is_err()
        );
        assert!(
            prepare(
                Reference {
                    kind: RefKind::Remote,
                    ..local
                },
                false
            )
            .is_err()
        );
        assert_eq!(status(&root).unwrap().branch, now.branch);
    }

    #[test]
    fn graph_target_movement_is_checked_before_and_after_confirmation() {
        let (_temp, root, _) = fixture();
        git(&root, &["branch", "--no-track", "topic"]).unwrap();
        let mut reference = Reference {
            id: "refs/heads/topic".into(),
            name: "topic".into(),
            oid: status(&root).unwrap().head,
            kind: RefKind::Local,
        };
        commit(&root, "next");
        let now = status(&root).unwrap();
        let prepare = |r: &Reference, delete| prepare_ref(&root, r, delete, &now.branch, &now.head);
        let switch = prepare(&reference, false).unwrap();
        let delete = prepare(&reference, true).unwrap();
        git(&root, &["update-ref", &reference.id, "HEAD"]).unwrap();
        assert!(prepare(&reference, false).is_err());
        assert!(prepare(&reference, true).is_err());
        assert!(apply(&root, &switch).is_err());
        assert!(apply(&root, &delete).is_err());
        assert_eq!(status(&root).unwrap().branch, now.branch);
        assert_eq!(branch(&root, "topic").oid, now.head);
        reference.oid = now.head[..8].into();
        assert!(prepare(&reference, false).is_err());
    }

    #[test]
    fn publish_track_fetch_pull_and_reject_divergence() {
        let (_temp, a, b) = fixture();
        execute(&a, Request::Create("topic/ui".into()));
        commit(&a, "topic");
        let publish = plan(&a, Request::Push).unwrap();
        assert!(publish.target.as_ref().unwrap().publish);
        assert_eq!(apply(&a, &publish).unwrap().upstream, "origin/topic/ui");
        execute(&b, Request::Fetch);
        let upstream = branch(&b, "origin/topic/ui");
        assert!(upstream.remote);
        let tracking = execute(&b, Request::Switch(upstream));
        assert_eq!(tracking.branch, "topic/ui");
        assert_eq!(tracking.upstream, "origin/topic/ui");
        commit(&b, "remote update");
        execute(&b, Request::Push);
        assert_eq!(execute(&a, Request::Fetch).behind, 1);
        assert_eq!(execute(&a, Request::Pull).behind, 0);
        assert_eq!(
            fs::read_to_string(a.join("sample.txt")).unwrap(),
            "remote update"
        );
        commit(&a, "local divergence");
        commit(&b, "remote divergence");
        execute(&b, Request::Push);
        let head = status(&a).unwrap().head;
        assert!(apply(&a, &plan(&a, Request::Pull).unwrap()).is_err());
        assert_eq!(status(&a).unwrap().head, head);
        assert!(apply(&a, &plan(&a, Request::Push).unwrap()).is_err());
        assert_eq!(
            fs::read_to_string(a.join("sample.txt")).unwrap(),
            "local divergence"
        );
    }

    #[test]
    fn only_merged_branches_can_be_deleted_and_stale_plans_fail() {
        let (_temp, a, _) = fixture();
        assert!(plan(&a, Request::Create("--force".into())).is_err());
        assert!(plan(&a, Request::Delete(branch(&a, "main"))).is_err());
        execute(&a, Request::Create("merged".into()));
        execute(&a, Request::Switch(branch(&a, "main")));
        execute(&a, Request::Delete(branch(&a, "merged")));
        assert!(!list(&a, false).unwrap().iter().any(|b| b.name == "merged"));
        execute(&a, Request::Create("unmerged".into()));
        assert!(plan(&a, Request::Pull).is_err());
        commit(&a, "unmerged change");
        let switch = plan(&a, Request::Switch(branch(&a, "main"))).unwrap();
        fs::write(a.join("sample.txt"), "dirty").unwrap();
        assert!(apply(&a, &switch).is_err());
        assert_eq!(status(&a).unwrap().branch, "unmerged");
        fs::write(a.join("sample.txt"), "unmerged change").unwrap();
        apply(&a, &switch).unwrap();
        assert!(plan(&a, Request::Delete(branch(&a, "unmerged"))).is_err());
        let push = plan(&a, Request::Push).unwrap();
        git(
            &a,
            &["remote", "set-url", "--push", "origin", "../other.git"],
        )
        .unwrap();
        assert!(apply(&a, &push).unwrap_err().contains("target changed"));
        git(
            &a,
            &[
                "remote",
                "set-url",
                "--add",
                "--push",
                "origin",
                "../extra.git",
            ],
        )
        .unwrap();
        assert!(plan(&a, Request::Push).is_err());
    }

    #[test]
    fn confirmation_omits_url_secrets() {
        assert_eq!(
            display_url("https://user:secret@example.invalid/org/repo.git?token=secret"),
            "https://example.invalid/org/repo.git"
        );
    }
}
