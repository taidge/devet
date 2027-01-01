//! Line anchors for all merge inputs, computed once per captured index.
use crate::{
    merge::{Conflict, Merge},
    merge_compare::{Lines, diff, separators},
};
use similar::{DiffOp, DiffTag};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Automatic {
    pub side: usize,
    /// All public ranges are one-based and half-open, including insertions.
    pub range: Range<usize>,
    pub base: Range<usize>,
    pub other: Range<usize>,
    pub original: Option<Range<usize>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Source<'a> {
    pub line: Option<usize>,
    pub before: &'a str,
    pub body: &'a str,
    pub after: &'a str,
}

#[derive(Debug, Default)]
pub struct Sources {
    locations: [Vec<Location>; 3],
    pub automatic: Vec<Automatic>,
}

#[derive(Debug)]
pub(super) struct Location {
    pub start: usize,
    pub len: usize,
    pub exact: bool,
    bytes: Range<usize>,
}

fn body(block: &Conflict, side: usize) -> Option<&str> {
    match side {
        0 => Some(&block.current),
        1 => block.base.as_deref(),
        2 => Some(&block.incoming),
        _ => None,
    }
}

impl Sources {
    pub(super) fn new(
        original: &str,
        blocks: &mut [Conflict],
        current: &str,
        base: Option<&str>,
        incoming: &str,
    ) -> Self {
        let raw = [current, base.unwrap_or_default(), incoming];
        let lines = raw.map(Lines::new);
        let left = project(original, blocks, 0, raw[0], &lines[0]).unwrap_or_default();
        let right = project(original, blocks, 2, raw[2], &lines[2]).unwrap_or_default();
        let mut automatic = vec![];
        let mut middle = Projection::default();
        if base.is_some() {
            if let Some(a) = align(&lines[1], &lines[0])
                && let Some(b) = align(&lines[1], &lines[2])
            {
                automatic = single_sided(&lines, &left, &right, &a, &b);
                if !automatic.is_empty() && blocks.iter().any(|c| c.base.is_none()) {
                    recover(original, blocks, &lines[1], (&left, &a), (&right, &b));
                }
            }
            middle = project(original, blocks, 1, raw[1], &lines[1]).unwrap_or_default();
        }
        Self {
            locations: [left.locations, middle.locations, right.locations],
            automatic,
        }
    }

    pub(super) fn location(&self, index: usize, side: usize) -> Option<&Location> {
        self.locations.get(side)?.get(index)
    }

    /// The marker text is what accepting this side will insert. The context
    /// is borrowed from the real index stage and keeps its original endings.
    pub fn view<'a>(&self, file: &'a Merge, index: usize, side: usize) -> Source<'a> {
        let Some(body) = file.conflicts.get(index).and_then(|c| body(c, side)) else {
            return Source::default();
        };
        let fallback = Source {
            body,
            ..Source::default()
        };
        let Some(at) = self.location(index, side).filter(|at| at.exact) else {
            return fallback;
        };
        let stage = match side {
            0 => file.current_text.as_str(),
            1 => file.base_text.as_deref().unwrap_or_default(),
            _ => file.incoming_text.as_str(),
        };
        let (Some(before), Some(after)) = (stage.get(..at.bytes.start), stage.get(at.bytes.end..))
        else {
            return fallback;
        };
        Source {
            line: Some(at.start + 1),
            before: before.strip_prefix('\u{feff}').unwrap_or(before),
            body,
            after,
        }
    }
}

// Temporary maps for translating unchanged passages from the selected stage
// back to the marker file. Drop them after classifying automatic changes.
#[derive(Default)]
struct Projection {
    locations: Vec<Location>,
    ops: Vec<DiffOp>,
    reliable: Vec<Range<usize>>,
    gaps: Vec<(Range<usize>, usize)>,
}

fn count(text: &str) -> usize {
    separators(text) + usize::from(!text.is_empty() && !text.ends_with(['\r', '\n']))
}

fn align(old: &Lines, new: &Lines) -> Option<Vec<DiffOp>> {
    if old.text == new.text {
        return Some(vec![DiffOp::Equal {
            old_index: 0,
            new_index: 0,
            len: old.len(),
        }]);
    }
    let deadline = Instant::now() + Duration::from_millis(200);
    let ops = diff(old, new, 0..old.len(), 0..new.len(), deadline).ok()?;
    // A timed-out Myers alignment is an approximation, not a source anchor.
    (Instant::now() < deadline).then_some(ops)
}

// With ordinary two-way markers the surrounding text may already contain
// edits from both sides. Recover a missing ancestor only if the independently
// aligned stage changes agree on exactly the same old range, bounded by
// unambiguous context on both sides. Never infer a slice by substring search.
fn recover(
    original: &str,
    blocks: &mut [Conflict],
    base: &Lines,
    left: (&Projection, &[DiffOp]),
    right: (&Projection, &[DiffOp]),
) {
    fn span(input: (&Projection, &[DiffOp]), index: usize) -> Option<Range<usize>> {
        let (projection, ops) = input;
        let at = projection.locations.get(index).filter(|at| at.exact)?;
        let i = ops.partition_point(|op| op.new_range().start < at.start);
        let op = ops.get(i)?;
        if op.tag() == DiffTag::Equal || op.new_range() != (at.start..at.start + at.len) {
            return None;
        }
        Some(op.old_range())
    }
    // Limit the temporary uniqueness table independently of the byte limit.
    if base.len() > 200_000 {
        return;
    }
    let mut occurrences = std::collections::HashMap::new();
    for i in 0..base.len() {
        *occurrences.entry(&base[i]).or_insert(0usize) += 1;
    }
    let mut end = 0;
    for (i, block) in blocks.iter_mut().enumerate() {
        if block.base.is_some() {
            continue;
        }
        let Some(range) = span(left, i) else { continue };
        if span(right, i).as_ref() != Some(&range)
            || range.start < end
            || (range.start > 0 && occurrences[&base[range.start - 1]] != 1)
            || (range.end < base.len() && occurrences[&base[range.end]] != 1)
        {
            continue;
        }
        let crlf = original[block.range.clone()]
            .split_once('\n')
            .is_some_and(|(opening, _)| opening.ends_with('\r'));
        end = range.end;
        let mut value = String::new();
        for line in range {
            value.push_str(&base[line]);
        }
        block.base = Some(if crlf {
            value.replace('\n', "\r\n")
        } else {
            value
        });
    }
}

// An inserted/deleted run may slide into neighbouring identical lines without
// changing the diff cost. Those lines have no unique source coordinate.
fn reliable_runs(ops: &[DiffOp], projected: &Lines, stage: &Lines) -> Vec<Range<usize>> {
    let mut runs: Vec<_> = ops.iter().map(DiffOp::old_range).collect();
    for (i, op) in ops.iter().enumerate() {
        let (lines, change) = match op.tag() {
            DiffTag::Insert => (stage, op.new_range()),
            DiffTag::Delete => (projected, op.old_range()),
            _ => continue,
        };
        if i > 0 && ops[i - 1].tag() == DiffTag::Equal {
            let run = &mut runs[i - 1];
            let mut n = 1;
            while run.start < run.end && lines[change.start - n] == lines[change.end - n] {
                run.end -= 1;
                n += 1;
            }
        }
        if ops.get(i + 1).is_some_and(|op| op.tag() == DiffTag::Equal) {
            let run = &mut runs[i + 1];
            let mut n = 0;
            while run.start < run.end && lines[change.start + n] == lines[change.end + n] {
                run.start += 1;
                n += 1;
            }
        }
    }
    runs
}

fn project(
    original: &str,
    blocks: &[Conflict],
    side: usize,
    raw: &str,
    stage: &Lines,
) -> Option<Projection> {
    let mut text = String::with_capacity(original.len());
    let mut locations = Vec::with_capacity(blocks.len());
    let mut gaps = Vec::with_capacity(blocks.len() + 1);
    let (mut pos, mut line, mut marked) = (0, 0, 0);
    for block in blocks {
        let gap = original.get(pos..block.range.start)?;
        let gap_lines = separators(gap);
        gaps.push((line..line + gap_lines, marked));
        text.push_str(gap);
        line += gap_lines;
        let body = body(block, side);
        let value = body.unwrap_or_default();
        let len = count(value);
        locations.push(Location {
            start: line,
            len,
            exact: body.is_some(),
            bytes: 0..0,
        });
        text.push_str(value);
        line += len;
        marked += gap_lines + separators(original.get(block.range.clone())?);
        pos = block.range.end;
    }
    let tail = original.get(pos..)?;
    gaps.push((line..line + count(tail), marked));
    text.push_str(tail);
    // Git inserts a newline before a closing marker even if that input
    // ended mid-line. Remove only that synthetic terminator for alignment.
    if tail.is_empty()
        && !stage.text.ends_with('\n')
        && !stage.text.is_empty()
        && let Some(last) = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix(['\n', '\r']))
        && !last.ends_with(['\r', '\n'])
    {
        text.truncate(last.len());
    }
    let projected = Lines::new(&text);
    let ops = align(&projected, stage).unwrap_or_default();
    let reliable = reliable_runs(&ops, &projected, stage);
    // Byte offsets refer to the original stage, never its normalized copy.
    let mut starts = Vec::with_capacity(stage.len() + 2);
    starts.push(if raw.starts_with('\u{feff}') { 3u32 } else { 0 });
    for (i, byte) in raw.bytes().enumerate() {
        if byte == b'\n' || (byte == b'\r' && raw.as_bytes().get(i + 1) != Some(&b'\n')) {
            starts.push((i + 1) as u32);
        }
    }
    starts.push(raw.len() as u32);
    for at in &mut locations {
        let start = at.start;
        let cursor = ops.partition_point(|op| op.old_range().end <= start);
        let next = ops.get(cursor);
        let prev = cursor.checked_sub(1).map(|i| &ops[i]);
        let (mapped, exact) = match next {
            Some(op) if op.tag() == DiffTag::Equal => {
                let old = op.old_range();
                let position = op.new_range().start + (start - old.start);
                let ambiguous = at.len == 0
                    && prev.is_some_and(|p| {
                        p.tag() == DiffTag::Insert && p.old_range().start == start
                    });
                (
                    position,
                    reliable[cursor].start <= start
                        && start + at.len <= reliable[cursor].end
                        && !ambiguous,
                )
            }
            Some(op) => (op.new_range().start, false),
            None => (
                stage.len(),
                start == projected.len()
                    && at.len == 0
                    && (prev.is_some_and(|p| p.tag() == DiffTag::Equal)
                        || (projected.len() == 0 && stage.len() == 0)),
            ),
        };
        at.start = mapped;
        at.exact &= exact && mapped + at.len <= stage.len();
        if at.exact {
            at.bytes = starts[mapped] as usize..starts[mapped + at.len] as usize;
        }
    }
    Some(Projection {
        locations,
        ops,
        reliable,
        gaps,
    })
}

fn numbered(range: Range<usize>) -> Range<usize> {
    range.start + 1..range.end + 1
}

impl Projection {
    fn original(&self, range: &Range<usize>) -> Option<Range<usize>> {
        let i = self
            .ops
            .partition_point(|op| op.new_range().end <= range.start);
        let i = i.min(self.ops.len().saturating_sub(1));
        let op = self.ops.get(i)?;
        let stage = op.new_range();
        if op.tag() != DiffTag::Equal || range.start < stage.start || range.end > stage.end {
            return None;
        }
        let line = op.old_range().start + (range.start - stage.start);
        if line < self.reliable[i].start || line + range.len() > self.reliable[i].end {
            return None;
        }
        let j = self.gaps.partition_point(|(gap, _)| gap.end < line);
        let (gap, marked) = self.gaps.get(j)?;
        if line < gap.start || line + range.len() > gap.end {
            return None;
        }
        let start = marked + (line - gap.start);
        Some(numbered(start..start + range.len()))
    }
}

fn single_sided(
    lines: &[Lines; 3],
    left: &Projection,
    right: &Projection,
    a: &[DiffOp],
    b: &[DiffOp],
) -> Vec<Automatic> {
    let mut changes = vec![];
    for (side, ops, opposite, projection) in [(0, a, b, left), (2, b, a, right)] {
        for op in ops.iter().filter(|op| op.tag() != DiffTag::Equal) {
            let base = op.old_range();
            let range = op.new_range();
            // A repeated line may admit several identical insert/delete
            // alignments. Don't assign such an edit an arbitrary coordinate.
            if let Some((text, span)) = match op.tag() {
                DiffTag::Insert => Some((&lines[side], &range)),
                DiffTag::Delete => Some((&lines[1], &base)),
                _ => None,
            } && ((span.start > 0 && text[span.start - 1] == text[span.end - 1])
                || (span.end < text.len() && text[span.start] == text[span.end]))
            {
                continue;
            }
            // RSCode groups base ranges that touch. The entire change must
            // lie in an unchanged run of the opposite stage, away from edits.
            let i = opposite.partition_point(|op| op.old_range().end <= base.start);
            let Some(other) = opposite.get(i).or_else(|| opposite.last()) else {
                continue;
            };
            let equal = other.old_range();
            if other.tag() != DiffTag::Equal
                || equal.start > base.start
                || equal.end < base.end
                || (equal.start == base.start && (equal.start != 0 || other.new_range().start != 0))
                || (equal.end == base.end
                    && (equal.end != lines[1].len()
                        || other.new_range().end != lines[2 - side].len()))
            {
                continue;
            }
            let Some(original) = projection.original(&range) else {
                continue;
            };
            let start = other.new_range().start + (base.start - equal.start);
            changes.push(Automatic {
                side,
                original: Some(original),
                range: numbered(range),
                other: numbered(start..start + base.len()),
                base: numbered(base),
            });
        }
    }
    changes.sort_unstable_by_key(|m| m.base.start);
    changes
}
