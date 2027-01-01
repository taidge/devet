//! Independent merge preview using raw UTF-8 offsets, preserving BOM and line endings.
use crate::kernel::{TAB, at_column, next, prev, snap, width};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub anchor: usize,
    pub head: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replacement {
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Debug)]
pub struct ResultBuffer {
    raw: String,
    cursor: Cursor,
    desired_column: Option<usize>,
    // Includes the first editable byte and the empty line after a final EOL.
    starts: Vec<usize>,
    default_ending: &'static str,
}

fn breaks(bytes: &[u8], span: Range<usize>) -> impl Iterator<Item = usize> + '_ {
    span.filter_map(move |i| match bytes[i] {
        b'\n' => Some(i + 1),
        b'\r' if bytes.get(i + 1) != Some(&b'\n') => Some(i + 1),
        _ => None,
    })
}

fn ending_before(bytes: &[u8], start: usize) -> &'static str {
    if bytes[start - 1] == b'\r' {
        "\r"
    } else if start >= 2 && bytes[start - 2] == b'\r' {
        "\r\n"
    } else {
        "\n"
    }
}

impl ResultBuffer {
    pub fn new(raw: String) -> Self {
        let first = if raw.starts_with('\u{feff}') { 3 } else { 0 };
        let mut starts = vec![first];
        starts.extend(breaks(raw.as_bytes(), first..raw.len()));
        let default_ending = starts
            .get(1)
            .map_or("\n", |&at| ending_before(raw.as_bytes(), at));
        Self {
            raw,
            starts,
            default_ending,
            desired_column: None,
            cursor: Cursor {
                anchor: first,
                head: first,
            },
        }
    }

    pub fn text(&self) -> &str {
        &self.raw
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    fn clamp(&self, byte: usize) -> usize {
        snap(
            &self.raw,
            self.raw.floor_char_boundary(byte).max(self.starts[0]),
        )
    }

    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor = Cursor {
            anchor: self.clamp(cursor.anchor),
            head: self.clamp(cursor.head),
        };
        self.desired_column = None;
    }

    fn selection(&self) -> Range<usize> {
        let Cursor { anchor, head } = self.cursor;
        anchor.min(head)..anchor.max(head)
    }

    pub fn selected(&self) -> &str {
        &self.raw[self.selection()]
    }

    pub fn line(&self, at: usize) -> usize {
        self.starts.partition_point(|&start| start <= at).max(1)
    }

    /// Indexed result rows, without line terminators, including a trailing
    /// empty row. Skipping to a distant page does not rescan the document.
    pub fn lines(&self) -> impl ExactSizeIterator<Item = (usize, &str)> {
        self.starts
            .iter()
            .enumerate()
            .map(|(i, &start)| (start, &self.raw[start..self.line_end(i + 1)]))
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.starts
            .get(line.saturating_sub(1))
            .copied()
            .unwrap_or(self.raw.len())
    }

    fn line_end(&self, line: usize) -> usize {
        self.starts.get(line).map_or(self.raw.len(), |&next| {
            next - ending_before(self.raw.as_bytes(), next).len()
        })
    }

    fn ending(&self, at: usize) -> &'static str {
        // Prefer this line's terminator. The final line borrows its predecessor's.
        let i = self.line(at).min(self.starts.len() - 1);
        if i == 0 {
            self.default_ending
        } else {
            ending_before(self.raw.as_bytes(), self.starts[i])
        }
    }

    fn left(&self, word: bool) -> usize {
        let h = self.cursor.head;
        let first = self.starts[0];
        let previous = prev(&self.raw, h).max(first);
        if !word {
            return previous;
        }
        let at = self.raw[first..h]
            .split_word_bound_indices()
            .rev()
            .find(|(_, w)| !w.trim().is_empty())
            .map_or(first, |(p, _)| first + p);
        self.clamp(at).min(previous)
    }

    fn right(&self, word: bool) -> usize {
        let h = self.cursor.head;
        if !word {
            return next(&self.raw, h);
        }
        let at = self.raw[h..]
            .split_word_bound_indices()
            .find(|(_, w)| !w.trim().is_empty())
            .map_or(self.raw.len(), |(p, w)| h + p + w.len());
        self.clamp(at)
    }

    pub fn navigate(&mut self, key: &str, shift: bool, ctrl: bool) {
        let Cursor { head, anchor } = self.cursor;
        let line = self.line(head);
        let start = self.line_start(line);
        let collapse = !shift && !ctrl && anchor != head;
        let mut desired = None;
        let at = match key {
            "selectAll" => {
                self.set_cursor(Cursor {
                    anchor: self.starts[0],
                    head: self.raw.len(),
                });
                return;
            }
            "left" if collapse => head.min(anchor),
            "right" if collapse => head.max(anchor),
            "left" => self.left(ctrl),
            "right" => self.right(ctrl),
            "home" if ctrl => self.starts[0],
            "end" if ctrl => self.raw.len(),
            "home" => {
                let body = &self.raw[start..self.line_end(line)];
                let code = start + body.len() - body.trim_start_matches([' ', '\t']).len();
                if code == head { start } else { code }
            }
            "end" => self.line_end(line),
            "up" | "down" | "pageUp" | "pageDown" => {
                let col = self
                    .desired_column
                    .unwrap_or_else(|| self.raw[start..head].graphemes(true).map(width).sum());
                desired = Some(col);
                let count = if matches!(key, "pageUp" | "pageDown") {
                    10
                } else {
                    1
                };
                let target = if matches!(key, "up" | "pageUp") {
                    line.saturating_sub(count).max(1)
                } else {
                    (line + count).min(self.starts.len())
                };
                let from = self.line_start(target);
                from + at_column(&self.raw[from..self.line_end(target)], col, width)
            }
            _ => return,
        };
        let head = self.clamp(at);
        self.cursor = Cursor {
            head,
            anchor: if shift { anchor } else { head },
        };
        self.desired_column = desired;
    }

    /// Plan the user's change without touching the result or its conflict ranges.
    pub fn edit(&self, key: &str, input: &str, ctrl: bool) -> Option<Replacement> {
        let mut range = self.selection();
        let text = match key {
            "insert" | "paste" if !input.is_empty() => {
                if input.contains(['\r', '\n']) {
                    input
                        .replace("\r\n", "\n")
                        .replace('\r', "\n")
                        .replace('\n', self.ending(range.start))
                } else {
                    input.to_owned()
                }
            }
            "enter" => {
                let start = self.line_start(self.line(range.start));
                let prefix = &self.raw[start..range.start];
                let indent = prefix.len() - prefix.trim_start_matches([' ', '\t']).len();
                format!("{}{}", self.ending(range.start), &prefix[..indent])
            }
            "tab" => TAB.to_owned(),
            "cut" | "delete" | "backspace" => {
                if range.is_empty() {
                    match key {
                        "backspace" => range.start = self.left(ctrl),
                        "delete" => range.end = self.right(ctrl),
                        _ => return None,
                    }
                }
                String::new()
            }
            _ => return None,
        };
        // Replacing a selection with identical text still collapses the
        // selection. The workbench skips the history entry in that case.
        (!range.is_empty() || !text.is_empty()).then_some(Replacement { range, text })
    }

    /// Commit a raw, already composed result as one undoable splice. Trim
    /// common bytes only at UTF-8 boundaries, without normalizing line endings.
    /// An empty inverse can still accompany a change of conflict decisions.
    pub fn replace_result(&mut self, result: &str) -> Result<Replacement, String> {
        let start = self
            .raw
            .bytes()
            .zip(result.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let start = self.raw.floor_char_boundary(start);
        let suffix = self.raw[start..]
            .bytes()
            .rev()
            .zip(result[start..].bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let end = self.raw.ceil_char_boundary(self.raw.len() - suffix);
        let keep = self.raw.len() - end;
        self.apply(Replacement {
            range: start..end,
            text: result[start..result.len() - keep].to_owned(),
        })
    }

    /// Replaying an inverse may split a grapheme or CRLF formed by the edit.
    /// Validate raw UTF-8 boundaries here and snap only the visible caret.
    pub fn apply(&mut self, change: Replacement) -> Result<Replacement, String> {
        let Replacement { range, text } = change;
        if range.start < self.starts[0] {
            return Err("Cannot replace the merge result's byte order mark".into());
        }
        let old = self
            .raw
            .get(range.clone())
            .ok_or("Invalid merge result edit range")?
            .to_owned();
        let tail = range.start + text.len();
        let inverse = Replacement {
            range: range.start..tail,
            text: old,
        };

        // Only the byte before the splice can change from a standalone CR
        // to part of CRLF (or vice versa). Keep the remaining index intact.
        let left = range.start.saturating_sub(1).max(self.starts[0]);
        let right = range.end;
        let first = self.starts.partition_point(|&p| p <= left);
        let after = self.starts.partition_point(|&p| p <= right);
        self.raw.replace_range(range, &text);
        if right != tail {
            for start in &mut self.starts[after..] {
                *start = *start - right + tail;
            }
        }
        self.starts
            .splice(first..after, breaks(self.raw.as_bytes(), left..tail));
        let head = self.clamp(tail);
        self.cursor = Cursor { anchor: head, head };
        self.desired_column = None;
        Ok(inverse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caret(at: usize) -> Cursor {
        Cursor {
            head: at,
            anchor: at,
        }
    }

    fn edit(buffer: &mut ResultBuffer, key: &str, input: &str) -> Replacement {
        let change = buffer.edit(key, input, false).unwrap();
        buffer.apply(change).unwrap()
    }

    #[test]
    fn replacing_a_result_trims_only_whole_code_points_and_round_trips_exact_bytes() {
        // The two pairs of distinct scalars have a common byte prefix and
        // suffix respectively, neither of which is a legal splice boundary.
        let before = "\u{feff}header\n众\r\ná\rtail";
        let after = "\u{feff}header\n传\nġ\rtail";
        let mut buffer = ResultBuffer::new(before.into());
        let undo = buffer.replace_result(after).unwrap();
        assert_eq!(undo.text, "众\r\ná");
        assert_eq!(&buffer.text()[undo.range.clone()], "传\nġ");
        let redo = buffer.apply(undo).unwrap();
        assert_eq!(buffer.text(), before);
        buffer.apply(redo).unwrap();
        assert_eq!(buffer.text(), after);
        let empty = buffer.replace_result(after).unwrap();
        assert!(empty.range.is_empty() && empty.text.is_empty());
        assert!(buffer.replace_result("missing BOM").is_err());
        assert_eq!(buffer.text(), after);
    }

    #[test]
    fn bom_is_excluded_from_selection_and_survives_cut_and_undo() {
        let raw = "\u{feff}ab\r\n文\n";
        let mut buffer = ResultBuffer::new(raw.into());
        assert_eq!(buffer.cursor(), caret(3));
        assert_eq!(buffer.line_start(0), 3);
        assert_eq!(buffer.line_start(1), 3);
        assert_eq!(buffer.line_start(2), 7);
        assert_eq!(buffer.line_start(3), raw.len());
        assert_eq!(buffer.line(0), 1);
        assert_eq!(buffer.line(6), 1);
        assert_eq!(buffer.line(7), 2);
        assert_eq!(buffer.line(usize::MAX), 3);
        assert!(buffer.edit("backspace", "", true).is_none());
        buffer.set_cursor(Cursor {
            anchor: usize::MAX,
            head: 0,
        });
        assert_eq!(buffer.selected(), "ab\r\n文\n");
        let inverse = edit(&mut buffer, "cut", "");
        assert_eq!(buffer.text(), "\u{feff}");
        assert_eq!(buffer.cursor(), caret(3));
        assert!(buffer.edit("delete", "", false).is_none());
        buffer.apply(inverse).unwrap();
        assert_eq!(buffer.text(), raw);
        buffer.navigate("selectAll", false, true);
        assert_eq!(
            buffer.cursor(),
            Cursor {
                anchor: 3,
                head: raw.len()
            }
        );
    }

    #[test]
    fn cursor_selection_and_deletion_never_split_a_cluster_or_crlf() {
        let family = "👩‍💻";
        let raw = format!("{family}e\u{301}\r\nZ");
        let mut buffer = ResultBuffer::new(raw.clone());
        buffer.set_cursor(caret(1));
        assert_eq!(buffer.cursor(), caret(0));
        buffer.navigate("right", false, false);
        assert_eq!(buffer.cursor(), caret(family.len()));
        buffer.navigate("right", true, false);
        assert_eq!(buffer.selected(), "e\u{301}");
        buffer.navigate("right", false, false);
        assert!(buffer.selected().is_empty());
        let inverse = edit(&mut buffer, "delete", "");
        assert_eq!(inverse.text, "\r\n");
        assert_eq!(buffer.line(buffer.text().len()), 1);
        buffer.apply(inverse).unwrap();
        buffer.set_cursor(caret(raw.find('\n').unwrap()));
        assert_eq!(buffer.cursor(), caret(raw.len() - 1));
        buffer.navigate("left", false, false);
        assert_eq!(edit(&mut buffer, "backspace", "").text, "e\u{301}");
        assert_eq!(edit(&mut buffer, "backspace", "").text, family);
        assert_eq!(buffer.text(), "\r\nZ");
    }

    #[test]
    fn vertical_motion_preserves_visual_column_across_short_lines_and_pages() {
        let mut buffer = ResultBuffer::new("\t界🙂\r\nx\n12345678!\rABCDE".into());
        buffer.navigate("end", false, false);
        let first = buffer.cursor().head;
        buffer.navigate("down", true, false);
        assert_eq!(buffer.selected(), "\r\nx");
        buffer.navigate("down", true, false);
        assert_eq!(
            buffer.cursor(),
            Cursor {
                anchor: first,
                head: buffer.line_start(3) + 8
            }
        );
        buffer.navigate("up", false, false);
        buffer.navigate("up", false, false);
        assert_eq!(buffer.cursor(), caret(first));
        buffer.navigate("home", false, false);
        assert_eq!(buffer.cursor(), caret(1));
        buffer.navigate("home", false, false);
        assert_eq!(buffer.cursor(), caret(0));

        let mut pages = ResultBuffer::new("abcdef\n".repeat(15));
        pages.set_cursor(caret(3));
        pages.navigate("pageDown", false, false);
        assert_eq!(pages.cursor(), caret(pages.line_start(11) + 3));
        pages.navigate("pageUp", false, false);
        assert_eq!(pages.cursor(), caret(3));
        pages.navigate("end", false, true);
        pages.navigate("home", true, true);
        assert_eq!(pages.selected(), pages.text());
    }

    #[test]
    fn word_deletion_and_navigation_use_the_same_boundaries() {
        let mut buffer = ResultBuffer::new("one   two\r\n三".into());
        buffer.navigate("right", false, true);
        assert_eq!(buffer.cursor(), caret(3));
        assert_eq!(buffer.edit("delete", "", true).unwrap().range, 3..9);
        buffer.navigate("right", false, true);
        assert_eq!(buffer.edit("backspace", "", true).unwrap().range, 6..9);
        buffer.navigate("left", true, true);
        assert_eq!(buffer.selected(), "two");
        let same = buffer.edit("insert", "two", false).unwrap();
        assert_eq!(same.range, 6..9);
        buffer.navigate("left", false, false);
        assert_eq!(buffer.cursor(), caret(6));
        buffer.navigate("left", false, true);
        assert_eq!(buffer.cursor(), caret(0));
    }

    #[test]
    fn paste_and_enter_reuse_local_endings_without_rewriting_other_lines() {
        let raw = "  a\r\nb\nc\rd";
        let mut buffer = ResultBuffer::new(raw.into());
        buffer.navigate("end", false, false);
        let undo = edit(&mut buffer, "enter", "");
        assert_eq!(buffer.text(), "  a\r\n  \r\nb\nc\rd");
        buffer.apply(undo).unwrap();
        buffer.set_cursor(caret(buffer.line_start(2)));
        let undo = edit(&mut buffer, "insert", "X\rY\r\nZ\n");
        assert_eq!(buffer.text(), "  a\r\nX\nY\nZ\nb\nc\rd");
        buffer.apply(undo).unwrap();
        buffer.navigate("end", false, true);
        edit(&mut buffer, "enter", "");
        edit(&mut buffer, "tab", "");
        assert_eq!(buffer.text(), format!("{raw}\r    "));
    }

    #[test]
    fn inverse_is_exact_even_when_the_splice_joins_clusters_or_line_endings() {
        for (before, change, after, visible_head) in [
            (
                "e",
                Replacement {
                    range: 1..1,
                    text: "\u{301}".into(),
                },
                "e\u{301}",
                3,
            ),
            (
                "\u{301}",
                Replacement {
                    range: 0..0,
                    text: "e".into(),
                },
                "e\u{301}",
                3,
            ),
            (
                "x\ry\nz",
                Replacement {
                    range: 2..3,
                    text: String::new(),
                },
                "x\r\nz",
                3,
            ),
        ] {
            let mut buffer = ResultBuffer::new(before.into());
            let inverse = buffer.apply(change.clone()).unwrap();
            assert_eq!(buffer.text(), after);
            assert_eq!(buffer.cursor(), caret(visible_head));
            let redo = buffer.apply(inverse).unwrap();
            assert_eq!(buffer.text(), before);
            assert_eq!(redo, change);
            buffer.apply(redo).unwrap();
            assert_eq!(buffer.text(), after);
        }
    }

    #[test]
    fn invalid_edits_leave_bytes_cursor_and_index_untouched() {
        let raw = "\u{feff}界\r\n";
        let mut buffer = ResultBuffer::new(raw.into());
        for (start, end) in [(0, 3), (2, 2), (3, 4), (4, 6), (7, 6), (3, usize::MAX)] {
            assert!(
                buffer
                    .apply(Replacement {
                        range: start..end,
                        text: "bad".into()
                    })
                    .is_err()
            );
        }
        assert_eq!(buffer.text(), raw);
        assert_eq!(buffer.cursor(), caret(3));
        assert_eq!(buffer.line_start(2), raw.len());
    }

    #[test]
    fn incremental_line_starts_match_a_fresh_scan_at_both_splice_boundaries() {
        let original = "\u{feff}\rx\n\r\n文\r\r\n";
        let mut buffer = ResultBuffer::new(original.into());
        let starts: Vec<_> = (3..=original.len())
            .filter(|&i| original.is_char_boundary(i))
            .collect();
        for &start in &starts {
            for &end in starts.iter().filter(|&&i| i >= start) {
                for text in ["", "\n", "\r", "\r\n", "\n文\r"] {
                    let undo = buffer
                        .apply(Replacement {
                            range: start..end,
                            text: text.into(),
                        })
                        .unwrap();
                    let fresh = ResultBuffer::new(buffer.text().to_owned());
                    assert_eq!(buffer.starts, fresh.starts, "{start}..{end} -> {text:?}");
                    buffer.apply(undo).unwrap();
                    assert_eq!(buffer.text(), original);
                    assert_eq!(buffer.starts, ResultBuffer::new(original.into()).starts);
                }
            }
        }
    }
}
