//! TextMate-style regular expression substitutions. Patterns are compiled
//! with Rust's bounded regex engine; snippets never execute external commands.
use super::{LIMIT, push};
use regex::{Captures, Regex, RegexBuilder};

#[derive(Clone)]
pub(super) struct Transform {
    pattern: Regex,
    replacement: String,
    global: bool,
}

fn part(input: &mut &str, format: bool) -> Result<String, String> {
    let mut result = String::new();
    let mut depth = 0usize;
    while let Some(ch) = super::parse::pop(input) {
        match ch {
            '\\' => {
                let next =
                    super::parse::pop(input).ok_or("Unfinished escape in snippet transform")?;
                if next != '/' {
                    result.push(ch);
                }
                result.push(next);
            }
            '/' if depth == 0 => return Ok(result),
            '{' if format => {
                depth += 1;
                result.push(ch);
            }
            '}' if depth > 0 => {
                depth -= 1;
                result.push(ch);
            }
            _ => result.push(ch),
        }
    }
    Err("Unterminated snippet transform".into())
}

impl Transform {
    pub(super) fn parse(input: &mut &str) -> Result<Self, String> {
        let pattern = part(input, false)?;
        let replacement = part(input, true)?;
        let (flags, tail) = (*input)
            .split_once('}')
            .ok_or("Missing transform flags terminator")?;
        if !flags
            .chars()
            .all(|c| matches!(c, 'g' | 'i' | 'm' | 's' | 'u'))
        {
            return Err("Unsupported snippet transform flag".into());
        }
        *input = tail;
        let pattern = RegexBuilder::new(&pattern)
            .size_limit(512 * 1024)
            .case_insensitive(flags.contains('i'))
            .multi_line(flags.contains('m'))
            .dot_matches_new_line(flags.contains('s'))
            .build()
            .map_err(|e| format!("Invalid snippet transform: {e}"))?;
        Ok(Self {
            pattern,
            replacement,
            global: flags.contains('g'),
        })
    }

    pub(super) fn apply(&self, value: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut offset = 0;
        let mut budget = LIMIT;
        for captures in self.pattern.captures_iter(value) {
            let m = captures.get(0).unwrap();
            push(&mut out, &value[offset..m.start()])?;
            budget = budget
                .checked_sub(self.replacement.len() + 1)
                .ok_or("Too many snippet substitutions")?;
            format_value(&mut out, &self.replacement, &captures, 0)?;
            offset = m.end();
            if !self.global {
                break;
            }
        }
        push(&mut out, &value[offset..])?;
        Ok(out)
    }
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn change_case(value: &str, op: &str) -> Result<String, String> {
    Ok(match op {
        "upcase" => value.to_uppercase(),
        "downcase" => value.to_lowercase(),
        "capitalize" => capitalize(value),
        "camelcase" | "pascalcase" => {
            let mut out = String::new();
            for word in value
                .split(|c: char| !c.is_alphanumeric())
                .filter(|s| !s.is_empty())
            {
                if op == "camelcase" && out.is_empty() {
                    let mut chars = word.chars();
                    out.extend(chars.next().unwrap().to_lowercase());
                    out.push_str(chars.as_str());
                } else {
                    out.push_str(&capitalize(word));
                }
            }
            out
        }
        _ => return Err(format!("Unsupported snippet case operation: {op}")),
    })
}

fn split_part(input: &str, delimiter: char) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    let mut escape = false;
    for (i, c) in input.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if c == delimiter && depth == 0 {
            return Some((&input[..i], &input[i + c.len_utf8()..]));
        }
        match c {
            '\\' => escape = true,
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

fn format_value(
    out: &mut String,
    mut input: &str,
    captures: &Captures<'_>,
    depth: usize,
) -> Result<(), String> {
    if depth >= super::DEPTH {
        return Err("Snippet transform nested too deeply".into());
    }
    while let Some(c) = super::parse::pop(&mut input) {
        if c == '\\' {
            out.push(super::parse::pop(&mut input).unwrap_or(c));
        } else if c != '$' {
            out.push(c);
        } else {
            let (index, op) = if let Some(rest) = input.strip_prefix('{') {
                let (part, tail) =
                    split_part(rest, '}').ok_or("Unterminated snippet replacement")?;
                input = tail;
                part.split_once(':')
                    .map_or((part, None), |(n, op)| (n, Some(op)))
            } else {
                let count = input.bytes().take_while(u8::is_ascii_digit).count();
                let (number, tail) = input.split_at(count);
                input = tail;
                (number, None)
            };
            let index = index
                .parse::<usize>()
                .map_err(|_| "Expected numbered capture in snippet replacement")?;
            let value = captures.get(index).map_or("", |m| m.as_str());
            if let Some(op) = op {
                if let Some(case) = op.strip_prefix('/') {
                    push(out, &change_case(value, case)?)?;
                } else {
                    let (yes, no) = if let Some(yes) = op.strip_prefix('+') {
                        (yes, "")
                    } else if let Some(branch) = op.strip_prefix('?') {
                        split_part(branch, ':').ok_or("Missing else branch in snippet transform")?
                    } else {
                        ("", op.strip_prefix('-').unwrap_or(op))
                    };
                    format_value(
                        out,
                        if value.is_empty() { no } else { yes },
                        captures,
                        depth + 1,
                    )?;
                }
            } else {
                push(out, value)?;
            }
        }
        if out.len() > LIMIT {
            return Err("Snippet expansion too large".into());
        }
    }
    Ok(())
}
