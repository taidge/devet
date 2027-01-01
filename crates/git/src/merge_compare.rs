//! Read-only comparison of the index snapshots captured by the merge editor.
//! The worktree markers supply coordinates only, never the displayed lines.
use crate::{Line, PREVIEW_LINES, Patch, merge::Merge, merge_sources::Sources};
use similar::{Algorithm, DiffOp, DiffTag, capture_diff_deadline};
use std::{
    ops::{Index, Range},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub struct Comparison {
    pub patch: Patch,
    pub focus: usize,
    pub line: usize,
}

pub fn compare(
    file: &Merge,
    active: usize,
    incoming: bool,
    offset: usize,
) -> Result<Comparison, String> {
    let base = file
        .base_text
        .as_deref()
        .ok_or("This merge has no common ancestor")?;
    let side = if incoming {
        &file.incoming_text
    } else {
        &file.current_text
    };
    compare_mapped(&file.sources, active, base, side, incoming, offset)
}

// Store byte starts rather than a slice per line: even a 2 MiB file made
// entirely of blank lines needs only 8 MiB for its line index.
pub(super) struct Lines {
    pub(super) text: String,
    starts: Vec<u32>,
}

impl Lines {
    pub(super) fn new(text: &str) -> Self {
        let text = text
            .strip_prefix('\u{feff}')
            .unwrap_or(text)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(at, _)| (at + 1) as u32));
        if !text.is_empty() && !text.ends_with('\n') {
            starts.push(text.len() as u32);
        }
        Self { text, starts }
    }
    pub(super) fn len(&self) -> usize {
        self.starts.len() - 1
    }
}

impl Index<usize> for Lines {
    type Output = str;
    fn index(&self, i: usize) -> &str {
        &self.text[self.starts[i] as usize..self.starts[i + 1] as usize]
    }
}

// Trim long common runs before Myers allocates its frontier. Bound both
// temporary storage and time for unrelated, highly fragmented inputs.
pub(super) fn diff(
    a: &Lines,
    b: &Lines,
    old: Range<usize>,
    new: Range<usize>,
    deadline: Instant,
) -> Result<Vec<DiffOp>, String> {
    let prefix = old
        .clone()
        .zip(new.clone())
        .take_while(|&(i, j)| a[i] == b[j])
        .count();
    let suffix = (old.start + prefix..old.end)
        .rev()
        .zip((new.start + prefix..new.end).rev())
        .take_while(|&(i, j)| a[i] == b[j])
        .count();
    let mut ops = Vec::new();
    if prefix > 0 {
        ops.push(DiffOp::Equal {
            old_index: old.start,
            new_index: new.start,
            len: prefix,
        });
    }
    let left = old.start + prefix..old.end - suffix;
    let right = new.start + prefix..new.end - suffix;
    if left.is_empty() && !right.is_empty() {
        ops.push(DiffOp::Insert {
            old_index: left.start,
            new_index: right.start,
            new_len: right.len(),
        });
    } else if !left.is_empty() && right.is_empty() {
        ops.push(DiffOp::Delete {
            old_index: left.start,
            new_index: right.start,
            old_len: left.len(),
        });
    } else if !left.is_empty() {
        if left.len() + right.len() > 500_000 {
            return Err("Too many changed lines to compare in the merge preview".into());
        }
        ops.extend(capture_diff_deadline(
            Algorithm::Myers,
            a,
            left,
            b,
            right,
            Some(deadline),
        ));
    }
    if suffix > 0 {
        ops.push(DiffOp::Equal {
            old_index: old.end - suffix,
            new_index: new.end - suffix,
            len: suffix,
        });
    }
    Ok(ops)
}

pub(super) fn separators(text: &str) -> usize {
    text.bytes()
        .enumerate()
        .filter(|&(i, c)| c == b'\n' || (c == b'\r' && text.as_bytes().get(i + 1) != Some(&b'\n')))
        .count()
}

fn compare_mapped(
    sources: &Sources,
    active: usize,
    base: &str,
    side: &str,
    incoming: bool,
    offset: usize,
) -> Result<Comparison, String> {
    let at = sources
        .location(active, if incoming { 2 } else { 0 })
        .ok_or("No such merge conflict")?;
    let old = Lines::new(base);
    let new = Lines::new(side);
    let ancestor = sources.location(active, 1).filter(|_| at.exact);
    let deadline = Instant::now() + Duration::from_millis(500);
    let ops = if let Some(from) = ancestor.filter(|loc| loc.exact) {
        // Exact stage projections give stronger anchors than a generic diff
        // when an insertion/deletion is identical to a neighbouring line.
        let a = from.start + from.len;
        let b = at.start + at.len;
        let mut ops = diff(&old, &new, 0..from.start, 0..at.start, deadline)?;
        ops.extend(diff(&old, &new, from.start..a, at.start..b, deadline)?);
        ops.extend(diff(&old, &new, a..old.len(), b..new.len(), deadline)?);
        ops
    } else {
        diff(&old, &new, 0..old.len(), 0..new.len(), deadline)?
    };
    let anchor = (at.start + offset.min(at.len.saturating_sub(1))).min(new.len());
    Ok(render(&old, &new, &ops, anchor, at.len == 0))
}

#[derive(Clone, Copy)]
struct Run {
    sign: char,
    left: usize,
    right: usize,
    len: usize,
}
impl Run {
    fn end(self) -> (usize, usize) {
        (
            self.left + if self.sign == '+' { 0 } else { self.len },
            self.right + if self.sign == '-' { 0 } else { self.len },
        )
    }
}

// Keep normal unified-diff context, and one more context window around the
// requested line even when it lies in a long unchanged stretch.
fn runs(ops: &[DiffOp], target: usize) -> Vec<Run> {
    const CONTEXT: usize = 3;
    let mut runs = vec![];
    for (i, op) in ops.iter().enumerate() {
        let (kind, old, new) = op.as_tag_tuple();
        if kind == DiffTag::Equal {
            let mut consumed = new.start;
            let mut keep = |start: usize, end: usize| {
                let start = start.max(consumed);
                let end = end.min(new.end);
                if start < end {
                    runs.push(Run {
                        sign: ' ',
                        left: old.start + start - new.start,
                        right: start,
                        len: end - start,
                    });
                    consumed = end;
                }
            };
            if i > 0 {
                keep(new.start, new.start + CONTEXT);
            }
            if new.contains(&target) {
                keep(target.saturating_sub(CONTEXT), target + CONTEXT + 1);
            }
            if i + 1 < ops.len() {
                keep(new.end.saturating_sub(CONTEXT), new.end);
            }
        } else {
            if !old.is_empty() {
                runs.push(Run {
                    sign: '-',
                    left: old.start,
                    right: new.start,
                    len: old.len(),
                });
            }
            if !new.is_empty() {
                runs.push(Run {
                    sign: '+',
                    left: old.end,
                    right: new.start,
                    len: new.len(),
                });
            }
        }
    }
    runs
}

fn push(patch: &mut Patch, style: &'static str, text: String) {
    patch.lines.push(Line {
        number: patch.lines.len(),
        style,
        text,
        hunk: None,
    });
}

fn render(old: &Lines, new: &Lines, ops: &[DiffOp], anchor: usize, deletion: bool) -> Comparison {
    let target = anchor.min(new.len().saturating_sub(1));
    let line = (anchor + 1)
        .min(new.len() + usize::from(new.text.ends_with('\n')))
        .max(1);
    let mut patch = Patch::default();
    let runs = runs(ops, target);
    let groups = || runs.chunk_by(|a, b| a.end() == (b.left, b.right));
    let mut focus_at = None;
    let mut removed_at = None;
    let mut total = 0;
    for group in groups() {
        total += 1; // header
        for run in group {
            if run.sign == '-' {
                patch.removals += run.len;
                if deletion && run.right == anchor {
                    removed_at.get_or_insert(total);
                }
            } else {
                if run.sign == '+' {
                    patch.additions += run.len;
                }
                if (run.right..run.right + run.len).contains(&target) {
                    focus_at = Some(total + target - run.right);
                }
            }
            total += run.len;
        }
    }
    let focus_at = removed_at.or(focus_at).unwrap_or(0);
    // Reserve two truncation notices and one header when starting mid-hunk.
    let budget = PREVIEW_LINES - 3;
    let start = focus_at
        .saturating_sub(budget / 2)
        .min(total.saturating_sub(budget));
    let stop = (start + budget).min(total);
    if start > 0 {
        push(
            &mut patch,
            "meta",
            "Earlier comparison lines omitted…".into(),
        );
    }
    let mut focus = 0;
    let mut pos = 0;
    for group in groups() {
        let end = pos + 1 + group.iter().map(|r| r.len).sum::<usize>();
        if end <= start || pos >= stop {
            pos = end;
            continue;
        }
        let first = group[0];
        let (a, b) = group.last().unwrap().end();
        let n = a - first.left;
        let m = b - first.right;
        let from = first.left + usize::from(n > 0);
        let to = first.right + usize::from(m > 0);
        push(&mut patch, "hunk", format!("@@ -{from},{n} +{to},{m} @@"));
        pos += 1;
        for run in group {
            for delta in start.saturating_sub(pos)..run.len.min(stop.saturating_sub(pos)) {
                if pos + delta == focus_at {
                    focus = patch.lines.len();
                }
                let a = run.left + delta;
                let b = run.right + delta;
                let (style, prefix, raw) = match run.sign {
                    '-' => ("removed", format!("{:>5}         -", a + 1), &old[a]),
                    '+' => ("added", format!("       {:>5}  +", b + 1), &new[b]),
                    _ => ("context", format!("{:>5}  {:>5}   ", a + 1, b + 1), &new[b]),
                };
                let content = raw.strip_suffix('\n').unwrap_or(raw);
                let mut text = prefix;
                if let Some((end, _)) = content.char_indices().nth(2000) {
                    text.push_str(&content[..end].replace('\t', "    "));
                    text.push('…');
                } else {
                    text.push_str(&content.replace('\t', "    "));
                }
                if run.sign != ' ' && !raw.ends_with('\n') {
                    text.push_str("  ⟨no final newline⟩");
                }
                push(&mut patch, style, text);
            }
            pos += run.len;
        }
    }
    if stop < total {
        push(&mut patch, "meta", "…Later comparison lines omitted".into());
    }
    if patch.lines.is_empty() {
        push(&mut patch, "meta", "No textual changes".into());
    }
    Comparison { patch, focus, line }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::Conflict;

    fn comparison(
        original: &str,
        blocks: &[Conflict],
        active: usize,
        base: &str,
        side: &str,
        incoming: bool,
        offset: usize,
    ) -> Result<Comparison, String> {
        let sources = Sources::new(original, &mut blocks.to_vec(), side, Some(base), side);
        compare_mapped(&sources, active, base, side, incoming, offset)
    }

    fn marker(text: &mut String, before: &str, current: &str, incoming: &str) -> Conflict {
        let start = text.len();
        let line = separators(text) + 1;
        text.push_str(&format!(
            "<<<<<<< HEAD\n{current}||||||| base\n{before}=======\n{incoming}>>>>>>> topic\n"
        ));
        Conflict {
            line,
            range: start..text.len(),
            current: current.into(),
            incoming: incoming.into(),
            base: Some(before.into()),
            current_label: "HEAD".into(),
            incoming_label: "topic".into(),
        }
    }

    fn focused(comparison: &Comparison) -> &Line {
        let patch = &comparison.patch;
        assert!(
            patch
                .lines
                .iter()
                .enumerate()
                .all(|(i, line)| line.number == i && line.hunk.is_none())
        );
        &patch.lines[comparison.focus]
    }

    #[test]
    fn projects_the_second_repeated_block_past_other_sides_auto_merges() {
        let mut original = "\u{feff}already merged\r\nhead\r\n".to_owned();
        let one = marker(&mut original, "base 1\n", "重复\r\n", "甲\n乙\n丙\n");
        original.push_str("middle\r\n");
        let two = marker(&mut original, "base 2\n", "重复\n第二行\n", "丁\n");
        original.push_str("tail\n");
        let blocks = [one, two];
        let old = "head\nbase 1\nmiddle\nbase 2\ntail\n";
        let current = "\u{feff}head\n重复\nmiddle\n重复\n第二行\r\ntail\n";
        let incoming = "already merged\nhead\n甲\n乙\n丙\nmiddle\n丁\ntail\n";
        let ours = comparison(&original, &blocks, 1, old, current, false, 0).unwrap();
        assert_eq!(ours.line, 4);
        assert!(focused(&ours).text.ends_with("+重复"));
        assert!(
            !ours
                .patch
                .lines
                .iter()
                .any(|l| l.text.contains("already merged")
                    || l.text.contains('\r')
                    || l.text.contains('\u{feff}'))
        );
        assert_eq!((ours.patch.additions, ours.patch.removals), (3, 2));
        let last = comparison(&original, &blocks, 1, old, current, false, usize::MAX).unwrap();
        assert_eq!(last.line, 5);
        assert!(focused(&last).text.ends_with("+第二行"));
        let theirs = comparison(&original, &blocks, 1, old, incoming, true, 0).unwrap();
        assert_eq!(theirs.line, 7);
        assert!(focused(&theirs).text.ends_with("+丁"));
        assert!(
            theirs
                .patch
                .lines
                .iter()
                .any(|l| l.text.ends_with("+already merged"))
        );
        assert!(
            theirs
                .patch
                .lines
                .iter()
                .any(|l| l.text.ends_with("-base 1"))
        );
    }

    #[test]
    fn repeated_deletion_keeps_the_marker_location_and_deleting_everything_is_valid() {
        let mut original = "head\n".to_owned();
        let deletion = marker(&mut original, "same\n", "", "theirs\n");
        original.push_str("same\ntail\n");
        let result = comparison(
            &original,
            &[deletion],
            0,
            "head\nsame\nsame\ntail\n",
            "head\nsame\ntail\n",
            false,
            10,
        )
        .unwrap();
        assert_eq!(result.line, 2);
        assert_eq!(focused(&result).style, "removed");
        assert_eq!(focused(&result).text.trim(), "2         -same");
        let mut original = String::new();
        let all = marker(&mut original, "everything\n", "", "theirs\n");
        let result = comparison(&original, &[all], 0, "everything\n", "", false, 0).unwrap();
        assert_eq!(result.line, 1);
        assert!(focused(&result).text.ends_with("-everything"));
    }

    #[test]
    fn unchanged_target_outside_normal_hunks_is_visible_and_unrelated_changes_remain() {
        let middle = "same\n".repeat(40);
        let mut original = format!("auto\n{middle}");
        let mut block = marker(&mut original, "target\n", "target\n", "other\n");
        block.base = None;
        original.push_str(&middle);
        let base = format!("before\n{middle}target\n{middle}");
        let side = format!("auto\n{middle}target\n{middle}");
        let result = comparison(&original, &[block], 0, &base, &side, false, 0).unwrap();
        assert_eq!(result.line, 42);
        assert_eq!(focused(&result).style, "context");
        assert!(focused(&result).text.ends_with("target"));
        assert!(
            result
                .patch
                .lines
                .iter()
                .any(|l| l.text.ends_with("-before"))
        );
        assert_eq!((result.patch.additions, result.patch.removals), (1, 1));
    }

    #[test]
    fn side_and_base_come_from_stages_even_with_edited_markers_and_no_final_newline() {
        let mut original = "intro\n".to_owned();
        let block = marker(&mut original, "old marker\n", "edited marker\n", "other\n");
        let result = comparison(
            &original,
            &[block],
            0,
            "intro\n祖先\n",
            "intro\n真实内容",
            false,
            0,
        )
        .unwrap();
        assert_eq!(result.line, 2);
        assert!(focused(&result).text.contains("+真实内容"));
        assert!(result.patch.lines.iter().any(|l| l.text.ends_with("-祖先")));
        assert!(!result.patch.lines.iter().any(|l| l.text.contains("marker")));
        assert!(comparison("", &[], 0, "", "", false, 0).is_err());
    }

    #[test]
    fn very_long_insertions_keep_focus_and_full_statistics_beyond_preview_limit() {
        let n = PREVIEW_LINES + 100;
        let content = format!("{}last\n", "insert\n".repeat(n));
        let mut original = String::new();
        let block = marker(&mut original, "", &content, "x\n");
        let result = comparison(&original, &[block], 0, "", &content, false, n).unwrap();
        assert_eq!(result.patch.additions, n + 1);
        assert_eq!(result.line, n + 1);
        assert!(focused(&result).text.ends_with("+last"));
        assert!(result.patch.lines.len() <= PREVIEW_LINES);
        assert!(result.patch.lines[0].text.contains("omitted"));
    }
}
