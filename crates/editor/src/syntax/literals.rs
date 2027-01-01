//! Only the delimiter, counters and interpolation nesting survive a line.
//! A delimiter is ASCII, so scanning for it in UTF-8 bytes is boundary safe.
use super::{COMMENT, Context, STRING};
use std::sync::Arc;

const MAX_INTERPOLATIONS: usize = 64;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum Mode {
    #[default]
    Code,
    Block(u32),
    HtmlComment,
    Exact(Arc<str>),
    Quoted(Quote),
    Template,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Quote {
    byte: u8,
    width: usize,
    escaping: Escape,
    lines: Lines,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Escape {
    Backslash,
    Doubled,
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lines {
    Single,
    Spliced,
    Multiple,
}

impl Mode {
    pub(super) fn empty_line(&mut self) {
        if matches!(
            self,
            Self::Quoted(Quote {
                lines: Lines::Spliced,
                ..
            })
        ) {
            *self = Self::Code;
        }
    }

    pub(super) fn comment(&self) -> bool {
        matches!(self, Self::Block(_) | Self::HtmlComment)
    }

    pub(super) fn string(&self) -> bool {
        matches!(self, Self::Exact(_) | Self::Quoted(_) | Self::Template)
    }
}

fn rust_raw(s: &str) -> Option<(usize, Mode)> {
    let tail = s
        .strip_prefix("br")
        .or_else(|| s.strip_prefix("cr"))
        .or_else(|| s.strip_prefix('r'))?;
    let hashes = tail.len() - tail.trim_start_matches('#').len();
    if tail.as_bytes().get(hashes) != Some(&b'"') {
        return None;
    }
    let prefix = s.len() - tail.len() + hashes + 1;
    if hashes > 255 {
        // Don't reinterpret the quote on a malformed raw opener as an
        // ordinary multiline string, or capture an unbounded delimiter.
        let q = Quote {
            byte: b'"',
            width: 1,
            escaping: Escape::None,
            lines: Lines::Single,
        };
        return Some((prefix, Mode::Quoted(q)));
    }
    let end = format!("\"{}", &tail[..hashes]);
    Some((prefix, Mode::Exact(end.into())))
}

fn cpp_raw(s: &str) -> Option<(usize, Mode)> {
    let body = ["R\"", "u8R\"", "uR\"", "UR\"", "LR\""]
        .into_iter()
        .find_map(|p| s.strip_prefix(p))?;
    for (i, c) in body.bytes().take(17).enumerate() {
        if c == b'(' {
            let end = format!("){}\"", &body[..i]);
            return Some((s.len() - body.len() + i + 1, Mode::Exact(end.into())));
        }
        if !c.is_ascii_graphic() || matches!(c, b')' | b'\\') {
            break;
        }
    }
    None
}

fn sql_dollar(s: &str) -> Option<(usize, Mode)> {
    for (i, ch) in s[1..].bytes().take(64).enumerate() {
        if ch == b'$' {
            return Some((i + 2, Mode::Exact(s[..i + 2].into())));
        }
        if !(ch.is_ascii_alphabetic() || ch == b'_' || i > 0 && ch.is_ascii_digit()) {
            return None;
        }
    }
    None
}

pub(super) fn open(s: &str, lang: &str) -> Option<(usize, Mode)> {
    use Escape::{Backslash, Doubled};
    use Lines::{Multiple, Single, Spliced};
    let bytes = s.as_bytes();
    let quote = |start: usize, width, escaping, lines| {
        let byte = bytes[start];
        Some((
            start + width,
            Mode::Quoted(Quote {
                byte,
                width,
                escaping,
                lines,
            }),
        ))
    };
    let mut start = 0;
    let script = matches!(lang, "JavaScript" | "TypeScript" | "JSX" | "TSX");
    match lang {
        "Rust" => {
            if matches!(bytes[0], b'r' | b'b' | b'c')
                && let Some(raw) = rust_raw(s)
            {
                return Some(raw);
            }
            if s.starts_with("b\"") || s.starts_with("c\"") || s.starts_with("b'") {
                start = 1;
            }
        }
        "C++" if matches!(bytes[0], b'R' | b'u' | b'U' | b'L') => return cpp_raw(s),
        "Go" if bytes[0] == b'`' => return Some((1, Mode::Exact("`".into()))),
        "SQL" if bytes[0] == b'$' => return sql_dollar(s),
        "HTML" | "XML" if s.starts_with("<![CDATA[") => {
            return Some((9, Mode::Exact("]]>".into())));
        }
        "Python" => {
            start = s
                .bytes()
                .take(2)
                .take_while(|b| matches!(b.to_ascii_lowercase(), b'b' | b'r' | b'u' | b'f' | b't'))
                .count();
        }
        "C#" => {
            if s.starts_with("@\"") {
                return quote(1, 1, Doubled, Multiple);
            }
            if s.starts_with("$@\"") || s.starts_with("@$\"") {
                return quote(2, 1, Doubled, Multiple);
            }
            start = s.bytes().take(16).take_while(|&b| b == b'$').count();
        }
        _ if script && bytes[0] == b'`' => return Some((1, Mode::Template)),
        _ => (),
    }
    let byte = *bytes.get(start)?;
    if !matches!(byte, b'\'' | b'"' | b'`') {
        return None;
    }
    if lang == "SQL" {
        return quote(start, 1, Doubled, Multiple);
    }
    if lang == "Shell" {
        return quote(
            start,
            1,
            if byte == b'\'' {
                Escape::None
            } else {
                Backslash
            },
            Multiple,
        );
    }
    if lang == "TOML" && byte == b'\'' {
        return if s.starts_with("'''") {
            quote(0, 3, Escape::None, Multiple)
        } else {
            quote(0, 1, Escape::None, Single)
        };
    }
    if (matches!(lang, "Python" | "TOML") && byte != b'`'
        || matches!(lang, "Java" | "C#") && byte == b'"')
        && bytes.get(start + 1) == Some(&byte)
        && bytes.get(start + 2) == Some(&byte)
    {
        if lang == "C#" {
            let width = bytes[start..].iter().take_while(|&&b| b == byte).count();
            return quote(start, width, Escape::None, Multiple);
        }
        return quote(start, 3, Backslash, Multiple);
    }
    let lines = if lang == "Rust" && byte == b'"' {
        Multiple
    } else if script || matches!(lang, "Python" | "C" | "C++" | "CSS") {
        Spliced
    } else {
        Single
    };
    quote(start, 1, Backslash, lines)
}

impl Context {
    pub(super) fn resume(&mut self, s: &str, prefix: usize, lang: &str) -> (usize, &'static str) {
        let body = &s[prefix..];
        let bytes = body.as_bytes();
        let mut i = 0;
        match std::mem::take(&mut self.mode) {
            Mode::Code => unreachable!("resume only open tokens"),
            Mode::Block(mut depth) => {
                let nested = matches!(lang, "Rust" | "SQL");
                while i + 1 < bytes.len() {
                    match (bytes[i], bytes[i + 1]) {
                        (b'*', b'/') => {
                            depth -= 1;
                            i += 2;
                            if depth == 0 {
                                return (prefix + i, COMMENT);
                            }
                        }
                        (b'/', b'*') if nested => {
                            depth = depth.saturating_add(1);
                            i += 2;
                        }
                        _ => i += 1,
                    }
                }
                self.mode = Mode::Block(depth);
                (s.len(), COMMENT)
            }
            Mode::HtmlComment => {
                if let Some(i) = body.find("-->") {
                    return (prefix + i + 3, COMMENT);
                }
                self.mode = Mode::HtmlComment;
                (s.len(), COMMENT)
            }
            Mode::Exact(end) => {
                if let Some(i) = body.find(end.as_ref()) {
                    return (prefix + i + end.len(), STRING);
                }
                self.mode = Mode::Exact(end);
                (s.len(), STRING)
            }
            Mode::Template => {
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b'`' => return (prefix + i + 1, STRING),
                        b'$' if bytes.get(i + 1) == Some(&b'{')
                            && self.expressions.len() < MAX_INTERPOLATIONS =>
                        {
                            // Stop before '{'. Both braces and the code they
                            // enclose must be available to the bracket index.
                            self.expressions.push(0);
                            return (prefix + i + 1, STRING);
                        }
                        _ => i += 1,
                    }
                }
                self.mode = Mode::Template;
                (s.len(), STRING)
            }
            Mode::Quoted(q) => {
                while i < bytes.len() {
                    if bytes[i] == b'\\' && q.escaping == Escape::Backslash {
                        i += 2;
                    } else if bytes[i] != q.byte {
                        i += 1;
                    } else if q.escaping == Escape::Doubled && bytes.get(i + 1) == Some(&q.byte) {
                        i += 2;
                    } else if q.width == 1 {
                        return (prefix + i + 1, STRING);
                    } else {
                        let run = bytes[i..].iter().take_while(|&&b| b == q.byte).count();
                        if run >= q.width {
                            // TOML allows one or two literal quotes immediately
                            // before the closing triple delimiter.
                            let consumed = if lang == "TOML" { run.min(5) } else { q.width };
                            return (prefix + i + consumed, STRING);
                        }
                        i += run;
                    }
                }
                if q.lines == Lines::Multiple || q.lines == Lines::Spliced && i > bytes.len() {
                    self.mode = Mode::Quoted(q);
                }
                (s.len(), STRING)
            }
        }
    }
}
