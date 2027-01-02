//! Keyboard-only typing features and line operations. A command commits at
//! most one patch, even when it changes many non-contiguous parts of a file.
use super::{Cursor, Editor, Patch, at_column, line_end, line_start, width_with_tab};
use crate::{brackets::literal, folding::matching_bracket, model::Document, syntax};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

const SPACE: [char; 2] = [' ', '\t'];

fn mate(open: u8) -> Option<u8> {
    match open {
        b'(' => Some(b')'),
        b'[' => Some(b']'),
        b'{' => Some(b'}'),
        b'\'' | b'"' | b'`' => Some(open),
        _ => None,
    }
}

fn escaped(before: &str) -> bool {
    before
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'\\')
        .count()
        % 2
        == 1
}

fn language_at(doc: &Document, at: usize) -> &str {
    if doc.language == "Markdown"
        && let Some(language) = doc.line_syntax(at).before.fence_language()
    {
        return language;
    }
    &doc.language
}

pub(super) fn empty_pair(doc: &Document, at: usize) -> bool {
    let text = &doc.text;
    if at == 0 || at == text.len() {
        return false;
    }
    let bytes = text.as_bytes();
    let open = bytes[at - 1];
    mate(open) == Some(bytes[at])
        && !escaped(&text[..at - 1])
        && if open == bytes[at] {
            // The quote itself is part of the string, not its context.
            insertion_code(doc, at - 1, open)
        } else {
            code_at(doc, at - 1, false)
        }
}

fn code_at(doc: &Document, at: usize, skip_quote: bool) -> bool {
    let start = line_start(&doc.text, at);
    let column = at - start;
    let syntax = doc.line_syntax(start);
    let i = syntax.tokens.partition_point(|(r, _)| r.end <= column);
    let Some((span, kind)) = syntax.tokens.get(i) else {
        return false;
    };
    let token = &doc.text[start + span.start..start + span.end];
    !literal(token, kind)
        || skip_quote
            && *kind != "tok-comment"
            && column + 1 == span.end
            && !(start + span.end == line_end(&doc.text, at) && syntax.after.in_string())
}

// At a token boundary the existing character may belong to either side.
// Re-lex just this line with the actual incoming state and a neutral glyph
// (or a brace for the opening of a template interpolation).
fn insertion_code(doc: &Document, at: usize, open: u8) -> bool {
    let start = line_start(&doc.text, at);
    let line = &doc.text[start..line_end(&doc.text, at)];
    if line.len() >= 16_384 {
        return false;
    }
    let column = at - start;
    let mut probe = line.to_owned();
    probe.insert(column, if open == b'{' { '{' } else { 'a' });
    let mut state = doc.line_syntax(start).before;
    syntax::tokenize(&probe, &doc.language, &mut state)
        .iter()
        .any(|(r, kind)| r.contains(&column) && !literal(&probe[r.clone()], kind))
}

fn line_block(text: &str, selection: Range<usize>) -> Range<usize> {
    // A non-empty selection ending at column one excludes the next line.
    let end = if !selection.is_empty() && text[..selection.end].ends_with('\n') {
        selection.end - 1
    } else {
        line_end(text, selection.end)
    };
    line_start(text, selection.start)..end
}

fn indent_len(line: &str) -> usize {
    line.len() - line.trim_start_matches(SPACE).len()
}

struct Block {
    range: Range<usize>,
    cursors: Vec<Cursor>,
}

// Build one patch on the original snapshot. Each breakpoint records the
// old interval and the byte immediately after its replacement, so mapping
// selections costs O(log edits) per endpoint even on large rectangular edits.
#[derive(Default)]
struct Changes {
    patch: Option<Patch>,
    shifts: Vec<(usize, usize, usize)>,
    destinations: Vec<(Cursor, Cursor)>,
}

impl Changes {
    fn push(&mut self, source: &str, range: Range<usize>, value: &str) -> usize {
        let patch = self
            .patch
            .get_or_insert_with(|| Patch::replacement(range.start..range.start, String::new()));
        patch.insert.push_str(&source[patch.range.end..range.start]);
        let at = patch.range.start + patch.insert.len();
        patch.insert.push_str(value);
        patch.range.end = range.end;
        self.shifts.push((range.start, range.end, at + value.len()));
        at
    }

    fn map(&self, byte: usize, before: bool) -> usize {
        let i = self
            .shifts
            .partition_point(|&(start, _, _)| start < byte || start == byte && !before);
        if i == 0 {
            return byte;
        }
        let (_, end, target) = self.shifts[i - 1];
        target + byte.saturating_sub(end)
    }

    fn mapped(&self, text: &str, cursor: Cursor) -> Cursor {
        let shift = |byte| {
            self.map(
                byte,
                byte > cursor.range().start && text[..byte].ends_with('\n'),
            )
        };
        Cursor::new(shift(cursor.anchor), shift(cursor.head))
    }

    fn finish(mut self, ed: &mut Editor, doc: &mut Document) {
        let Some(mut patch) = self.patch.take() else {
            return;
        };
        let size = doc.text.len() - patch.range.len() + patch.insert.len();
        let mut secondary = Vec::with_capacity(ed.secondary.len());
        // Custom destinations (move, copy, delete and join) are in source
        // order. Other operations map both ends through the edit table.
        let primary = ed.primary();
        let mut target = primary;
        for (old, mut new) in self.destinations {
            new.head = new.head.min(size);
            new.anchor = new.anchor.min(size);
            if old == primary {
                target = new;
            } else {
                secondary.push(new);
            }
        }
        patch.anchor = target.anchor;
        patch.head = target.head;
        ed.commit_parts(doc, patch, secondary, self.shifts);
    }

    fn finish_mapped(mut self, ed: &mut Editor, doc: &mut Document) {
        if self.patch.is_none() {
            return;
        }
        self.destinations = ed
            .ordered()
            .map(|c| (c, self.mapped(&doc.text, c)))
            .collect();
        self.finish(ed, doc);
    }
}

impl Editor {
    /// Only dispatch direct character input here. Clipboard data, IME commits,
    /// replacements and snippet inserts must remain literal.
    pub fn type_text(&mut self, doc: &mut Document, text: &str) {
        let &[ch] = text.as_bytes() else {
            return self.insert(doc, text);
        };
        self.edit_each(doc, |doc, cursor| Self::typed(doc, cursor, text, ch));
    }

    fn typed(doc: &Document, cursor: Cursor, text: &str, ch: u8) -> Patch {
        let range = cursor.range();
        let before = &doc.text[..range.start];
        let after = &doc.text[range.end..];
        let quote = matches!(ch, b'\'' | b'"' | b'`');
        if range.is_empty()
            && after.as_bytes().first() == Some(&ch)
            && (matches!(ch, b')' | b']' | b'}') || quote && !escaped(before))
            && code_at(doc, range.start, quote)
        {
            let head = super::next(&doc.text, range.end);
            return Patch {
                range,
                insert: String::new(),
                head,
                anchor: head,
            };
        }
        let Some(close) = mate(ch) else {
            return Patch::replacement(range, text.into());
        };
        if range.is_empty() {
            if after
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace() && !")]}.,;:".contains(c))
                || escaped(before)
                || quote && before.ends_with(|c: char| c.is_alphanumeric() || c == '_')
                || ch == b'\''
                    && before.ends_with(['<', '&'])
                    && language_at(doc, range.start) == "Rust"
            {
                return Patch::replacement(range, text.into());
            }
            if !insertion_code(doc, range.start, ch) {
                return Patch::replacement(range, text.into());
            }
        }
        let insert = format!("{text}{}{}", &doc.text[range.clone()], char::from(close));
        Patch {
            range,
            insert,
            head: cursor.head + 1,
            anchor: cursor.anchor + 1,
        }
    }

    pub fn newline(&mut self, doc: &mut Document) {
        let unit = self.indent_options.unit();
        self.edit_each(doc, |doc, cursor| Self::newline_patch(doc, cursor, unit));
    }

    fn newline_patch(doc: &Document, cursor: Cursor, unit: &str) -> Patch {
        let mut range = cursor.range();
        let start = line_start(&doc.text, range.start);
        let prefix = &doc.text[start..range.start];
        let indentation = &prefix[..indent_len(prefix)];
        let code = prefix.trim_end_matches(SPACE);
        let open = code.as_bytes().last().copied();
        let increase = (matches!(open, Some(b'{' | b'[' | b'('))
            || open == Some(b':') && matches!(language_at(doc, start), "Python" | "YAML"))
            && code_at(doc, start + code.len() - 1, false);
        let mut insert = format!("\n{indentation}");
        if increase {
            insert.push_str(if indentation.ends_with('\t') {
                "\t"
            } else {
                unit
            });
        }
        let head = range.start + insert.len();
        let suffix = &doc.text[range.end..];
        let spaces = indent_len(suffix);
        if increase
            && let Some(close) = open.and_then(mate)
            && suffix.as_bytes().get(spaces) == Some(&close)
        {
            range.end += spaces;
            insert.push('\n');
            insert.push_str(indentation);
        }
        Patch {
            range,
            insert,
            head,
            anchor: head,
        }
    }

    /// True means text or selection changed. A navigation-only command never
    /// advances the document revision or consumes an undo stop.
    pub fn command(&mut self, doc: &mut Document, cmd: &str) -> bool {
        let initial = (doc.revision, self.head, self.anchor, self.secondary.clone());
        match cmd {
            "lineUp" | "lineDown" | "copyUp" | "copyDown" => self.shift_lines(doc, cmd),
            "deleteLine" => self.delete_lines(doc),
            "comment" => {
                let mut edits = Changes::default();
                for block in self.blocks(&doc.text, true, false) {
                    Self::comment_block(doc, block.range, &mut edits);
                }
                edits.finish_mapped(self, doc);
            }
            "joinLines" => self.join_lines(doc),
            "trimTrailing" => self.trim_trailing(doc),
            "selectLine" => {
                let expand = |c: Cursor| {
                    Cursor::new(
                        line_start(&doc.text, c.range().start),
                        (line_end(&doc.text, c.range().end) + 1).min(doc.text.len()),
                    )
                };
                self.use_primary(expand(self.primary()));
                for c in &mut self.secondary {
                    *c = expand(*c);
                }
                self.whole_word = false;
                self.compact();
                self.resync(doc);
            }
            "matchBracket" => {
                if let Some(at) = matching_bracket(doc, self.range().start) {
                    self.set_head(at, false);
                    self.resync(doc);
                }
            }
            _ => return false,
        }
        initial.0 != doc.revision
            || initial.1 != self.head
            || initial.2 != self.anchor
            || initial.3 != self.secondary
    }

    // Intersecting source lines are always processed once. Moves and deletes
    // treat adjacent selections as a block; separate copies stay independent.
    fn blocks(&self, text: &str, adjacent: bool, join: bool) -> Vec<Block> {
        let mut blocks = Vec::<Block>::new();
        for c in self.ordered() {
            if !join
                && let Some(last) = blocks.last_mut()
                && c.range().end <= last.range.end
            {
                last.cursors.push(c);
                continue;
            }
            let mut range = line_block(text, c.range());
            if join && !text[range.clone()].contains('\n') && range.end < text.len() {
                range.end = line_end(text, range.end + 1);
            }
            if let Some(last) = blocks.last_mut()
                && range.start <= last.range.end + usize::from(adjacent)
            {
                last.range.end = last.range.end.max(range.end);
                last.cursors.push(c);
            } else {
                blocks.push(Block {
                    range,
                    cursors: vec![c],
                });
            }
        }
        blocks
    }

    pub fn indent(&mut self, doc: &mut Document, outdent: bool) {
        let unit = self.indent_options.unit();
        let step = self.indent_options.width();
        if !outdent && self.ordered().all(|c| c.head == c.anchor) {
            return self.insert(doc, unit);
        }
        let text = &doc.text;
        let mut edits = Changes::default();
        for block in self.blocks(text, true, false) {
            let mut at = block.range.start;
            for line in text[block.range].split('\n') {
                if outdent {
                    let removed = if line.starts_with('\t') {
                        1
                    } else {
                        line.bytes().take(step).take_while(|&b| b == b' ').count()
                    };
                    if removed != 0 {
                        edits.push(text, at..at + removed, "");
                    }
                } else {
                    edits.push(text, at..at, unit);
                }
                at += line.len() + 1;
            }
        }
        edits.finish_mapped(self, doc);
    }

    fn shift_lines(&mut self, doc: &mut Document, cmd: &str) {
        let text = &doc.text;
        let mut edits = Changes::default();
        for block in self.blocks(text, cmd.starts_with("line"), false) {
            let lines = &text[block.range.clone()];
            let (start, end) = (block.range.start, block.range.end);
            let target = match cmd {
                "copyUp" => edits.push(text, start..start, &format!("{lines}\n")),
                "copyDown" => edits.push(text, end..end, &format!("\n{lines}")) + 1,
                "lineUp" if start > 0 => {
                    let prev = line_start(text, start - 1);
                    edits.push(
                        text,
                        prev..end,
                        &format!("{lines}\n{}", &text[prev..start - 1]),
                    )
                }
                "lineDown" if end < text.len() => {
                    let next = line_end(text, end + 1);
                    edits.push(
                        text,
                        start..next,
                        &format!("{}\n{lines}", &text[end + 1..next]),
                    ) + next
                        - end
                }
                _ => start,
            };
            for c in block.cursors {
                edits.destinations.push((
                    c,
                    Cursor::new(target + (c.anchor - start), target + (c.head - start)),
                ));
            }
        }
        edits.finish(self, doc);
    }

    fn delete_lines(&mut self, doc: &mut Document) {
        let text = &doc.text;
        let mut edits = Changes::default();
        let tab_width = self.indent_options.width();
        let measure = |g: &str| width_with_tab(g, tab_width);
        for Block { mut range, cursors } in self.blocks(text, true, false) {
            let (target, line) = if range.end < text.len() {
                range.end += 1;
                (
                    edits.map(range.start, false),
                    &text[range.end..line_end(text, range.end)],
                )
            } else if range.start > 0 {
                range.start -= 1;
                let prev = line_start(text, range.start);
                (edits.map(prev, false), &text[prev..range.start])
            } else {
                (0, "")
            };
            edits.push(text, range, "");
            for c in cursors {
                let col = text[line_start(text, c.head)..c.head]
                    .graphemes(true)
                    .map(&measure)
                    .sum();
                let head = target + at_column(line, col, measure);
                edits.destinations.push((c, Cursor::new(head, head)));
            }
        }
        edits.finish(self, doc);
    }

    fn comment_block(doc: &Document, block: Range<usize>, edits: &mut Changes) {
        let (open, close) = match doc.language.as_str() {
            "Python" | "YAML" | "TOML" | "Shell" => ("#", ""),
            "SQL" => ("--", ""),
            "HTML" | "XML" | "Markdown" => ("<!--", "-->"),
            "CSS" => ("/*", "*/"),
            _ => ("//", ""),
        };
        let prefix = format!("{open} ");
        let suffix = format!(" {close}");
        let lines = doc.text[block.clone()].split('\n');
        let nonempty = lines
            .clone()
            .filter(|line| !line.trim_matches(SPACE).is_empty());
        let common = nonempty.clone().map(indent_len).min();
        let remove = common.is_some()
            && nonempty.clone().all(|line| {
                let body = line.trim_matches(SPACE);
                body.strip_prefix(open).is_some_and(|s| s.ends_with(close))
            });

        let mut start = block.start;
        for line in lines {
            let end = start + line.len();
            let indent = indent_len(line);
            if indent != line.len() || common.is_none() {
                if remove {
                    let left = start + indent;
                    let mut right = left + open.len();
                    if doc.text[right..].starts_with(' ') {
                        right += 1;
                    }
                    edits.push(&doc.text, left..right, "");
                    if !close.is_empty() {
                        let tail = start + line.trim_end_matches(SPACE).len();
                        let mut at = tail - close.len();
                        if at > right && doc.text[..at].ends_with(' ') {
                            at -= 1;
                        }
                        edits.push(&doc.text, at..tail, "");
                    }
                } else {
                    let left = start + common.unwrap_or(indent);
                    edits.push(&doc.text, left..left, &prefix);
                    if !close.is_empty() {
                        edits.push(&doc.text, end..end, &suffix);
                    }
                }
            }
            start = end + 1;
        }
    }

    fn join_lines(&mut self, doc: &mut Document) {
        let text = &doc.text;
        let mut edits = Changes::default();
        for Block { range, cursors } in self.blocks(text, false, true) {
            let (start, end) = (range.start, range.end);
            let mut at = start;
            let mut seams = Vec::new();
            while at < end {
                let boundary = line_end(text, at);
                if boundary >= end {
                    break;
                }
                let left = at + text[at..boundary].trim_end_matches(SPACE).len();
                let right = end
                    - text[boundary..end]
                        .trim_start_matches([' ', '\t', '\n'])
                        .len();
                let sep = if left > start && right < end { " " } else { "" };
                seams.push((boundary, edits.push(text, left..right, sep)));
                at = right;
            }
            for c in cursors {
                let i = seams.partition_point(|&(end, _)| end < c.head);
                let new = if c.range().is_empty()
                    && let Some(&(_, head)) = seams.get(i)
                {
                    Cursor::new(head, head)
                } else {
                    edits.mapped(text, c)
                };
                edits.destinations.push((c, new));
            }
        }
        edits.finish(self, doc);
    }

    fn trim_trailing(&mut self, doc: &mut Document) {
        let mut edits = Changes::default();
        let mut at = 0;
        for line in doc.text.split('\n') {
            let end = at + line.len();
            let from = at + line.trim_end_matches(SPACE).len();
            if from != end {
                edits.push(&doc.text, from..end, "");
            }
            at = end + 1;
        }
        edits.finish_mapped(self, doc);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;

    fn fixture(path: &str, raw: &str) -> (Editor, Document) {
        let mut tabs = Tabs::default();
        tabs.open(path.into(), raw.into());
        (Editor::default(), tabs.docs.pop().unwrap())
    }

    #[test]
    fn copies_each_adjacent_line_once_even_with_several_cursors_on_one_row() {
        let (mut ed, mut doc) = fixture("x.rs", "x x\nx\nend");
        ed.select_occurrences(&doc, true).unwrap();
        for (cmd, starts) in [("copyDown", vec![4, 6, 10]), ("copyUp", vec![0, 2, 8])] {
            assert!(ed.command(&mut doc, cmd));
            assert_eq!(doc.text, "x x\nx x\nx\nx\nend");
            assert_eq!(ed.ordered().map(|c| c.anchor).collect::<Vec<_>>(), starts);
            assert!(ed.ordered().all(|c| &doc.text[c.range()] == "x"));
            ed.undo(&mut doc);
            assert_eq!(doc.text, "x x\nx\nend");
            assert_eq!(ed.selection_count(), 3);
            ed.redo(&mut doc);
            assert_eq!(ed.ordered().map(|c| c.anchor).collect::<Vec<_>>(), starts);
            ed.undo(&mut doc);
        }
    }

    #[test]
    fn adjacent_moves_preserve_order_and_blocked_groups_stay_in_place() {
        let (mut ed, mut doc) = fixture("x.rs", "x A\r\nx B\r\nsep\r\nx C\r\nlast");
        ed.select_occurrences(&doc, true).unwrap();
        assert!(ed.command(&mut doc, "lineUp"));
        assert_eq!(doc.text, "x A\nx B\nx C\nsep\nlast");
        assert_eq!(ed.selection_count(), 3);
        ed.undo(&mut doc);
        assert!(ed.command(&mut doc, "lineDown"));
        assert_eq!(doc.disk_text(), "sep\r\nx A\r\nx B\r\nlast\r\nx C");
        assert_eq!(ed.cursor(&doc), (2, 2));
        assert!(ed.ordered().all(|c| &doc.text[c.range()] == "x"));
        ed.undo(&mut doc);
        assert!(!doc.dirty());
        ed.redo(&mut doc);
        assert_eq!(ed.cursor(&doc), (2, 2));
    }

    #[test]
    fn comments_and_indent_map_every_selection_and_exclude_the_next_row() {
        let (mut ed, mut doc) = fixture("x.py", "  x x\n    x\nuntouched\n  x");
        ed.set_head(2, false);
        ed.select_occurrences(&doc, true).unwrap();
        let original = ed.ordered().collect::<Vec<_>>();
        assert!(ed.command(&mut doc, "comment"));
        assert_eq!(doc.text, "  # x x\n  #   x\nuntouched\n  # x");
        assert!(ed.ordered().all(|c| &doc.text[c.range()] == "x"));
        ed.undo(&mut doc);
        assert_eq!(ed.ordered().collect::<Vec<_>>(), original);
        ed.redo(&mut doc);
        assert!(ed.command(&mut doc, "comment"));
        assert_eq!(ed.ordered().collect::<Vec<_>>(), original);
        assert!(ed.command(&mut doc, "selectLine"));
        assert_eq!(ed.selection_count(), 3);
        ed.indent(&mut doc, false);
        assert_eq!(doc.text, "      x x\n        x\nuntouched\n      x");
        assert_eq!(ed.selected(&doc), "  x x\n");
        ed.indent(&mut doc, true);
        assert_eq!(ed.selected(&doc), "  x x\n");
        assert!(!doc.dirty());
        ed.undo(&mut doc);
        assert_eq!(ed.selection_count(), 3);
        assert_eq!(ed.selected(&doc), "  x x\n");
    }

    #[test]
    fn delete_disjoint_blocks_at_eof_and_trim_are_undoable() {
        let (mut ed, mut doc) = fixture("x.rs", "k k  \nskip\nk\nstay\nk\t");
        ed.select_occurrences(&doc, true).unwrap();
        assert!(ed.command(&mut doc, "trimTrailing"));
        assert_eq!(doc.text, "k k\nskip\nk\nstay\nk");
        assert!(ed.ordered().all(|c| &doc.text[c.range()] == "k"));
        assert!(ed.command(&mut doc, "deleteLine"));
        assert_eq!(doc.text, "skip\nstay");
        assert_eq!(ed.ordered().map(|c| c.head).collect::<Vec<_>>(), [1, 3, 6]);
        ed.undo(&mut doc);
        assert_eq!(ed.selection_count(), 4);
        ed.undo(&mut doc);
        assert!(!doc.dirty());
        ed.redo(&mut doc);
        ed.redo(&mut doc);
        assert_eq!(doc.text, "skip\nstay");
    }

    #[test]
    fn adjacent_join_commands_consume_each_line_break_once() {
        let (mut ed, mut doc) = fixture("x.rs", "aa\n b\n c");
        ed.toggle_cursor(&doc, 3);
        assert!(ed.command(&mut doc, "joinLines"));
        assert_eq!(doc.text, "aa b c");
        assert_eq!(ed.ordered().map(|c| c.head).collect::<Vec<_>>(), [2, 4]);
        ed.undo(&mut doc);
        assert_eq!(ed.ordered().map(|c| c.head).collect::<Vec<_>>(), [0, 3]);
    }

    #[test]
    fn move_reversed_block_preserves_column_one_boundary_and_undo() {
        let (mut ed, mut doc) = fixture("x.rs", "first\r\n猫\r\nb\r\nc\r\nlast");
        ed.jump(&doc, 4, 1, false);
        ed.jump(&doc, 2, 1, true);
        assert!(ed.command(&mut doc, "lineDown"));
        assert_eq!(doc.disk_text(), "first\r\nc\r\n猫\r\nb\r\nlast");
        assert_eq!(ed.selected(&doc), "猫\nb\n");
        assert!(ed.head < ed.anchor);
        assert!(ed.command(&mut doc, "lineUp"));
        assert_eq!(doc.text, "first\n猫\nb\nc\nlast");
        ed.undo(&mut doc);
        assert_eq!(ed.cursor(&doc), (3, 1));
        ed.undo(&mut doc);
        assert_eq!(ed.cursor(&doc), (2, 1));
        assert_eq!(ed.selected(&doc), "猫\nb\n");
        assert!(!doc.dirty());
    }

    #[test]
    fn copying_last_line_selects_corresponding_copy_and_delete_preserves_cells() {
        let (mut ed, mut doc) = fixture("x.rs", "first\n猫x");
        ed.jump(&doc, 2, 2, false);
        assert!(!ed.command(&mut doc, "lineDown"));
        for (cmd, row) in [("copyUp", 2), ("copyDown", 3)] {
            assert!(ed.command(&mut doc, cmd));
            assert_eq!(doc.text, "first\n猫x\n猫x");
            assert_eq!(ed.cursor(&doc), (row, 2));
            ed.undo(&mut doc);
        }
        assert!(ed.command(&mut doc, "deleteLine"));
        assert_eq!(doc.text, "first");
        assert_eq!(ed.cursor(&doc), (1, 3));
        assert!(ed.command(&mut doc, "deleteLine"));
        assert_eq!(doc.text, "");
        assert!(!ed.command(&mut doc, "deleteLine"));
        assert!(!ed.command(&mut doc, "lineUp"));
    }

    #[test]
    fn select_line_extends_and_join_is_one_edit() {
        let (mut ed, mut doc) = fixture("x.rs", "ab  \n\t猫\n    c");
        let original = doc.revision;
        assert!(ed.command(&mut doc, "selectLine"));
        assert_eq!(ed.selected(&doc), "ab  \n");
        assert!(ed.command(&mut doc, "selectLine"));
        assert_eq!(ed.selected(&doc), "ab  \n\t猫\n");
        assert_eq!(original, doc.revision);
        ed.select_all(&doc);
        assert!(ed.command(&mut doc, "joinLines"));
        assert_eq!(doc.text, "ab 猫 c");
        assert_eq!(ed.selected(&doc), doc.text);
        ed.undo(&mut doc);
        assert_eq!(ed.selected(&doc), "ab  \n\t猫\n    c");
        ed.set_head(0, false);
        assert!(ed.command(&mut doc, "joinLines"));
        assert_eq!(doc.text, "ab 猫\n    c");
        assert_eq!(ed.head, 2);
    }

    #[test]
    fn toggle_comments_share_indent_and_skip_blank_lines() {
        for (path, marker) in [("x.rs", "//"), ("x.py", "#"), ("x.sql", "--")] {
            let (mut ed, mut doc) = fixture(path, "  a\n\n    猫\nend");
            ed.jump(&doc, 4, 1, true);
            assert!(ed.command(&mut doc, "comment"));
            assert_eq!(doc.text, format!("  {marker} a\n\n  {marker}   猫\nend"));
            assert!(ed.command(&mut doc, "comment"));
            assert_eq!(doc.text, "  a\n\n    猫\nend");
            assert_eq!(ed.selected(&doc), "  a\n\n    猫\n");
        }
        let (mut ed, mut doc) = fixture("x.css", "a\nb");
        ed.select_all(&doc);
        ed.command(&mut doc, "comment");
        assert_eq!(doc.text, "/* a */\n/* b */");
        ed.command(&mut doc, "comment");
        assert_eq!(doc.text, "a\nb");
        ed.undo(&mut doc);
        assert_eq!(doc.text, "/* a */\n/* b */");
    }

    #[test]
    fn trimming_maps_both_selection_ends_and_retains_final_newline() {
        let (mut ed, mut doc) = fixture("x.rs", "a   \r\n猫\t\r\n");
        ed.jump(&doc, 2, 3, false);
        ed.jump(&doc, 1, 3, true);
        assert!(ed.command(&mut doc, "trimTrailing"));
        assert_eq!(doc.disk_text(), "a\r\n猫\r\n");
        assert_eq!(ed.selected(&doc), "\n猫");
        assert_eq!(ed.head, 1);
        assert!(!ed.command(&mut doc, "trimTrailing"));
        ed.undo(&mut doc);
        assert_eq!(ed.selected(&doc), "  \n猫\t");
    }

    #[test]
    fn bracket_jump_ignores_non_code_and_opens_folds() {
        let (mut ed, mut doc) = fixture("x.rs", "call(a[0], \")\", /* ) */ b) // )");
        ed.set_head(4, false);
        assert!(ed.command(&mut doc, "matchBracket"));
        assert_eq!(&doc.text[ed.head..], ") // )");
        assert!(ed.command(&mut doc, "matchBracket"));
        assert_eq!(ed.head, 4);
        let (mut ed, mut doc) = fixture("x.py", "if ok:\n    f(42)");
        assert!(ed.fold_command(&doc, "foldAll"));
        assert!(ed.folds().hidden(1));
        assert!(ed.command(&mut doc, "matchBracket"));
        assert_eq!(&doc.text[ed.head..], "(42)");
        assert!(!ed.folds().hidden(1));
        assert!(!doc.dirty());
    }

    #[test]
    fn typed_pairs_skip_wrap_and_delete_without_affecting_literal_insert() {
        let (mut ed, mut doc) = fixture("x.rs", "");
        ed.type_text(&mut doc, "(");
        assert_eq!(doc.text, "()");
        assert_eq!(ed.head, 1);
        let revision = doc.revision;
        ed.type_text(&mut doc, ")");
        assert_eq!(ed.head, 2);
        assert_eq!(doc.revision, revision);
        ed.undo(&mut doc);
        assert!(doc.text.is_empty());
        ed.type_text(&mut doc, "\"");
        assert_eq!(doc.text, "\"\"");
        ed.backspace(&mut doc);
        assert!(doc.text.is_empty());
        ed.undo(&mut doc);
        ed.delete(&mut doc);
        assert!(doc.text.is_empty());
        ed.insert(&mut doc, "[");
        ed.type_text(&mut doc, "字");
        assert_eq!(doc.text, "[字");
        ed.set_head(1, true);
        ed.type_text(&mut doc, "{");
        assert_eq!(doc.text, "[{字}");
        assert_eq!(ed.selected(&doc), "字");
        assert!(ed.head < ed.anchor);
        ed.undo(&mut doc);
        assert_eq!(ed.selected(&doc), "字");
    }

    #[test]
    fn enter_indents_pairs_and_python_but_not_comments() {
        let (mut ed, mut doc) = fixture("x.rs", "\tif ok {  }");
        ed.set_head(doc.text.find('{').unwrap() + 1, false);
        ed.newline(&mut doc);
        assert_eq!(doc.text, "\tif ok {\n\t\t\n\t}");
        assert_eq!(ed.cursor(&doc), (2, 3));
        ed.undo(&mut doc);
        assert_eq!(doc.text, "\tif ok {  }");
        let (mut ed, mut doc) = fixture("x.py", "if ok:");
        ed.set_head(doc.text.len(), false);
        ed.newline(&mut doc);
        assert_eq!(doc.text, "if ok:\n    ");
        let (mut ed, mut doc) = fixture("x.rs", "  // ");
        ed.set_head(doc.text.len(), false);
        ed.type_text(&mut doc, "{");
        ed.newline(&mut doc);
        assert_eq!(doc.text, "  // {\n  ");
    }

    #[test]
    fn continuation_lines_keep_direct_input_literal_and_only_copy_existing_indent() {
        for (path, open, close) in [
            ("x.rs", "/* outer /* nested */", "*/"),
            ("x.rs", "let s = r##\"", "\"##;"),
            ("x.py", "s = '''", "'''"),
            ("x.ts", "const s = `", "`;"),
            ("x.html", "<!--", "-->"),
            ("x.md", "~~~js\n/*", "*/\n~~~"),
        ] {
            let prefix = format!("{open}\n  {{");
            let original = format!("{prefix}\n{close}");
            let (mut ed, mut doc) = fixture(path, &original);
            ed.set_head(prefix.len(), false);
            ed.type_text(&mut doc, "(");
            assert_eq!(doc.text, format!("{prefix}(\n{close}"), "{path}");
            ed.undo(&mut doc);
            ed.newline(&mut doc);
            assert_eq!(doc.text, format!("{prefix}\n  \n{close}"), "{path}");
            ed.undo(&mut doc);
            assert_eq!(doc.text, original);
        }
    }

    #[test]
    fn pair_deletion_and_overtype_use_each_cursors_actual_context() {
        let original = "/*\n[]\n*/\n[]";
        let (mut ed, mut doc) = fixture("x.rs", original);
        let at = original.find(']').unwrap();
        ed.set_head(at, false);
        ed.type_text(&mut doc, "]");
        assert_eq!(doc.text, "/*\n[]]\n*/\n[]");
        ed.undo(&mut doc);
        ed.set_head(at, false);
        ed.toggle_cursor(&doc, original.rfind(']').unwrap());
        ed.backspace(&mut doc);
        assert_eq!(doc.text, "/*\n]\n*/\n");
        ed.undo(&mut doc);
        assert_eq!(doc.text, original);
        let (mut ed, mut doc) = fixture("x.rs", "/*\n\"\"\n*/");
        ed.set_head(4, false);
        ed.delete(&mut doc);
        assert_eq!(doc.text, "/*\n\"\n*/");
    }

    #[test]
    fn interpolation_and_fenced_dialect_return_to_code() {
        let (mut ed, mut doc) = fixture("x.ts", "let s = `text\n$\n`");
        ed.set_head(doc.text.find('$').unwrap() + 1, false);
        ed.type_text(&mut doc, "{");
        assert_eq!(doc.text, "let s = `text\n${}\n`");
        ed.newline(&mut doc);
        assert_eq!(doc.text, "let s = `text\n${\n    \n}\n`");
        let (mut ed, mut doc) = fixture("x.md", "~~~python\nif ok:\n~~~");
        ed.set_head(doc.text.find(':').unwrap() + 1, false);
        ed.newline(&mut doc);
        assert_eq!(doc.text, "~~~python\nif ok:\n    \n~~~");
    }
}
