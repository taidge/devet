//! The console output filter precedes Find. Repeated output keeps its original
//! row identity, and evaluation inputs and replies always stay together.
use super::ConsoleEntry;
use crate::dap::ConsoleKind;
use std::borrow::Cow;

pub fn source_label(entry: &ConsoleEntry) -> String {
    let Some(src) = &entry.source else {
        return String::new();
    };
    let path = src.path.to_string_lossy();
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .take(1024)
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}

#[derive(Default)]
struct Terms {
    include: Vec<String>,
    exclude: Vec<String>,
}

impl Terms {
    fn parse(value: &str) -> Self {
        let mut terms = Self::default();
        let (mut braces, mut brackets) = (0usize, 0usize);
        for part in value.split(|ch| {
            match ch {
                '{' => braces += 1,
                '[' => brackets += 1,
                '}' => braces = braces.saturating_sub(1),
                ']' => brackets = brackets.saturating_sub(1),
                ',' if braces == 0 && brackets == 0 => return true,
                _ => (),
            }
            false
        }) {
            let part = part.trim();
            if let Some(term) = part.strip_prefix('!') {
                terms.exclude.push(term.to_lowercase());
            } else if !part.is_empty() {
                terms
                    .include
                    .push(part.strip_prefix('\\').unwrap_or(part).to_lowercase());
            }
        }
        terms
    }

    fn keeps(&self, row: &ConsoleEntry) -> bool {
        if matches!(
            row.kind,
            ConsoleKind::Input | ConsoleKind::Result | ConsoleKind::Error
        ) {
            return true;
        }
        let mut text = row.text.clone();
        if row.source.is_some() {
            text.push(' ');
            text.push_str(&source_label(row));
        }
        let folded = text.to_lowercase();
        let matches = |pattern: &String| {
            if pattern.contains('*') {
                // Earlier occurrences leave the longest possible suffix for
                // following pieces. Avoid backtracking on repeated prefixes.
                let mut tail = folded.as_str();
                return pattern.split('*').all(|part| {
                    if let Some((_, after)) = tail.split_once(part) {
                        tail = after;
                        true
                    } else {
                        false
                    }
                });
            }
            folded.contains(pattern) || camel_match(&text, pattern)
        };
        !self.exclude.iter().any(matches)
            && (self.include.is_empty() || self.include.iter().any(matches))
    }
}

// Try a contiguous prefix of each word, jumping to a capital, digit or
// separator boundary for the rest. The reference uses at most 60 characters.
fn camel_match(text: &str, pattern: &str) -> bool {
    if pattern.len() < 2
        || pattern.len() > 60
        || !pattern.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return false;
    }
    let mut remaining = pattern.as_bytes();
    let mut boundary = true;
    let mut adjacent = false;
    for c in text.chars().take(60) {
        let anchor = boundary || c.is_uppercase() || c.is_ascii_digit();
        adjacent =
            (anchor || adjacent) && c.is_ascii() && c.to_ascii_lowercase() as u8 == remaining[0];
        if adjacent {
            remaining = &remaining[1..];
            if remaining.is_empty() {
                return true;
            }
        }
        boundary = !c.is_alphanumeric();
    }
    false
}

pub fn filter_entries<'a>(entries: &'a [ConsoleEntry], value: &str) -> Cow<'a, [ConsoleEntry]> {
    if value.trim().is_empty() {
        return Cow::Borrowed(entries);
    }
    let terms = Terms::parse(value);
    Cow::Owned(
        entries
            .iter()
            .filter(|entry| terms.keeps(entry))
            .cloned()
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::ConsoleSource;

    fn line(id: u64, text: &str) -> ConsoleEntry {
        ConsoleEntry {
            id,
            text: text.into(),
            count: 1,
            ..Default::default()
        }
    }
    fn ids(rows: &[ConsoleEntry], s: &str) -> Vec<u64> {
        filter_entries(rows, s).iter().map(|e| e.id).collect()
    }
    #[test]
    fn filter_handles_unicode_source_wildcards_exclusions_and_repl_entries() {
        let mut rows = vec![
            line(1, "runProbeJob"),
            line(2, "上海 3"),
            line(3, "上海   4 slow"),
            line(4, "request"),
            line(5, "subtotal"),
            line(6, "21"),
            line(7, "failure"),
        ];
        rows[3].source = Some(ConsoleSource {
            script: None,
            path: r"C:\dir\探针.rs".into(),
            line: 8,
            column: 2,
        });
        rows[3].count = u32::MAX;
        rows[4].kind = ConsoleKind::Input;
        rows[5].kind = ConsoleKind::Result;
        rows[6].kind = ConsoleKind::Error;
        assert_eq!(ids(&rows, "rPJ,上海, !SLOW"), [1, 2, 5, 6, 7]);
        assert_eq!(ids(&rows, "request*探针.RS"), [4, 5, 6, 7]);
        assert_eq!(ids(&rows, "!探针,!上海"), [1, 5, 6, 7]);
        assert_eq!(ids(&rows, "!*"), [5, 6, 7]);
        assert_eq!(ids(&rows, "dir"), [5, 6, 7]);
        assert!(matches!(filter_entries(&rows, " "), Cow::Borrowed(_)));
    }

    #[test]
    fn escaping_and_grouped_commas_are_literal() {
        let rows = [
            line(1, "!warn"),
            line(2, "warn"),
            line(3, "[1,2]"),
            line(4, "{1,2}"),
            line(5, "1"),
        ];
        assert_eq!(ids(&rows, r"\!warn, [1,2],{1,2}"), [1, 3, 4]);
        assert_eq!(ids(&rows, r" !warn, *1*2* "), [3, 4]);
    }
}
