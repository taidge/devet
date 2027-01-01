//! Rank each Devet completion provider independently.
pub use glitty_core::completion::{Item, Kind, Prompt};
use glitty_core::completion::{MAX_BYTES, valid};
use std::collections::HashSet;

/// Ordered subsequence match. Exact and prefix matches win first, then
/// reward adjacent characters, case and matches at word/camel-case starts.
/// Scan each label once, including for a long nonmatching query.
fn score(label: &str, query: &str) -> Option<(u8, usize)> {
    if query.is_empty() {
        return Some((0, 0));
    }
    if label.starts_with(query) {
        return Some((if label == query { 0 } else { 2 }, 0));
    }
    let mut wanted = query.chars();
    let mut target = wanted.next()?;
    let mut prior = None::<char>;
    let mut gap = 0;
    let mut penalty = 0;
    let mut prefix = true;
    let mut chars = label.chars();
    while let Some(ch) = chars.next() {
        if ch == target || ch.to_lowercase().eq(target.to_lowercase()) {
            if gap != 0 {
                let word_start = prior.is_none_or(|p| {
                    !p.is_alphanumeric() || (p.is_lowercase() && ch.is_uppercase())
                });
                prefix = false;
                penalty += gap.min(32) + if word_start { 1 } else { 10 };
                gap = 0;
            }
            penalty += usize::from(ch != target);
            let Some(next) = wanted.next() else {
                let class = if !prefix {
                    4
                } else if chars.as_str().is_empty() {
                    1
                } else {
                    3
                };
                return Some((class, penalty));
            };
            target = next;
        } else {
            gap += 1;
        }
        prior = Some(ch);
    }
    None
}

/// A provider ranks its own items. Preserve history order for ties, and
/// never compare against escaped insertion text or a parent directory.
pub fn rank(items: Vec<Item>, query: &str, limit: usize) -> Vec<Item> {
    if limit == 0 || query.len() > MAX_BYTES {
        return Vec::new();
    }
    let query = query.trim_start();
    let mut ranked: Vec<_> = items
        .into_iter()
        .filter(valid)
        .filter_map(|item| {
            let score = score(&item.label, query)?;
            let history = item.kind == Kind::History;
            let penalty = !history
                && (item.label.starts_with('_')
                    || item.label.chars().all(|ch| ch.is_ascii_punctuation()));
            let sort = if history {
                String::new()
            } else {
                item.label
                    .chars()
                    .filter(|ch| !ch.is_ascii_punctuation() && !ch.is_whitespace())
                    .flat_map(char::to_lowercase)
                    .collect()
            };
            Some(((score, penalty, sort), item))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    let mut seen = HashSet::new();
    ranked
        .into_iter()
        .map(|(_, item)| item)
        .filter(|item| seen.insert((item.insert.clone(), item.replace.clone())))
        .take(limit)
        .collect()
}

#[cfg(test)]
#[path = "completion_tests.rs"]
mod tests;
