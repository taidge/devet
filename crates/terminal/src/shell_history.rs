//! Explicit, read-only snapshots of shell-owned history files.
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Debug)]
pub struct FileHistory {
    pub path: PathBuf,
    pub text: String,
    /// Newest first. Multiline commands remain a single record.
    pub commands: Vec<String>,
}

pub const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_COMMANDS: usize = 1000;
use glitty_core::activity::{COMMAND_BYTES, valid_command_chars};
fn control(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' |
        '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

type Parser = fn(&str, &mut Commands);

fn parser(shell: &str) -> Option<Parser> {
    match shell {
        "bash" => Some(bash),
        "zsh" => Some(zsh),
        "pwsh" => Some(pwsh),
        "fish" => Some(fish),
        "python" => Some(python),
        _ => None,
    }
}

pub fn supports(shell: &str) -> bool {
    parser(shell).is_some()
}

/// Check a proposed selection before starting a reader. This does not
/// expand variables, resolve links or even probe the containing directory.
pub fn validate_path(shell: &str, path: &Path) -> io::Result<()> {
    checked_parser(shell, path).map(|_| ())
}

fn checked_parser(shell: &str, path: &Path) -> io::Result<Parser> {
    let parse = parser(shell).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "Unsupported shell history format",
        )
    })?;
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose an absolute path to a shell history file",
        ));
    }
    let valid = path
        .to_str()
        .is_some_and(|s| !s.ends_with('/') && !s.ends_with("/.") && !s.chars().any(control));
    #[cfg(windows)]
    let valid = valid && windows_file(path);
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid shell history file path",
        ));
    }
    Ok(parse)
}

#[cfg(windows)]
fn windows_file(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {}
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            // Ordinary redirected profiles are supported. SMB named
            // pipes and mailslots are IPC endpoints, not file shares.
            if [server, share].iter().any(|part| {
                part.to_str().is_none_or(|s| {
                    s.is_empty()
                        || matches!(s, "." | "..")
                        || s.contains([':', '?', '*', '"', '<', '>', '|', '/', '\\'])
                })
            }) || ["pipe", "mailslot", "IPC$"]
                .iter()
                .any(|s| share.eq_ignore_ascii_case(s))
            {
                return false;
            }
        }
        _ => return false,
    }
    if path
        .to_str()
        .is_none_or(|s| s.ends_with('\\') || s.ends_with(r"\."))
    {
        return false;
    }
    components.all(|part| {
        let Component::Normal(name) = part else {
            return true;
        };
        let Some(name) = name.to_str() else {
            return false;
        };
        if name.contains([':', '?', '*', '"', '<', '>', '|', '/', '\\'])
            || name.ends_with(['.', ' '])
        {
            return false;
        }
        // Win32 also recognizes devices with a suffix, e.g. CON.txt.
        let base = name
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        !matches!(
            base.as_str(),
            "AUX" | "CON" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
        ) && !base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
    })
}

/// Resolve a location without touching the filesystem or consulting any
/// environment other than the one supplied by the caller.
pub fn default_path(
    shell: &str,
    home: &Path,
    env: impl Fn(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let data_home = || {
        env("XDG_DATA_HOME")
            .filter(|dir| dir.is_absolute())
            .or_else(|| home.is_absolute().then(|| home.join(".local/share")))
    };
    let path = match shell {
        "bash" => home.join(".bash_history"),
        "zsh" => home.join(".zsh_history"),
        "python" => home.join(".python_history"),
        "fish" => data_home()?.join("fish/fish_history"),
        "pwsh" if cfg!(windows) => {
            env("APPDATA")?.join(r"Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt")
        }
        "pwsh" => data_home()?.join("powershell/PSReadLine/ConsoleHost_history.txt"),
        _ => return None,
    };
    path.is_absolute().then_some(path)
}

/// Read only the file explicitly selected for this invocation. Do not fall
/// back to a different account, shell or path when it cannot be read.
pub fn read(shell: &str, path: &Path) -> io::Result<FileHistory> {
    let parse = checked_parser(shell, path)?;
    check_file(&fs::symlink_metadata(path)?)?;
    let (file, size) = open_file(path)?;
    let mut bytes = Vec::with_capacity(size + 1);
    file.take(size as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() != size {
        return Err(invalid(
            "Shell history changed while reading. Reload the file.",
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| invalid("Shell history must be UTF-8"))?;
    let mut commands = Commands::default();
    parse(
        text.strip_prefix('\u{feff}').unwrap_or(&text),
        &mut commands,
    );
    Ok(FileHistory {
        path: path.to_owned(),
        text,
        commands: commands
            .recent
            .into_values()
            .rev()
            .map(|s| s.to_string())
            .collect(),
    })
}

fn check_file(meta: &fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("Shell history cannot be a reparse point"));
        }
    }
    if !meta.is_file() {
        return Err(invalid("Shell history must be a regular file"));
    }
    if meta.len() > MAX_BYTES as u64 {
        return Err(invalid("Shell history exceeds 4 MiB"));
    }
    Ok(())
}

// The entry may have changed after the preliminary metadata check. Apply
// no-follow at open time and validate the same handle that supplies bytes.
fn open_file(path: &Path) -> io::Result<(fs::File, usize)> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A replacement FIFO must not wait for another process to write.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, GetFileType};
        // SAFETY: the borrowed handle stays open for this call.
        if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
            return Err(invalid("Shell history must be a disk file"));
        }
    }
    let meta = file.metadata()?;
    check_file(&meta)?;
    Ok((file, meta.len() as usize))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Both the unfinished record and the distinct records kept while parsing
/// are bounded. A file full of tiny repeated lines needs no per-line index.
#[derive(Default)]
struct Commands {
    pending: String,
    rejected: bool,
    order: usize,
    seen: HashMap<Rc<str>, usize>,
    recent: BTreeMap<usize, Rc<str>>,
}

impl Commands {
    fn line(&mut self, line: &str, continued: bool) {
        // A rejected line invalidates its entire logical command. Never
        // turn the tail of an oversized or unsafe entry into its own pick.
        if !self.rejected {
            self.rejected = self.pending.len() + line.len() + usize::from(continued)
                > COMMAND_BYTES
                || !valid_command_chars(line);
            if !self.rejected {
                self.pending.push_str(line);
                if continued {
                    self.pending.push('\n');
                }
            }
        }
        if continued {
            return;
        }
        if !self.rejected && !self.pending.trim().is_empty() {
            self.order += 1;
            let command = if let Some(previous) = self.seen.get_mut(self.pending.as_str()) {
                let prior = std::mem::replace(previous, self.order);
                self.recent.remove(&prior).unwrap()
            } else {
                if self.recent.len() == MAX_COMMANDS
                    && let Some((_, oldest)) = self.recent.pop_first()
                {
                    self.seen.remove(&oldest);
                }
                let text = Rc::<str>::from(self.pending.as_str());
                self.seen.insert(text.clone(), self.order);
                text
            };
            self.recent.insert(self.order, command);
        }
        self.pending.clear();
        self.rejected = false;
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn bash(text: &str, commands: &mut Commands) {
    let timestamp = |s: &str| s.strip_prefix('#').is_some_and(digits);
    let mut lines = text.lines().peekable();
    let mut stamped = false;
    let mut quote = None;
    while let Some(line) = lines.next() {
        if quote.is_none() && timestamp(line) {
            stamped = true;
            continue;
        }
        if stamped {
            // With HISTTIMEFORMAT, timestamps delimit whole (possibly
            // multiline) entries, including lines outside quoted strings.
            let more = lines.peek().is_some_and(|next| !timestamp(next));
            commands.line(line, more);
            continue;
        }
        let mut escaped = false;
        let mut word_start = true;
        for ch in line.chars() {
            if escaped {
                escaped = false;
            } else if ch == '\\' && quote != Some('\'') {
                escaped = true;
            } else if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                if ch == '#' && word_start {
                    break;
                }
                if matches!(ch, '\'' | '"') {
                    quote = Some(ch);
                }
            }
            word_start = ch.is_whitespace();
        }
        // Unlike PSReadLine's record delimiter, a Bash backslash is
        // command syntax. Preserve it together with the embedded newline.
        commands.line(line, quote.is_some() || escaped);
    }
}

fn zsh_header(line: &str) -> Option<&str> {
    let (start, rest) = line
        .strip_prefix(':')?
        .strip_prefix([' ', '\t'])?
        .split_once(':')?;
    let (elapsed, command) = rest.split_once(';')?;
    (digits(start) && digits(elapsed)).then_some(command)
}

fn zsh(text: &str, commands: &mut Commands) {
    let mut lines = text.lines().peekable();
    let mut extended = false;
    while let Some(line) = lines.next() {
        let body = if let Some(body) = zsh_header(line) {
            extended = true;
            body
        } else {
            line
        };
        let next_header = lines.peek().is_some_and(|next| zsh_header(next).is_some());
        let continued = extended && lines.peek().is_some() && !next_header;
        if let Some(prefix) = body.strip_suffix('\\')
            && !next_header
        {
            commands.line(prefix, true);
        } else {
            commands.line(body, continued);
        }
    }
}

fn pwsh(text: &str, commands: &mut Commands) {
    for line in text.lines() {
        // Only the trailing run participates. Inline backticks can occur
        // independently in PowerShell string literals.
        let ticks = line.bytes().rev().take_while(|b| *b == b'`').count();
        if ticks % 2 == 1 {
            commands.line(&line[..line.len() - 1], true);
        } else {
            commands.line(line, false);
        }
    }
}

fn fish(text: &str, commands: &mut Commands) {
    for line in text.lines() {
        let Some(field) = line.strip_prefix("- cmd:") else {
            continue;
        };
        let raw = field.strip_prefix(' ').unwrap_or(field);
        if raw.len() > COMMAND_BYTES * 2 {
            continue;
        }
        let mut chars = raw.chars().peekable();
        let mut command = String::with_capacity(raw.len());
        while let Some(ch) = chars.next() {
            match (ch, chars.peek()) {
                ('\\', Some('n')) => {
                    chars.next();
                    command.push('\n');
                }
                ('\\', Some('\\')) => {
                    chars.next();
                    command.push('\\');
                }
                _ => command.push(ch),
            }
        }
        commands.line(&command, false);
    }
}

fn python(text: &str, commands: &mut Commands) {
    for line in text.lines() {
        commands.line(line, false);
    }
}

#[cfg(test)]
#[path = "shell_history_tests.rs"]
mod tests;
