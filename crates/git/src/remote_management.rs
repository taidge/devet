//! Local-only remote management. A picker row pins the repository, relevant
//! configuration (including redacted values), and exact tracking refs.
use super::{Status, command, output};
use crate::RemoteEdit;
use std::{
    collections::{BTreeMap, BTreeSet, hash_map::RandomState},
    hash::BuildHasher,
    net::Ipv6Addr,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

#[cfg(test)]
#[path = "remote_management_tests.rs"]
mod tests;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RemoteInfo {
    pub name: String,
    pub url: String,
    pub push_url: String,
    pub tracking: usize,
    pub upstreams: Vec<String>,
    pub problem: String,
    stamp: u64,
}

#[derive(PartialEq, Eq)]
pub(super) struct Review {
    root: PathBuf,
    stamp: u64,
}

fn unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub fn validate_remote_name(name: &str) -> Result<(), String> {
    if name.len() > 255
        || name.eq_ignore_ascii_case("HEAD")
        || name.starts_with("refs/")
        || name.contains("..")
        || name.split('/').any(|s| {
            s.is_empty()
                || s.starts_with(['.', '-'])
                || s.ends_with('.')
                || s.to_ascii_lowercase().ends_with(".lock")
                || !s
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
    {
        return Err("Enter a valid Git remote name using letters, numbers, dots, slashes, underscores or hyphens.".into());
    }
    Ok(())
}

fn valid_host(authority: &str) -> bool {
    if authority.is_empty() || authority.starts_with('-') {
        return false;
    }
    if let Some(ip) = authority
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
    {
        return ip.parse::<Ipv6Addr>().is_ok();
    }
    authority
        .strip_suffix('.')
        .unwrap_or(authority)
        .split('.')
        .all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        })
}

fn ssh_host(raw: &str) -> Option<&str> {
    match raw.split_once('@') {
        None => Some(raw),
        Some((user, host))
            if !user.is_empty()
                && !user.starts_with('-')
                && user
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')) =>
        {
            Some(host)
        }
        _ => None,
    }
}

fn absolute(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with(r"\\")
        || matches!(
            path.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        )
}

const INVALID_URL: &str = "Enter an absolute local path or an HTTP(S), SSH, Git, file or scp address without credentials, query or fragment.";

pub fn validate_remote_url(raw: &str) -> Result<(), String> {
    let bad = || INVALID_URL.to_owned();
    if raw.trim() != raw
        || raw.is_empty()
        || raw.len() > 4096
        || raw.starts_with('-')
        || raw.contains(['?', '#'])
        || raw.chars().any(unsafe_char)
    {
        return Err(bad());
    }
    if absolute(raw) {
        if raw.starts_with(r"\\.\")
            || raw.contains("://")
            || raw.contains("::")
            || (raw.starts_with("//") || raw.starts_with(r"\\")) && raw.contains('@')
        {
            return Err(bad());
        }
        return Ok(());
    }
    if raw.contains(char::is_whitespace) || raw.contains('\\') {
        return Err(bad());
    }
    if let Some((scheme, rest)) = raw.split_once("://") {
        let (authority, path) = rest.split_once('/').ok_or_else(bad)?;
        if path.is_empty() || path.contains('@') || path.contains("://") {
            return Err(bad());
        }
        if scheme == "file" {
            return if authority.is_empty() || valid_host(authority) {
                Ok(())
            } else {
                Err(bad())
            };
        }
        let authority = match scheme {
            "ssh" => ssh_host(authority).ok_or_else(bad)?,
            "http" | "https" | "git" => authority,
            _ => return Err(bad()),
        };
        let host = match authority.rsplit_once(':') {
            Some((host, port)) if !authority.ends_with(']') => {
                if port.is_empty()
                    || !port.bytes().all(|b| b.is_ascii_digit())
                    || !port.parse::<u16>().is_ok_and(|p| p != 0)
                {
                    return Err(bad());
                }
                host
            }
            _ => authority,
        };
        if !valid_host(host) {
            return Err(bad());
        }
    } else {
        // scp syntax. A second colon is also Git's remote-helper separator.
        if matches!(raw.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', ..]) {
            return Err(bad()); // drive-relative paths, e.g. C:repo
        }
        let rest = ssh_host(raw).ok_or_else(bad)?;
        let (host, path) = if rest.starts_with('[') {
            let (host, path) = rest.split_once("]:").ok_or_else(bad)?;
            (&rest[..host.len() + 1], path)
        } else {
            rest.split_once(':').ok_or_else(bad)?
        };
        if !valid_host(host)
            || path.is_empty()
            || path.starts_with('-')
            || path.contains([':', '@'])
            || matches!(host, "https" | "http" | "file" | "ssh" | "git" | "ext")
        {
            return Err(bad());
        }
    }
    Ok(())
}

// Existing remotes may contain credentials or relative paths. Render only
// the redacted address, and withhold malformed addresses entirely.
fn safe_url(raw: &str) -> Option<String> {
    if raw.len() > 4096 || raw.chars().any(unsafe_char) {
        return None;
    }
    let value = raw.split(['?', '#']).next()?;
    if value.is_empty() {
        return None;
    }
    if absolute(value) {
        return validate_remote_url(value).ok().map(|_| value.to_owned());
    }
    let url = if let Some((scheme, rest)) = value.split_once("://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        format!("{scheme}://{host}/{path}")
    } else if !value.contains([':', '@']) && !value.starts_with('-') {
        return Some(value.to_owned());
    } else {
        if value.contains("::") && !value.contains('[') {
            return None;
        }
        value.rsplit('@').next()?.to_owned()
    };
    validate_remote_url(&url).ok().map(|_| url)
}

fn local(root: &Path) -> Command {
    let mut cmd = command(root);
    cmd.env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env_remove("GIT_CONFIG")
        .args(["-c", "core.hooksPath=/dev/null"]);
    cmd
}

fn read(root: &Path, args: &[&str], optional: bool) -> Result<String, String> {
    let bytes = output(local(root).args(args), optional)
        .map_err(|_| "Unable to read local Git remote metadata.")?;
    String::from_utf8(bytes).map_err(|_| "Git remote metadata is not valid UTF-8.".into())
}

type Config = BTreeMap<String, Vec<String>>;

fn config(root: &Path, direct: bool) -> Result<Config, String> {
    let mut args = vec!["config", "--null"];
    if direct {
        args.extend(["--local", "--no-includes"]);
    } else {
        args.push("--includes");
    }
    let fields = concat!(
        r"^(remote\.|remotes\.|branch\..*\.(remote|merge|pushremote)$|",
        r"url\..*\.(insteadof|pushinsteadof)$)"
    );
    args.extend(["--get-regexp", fields]);
    let raw = read(root, &args, true)?;
    let mut data = Config::new();
    for record in raw.split_terminator('\0') {
        let (key, value) = record.split_once('\n').unwrap_or((record, ""));
        let key = key.trim_end_matches('\r');
        if key.chars().any(unsafe_char) {
            return Err("Invalid Git configuration key.".into());
        }
        if let Some(name) = key
            .strip_prefix("branch.")
            .and_then(|k| k.strip_suffix(".remote"))
            && (name.is_empty() || name.contains([':', ' ', '\\', '?', '*', '[', '~', '^']))
        {
            return Err("Invalid local branch name in Git configuration.".into());
        }
        data.entry(key.to_owned())
            .or_default()
            .push(value.to_owned());
    }
    Ok(data)
}

fn values<'a>(config: &'a Config, key: &str) -> &'a [String] {
    config.get(key).map_or(&[], Vec::as_slice)
}

fn overlaps(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        return short.eq_ignore_ascii_case(&long[..short.len()])
            && matches!(long.as_bytes().get(short.len()).copied(), None | Some(b'/'));
    }
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    a == b
        || a.strip_prefix(&b).is_some_and(|s| s.starts_with('/'))
        || b.strip_prefix(&a).is_some_and(|s| s.starts_with('/'))
}

fn remote_key(key: &str) -> Option<(&str, &str)> {
    key.strip_prefix("remote.")?.rsplit_once('.')
}

// All raw config values are temporary. The review and picker retain only
// a process-local change detector, never a password or a credential hash
// intended for persistence.
struct Catalog {
    root: PathBuf,
    config: Config,
    external: BTreeSet<String>,
    names: BTreeSet<String>,
    refs: BTreeMap<String, String>,
    stamp: u64,
}

impl Catalog {
    fn read(root: &Path) -> Result<Self, String> {
        let root = crate::discovery::checked_root(root)
            .map_err(|_| "Git root changed. Refresh Source Control.")?;
        let common = read(
            &root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            false,
        )?;
        let file = Path::new(common.trim_end_matches(['\r', '\n'])).join("config");
        if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && !m.is_symlink()) {
            return Err("Expected a regular repository-local Git configuration file.".into());
        }
        let direct = config(&root, true)?;
        let config = config(&root, false)?;
        let external = config
            .iter()
            .filter(|(key, v)| direct.get(*key) != Some(*v))
            .map(|(key, _)| key.clone())
            .collect();
        let mut names = BTreeSet::new();
        for key in config.keys() {
            if let Some((name, _)) = remote_key(key) {
                validate_remote_name(name)?;
                names.insert(name.to_owned());
            }
        }
        if names.len() > 256 {
            return Err("Too many Git remotes to review (maximum 256).".into());
        }
        let raw = read(
            &root,
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname)%09%(objectname)%09%(symref)",
                "refs/remotes/",
            ],
            false,
        )?;
        let mut refs = BTreeMap::new();
        for line in raw.lines() {
            let mut fields = line.split('\t');
            let name = fields
                .next()
                .and_then(|s| s.strip_prefix("refs/remotes/"))
                .ok_or("Invalid remote-tracking ref.")?;
            let _oid = fields.next().ok_or("Missing tracking object ID.")?;
            let sym = fields.next().ok_or("Missing tracking metadata.")?;
            refs.insert(name.to_owned(), sym.to_owned());
        }
        static KEY: OnceLock<RandomState> = OnceLock::new();
        let stamp = KEY
            .get_or_init(RandomState::new)
            .hash_one((&root, common, &config, direct, &raw));
        Ok(Self {
            root,
            config,
            external,
            names,
            refs,
            stamp,
        })
    }
}

// A refspec that can write into this namespace gives another remote an
// ownership claim. Prefix matching is deliberately conservative for globs.
fn maps_into(spec: &str, name: &str) -> bool {
    let Some((_, dest)) = spec.split_once(':') else {
        return false;
    };
    let namespace = format!("refs/remotes/{name}/").to_lowercase();
    let dest = dest.to_lowercase();
    if let Some((prefix, _)) = dest.split_once('*') {
        namespace.starts_with(prefix) || prefix.starts_with(&namespace)
    } else {
        dest.starts_with(&namespace) || dest == namespace.trim_end_matches('/')
    }
}

const CONFLICT: &str = "Another remote or tracking reference overlaps this name.";
const INDIRECT: &str = "This remote uses settings outside the repository's local config.";
const PUSH: &str = "Update branch.pushRemote or remote.pushDefault before changing this remote.";
const MAPPING: &str = "Custom, shared or mirrored fetch mappings cannot be changed here.";
const INVALID: &str = "Expected one ordinary Git URL and at most one push URL.";
const STALE: &str = "Remote settings or tracking references changed. Refresh and choose again.";

impl Catalog {
    fn rewritten(&self, url: &str) -> bool {
        self.config.iter().any(|(k, from)| {
            k.starts_with("url.") && from.iter().any(|prefix| url.starts_with(prefix))
        })
    }

    fn check(&self, name: &str, existing: bool) -> Result<(), &'static str> {
        if self
            .names
            .iter()
            .any(|n| (!existing || n != name) && overlaps(n, name))
        {
            return Err(CONFLICT);
        }
        let namespace = format!("{name}/");
        let full = format!("refs/remotes/{namespace}");
        for (r, sym) in &self.refs {
            if overlaps(r, name) {
                if !existing || !r.starts_with(&namespace) {
                    return Err(CONFLICT);
                }
                if !sym.is_empty()
                    && !(r.strip_prefix(&namespace) == Some("HEAD") && sym.starts_with(&full))
                {
                    return Err("Unexpected symbolic reference in the tracking namespace.");
                }
            } else if sym.starts_with(&full) {
                return Err("A symbolic reference from another remote points into this namespace.");
            }
        }
        for (key, v) in &self.config {
            if let Some((owner, field)) = remote_key(key) {
                if existing && owner == name {
                    if self.external.contains(key) {
                        return Err(INDIRECT);
                    }
                    match field {
                        "mirror"
                            if v.iter()
                                .any(|s| !matches!(s.as_str(), "0" | "false" | "no" | "off")) =>
                        {
                            return Err(MAPPING);
                        }
                        "vcs" => return Err("Custom remote helpers cannot be managed here."),
                        _ => {}
                    }
                } else if field == "fetch" && v.iter().any(|spec| maps_into(spec, name)) {
                    return Err(MAPPING);
                }
            }
            if key.starts_with("remotes.")
                && v.iter().any(|s| s.split_whitespace().any(|n| n == name))
            {
                return Err("Update the remote group containing this name first.");
            }
            if !v.iter().any(|s| s == name) {
                continue;
            }
            if key == "remote.pushdefault"
                || key.starts_with("branch.") && key.ends_with(".pushremote")
            {
                return Err(PUSH);
            }
            if let Some(branch) = key
                .strip_prefix("branch.")
                .and_then(|s| s.strip_suffix(".remote"))
            {
                if !existing {
                    return Err("An existing branch already refers to that remote name.");
                }
                let merge = format!("branch.{branch}.merge");
                if self.external.contains(key) || self.external.contains(&merge) {
                    return Err(INDIRECT);
                }
                if v.len() != 1 || values(&self.config, &merge).len() > 1 {
                    return Err("Resolve ambiguous branch upstream settings first.");
                }
            }
        }
        if existing {
            let pattern = format!("refs/heads/*:refs/remotes/{name}/*");
            let specs = values(&self.config, &format!("remote.{name}.fetch"));
            if !matches!(specs, [s] if s.strip_prefix('+').unwrap_or(s) == pattern) {
                return Err(MAPPING);
            }
        }
        Ok(())
    }

    fn info(&self, name: &str) -> RemoteInfo {
        let fetch = values(&self.config, &format!("remote.{name}.url"));
        let push = values(&self.config, &format!("remote.{name}.pushurl"));
        let address = |urls: &[String]| match urls {
            [one] => safe_url(one),
            _ => None,
        };
        let url = address(fetch);
        let push_url = if push.is_empty() {
            url.clone()
        } else {
            address(push)
        };
        let problem = if url.is_none() || push_url.is_none() {
            INVALID
        } else if fetch.iter().chain(push).any(|s| self.rewritten(s)) {
            "URL rewrites are configured for this remote."
        } else {
            self.check(name, true).err().unwrap_or_default()
        };
        let upstreams = self
            .config
            .iter()
            .filter_map(|(k, v)| {
                let branch = k.strip_prefix("branch.")?.strip_suffix(".remote")?;
                v.iter()
                    .any(|remote| remote == name)
                    .then(|| branch.to_owned())
            })
            .collect();
        let prefix = format!("{name}/");
        let tracking = self
            .refs
            .iter()
            .filter(|(r, sym)| {
                sym.is_empty()
                    && r.starts_with(&prefix)
                    && !r[prefix.len()..]
                        .match_indices('/')
                        .any(|(at, _)| self.names.contains(&r[..prefix.len() + at]))
            })
            .count();
        RemoteInfo {
            name: name.to_owned(),
            url: url.unwrap_or_default(),
            push_url: push_url.unwrap_or_default(),
            tracking,
            upstreams,
            problem: problem.to_owned(),
            stamp: self.stamp,
        }
    }

    fn source(&self, info: &RemoteInfo) -> Result<(), String> {
        if !self.names.contains(&info.name) || &self.info(&info.name) != info {
            return Err(STALE.into());
        }
        if !info.problem.is_empty() {
            return Err(info.problem.clone());
        }
        Ok(())
    }

    fn destination(&self, name: &str) -> Result<(), String> {
        validate_remote_name(name)?;
        if self.names.contains(name) {
            return Err("Remote already exists.".into());
        }
        self.check(name, false).map_err(str::to_owned)
    }
}

pub(super) fn list(root: &Path) -> Result<Vec<RemoteInfo>, String> {
    let catalog = Catalog::read(root)?;
    Ok(catalog.names.iter().map(|n| catalog.info(n)).collect())
}

pub(super) fn prepare(root: &Path, edit: &RemoteEdit, status: &Status) -> Result<Review, String> {
    if root != status.root {
        return Err(STALE.into());
    }
    let catalog = Catalog::read(root)?;
    match edit {
        RemoteEdit::Add { name, url } => {
            catalog.destination(name)?;
            validate_remote_url(url)?;
            if catalog.rewritten(url) {
                return Err("A Git URL rewrite would change the destination.".into());
            }
        }
        RemoteEdit::Rename { source, name } => {
            catalog.source(source)?;
            catalog.destination(name)?;
        }
        RemoteEdit::Remove(source) => catalog.source(source)?,
    }
    Ok(Review {
        root: catalog.root,
        stamp: catalog.stamp,
    })
}

impl Review {
    pub(super) fn describe(&self, edit: &RemoteEdit) -> String {
        let (source, headline, effect) = match edit {
            RemoteEdit::Add { name, url } => {
                return format!(
                    "Add remote {name}\n{}\nLocal configuration only. No fetch or upstream change.",
                    safe_url(url).unwrap_or_default()
                );
            }
            RemoteEdit::Rename { source, name } => (
                source,
                format!("Rename remote {} to {name}", source.name),
                "Move tracking branches and update local upstreams",
            ),
            RemoteEdit::Remove(source) => (
                source,
                format!("Remove remote {}", source.name),
                "Delete tracking branches and unset local upstreams",
            ),
        };
        let mut text = format!("{headline}\nFetch: {}", source.url);
        if source.push_url != source.url {
            text.push_str(&format!("\nPush: {}", source.push_url));
        }
        text.push_str(&format!(
            "\n{effect}. Tracking branches: {}. Upstreams: {}",
            source.tracking,
            source.upstreams.len()
        ));
        if !source.upstreams.is_empty() {
            text.push_str(" (");
            text.push_str(
                &source
                    .upstreams
                    .iter()
                    .take(10)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            if source.upstreams.len() > 10 {
                text.push_str(", …");
            }
            text.push(')');
        }
        text.push_str("\nLocal changes only. Local branches and the remote repository are kept.");
        text
    }
}

pub(super) fn apply(root: &Path, edit: &RemoteEdit, review: &Review) -> Result<(), String> {
    // branches::apply has already recomputed the review on this same worker.
    if root != review.root {
        return Err(STALE.into());
    }
    let mut cmd = local(root);
    cmd.arg("remote");
    match edit {
        RemoteEdit::Add { name, url } => cmd.args(["add", "--", name, url]),
        RemoteEdit::Rename { source, name } => cmd.args(["rename", "--", &source.name, name]),
        RemoteEdit::Remove(source) => cmd.args(["remove", "--", &source.name]),
    };
    output(&mut cmd,false).map(|_|()).map_err(|_| {
        "Unable to update the local Git remote. Refresh Source Control and check the repository configuration.".into()
    })
}
