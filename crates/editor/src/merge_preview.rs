//! A read-only merge snapshot. Cursor, selection, and literal matches all use
//! offsets into the same unmodified UTF-8 bytes as the merge result editor.
use crate::merge_buffer::{Cursor, ResultBuffer};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug)]
pub struct Preview {
    buffer: ResultBuffer,
    query: String,
    case_sensitive: bool,
    hits: Vec<Range<usize>>,
}

impl Preview {
    pub fn new(text: String, line: usize) -> Self {
        let mut preview = Self {
            buffer: ResultBuffer::new(text),
            query: String::new(),
            case_sensitive: false,
            hits: Vec::new(),
        };
        preview.goto(line);
        preview
    }

    pub fn buffer(&self) -> &ResultBuffer {
        &self.buffer
    }

    pub fn goto(&mut self, line: usize) {
        let line = line.clamp(1, self.buffer.lines().len());
        self.point(self.buffer.line_start(line), false);
    }

    /// Match Editor::jump for one-based DAP positions, including surrogate
    /// pairs and combining characters. Keep the cursor off the line ending.
    pub fn goto_position(&mut self, line: usize, column: usize) {
        let line = line.clamp(1, self.buffer.lines().len());
        let (start, body) = self.buffer.lines().nth(line - 1).unwrap();
        let offset =
            crate::kernel::at_column(body, column.saturating_sub(1), |g| g.encode_utf16().count());
        self.point(start + offset, false);
    }

    pub fn point(&mut self, at: usize, extend: bool) {
        let anchor = if extend {
            self.buffer.cursor().anchor
        } else {
            at
        };
        self.buffer.set_cursor(Cursor { anchor, head: at });
    }

    pub fn navigate(&mut self, key: &str, ctrl: bool, shift: bool) {
        if key == "selectLine" {
            let line = self.buffer.line(self.buffer.cursor().head);
            // Include the complete terminator, but leave the head on this line.
            self.buffer.set_cursor(Cursor {
                anchor: self.buffer.line_start(line + 1),
                head: self.buffer.line_start(line),
            });
        } else {
            self.buffer.navigate(key, shift, ctrl);
        }
    }

    pub fn search(&mut self, query: &str, case_sensitive: bool) {
        if self.query == query && self.case_sensitive == case_sensitive {
            return;
        }
        query.clone_into(&mut self.query);
        self.case_sensitive = case_sensitive;
        self.hits.clear();
        if query.is_empty() {
            return;
        }
        let first = self.buffer.line_start(1);
        find(
            &self.buffer.text()[first..],
            query,
            case_sensitive,
            first,
            &mut self.hits,
        );
        let Cursor { head, anchor } = self.buffer.cursor();
        // Refining a query starts at the beginning of the previous match.
        self.seek(head.min(anchor), true);
    }

    fn current(&self) -> Option<usize> {
        let Cursor { head, anchor } = self.buffer.cursor();
        let at = self
            .hits
            .binary_search_by_key(&head.min(anchor), |hit| hit.start)
            .ok()?;
        (self.hits[at].end == head.max(anchor)).then_some(at)
    }

    pub fn matches(&self) -> (usize, usize) {
        (self.current().map_or(0, |i| i + 1), self.hits.len())
    }

    pub fn step(&mut self, forward: bool) {
        let at = self.current().map_or_else(
            || self.buffer.cursor().head,
            |i| {
                if forward {
                    self.hits[i].end
                } else {
                    self.hits[i].start
                }
            },
        );
        self.seek(at, forward);
    }

    fn seek(&mut self, at: usize, forward: bool) {
        if self.hits.is_empty() {
            return;
        }
        let i = self.hits.partition_point(|hit| hit.start < at);
        let hit = if forward {
            &self.hits[i % self.hits.len()]
        } else {
            &self.hits[i.checked_sub(1).unwrap_or(self.hits.len() - 1)]
        };
        self.buffer.set_cursor(Cursor {
            anchor: hit.start,
            head: hit.end,
        });
    }
}

// Expand case pairs in both directions (e.g. ẞ, ß and SS), retaining the
// source grapheme boundaries separately. Never use folded offsets as raw ones.
fn fold(text: &str, out: &mut String) {
    out.clear();
    for ch in text.chars() {
        if ch.is_ascii() {
            out.push(ch.to_ascii_uppercase());
        } else if ch == 'ı' {
            out.push(ch);
        } else {
            out.extend(ch.to_lowercase().flat_map(char::to_uppercase));
        }
    }
}

fn find(text: &str, query: &str, case_sensitive: bool, first: usize, hits: &mut Vec<Range<usize>>) {
    if text.is_empty() || case_sensitive && query.len() > text.len() {
        return;
    }
    // A common fast path: plain ASCII has no joined clusters except CRLF.
    if text.is_ascii() && query.is_ascii() && !query.starts_with('\n') && !query.ends_with('\r') {
        let mut collect = |text: &str, needle: &str| {
            hits.extend(
                text.match_indices(needle)
                    .map(|(i, s)| first + i..first + i + s.len()),
            );
        };
        if case_sensitive {
            collect(text, query);
        } else {
            collect(&text.to_ascii_lowercase(), &query.to_ascii_lowercase());
        }
        return;
    }

    // KMP scans once, including long repeating literals. A rejected partial
    // grapheme can overlap a later valid match, so keep the prefix fallback.
    let mut folded = String::new();
    let needle = if case_sensitive {
        query.as_bytes()
    } else {
        fold(query, &mut folded);
        folded.as_bytes()
    };
    let n = needle.len();
    let mut prefix = vec![0usize; n];
    for i in 1..n {
        let mut j = prefix[i - 1];
        while j > 0 && needle[j] != needle[i] {
            j = prefix[j - 1];
        }
        prefix[i] = j + usize::from(needle[j] == needle[i]);
    }
    let mut starts = vec![usize::MAX; n];
    let mut slot = 0;
    let mut matched = 0;
    let mut cluster = String::new();
    for (at, g) in text.grapheme_indices(true) {
        let bytes = if case_sensitive {
            g.as_bytes()
        } else {
            fold(g, &mut cluster);
            cluster.as_bytes()
        };
        for (i, &byte) in bytes.iter().enumerate() {
            starts[slot] = if i == 0 { first + at } else { usize::MAX };
            slot = (slot + 1) % n;
            while matched > 0 && byte != needle[matched] {
                matched = prefix[matched - 1];
            }
            matched += usize::from(byte == needle[matched]);
            if matched == n {
                if starts[slot] != usize::MAX && i + 1 == bytes.len() {
                    hits.push(starts[slot]..first + at + g.len());
                    matched = 0;
                } else {
                    matched = prefix[n - 1];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn source_position_uses_utf16_without_splitting_clusters_or_crlf() {
        let mut doc = super::Preview::new("a\r\n😀e\u{301}t\r\nz".into(), 1);
        for (line, column, byte) in [(2, 2, 3), (2, 4, 7), (2, 5, 10), (2, 90, 11), (99, 1, 13)] {
            doc.goto_position(line, column);
            assert_eq!(doc.buffer().cursor().head, byte);
        }
    }

    use super::*;

    #[test]
    fn line_and_document_selection_keep_original_bytes_and_protect_the_bom() {
        let raw = "\u{feff}一\r\n二\r三\n末";
        let mut preview = Preview::new(raw.into(), 2);
        assert_eq!(preview.buffer().cursor().head, raw.find('二').unwrap());
        preview.navigate("selectLine", false, false);
        assert_eq!(preview.buffer().selected(), "二\r");
        preview.goto(0);
        preview.navigate("selectLine", false, false);
        assert_eq!(preview.buffer().selected(), "一\r\n");
        preview.goto(usize::MAX);
        assert_eq!(preview.buffer().cursor().head, raw.find('末').unwrap());
        preview.navigate("selectAll", true, false);
        assert_eq!(preview.buffer().selected(), &raw[3..]);
        preview.point(0, false);
        assert_eq!(preview.buffer().cursor().head, 3);
        preview.search("\u{feff}", true);
        assert_eq!(preview.matches(), (0, 0));
        assert_eq!(preview.buffer().text(), raw);
    }

    #[test]
    fn click_and_shift_selection_snap_to_graphemes_and_extend_either_way() {
        let raw = "hello 👩‍💻\r\nworld";
        let mut preview = Preview::new(raw.into(), 1);
        preview.point(6, false);
        preview.point(6 + "👩".len(), true);
        assert_eq!(preview.buffer().selected(), "👩‍💻");
        preview.point(raw.find('\n').unwrap(), true);
        assert_eq!(preview.buffer().selected(), "👩‍💻\r\n");
        preview.point(0, true);
        assert_eq!(preview.buffer().selected(), "hello ");
        preview.navigate("right", true, true);
        assert_eq!(preview.buffer().cursor(), Cursor { anchor: 6, head: 5 });
        preview.navigate("end", true, false);
        assert_eq!(preview.buffer().cursor().head, raw.len());
        assert!(preview.buffer().selected().is_empty());
    }

    #[test]
    fn search_refines_and_cycles_from_the_current_position_without_resetting() {
        let mut preview = Preview::new("Test. test!\nTest. Test.".into(), 2);
        preview.search("Tes", false);
        assert_eq!(preview.matches(), (3, 4));
        preview.search("Test.", false);
        assert_eq!(preview.matches(), (2, 3));
        preview.step(true);
        assert_eq!(preview.matches(), (3, 3));
        preview.search("Test.", false);
        assert_eq!(preview.matches(), (3, 3));
        preview.step(true);
        assert_eq!(preview.matches(), (1, 3));
        preview.step(false);
        assert_eq!(preview.matches(), (3, 3));
        preview.goto(2);
        assert_eq!(preview.matches(), (0, 3));
        preview.search("Test.", false);
        assert_eq!(preview.matches(), (0, 3));
        preview.step(false);
        assert_eq!(preview.matches(), (1, 3));
        preview.search("test", true);
        assert_eq!(preview.matches(), (1, 1));
        assert_eq!(preview.buffer().selected(), "test");
        let cursor = preview.buffer().cursor();
        preview.search("", true);
        preview.step(false);
        assert_eq!(preview.matches(), (0, 0));
        assert_eq!(preview.buffer().cursor(), cursor);
    }

    #[test]
    fn unicode_casing_tracks_raw_lengths_without_selecting_partial_expansions() {
        let mut preview = Preview::new("ß ẞ SS Σςσ 字".into(), 1);
        preview.search("ss", false);
        for (i, expected) in ["ß", "ẞ", "SS"].into_iter().enumerate() {
            assert_eq!(preview.matches(), (i + 1, 3));
            assert_eq!(preview.buffer().selected(), expected);
            preview.step(true);
        }
        preview.search("s", false);
        assert_eq!(preview.matches(), (1, 2));
        assert_eq!(preview.buffer().selected(), "S");
        preview.search("σ", false);
        assert_eq!(preview.matches(), (1, 3));
        assert_eq!(preview.buffer().selected(), "Σ");
        preview.search("字", true);
        assert_eq!(preview.buffer().selected(), "字");
    }

    #[test]
    fn literal_matches_require_two_complete_grapheme_boundaries() {
        let mut preview = Preview::new("e\u{301} e 👩‍💻 👩 [.+]！\r\n\n\n".into(), 1);
        for query in ["e", "👩", "[.+]", "\r\n", "\n\n", "e\u{301}"] {
            preview.search(query, true);
            assert_eq!(preview.matches(), (1, 1), "{query:?}");
            assert_eq!(preview.buffer().selected(), query);
        }
        for query in ["\r", "\u{301}", "💻", "[.*]"] {
            preview.search(query, false);
            assert_eq!(preview.matches(), (0, 0));
        }
        preview.search("\n", true);
        assert_eq!(preview.matches(), (1, 2));
    }

    #[test]
    fn long_repeated_literals_and_dense_adjacent_hits_remain_navigable() {
        let needle = format!("{}尾", "文".repeat(12_000));
        let mut preview = Preview::new(format!("{}尾", "文".repeat(80_000)), 1);
        preview.search(&needle, true);
        assert_eq!(preview.matches(), (1, 1));
        assert_eq!(preview.buffer().selected(), needle);
        let mut dense = Preview::new("ab".repeat(100_000), 1);
        dense.search("AB", false);
        assert_eq!(dense.matches(), (1, 100_000));
        dense.step(false);
        assert_eq!(dense.matches(), (100_000, 100_000));
        dense.step(true);
        assert_eq!(dense.matches(), (1, 100_000));
    }

    #[test]
    fn empty_snapshots_and_empty_last_lines_are_safe() {
        for raw in ["", "\u{feff}", "abc\r\n"] {
            let mut preview = Preview::new(raw.into(), usize::MAX);
            preview.point(usize::MAX, false);
            preview.navigate("selectLine", false, false);
            assert_eq!(preview.buffer().cursor().head, raw.len());
            assert!(preview.buffer().selected().is_empty());
            preview.search("no match", false);
            preview.step(true);
            preview.step(false);
            assert_eq!(preview.matches(), (0, 0));
            assert_eq!(preview.buffer().text(), raw);
        }
    }
}
