//! Local completion providers. The worker lists names only. It never runs
//! a command from PATH, loads a shell profile, or expands an expression.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{collections::HashSet, fs, ops::Range, sync::Mutex};

const MAX_ITEMS: usize = 256;
const MAX_NAMES: usize = 16_384;

#[cfg(test)]
#[path = "terminal_suggest_source_tests.rs"]
mod tests;

#[derive(Debug, PartialEq)]
pub(super) struct Word {
    range: Range<usize>,
    pub(super) prefix: String,
    pub(super) command: bool,
    quoted: bool,
}

fn delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, '|' | ';' | '&' | '(' | ')' | '<' | '>')
}

/// Parse just the word under the cursor. Keep byte positions in the original
/// input, including surrounding quotes, when replacing the entire word.
pub(super) fn word(p: &Prompt, shell: &str) -> Word {
    let mut start = 0;
    let mut end = p.text.len();
    let mut command = true;
    let mut prefix = String::new();
    let mut quote = None;
    let mut escape = false;
    let mut quoted = false;
    let mut chars = p.text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if escape {
            escape = false;
        } else if quote.is_none() && delimiter(c) {
            if i >= p.cursor {
                end = i;
                break;
            }
            if i > start {
                command = false;
            }
            if matches!(c, '|' | ';' | '&' | '(') {
                command = true;
            }
            start = i + c.len_utf8();
            prefix.clear();
            quoted = false;
            continue;
        } else if quote == Some(c) {
            if shell == "pwsh" && c == '\'' && chars.peek().is_some_and(|(_, next)| *next == c) {
                chars.next();
            } else {
                quote = None;
                continue;
            }
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
            quoted = true;
            continue;
        } else if quote != Some('\'') && c == if shell == "pwsh" { '\u{60}' } else { '\\' } {
            escape = true;
            continue;
        }
        if i < p.cursor {
            prefix.push(c);
        }
    }
    Word {
        range: start..end,
        prefix,
        command,
        quoted,
    }
}

fn literal(text: &str, shell: &str, quoted: bool) -> String {
    if !quoted
        && text.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(c, '/' | '-' | '.' | '_' | ':' | '+')
                || (shell == "pwsh" && c == '\\')
        })
    {
        return text.into();
    }
    let escaped = match shell {
        "pwsh" => text.replace('\'', "''"),
        "fish" => text.replace('\\', "\\\\").replace('\'', "\\'"),
        _ => text.replace('\'', "'\\''"),
    };
    format!("'{escaped}'")
}

fn local(path: &Path) -> bool {
    let name = path.as_os_str().to_string_lossy();
    path.is_absolute()
        && !name.starts_with(r"\\")
        && !name.starts_with("//")
        && name.len() <= 4096
        && !name.chars().any(char::is_control)
}

fn usable(name: &str) -> bool {
    !name.is_empty() && name.len() <= 1024 && !name.chars().any(char::is_control)
}

fn builtins(shell: &str) -> &'static str {
    match shell {
        "pwsh" => {
            "Get-Content Get-ChildItem Get-Command Get-Location Get-Date Get-Process Get-Help Get-Item Get-Member Get-Module Get-Alias Get-History Get-Service Get-Variable Get-FileHash Get-Host Get-Clipboard Get-Unique Get-ComputerInfo Set-Location Set-Content Add-Content Set-Variable Set-Clipboard Write-Output Write-Host Write-Error Write-Warning Where-Object ForEach-Object Select-Object Sort-Object Measure-Object Group-Object Compare-Object Select-String Format-Table Format-List ConvertTo-Json ConvertFrom-Json Import-Module New-Item New-Object Copy-Item Move-Item Remove-Item Rename-Item Test-Path Resolve-Path Split-Path Join-Path Start-Process Start-Sleep Stop-Process Push-Location Pop-Location Clear-Host cd dir ls pwd cat echo help cls"
        }
        "bash" | "zsh" | "sh" | "ksh" | "fish" => {
            "alias bg break cd command continue echo eval exec exit export false fg help history jobs kill printf pwd read return set source test time true type umask unalias unset wait"
        }
        _ => "",
    }
}

#[derive(Default)]
struct Programs {
    refreshed: Option<Instant>,
    names: Vec<(String, String)>,
}

fn executable(entry: &fs::DirEntry, name: &str) -> bool {
    #[cfg(windows)]
    {
        name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "exe"
                    | "bat"
                    | "cmd"
                    | "com"
                    | "ps1"
                    | "py"
                    | "sh"
                    | "rb"
                    | "jar"
                    | "pl"
                    | "vbs"
                    | "msi"
            )
        }) && entry
            .file_type()
            .is_ok_and(|f| f.is_file() || f.is_symlink())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = name;
        fs::metadata(entry.path()).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (entry, name);
        false
    }
}

impl Programs {
    fn refresh(&mut self, current: impl Fn() -> bool) {
        if self
            .refreshed
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        let mut seen = HashSet::new();
        let mut names = Vec::new();
        let mut inspected = 0;
        let path = std::env::var_os("PATH").unwrap_or_default();
        'dirs: for dir in std::env::split_paths(&path).filter(|p| local(p)).take(128) {
            if !current() {
                return;
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let location = dir.to_string_lossy();
            if !usable(&location) {
                continue;
            }
            for entry in entries.flatten() {
                inspected += 1;
                if inspected > 65_536 || names.len() >= MAX_NAMES {
                    break 'dirs;
                }
                if inspected % 64 == 0 && !current() {
                    return;
                }
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if !usable(&name) || !executable(&entry, &name) {
                    continue;
                }
                if seen.insert(if cfg!(windows) {
                    name.to_lowercase()
                } else {
                    name.clone()
                }) {
                    names.push((name, location.to_string()));
                }
            }
        }
        self.names = names;
        self.refreshed = Some(Instant::now());
    }
}

pub(super) struct Job {
    pub serial: u64,
    pub shell: String,
    pub directory: Option<PathBuf>,
    pub word: Word,
    pub prompt: Prompt,
    pub history: Vec<String>,
    pub explicit: bool,
    pub settings: Settings,
}

fn merge_prediction(
    candidates: &mut Vec<Candidate>,
    prompt: &Prompt,
    mut prediction: Candidate,
    order: Inline,
    query: &str,
) {
    // A recent command replaces the entire line, a file replaces a word
    // (possibly with its quotes), and the shell accepts its own suffix.
    // Compare the resulting input as well as the displayed label, but never
    // copy another provider's edit into the right-arrow completion.
    let mut completed = prompt.text.clone();
    completed.replace_range(prediction.replace.clone(), &prediction.insert);
    let mut sources = HashSet::new();
    candidates.retain(|other| {
        let duplicate = other.label == prediction.label.trim()
            || prompt
                .text
                .get(..other.replace.start)
                .and_then(|start| completed.strip_prefix(start))
                .and_then(|tail| tail.strip_suffix(prompt.text.get(other.replace.end..)?))
                .is_some_and(|text| text == other.insert);
        if duplicate && !other.detail.is_empty() && sources.insert(other.detail.clone()) {
            prediction.detail.push_str(" · ");
            prediction.detail.push_str(&other.detail);
        }
        !duplicate
    });
    let after_exact = if order == Inline::ExceptExact && !query.is_empty() {
        candidates
            .iter()
            .take_while(|item| item.label.to_lowercase() == query)
            .count()
    } else {
        0
    };
    candidates.insert(after_exact, prediction);
}

impl Job {
    fn files(&self, base: &str, query: &str, current: impl Fn() -> bool) -> Vec<Candidate> {
        let work = self.directory.as_deref();
        let path = Path::new(base);
        let path = if path.is_absolute() {
            path.to_owned()
        } else if base.starts_with("~/") || (self.shell == "pwsh" && base.starts_with("~\\")) {
            let Some(home) = std::env::home_dir() else {
                return vec![];
            };
            home.join(&base[2..])
        } else {
            let Some(work) = work else {
                return vec![];
            };
            work.join(path)
        };
        if !local(&path) {
            return vec![];
        }
        let Ok(entries) = fs::read_dir(&path) else {
            return vec![];
        };
        let mut result = vec![];
        let mut size = 0;
        for (i, entry) in entries.flatten().take(MAX_NAMES).enumerate() {
            if i % 64 == 0 && !current() {
                return vec![];
            }
            let Ok(label) = entry.file_name().into_string() else {
                continue;
            };
            if !usable(&label) || (label.starts_with('.') && !query.starts_with('.')) {
                continue;
            }
            let Ok(ty) = entry.file_type() else {
                continue;
            };
            let is_dir = ty.is_dir() || (ty.is_symlink() && entry.path().is_dir());
            if !is_dir && !ty.is_file() && !ty.is_symlink() {
                continue;
            }
            if self.word.command && base.is_empty() && !is_dir && !executable(&entry, &label) {
                continue;
            }
            let mut value = if self.word.command && base.is_empty() {
                format!(".{}{label}", std::path::MAIN_SEPARATOR)
            } else {
                format!("{base}{label}")
            };
            if is_dir {
                value.push(if base.ends_with('/') {
                    '/'
                } else {
                    std::path::MAIN_SEPARATOR
                });
            }
            let mut insert = literal(&value, &self.shell, self.word.quoted);
            if insert.starts_with('\'') && value.starts_with("~/") && self.shell != "pwsh" {
                insert = format!("~/{}", literal(&value[2..], &self.shell, true));
            }
            if self.word.command && !is_dir && self.shell == "pwsh" && insert.starts_with('\'') {
                insert.insert_str(0, "& ");
            }
            if insert.len() > 8192 {
                continue;
            }
            size += label.len() + path.as_os_str().len() + insert.len();
            if size > 4 * 1024 * 1024 {
                break;
            }
            result.push(Candidate {
                label,
                detail: path.to_string_lossy().into_owned(),
                kind: if is_dir { Kind::Folder } else { Kind::File },
                insert,
                replace: self.word.range.clone(),
            });
        }
        completion::rank(result, query, MAX_ITEMS)
    }

    fn collect(self, programs: &mut Programs, current: impl Fn() -> bool) -> Vec<Candidate> {
        if !current() {
            return vec![];
        }
        let w = &self.word;
        let split = w
            .prefix
            .rfind(|c| c == '/' || (self.shell == "pwsh" && c == '\\'))
            .map_or(0, |i| i + 1);
        let (base, query) = w.prefix.split_at(split);
        let mut candidates = Vec::new();
        if w.command && base.is_empty() && self.settings.commands {
            let mut commands = Vec::new();
            for name in builtins(&self.shell).split_whitespace() {
                commands.push(Candidate {
                    label: name.into(),
                    detail: format!("{} · built-in", self.shell),
                    kind: Kind::Command,
                    insert: name.into(),
                    replace: w.range.clone(),
                });
            }
            programs.refresh(&current);
            if !current() {
                return vec![];
            }
            for (label, dir) in &programs.names {
                let mut insert = literal(label, &self.shell, false);
                if self.shell == "pwsh" && insert.starts_with('\'') {
                    insert.insert_str(0, "& ");
                }
                commands.push(Candidate {
                    label: label.clone(),
                    detail: format!("PATH · {dir}"),
                    kind: Kind::Command,
                    insert,
                    replace: w.range.clone(),
                });
            }
            candidates = completion::rank(commands, query, MAX_ITEMS);
        }
        if self.settings.files && current() {
            candidates.extend(self.files(base, query, &current));
        }
        let prefix = &self.prompt.text[..self.prompt.cursor];
        if self.settings.history && self.prompt.cursor == self.prompt.text.len() && current() {
            let lower = prefix.to_lowercase();
            let history = self
                .history
                .into_iter()
                .filter(|s| s != prefix && s.to_lowercase().starts_with(&lower))
                .map(|s| Candidate {
                    label: s.clone(),
                    detail: "Recent command".into(),
                    kind: Kind::History,
                    insert: s,
                    replace: 0..prefix.len(),
                })
                .collect();
            candidates.extend(completion::rank(history, prefix, 40));
        }
        // Stable ordering across providers, retaining their own fuzzy ranking.
        let key = query.to_lowercase();
        candidates.sort_by_cached_key(|item| {
            let label = item.label.to_lowercase();
            let quality = if label == key {
                0
            } else if label.starts_with(&key) || item.kind == Kind::History {
                1
            } else {
                2
            };
            (
                quality,
                match item.kind {
                    Kind::History => 1,
                    Kind::Command => 0,
                    _ => 2,
                },
            )
        });
        if !current() {
            return vec![];
        }
        if self.settings.inline != Inline::Off
            && matches!(
                self.shell.to_ascii_lowercase().as_str(),
                "bash" | "zsh" | "fish" | "pwsh" | "gitbash" | "git-bash"
            )
            && let Some(prediction) = self.prompt.inline_item()
        {
            merge_prediction(
                &mut candidates,
                &self.prompt,
                prediction,
                self.settings.inline,
                &key,
            );
        }
        let mut seen = HashSet::new();
        candidates.retain(|i| seen.insert((i.replace.clone(), i.insert.clone())));
        candidates.truncate(MAX_ITEMS);
        candidates
    }
}

/// Keep at most one active scan and one replacement job. An editor event
/// never waits for a directory walk or starts one thread per keystroke.
pub(super) struct Worker {
    pending: Arc<Mutex<Option<Job>>>,
    current: Arc<AtomicU64>,
    wake: mpsc::SyncSender<()>,
}

impl Worker {
    pub fn spawn(bus: Bus) -> Result<Self, String> {
        let (wake, rx) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(None::<Job>));
        let current = Arc::new(AtomicU64::new(0));
        let jobs = pending.clone();
        let token = current.clone();
        thread::Builder::new()
            .name("devet-terminal-suggestions".into())
            .spawn(move || {
                let mut programs = Programs::default();
                while rx.recv().is_ok() {
                    let Some(job) = jobs.lock().unwrap().take() else {
                        continue;
                    };
                    let id = job.serial;
                    let active = || token.load(Ordering::Acquire) == id;
                    if !job.explicit {
                        thread::sleep(Duration::from_millis(55));
                    }
                    if !active() {
                        continue;
                    }
                    let items = job.collect(&mut programs, active);
                    if active() {
                        bus.post(Message::TermSuggestions(id, items));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            pending,
            current,
            wake,
        })
    }

    pub fn replace(&self, job: Option<Job>) {
        self.current
            .store(job.as_ref().map_or(0, |j| j.serial), Ordering::Release);
        let run = job.is_some();
        *self.pending.lock().unwrap() = job;
        if run {
            let _ = self.wake.try_send(());
        }
    }
}
