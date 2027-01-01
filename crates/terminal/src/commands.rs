//! Editor-to-terminal commands.
use crate::Terminal;
use std::path::Path;

/// Encode an absolute file name as one command, never as shell source.
/// Do not silently strip characters and risk executing a different file.
pub fn prepare_path(shell: &str, path: &Path) -> Result<String, String> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err("Running a file requires an absolute file path".into());
    }
    let file = path
        .to_str()
        .ok_or("Cannot send a non-Unicode file path to the terminal")?;
    if file.chars().any(|c| c.is_control() || matches!(c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )) {
        return Err("Cannot run a file whose path contains control characters".into());
    }
    let shell = shell.to_ascii_lowercase();
    let shell = shell.strip_suffix(".exe").unwrap_or(&shell);
    match shell {
        "pwsh" | "powershell" => Ok(powershell(file)),
        "cmd" => {
            // Quotes protect spaces, parentheses, ampersands and carets.
            // Variable expansion, including delayed expansion, can still
            // occur inside quotes at the interactive prompt.
            if file.encode_utf16().count() + 2 > 8191 {
                return Err("The file path exceeds Command Prompt's command length limit".into());
            }
            if file.contains(['"', '%', '!', '|', '>', '<']) {
                return Err("This file path cannot be quoted safely for Command Prompt".into());
            }
            Ok(format!("\"{file}\""))
        }
        "sh" | "bash" | "zsh" | "ksh" | "dash" | "ash" | "mksh" | "fish" => {
            // Git Bash and MSYS use forward slashes even for drive paths.
            #[cfg(windows)]
            let file = file.replace('\\', "/");
            let escaped = if shell == "fish" {
                file.replace('\\', "\\\\").replace('\'', "\\'")
            } else {
                file.replace('\'', "'\\''")
            };
            Ok(format!("'{escaped}'"))
        }
        _ => Err("No file quoting rule is available for this shell".into()),
    }
}

fn powershell(file: &str) -> String {
    // PowerShell treats typographic quotation marks as syntax. Keep them
    // outside string tokens without changing which Unicode character is used.
    let smart = |c: char| matches!(c, '\u{2018}'..='\u{201f}');
    let expression = file.contains(smart);
    let mut result = String::from(if expression { "& ('" } else { "& '" });
    for c in file.chars() {
        if smart(c) {
            result.push_str("' + [char]");
            result.push_str(&(c as u32).to_string());
            result.push_str(" + '");
        } else if c == '\'' {
            result.push_str("''");
        } else {
            result.push(c);
        }
    }
    result.push_str(if expression { "')" } else { "'" });
    result
}

/// Decode the three escapes supported by Send Sequence. Each hex escape is
/// a Unicode character in U+0000..U+00FF, not a raw byte in the UTF-8 stream.
pub fn unescape_sequence(raw: &str) -> String {
    let mut result = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((prefix, tail)) = rest.split_once('\\') {
        result.push_str(prefix);
        rest = tail;
        if let Some(tail) = rest.strip_prefix('n') {
            result.push('\n');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix('r') {
            result.push('\r');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix('x')
            && let Some(pair) = tail.get(..2)
            && pair.bytes().all(|b| b.is_ascii_hexdigit())
            && let Ok(byte) = u8::from_str_radix(pair, 16)
        {
            result.push(char::from(byte));
            rest = &tail[2..];
        } else {
            result.push('\\');
        }
    }
    result.push_str(rest);
    result
}

impl Terminal {
    /// Send the complete editor command and its execution key as one write.
    /// Only selections use paste markers. File commands are typed directly.
    pub fn run_text(&self, text: &str, bracket: bool) -> Result<(), String> {
        self.0.submit_text(text, bracket)
    }
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
