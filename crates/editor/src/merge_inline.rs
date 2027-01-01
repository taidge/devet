//! Decorations for one aligned merge row. Indices are UTF-8 bytes in the
//! original pane, independent of tabs, font metrics and horizontal scrolling.
use similar::{Algorithm, DiffTag, capture_diff_slices};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

type Spans = Vec<Range<usize>>;

// Bound work before segmentation, again before quadratic Myers, and finally
// before producing widgets. Whole-line decorations remain available to the UI.
const MAX_BYTES: usize = 16 * 1024;
const MAX_MIDDLE: usize = 256;
const MAX_SPANS: usize = 8;

/// Current, Base, Incoming, Result. A missing Base means there is no ancestor
/// to compare against. An empty ancestor, in contrast, is a real blank line.
pub fn highlights(lines: [Option<&str>; 4]) -> [Vec<Range<usize>>; 4] {
    if lines.iter().flatten().any(|s| s.len() > MAX_BYTES) {
        return Default::default();
    }
    let [current, base, incoming, result] =
        lines.map(|s| s.map(|line| line.trim_end_matches(['\r', '\n'])));
    let result = result.filter(|s| !marker(s));
    let left = current.unwrap_or_default();
    let right = incoming.unwrap_or_default();

    let spans = if let Some(base) = base {
        let [mut original, a] = diff(base, left);
        let b = if left == right {
            a.clone()
        } else {
            let [other, b] = diff(base, right);
            original.extend(other);
            original.sort_unstable_by_key(|span| span.start);
            b
        };
        // Manual edits affect Result only. Base shows the union of the two
        // inputs' changes, even when one source row was deleted altogether.
        let draft = match result {
            None => Vec::new(),
            Some(r) if r == left => a.clone(),
            Some(r) if r == right => b.clone(),
            Some(r) => {
                let [_, changed] = diff(base, r);
                changed
            }
        };
        [a, original, b, draft]
    } else {
        let [a, b] = diff(left, right);
        let draft = match result {
            None => Vec::new(),
            Some(r) if r == left => a.clone(),
            Some(r) if r == right => b.clone(),
            Some(r) => {
                // With no common ancestor, mark manual text that neither
                // input supplies. Both comparisons use Result coordinates.
                let [_, from_left] = diff(left, r);
                let [_, from_right] = diff(right, r);
                intersection(&from_left, &from_right)
            }
        };
        [a, Vec::new(), b, draft]
    };
    spans.map(compact)
}

// Mirror the variable-width delimiters accepted by the merge parser.
fn marker(line: &str) -> bool {
    let line = line
        .strip_prefix('\u{feff}')
        .unwrap_or(line)
        .trim_start_matches([' ', '\t']);
    let Some(kind @ (b'<' | b'>' | b'|' | b'=')) = line.bytes().next() else {
        return false;
    };
    let width = line.bytes().take_while(|&b| b == kind).count();
    let tail = &line[width..];
    width >= 3
        && (tail.is_empty() || tail.starts_with([' ', '\t']))
        && (kind != b'=' || tail.trim().is_empty())
}

fn diff(old: &str, new: &str) -> [Spans; 2] {
    if old == new {
        return Default::default();
    }
    if old.is_empty() || new.is_empty() {
        return [old, new].map(|s| (!s.is_empty()).then_some(0..s.len()).into_iter().collect());
    }
    let a: Vec<_> = old.graphemes(true).collect();
    let b: Vec<_> = new.graphemes(true).collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let start = bytes(&a[..prefix]);
    let tail = bytes(&a[a.len() - suffix..]);
    let a = &a[prefix..a.len() - suffix];
    let b = &b[prefix..b.len() - suffix];
    if a.is_empty() || b.is_empty() || a.len() + b.len() > MAX_MIDDLE {
        return [old, new].map(|s| {
            let end = s.len() - tail;
            (start < end).then_some(start..end).into_iter().collect()
        });
    }

    let mut spans = [Vec::new(), Vec::new()];
    let mut pos = [start; 2];
    for op in capture_diff_slices(Algorithm::Myers, a, b) {
        let sizes = [bytes(&a[op.old_range()]), bytes(&b[op.new_range()])];
        for i in 0..2 {
            let end = pos[i] + sizes[i];
            if op.tag() != DiffTag::Equal && pos[i] != end {
                spans[i].push(pos[i]..end);
            }
            pos[i] = end;
        }
    }
    spans
}

fn bytes(parts: &[&str]) -> usize {
    parts.iter().map(|s| s.len()).sum()
}

fn intersection(mut a: &[Range<usize>], mut b: &[Range<usize>]) -> Spans {
    let mut spans = Vec::new();
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        let overlap = x.start.max(y.start)..x.end.min(y.end);
        if !overlap.is_empty() {
            spans.push(overlap);
        }
        if x.end <= y.end {
            a = &a[1..];
        } else {
            b = &b[1..];
        }
    }
    spans
}

fn compact(mut spans: Spans) -> Spans {
    spans.dedup_by(|next, previous| {
        if next.start <= previous.end {
            previous.end = previous.end.max(next.end);
            true
        } else {
            false
        }
    });
    if spans.len() > MAX_SPANS {
        spans[0].end = spans.last().unwrap().end;
        spans.truncate(1);
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(lines: [Option<&str>; 4]) -> [Vec<&str>; 4] {
        let spans = highlights(lines);
        std::array::from_fn(|i| {
            let text = lines[i].unwrap_or_default();
            spans[i].iter().map(|span| &text[span.clone()]).collect()
        })
    }

    #[test]
    fn base_unions_input_changes_and_result_tracks_manual_edits_independently() {
        let lines = ["aXb2c3", "a1b2c3", "a1bYc3", "aXbYcZ"].map(Some);
        assert_eq!(
            changed(lines),
            [vec!["X"], vec!["1", "2"], vec!["Y"], vec!["X", "Y", "Z"]]
        );
        let lines = ["aXXd", "abcd", "abYY", "abcd"].map(Some);
        assert_eq!(
            changed(lines),
            [vec!["XX"], vec!["bcd"], vec!["YY"], vec![]]
        );
        let lines = ["old", "old", "old", "old!"].map(Some);
        assert_eq!(changed(lines), [vec![], vec![], vec![], vec!["!"]]);
    }

    #[test]
    fn compared_units_are_extended_graphemes_offsets_are_bytes() {
        let lines = [
            "\t猫e\u{308}👩‍💻末\r\n",
            "\t猫e\u{301}👩‍💻末\n",
            "\t猫e\u{301}👩‍🎨末",
            "\t猫e\u{308}👩‍🎨末",
        ]
        .map(Some);
        assert_eq!(
            changed(lines),
            [
                vec!["e\u{308}"],
                vec!["e\u{301}👩‍💻"],
                vec!["👩‍🎨"],
                vec!["e\u{308}👩‍🎨"],
            ]
        );
        assert_eq!(highlights(lines)[0].first(), Some(&(4..7)));
    }

    #[test]
    fn no_ancestor_compares_inputs_and_distinguishes_a_handwritten_result() {
        let mut lines = [Some("x=甲;"), None, Some("x=乙;"), Some("x=乙;")];
        assert_eq!(changed(lines), [vec!["甲"], vec![], vec!["乙"], vec!["乙"]]);
        lines[3] = Some("x=甲+乙;");
        assert_eq!(changed(lines)[3], vec!["+"]);
        lines[1] = Some("");
        assert_eq!(
            changed(lines),
            [vec!["x=甲;"], vec![], vec!["x=乙;"], vec!["x=甲+乙;"]]
        );
    }

    #[test]
    fn missing_rows_are_not_text_and_do_not_generate_zero_width_spans() {
        assert!(highlights([None; 4]).iter().all(Vec::is_empty));
        assert!(highlights([Some(""); 4]).iter().all(Vec::is_empty));
        assert_eq!(
            changed([None, Some("removed"), Some("removed"), None]),
            [vec![], vec!["removed"], vec![], vec![]]
        );
        assert_eq!(
            changed([None, None, Some("new"), Some("new!")]),
            [vec![], vec![], vec!["new"], vec!["!"]]
        );
        assert_eq!(changed([None, None, None, Some("draft")])[3], vec!["draft"]);
        let lines = ["ab", "axb", "ax!b", "axb"].map(Some);
        assert_eq!(changed(lines), [vec![], vec!["x"], vec!["!"], vec![]]);
    }

    #[test]
    fn unresolved_markers_skip_only_the_result() {
        for label in [
            "\u{feff}<<<<<<< HEAD\r\n",
            "\t|||||||| ancestor",
            "=======",
            ">>> branch",
            "<<<",
        ] {
            let lines = ["x1", "x0", "x2", label].map(Some);
            assert_eq!(changed(lines), [vec!["1"], vec!["0"], vec!["2"], vec![]]);
        }
        for code in ["result >>> value", "======= x", "<<<a", "x << 1"] {
            assert_eq!(changed([None, Some(""), None, Some(code)])[3], vec![code]);
        }
    }

    #[test]
    fn long_context_keeps_precise_offsets_and_expensive_middles_are_bounded() {
        let pad = "界".repeat(2_000);
        let x = format!("{pad}x{pad}");
        let y = format!("{pad}y{pad}");
        assert_eq!(changed([Some(&x), Some(&y), Some(&y), None])[0], vec!["x"]);
        let a = format!("*{}尾", "甲.".repeat(MAX_MIDDLE));
        let b = format!("*{}尾", "乙.".repeat(MAX_MIDDLE));
        let ranges = highlights([Some(&a), Some(&b), None, None]);
        assert_eq!(ranges[0].len(), 1);
        assert_eq!(ranges[0][0], 1..a.len() - ".尾".len());
        let long = "a".repeat(MAX_BYTES + 1);
        assert!(
            highlights([Some(&long), Some("b"), None, None])
                .iter()
                .all(Vec::is_empty)
        );
    }

    #[test]
    fn dense_changes_do_not_produce_unbounded_widget_fragments() {
        let a = "a.".repeat(40);
        let b = "b.".repeat(40);
        let spans = highlights([Some(&a), Some(&b), Some(&a), Some(&a)]);
        for pane in spans {
            assert_eq!(pane.len(), 1);
            assert_eq!(pane[0], 0..a.len() - 1);
        }
    }
}
