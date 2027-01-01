//! Debug Console completions. No session state, execution or input mutation:
//! a candidate describes the exact edit the user may choose to accept.
use crate::dap::ReplItem;
use std::{cmp::Reverse, collections::HashSet, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

const MAX_BYTES: usize = 4096;
const MAX_ITEMS: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub label: String,
    pub detail: String,
    pub history: bool,
    pub text: String,
    pub selection: Range<usize>,
}

fn single_line(s: &str) -> bool {
    s.len() <= MAX_BYTES && !s.contains(['\r', '\n', '\0'])
}

// Reject half a surrogate pair rather than shifting the adapter's edit.
fn byte(text: &str, mut units: usize) -> Option<usize> {
    if text.is_ascii() {
        return (units <= text.len()).then_some(units);
    }
    for (at, ch) in text.char_indices() {
        if units == 0 {
            return Some(at);
        }
        units = units.checked_sub(ch.len_utf16())?;
    }
    (units == 0).then_some(text.len())
}

fn word_start(before: &str) -> usize {
    before
        .grapheme_indices(true)
        .rev()
        .take_while(|(_, g)| g.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$')))
        .last()
        .map_or(before.len(), |(at, _)| at)
}

fn edit_range(
    input: &str,
    before: &str,
    word: usize,
    insert: &str,
    item: &ReplItem,
) -> Option<Range<usize>> {
    let cursor = before.len();
    match (item.start, item.length) {
        (Some(start), length) => {
            let from = byte(input, start)?;
            let end = byte(input, start.checked_add(length.unwrap_or(0))?)?;
            (from <= cursor).then_some(from..end.max(cursor))
        }
        (None, Some(length)) => {
            let start = before.encode_utf16().count().saturating_sub(length);
            Some(byte(before, start)?..cursor)
        }
        (None, None) => {
            // Older LLDB returns the member as text and a qualified label
            // without either range field. Other adapters repeat the qualifier
            // in text as well. Never produce obj.obj.name or obj.naname.
            let token = before
                .rsplit(char::is_whitespace)
                .next()
                .unwrap_or_default();
            let start = cursor - token.len();
            let qualifier = before.get(start..word)?;
            // A DAP provider can also return only the untyped suffix,
            // for example label "print" and text "int" after "pr".
            let typed = &before[word..];
            if !typed.is_empty()
                && item
                    .label
                    .strip_prefix(typed)
                    .is_some_and(|rest| rest.starts_with(insert))
            {
                return Some(cursor..cursor);
            }
            let from = if !qualifier.is_empty() && insert.starts_with(qualifier) {
                start
            } else {
                word
            };
            Some(from..cursor)
        }
    }
}

fn completed(input: &str, range: Range<usize>, insert: &str) -> Option<String> {
    let len = input.len() - range.len() + insert.len();
    if len > MAX_BYTES {
        return None;
    }
    let mut text = String::with_capacity(len);
    text.push_str(&input[..range.start]);
    text.push_str(insert);
    text.push_str(&input[range.end..]);
    Some(text)
}

// Keep scoring linear per candidate. Prefer exact and prefix matches, then
// contiguous substrings, then compact, ordered hits across identifier parts.
fn score(typed: &str, text: &str) -> Option<i32> {
    if typed.is_empty() {
        return Some(0);
    }
    let lower = text.to_lowercase();
    let needle = typed.to_lowercase();
    if lower.starts_with(&needle) {
        return Some(
            100_000 + 100 * i32::from(needle == lower) + i32::from(text.starts_with(typed)),
        );
    }
    if let Some(at) = lower.find(&needle) {
        return Some(70_000 - at as i32);
    }
    let mut rest = needle.chars().peekable();
    let mut rank = 30_000;
    let mut boundary = true;
    let mut adjacent = false;
    for ch in text.chars() {
        for c in ch.to_lowercase() {
            adjacent = if rest.next_if_eq(&c).is_some() {
                rank += if adjacent || boundary || ch.is_uppercase() {
                    0
                } else {
                    -4
                };
                if rest.peek().is_none() {
                    return Some(rank);
                }
                true
            } else {
                rank -= 1;
                false
            };
            boundary = !c.is_alphanumeric();
        }
    }
    None
}

pub fn candidates(
    input: &str,
    cursor: usize,
    adapter: &[ReplItem],
    history: &[String],
) -> Vec<Candidate> {
    let Some(before) = input.get(..cursor).filter(|_| single_line(input)) else {
        return Vec::new();
    };
    let word = word_start(before);
    let mut ranked = Vec::new();
    for item in adapter.iter().take(512) {
        let insert = item
            .text
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&item.label);
        if !single_line(&item.label) || item.label.trim().is_empty() || !single_line(insert) {
            continue;
        }
        let Some(range) = edit_range(input, before, word, insert, item) else {
            continue;
        };
        let typed = &before[word.max(range.start)..];
        let Some(rank) = score(typed, insert).max(score(typed, &item.label)) else {
            continue;
        };
        let selection = if let Some(start) = item.selection_start {
            let Some(end) = start.checked_add(item.selection_length.unwrap_or(0)) else {
                continue;
            };
            let (Some(a), Some(b)) = (byte(insert, start), byte(insert, end)) else {
                continue;
            };
            range.start + a..range.start + b
        } else if item.selection_length.unwrap_or_default() != 0 {
            continue;
        } else {
            let at = range.start + insert.len();
            at..at
        };
        let Some(text) = completed(input, range, insert) else {
            continue;
        };
        let sort = if item.sort_text.is_empty() || item.sort_text.len() > MAX_BYTES {
            &item.label
        } else {
            &item.sort_text
        };
        let candidate = Candidate {
            label: item.label.clone(),
            detail: item
                .detail
                .chars()
                .take(256)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect(),
            history: false,
            text,
            selection,
        };
        ranked.push((
            Reverse(rank),
            sort.to_lowercase(),
            item.label.to_lowercase(),
            candidate,
        ));
    }
    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for (rank, _, _, candidate) in ranked {
        if seen.insert(candidate.text.clone()) {
            rows.push((rank, candidate));
        }
    }
    // History entries are whole expressions, newest first. Replace only the
    // portion before the cursor, and keep the adapter's richer edit on ties.
    for entry in history.iter().take(MAX_ITEMS) {
        if !single_line(entry) || entry.trim().is_empty() {
            continue;
        }
        let Some(rank) = score(before, entry) else {
            continue;
        };
        let Some(text) = completed(input, 0..cursor, entry) else {
            continue;
        };
        if seen.insert(text.clone()) {
            rows.push((
                Reverse(rank),
                Candidate {
                    label: entry.clone(),
                    detail: String::new(),
                    history: true,
                    text,
                    selection: entry.len()..entry.len(),
                },
            ));
        }
    }
    rows.sort_by_key(|(rank, _)| *rank);
    rows.into_iter().take(MAX_ITEMS).map(|(_, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str) -> ReplItem {
        ReplItem {
            label: label.into(),
            ..Default::default()
        }
    }

    #[test]
    fn lldb_member_text_and_full_token_forms_both_preserve_the_suffix() {
        let input = "1 + obj->va + 2";
        let cursor = "1 + obj->va".len();
        let mut old = item("obj->value -- int");
        old.text = Some("value".into());
        let mut full = item("obj->value");
        let mut member = item("value");
        member.length = Some(2);
        let mut edits = vec![old, full.clone(), member];
        full.length = Some("obj->va".len());
        edits.push(full);
        for edit in edits {
            let results = candidates(input, cursor, &[edit], &[]);
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].text, "1 + obj->value + 2");
            assert_eq!(results[0].selection, 14..14);
        }
        let mut suffix = item("print");
        suffix.text = Some("int".into());
        assert_eq!(candidates("pr()", 2, &[suffix], &[])[0].text, "print()");
        assert_eq!(
            candidates("m.", 2, &[item("m.value")], &[])[0].text,
            "m.value"
        );
    }

    #[test]
    fn adapter_offsets_cover_utf16_on_both_sides_of_the_cursor() {
        let input = "🦀.查找旧 + 尾";
        let mut edit = item("查找");
        edit.start = Some(3);
        edit.length = Some(3);
        edit.text = Some("查找(🦀值)".into());
        edit.selection_start = Some(3);
        edit.selection_length = Some(3);
        let results = candidates(input, "🦀.查".len(), &[edit], &[]);
        let c = &results[0];
        assert_eq!(c.text, "🦀.查找(🦀值) + 尾");
        assert_eq!(&c.text[c.selection.clone()], "🦀值");
        let mut edit = item("🔍查找");
        edit.length = Some(3);
        assert_eq!(
            candidates("x.🔍查", "x.🔍查".len(), &[edit], &[])[0].text,
            "x.🔍查找"
        );
    }

    #[test]
    fn explicit_ranges_reach_the_cursor_and_relative_selection_can_be_empty() {
        let mut edit = item("baz");
        edit.start = Some(4);
        edit.length = Some(1);
        edit.text = Some("baz()".into());
        edit.selection_start = Some(4);
        let results = candidates("obj.ba + c", 6, &[edit], &[]);
        assert_eq!(results[0].text, "obj.baz() + c");
        assert_eq!(results[0].selection, 8..8);
        let mut edit = item("foo");
        edit.start = Some(0);
        edit.text = Some(String::new());
        assert_eq!(candidates("fo", 2, &[edit], &[])[0].text, "foo");
    }

    #[test]
    fn rank_uses_prefix_fuzzy_boundaries_sort_keys_and_recent_history() {
        let mut later = item("priority");
        later.sort_text = "2".into();
        let mut first = item("process");
        first.sort_text = "1".into();
        let adapter = [
            item("unrelated"),
            item("preview"),
            item("parseResult"),
            later,
            first,
        ];
        let history = [
            "print(2)".into(),
            "print(1)".into(),
            "print(2)".into(),
            "x".into(),
        ];
        let results = candidates("pr", 2, &adapter, &history);
        let labels: Vec<_> = results.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "process",
                "priority",
                "preview",
                "print(2)",
                "print(1)",
                "parseResult"
            ]
        );
        assert!(results[3].history);
        assert_eq!(candidates("", 0, &[], &history)[0].text, "print(2)");
    }

    #[test]
    fn history_merges_by_final_expression_without_losing_adapter_selection() {
        let mut edit = item("value");
        edit.text = Some("value()".into());
        edit.detail = "fn() -> usize".into();
        edit.selection_start = Some(6);
        let history = ["obj.value()".into(), "obj.valid".into(), "other".into()];
        let input = "obj.va + 1";
        let results = candidates(input, 6, &[edit.clone(), edit], &history);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].text, "obj.value() + 1");
        assert_eq!(results[0].selection, 10..10);
        assert!(!results[0].history);
        assert_eq!(results[0].detail, "fn() -> usize");
        assert!(results[1].history);
        assert_eq!(results[1].text, "obj.valid + 1");
    }

    #[test]
    fn malformed_items_and_invalid_cursors_never_edit_the_expression() {
        let input = "😀.x";
        let mut bad = Vec::new();
        for (start, len) in [(1, 1), (0, 1), (3, 2), (4, 0), (3, usize::MAX)] {
            let mut edit = item("xyz");
            edit.start = Some(start);
            edit.length = Some(len);
            bad.push(edit);
        }
        for (start, len) in [(1, 1), (0, 1), (3, 1), (1, usize::MAX)] {
            let mut edit = item("😀x");
            edit.selection_start = Some(start);
            edit.selection_length = Some(len);
            bad.push(edit);
        }
        assert!(candidates(input, 5, &bad, &[]).is_empty());
        for cursor in [1, usize::MAX] {
            assert!(candidates(input, cursor, &[item("x")], &["x".into()]).is_empty());
        }
        assert!(candidates("x\ny", 1, &[item("x")], &[]).is_empty());
        assert!(candidates("", 0, &[item(""), item("x\0y")], &["x\r".into()]).is_empty());
    }

    #[test]
    fn byte_budget_includes_the_preserved_tail_and_limit_follows_ranking() {
        let exact = "界".repeat(1365);
        let over = format!("{exact}!");
        let results = candidates("!", 0, &[item(&exact), item(&over)], &[]);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].text.len(), MAX_BYTES);
        let mut items: Vec<_> = (0..150).map(|i| item(&format!("word{i}"))).collect();
        items.push(item("word"));
        let results = candidates("word", 4, &items, &[]);
        assert_eq!(results.len(), MAX_ITEMS);
        assert_eq!(results[0].label, "word");
    }
}
