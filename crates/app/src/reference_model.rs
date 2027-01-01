//! Local LSP locations, one-based UTF-16 positions.
use super::*;
use crate::lsp::navigation::{Range as LspRange, local_path};
use serde_json::Value;
use std::{cmp::Reverse, collections::BTreeSet};

const MAX_ITEMS: usize = 8192;
const STALE: &str = "This source range is no longer available";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Target {
    pub at: Location,
    pub end: (usize, usize),
    pub group: usize,
}

#[derive(Clone, Debug)]
pub(super) struct Group {
    pub path: PathBuf,
    pub items: std::ops::Range<usize>,
}

#[derive(Debug)]
pub(super) struct Model {
    pub items: Vec<Target>,
    pub groups: Vec<Group>,
    pub first: usize,
    pub truncated: bool,
    // Count valid provider links before deduplication for compact queries.
    pub provided: usize,
}

pub(super) fn location(value: &Value) -> Option<(PathBuf, LspRange)> {
    let (uri, range) = if let Some(uri) = value.get("targetUri") {
        let selection = &value["targetSelectionRange"];
        let range = if selection.is_null() {
            LspRange::parse(&value["targetRange"])?
        } else {
            let selected = LspRange::parse(selection)?;
            if let Some(raw) = value.get("targetRange") {
                let enclosing = LspRange::parse(raw)?;
                if selected.start < enclosing.start || selected.end > enclosing.end {
                    return None;
                }
            }
            selected
        };
        (uri, range)
    } else {
        (&value["uri"], LspRange::parse(&value["range"])?)
    };
    Some((local_path(uri.as_str()?)?, range))
}

// Use the same spelling for sorting and prefix matching, including encoded
// drive letters and spaces. No file needs to exist until the preview is read.
fn uri(path: &Path) -> String {
    Url::from_file_path(path)
        .map(|url| url.to_string())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

pub(super) fn parse(value: &Value) -> Result<Model, String> {
    let rows = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    let mut files = BTreeMap::new();
    let mut chosen = None;
    let mut count = 0;
    let mut provided = 0;
    let mut truncated = false;
    for row in rows {
        let Some((path, range)) = location(row) else {
            continue;
        };
        provided += 1;
        let position = (range.start, range.end);
        if chosen.is_none() {
            chosen = Some((path.clone(), position));
        }
        let (_, ranges) = files
            .entry(uri(&path))
            .or_insert_with(|| (path, BTreeSet::new()));
        if count == MAX_ITEMS {
            if ranges.contains(&position) {
                continue;
            }
            truncated = true;
            break;
        }
        if ranges.insert(position) {
            count += 1;
        }
    }
    let (preferred, position) = chosen.ok_or("No local source locations found")?;
    let mut items = Vec::with_capacity(count);
    let mut groups = Vec::with_capacity(files.len());
    let mut first = 0;
    for (path, ranges) in files.into_values() {
        if ranges.is_empty() {
            continue;
        }
        let begin = items.len();
        for (start, end) in ranges {
            if path == preferred && (start, end) == position {
                first = items.len();
            }
            items.push(Target {
                at: Location {
                    path: path.clone(),
                    line: start.0 + 1,
                    column: start.1 + 1,
                },
                end: (end.0 + 1, end.1 + 1),
                group: groups.len(),
            });
        }
        groups.push(Group {
            path,
            items: begin..items.len(),
        });
    }
    Ok(Model {
        items,
        groups,
        first,
        truncated,
        provided,
    })
}

impl Model {
    // Editor positions at a range's end (including zero-width ranges)
    // are still considered inside for symbol navigation.
    pub(super) fn contains(&self, loc: &Location) -> bool {
        let pos = (loc.line, loc.column);
        self.groups
            .iter()
            .find(|g| g.path == loc.path)
            .is_some_and(|g| {
                let targets = &self.items[g.items.clone()];
                targets
                    .iter()
                    .take_while(|t| (t.at.line, t.at.column) <= pos)
                    .any(|t| pos <= t.end)
            })
    }

    /// Prefer the longest common URI prefix, then count each line as 100 columns.
    pub(super) fn nearest(&self, at: &Location) -> usize {
        let origin = uri(&at.path);
        self.groups
            .iter()
            .flat_map(|group| {
                let prefix = origin
                    .chars()
                    .zip(uri(&group.path).chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                group.items.clone().map(move |index| {
                    let target = &self.items[index].at;
                    let distance = target.line.abs_diff(at.line) as u128 * 100
                        + target.column.abs_diff(at.column) as u128;
                    (Reverse(prefix), distance, index)
                })
            })
            .min()
            .map_or(self.first, |(_, _, index)| index)
    }

    pub(super) fn cycle(&self, index: usize, back: bool) -> usize {
        if index >= self.items.len() {
            return self.first;
        }
        if back {
            index.checked_sub(1).unwrap_or(self.items.len() - 1)
        } else {
            (index + 1) % self.items.len()
        }
    }
}

// Keep a final empty line, and treat CRLF as a single break. In-memory
// documents use LF, but the file preview may still include a BOM or CR.
pub(super) fn lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text.strip_prefix('\u{feff}').unwrap_or(text));
    std::iter::from_fn(move || {
        let line = rest.take()?;
        if let Some(end) = line.find(['\r', '\n']) {
            let suffix = &line[end..];
            rest = Some(suffix.strip_prefix("\r\n").unwrap_or(&suffix[1..]));
            Some(&line[..end])
        } else {
            Some(line)
        }
    })
}

pub(super) fn byte(line: &str, column: usize) -> Result<usize, String> {
    let mut units = column.checked_sub(1).ok_or(STALE)?;
    for (i, ch) in line.char_indices() {
        if units == 0 {
            return Ok(i);
        }
        units = units.checked_sub(ch.len_utf16()).ok_or(STALE)?;
    }
    if units == 0 {
        Ok(line.len())
    } else {
        Err(STALE.into())
    }
}

/// Validate disk reads as well as open models before moving focus. The
/// embedded editor decodes all decorations at once with its own line index.
pub(super) fn validate(text: &str, target: &Target) -> Result<(), String> {
    let (start, column) = (target.at.line, target.at.column);
    let (end, limit) = target.end;
    if start == 0 || (start, column) > (end, limit) {
        return Err(STALE.into());
    }
    let mut rows = lines(text);
    let first = rows.nth(start - 1).ok_or(STALE)?;
    byte(first, column)?;
    let last = if end == start {
        first
    } else {
        rows.nth(end - start - 1).ok_or(STALE)?
    };
    byte(last, limit)?;
    Ok(())
}

#[cfg(test)]
#[path = "reference_model_tests.rs"]
mod tests;
