//! Build view-only alignment zones. Keep context on each side of the active
//! block separate: even identical text cannot pull a hunk across its boundary.
use super::*;
use crate::git::{merge::marker, merge_alignment::align, merge_ranges::Resolution};
use devet_editor::merge_inline::highlights;
use scrolling::Grid;

type Positions = [Option<usize>; 4];

#[derive(Default)]
struct Screen {
    inputs: [Vec<Row>; 3],
    slots: Vec<Slot>,
    grid: Grid,
}

fn partition(rows: &[Row]) -> [Range<usize>; 3] {
    let body = |row: &Row| matches!(row.mark, "" | "merge-empty");
    let start = rows.iter().position(body).unwrap_or(rows.len());
    let end = start + rows[start..].iter().take_while(|r| body(r)).count();
    [0..start, start..end, end..rows.len()]
}

fn build(
    inputs: [Vec<Row>; 3],
    result: &[&str],
    body: Range<usize>,
    linked: bool,
    columns: bool,
    show_base: bool,
) -> Screen {
    let mut screen = Screen::default();
    screen.grid.linked = linked;
    let ranges = inputs.each_ref().map(|rows| partition(rows));
    let regions = [0..body.start, body.clone(), body.end..result.len()];
    let mut common = 0;
    for (part, range) in regions.into_iter().enumerate() {
        let source: [&[Row]; 3] = std::array::from_fn(|i| &inputs[i][ranges[i][part].clone()]);
        let strings = source.map(|rows| {
            rows.iter()
                .map(|r| {
                    if r.mark == "merge-empty" {
                        ""
                    } else {
                        r.text.as_str()
                    }
                })
                .collect::<Vec<_>>()
        });
        let lines = [
            strings[0].as_slice(),
            strings[1].as_slice(),
            strings[2].as_slice(),
            &result[range.clone()],
        ];
        // A page away from this hunk keeps an independent result viewport.
        // Never project arbitrary edits onto unrelated lines in the inputs.
        let mut alignment = align([
            lines[0],
            lines[1],
            lines[2],
            if linked { lines[3] } else { &[] },
        ]);
        if !linked {
            alignment.extend((0..range.len()).map(|i| [None, None, None, Some(i)]));
        }
        // A raw diff3 block repeats the base and incoming arms below the
        // aligned current arm. Use an unambiguous match to colour their
        // changed bytes without repeating the input lines on screen.
        let mut repeated = std::collections::HashMap::new();
        if part == 1 && linked && lines[3].iter().any(|line| marker(line).is_some()) {
            for &row in &alignment {
                for i in 0..3 {
                    if let Some(k) = row[i]
                        && source[i][k].mark == ""
                    {
                        repeated
                            .entry(lines[i][k])
                            .and_modify(|entry| {
                                if *entry != Some(row) {
                                    *entry = None;
                                }
                            })
                            .or_insert(Some(row));
                    }
                }
            }
        }
        for positions in alignment {
            let [left, base, right, draft]: Positions = positions;
            let input = left.is_some() || right.is_some() || (show_base && base.is_some());
            if !input && draft.is_none() {
                continue;
            }
            let mut compare = positions;
            if let [None, None, None, Some(r)] = positions
                && let Some(Some(matched)) = repeated.get(lines[3][r])
            {
                compare[..3].copy_from_slice(&matched[..3]);
            }
            let text: [Option<&str>; 4] = std::array::from_fn(|i| {
                let index = compare[i]?;
                if i < 3 && matches!(source[i][index].mark, "merge-empty" | "merge-unmapped") {
                    return None;
                }
                Some(lines[i][index])
            });
            let auto = (0..3).any(|i| {
                positions[i]
                    .is_some_and(|k| matches!(source[i][k].mark, "merge-auto" | "merge-auto-base"))
            });
            let edited_context = linked
                && text[0].is_some()
                && text[0] == text[1]
                && text[1] == text[2]
                && text[3].is_some()
                && text[3] != text[1];
            let mut spans = if (part == 1 || auto || edited_context) && (input || linked) {
                highlights(text)
            } else {
                Default::default()
            };
            let pad = columns && linked;
            if input || pad {
                screen.grid.sources.push(common);
                for i in 0..3 {
                    if i == 1 && !show_base {
                        continue;
                    }
                    let mut row = positions[i]
                        .map(|j| source[i][j].clone())
                        .unwrap_or_else(|| Row::new(0, "", "merge-spacer"));
                    if positions[i].is_some() {
                        row.spans = std::mem::take(&mut spans[i]);
                    }
                    screen.inputs[i].push(row);
                }
            }
            if draft.is_some() || pad {
                if draft.is_some() {
                    screen.grid.result_rows.push(screen.slots.len());
                }
                screen.grid.result.push(common);
                screen.slots.push(Slot {
                    row: draft.map(|k| k + range.start),
                    spans: std::mem::take(&mut spans[3]),
                    badge: None,
                });
            }
            common += 1;
        }
    }
    screen
}

impl MergeUi {
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        self,
        file: &Merge,
        index: usize,
        spans: &crate::git::merge_ranges::Ranges,
        data: &ResultBuffer,
        source_page: &mut usize,
        page: &mut usize,
        cursor: Option<Cursor>,
    ) -> bool {
        let span: &Resolution = &spans.0[index];
        if let Some(c) = cursor {
            *page = (data.line(c.head) - 1) / MERGE_PAGE;
        }
        *page = (*page).min(data.lines().len().saturating_sub(1) / MERGE_PAGE);
        let first = *page * MERGE_PAGE + 1;
        let rows: Vec<_> = data
            .lines()
            .skip(first - 1)
            .take(MERGE_PAGE)
            .map(|(_, s)| s)
            .collect();
        let line = data.line(span.range.start);
        let end = if span.range.is_empty() {
            line
        } else {
            data.line(span.range.end - 1) + 1
        };
        let local = |n: usize| n.saturating_sub(first).min(rows.len());
        let body = local(line)..local(end);
        let linked = line < first + rows.len() && end.max(line + 1) > first;
        let context = if linked {
            [body.start.max(4), (rows.len() - body.end).max(4)]
        } else {
            [4, 4]
        };
        let inputs = self.sources(file, index, span.choice, source_page, context);
        self.preview(data, line..end, page, cursor, span.manual, span.resolved);
        let layout = self.layout.get_untracked();
        let mut screen = build(
            inputs,
            &rows,
            body,
            linked,
            layout.columns,
            layout.show_base && self.has_base.get_untracked(),
        );
        for (col, rows) in self.inputs.into_iter().zip(screen.inputs) {
            set(col.rows, rows);
        }
        self.mark_blocks(spans, index, data, first, &mut screen.slots);
        self.result.arrange(&screen.slots);
        self.sync.install(screen.grid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(lines: &[&str]) -> Vec<Row> {
        lines
            .iter()
            .enumerate()
            .map(|(i, s)| Row::new(i + 1, s, ""))
            .collect()
    }

    #[test]
    fn unequal_columns_keep_anchors_and_byte_offsets_in_every_layout() {
        let left = input(&["\tname=甲", "extra", "tail"]);
        let base = input(&["\tname=乙", "tail"]);
        let right = input(&["\tname=丙", "tail"]);
        let result = ["\tname=丁", "tail"];
        for columns in [false, true] {
            for show_base in [false, true] {
                let s = build(
                    [left.clone(), base.clone(), right.clone()],
                    &result,
                    0..2,
                    true,
                    columns,
                    show_base,
                );
                assert_eq!(s.inputs[0][0].spans, vec![6..9]);
                assert_eq!(s.inputs[2][1].mark, "merge-spacer");
                assert_eq!(s.inputs[2][2].number, 2);
                assert_eq!(s.inputs[1].is_empty(), !show_base);
                assert_eq!(s.slots[0].spans, vec![6..9]);
                assert_eq!(
                    s.slots.iter().filter_map(|s| s.row).collect::<Vec<_>>(),
                    vec![0, 1]
                );
                assert_eq!(
                    s.grid.result_rows,
                    if columns { vec![0, 2] } else { vec![0, 1] }
                );
            }
        }
    }

    #[test]
    fn repeated_diff3_arms_reuse_their_own_byte_ranges() {
        let s = build(
            [
                input(&["a=2 b=1"]),
                input(&["a=1 b=1"]),
                input(&["a=1 b=3"]),
            ],
            &[
                "<<<<<<< HEAD",
                "a=2 b=1",
                "||||||| ancestor",
                "a=1 b=1",
                "=======",
                "a=1 b=3",
                ">>>>>>> peer",
            ],
            0..7,
            true,
            true,
            true,
        );
        assert_eq!(s.slots[1].spans, vec![2..3]);
        assert!(s.slots[3].spans.is_empty());
        assert_eq!(s.slots[5].spans, vec![6..7]);
        assert!(s.inputs[2][5].spans.is_empty());
        assert_eq!(s.inputs[2][5].mark, "merge-spacer");
    }

    #[test]
    fn an_empty_resolution_does_not_consume_the_following_context_line() {
        let mut source = input(&["deleted"]);
        source.push(Row::new(2, "tail", "context"));
        let s = build(
            [
                source.clone(),
                source,
                vec![
                    Row::new(0, "Empty", "merge-empty"),
                    Row::new(1, "tail", "context"),
                ],
            ],
            &["tail"],
            0..0,
            true,
            true,
            true,
        );
        assert_eq!(s.slots[0], Slot::default());
        assert_eq!(s.slots[1].row, Some(0));
        assert!(s.slots[1].spans.is_empty());
        assert!(s.inputs[2][0].spans.is_empty());
        assert_eq!(s.inputs[2][1].number, 1);
    }

    #[test]
    fn separate_pages_and_hidden_ancestors_never_create_false_result_rows() {
        let s = build(
            [input(&["x"]), input(&["x", "base-only"]), input(&["x"])],
            &["elsewhere", ""],
            0..0,
            false,
            true,
            false,
        );
        assert_eq!(s.inputs[0].len(), 1);
        assert!(!s.grid.linked);
        assert_eq!(s.slots.len(), 2);
        assert!(s.slots.iter().all(|s| s.spans.is_empty()));
    }
}
