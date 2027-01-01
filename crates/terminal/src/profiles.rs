//! Discover and validate terminal profiles without launching a shell.
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

pub use glitty_core::profiles::Profile;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub profiles: Vec<Profile>,
    /// Index in profiles, None when no launches are available.
    pub default: Option<usize>,
    pub missing_default: Option<String>,
}

const MAX_PROFILES: usize = 256;
type Environment<'a> = &'a dyn Fn(&str) -> Option<OsString>;

#[cfg(windows)]
#[path = "profiles_windows.rs"]
mod registry;

pub fn detect(settings: &Map<String, Value>) -> Catalog {
    let env = |key: &str| std::env::var_os(key);
    let preferred = crate::shell();
    let mut search = Search::new(&env);
    #[cfg(windows)]
    let available = windows(&mut search, &preferred, settings, registry::distributions);
    #[cfg(unix)]
    let available = unix(&shells_file(), &preferred, &mut search);
    let platform = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    };
    catalog(settings, platform, &preferred, available, &mut search)
}

fn plain(text: &str, limit: usize) -> bool {
    text.len() <= limit && !text.chars().any(|c| {
        c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn valid_name(name: &str) -> bool {
    plain(name, 256) && !name.trim().is_empty()
}

fn absolute(path: &Path) -> bool {
    if !path.is_absolute() || !plain(&path.to_string_lossy(), 32768) {
        return false;
    }
    // Don't contact UNC servers or probe Windows devices while merely
    // displaying a workspace's choices. Local verbatim disk paths are OK.
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        true
    }
}

#[cfg(windows)]
fn windows_extension(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ["exe", "com", "cmd", "bat"]
            .iter()
            .any(|suffix| ext.eq_ignore_ascii_case(suffix))
    })
}

fn executable(path: &Path) -> bool {
    if !absolute(path) {
        return false;
    }
    let Ok(info) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        info.is_file() && info.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        info.is_file() && windows_extension(path)
    }
}

struct Search<'a> {
    env: Environment<'a>,
    dirs: Vec<PathBuf>,
    #[cfg(windows)]
    extensions: Vec<&'static str>,
    probes: usize,
}

#[cfg(windows)]
fn extensions(env: Environment<'_>) -> Vec<&'static str> {
    // Preserve PATHEXT priority, but do not treat arbitrary scripts, file
    // associations or paths from the environment as executable extensions.
    let raw = env("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
    let mut allowed = Vec::new();
    for entry in raw.to_string_lossy().split(';').take(128) {
        if let Some(ext) = [".com", ".exe", ".bat", ".cmd"]
            .into_iter()
            .find(|ext| entry.trim().eq_ignore_ascii_case(ext))
            && !allowed.contains(&ext)
        {
            allowed.push(ext);
        }
    }
    allowed
}

impl<'a> Search<'a> {
    fn new(env: Environment<'a>) -> Self {
        let dirs = std::env::split_paths(&env("PATH").unwrap_or_default())
            .filter(|dir| absolute(dir))
            .take(512)
            .collect();
        Self {
            env,
            dirs,
            #[cfg(windows)]
            extensions: extensions(env),
            probes: 4096,
        }
    }

    fn expand(&self, raw: &str) -> Option<PathBuf> {
        if !plain(raw, 32768) || raw.trim().is_empty() {
            return None;
        }
        let mut path = String::new();
        let mut rest = raw;
        while let Some((before, variable)) = rest.split_once("${") {
            let (key, tail) = variable.strip_prefix("env:")?.split_once('}')?;
            if key.is_empty() || key.contains('=') {
                return None;
            }
            let value = (self.env)(key)?;
            if value.is_empty() || path.len() + before.len() + value.len() > 32768 {
                return None;
            }
            path.push_str(before);
            path.push_str(value.to_str()?);
            rest = tail;
        }
        path.push_str(rest);
        plain(&path, 32768).then(|| PathBuf::from(path))
    }

    fn resolve(&mut self, raw: &str) -> Option<PathBuf> {
        let path = self.expand(raw)?;
        if path.is_absolute() {
            self.probes = self.probes.checked_sub(1)?;
            return executable(&path).then_some(path);
        }
        // In particular, do not search '.' or a relative PATH component.
        let name = path.to_str()?;
        if name.contains(['/', '\\', ':']) || matches!(name, "." | "..") {
            return None;
        }
        for dir in &self.dirs {
            let candidate = dir.join(&path);
            #[cfg(windows)]
            if !windows_extension(&path) {
                for ext in &self.extensions {
                    self.probes = self.probes.checked_sub(1)?;
                    let mut program = candidate.as_os_str().to_owned();
                    program.push(*ext);
                    let program = PathBuf::from(program);
                    if executable(&program) {
                        return Some(program);
                    }
                }
                continue;
            }
            self.probes = self.probes.checked_sub(1)?;
            if executable(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

fn profile(name: &str, path: PathBuf) -> Profile {
    let mut p = Profile {
        name: name.to_owned(),
        path,
        args: vec![],
        env: BTreeMap::new(),
        icon: None,
        color: None,
        override_name: false,
        configured: false,
    };
    let exe = p.path.file_name().unwrap_or_default();
    if exe.eq_ignore_ascii_case("pwsh.exe")
        || exe.eq_ignore_ascii_case("pwsh-preview.exe")
        || exe.eq_ignore_ascii_case("powershell.exe")
    {
        p.args = vec!["-NoLogo".into(), "-NoProfile".into()];
        p.icon = Some("terminal-powershell".into());
    } else if cfg!(unix) && (exe == "pwsh" || exe == "pwsh-preview") {
        // Leave Unix pwsh's normal interactive initialization intact.
        p.icon = Some("terminal-powershell".into());
    } else if exe.eq_ignore_ascii_case("cmd.exe") {
        p.args.push("/d".into());
        p.icon = Some("terminal-cmd".into());
    }
    p
}

fn configured(
    name: &str,
    value: &Value,
    detected: &[Profile],
    search: &mut Search<'_>,
) -> Option<Profile> {
    let value = value.as_object()?;
    if !valid_name(name) {
        return None;
    }
    if let Some(required) = value.get("requiresPath").filter(|value| !value.is_null()) {
        let raw = required
            .as_str()
            .or_else(|| required.get("path")?.as_str())?;
        let path = search.expand(raw)?;
        search.probes = search.probes.checked_sub(1)?;
        if !absolute(&path) || !path.is_file() {
            return None;
        }
    }
    let mut p = match (value.get("source"), value.get("path")) {
        (Some(Value::String(source)), None) => {
            // Resolve against discovery, not other workspace definitions.
            // In particular an override may not supply another alias's args.
            let mut p = detected
                .iter()
                .find(|p| p.name == *source)
                .or_else(|| {
                    detected.iter().find(|p| {
                        source == "PowerShell"
                            && (p.name == "Windows PowerShell" || (cfg!(unix) && p.name == "pwsh"))
                    })
                })?
                .clone();
            p.name = name.to_owned();
            p
        }
        (None, Some(path)) => {
            let path = match path {
                Value::String(path) => search.resolve(path)?,
                Value::Array(paths) => paths
                    .iter()
                    .take(32)
                    .filter_map(Value::as_str)
                    .find_map(|path| search.resolve(path))?,
                _ => return None,
            };
            profile(name, path)
        }
        _ => return None,
    };
    p.configured = true;
    if let Some(args) = value.get("args").filter(|v| !v.is_null()) {
        let arg = |v: &Value| v.as_str().filter(|s| plain(s, 32768)).map(str::to_owned);
        p.args = match args {
            Value::Array(a) if a.len() <= 256 => a.iter().map(arg).collect::<Option<_>>()?,
            // Never parse a command string by splitting on whitespace.
            Value::String(_) => vec![arg(args)?],
            _ => return None,
        };
    }
    if let Some(env) = value.get("env").filter(|v| !v.is_null()) {
        let vars = env.as_object()?;
        if vars.len() > 256 {
            return None;
        }
        for (key, value) in vars {
            if !valid_name(key) || key.contains('=') {
                return None;
            }
            let val = match value {
                Value::Null => None,
                Value::String(s) if plain(s, 32768) => Some(s.clone()),
                _ => return None,
            };
            #[cfg(windows)]
            p.env.retain(|old, _| !old.eq_ignore_ascii_case(key));
            p.env.insert(key.clone(), val);
        }
    }
    let label = |key: &str| {
        value
            .get(key)?
            .as_str()
            .filter(|s| valid_name(s))
            .map(str::to_owned)
    };
    p.icon = label("icon").or(p.icon);
    p.color = label("color");
    p.override_name = value
        .get("overrideName")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(p)
}

fn catalog(
    settings: &Map<String, Value>,
    platform: &str,
    preferred: &Path,
    detected: Vec<Profile>,
    search: &mut Search<'_>,
) -> Catalog {
    let entries = settings
        .get(&format!("terminal.integrated.profiles.{platform}"))
        .and_then(Value::as_object);
    let requested = settings
        .get(&format!("terminal.integrated.defaultProfile.{platform}"))
        .and_then(Value::as_str)
        .filter(|name| valid_name(name));
    let mut profiles = Vec::new();
    for original in &detected {
        if let Some(value) = entries.and_then(|entries| entries.get(&original.name)) {
            // A null, malformed or unavailable override removes the original.
            if let Some(mut p) = configured(&original.name, value, &detected, search) {
                if p.icon.is_none() {
                    p.icon.clone_from(&original.icon);
                }
                profiles.push(p);
            }
        } else {
            profiles.push(original.clone());
        }
    }
    for (name, value) in entries.into_iter().flatten() {
        if profiles.len() >= MAX_PROFILES {
            break;
        }
        if !detected.iter().any(|p| &p.name == name)
            && let Some(p) = configured(name, value, &detected, search)
        {
            profiles.push(p);
        }
    }
    // The generated WSL choices follow configured entries. A user override
    // is a regular workspace profile, not a second generated choice.
    if platform == "windows" {
        profiles.sort_by_key(|p| !p.configured && p.name.ends_with(" (WSL)"));
    }
    let selected = requested.and_then(|name| profiles.iter().position(|p| p.name == name));
    let missing_default = requested.filter(|_| selected.is_none()).map(str::to_owned);
    let default = selected
        .or_else(|| {
            profiles
                .iter()
                .position(|p| !p.configured && p.path == preferred)
        })
        .or_else(|| profiles.iter().position(|p| !p.configured))
        .or_else(|| (!profiles.is_empty()).then_some(0));
    Catalog {
        profiles,
        default,
        missing_default,
    }
}

#[cfg(unix)]
fn shells_file() -> String {
    use std::io::Read;
    let mut text = String::new();
    let path = Path::new("/etc/shells");
    if path.is_file()
        && let Ok(file) = fs::File::open(path)
        && file.take(65537).read_to_string(&mut text).is_ok()
        && text.len() <= 65536
    {
        return text;
    }
    String::new()
}

#[cfg(unix)]
fn unix(shells: &str, preferred: &Path, search: &mut Search<'_>) -> Vec<Profile> {
    let mut profiles = Vec::<Profile>::new();
    let listed = shells.lines().filter_map(|line| {
        let path = line.split('#').next()?.trim();
        (!path.is_empty()).then(|| Path::new(path))
    });
    for path in listed
        .take(MAX_PROFILES - 1)
        .chain(std::iter::once(preferred))
    {
        if !executable(path) || profiles.iter().any(|p| p.path == path) {
            continue;
        }
        let Some(base) = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| valid_name(s))
        else {
            continue;
        };
        let mut name = base.to_owned();
        let mut suffix = 2;
        while profiles.iter().any(|p| p.name == name) {
            name = format!("{base} ({suffix})");
            suffix += 1;
        }
        profiles.push(profile(&name, path.to_owned()));
    }
    // PowerShell packages do not always register a login shell. Look in
    // absolute PATH entries only, retaining the existing default and names.
    for name in ["pwsh", "pwsh-preview"] {
        if profiles.len() < MAX_PROFILES
            && !profiles.iter().any(|p| p.name == name)
            && let Some(path) = search.resolve(name)
        {
            profiles.push(profile(name, path));
        }
    }
    profiles
}

#[cfg(windows)]
fn cmder(env: Environment<'_>, drive: &Path, cmd: &Path) -> Option<Profile> {
    let root = env("CMDER_ROOT")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| drive.join("cmder"));
    let init = root.join(r"vendor\bin\vscode_init.cmd");
    let script = init.to_str()?;
    // cmd /K interprets its argument as a command. The platform quotes
    // spaces, but quotes alone cannot prevent %...% or !...! expansion.
    if !absolute(&init)
        || init
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || script.contains(['&', '|', '<', '>', '^', '"', '%', '!', '(', ')', '?', '*'])
        || script.get(2..)?.contains(':')
        || !executable(cmd)
        || !init.is_file()
        || !absolute(&fs::canonicalize(&init).ok()?)
    {
        return None;
    }
    let mut p = profile("Cmder", cmd.to_owned());
    p.args.extend(["/K".into(), script.to_owned()]);
    Some(p)
}

#[cfg(windows)]
fn append_wsl(profiles: &mut Vec<Profile>, launcher: &Path, distributions: Vec<String>) {
    let mut valid = BTreeMap::new();
    for distro in distributions.into_iter().take(512) {
        if distro.len() > 128
            || distro.trim() != distro
            || !distro.starts_with(char::is_alphanumeric)
            || !distro
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
        {
            continue;
        }
        let key = distro.to_lowercase();
        if !key.starts_with("docker-desktop") {
            valid.entry(key).or_insert(distro);
        }
    }
    // Keep room in the catalog for workspace-defined profiles.
    for (key, distro) in valid.into_iter().take(128) {
        let mut p = profile(&format!("{distro} (WSL)"), launcher.to_owned());
        p.args = vec!["-d".into(), distro];
        let icon = if key.contains("ubuntu") {
            "terminal-ubuntu"
        } else if key.contains("debian") {
            "terminal-debian"
        } else {
            "terminal-linux"
        };
        p.icon = Some(icon.into());
        profiles.push(p);
    }
}

#[cfg(windows)]
fn windows(
    search: &mut Search<'_>,
    preferred: &Path,
    settings: &Map<String, Value>,
    distributions: impl FnOnce() -> Vec<String>,
) -> Vec<Profile> {
    let env = search.env;
    let folder = |key: &str| env(key).map(PathBuf::from).filter(|path| absolute(path));
    let system = folder("SystemRoot")
        .or_else(|| folder("windir"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let system32 = if env("PROCESSOR_ARCHITEW6432").is_some_and(|value| !value.is_empty())
        && system.join("Sysnative").is_dir()
    {
        system.join("Sysnative")
    } else {
        system.join("System32")
    };
    let drive = env("HOMEDRIVE")
        .or_else(|| env("SystemDrive"))
        .map(PathBuf::from)
        .map(|mut p| {
            if p.as_os_str().len() == 2 && p.to_string_lossy().ends_with(':') {
                p.push(r"\");
            }
            p
        })
        .filter(|p| absolute(p))
        .unwrap_or_else(|| system.ancestors().last().unwrap_or(&system).to_owned());
    let programs = folder("ProgramFiles").unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let roots = [
        Some(programs),
        folder("ProgramW6432"),
        folder("ProgramFiles(x86)"),
    ];
    let user = folder("USERPROFILE");
    let local = folder("LOCALAPPDATA");
    let mut profiles = Vec::new();

    // Keep the existing launcher when its PowerShell 7 is installed.
    // Prefer native Program Files over alternate-bitness installations.
    // Within each location choose the newest version, stable before preview.
    let mut choices = Vec::new();
    for (priority, root) in roots.iter().flatten().enumerate() {
        let Ok(entries) = fs::read_dir(root.join("PowerShell")) else {
            continue;
        };
        for dir in entries.take(128).flatten() {
            let name = dir.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let preview = name.strip_suffix("-preview");
            let version = preview.unwrap_or(name);
            if !version.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(version) = version.parse::<u32>() {
                choices.push((
                    preview.is_some(),
                    priority,
                    std::cmp::Reverse(version),
                    dir.path().join("pwsh.exe"),
                ));
            }
        }
    }
    choices.sort();
    let numbered = |preview: bool| {
        choices
            .iter()
            .find(|(pre, _, _, path)| *pre == preview && executable(path))
            .map(|(_, _, _, path)| path.clone())
    };
    let pwsh = (preferred
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("pwsh.exe"))
        && executable(preferred))
    .then(|| preferred.to_owned())
    .or_else(|| numbered(false))
    .or_else(|| {
        [
            local
                .as_ref()
                .map(|dir| dir.join(r"Microsoft\WindowsApps\pwsh.exe")),
            user.as_ref().map(|dir| dir.join(r".dotnet\tools\pwsh.exe")),
        ]
        .into_iter()
        .flatten()
        .find(|p| executable(p))
    })
    .or_else(|| numbered(true))
    .or_else(|| {
        user.as_ref()
            .map(|dir| dir.join(r"scoop\apps\pwsh\current\pwsh.exe"))
            .filter(|path| executable(path))
    })
    .or_else(|| search.resolve("pwsh.exe"))
    .or_else(|| search.resolve("pwsh-preview.exe"));
    if let Some(path) = pwsh {
        profiles.push(profile("PowerShell", path));
    }
    let legacy = system32.join(r"WindowsPowerShell\v1.0\powershell.exe");
    if executable(&legacy) {
        profiles.push(profile("Windows PowerShell", legacy));
    }

    let mut git = Vec::new();
    if let Some(exe) = search.resolve("git.exe")
        && let Some(bin) = exe.parent()
        && bin
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("cmd") || s.eq_ignore_ascii_case("bin"))
        && let Some(root) = bin.parent()
    {
        git.push(root.to_owned());
    }
    git.extend(roots.iter().flatten().map(|root| root.join("Git")));
    if let Some(local) = local {
        git.push(local.join(r"Programs\Git"));
    }
    if let Some(home) = user {
        git.push(home.join(r"scoop\apps\git\current"));
        git.push(home.join(r"scoop\apps\git-with-openssh\current"));
    }
    if let Some(path) = git
        .iter()
        .flat_map(|dir| [dir.join(r"bin\bash.exe"), dir.join(r"usr\bin\bash.exe")])
        .find(|p| executable(p))
    {
        let mut p = profile("Git Bash", path);
        p.args = vec!["--login".into(), "-i".into()];
        p.icon = Some("terminal-git-bash".into());
        profiles.push(p);
    }
    let cmd = system32.join("cmd.exe");
    if executable(&cmd) {
        profiles.push(profile("Command Prompt", cmd.clone()));
    }
    if let Some(path) = [
        drive.join(r"cygwin64\bin\bash.exe"),
        drive.join(r"cygwin\bin\bash.exe"),
    ]
    .into_iter()
    .find(|p| executable(p))
    {
        let mut p = profile("Cygwin", path);
        p.args.push("--login".into());
        profiles.push(p);
    }
    let msys = drive.join(r"msys64\usr\bin\bash.exe");
    if executable(&msys) {
        let mut p = profile("bash (MSYS2)", msys);
        p.args = vec!["--login".into(), "-i".into()];
        p.env.insert("CHERE_INVOKING".into(), Some("1".into()));
        p.icon = Some("terminal-bash".into());
        profiles.push(p);
    }
    if let Some(p) = cmder(env, &drive, &cmd) {
        profiles.push(p);
    }
    if settings
        .get("terminal.integrated.useWslProfiles")
        .and_then(Value::as_bool)
        != Some(false)
    {
        let launcher = system32.join("wsl.exe");
        if executable(&launcher) {
            append_wsl(&mut profiles, &launcher, distributions());
        }
    }
    profiles
}

#[cfg(test)]
#[path = "profiles_tests.rs"]
mod tests;
