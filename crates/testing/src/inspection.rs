//! Pure, on-demand interpretation of one captured test message.
use crate::messages::Message;
use std::path::PathBuf;

#[cfg(test)]
mod tests;

// The logger keeps 2 MiB of text and up to 4096 line separators per run.
const MAX_TEXT: usize = 2 * 1024 * 1024 + 4096;
const MAX_LINES: usize = 8192;
const MAX_FRAMES: usize = 512;
const MAX_LABEL: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub label: String,
    pub location: Option<(PathBuf, usize, usize)>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assertion {
    pub left: String,
    pub right: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspection {
    pub text: String,
    pub assertion: Option<Assertion>,
    pub frames: Vec<Frame>,
}

/// Some Rust builds emit a test symbol but no source line for that symbol.
/// Expose the separately reported panic location only for the exact test
/// function in its own source file. Never infer locations for helpers,
/// wrappers, closures, or other targets from a suffix match.
pub fn inspect_test(message: &Message, case: &crate::Case) -> Inspection {
    let mut data = inspect(message);
    let Some(at) = message.location.as_ref().filter(|p| p.0 == case.path) else {
        return data;
    };
    let name = case
        .target
        .split_once(':')
        .map_or(case.package.as_str(), |(_, target)| target);
    let function = format!("{}::{}", name.replace('-', "_"), case.name);
    if let Some(frame) = data.frames.iter_mut().find(|f| f.label == function)
        && frame.location.is_none()
    {
        frame.label.push_str(" · Panic location");
        frame.location = Some(at.clone());
    }
    data
}

pub fn inspect(message: &Message) -> Inspection {
    let (text, unsafe_rows) = clean(&message.text);
    let mut assertion = None;
    let mut frames = Vec::new();
    if message.error {
        let lines: Vec<_> = text.lines().take(MAX_LINES).collect();
        let end = lines
            .iter()
            .position(|s| s.trim() == "stack backtrace:")
            .unwrap_or(lines.len());
        assertion = comparison(&lines[..end]);
        if end < lines.len() && !unsafe_rows[end] {
            frames = backtrace(&lines, &unsafe_rows, end + 1);
        }
    }
    Inspection {
        text,
        assertion,
        frames,
    }
}

fn unsafe_char(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

// Never feed these bytes to a terminal. Skip string commands through BEL
// (OSC only) or ST, including unterminated payloads at the retained boundary.
// A location spliced together by deleting a non-color control is not trusted.
fn clean(raw: &str) -> (String, Vec<bool>) {
    let mut text = String::with_capacity(raw.len().min(MAX_TEXT));
    let mut unsafe_rows = vec![false];
    let mut chars = raw[..raw.floor_char_boundary(MAX_TEXT)].chars().peekable();
    while let Some(ch) = chars.next() {
        let control = match ch {
            '\n' => {
                text.push(ch);
                if unsafe_rows.len() < MAX_LINES {
                    unsafe_rows.push(false);
                }
                continue;
            }
            '\r' if chars.peek() == Some(&'\n') => continue,
            '\x1b' => match chars.next_if(|c| ('@'..='_').contains(c)) {
                Some(c) => c,
                None => {
                    while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
                    chars.next_if(|c| ('0'..='~').contains(c));
                    *unsafe_rows.last_mut().unwrap() = true;
                    continue;
                }
            },
            '\u{90}'..='\u{9f}' => (ch as u8 - 0x40) as char,
            '\t' => {
                text.push(ch);
                continue;
            }
            c if unsafe_char(c) => {
                *unsafe_rows.last_mut().unwrap() = true;
                continue;
            }
            _ => {
                text.push(ch);
                continue;
            }
        };
        match control {
            '[' => {
                while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
                if chars.next_if(|c| ('@'..='~').contains(c)) == Some('m') {
                    continue;
                }
            }
            ']' | 'P' | 'X' | '^' | '_' => {
                while let Some(c) = chars.next() {
                    if c == '\u{9c}'
                        || (control == ']' && c == '\x07')
                        || (c == '\x1b' && chars.next_if_eq(&'\\').is_some())
                    {
                        break;
                    }
                }
            }
            _ => {}
        }
        *unsafe_rows.last_mut().unwrap() = true;
    }
    (text, unsafe_rows)
}

fn positive(s: &str) -> Option<usize> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = s.parse::<u32>().ok()?;
    (n > 0 && n <= i32::MAX as u32).then_some(n as usize)
}

// Parse from the right so Windows drive letters don't shift the coordinates.
// Only describe local paths here. The host checks workspace and source versions.
fn location(input: &str) -> Option<(PathBuf, usize, usize)> {
    let (prefix, tail) = input.rsplit_once(':')?;
    let last = positive(tail)?;
    let (path, row, column) = match prefix.rsplit_once(':') {
        Some((path, n)) if n.bytes().all(|b| b.is_ascii_digit()) => (path, positive(n)?, last),
        _ => (prefix, last, 1),
    };
    let drive = |s: &str| {
        matches!(
            s.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        )
    };
    let path = path
        .strip_prefix(r"\\?\")
        .filter(|s| drive(s))
        .unwrap_or(path);
    let local = if drive(path) { &path[2..] } else { path };
    if path.is_empty()
        || path.len() > 16 * 1024
        || path.trim() != path
        || local.starts_with(r"\\")
        || local.starts_with("//")
        || local.starts_with("/\\")
        || local.starts_with("\\/")
        || local.ends_with(['/', '\\'])
        || local.contains([':', '*', '?', '<', '>', '"', '|'])
        || local.chars().any(unsafe_char)
        || local.split(['/', '\\']).any(|part| {
            if part.is_empty() || part == "." {
                return false;
            }
            if part.ends_with(['.', ' ']) {
                return true;
            }
            let stem = part.split('.').next().unwrap_or_default().trim_end();
            if stem.len() > 4 {
                return false;
            }
            let stem = stem.to_ascii_uppercase();
            matches!(stem.as_str(), "CON" | "AUX" | "PRN" | "NUL")
                || matches!(
                    stem.as_bytes(),
                    [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
                )
        })
        || local.rsplit(['/', '\\']).next() == Some(".")
    {
        return None;
    }
    Some((PathBuf::from(path), row, column))
}

fn numbered(line: &str) -> Option<&str> {
    let (n, rest) = line.split_once(':')?;
    if n.is_empty()
        || n.len() > 9
        || !n.bytes().all(|b| b.is_ascii_digit())
        || !rest.starts_with([' ', '\t'])
    {
        return None;
    }
    let rest = rest.trim_start();
    if let Some((addr, symbol)) = rest.split_once(" - ")
        && let Some(hex) = addr.strip_prefix("0x")
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && !symbol.trim().is_empty()
    {
        return Some(symbol.trim());
    }
    (!rest.is_empty()).then_some(rest)
}

fn backtrace(lines: &[&str], unsafe_rows: &[bool], start: usize) -> Vec<Frame> {
    let mut frames: Vec<Frame> = Vec::new();
    let mut awaiting_location = false;
    for (i, raw) in lines.iter().enumerate().skip(start) {
        let line = raw.trim();
        if frames.is_empty() && line.is_empty() {
            continue;
        }
        if let Some(path) = line.strip_prefix("at ") {
            if awaiting_location
                && !unsafe_rows[i]
                && let Some(frame) = frames.last_mut()
            {
                frame.location = location(path.trim());
            }
            awaiting_location = false;
            continue;
        }
        if frames.len() == MAX_FRAMES || line.is_empty() || line.starts_with("note:") {
            break;
        }
        let symbol = if let Some(symbol) = numbered(line) {
            symbol
        } else if !frames.is_empty()
            && raw.len() - raw.trim_start().len() >= 4
            && (line.contains("::") || line.starts_with('<') || !line.contains(char::is_whitespace))
            && lines
                .get(i + 1)
                .is_some_and(|s| s.trim_start().starts_with("at "))
        {
            // Full Rust traces list inlined symbols below the address with
            // their own source rows, without repeating the frame number.
            line
        } else {
            break;
        };
        let (label, at) = match symbol.rsplit_once(" at ") {
            Some((label, path)) if !unsafe_rows[i] && !label.is_empty() => (label, location(path)),
            _ => (symbol, None),
        };
        awaiting_location = !unsafe_rows[i] && at.is_none();
        let label = if label.len() > MAX_LABEL {
            format!(
                "{}…",
                &label[..label.floor_char_boundary(MAX_LABEL - '…'.len_utf8())]
            )
        } else {
            label.to_string()
        };
        frames.push(Frame {
            label,
            location: at,
        });
    }
    frames
}

fn comparison(lines: &[&str]) -> Option<Assertion> {
    const PREFIX: &str = "assertion `left == right` failed";
    let marker = lines.iter().position(|line| {
        let line = line.trim();
        let line = if line.starts_with("thread ") && line.contains(" panicked at ") {
            line.split_once(": assertion ")
                .map_or(line, |(head, _)| &line[head.len() + 2..])
        } else {
            line
        };
        line.strip_prefix(PREFIX)
            .is_some_and(|s| s.is_empty() || s.starts_with(':'))
    })?;
    // Consume exactly one adjacent pair from this assertion, never hunt
    // forward for a matching "right:" across output from another assertion.
    let (left, next) = value(lines, marker + 1, "left:")?;
    let (right, next) = value(lines, next, "right:")?;
    if lines.get(next).is_some_and(|s| {
        s.trim_start().starts_with("left:") || s.trim_start().starts_with("right:")
    }) {
        return None;
    }
    if let (Some(left), Some(right)) = (decoded(&left), decoded(&right)) {
        return Some(Assertion { left, right });
    }
    Some(Assertion { left, right })
}

const VALUE_BYTES: usize = 64 * 1024;

fn value(lines: &[&str], start: usize, prefix: &str) -> Option<(String, usize)> {
    let first = lines.get(start)?.trim_start().strip_prefix(prefix)?;
    if !first.is_empty() && !first.starts_with([' ', '\t']) {
        return None;
    }
    let mut result = String::new();
    let mut expected = Vec::new();
    let mut quote = None;
    let mut slash = false;
    let mut i = start;
    loop {
        let line = if i == start {
            first.trim_start()
        } else {
            *lines.get(i)?
        };
        let trimmed = line.trim_start();
        if i != start
            && (trimmed.starts_with("thread ")
                || trimmed.starts_with("assertion ")
                || (expected.is_empty()
                    && quote.is_none()
                    && (trimmed.starts_with("note:")
                        || trimmed.starts_with("left:")
                        || trimmed.starts_with("right:")
                        || numbered(trimmed).is_some())))
        {
            return None;
        }
        if result.len() + line.len() + usize::from(!result.is_empty()) > VALUE_BYTES {
            return None;
        }
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(line);
        i += 1;
        if result.is_empty() && i == start + 1 {
            continue;
        }

        // Keep nested Debug values and multi-line literals intact without
        // recursively parsing arbitrary Rust expressions.
        for ch in line.chars() {
            if let Some(delimiter) = quote {
                if slash {
                    slash = false;
                } else if ch == '\\' {
                    slash = true;
                } else if ch == delimiter {
                    quote = None;
                }
                continue;
            }
            match ch {
                '\'' | '"' => quote = Some(ch),
                '[' => expected.push(']'),
                '{' => expected.push('}'),
                '(' => expected.push(')'),
                ']' | '}' | ')' if expected.pop() != Some(ch) => return None,
                _ => {}
            }
        }
        slash = false;
        if quote.is_none() && expected.is_empty() {
            let indented = lines.get(i).is_some_and(|s| {
                let t = s.trim_start();
                (s.starts_with("    ") || s.starts_with('\t'))
                    && !t.is_empty()
                    && !t.starts_with("right:")
                    && !t.starts_with("left:")
                    && !t.starts_with("at ")
                    && !t.starts_with("note:")
                    && !t.starts_with("thread ")
                    && !t.starts_with("assertion ")
                    && numbered(t).is_none()
            });
            if !indented {
                break;
            }
        }
    }
    (!result.trim().is_empty()).then_some((result, i))
}

fn decoded(text: &str) -> Option<String> {
    let literal = text.trim();
    // Accept one unambiguous Rust string, not an expression or a string
    // followed by user-provided comments. Avoid passing token trees to syn.
    if let Some(rest) = literal.strip_prefix('"') {
        let mut escaped = false;
        for (i, ch) in rest.char_indices() {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                if i + 1 != rest.len() {
                    return None;
                }
                break;
            }
        }
    } else {
        let (hashes, rest) = literal.strip_prefix('r')?.split_once('"')?;
        if hashes.len() > 255 || !hashes.bytes().all(|b| b == b'#') {
            return None;
        }
        let end = format!("\"{hashes}");
        if rest.find(&end)? + end.len() != rest.len() {
            return None;
        }
    }
    let value = syn::parse_str::<syn::LitStr>(literal).ok()?.value();
    // Never reintroduce terminal commands, NUL or bidi controls via escapes.
    // Keep the original spelling on both sides in that case.
    if value
        .chars()
        .any(|ch| !matches!(ch, '\n' | '\t') && unsafe_char(ch))
        || value.bytes().filter(|&b| b == b'\n').count() >= 16_384
    {
        return None;
    }
    Some(value)
}
