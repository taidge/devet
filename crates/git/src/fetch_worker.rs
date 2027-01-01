//! Confirmed fetches touch only an explicit tracking namespace. Pruning is
//! a separate local transaction after rechecking the live remote.
use super::super::{display_url, remote, short, validate_remote_name};
use super::{Control, Entry, Report, Request, ResultKind};
use crate::{RemoteOp, Status, command, communicate, output};
use std::{
    collections::{BTreeMap, BTreeSet, hash_map::RandomState},
    hash::{BuildHasher, Hash},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

#[cfg(test)]
#[path = "fetch_worker_tests.rs"]
mod tests;

const CHANGED: &str =
    "Repository, HEAD, remote settings or tracking refs changed. Review the fetch again.";
const MAPPING: &str = "Requires a standard, unshared remote-tracking refspec.";
const FETCH_FAILED: &str = "Fetch failed. Check the remote address and access permissions.";
const CHECK_FAILED: &str = "Unable to verify remote branches. No tracking refs were removed.";

fn stamp(value: impl Hash) -> u64 {
    static KEY: OnceLock<RandomState> = OnceLock::new();
    KEY.get_or_init(RandomState::new).hash_one(value)
}

#[derive(Clone)]
struct Scope {
    root: PathBuf,
    branch: String,
    head: String,
    config: u64,
}

impl Scope {
    fn check(&self, root: &Path) -> Result<Status, String> {
        if self.root != root {
            return Err(CHANGED.into());
        }
        let status = remote::status(root)?;
        if status.head != self.head
            || status.branch != self.branch
            || settings(root)?.0 != self.config
        {
            return Err(CHANGED.into());
        }
        Ok(status)
    }
}

#[derive(PartialEq, Eq)]
struct Destination {
    name: String,
    address: String,
    signature: u64,
    skip: Option<String>,
}

#[derive(PartialEq, Eq)]
struct Candidate {
    reference: String,
    oid: String,
    upstreams: Vec<String>,
}

pub(in crate::branches) struct Branch {
    pub(in crate::branches) name: String,
    pub(in crate::branches) tracked: Option<String>,
}

impl Branch {
    pub(in crate::branches) fn check(
        &self,
        root: &Path,
        all: &remote::Catalog,
        name: &str,
    ) -> Result<(), String> {
        let row = all.get(name).ok_or(CHANGED)?;
        let branch = &self.name;
        if !remote::branch_name(branch)
            || remote::read(
                root,
                &["check-ref-format", &format!("refs/heads/{branch}")],
                false,
            )
            .is_err()
        {
            return Err("Enter a valid remote branch name.".into());
        }
        // Check both directions of file/directory conflicts and case aliases
        // before contacting the remote, including names hidden by the picker.
        let wanted = branch.to_lowercase();
        let overlaps = |other: &str| {
            let other = other.to_lowercase();
            other == wanted
                || other
                    .strip_prefix(&wanted)
                    .is_some_and(|s| s.starts_with('/'))
                || wanted
                    .strip_prefix(&other)
                    .is_some_and(|s| s.starts_with('/'))
        };
        let prefix = format!("{}/", name.to_lowercase());
        if all.keys().any(|other| {
            other
                .to_lowercase()
                .strip_prefix(&prefix)
                .is_some_and(overlaps)
        }) || row.blocked.iter().any(|other| overlaps(other))
            || row
                .branches
                .iter()
                .any(|b| b.name != *branch && overlaps(&b.name))
        {
            return Err("This name conflicts with another remote or tracking reference.".into());
        }
        // for-each-ref omits dangling symbolic references.
        if !remote::read(
            root,
            &[
                "symbolic-ref",
                "--quiet",
                &format!("refs/remotes/{name}/{branch}"),
            ],
            true,
        )?
        .is_empty()
        {
            return Err("Cannot update a symbolic tracking reference.".into());
        }
        if row
            .branches
            .iter()
            .find(|b| &b.name == branch)
            .map(|b| &b.oid)
            != self.tracked.as_ref()
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

enum Stage {
    All,
    Branch(Branch),
    Fetch,
    Delete(Vec<Candidate>),
}

pub struct Plan {
    scope: Scope,
    targets: Vec<Destination>,
    stage: Stage,
}

impl Plan {
    pub fn title(&self) -> &'static str {
        match self.stage {
            Stage::All => "Fetch All",
            Stage::Branch(_) => "Fetch Branch",
            Stage::Fetch => "Fetch and Prune",
            Stage::Delete(_) => "Prune Tracking Branches",
        }
    }

    pub fn root(&self) -> &Path {
        &self.scope.root
    }

    pub fn candidates(&self) -> impl Iterator<Item = &str> {
        let candidates = match &self.stage {
            Stage::Delete(rows) => rows.as_slice(),
            _ => &[],
        };
        candidates.iter().map(|c| c.reference.as_str())
    }

    pub fn describe(&self) -> String {
        let mut lines = vec![
            self.root().display().to_string(),
            super::super::current_position(&self.scope.branch, &self.scope.head),
        ];
        for target in &self.targets {
            let address = if target.address.is_empty() {
                String::new()
            } else {
                format!(" · {}", target.address)
            };
            lines.push(match &target.skip {
                Some(reason) => format!("Skip {}{address} · {reason}", target.name),
                None => format!("{}{address}", target.name),
            });
        }
        match &self.stage {
            Stage::All if self.targets.iter().all(|t| t.skip.is_some()) => {
                lines.push("All remotes are skipped. Nothing will be fetched.".into());
            }
            Stage::All => {
                lines.push("Fetch tracking branches only. No pruning, tags or submodules.".into());
            }
            Stage::Branch(branch) => {
                let name = &self.targets[0].name;
                lines.push(format!(
                    "refs/heads/{} → refs/remotes/{name}/{}",
                    branch.name, branch.name
                ));
                lines.push(match branch.tracked.as_deref() {
                    Some(oid) => format!("Current tracking tip: {}", short(oid)),
                    None => "Create the tracking branch.".into(),
                });
                lines.push("Only this tracking branch will be updated. No pruning. Tags, worktree and upstream settings stay unchanged.".into());
            }
            Stage::Fetch => {
                lines.push("Fetch first. Review stale tracking branches before removal.".into());
            }
            Stage::Delete(candidates) => {
                lines.push(format!(
                    "Recheck the remote and remove {}.",
                    stale_branches(candidates.len())
                ));
                for c in candidates {
                    let mut line = format!("{} ({})", c.reference, short(&c.oid));
                    if !c.upstreams.is_empty() {
                        line.push_str(&format!(" · Upstream for {}", c.upstreams.join(", ")));
                    }
                    lines.push(line);
                }
                lines.push(
                    "Local branches, upstream configuration, tags and remote branches are kept."
                        .into(),
                );
            }
        }
        lines.join("\n")
    }
}

fn stale_branches(count: usize) -> String {
    if count == 1 {
        "1 stale tracking branch".to_owned()
    } else {
        format!("{count} stale tracking branches")
    }
}

// Only retain the digest in a plan. Raw config is used by fetch and sync
// during local inspection and can contain credential-bearing URLs.
pub(in crate::branches) fn configuration(root: &Path) -> Result<(u64, String), String> {
    let config = remote::read(
        root,
        &[
            "config",
            "--null",
            "--get-regexp",
            r"^(remote\.|remotes\.|fetch\.|branch\..*\.(remote|merge|pushremote)$|url\..*\.insteadof$)",
        ],
        true,
    )?;
    let common = remote::read(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        false,
    )?;
    Ok((stamp((&config, common)), config))
}

fn settings(root: &Path) -> Result<(u64, BTreeMap<String, String>), String> {
    let (digest, config) = configuration(root)?;
    let mut skips = BTreeMap::new();
    for record in config.split_terminator('\0') {
        let (key, value) = record.split_once('\n').unwrap_or((record, "true"));
        let Some((name, field)) = key
            .trim_end_matches('\r')
            .strip_prefix("remote.")
            .and_then(|k| k.rsplit_once('.'))
        else {
            continue;
        };
        let option = match field {
            "skipfetchall" => "skipFetchAll",
            "skipdefaultupdate" => "skipDefaultUpdate",
            _ => continue,
        };
        let reason = match value.to_ascii_lowercase().as_str() {
            "" | "no" | "off" | "false" | "0" => continue,
            "yes" | "on" | "true" | "1" => format!("{option} is enabled."),
            _ => format!("Invalid {option} setting."),
        };
        skips.insert(name.to_owned(), reason);
    }
    Ok((digest, skips))
}

fn catalog(root: &Path) -> Result<remote::Catalog, String> {
    let all = remote::catalog(root)?;
    if all.is_empty() {
        return Err("No Git remotes configured.".into());
    }
    if all.len() > 256 {
        return Err("Too many Git remotes to review (maximum 256).".into());
    }
    for name in all.keys() {
        validate_remote_name(name)?;
    }
    Ok(all)
}

fn ordinary(all: &remote::Catalog, name: &str) -> bool {
    let expected = format!("refs/heads/*:refs/remotes/{name}/*");
    if !matches!(all[name].values("fetch"),[s] if s.strip_prefix('+').unwrap_or(s)==expected) {
        return false;
    }
    let namespace = format!("refs/remotes/{name}/").to_lowercase();
    // A second remote may explicitly map into this namespace even when
    // its configured name is entirely different.
    !all.iter().any(|(other, entry)| {
        if other == name {
            return false;
        }
        entry.values("fetch").iter().any(|spec| {
            let Some((_, dest)) = spec.split_once(':') else {
                return false;
            };
            let dest = dest.to_lowercase();
            if let Some((prefix, _)) = dest.split_once('*') {
                prefix.starts_with(&namespace) || namespace.starts_with(prefix)
            } else {
                dest.starts_with(&namespace) || dest == namespace.trim_end_matches('/')
            }
        })
    })
}

fn destination(
    root: &Path,
    all: &remote::Catalog,
    name: &str,
    skip: Option<String>,
) -> Result<Destination, String> {
    let row = all.get(name).ok_or(CHANGED)?;
    let raw = remote::address(root, name, row, RemoteOp::Fetch)?;
    let address = display_url(&raw);
    let signature = stamp((raw, &row.branches, &row.blocked));
    let skip = skip.or_else(|| (!ordinary(all, name)).then(|| MAPPING.into()));
    Ok(Destination {
        name: name.to_owned(),
        address,
        signature,
        skip,
    })
}

pub fn prepare(root: &Path, request: &Request, branch: &str, head: &str) -> Result<Plan, String> {
    let status = remote::status(root)?;
    if status.branch != branch || status.head != head {
        return Err(CHANGED.into());
    }
    let (config, mut skips) = settings(root)?;
    let scope = Scope {
        root: root.to_owned(),
        branch: status.branch,
        head: status.head,
        config,
    };
    let all = catalog(root)?;
    let (stage, targets) = match request {
        Request::All => {
            let mut targets = Vec::with_capacity(all.len());
            for name in all.keys() {
                let target =
                    destination(root, &all, name, skips.remove(name)).unwrap_or_else(|error| {
                        Destination {
                            name: name.clone(),
                            address: String::new(),
                            signature: 0,
                            skip: Some(error),
                        }
                    });
                targets.push(target);
            }
            (Stage::All, targets)
        }
        Request::Prune(spec) | Request::Branch(spec) => {
            if spec.op != RemoteOp::Fetch {
                return Err("Select a remote to fetch.".into());
            }
            if matches!(request, Request::Prune(_))
                && (!spec.branch.is_empty() || spec.tracked_oid.is_some())
            {
                return Err("Choose a single remote to fetch and prune.".into());
            }
            let target = destination(root, &all, &spec.remote, None)?;
            if target.address != spec.url {
                return Err(CHANGED.into());
            }
            if let Some(reason) = target.skip {
                return Err(reason);
            }
            let stage = if matches!(request, Request::Branch(_)) {
                let branch = Branch {
                    name: spec.branch.clone(),
                    tracked: spec.tracked_oid.clone(),
                };
                branch.check(root, &all, &spec.remote)?;
                Stage::Branch(branch)
            } else {
                Stage::Fetch
            };
            (stage, vec![target])
        }
    };
    Ok(Plan {
        scope,
        targets,
        stage,
    })
}

fn network(root: &Path) -> Command {
    let mut git = command(root);
    git.env("GIT_ALLOW_PROTOCOL", "file:http:https:ssh:git")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "fetch.prune=false",
            "-c",
            "fetch.pruneTags=false",
        ]);
    git
}

pub(in crate::branches) fn fetch_command(root: &Path, name: &str) -> Command {
    let mut cmd = network(root);
    cmd.args([
        "-c",
        &format!("remote.{name}.prune=false"),
        "-c",
        &format!("remote.{name}.pruneTags=false"),
        "-c",
        &format!("remote.{name}.followRemoteHEAD=never"),
        "fetch",
        "--atomic",
        "--no-write-fetch-head",
        "--no-auto-maintenance",
        "--no-prune",
        "--no-prune-tags",
        "--no-tags",
        "--no-recurse-submodules",
        "--refmap=",
        "--",
        name,
    ]);
    cmd
}

fn fetch(root: &Path, name: &str, all: &remote::Catalog) -> Result<(), String> {
    let mut cmd = fetch_command(root, name);
    cmd.arg(format!("refs/heads/*:refs/remotes/{name}/*"))
        .args(remote::exclusions(all, name, &all[name]));
    output(&mut cmd, false)
        .map(|_| ())
        .map_err(|_| FETCH_FAILED.into())
}

fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64)
        && oid.bytes().all(|b| b.is_ascii_hexdigit())
        && oid.bytes().any(|b| b != b'0')
}

pub(in crate::branches) fn branch_tip(
    root: &Path,
    name: &str,
    source: &str,
) -> Result<String, String> {
    let data = output(
        network(root).args(["ls-remote", "--refs", "--heads", "--", name, source]),
        false,
    )
    .map_err(|_| FETCH_FAILED)?;
    // Git also matches patterns at slash boundaries. Only accept the exact
    // source ref, never a suffix match or an ambiguous response.
    let mut tip = None;
    for line in std::str::from_utf8(&data)
        .map_err(|_| FETCH_FAILED)?
        .lines()
    {
        let (oid, reference) = line.split_once('\t').ok_or(FETCH_FAILED)?;
        if reference == source {
            if tip.is_some() || !valid_oid(oid) {
                return Err(FETCH_FAILED.into());
            }
            tip = Some(oid.to_owned());
        }
    }
    tip.ok_or_else(|| "Remote branch not found. The tracking branch was kept unchanged.".into())
}

fn fetch_branch(
    root: &Path,
    scope: &Scope,
    target: &Destination,
    branch: &Branch,
    control: &Control,
) -> Result<Option<String>, String> {
    let name = &target.name;
    let source = format!("refs/heads/{}", branch.name);
    let tracking = format!("refs/remotes/{name}/{}", branch.name);
    if control.cancelled() {
        return Ok(None);
    }
    let tip = branch_tip(root, name, &source)?;
    if control.cancelled() {
        return Ok(None);
    }
    control.progress(format!("Fetching {name}/{}…", branch.name));
    scope.check(root)?;
    if control.cancelled() {
        return Ok(None);
    }
    // A source without a destination and an empty --refmap download just
    // the selected branch. Do not let Git write a tracking ref before we
    // have rechecked the old tip and ruled out dangling symbolic aliases.
    output(fetch_command(root, name).arg(&source), false).map_err(|_| FETCH_FAILED)?;
    if control.cancelled() {
        return Ok(None);
    }
    if !remote::read(
        root,
        &["--no-replace-objects", "cat-file", "-t", &tip],
        false,
    )
    .is_ok_and(|kind| kind.trim() == "commit")
    {
        return Err(
            "The advertised commit was not fetched. Check the branch and try again.".into(),
        );
    }
    control.progress(format!("Checking {tracking}…"));
    branch.check(root, &verify(root, scope, target)?, name)?;
    if control.cancelled() {
        return Ok(None);
    }
    if branch.tracked.as_ref() == Some(&tip) {
        return Ok(Some(format!("Unchanged at {}", short(&tip))));
    }
    let missing = "0".repeat(tip.len());
    let old = branch.tracked.as_deref().unwrap_or(&missing);
    output(
        remote::local(root).args([
            "-c",
            "core.hooksPath=/dev/null",
            "update-ref",
            "--no-deref",
            "-m",
            "fetch: update tracking branch",
            &tracking,
            &tip,
            old,
        ]),
        false,
    )
    .map_err(|_| "Could not update the reviewed branch. Check its current tip and permissions.")?;
    Ok(Some(match &branch.tracked {
        None => format!("Created at {}", short(&tip)),
        Some(old) => format!("{} → {}", short(old), short(&tip)),
    }))
}

fn heads(root: &Path, name: &str) -> Result<BTreeSet<String>, String> {
    let data = output(
        network(root).args(["ls-remote", "--refs", "--heads", "--", name]),
        false,
    )
    .map_err(|_| CHECK_FAILED)?;
    let mut found = BTreeSet::new();
    for line in std::str::from_utf8(&data)
        .map_err(|_| CHECK_FAILED)?
        .lines()
    {
        let (oid, reference) = line.split_once('\t').ok_or(CHECK_FAILED)?;
        let branch = reference.strip_prefix("refs/heads/").ok_or(CHECK_FAILED)?;
        if branch.is_empty()
            || !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(CHECK_FAILED.into());
        }
        found.insert(branch.to_lowercase());
    }
    Ok(found)
}

fn verify(root: &Path, scope: &Scope, target: &Destination) -> Result<remote::Catalog, String> {
    scope.check(root)?;
    let all = catalog(root)?;
    if &destination(root, &all, &target.name, None)? != target {
        return Err(CHANGED.into());
    }
    Ok(all)
}

fn candidates(
    root: &Path,
    name: &str,
    all: &remote::Catalog,
    live: &BTreeSet<String>,
) -> Result<Vec<Candidate>, String> {
    let refs = remote::read(
        root,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%09%(symref)%09%(upstream)",
            "refs/heads/",
            "refs/remotes/",
        ],
        false,
    )?;
    let mut upstreams = BTreeMap::<String, Vec<String>>::new();
    let mut protected = BTreeSet::new();
    for line in refs.lines() {
        let mut fields = line.split('\t');
        let reference = fields.next().ok_or(CHECK_FAILED)?;
        let symbolic = fields.next().ok_or(CHECK_FAILED)?;
        let upstream = fields.next().ok_or(CHECK_FAILED)?;
        if !symbolic.is_empty() {
            // Also keep the direct target, so a remote HEAD or another
            // symbolic alias cannot become dangling as a side effect.
            protected.insert(symbolic.to_lowercase());
        } else if !upstream.is_empty()
            && let Some(local) = reference.strip_prefix("refs/heads/")
        {
            upstreams
                .entry(upstream.into())
                .or_default()
                .push(local.into());
        }
    }
    let mut candidates = Vec::new();
    for branch in &all[name].branches {
        let reference = format!("refs/remotes/{name}/{}", branch.name);
        if live.contains(&branch.name.to_lowercase())
            || protected.contains(&reference.to_lowercase())
        {
            continue;
        }
        if candidates.len() >= 2048 {
            return Err(
                "Too many stale tracking branches for one review. No refs were removed.".into(),
            );
        }
        candidates.push(Candidate {
            upstreams: upstreams.remove(&reference).unwrap_or_default(),
            reference,
            oid: branch.oid.clone(),
        });
    }
    Ok(candidates)
}

fn record(report: &mut Report, name: &str, kind: ResultKind, detail: &str) {
    report.entries.push(Entry {
        remote: name.to_owned(),
        kind,
        detail: detail.to_owned(),
    });
}

fn propose(
    root: &Path,
    scope: &Scope,
    name: &str,
    control: &Control,
    report: &mut Report,
) -> Result<(), String> {
    control.progress(format!("Checking tracking branches for {name}…"));
    if control.cancelled() {
        record(
            report,
            name,
            ResultKind::Cancelled,
            "Fetched. Cancelled before checking stale branches.",
        );
        return Ok(());
    }
    // Fetch is allowed to change local tracking OIDs. Establish a fresh
    // snapshot for the prune review, retaining the original config and HEAD.
    scope.check(root)?;
    let target = destination(root, &catalog(root)?, name, None)?;
    if target.skip.is_some() {
        return Err(CHANGED.into());
    }
    let live = heads(root, name)?;
    let all = verify(root, scope, &target)?;
    let stale = candidates(root, name, &all, &live)?;
    if control.cancelled() {
        record(
            report,
            name,
            ResultKind::Cancelled,
            "Fetched. Cancelled before the prune review.",
        );
    } else if stale.is_empty() {
        record(
            report,
            name,
            ResultKind::Fetched,
            "Fetched. No stale tracking branches to prune.",
        );
    } else {
        record(
            report,
            name,
            ResultKind::Fetched,
            &format!(
                "Fetched. Review {} before pruning.",
                stale_branches(stale.len())
            ),
        );
        report.prune = Some(Plan {
            scope: scope.clone(),
            targets: vec![target],
            stage: Stage::Delete(stale),
        });
    }
    Ok(())
}

fn remove(
    root: &Path,
    plan: &Plan,
    expected: &[Candidate],
    control: &Control,
    report: &mut Report,
) -> Result<(), String> {
    let target = &plan.targets[0];
    let name = &target.name;
    control.progress(format!("Rechecking tracking branches for {name}…"));
    if control.cancelled() {
        record(
            report,
            name,
            ResultKind::Cancelled,
            "Cancelled before pruning.",
        );
        return Ok(());
    }
    verify(root, &plan.scope, target)?;
    let live = heads(root, name)?;
    control.progress(format!("Verifying {}…", stale_branches(expected.len())));
    let all = verify(root, &plan.scope, target)?;
    if candidates(root, name, &all, &live)? != expected {
        return Err(
            "The stale branch list changed. No refs were removed. Fetch and review again.".into(),
        );
    }
    // Use direct ref names and the exact reviewed old OIDs. No partial
    // pruning if a local writer moves a tip after the checks above.
    let mut input = String::from("start\n");
    for item in expected {
        input.push_str(&format!("delete {} {}\n", item.reference, item.oid));
    }
    input.push_str("prepare\ncommit\n");
    if control.cancelled() {
        record(
            report,
            name,
            ResultKind::Cancelled,
            "Cancelled before pruning.",
        );
        return Ok(());
    }
    communicate(
        remote::local(root).args([
            "-c",
            "core.hooksPath=/dev/null",
            "update-ref",
            "--no-deref",
            "--stdin",
        ]),
        false,
        Some(input.into_bytes()),
    )
    .map_err(|_| "Cannot remove the reviewed tracking refs. Refresh and review again.")?;
    report.removed = plan.candidates().map(str::to_owned).collect();
    record(
        report,
        name,
        ResultKind::Pruned,
        &format!("Removed {}.", stale_branches(expected.len())),
    );
    Ok(())
}

pub fn execute(root: &Path, plan: &Plan, control: &Control) -> Result<(Status, Report), String> {
    let initial = plan.scope.check(root)?;
    let mut report = Report::default();
    if let Stage::Delete(expected) = &plan.stage {
        remove(root, plan, expected, control, &mut report)?;
    } else {
        for (i, target) in plan.targets.iter().enumerate() {
            let name = &target.name;
            if let Some(reason) = &target.skip {
                record(&mut report, name, ResultKind::Skipped, reason);
                continue;
            }
            if let Stage::Branch(branch) = &plan.stage
                && !control.cancelled()
            {
                control.progress(format!("Checking {name}/{}…", branch.name));
            } else if !control.cancelled() {
                control.progress(format!(
                    "Fetching {name} ({}/{})…",
                    i + 1,
                    plan.targets.len()
                ));
            }
            if control.cancelled() {
                record(
                    &mut report,
                    name,
                    ResultKind::Cancelled,
                    "Cancelled before fetching.",
                );
                continue;
            }
            let all = match verify(root, &plan.scope, target) {
                Ok(all) => all,
                Err(error) if report.entries.is_empty() => return Err(error),
                Err(error) => {
                    record(&mut report, name, ResultKind::Failed, &error);
                    for remaining in &plan.targets[i + 1..] {
                        record(
                            &mut report,
                            &remaining.name,
                            ResultKind::Skipped,
                            remaining.skip.as_deref().unwrap_or(
                                "Stopped because the reviewed repository state changed.",
                            ),
                        );
                    }
                    // A vanished worktree must not erase already completed
                    // outcomes. Never read status from a parent repository.
                    return Ok((remote::status(root).unwrap_or(initial), report));
                }
            };
            if control.cancelled() {
                record(
                    &mut report,
                    name,
                    ResultKind::Cancelled,
                    "Cancelled before fetching.",
                );
                continue;
            }
            if let Stage::Branch(branch) = &plan.stage {
                branch.check(root, &all, name)?;
                let (kind, detail) = match fetch_branch(root, &plan.scope, target, branch, control)
                {
                    Ok(Some(text)) => (ResultKind::Fetched, text),
                    Ok(None) => (
                        ResultKind::Cancelled,
                        "Cancelled before updating the tracking branch.".into(),
                    ),
                    Err(error) => (ResultKind::Failed, error),
                };
                let label = if branch.name.chars().count() > 56 {
                    format!("{}…", branch.name.chars().take(55).collect::<String>())
                } else {
                    branch.name.clone()
                };
                record(&mut report, name, kind, &format!("{label} · {detail}"));
            } else if let Err(error) = fetch(root, name, &all) {
                record(&mut report, name, ResultKind::Failed, &error);
            } else if matches!(plan.stage, Stage::Fetch) {
                if let Err(error) = propose(root, &plan.scope, name, control, &mut report) {
                    record(
                        &mut report,
                        name,
                        ResultKind::Failed,
                        &format!("Fetched. {error}"),
                    );
                }
            } else {
                record(
                    &mut report,
                    name,
                    ResultKind::Fetched,
                    "Fetched tracking branches.",
                );
            }
        }
    }
    Ok((remote::status(root)?, report))
}
