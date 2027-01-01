//! Apply both sides' edits in ancestor coordinates. No conflict markers or
//! line endings are synthesized, and an uncertain result is never accepted.
use crate::merge::Conflict;
use similar::{Algorithm, DiffTag, capture_diff_slices};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

const MAX_SIDE_BYTES: usize = 64 * 1024;
const MAX_DIFF_WORK: usize = 2048 * 2048;
const MAX_BATCH_WORK: usize = 8 * MAX_DIFF_WORK;

/// One limit for the entire batch, so many difficult conflicts cannot each
/// consume the full worst-case cost of a character diff on the UI thread.
pub(super) struct Budget(usize);

impl Default for Budget {
    fn default() -> Self {
        Self(MAX_BATCH_WORK)
    }
}

pub fn combine(block: &Conflict, incoming_first: bool) -> Option<String> {
    Budget::default().combine(block, incoming_first)
}

struct Edit<'a> {
    range: Range<usize>,
    value: &'a [&'a str],
    incoming: bool,
}

impl Budget {
    pub(super) fn combine(&mut self, block: &Conflict, incoming_first: bool) -> Option<String> {
        let (current, incoming) = (&block.current, &block.incoming);
        if current == incoming {
            return Some(current.clone());
        }
        let base = block.base.as_ref()?;
        if current == base {
            return Some(incoming.clone());
        }
        if incoming == base {
            return Some(current.clone());
        }
        if [base, current, incoming]
            .iter()
            .any(|s| s.len() > MAX_SIDE_BYTES)
        {
            return None;
        }
        // Extended graphemes also keep CRLF pairs together.
        let base: Vec<_> = base.graphemes(true).collect();
        let current: Vec<_> = current.graphemes(true).collect();
        let incoming: Vec<_> = incoming.graphemes(true).collect();
        let mut edits = Vec::new();
        self.changes(&base, &current, false, &mut edits)?;
        self.changes(&base, &incoming, true, &mut edits)?;
        edits.sort_by_key(|e| (e.range.start, e.range.end, e.incoming != incoming_first));
        // Both inputs can include the same change plus other independent edits.
        edits.dedup_by(|a, b| a.range == b.range && a.value == b.value);
        let mut result = String::new();
        let mut pos = 0;
        for edit in edits {
            if edit.range.start < pos {
                return None;
            }
            result.extend(base[pos..edit.range.start].iter().copied());
            result.extend(edit.value.iter().copied());
            pos = edit.range.end;
        }
        result.extend(base[pos..].iter().copied());
        Some(result)
    }

    fn changes<'a>(
        &mut self,
        base: &[&str],
        side: &'a [&'a str],
        incoming: bool,
        edits: &mut Vec<Edit<'a>>,
    ) -> Option<()> {
        let prefix = base.iter().zip(side).take_while(|(a, b)| a == b).count();
        let suffix = base[prefix..]
            .iter()
            .rev()
            .zip(side[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let old = &base[prefix..base.len() - suffix];
        let new = &side[prefix..side.len() - suffix];
        if old.is_empty() || new.is_empty() {
            edits.push(Edit {
                range: prefix..prefix + old.len(),
                value: new,
                incoming,
            });
            return Some(());
        }
        // Myers is quadratic in the worst case. Bound the middle window
        // before starting instead of accepting an approximate timed-out diff.
        let cost = (old.len() + new.len()).checked_pow(2)?;
        if cost > MAX_DIFF_WORK {
            return None;
        }
        self.0 = self.0.checked_sub(cost)?;
        for op in capture_diff_slices(Algorithm::Myers, old, new) {
            if op.tag() != DiffTag::Equal {
                let range = op.old_range();
                edits.push(Edit {
                    range: prefix + range.start..prefix + range.end,
                    value: &new[op.new_range()],
                    incoming,
                });
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::Choice;

    fn block(base: Option<&str>, current: &str, incoming: &str) -> Conflict {
        Conflict {
            line: 1,
            range: 0..0,
            current: current.to_string(),
            incoming: incoming.to_string(),
            base: base.map(str::to_owned),
            current_label: "HEAD".into(),
            incoming_label: "topic".into(),
        }
    }

    #[test]
    fn separate_word_edits_and_interleaved_edits_apply_once() {
        for (base, current, incoming, expected) in [
            ("hello", "hallo", "helloworld", "halloworld"),
            ("a1b2c3", "aXb2cZ", "a1bYc3", "aXbYcZ"),
            ("a1b2c3", "aXb2cZ", "aXbYc3", "aXbYcZ"),
            ("abc", "abc!", "Aabc!", "Aabc!"),
            ("ab cd", "ab", "AB cd", "AB"),
            (
                "\u{feff}天冷\r\n风大\n",
                "\u{feff}天热\r\n风大\n",
                "\u{feff}天冷\r\n风小\n",
                "\u{feff}天热\r\n风小\n",
            ),
        ] {
            let change = block(Some(base), current, incoming);
            for reverse in [false, true] {
                assert_eq!(
                    combine(&change, reverse).as_deref(),
                    Some(expected),
                    "{base}"
                );
            }
        }
    }

    #[test]
    fn insertions_at_the_same_site_follow_the_selected_order() {
        for (base, current, incoming, expected, reverse) in [
            ("", "甲", "乙", "甲乙", "乙甲"),
            ("end", "end\nA", "end\nB", "end\nA\nB", "end\nB\nA"),
            ("xy\r\n", "xAy\r\n", "xBy\r\n", "xABy\r\n", "xBAy\r\n"),
        ] {
            let change = block(Some(base), current, incoming);
            assert_eq!(change.replacement(Choice::Smart).unwrap(), expected);
            assert_eq!(
                change.replacement(Choice::SmartIncomingFirst).unwrap(),
                reverse
            );
        }
    }

    #[test]
    fn overlapping_and_partial_grapheme_rewrites_are_not_guessed() {
        for (base, current, incoming) in [
            ("abc", "aXc", "aYc"),
            ("abc", "ac", "aXc"),
            ("abcd", "ad", "ab!cd"),
            ("a\u{301}", "b\u{301}", "a\u{300}"),
            ("👩‍🚀", "👨‍🚀", "👩‍🔬"),
            ("x\r\ny", "x\ny", "x\ry"),
        ] {
            let change = block(Some(base), current, incoming);
            for order in [false, true] {
                assert_eq!(combine(&change, order), None, "{base:?}");
            }
            assert!(change.replacement(Choice::Smart).is_err());
        }
    }

    #[test]
    fn identical_sides_need_no_ancestor_other_changes_do() {
        assert_eq!(combine(&block(None, "a", "a"), false).as_deref(), Some("a"));
        assert_eq!(combine(&block(None, "", ""), true).as_deref(), Some(""));
        assert_eq!(combine(&block(None, "a", "b"), true), None);
        assert_eq!(
            combine(&block(Some("a"), "a", "b"), false).as_deref(),
            Some("b")
        );
        assert_eq!(
            combine(&block(Some("b"), "a", "b"), true).as_deref(),
            Some("a")
        );
    }

    #[test]
    fn expensive_diffs_and_exhausted_batches_have_no_approximate_result() {
        let large = "x".repeat(MAX_SIDE_BYTES + 1);
        assert!(combine(&block(Some("A"), &large, "B"), false).is_none());
        let a = "a".repeat(1200);
        let b = "b".repeat(1200);
        assert!(combine(&block(Some(&a), &b, "other"), false).is_none());
        let mut empty = Budget(0);
        assert!(
            empty
                .combine(&block(Some("abc"), "Abc", "abC"), true)
                .is_none()
        );
        // A pair of pure insertions has no quadratic component.
        assert_eq!(
            empty
                .combine(&block(Some("x"), "ax", "xb"), true)
                .as_deref(),
            Some("axb")
        );
    }
}
