//! Single-upstream transport. Local inspection must not contact the remote.
//! Retain the redacted URL and a process-local fingerprint, never credentials.
use super::{command, display_url, fetch, output, remote, validate_remote_name};
use crate::RemoteOp;
use std::{
    collections::hash_map::RandomState,
    hash::BuildHasher,
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[cfg(test)]
#[path = "sync_transport_tests.rs"]
mod tests;

const INVALID: &str = "Configure one remote upstream branch before syncing.";
const MAPPING: &str =
    "The upstream needs an unshared mapping into its own remote-tracking namespace.";
const CHANGED: &str =
    "The upstream configuration or tracking branch changed. Fetch and review again.";
const MOVED: &str = "The upstream branch changed on the remote. Fetch and review again.";

#[derive(PartialEq, Eq)]
struct Config {
    root: PathBuf,
    branch: String,
    remote: String,
    source: String,
    tracking: String,
    address: String,
    push: bool,
    settings: u64,
    signature: u64,
}

#[derive(PartialEq, Eq)]
pub(super) struct Upstream {
    config: Config,
    tracked: Option<String>,
}

fn setting(config: &str, key: &str) -> Result<Option<String>, String> {
    let mut selected = None;
    for record in config.split_terminator('\0') {
        let (name, value) = record.split_once('\n').unwrap_or((record, ""));
        if name.trim_end_matches('\r') != key {
            continue;
        }
        if selected.is_some() || value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err(INVALID.into());
        }
        selected = Some(value.to_owned());
    }
    Ok(selected)
}

fn check_mapping(
    all: &remote::Catalog,
    name: &str,
    source: &str,
    tracking: &str,
) -> Result<(), String> {
    let [spec] = all[name].values("fetch") else {
        return Err(MAPPING.into());
    };
    let spec = spec.strip_prefix('+').unwrap_or(spec);
    if spec != format!("refs/heads/*:refs/remotes/{name}/*")
        && spec != format!("{source}:{tracking}")
    {
        return Err(MAPPING.into());
    }
    // A push also uses the configured fetch mapping to update tracking
    // refs. Exclude destinations shared with a second remote.
    let expected = tracking.to_lowercase();
    for (other, row) in all {
        if other == name {
            continue;
        }
        for rule in row.values("fetch") {
            let Some((_, target)) = rule.split_once(':') else {
                continue;
            };
            let target = target.to_lowercase();
            let shared = if let Some((prefix, suffix)) = target.split_once('*') {
                expected
                    .strip_prefix(prefix)
                    .is_some_and(|s| s.ends_with(suffix))
            } else {
                expected == target
            };
            if shared {
                return Err(MAPPING.into());
            }
        }
    }
    Ok(())
}

fn head(root: &Path) -> Result<String, String> {
    Ok(remote::read(
        root,
        &[
            "--no-replace-objects",
            "rev-parse",
            "--verify",
            "HEAD^{commit}",
        ],
        false,
    )?
    .trim_end()
    .to_owned())
}

impl Upstream {
    pub(super) fn inspect(root: &Path, branch: &str, push: bool) -> Result<Self, String> {
        crate::discovery::checked_root(root).map_err(|_| CHANGED)?;
        if !remote::branch_name(branch)
            || remote::read(
                root,
                &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"],
                true,
            )?
            .trim_end()
                != format!("refs/heads/{branch}")
        {
            return Err("Select a local branch with a remote upstream.".into());
        }
        let (settings, config) = fetch::configuration(root)?;
        let name = setting(&config, &format!("branch.{branch}.remote"))?.ok_or(INVALID)?;
        validate_remote_name(&name).map_err(|_| INVALID)?;
        let source = setting(&config, &format!("branch.{branch}.merge"))?.ok_or(INVALID)?;
        let relative = source
            .strip_prefix("refs/heads/")
            .filter(|b| remote::branch_name(b))
            .ok_or(INVALID)?;
        let tracking = format!("refs/remotes/{name}/{relative}");
        let all = remote::catalog(root)?;
        let row = all.get(&name).ok_or(INVALID)?;
        check_mapping(&all, &name, &source, &tracking)?;
        let tracked = row
            .branches
            .iter()
            .find(|item| item.name == relative)
            .map(|item| item.oid.clone());
        fetch::Branch {
            name: relative.into(),
            tracked: tracked.clone(),
        }
        .check(root, &all, &name)?;
        let fetch_url = remote::address(root, &name, row, RemoteOp::Fetch)?;
        if row.values("pushurl").len() > 1 {
            return Err("Multiple push addresses are not supported.".into());
        }
        if push {
            let preferred = setting(&config, &format!("branch.{branch}.pushremote"))?
                .or(setting(&config, "remote.pushdefault")?);
            if preferred.is_some_and(|s| s != name) {
                return Err("The push remote differs from the upstream remote.".into());
            }
            // ls-remote checks the fetch URL. Never treat that as proof of
            // the current ref on a different push server.
            if remote::address(root, &name, row, RemoteOp::Push)? != fetch_url {
                return Err("Sync requires matching fetch and push addresses.".into());
            }
        }
        static KEY: OnceLock<RandomState> = OnceLock::new();
        let signature = KEY.get_or_init(RandomState::new).hash_one(&fetch_url);
        Ok(Self {
            config: Config {
                root: root.into(),
                branch: branch.into(),
                remote: name,
                source,
                tracking,
                address: display_url(&fetch_url),
                push,
                settings,
                signature,
            },
            tracked,
        })
    }

    pub(super) fn tracking(&self) -> &str {
        &self.config.tracking
    }

    pub(super) fn oid(&self) -> Option<&str> {
        self.tracked.as_deref()
    }

    pub(super) fn describe(&self) -> String {
        let c = &self.config;
        let mut text = format!(
            "Remote: {} · {}\n{} → {}\nTracking tip: {}",
            c.remote,
            c.address,
            c.source,
            c.tracking,
            self.oid().unwrap_or("not fetched yet")
        );
        if c.push {
            text.push_str(&format!(
                "\nPush target: refs/heads/{} → {} / {} (fast-forward only).",
                c.branch, c.remote, c.source
            ));
        }
        text
    }

    pub(super) fn same_config(&self, other: &Self) -> bool {
        self.config == other.config
    }

    fn verify(&self, root: &Path) -> Result<(), String> {
        let c = &self.config;
        if c.root != root || Self::inspect(root, &c.branch, c.push)? != *self {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(super) fn fetch(&self, root: &Path) -> Result<Self, String> {
        self.verify(root)?;
        let c = &self.config;
        let local = head(root)?;
        let tip = fetch::branch_tip(root, &c.remote, &c.source)?;
        // Fetch objects without any implicit ref updates. Only the exact
        // reviewed tracking ref may change, via a conditional update below.
        if fetch::configuration(root)?.0 != c.settings {
            return Err(CHANGED.into());
        }
        output(fetch::fetch_command(root, &c.remote).arg(&c.source), false).map_err(
            |_| "Could not fetch the upstream branch. Check the remote and access permissions.",
        )?;
        if remote::read(
            root,
            &["--no-replace-objects", "cat-file", "-t", &tip],
            false,
        )?
        .trim_end()
            != "commit"
        {
            return Err("The remote did not supply the advertised commit.".into());
        }
        self.verify(root)?;
        if head(root)? != local {
            return Err(CHANGED.into());
        }
        if self.oid() != Some(tip.as_str()) {
            let missing = "0".repeat(tip.len());
            let old = self.oid().unwrap_or(&missing);
            output(
                remote::local(root).args([
                    "update-ref",
                    "--no-deref",
                    "-m",
                    "fetch: sync upstream",
                    &c.tracking,
                    &tip,
                    old,
                ]),
                false,
            )
            .map_err(|_| "Could not update the reviewed tracking ref. Refresh and review again.")?;
        }
        let after = Self::inspect(root, &c.branch, c.push)?;
        if !self.same_config(&after) || after.oid() != Some(tip.as_str()) {
            return Err(CHANGED.into());
        }
        Ok(after)
    }

    pub(super) fn push(&self, root: &Path, local_head: &str) -> Result<(), String> {
        let c = &self.config;
        if !c.push {
            return Err("This review allows fetching only.".into());
        }
        let old = self.oid().ok_or("Fetch the upstream before pushing.")?;
        self.verify(root)?;
        if local_head != head(root)?
            || !matches!(local_head.len(), 40 | 64)
            || !local_head.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("The reviewed local commit changed.".into());
        }
        // An unusually named branch or tag must not be selected instead
        // of the literal object ID supplied on the left of the refspec.
        if !remote::read(root, &["show-ref", "--", local_head], true)?.is_empty() {
            return Err("A reference shadows the reviewed commit ID.".into());
        }
        remote::read(
            root,
            &[
                "--no-replace-objects",
                "merge-base",
                "--is-ancestor",
                old,
                local_head,
            ],
            false,
        )
        .map_err(|_| "Push requires a fast-forward. Integrate the upstream changes first.")?;
        if fetch::branch_tip(root, &c.remote, &c.source)? != old {
            return Err(MOVED.into());
        }
        self.verify(root)?;
        if head(root)? != local_head {
            return Err(CHANGED.into());
        }
        if old == local_head {
            return Ok(());
        }
        // No force, lease, tag following, automatic upstream setup or
        // recursive pushes. Keep the trusted repository's hooks and signing.
        output(
            command(root)
                .env("GIT_ALLOW_PROTOCOL", "file:http:https:ssh:git")
                .env("GIT_NO_LAZY_FETCH", "1")
                .args([
                    "--no-replace-objects",
                    "-c",
                    "push.followTags=false",
                    "-c",
                    "push.autoSetupRemote=false",
                    "push",
                    "--recurse-submodules=no",
                    "--no-follow-tags",
                    "--no-force",
                    "--",
                    &c.remote,
                    &format!("{local_head}:{}", c.source),
                ]),
            false,
        )
        .map_err(|_| {
            "Push failed. Check the remote, permissions and whether the upstream branch moved."
                .to_owned()
        })?;
        Ok(())
    }
}
