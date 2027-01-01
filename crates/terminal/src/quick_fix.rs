//! Suggestions derived from a completed command and its own terminal output.
use crate::{
    Buffer, Terminal,
    links::{self, View},
};
use glitty_core::command_context::CommandContext;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Fix {
    Command(String),
    Open(String),
    FreePort(u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickFix {
    pub source: &'static str,
    pub fix: Fix,
}

impl Terminal {
    /// None means the displayed primary screen has changed. An empty list
    /// means the command is unavailable or no rule applies.
    pub fn quick_fixes(&self, view: View, row: usize) -> Option<Vec<QuickFix>> {
        if view.alternate {
            return None;
        }
        // Regex initialization and matching must not stall the PTY reader.
        let result = self
            .0
            .command_context(view, row)
            .map(suggestions)
            .unwrap_or_default();
        self.matches_command_view(view).then_some(result)
    }
}

/// Run the same rules against a frozen terminal without a live PTY.
pub trait BufferQuickFix {
    fn quick_fixes(&self, row: usize) -> Vec<QuickFix>;
}

impl BufferQuickFix for Buffer {
    fn quick_fixes(&self, row: usize) -> Vec<QuickFix> {
        self.command_context(row)
            .map(suggestions)
            .unwrap_or_default()
    }
}

fn suggestions(input: CommandContext) -> Vec<QuickFix> {
    let mut fixes = Vec::new();
    let mut add = |source, fix| {
        if !fixes.iter().any(|other: &QuickFix| other.fix == fix) {
            fixes.push(QuickFix { source, fix });
        }
    };
    let trimmed = input.command.trim_start();
    let (program, args) = trimmed
        .split_once(char::is_whitespace)
        .unwrap_or((trimmed, ""));
    let args = args.trim_start();
    let git = matches!(program, "git" | "git.exe");
    let subcommand = args.split_whitespace().next();
    let push = git && subcommand == Some("push");
    let tail = &input.tail;
    if input.success {
        if git
            && tail
                .iter()
                .take(8)
                .any(|s| s.contains("and can be fast-forwarded"))
        {
            add("Git Fast Forward Pull", Fix::Command("git pull".into()));
        }
        // GitHub usually prints four trailer lines after the link, but
        // local hooks and different Git versions can emit fewer.
        if push
            && let Some(link) = tail
                .iter()
                .skip(4)
                .take(12)
                .chain(tail.iter().take(4))
                .find_map(|s| pull_request(s))
        {
            add("Git Create PR", Fix::Open(link));
        }
        return fixes;
    }
    if git
        && let Some(fixed) = tail
            .iter()
            .take(2)
            .find_map(|s| two_dashes(&input.command, s))
    {
        add("Git Two Dashes", Fix::Command(fixed));
    }
    if let Some(port) = tail.iter().find_map(|s| port_number(s)) {
        add("Free Port", Fix::FreePort(port));
    }
    if git
        && let Some(subcommand) = subcommand.filter(|word| git_word(word))
        && let Some(header) = tail.iter().take(10).position(|s| {
            s.contains("most similar command is") || s.contains("most similar commands are")
        })
    {
        let offset = input.command.len() - args.len();
        for line in tail[..header].iter().rev() {
            let word = line.trim();
            if word.is_empty() {
                continue;
            }
            if !git_word(word) {
                break;
            }
            if word != subcommand {
                let mut fixed = input.command.clone();
                fixed.replace_range(offset..offset + subcommand.len(), word);
                add("Git Similar", Fix::Command(fixed));
            }
        }
    }
    if push && let Some(branch) = tail.iter().take(8).find_map(|s| upstream_branch(s)) {
        add(
            "Git Push Set Upstream",
            Fix::Command(format!("git push --set-upstream origin {branch}")),
        );
    }
    fixes
}

fn git_word(word: &str) -> bool {
    word.len() <= 128
        && word.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && word
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn two_dashes(command: &str, line: &str) -> Option<String> {
    let (_, rest) = line.split_once("error: did you mean \x60--")?;
    let arg = rest.strip_suffix("\x60 (with two dashes)?")?;
    if !git_word(arg.split('=').next()?) {
        return None;
    }
    // Only add a dash to an existing whole option. No captured text from
    // the terminal is inserted into the original command.
    let (start, _) = command.match_indices('-').find(|&(start, _)| {
        command[..start].ends_with(char::is_whitespace)
            && command[start + 1..]
                .strip_prefix(arg)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
    })?;
    let mut result = command.to_owned();
    result.insert(start, '-');
    Some(result)
}

fn port_number(line: &str) -> Option<u16> {
    static PORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)(?:address already in use (?:0\.0\.0\.0|127\.0\.0\.1|localhost|::|\[::\]):|unable to bind \S*:|can't listen on port |listen EADDRINUSE \S*:)([0-9]{4,5})\b"
    ).unwrap()
    });
    PORT.captures(line)?[1]
        .parse::<u16>()
        .ok()
        .filter(|&port| port != 0)
}

fn upstream_branch(line: &str) -> Option<&str> {
    let branch = line
        .trim()
        .strip_prefix("git push --set-upstream origin ")?;
    // The output may be forged. Accept only a bare, shell-independent
    // branch argument, never an option, refspec or expansion.
    if branch.len() > 1024
        || branch == "HEAD"
        || branch.starts_with(['-', '+'])
        || branch.starts_with("refs/")
        || branch.contains("..")
        || branch.ends_with('.')
        || !branch
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '+'))
        || branch
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.') || part.ends_with(".lock"))
    {
        return None;
    }
    Some(branch)
}

fn pull_request(line: &str) -> Option<String> {
    let link = line.trim().strip_prefix("remote:")?.trim();
    let path = link.strip_prefix("https://github.com/")?;
    let mut parts = path.splitn(5, '/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    for part in [owner, repo] {
        if matches!(part, "" | "." | "..")
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        {
            return None;
        }
    }
    if parts.next()? != "pull" || parts.next()? != "new" || parts.next()?.is_empty() {
        return None;
    }
    let (_, links::Target::Web(url)) = links::parse(link, 0)? else {
        return None;
    };
    // Check the normalized path too, since URL parsers resolve encoded
    // dot segments before opening the link.
    let parsed = url::Url::parse(link).ok()?;
    let prefix = format!("/{owner}/{repo}/pull/new/");
    if url != link
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path().strip_prefix(&prefix)?.is_empty()
    {
        return None;
    }
    Some(url)
}

#[cfg(test)]
#[path = "quick_fix_tests.rs"]
mod tests;
