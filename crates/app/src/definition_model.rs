//! Definition links.
use super::*;
use crate::lsp::navigation::Range as LspRange;
use serde_json::Value;
use std::ops::Range;
use unicode_segmentation::GraphemeCursor;

const MAX_ORIGINS: usize = 8192;
const MAX_PREVIEW_LINES: usize = 8;
const MAX_PREVIEW_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug)]
pub(super) struct Source {
    pub path: PathBuf,
    // LSP coordinates of the entire definition, not just its identifier.
    range: LspRange,
}

#[derive(Clone, Debug)]
pub(super) struct Resolved {
    pub span: Range<usize>,
    pub count: usize,
    pub target: Option<Source>,
}

fn boundary(text: &str, byte: usize) -> bool {
    text.is_char_boundary(byte)
        && GraphemeCursor::new(byte, text.len(), true)
            .is_boundary(text, 0)
            .unwrap_or(false)
}

pub(super) fn word(text: &str, byte: usize, keyboard: bool) -> Option<Range<usize>> {
    if !boundary(text, byte) {
        return None;
    }
    let span = crate::viewport::occurrences::word(text, byte)?;
    // A pointer targets the occupied cell, while a caret can sit just after
    // the identifier, including at the end of a line.
    (keyboard || span.contains(&byte)).then_some(span)
}

// Convert only the requested UTF-16 offsets, in a single pass over the line.
// A long generated line with many providers must not be scanned once per link.
fn origin_span(text: &str, fallback: Range<usize>, origins: &[(bool, LspRange)]) -> Range<usize> {
    if origins.is_empty() {
        return fallback;
    }
    let prefix = &text[..fallback.start];
    let base = prefix.rfind(['\r', '\n']).map_or_else(
        || {
            if prefix.starts_with('\u{feff}') {
                '\u{feff}'.len_utf8()
            } else {
                0
            }
        },
        |i| i + 1,
    );
    let row = reference_model::lines(&text[..base]).count() - 1;
    let line = text[base..].split(['\r', '\n']).next().unwrap();
    let mut offsets = BTreeMap::new();
    for (_, range) in origins {
        if range.start.0 == row {
            offsets.insert(range.start.1, None);
            offsets.insert(range.end.1, None);
        }
    }
    let mut chars = line.chars();
    let (mut units, mut byte) = (0, 0);
    for (&column, offset) in &mut offsets {
        while units < column {
            let Some(ch) = chars.next() else {
                break;
            };
            units += ch.len_utf16();
            byte += ch.len_utf8();
        }
        if units == column && boundary(line, byte) {
            *offset = Some(base + byte);
        }
    }
    let mut span = fallback;
    for &(first, range) in origins {
        if range.start.0 != row {
            continue;
        }
        if let (Some(start), Some(end)) = (offsets[&range.start.1], offsets[&range.end.1]) {
            if first {
                span = start..end;
            } else {
                span.start = span.start.min(start);
                span.end = span.end.max(end);
            }
        }
    }
    span
}

pub(super) fn resolve(value: &Value, text: &str, word: Range<usize>) -> Option<Resolved> {
    if word.is_empty()
        || !boundary(text, word.start)
        || !boundary(text, word.end)
        || text.get(word.clone())?.contains(['\r', '\n'])
    {
        return None;
    }
    let rows = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    let mut origins = Vec::new();
    let mut count = 0;
    let mut target = None;
    for row in rows {
        let Some((path, selection)) = reference_model::location(row) else {
            continue;
        };
        count += 1;
        if count == 1 {
            let range = if row.get("targetUri").is_some() && !row["targetSelectionRange"].is_null()
            {
                row.get("targetRange")
                    .and_then(LspRange::parse)
                    .unwrap_or(selection)
            } else {
                selection
            };
            target = Some(Source { path, range });
        } else {
            target = None;
        }
        if origins.len() < MAX_ORIGINS
            && let Some(origin) = LspRange::parse(&row["originSelectionRange"])
            && origin.start.0 == origin.end.0
            && origin.start < origin.end
        {
            origins.push((count == 1, origin));
        }
    }
    (count != 0).then(|| Resolved {
        span: origin_span(text, word, &origins),
        count,
        target,
    })
}

// Match the editor's one-based first non-whitespace column. A blank line
// has no such column and prevents removal of a shared indentation prefix.
fn indent(line: &str) -> usize {
    line.chars()
        .position(|ch| !ch.is_whitespace())
        .map_or(0, |i| i + 1)
}

fn unindent(line: &str, count: usize) -> &str {
    let mut chars = line.chars();
    for _ in 0..count {
        if !chars.next().is_some_and(char::is_whitespace) {
            return line;
        }
    }
    chars.as_str()
}

fn column(line: &str, units: usize) -> Option<usize> {
    if units >= line.len() {
        return Some(line.len());
    }
    reference_model::byte(line, units + 1)
        .ok()
        .or_else(|| (units > line.encode_utf16().count()).then_some(line.len()))
}

/// Plain source for a read-only hover. For long ranges, include the first
/// following line at the declaration's indentation (e.g. a closing brace).
pub(super) fn preview(text: &str, source: &Source) -> Option<String> {
    let LspRange { start, end } = source.range;
    let lines: Vec<_> = reference_model::lines(text)
        .skip(start.0)
        .take(MAX_PREVIEW_LINES + 2)
        .collect();
    let first = *lines.first()?;
    let from = column(first, start.1)?;
    let length = end.0.checked_sub(start.0)?;
    let (last, units) = if length >= MAX_PREVIEW_LINES {
        let first_indent = indent(first);
        let stop = MAX_PREVIEW_LINES.min(lines.len() - 1);
        let mut next = 1;
        while next < stop && indent(lines[next]) != first_indent {
            next += 1;
        }
        (next + 1, 0)
    } else {
        (length, end.1)
    };
    let (last, to) = if let Some(line) = lines.get(last) {
        (last, column(line, units)?)
    } else {
        (lines.len() - 1, lines.last()?.len())
    };
    let strip = lines[..last.max(1)]
        .iter()
        .map(|line| indent(line))
        .min()?
        .saturating_sub(1);
    let mut value = String::new();
    for (i, line) in lines[..=last].iter().enumerate() {
        if value.len() == MAX_PREVIEW_BYTES {
            break;
        }
        let a = if i == 0 { from } else { 0 };
        let b = if i == last { to } else { line.len() };
        let mut part = unindent(line.get(a..b)?, strip);
        if value.is_empty() {
            part = part.trim_start();
        } else {
            value.push('\n');
        }
        let remaining = MAX_PREVIEW_BYTES.saturating_sub(value.len());
        if part.len() > remaining {
            value.push_str(&part[..part.floor_char_boundary(remaining)]);
            break;
        }
        value.push_str(part);
    }
    value.truncate(value.trim_end().len());
    Some(value)
}

#[cfg(test)]
#[path = "definition_model_tests.rs"]
mod tests;
