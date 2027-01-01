//! Word, line and rectangular selections in screen coordinates.
use super::*;
use crate::brackets::Brackets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Source {
    id: u64,
    revision: u64,
    address: usize,
    len: usize,
}

impl From<&Document> for Source {
    fn from(doc: &Document) -> Self {
        Self {
            id: doc.id,
            revision: doc.revision,
            address: doc.text.as_ptr() as usize,
            len: doc.text.len(),
        }
    }
}

// Mouse coordinates normally already land on a cluster. Clamp stale or
// externally supplied positions to the beginning of the touched grapheme.
fn hit(text: &str, byte: usize) -> usize {
    let at = text.floor_char_boundary(byte);
    let after = snap(text, at);
    if after == at { at } else { prev(text, after) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Separator,
    Word,
}

fn classify(g: &str) -> Class {
    let c = g.chars().next().unwrap();
    if c.is_whitespace() {
        Class::Space
    } else if c.is_ascii_punctuation() && c != '_' {
        Class::Separator
    } else {
        Class::Word
    }
}

// A regular identifier touches both of its boundaries. When dragging,
// prefer the grapheme under the pointer, including at a word's start.
fn word(text: &str, at: usize, press: bool) -> Range<usize> {
    let left = text[..at].graphemes(true).rev().take_while(|g| *g != "\n");
    let right = text[at..].graphemes(true).take_while(|g| *g != "\n");
    let previous = left.clone().next().map(classify);
    let current = right.clone().next().map(classify);
    let kind = if press && previous == Some(Class::Word) && current == Some(Class::Space) {
        Class::Word
    } else if let Some(kind) = current.or(previous) {
        kind
    } else {
        return at..at;
    };
    let before = left
        .take_while(|g| classify(g) == kind)
        .map(str::len)
        .sum::<usize>();
    let after = right
        .take_while(|g| classify(g) == kind)
        .map(str::len)
        .sum::<usize>();
    at - before..at + after
}

fn quoted(doc: &Document, at: usize) -> Option<Range<usize>> {
    let text = &doc.text;
    let first = line_start(text, at);
    let end = line_end(text, at);
    let line = &text[first..end];
    let pos = at - first;
    let syntax = doc.line_syntax(first);
    for (span, kind) in syntax.tokens.iter() {
        if !span.contains(&pos) || *kind != "tok-string" && *kind != "tok-meta" {
            continue;
        }
        // A line-local fragment of a multiline literal does not own its
        // delimiters. Quotes within it may themselves be ordinary data.
        if span.start == 0 && syntax.before.in_string()
            || span.end == line.len() && syntax.after.in_string()
        {
            return None;
        }
        let token = &line[span.clone()];
        let start = token.find(['"', '\'', '\u{60}'])?;
        let quote = token.as_bytes()[start];
        let prefix = &token[..start];
        let raw = prefix.strip_prefix('b').unwrap_or(prefix).strip_prefix('r');
        let open = span.start + start;
        let close = if let Some(hashes) = raw.filter(|s| s.bytes().all(|c| c == b'#')) {
            let closing = format!("\"{hashes}");
            if !token.ends_with(&closing) {
                return None;
            }
            span.end - closing.len()
        } else {
            if !(prefix.is_empty() || prefix == "b") {
                return None;
            }
            let mut escaped = false;
            let mut close = None;
            for (i, &b) in line.as_bytes()[open + 1..span.end].iter().enumerate() {
                if !escaped && b == quote {
                    close = Some(open + 1 + i);
                    break;
                }
                escaped = !escaped && b == b'\\';
            }
            close?
        };
        if open < close && (pos == open || pos == open + 1 || pos == close) {
            return Some(first + open + 1..first + close);
        }
    }
    None
}

// Only build the lexical pair index for a potential delimiter press, never
// for pointer motion. A bracket inside a comment or literal is not a block.
fn block(doc: &Document, at: usize) -> Option<Range<usize>> {
    let text = doc.text.as_bytes();
    let current = text.get(at).copied();
    let previous = at.checked_sub(1).and_then(|i| text.get(i)).copied();
    let opener = |c| matches!(c, Some(b'(' | b'[' | b'{'));
    let quote = |c| matches!(c, Some(b'"' | b'\'' | b'\x60'));
    if quote(current)
        && let Some(range) = quoted(doc, at)
    {
        return Some(range);
    }
    if opener(current) || opener(previous) || matches!(current, Some(b')' | b']' | b'}')) {
        let mut index = Brackets::default();
        index.sync(doc);
        if let Some((a, b)) = index.pair(at)
            && (a == at || a + 1 == at || b == at)
        {
            return Some(a + 1..b);
        }
    }
    if quote(previous) {
        quoted(doc, at)
    } else {
        None
    }
}

fn line_extent(ed: &Editor, doc: &Document, at: usize) -> Range<usize> {
    let folds = ed.folds();
    let visible = folds.visible(folds.line_of(at));
    let start = folds.start(folds.physical(visible)).unwrap();
    // Include the terminator and any collapsed body. Ending on a hidden
    // byte would expand the fold during the next editor resync.
    let end = folds
        .start(folds.physical(visible + 1))
        .unwrap_or(doc.text.len());
    start..end
}

/// Retain the entire original word or line, so a drag can cross back and
/// forth over it without losing the far end of the initial selection.
#[derive(Clone, Copy, Debug)]
pub struct MouseSelection {
    source: Source,
    lines: bool,
    pressed: Option<usize>,
    start: usize,
    end: usize,
}

impl MouseSelection {
    pub fn begin(ed: &mut Editor, doc: &Document, byte: usize, clicks: u8, extend: bool) -> Self {
        ed.resync(doc);
        ed.snippet_cancel();
        let at = hit(&doc.text, byte);
        let lines = clicks >= 3;
        let origin = if extend {
            ed.anchor..ed.anchor
        } else if lines {
            line_extent(ed, doc, at)
        } else {
            block(doc, at)
                .filter(|r| hit(&doc.text, r.start) == r.start && hit(&doc.text, r.end) == r.end)
                .unwrap_or_else(|| word(&doc.text, at, true))
        };
        let selection = Self {
            source: doc.into(),
            lines,
            pressed: (!extend).then_some(at),
            start: origin.start,
            end: origin.end,
        };
        if extend {
            selection.drag(ed, doc, at);
        } else {
            selection.apply(ed, doc, origin.start, origin.end, false);
        }
        selection
    }

    fn apply(&self, ed: &mut Editor, doc: &Document, anchor: usize, head: usize, upstream: bool) {
        ed.clear_secondary();
        let mut cursor = Cursor::new(anchor, head);
        cursor.upstream = upstream;
        ed.use_primary(cursor);
        ed.resync(doc);
    }

    pub fn drag(&self, ed: &mut Editor, doc: &Document, byte: usize) {
        if self.source != Source::from(doc) {
            return;
        }
        ed.resync(doc);
        let at = hit(&doc.text, byte);
        if self.pressed == Some(at) || (self.start..self.end).contains(&at) {
            self.apply(ed, doc, self.start, self.end, false);
            return;
        }
        let backward = at < self.start;
        let mut upstream = false;
        let head = if self.lines {
            // An actual hit at a soft break belongs to the following row,
            // regardless of the preceding drag event's upstream caret.
            ed.upstream = false;
            let row = ed.row_at(doc, at);
            let segment = ed.screen_row(doc, row).unwrap();
            if backward {
                segment.start
            } else if !segment.last {
                upstream = true;
                segment.end
            } else {
                line_extent(ed, doc, at).end
            }
        } else if at == self.end && self.start != self.end {
            self.end
        } else {
            let target = word(&doc.text, at, false);
            if backward { target.start } else { target.end }
        };
        self.apply(
            ed,
            doc,
            if backward { self.end } else { self.start },
            head,
            upstream,
        );
    }
}

type Point = (usize, usize);

/// Remember the two *virtual* corners, as moving one cell over a tab,
/// a wide grapheme or a short row may not move any document byte at all.
#[derive(Default, Clone, Debug)]
pub struct Rectangle {
    source: Option<Source>,
    layout: (usize, u64),
    primary: Option<Cursor>,
    secondary: Vec<Cursor>,
    from: Point,
    to: Point,
}

impl Rectangle {
    pub fn extend(&mut self, ed: &mut Editor, doc: &Document, dx: isize, dy: isize) {
        ed.resync(doc);
        ed.snippet_cancel();
        let source = Source::from(doc);
        if self.source != Some(source)
            || self.layout != ed.layout_key()
            || self.primary != Some(ed.primary())
            || self.secondary.as_slice() != ed.secondary()
        {
            let point = |byte| {
                let row = ed.row_at(doc, byte);
                let segment = ed.screen_row(doc, row).unwrap();
                (row, ed.display_column(doc, segment, byte))
            };
            self.from = point(ed.anchor);
            self.to = point(ed.head);
        }
        self.to.0 = ed.shift_source_rows(doc, self.to.0, dy);
        let mut col = self.to.1.saturating_add_signed(dx);
        if dx > 0 {
            // Stop at the widest selected screen row. A virtual corner
            // already beyond the new extent must not jump to the left.
            let mut limit = self.to.1;
            let first = ed.source_row(doc, self.from.0.min(self.to.0));
            let last = ed.source_row(doc, self.from.0.max(self.to.0));
            for row in first..=last {
                let segment = ed.screen_row(doc, ed.display_row(doc, row)).unwrap();
                // Only measure as far as the requested cell, even in a
                // generated file with a single very long physical line.
                let (at, actual) = ed.byte_in_row(doc, segment, col, false);
                if at < segment.end {
                    limit = col;
                    break;
                }
                limit = limit.max(actual);
                if limit >= col {
                    break;
                }
            }
            col = col.min(limit);
        }
        self.to.1 = col;
        ed.column_select(doc, self.from, self.to);
        self.source = Some(source);
        self.layout = ed.layout_key();
        self.primary = Some(ed.primary());
        self.secondary.clone_from(&ed.secondary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use std::sync::Arc;

    fn fixture(source: &str) -> (Editor, Document) {
        let mut tabs = Tabs::default();
        tabs.open("example.rs".into(), source.to_owned());
        (Editor::default(), tabs.docs.pop().unwrap())
    }

    #[test]
    fn word_drag_reverses_around_the_original_word_and_shift_keeps_the_anchor() {
        let (mut ed, doc) = fixture("one two three\nfour five");
        ed.toggle_cursor(&doc, 9);
        let gesture = MouseSelection::begin(&mut ed, &doc, 5, 2, false);
        assert_eq!(ed.selection_count(), 1);
        assert_eq!((ed.anchor, ed.head), (4, 7));
        gesture.drag(&mut ed, &doc, doc.text.len() - 1);
        assert_eq!(ed.selected(&doc), "two three\nfour five");
        gesture.drag(&mut ed, &doc, 1);
        assert_eq!((ed.anchor, ed.head), (7, 0));
        gesture.drag(&mut ed, &doc, 6);
        assert_eq!((ed.anchor, ed.head), (4, 7));
        let extended = MouseSelection::begin(&mut ed, &doc, 10, 2, true);
        assert_eq!(ed.selected(&doc), "two three");
        extended.drag(&mut ed, &doc, 0);
        assert_eq!((ed.anchor, ed.head), (4, 0));
        MouseSelection::begin(&mut ed, &doc, 3, 2, false);
        assert_eq!(ed.selected(&doc), "one");
    }

    #[test]
    fn identifiers_whitespace_and_operators_never_split_graphemes() {
        let (mut ed, doc) = fixture("猫_e\u{301}  👩‍💻 :: name\n\n");
        for (needle, expected) in [
            ("\u{301}", "猫_e\u{301}"),
            ("💻", "👩‍💻"),
            (" 👩", "  "),
            ("::", "::"),
        ] {
            let byte = doc.text.find(needle).unwrap();
            MouseSelection::begin(&mut ed, &doc, byte, 2, false);
            assert_eq!(ed.selected(&doc), expected);
        }
        MouseSelection::begin(&mut ed, &doc, 1, 2, false);
        assert_eq!(ed.selected(&doc), "猫_e\u{301}");
        MouseSelection::begin(&mut ed, &doc, usize::MAX, 2, false);
        assert_eq!((ed.head, ed.anchor), (doc.text.len(), doc.text.len()));
    }

    #[test]
    fn balanced_pairs_and_escaped_strings_select_contents_but_comments_do_not() {
        let (mut ed, doc) = fixture(r#"call(one, "two \"three\"", [a, b]); // (ignore it)"#);
        let open = doc.text.find('(').unwrap();
        let close = doc.text.find(')').unwrap();
        for at in [open, open + 1, close] {
            MouseSelection::begin(&mut ed, &doc, at, 2, false);
            assert_eq!(ed.selected(&doc), &doc.text[open + 1..close]);
        }
        let quote = doc.text.find('"').unwrap();
        for at in [quote, quote + 1, doc.text.rfind('"').unwrap()] {
            MouseSelection::begin(&mut ed, &doc, at, 2, false);
            assert_eq!(ed.selected(&doc), r#"two \"three\""#);
        }
        MouseSelection::begin(&mut ed, &doc, doc.text.find(']').unwrap(), 2, false);
        assert_eq!(ed.selected(&doc), "a, b");
        MouseSelection::begin(&mut ed, &doc, doc.text.find("ignore").unwrap(), 2, false);
        assert_eq!(ed.selected(&doc), "ignore");
        let (mut ed, doc) = fixture("a(\n  first,\n  second\n) + ()");
        MouseSelection::begin(&mut ed, &doc, 2, 2, false);
        assert_eq!(ed.selected(&doc), "\n  first,\n  second\n");
        let empty = doc.text.rfind('(').unwrap();
        let press = MouseSelection::begin(&mut ed, &doc, empty, 2, false);
        press.drag(&mut ed, &doc, empty);
        assert_eq!((ed.anchor, ed.head), (empty + 1, empty + 1));
    }

    #[test]
    fn delimiter_clicks_follow_multiline_context_and_the_undo_stack() {
        let (mut ed, mut doc) =
            fixture("/* outer /* nested */\n\"fake phrase\" (one two)\n*/\n\"real phrase\"");
        for ignored in ["\"fake", "(one"] {
            let pos = doc.text.find(ignored).unwrap();
            MouseSelection::begin(&mut ed, &doc, pos, 2, false);
            assert_eq!(ed.selected(&doc), &ignored[..1]);
        }
        let pos = doc.text.find("\"real").unwrap();
        MouseSelection::begin(&mut ed, &doc, pos, 2, false);
        assert_eq!(ed.selected(&doc), "real phrase");
        ed.set_head(1, false);
        ed.insert(&mut doc, "x");
        let pos = doc.text.find("\"fake").unwrap();
        MouseSelection::begin(&mut ed, &doc, pos, 2, false);
        assert_eq!(ed.selected(&doc), "fake phrase");
        ed.undo(&mut doc);
        let pos = doc.text.find("\"fake").unwrap();
        MouseSelection::begin(&mut ed, &doc, pos, 2, false);
        assert_eq!(ed.selected(&doc), "\"");

        let (mut ed, doc) = fixture("let s = r##\"\n\"not a delimiter\"\n\"##;");
        let pos = doc.text.find("\"not").unwrap();
        MouseSelection::begin(&mut ed, &doc, pos, 2, false);
        assert_eq!(ed.selected(&doc), "\"");
    }

    #[test]
    fn line_selection_includes_the_line_break_and_dragging_can_cross_the_origin() {
        let (mut ed, doc) = fixture("a\r\nb\r\n\r\nlast");
        let gesture = MouseSelection::begin(&mut ed, &doc, 2, 3, false);
        assert_eq!(ed.selected(&doc), "b\n");
        gesture.drag(&mut ed, &doc, 0);
        assert_eq!((ed.anchor, ed.head), (4, 0));
        gesture.drag(&mut ed, &doc, 4);
        assert_eq!(ed.selected(&doc), "b\n\n");
        gesture.drag(&mut ed, &doc, doc.text.len());
        assert_eq!(ed.selected(&doc), "b\n\nlast");
        ed.set_head(4, false);
        MouseSelection::begin(&mut ed, &doc, 0, 3, true);
        assert_eq!((ed.anchor, ed.head), (4, 0));
    }

    #[test]
    fn wrapped_line_press_is_physical_and_drag_extends_by_visible_segments() {
        let (mut ed, doc) = fixture("abcdefgh\nijklmnop\nqrstuvwx");
        ed.set_wrap(&doc, Some(4));
        let gesture = MouseSelection::begin(&mut ed, &doc, 14, 3, false);
        assert_eq!(ed.selected(&doc), "ijklmnop\n");
        gesture.drag(&mut ed, &doc, 6);
        assert_eq!((ed.anchor, ed.head), (18, 4));
        gesture.drag(&mut ed, &doc, 20);
        assert_eq!(ed.selected(&doc), "ijklmnop\nqrst");
        assert_eq!(ed.row_at(&doc, ed.head), 4);
        gesture.drag(&mut ed, &doc, 22);
        assert_eq!(ed.selected(&doc), "ijklmnop\nqrstuvwx");
    }

    #[test]
    fn folded_header_is_selected_with_its_hidden_body_and_box_skips_hidden_rows() {
        let (mut ed, doc) = fixture("a {\n  hidden();\n}\nlast");
        assert!(ed.fold_command(&doc, "foldAll"));
        MouseSelection::begin(&mut ed, &doc, 0, 3, false);
        assert_eq!(ed.selected(&doc), "a {\n  hidden();\n");
        assert!(ed.folds().hidden(1));
        ed.set_head(0, false);
        let mut rect = Rectangle::default();
        rect.extend(&mut ed, &doc, 1, isize::MAX);
        assert_eq!(ed.clipboard_parts(&doc).unwrap(), ["a", "}", "l"]);
        assert!(ed.folds().hidden(1));
    }

    #[test]
    fn stale_mouse_gesture_cannot_replace_a_selection_after_an_edit() {
        let (mut ed, mut doc) = fixture("one two");
        let gesture = MouseSelection::begin(&mut ed, &doc, 5, 2, false);
        ed.insert(&mut doc, "z");
        gesture.drag(&mut ed, &doc, 0);
        assert_eq!((ed.anchor, ed.head), (5, 5));
        assert_eq!(doc.text, "one z");
    }

    #[test]
    fn keyboard_box_remembers_virtual_columns_inside_tabs_and_wide_glyphs() {
        let (mut ed, doc) = fixture("\tQ\nABCDZ\n界界X");
        let mut rect = Rectangle::default();
        rect.extend(&mut ed, &doc, 1, 0);
        assert_eq!(ed.head, 0);
        rect.extend(&mut ed, &doc, 0, 2);
        assert_eq!(ed.clipboard_parts(&doc).unwrap(), ["", "A", "界"]);
        rect.extend(&mut ed, &doc, 3, 0);
        assert_eq!(ed.clipboard_parts(&doc).unwrap(), ["\t", "ABCD", "界界"]);
        rect.extend(&mut ed, &doc, -4, -1);
        assert_eq!(ed.selection_count(), 2);
        assert!(ed.clipboard_parts(&doc).is_none());
        rect.extend(&mut ed, &doc, 0, -1);
        assert_eq!(ed.selection_count(), 1);
    }

    #[test]
    fn reverse_keyboard_box_tracks_wrap_cells_and_restarts_after_jump_or_edit() {
        let (mut ed, mut doc) = fixture("abcdefghijkl");
        ed.set_wrap(&doc, Some(4));
        ed.set_head(6, false);
        let mut rect = Rectangle::default();
        rect.extend(&mut ed, &doc, -1, -1);
        assert_eq!(ed.clipboard_parts(&doc).unwrap(), ["b", "f"]);
        assert!(ed.ordered().all(|c| c.head < c.anchor));
        rect.extend(&mut ed, &doc, 0, 2);
        assert_eq!(ed.clipboard_parts(&doc).unwrap(), ["f", "j"]);
        ed.jump(&doc, 1, 2, false);
        rect.extend(&mut ed, &doc, 1, 0);
        assert_eq!(ed.selected(&doc), "b");
        ed.insert(&mut doc, "猫");
        rect.extend(&mut ed, &doc, 1, 0);
        assert_eq!(ed.selected(&doc), "c");
        assert_eq!(ed.selection_count(), 1);
    }

    #[test]
    fn starting_columns_include_inlay_cells_but_the_selection_contains_only_source() {
        let (mut ed, doc) = fixture("abcd\n1234567");
        ed.set_inlays(
            &doc,
            Some(Arc::new(vec![Inlay {
                byte: 1,
                label: "xx".into(),
                kind: 1,
                tooltip: String::new(),
                pieces: vec![],
            }])),
        );
        ed.set_head(1, false);
        let mut rect = Rectangle::default();
        rect.extend(&mut ed, &doc, 1, 1);
        assert_eq!(ed.clipboard_parts(&doc).unwrap(), ["b", "4"]);
        ed.set_inlays(&doc, None);
        rect.extend(&mut ed, &doc, 1, 0);
        assert_eq!(ed.selection_count(), 1);
        assert_eq!(ed.selected(&doc), "45");
    }
}
