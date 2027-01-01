//! Page-local visual rows. Gaps never add lines to the result document.
use crate::merge::marker;
use std::collections::HashMap;

type Row = [Option<usize>; 4];
type Keys = [Vec<Key>; 4];

const MAX_LINES: usize = 2048;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_CELLS: usize = 128 * 1024;

/// Return each input line exactly once, in order. Align the three input
/// panes first, so editing the result cannot disturb their relative heights.
pub fn align(lines: [&[&str]; 4]) -> Vec<[Option<usize>; 4]> {
    let keys = keys(lines);
    let mut rows = Vec::new();
    for side in [1, 0, 2] {
        let indices: Vec<_> = (0..lines[side].len()).collect();
        rows = add(rows, side, &indices, keys.as_ref(), None);
    }
    let (visible, owner) = result_body(lines);
    rows = add(rows, 3, &visible, keys.as_ref(), owner);
    // Reinsert the marker lines and any secondary arms of an unhandled
    // conflict. They belong to the result only, not to a source replacement.
    if visible.len() == lines[3].len() {
        return rows;
    }
    let mut output = Vec::with_capacity(rows.len() + lines[3].len() - visible.len());
    let mut next = visible.first().copied().unwrap_or(1);
    output.extend((0..next).map(|i| single(3, i)));
    for row in rows {
        if let Some(at) = row[3] {
            output.extend((next..at).map(|i| single(3, i)));
            next = at + 1;
        }
        output.push(row);
    }
    output.extend((next..lines[3].len()).map(|i| single(3, i)));
    output
}

fn single(side: usize, i: usize) -> Row {
    let mut row = [None; 4];
    row[side] = Some(i);
    row
}

fn content(line: &str, i: usize) -> &str {
    let text = line.trim_end_matches(['\r', '\n']);
    if i == 0 {
        text.strip_prefix('\u{feff}').unwrap_or(text)
    } else {
        text
    }
}

// Raw results may still contain the complete conflict, or just the part
// visible on this page. Only claim an arm when its delimiters establish it.
fn result_body(lines: [&[&str]; 4]) -> (Vec<usize>, Option<usize>) {
    let result = lines[3];
    let marks: Vec<_> = result
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let (kind, width, _) = marker(content(line, i).trim_start_matches([' ', '\t']))?;
            Some((i, kind, width))
        })
        .collect();
    if let Some(&(open, b'<', width)) = marks.first() {
        let mut base = None;
        let mut split = None;
        let mut close = None;
        for &(at, kind, size) in &marks[1..] {
            if size != width {
                continue;
            }
            match kind {
                b'|' if split.is_none() => base = Some(at),
                b'=' => split = Some(at),
                b'>' => {
                    close = Some(at);
                    break;
                }
                _ => {}
            }
        }
        if let Some(split) = split {
            let arms = [
                (0, open + 1..base.unwrap_or(split)),
                (2, split + 1..close.unwrap_or(result.len())),
                (1, base.map_or(split, |b| b + 1)..split),
            ];
            for (side, body) in arms {
                if !lines[side].is_empty() && !body.is_empty() {
                    let mut markers = marks
                        .iter()
                        .filter(|mark| mark.2 == width && mark.0 >= body.start)
                        .peekable();
                    let visible = body
                        .clone()
                        .filter(|&i| markers.next_if(|m| m.0 == i).is_none())
                        .collect();
                    return (visible, Some(side));
                }
            }
            return (vec![], None);
        }
    }
    let mut marks = marks
        .into_iter()
        .filter(|&(_, _, width)| width >= 7)
        .peekable();
    let indices = (0..result.len())
        .filter(|&i| marks.next_if(|m| m.0 == i).is_none())
        .collect();
    (indices, None)
}

// Intern once: comparing a long, repeated line in every matrix cell
// otherwise makes the cost depend on both the grid size and the line width.
#[derive(Clone, Copy)]
struct Key {
    raw: usize,
    trimmed: usize,
}

fn keys(lines: [&[&str]; 4]) -> Option<Keys> {
    let mut remaining = MAX_LINES;
    let mut bytes = MAX_BYTES;
    for column in lines {
        remaining = remaining.checked_sub(column.len())?;
        for line in column {
            bytes = bytes.checked_sub(line.len())?;
        }
    }
    fn intern<'a>(ids: &mut HashMap<&'a str, usize>, s: &'a str) -> usize {
        let n = ids.len();
        *ids.entry(s).or_insert(n)
    }
    let mut ids = HashMap::from([("", 0usize)]);
    Some(lines.map(|column| {
        column
            .iter()
            .copied()
            .enumerate()
            .map(|(i, line)| {
                let raw = content(line, i);
                Key {
                    raw: intern(&mut ids, raw),
                    trimmed: intern(&mut ids, raw.trim()),
                }
            })
            .collect()
    }))
}

// Prefer unchanged anchors, then pair the replacement lines between them,
// and finally prefer a row shared by several inputs over an isolated insert.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Score(u32, u32, u32);

fn paired(mut score: Score, row: &Row, key: Key, keys: &Keys, owner: Option<usize>) -> Score {
    let mut best = 0;
    for (side, cell) in row.iter().enumerate() {
        let Some(i) = *cell else { continue };
        if owner.is_some_and(|only| only != side) {
            continue;
        }
        let previous = keys[side][i];
        let weight = if previous.trimmed != key.trimmed {
            0
        } else if key.trimmed == 0 {
            1
        } else if previous.raw == key.raw {
            8
        } else {
            4
        };
        best = best.max(weight);
        score.2 += 1 + weight;
    }
    score.0 += best;
    score.1 += 1;
    score
}

#[derive(Clone, Copy)]
enum Step {
    Pair,
    KeepRow,
    Insert,
}

fn add(
    rows: Vec<Row>,
    side: usize,
    indices: &[usize],
    keys: Option<&Keys>,
    owner: Option<usize>,
) -> Vec<Row> {
    if indices.is_empty() {
        return rows;
    }
    if rows.is_empty() {
        return indices.iter().map(|&i| single(side, i)).collect();
    }
    let width = indices.len();
    let mut path = Vec::new();
    if let Some(keys) = keys.filter(|_| rows.len() <= MAX_CELLS / width) {
        // Only the next row's scores and one byte of traceback per cell are
        // retained. Solving suffixes makes ties pair the earliest lines.
        path.resize(rows.len() * width, Step::Pair);
        let mut scores = vec![Score::default(); width + 1];
        for (r, row) in rows.iter().enumerate().rev() {
            let mut diagonal = Score::default();
            for i in (0..width).rev() {
                let down = scores[i];
                let right = scores[i + 1];
                let (mut best, mut step) = if right > down {
                    (right, Step::Insert)
                } else {
                    (down, Step::KeepRow)
                };
                if owner.is_none_or(|side| row[side].is_some()) {
                    let joined = paired(diagonal, row, keys[side][indices[i]], keys, owner);
                    if joined >= best {
                        best = joined;
                        step = Step::Pair;
                    }
                }
                diagonal = down;
                scores[i] = best;
                path[r * width + i] = step;
            }
        }
    }
    // Oversized pages use linear positional pairing, still respecting the
    // input arm and preserving every cursor-bearing result line.
    let mut output = Vec::with_capacity(rows.len().max(width));
    let (mut r, mut i) = (0, 0);
    while r < rows.len() && i < width {
        let step = if !path.is_empty() {
            path[r * width + i]
        } else if owner.is_some_and(|side| rows[r][side].is_none()) {
            Step::KeepRow
        } else {
            Step::Pair
        };
        match step {
            Step::KeepRow => {
                output.push(rows[r]);
                r += 1;
            }
            Step::Insert => {
                output.push(single(side, indices[i]));
                i += 1;
            }
            Step::Pair => {
                let mut row = rows[r];
                row[side] = Some(indices[i]);
                output.push(row);
                r += 1;
                i += 1;
            }
        }
    }
    output.extend_from_slice(&rows[r..]);
    output.extend(indices[i..].iter().map(|&i| single(side, i)));
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(lines: [&[&str]; 4]) -> Vec<Row> {
        let rows = align(lines);
        assert!(rows.iter().all(|row| row.iter().any(Option::is_some)));
        for (side, column) in lines.iter().enumerate() {
            assert!(
                rows.iter().filter_map(|row| row[side]).eq(0..column.len()),
                "lost or reordered side {side}: {rows:?}"
            );
        }
        rows
    }

    #[test]
    fn independent_insertions_stay_aligned_to_all_shared_anchors() {
        let rows = checked([
            &["first", "left", "middle", "last"],
            &["first", "middle", "last"],
            &["first", "middle", "right", "last"],
            &["first", "left", "middle", "right", "last"],
        ]);
        assert_eq!(
            rows,
            [
                [Some(0); 4],
                [Some(1), None, None, Some(1)],
                [Some(2), Some(1), Some(1), Some(2)],
                [None, None, Some(2), Some(3)],
                [Some(3), Some(2), Some(3), Some(4)],
            ]
        );
    }

    #[test]
    fn differing_replacements_pair_at_the_start_then_pad_the_shorter_side() {
        let rows = checked([&["A", "B", "C"], &["D", "E"], &["F"], &["G", "H"]]);
        assert_eq!(
            rows,
            [
                [Some(0); 4],
                [Some(1), Some(1), None, Some(1)],
                [Some(2), None, None, None],
            ]
        );
    }

    #[test]
    fn result_only_edits_never_move_the_inputs_relative_to_each_other() {
        let current = &["one", "ours", "end"][..];
        let incoming = &["one", "theirs", "end"][..];
        let base = &["one", "old", "end"][..];
        let input_rows = checked([current, base, incoming, &[]]);
        let result = &["start", "one", "manual", "end", "tail"][..];
        let rows = checked([current, base, incoming, result]);
        assert_eq!(rows[0], single(3, 0));
        assert_eq!(rows[4], single(3, 4));
        assert_eq!(rows[2], [Some(1), Some(1), Some(1), Some(2)]);
        assert!(
            rows.iter()
                .filter(|row| row[..3].iter().any(Option::is_some))
                .map(|row| &row[..3])
                .eq(input_rows.iter().map(|row| &row[..3]))
        );
    }

    #[test]
    fn unresolved_diff3_uses_current_and_leaves_markers_and_other_arms_unpaired() {
        let result = [
            "\u{feff}<<<<<<< HEAD\r\n",
            "shared\r\n",
            "ours",
            "||||||| ancestor",
            "shared",
            "base",
            "=======",
            "theirs",
            ">>>>>>> topic",
        ];
        let rows = checked([
            &["shared", "ours"],
            &["shared", "base"],
            &["theirs"],
            &result,
        ]);
        assert_eq!(rows.len(), result.len());
        assert_eq!(rows[1], [Some(0), Some(0), Some(0), Some(1)]);
        assert_eq!(rows[2], [Some(1), Some(1), None, Some(2)]);
        for index in [0, 3, 4, 5, 6, 7, 8] {
            assert_eq!(rows[index], single(3, index));
        }
    }

    #[test]
    fn empty_current_uses_incoming_and_short_custom_delimiters_remain_standalone() {
        let rows = checked([
            &[],
            &["old"],
            &["新"],
            &["<<< ours", "===", "新", ">>> topic"],
        ]);
        assert_eq!(
            rows,
            [
                single(3, 0),
                single(3, 1),
                [None, Some(0), Some(0), Some(2)],
                single(3, 3)
            ]
        );
        let rows = checked([&[], &[], &[], &["<<<<<<<", "=======", ">>>>>>>"]]);
        assert_eq!(rows, [single(3, 0), single(3, 1), single(3, 2)]);
        assert!(checked([&[], &[], &[], &[]]).is_empty());
    }

    #[test]
    fn repeated_lines_blank_text_and_no_base_use_stable_matches() {
        let rows = checked([
            &["", "same", "same", "猫\r\n"],
            &[],
            &["", "same", "猫"],
            &["", "same", "猫\n"],
        ]);
        assert_eq!(rows[0], [Some(0), None, Some(0), Some(0)]);
        assert_eq!(rows[1], [Some(1), None, Some(1), Some(1)]);
        assert_eq!(rows[2], single(0, 2));
        assert_eq!(rows[3], [Some(3), None, Some(2), Some(2)]);
    }

    #[test]
    fn page_fragments_and_manual_markers_never_pair_a_delimiter_with_input_code() {
        for result in [
            &["<<<<<<< ours", "x", "y"][..],
            &["a", "||||||| base", "x", "======= ", "b", ">>>>>>> topic"][..],
            &["a", "manual", ">>>>>>> abandoned"][..],
        ] {
            let rows = checked([&["x", "a", "b"], &["z"], &["b"], result]);
            for row in rows {
                if let Some(index) = row[3]
                    && marker(result[index]).is_some()
                {
                    assert_eq!(row, single(3, index));
                }
            }
        }
    }

    #[test]
    fn all_small_shapes_and_oversized_fallback_are_lossless() {
        let sample = ["", "same", "new", "same"];
        for n in 0usize..625 {
            let lines = std::array::from_fn(|i| &sample[..(n / 5usize.pow(i as u32)) % 5]);
            checked(lines);
        }
        let huge = vec!["row"; MAX_LINES + 1];
        let result = ["<<<<<<< HEAD", "row", "=======", "row", ">>>>>>> topic"];
        let rows = checked([&huge, &[], &["row"], &result]);
        assert_eq!(rows[0], single(3, 0));
        assert_eq!(rows[1], [Some(0), None, Some(0), Some(1)]);
        assert_eq!(rows.last(), Some(&single(3, 4)));
        let long = vec!["a"; 450];
        assert_eq!(checked([&long, &long, &long, &long]).len(), long.len());
    }
}
