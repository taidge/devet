//! The picker and both reviews use only local configuration and local refs.
//! Secret-bearing addresses stay in the private plan until Git is invoked.
use super::{
    Branch, Plan, Remote, RemoteOp, RemoteSpec, Status, Target, command, display_url, output,
    short, validate,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(PartialEq, Eq)]
pub(super) struct Review {
    root: PathBuf,
    upstream: String,
    upstream_remote: Option<String>,
    upstream_merge: Option<String>,
    fetch_specs: Vec<String>,
    // An explicit fetch covers the whole selected tracking namespace.
    fetched: Vec<Branch>,
    pub(super) excludes: Vec<String>,
}

pub(super) fn local(root: &Path) -> Command {
    let mut git = command(root);
    git.env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    git
}

pub(super) fn read(root: &Path, args: &[&str], optional: bool) -> Result<String, String> {
    let bytes = output(local(root).args(args), optional)
        .map_err(|_| "Unable to read local Git remote configuration or tracking refs.")?;
    String::from_utf8(bytes).map_err(|_| "Git remote metadata is not valid UTF-8.".into())
}

pub(super) fn status(root: &Path) -> Result<Status, String> {
    crate::discovery::checked_root(root)
        .map_err(|_| "Unable to verify the Git repository. Refresh Source Control.")?;
    crate::status_with(root, &mut local(root))
        .map_err(|_| "Unable to verify the current worktree and HEAD.".into())
}

#[derive(Default)]
pub(super) struct Entry {
    pub(super) branches: Vec<Branch>,
    pub(super) blocked: BTreeSet<String>,
    config: BTreeMap<String, Vec<String>>,
}

impl Entry {
    pub(super) fn values(&self, key: &str) -> &[String] {
        self.config.get(key).map_or(&[], Vec::as_slice)
    }
}

pub(super) type Catalog = BTreeMap<String, Entry>;

pub(super) fn branch_name(name: &str) -> bool {
    !name.is_empty()
        && name != "@"
        && !name.starts_with(['-', '/'])
        && !name.starts_with("refs/")
        && !name.eq_ignore_ascii_case("HEAD")
        && !name.chars().any(char::is_control)
}

pub(super) fn catalog(root: &Path) -> Result<Catalog, String> {
    let mut all = Catalog::new();
    // With -z, Git separates the key from its value with LF and the complete
    // record with NUL. Do not turn embedded newlines in URLs into new rows.
    let config = read(
        root,
        &[
            "config",
            "--null",
            "--get-regexp",
            r"^remote\..*\.(url|pushurl|fetch|mirror|vcs|push)$",
        ],
        true,
    )?;
    for record in config.split_terminator('\0') {
        let (key, value) = record.split_once('\n').unwrap_or((record, ""));
        let Some((remote, key)) = key
            .trim_end_matches('\r')
            .strip_prefix("remote.")
            .and_then(|name| name.rsplit_once('.'))
        else {
            continue;
        };
        if remote.is_empty() || remote.contains(':') || remote.chars().any(char::is_control) {
            return Err("Invalid remote name in Git configuration.".into());
        }
        all.entry(remote.into())
            .or_default()
            .config
            .entry(key.into())
            .or_default()
            .push(value.into());
    }
    if all.is_empty() {
        return Ok(all);
    }
    let refs = read(
        root,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%09%(objectname)%09%(symref)%09%(objecttype)",
            "refs/remotes/",
        ],
        false,
    )?;
    for line in refs.lines() {
        let mut fields = line.split('\t');
        let Some(name) = fields.next().and_then(|r| r.strip_prefix("refs/remotes/")) else {
            continue;
        };
        // The longest configured prefix owns the ref. Never shorten names
        // against refs/heads, where a same-named branch may also exist.
        let Some(at) = name
            .rmatch_indices('/')
            .map(|(i, _)| i)
            .find(|&i| all.contains_key(&name[..i]))
        else {
            continue;
        };
        let reserved = all.contains_key(name);
        let entry = all.get_mut(&name[..at]).unwrap();
        let branch = &name[at + 1..];
        let oid = fields.next().unwrap_or_default();
        if reserved
            || !branch_name(branch)
            || fields.next() != Some("")
            || fields.next() != Some("commit")
        {
            entry.blocked.insert(branch.into());
            continue;
        }
        entry.branches.push(Branch {
            name: branch.into(),
            remote: true,
            oid: oid.into(),
            upstream: String::new(),
        });
    }
    Ok(all)
}

const INVALID_URL: &str = "Expected one ordinary Git URL for this direction.";

pub(super) fn address(
    root: &Path,
    name: &str,
    entry: &Entry,
    op: RemoteOp,
) -> Result<String, String> {
    if name.starts_with(['-', '/'])
        || name == "."
        || name == "@"
        || read(
            root,
            &["check-ref-format", &format!("refs/remotes/{name}/check")],
            false,
        )
        .is_err()
    {
        return Err("Invalid remote name.".into());
    }
    if entry.values("mirror").iter().any(|v| {
        !["false", "0", "no", "off"]
            .iter()
            .any(|s| v.eq_ignore_ascii_case(s))
    }) {
        return Err("Mirrored remotes are not supported.".into());
    }
    if !entry.values("vcs").is_empty() {
        return Err("Custom remote helpers are not supported.".into());
    }
    let push = matches!(op, RemoteOp::Push | RemoteOp::Publish);
    let configured = if push && !entry.values("pushurl").is_empty() {
        entry.values("pushurl")
    } else {
        entry.values("url")
    };
    if configured.len() != 1
        || configured[0].trim().is_empty()
        || configured[0].chars().any(char::is_control)
    {
        return Err(INVALID_URL.into());
    }
    let mut args = vec!["remote", "get-url", "--all"];
    if push {
        args.push("--push");
    }
    args.extend(["--", name]);
    let addresses = read(root, &args, false).map_err(|_| INVALID_URL)?;
    let url = addresses.lines().next().ok_or(INVALID_URL)?;
    if addresses.lines().count() != 1
        || url.trim().is_empty()
        || url.starts_with('-')
        || url.chars().any(char::is_control)
        || display_url(url).is_empty()
    {
        return Err(INVALID_URL.into());
    }
    if let Some((scheme, _)) = url.split_once("://") {
        if !matches!(scheme, "file" | "http" | "https" | "ssh" | "git") {
            return Err(INVALID_URL.into());
        }
    } else if url.contains("::") {
        return Err(INVALID_URL.into());
    }
    Ok(url.to_owned())
}

pub(super) fn list(root: &Path, op: RemoteOp) -> Result<Vec<Remote>, String> {
    crate::discovery::checked_root(root)?;
    let entries = catalog(root)?;
    Ok(entries
        .into_iter()
        .map(|(name, entry)| {
            let (url, problem) = match address(root, &name, &entry, op) {
                Ok(url) => (display_url(&url), String::new()),
                Err(problem) => (String::new(), problem),
            };
            Remote {
                name,
                url,
                problem,
                branches: entry.branches,
            }
        })
        .collect())
}

fn upstream_value(root: &Path, current: &str, key: &str) -> Result<Option<String>, String> {
    if current.starts_with("Detached · ") {
        return Ok(None);
    }
    let key = format!("branch.{current}.{key}");
    let values = read(root, &["config", "--null", "--get-all", &key], true)?;
    if values.is_empty() {
        return Ok(None);
    }
    let Some(single) = values.strip_suffix('\0') else {
        return Err("Invalid upstream configuration.".into());
    };
    if single.trim().is_empty() || single.chars().any(char::is_control) {
        return Err("Expected a single, valid upstream configuration.".into());
    }
    Ok(Some(single.to_owned()))
}

// A parent's wildcard fetch must never overwrite a nested remote's refs,
// remote HEAD, or another symbolic reference.
pub(super) fn exclusions(all: &Catalog, remote: &str, entry: &Entry) -> Vec<String> {
    let mut blocked = BTreeSet::from(["HEAD".to_owned()]);
    blocked.extend(entry.blocked.iter().cloned());
    let prefix = format!("{remote}/");
    for name in all.keys().filter_map(|name| name.strip_prefix(&prefix)) {
        for (at, _) in name.match_indices('/') {
            blocked.insert(name[..at].to_owned());
        }
        blocked.insert(name.to_owned());
        blocked.insert(format!("{name}/*"));
    }
    blocked
        .into_iter()
        .map(|s| format!("^refs/heads/{s}"))
        .collect()
}

// Git also consults configured fetch mappings when recording a push/pull.
// Do not let a custom mapping update another remote or local branch.
fn check_mapping(
    remote: &str,
    branch: &str,
    specs: &[String],
    publish: bool,
) -> Result<(), String> {
    let matches = |pattern: &str| {
        pattern == branch
            || pattern
                .split_once('*')
                .is_some_and(|(a, b)| branch.strip_prefix(a).is_some_and(|tail| tail.ends_with(b)))
    };
    let mut mapped = false;
    for rule in specs {
        if let Some(negative) = rule.strip_prefix('^') {
            if negative.strip_prefix("refs/heads/").is_some_and(matches) {
                return Err(
                    "The selected branch is excluded from this remote's tracking configuration."
                        .into(),
                );
            }
            continue;
        }
        let Some((source, destination)) = rule.trim_start_matches('+').split_once(':') else {
            continue;
        };
        let Some(relative) = source.strip_prefix("refs/heads/") else {
            if source.starts_with("refs/tags/") && source == destination {
                continue;
            }
            return Err("Unsupported tracking ref mapping for this remote.".into());
        };
        if !matches(relative) {
            continue;
        }
        if destination != format!("refs/remotes/{remote}/{relative}") {
            return Err("The remote uses a different tracking namespace.".into());
        }
        mapped = true;
    }
    if publish && !mapped {
        return Err("This remote has no tracking mapping for the published branch.".into());
    }
    Ok(())
}

pub(super) fn target(root: &Path, spec: &RemoteSpec, now: &Status) -> Result<Target, String> {
    let all = catalog(root)?;
    let entry = all
        .get(&spec.remote)
        .ok_or("Remote changed. Refresh Git and select the destination again.")?;
    let url = address(root, &spec.remote, entry, spec.op)?;
    if display_url(&url) != spec.url {
        return Err("Remote address changed. Review the destination again.".into());
    }
    let upstream_remote = upstream_value(root, &now.branch, "remote")?;
    let upstream_merge = upstream_value(root, &now.branch, "merge")?;
    let publish = spec.op == RemoteOp::Publish;
    if publish
        && (upstream_remote.is_some() || upstream_merge.is_some() || !now.upstream.is_empty())
    {
        return Err("This branch already has an upstream. Use Push to Branch instead.".into());
    }
    let mut review = Review {
        root: root.to_owned(),
        upstream: now.upstream.clone(),
        upstream_remote,
        upstream_merge,
        fetch_specs: entry.values("fetch").to_owned(),
        fetched: Vec::new(),
        excludes: Vec::new(),
    };
    if spec.op == RemoteOp::Fetch {
        if !spec.branch.is_empty() || spec.tracked_oid.is_some() {
            return Err("Fetch selects a remote, not a branch.".into());
        }
        review.excludes = exclusions(&all, &spec.remote, entry);
        review.fetched = entry.branches.clone();
    } else {
        if !branch_name(&spec.branch) || validate(root, &spec.branch).is_err() {
            return Err("Invalid destination branch.".into());
        }
        let name = format!("{}/{}", spec.remote, spec.branch);
        if all.keys().any(|other| {
            other != &spec.remote
                && (other == &name
                    || name.strip_prefix(other).is_some_and(|s| s.starts_with('/'))
                        && other.len() > spec.remote.len()
                    || other
                        .strip_prefix(&name)
                        .is_some_and(|s| s.starts_with('/')))
        }) {
            return Err("This branch overlaps another remote's tracking namespace.".into());
        }
        if entry.blocked.contains(&spec.branch)
            || !read(
                root,
                &["symbolic-ref", "--quiet", &format!("refs/remotes/{name}")],
                true,
            )?
            .is_empty()
        {
            return Err("The selected tracking ref is not a direct branch.".into());
        }
        let oid = entry
            .branches
            .iter()
            .find(|b| b.name == spec.branch)
            .map(|b| &b.oid);
        if oid != spec.tracked_oid.as_ref() {
            return Err(
                "The tracking ref changed. Refresh Git and select the branch again.".into(),
            );
        }
        check_mapping(&spec.remote, &spec.branch, &review.fetch_specs, publish)?;
    }
    Ok(Target {
        remote: spec.remote.clone(),
        branch: spec.branch.clone(),
        url,
        publish,
        review: Some(Box::new(review)),
    })
}

pub(super) fn describe(plan: &Plan, spec: &RemoteSpec) -> String {
    let target = plan.target.as_ref().unwrap();
    let review = target.review.as_ref().unwrap();
    let dest = format!("{}/{}", spec.remote, spec.branch);
    let upstream = if review.upstream.is_empty() {
        if review.upstream_remote.is_some() || review.upstream_merge.is_some() {
            "configured"
        } else {
            "none"
        }
    } else {
        &review.upstream
    };
    let branch = &plan.branch;
    let action = match spec.op {
        RemoteOp::Fetch => format!(
            "Fetch {} into refs/remotes/{}/* ({} tracked branches). No pruning.",
            spec.remote,
            spec.remote,
            review.fetched.len()
        ),
        RemoteOp::Push => format!("Push {branch} → {dest} once. Upstream unchanged."),
        RemoteOp::Publish => format!("Publish {branch} → {dest} and set {dest} as upstream."),
        RemoteOp::Pull => format!("Fast-forward only: {dest} → {branch}. Upstream unchanged."),
    };
    let tracking = if spec.op == RemoteOp::Fetch {
        String::new()
    } else {
        let tip = spec
            .tracked_oid
            .as_deref()
            .map_or("not tracked locally", short);
        format!("\nLocal tracking tip for {dest}: {tip}")
    };
    format!(
        "{action}\n{}\nCurrent upstream: {upstream}{tracking}",
        spec.url
    )
}

pub(super) fn failure(plan: &Plan, detail: &str) -> String {
    let reason = if detail.contains("fast-forward") || detail.contains("failed to push some refs") {
        "Check for diverging commits and refresh remote tracking branches."
    } else {
        "Check the remote, access permissions and network connection."
    };
    format!("{} failed. {reason}", plan.title())
}
