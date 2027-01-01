//! Source-side debug decorations. Names and paths come from code tokens, never
//! from evaluating arbitrary selections or fragments of the enclosing syntax.
use crate::brackets::{block_comment, raw_cpp, raw_rust, rust_lifetime, through};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

const MAX_NAMES: usize = 100;
const MAX_LINE: usize = 500;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ROWS: usize = 4096;
const MAX_LABEL: usize = 256;
const MAX_VALUE: usize = 96;
const MAX_EXPRESSION: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    pub target: u64,
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inline {
    pub line: usize,
    pub text: String,
    /// UTF-8 byte start in text and the adapter-independent variable token.
    pub targets: Vec<(usize, u64)>,
}

fn initial(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}
fn part(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

// Reuse the bracket scanner's literal and nested-comment rules. The cursor
// always advances across a complete token, including on lines not decorated.
fn words<'a>(text: &'a str, language: &str) -> impl Iterator<Item = Range<usize>> + 'a {
    let rust = language == "Rust";
    let cpp = language == "C++";
    let csharp = language == "C#";
    let python = language == "Python";
    let sql = language == "SQL";
    let hash = matches!(
        language,
        "Python" | "Shell" | "TOML" | "YAML" | "Ruby" | "PowerShell"
    );
    let markup = matches!(language, "XML" | "HTML" | "Markdown");
    let slash = !hash && !markup && !sql && language != "CSS";
    let triple = matches!(language, "Python" | "TOML" | "Java" | "C#" | "Markdown");
    let literal = matches!(language, "Shell" | "TOML" | "YAML" | "SQL");
    let go = language == "Go";
    let multiline = rust || literal || markup;
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < text.len() {
            let rest = &text[i..];
            let s = rest.as_bytes();
            let c = s[0];
            if (hash && c == b'#')
                || (sql && s.starts_with(b"--"))
                || (slash && s.starts_with(b"//"))
            {
                i += rest.find('\n').unwrap_or(s.len());
            } else if !hash && !markup && s.starts_with(b"/*") {
                i += 2 + block_comment(&s[2..], rust || sql);
            } else if markup && s.starts_with(b"<!--") {
                i += 4 + through(&s[4..], b"-->", false, true);
            } else if rust
                && c == b'r'
                && let Some(len) = raw_rust(s)
            {
                i += len;
            } else if rust
                && matches!(c, b'b' | b'c')
                && s.get(1) == Some(&b'r')
                && let Some(len) = raw_rust(&s[1..])
            {
                i += 1 + len;
            } else if cpp
                && c == b'R'
                && let Some(len) = raw_cpp(s)
            {
                i += len;
            } else if rust && c == b'\'' && rust_lifetime(&rest[1..]) {
                i += 1 + rest[1..].find(|c| !part(c)).unwrap_or(rest.len() - 1);
            } else if csharp && s.starts_with(b"@\"") {
                i += 2 + through(&s[2..], b"\"", false, true);
            } else if matches!(c, b'\'' | b'"' | b'\x60') {
                let n = if triple && s.starts_with(&[c; 3]) {
                    3
                } else {
                    1
                };
                let escape = !(literal && c == b'\'' || go && c == b'\x60');
                let spans = n == 3 || c == b'\x60' || (multiline && !(rust && c == b'\''));
                i += n + through(&s[n..], &s[..n], escape, spans);
            } else {
                let ch = rest.chars().next()?;
                let start = i;
                i += ch.len_utf8();
                if !part(ch) {
                    continue;
                }
                i += text[i..].find(|c| !part(c)).unwrap_or(text.len() - i);
                // Never extract an identifier suffix from a numeric literal.
                if !initial(ch) {
                    continue;
                }
                if matches!(text.as_bytes().get(i).copied(), Some(b'\'' | b'"'))
                    && (rust && matches!(&text[start..i], "b" | "c")
                        || python
                            && i - start <= 2
                            && text[start..i].bytes().all(|b| b"rfubRFUB".contains(&b)))
                {
                    continue;
                }
                return Some(start..i);
            }
        }
        None
    })
}

fn value_label(value: &str, limit: usize) -> String {
    let mut chars = value.chars();
    let mut label: String = chars
        .by_ref()
        .take(limit)
        .map(|ch| {
            if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                ch
            }
        })
        .collect();
    if chars.next().is_some() {
        label.pop();
        label.push('…');
    }
    label
}

/// The caller supplies the current scope through the paused line. Keep each
/// local once per line, in first-appearance order. Later bindings shadow
/// earlier bindings with the same name.
pub fn values(source: &str, language: &str, first_line: usize, locals: &[Local]) -> Vec<Inline> {
    if source.len() > MAX_BYTES || locals.is_empty() {
        return vec![];
    }
    let mut names = HashMap::new();
    for local in locals {
        let mut chars = local.name.chars();
        if local.name.len() <= MAX_EXPRESSION
            && chars.next().is_some_and(initial)
            && chars.all(part)
        {
            names.insert(local.name.as_str(), local);
            if names.len() == MAX_NAMES {
                break;
            }
        }
    }
    if names.is_empty() {
        return vec![];
    }
    let mut tokens = words(source, language).peekable();
    let mut rows = vec![];
    let mut seen = HashSet::new();
    let mut end = 0;
    for (offset, line) in source.split_inclusive('\n').enumerate() {
        end += line.len();
        let line = line.trim_end_matches(['\r', '\n']);
        let short =
            line.len() <= MAX_LINE || line.encode_utf16().take(MAX_LINE + 1).count() <= MAX_LINE;
        seen.clear();
        let mut text = String::new();
        let mut targets = Vec::new();
        let mut left = MAX_LABEL;
        while let Some(span) = tokens.next_if(|span| span.start < end) {
            if !short || left == 0 {
                continue;
            }
            let name = &source[span];
            let Some(local) = names.get(name) else {
                continue;
            };
            if !seen.insert(name) {
                continue;
            }
            let prefix = if text.is_empty() { "" } else { ", " };
            let cost = prefix.len() + name.chars().count() + 3;
            if cost >= left {
                continue;
            }
            let value = value_label(&local.value, (left - cost).min(MAX_VALUE));
            text.push_str(prefix);
            targets.push((text.len(), local.target));
            text.push_str(name);
            text.push_str(" = ");
            text.push_str(&value);
            left -= cost + value.chars().count();
        }
        if !targets.is_empty() {
            let Some(line) = first_line.max(1).checked_add(offset) else {
                break;
            };
            rows.push(Inline {
                line,
                text,
                targets,
            });
            if rows.len() == MAX_ROWS {
                break;
            }
        }
        if tokens.peek().is_none() {
            break;
        }
    }
    rows
}

/// Only a bare identifier or a contiguous chain ending at the hovered word.
/// Never guess lexical state partway through a large comment or string: cap
/// the prefix to inspect and decline hovers beyond it.
pub fn expression(text: &str, language: &str, byte: usize) -> Option<Range<usize>> {
    if byte >= MAX_BYTES || !text.get(byte..)?.chars().next().is_some_and(part) {
        return None;
    }
    let limit = text.floor_char_boundary(byte + MAX_LINE * 4 + 1);
    let src = &text[..limit];
    let mut path: Range<usize> = 0..0;
    for token in words(src, language) {
        if token.start > byte {
            break;
        }
        let start =
            if path.end > 0 && path.end + 1 == token.start && src.as_bytes()[path.end] == b'.' {
                path.start
            } else {
                token.start
            };
        path = start..token.end;
        if !token.contains(&byte) {
            continue;
        }
        let before = src[..start].trim_end();
        let after = src[path.end..].trim_start();
        if path.len() > MAX_EXPRESSION
            || (limit < text.len() && after.is_empty())
            || before.ends_with(['.', '$', '@', '#'])
            || before.ends_with("->")
            || before.ends_with("::")
            || after.starts_with(['(', '['])
            || after.starts_with("::<")
            || after.starts_with("!(")
        {
            return None;
        }
        return Some(path);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(target: u64, name: &str, value: &str) -> Local {
        Local {
            target,
            name: name.into(),
            value: value.into(),
        }
    }
    fn hover<'a>(text: &'a str, language: &str, needle: &str) -> Option<&'a str> {
        expression(text, language, text.find(needle).unwrap()).map(|range| &text[range])
    }

    #[test]
    fn inline_rows_follow_source_order_and_shadowed_names_have_the_correct_handle() {
        let locals = [
            local(1, "subtotal", "old"),
            local(2, "税率", "3"),
            local(3, "subtotal", "21"),
        ];
        let source = "let subtotal2 = 0; // subtotal\r\n税率 + subtotal + 税率;\r\nsubtotal";
        assert_eq!(
            values(source, "Rust", 40, &locals),
            [
                Inline {
                    line: 41,
                    text: "税率 = 3, subtotal = 21".into(),
                    targets: vec![(0, 2), (12, 3)]
                },
                Inline {
                    line: 42,
                    text: "subtotal = 21".into(),
                    targets: vec![(0, 3)]
                }
            ]
        );
    }

    #[test]
    fn strings_nested_comments_and_lifetimes_are_not_locals() {
        let source = r###"fn read<'a>(p: &'a str) {
  /* x /* x */ still x
     x */ let msg = br##"x " x
    x"##;
  let c = 'x'; let s = "quote \" x"; // x
  x
}"###;
        let rows = values(
            source,
            "Rust",
            1,
            &[local(1, "x", "ok"), local(2, "a", "3")],
        );
        assert_eq!(
            rows,
            [Inline {
                line: 6,
                text: "x = ok".into(),
                targets: vec![(0, 1)]
            }]
        );
        for token in ["'a", "x /*", "still", "x\"##", "quote"] {
            assert_eq!(hover(source, "Rust", token), None);
        }
        assert!(expression(source, "Rust", source.find("'a").unwrap() + 1).is_none());
    }

    #[test]
    fn language_specific_comments_templates_and_multiline_strings() {
        for (lang, source) in [
            ("Python", "r'''x\nx''' # x\nx // 2"),
            ("JavaScript", "\x60x\nx\x60; // x\nx"),
            ("C++", "R\"tag(x\nx)tag\"; /* x */\nx"),
            ("SQL", "-- x\n'x' /* x */\nx"),
            ("HTML", "<!-- x\nx -->\nx"),
        ] {
            let rows = values(source, lang, 8, &[local(1, "x", "7")]);
            assert_eq!(
                rows,
                [Inline {
                    line: 10,
                    text: "x = 7".into(),
                    targets: vec![(0, 1)]
                }],
                "{lang}"
            );
            assert_eq!(hover(source, lang, "x"), None, "{lang}");
        }
    }

    #[test]
    fn line_limit_counts_utf16_without_losing_multiline_state() {
        let source = format!(
            "{} x\n{} x\n{}/*\nx\n*/ x",
            "😀".repeat(249),
            "😀".repeat(250),
            " ".repeat(501)
        );
        let rows = values(&source, "Rust", 1, &[local(1, "x", "1")]);
        assert_eq!(rows.iter().map(|r| r.line).collect::<Vec<_>>(), [1, 5]);
    }

    #[test]
    fn labels_are_single_line_bounded_and_limit_distinct_variables() {
        let long = format!("value\tone\r\ntwo\u{2028}{}", "🍐".repeat(256));
        let vars: Vec<_> = (0..102)
            .map(|i| local(i + 1, &format!("var{i}"), &long))
            .collect();
        let rows = values("var100\nvar99 var5 var6 var8\nvar101", "Rust", 1, &vars);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]
                .targets
                .iter()
                .map(|&(_, id)| id)
                .collect::<Vec<_>>(),
            [100, 6, 7]
        );
        assert!(rows[0].text.starts_with("var99 = value one"));
        assert!(rows[0].text.ends_with('…'));
        assert!(!rows[0].text.contains(['\r', '\n', '\t', '\u{2028}']));
        assert!(rows[0].text.chars().count() <= MAX_LABEL);
    }

    #[test]
    fn hover_stops_at_the_member_under_the_pointer() {
        let source = "let result = 订单._item2.价格 + other;";
        assert_eq!(hover(source, "Rust", "单"), Some("订单"));
        assert_eq!(hover(source, "Rust", "2."), Some("订单._item2"));
        assert_eq!(hover(source, "Rust", "格"), Some("订单._item2.价格"));
        assert_eq!(hover(source, "Rust", "."), None);
        assert_eq!(hover(source, "Rust", "other"), Some("other"));
        assert_eq!(
            expression(source, "Rust", source.find('订').unwrap() + 1),
            None
        );
        assert_eq!(expression(source, "Rust", usize::MAX), None);
    }

    #[test]
    fn hover_rejects_invocations_indices_and_non_identifier_suffixes() {
        for (source, part) in [
            ("obj.execute (data)", "execute"),
            ("make().field", "field"),
            ("items [key]", "items"),
            ("items[0].field", "field"),
            ("foo?.member", "member"),
            ("3bad", "bad"),
            ("n..m", "m"),
            ("thing::run", "run"),
            ("ptr->field", "field"),
            ("emit!(x)", "emit"),
            ("name::<Type>()", "name"),
            ("x = \"quoted\"", "quoted"),
        ] {
            assert_eq!(hover(source, "Rust", part), None, "{source}");
        }
        assert_eq!(expression(&"x".repeat(MAX_EXPRESSION + 1), "Rust", 0), None);
        let source = format!("/*{}x", " ".repeat(MAX_BYTES));
        assert_eq!(expression(&source, "Rust", source.len() - 1), None);
    }
}
