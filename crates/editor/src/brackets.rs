//! Per-view index of bracket pairs and indentation blocks. All positions are
//! absolute UTF-8 offsets into Document::text, never UTF-16 edit coordinates.
use crate::model::Document;

const TAB: usize = 4;
const MAX_LEVEL: usize = 64;
// Bound both time per revision and storage on large/generated input. Never
// expose a truncated parse as unmatched brackets at the end of the prefix.
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_MARKS: usize = 128 * 1024;
const MAX_LINES: usize = 128 * 1024;
const UNPAIRED: u32 = u32::MAX;

#[derive(Debug)]
struct Mark {
    byte: u32,
    mate: u32,
    depth: u32,
}

#[derive(Debug, Default)]
struct Line {
    byte: u32,
    level: u32,
    // Inclusive run of lines at least this deeply indented.
    first: u32,
    last: u32,
}

#[derive(Debug, Default)]
pub struct Brackets {
    source: Option<(u64, u64, usize, usize)>,
    language: String,
    tab_width: usize,
    marks: Vec<Mark>,
    lines: Vec<Line>,
}

impl Brackets {
    /// A cursor move or scroll does not invalidate either index.
    pub fn sync(&mut self, doc: &Document) {
        self.sync_with_tab(doc, TAB);
    }

    /// Synchronize bracket pairs and indentation guides using `tab_width` cells per indent level.
    pub fn sync_with_tab(&mut self, doc: &Document, tab_width: usize) {
        let tab_width = tab_width.clamp(1, 16);
        let stamp = (
            doc.id,
            doc.revision,
            doc.text.as_ptr() as usize,
            doc.text.len(),
        );
        if self.source == Some(stamp)
            && self.language == doc.language
            && self.tab_width == tab_width
        {
            return;
        }
        self.source = Some(stamp);
        self.language.clone_from(&doc.language);
        self.tab_width = tab_width;
        self.marks.clear();
        self.lines.clear();
        if doc.text.len() > MAX_BYTES {
            return;
        }
        if doc.line_count() <= MAX_LINES {
            self.indentation(
                &doc.text,
                matches!(self.language.as_str(), "Python" | "YAML"),
            );
        }
        scan(doc, &mut self.marks);
    }

    fn mark(&self, byte: usize) -> Option<&Mark> {
        let byte = u32::try_from(byte).ok()?;
        self.marks
            .binary_search_by_key(&byte, |m| m.byte)
            .ok()
            .map(|i| &self.marks[i])
    }

    /// Prefer the bracket under the caret when it separates adjacent pairs.
    pub fn pair(&self, head: usize) -> Option<(usize, usize)> {
        let touching = |byte| {
            let m = self.mark(byte)?;
            let mate = m.mate as usize;
            (m.mate != UNPAIRED).then_some((byte.min(mate), byte.max(mate)))
        };
        touching(head).or_else(|| touching(head.checked_sub(1)?))
    }

    /// Zero-based lexical nesting, or usize::MAX for an unmatched delimiter.
    pub fn color(&self, byte: usize) -> Option<usize> {
        let m = self.mark(byte)?;
        Some(if m.mate == UNPAIRED {
            usize::MAX
        } else {
            m.depth as usize
        })
    }

    fn indentation(&mut self, text: &str, off_side: bool) {
        let step = if self.tab_width == 0 {
            TAB
        } else {
            self.tab_width
        };
        let mut byte = 0usize;
        let mut above: Option<usize> = None;
        let mut blanks = 0usize;
        for line in text.split('\n') {
            let mut indent = 0usize;
            let mut blank = true;
            for c in line.bytes() {
                match c {
                    b' ' => indent += 1,
                    b'\t' => indent += step,
                    _ => {
                        blank = false;
                        break;
                    }
                }
            }
            let level = indent.div_ceil(step);
            if !blank {
                // Carry guides across a blank run, stopping at a dedent in
                // off-side languages where the dedent itself ends the block.
                let gap = match above {
                    Some(width) if width < indent => 1 + width / step,
                    Some(width) if width == indent || off_side => level,
                    Some(_) => 1 + indent / step,
                    None => 0,
                };
                for line in &mut self.lines[blanks..] {
                    line.level = gap.min(MAX_LEVEL) as u32;
                }
                blanks = self.lines.len() + 1;
                above = Some(indent);
            }
            self.lines.push(Line {
                byte: byte as u32,
                level: if blank {
                    0
                } else {
                    level.min(MAX_LEVEL) as u32
                },
                ..Line::default()
            });
            byte += line.len() + 1;
        }

        // Jump over already resolved runs instead of scanning the entire
        // active block once for each row that the viewport asks about.
        let lines = &mut self.lines;
        for i in 0..lines.len() {
            let mut first = i;
            while first > 0 && lines[first - 1].level >= lines[i].level {
                first = lines[first - 1].first as usize;
            }
            lines[i].first = first as u32;
        }
        for i in (0..lines.len()).rev() {
            let mut last = i;
            while last + 1 < lines.len() && lines[last + 1].level >= lines[i].level {
                last = lines[last + 1].last as usize;
            }
            lines[i].last = last as u32;
        }
    }

    /// Physical line numbers and display columns are zero-based. The active
    /// block is the one the cursor opens, closes, or sits inside, in that order.
    pub fn guides(&self, line: usize, head: usize) -> Vec<(usize, bool)> {
        let Some(row) = self.lines.get(line).filter(|r| r.level > 0) else {
            return Vec::new();
        };
        let cursor = self.lines.partition_point(|r| r.byte as usize <= head) - 1;
        let here = &self.lines[cursor];
        let active = self
            .lines
            .get(cursor + 1)
            .filter(|r| r.level == here.level + 1)
            .or_else(|| {
                cursor
                    .checked_sub(1)
                    .map(|i| &self.lines[i])
                    .filter(|r| r.level == here.level + 1)
            })
            .unwrap_or(here);
        let step = if self.tab_width == 0 {
            TAB
        } else {
            self.tab_width
        };
        let inside = (active.first..=active.last).contains(&(line as u32));
        (0..row.level)
            .map(|n| (n as usize * step, inside && n + 1 == active.level))
            .collect()
    }
}

/// Skip a quote or other delimited region, starting after the opener.
/// All delimiters are ASCII, so scanning bytes preserves UTF-8 boundaries
/// for any subsequent delimiter, even if a backslash escapes a multibyte char.
pub(crate) fn through(body: &[u8], close: &[u8], escape: bool, multiline: bool) -> usize {
    let mut i = 0;
    while i < body.len() {
        if body[i] == close[0] && body[i..].starts_with(close) {
            return i + close.len();
        }
        if body[i] == b'\n' && !multiline {
            break;
        }
        i += if escape && body[i] == b'\\' { 2 } else { 1 };
    }
    i.min(body.len())
}

pub(crate) fn block_comment(body: &[u8], nested: bool) -> usize {
    let mut depth = 1;
    let mut i = 0;
    while i + 1 < body.len() {
        if body[i..].starts_with(b"*/") {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else if nested && body[i..].starts_with(b"/*") {
            depth += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    body.len()
}

pub(crate) fn raw_rust(s: &[u8]) -> Option<usize> {
    // Also reached for the r in br"..." and cr#"..."#.
    let hashes = s[1..].iter().take(256).take_while(|&&b| b == b'#').count();
    if hashes > 255 || s.get(hashes + 1) != Some(&b'"') {
        return None;
    }
    let mut close = [b'#'; 256];
    close[0] = b'"';
    let start = hashes + 2;
    Some(start + through(&s[start..], &close[..=hashes], false, true))
}

pub(crate) fn rust_lifetime(after: &str) -> bool {
    after.chars().next().is_some_and(|c| {
        (c == '_' || c.is_alphabetic()) && !after[c.len_utf8()..].starts_with('\'')
    })
}

pub(crate) fn raw_cpp(s: &[u8]) -> Option<usize> {
    let raw = s.strip_prefix(b"R\"")?;
    let delimiter = raw.iter().take(17).position(|&b| b == b'(')?;
    if raw[..delimiter]
        .iter()
        .any(|&b| b.is_ascii_whitespace() || matches!(b, b'\\' | b')'))
    {
        return None;
    }
    let mut close = [b'"'; 18];
    close[0] = b')';
    close[1..delimiter + 1].copy_from_slice(&raw[..delimiter]);
    let start = delimiter + 3;
    Some(start + through(&s[start..], &close[..delimiter + 2], false, true))
}

// Quoted property keys may have a metadata colour. Other metadata such
// as Rust attributes may legitimately contain code brackets.
pub(crate) fn literal(token: &str, class: &str) -> bool {
    matches!(class, "tok-string" | "tok-comment")
        || class == "tok-meta" && token.starts_with(['"', '\''])
}

pub(crate) fn delimiters<'a>(
    line: &'a str,
    tokens: &'a [crate::syntax::Token],
) -> impl Iterator<Item = (usize, u8)> + 'a {
    tokens.iter().flat_map(move |(span, class)| {
        let token = &line[span.clone()];
        let code = if literal(token, class) { "" } else { token };
        code.bytes().enumerate().filter_map(move |(i, c)| {
            matches!(c, b'(' | b')' | b'[' | b']' | b'{' | b'}').then_some((span.start + i, c))
        })
    })
}

// The payload is a mark index, byte or line, depending on the caller.
// Per-kind counts keep recovery linear even for runs of unmatched closers.
#[derive(Default)]
pub(crate) struct Pairs {
    stack: Vec<(usize, usize)>,
    pending: [usize; 3],
}

impl Pairs {
    pub(crate) fn pair(&mut self, c: u8, at: usize) -> Option<usize> {
        let kind = match c {
            b'(' | b')' => 0,
            b'[' | b']' => 1,
            _ => 2,
        };
        if matches!(c, b'(' | b'[' | b'{') {
            self.pending[kind] += 1;
            self.stack.push((kind, at));
        } else if self.pending[kind] != 0 {
            while let Some((open, index)) = self.stack.pop() {
                self.pending[open] -= 1;
                if open == kind {
                    return Some(index);
                }
            }
        }
        None
    }
}

fn scan(doc: &Document, marks: &mut Vec<Mark>) {
    let mut pairs = Pairs::default();
    for syntax in doc.structural_lines() {
        let offset = syntax.offset;
        if syntax.fence_boundary() {
            pairs = Pairs::default();
        } else {
            for (local, c) in syntax.delimiters() {
                if marks.len() == MAX_MARKS {
                    marks.clear();
                    return;
                }
                let mut mark = Mark {
                    byte: (offset + local) as u32,
                    mate: UNPAIRED,
                    depth: pairs.stack.len() as u32,
                };
                if let Some(index) = pairs.pair(c, marks.len()) {
                    marks[index].mate = mark.byte;
                    mark.mate = marks[index].byte;
                    mark.depth = marks[index].depth;
                }
                marks.push(mark);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Change, Tabs};

    fn index(file: &str, text: &str) -> Brackets {
        let mut tabs = Tabs::default();
        tabs.open(file.into(), text.into());
        let mut index = Brackets::default();
        index.sync(tabs.current().unwrap());
        index
    }

    #[test]
    fn touching_pairs_prefer_the_right_and_keep_byte_offsets() {
        let source = "🙂{(界)[]}";
        let b = index("x.rs", source);
        let outer = source.find('{').unwrap();
        let left = source.find('(').unwrap();
        let right = source.find(')').unwrap();
        let inner = source.find('[').unwrap();
        assert_eq!(b.color(0), None);
        assert_eq!(b.color(outer), Some(0));
        assert_eq!(b.color(right), Some(1));
        assert_eq!(b.pair(left), Some((left, right)));
        assert_eq!(b.pair(left + 1), Some((left, right)));
        assert_eq!(b.pair(inner), Some((inner, inner + 1)));
        assert_eq!(b.pair(source.len()), Some((outer, source.len() - 1)));
        assert_eq!(b.pair(usize::MAX), None);
        assert_eq!(b.color(usize::MAX), None);
    }

    #[test]
    fn malformed_pairs_recover_without_crossing() {
        let b = index("x.ts", "{([)]} ] {()");
        assert_eq!(b.pair(0), Some((0, 5)));
        assert_eq!(b.pair(1), Some((1, 3)));
        for at in [2, 4, 7, 9] {
            assert_eq!(b.color(at), Some(usize::MAX));
        }
        assert_eq!(b.pair(7), None);
        assert_eq!(b.color(10), Some(1));
        assert_eq!(b.pair(11), Some((10, 11)));
    }

    #[test]
    fn rust_lifetimes_nested_comments_and_raw_strings() {
        let source = r####"{ &'a str; &'界 str; 'label: loop
            // }
            /* [ /* } */ ) */
            br##" ] "# } "##;
            "escaped \" ]
            )"; b'}'; '['; '🙂';
            [] }"####;
        let b = index("x.rs", source);
        assert_eq!(b.marks.len(), 4);
        assert_eq!(b.pair(0), Some((0, source.len() - 1)));
        assert_eq!(b.color(source.rfind('[').unwrap()), Some(1));
    }

    #[test]
    fn language_specific_multiline_literals_and_comments() {
        for (file, source) in [
            ("x.py", "( # )\n ''' ]\n)''' // 2 )"),
            ("x.toml", "[ \"\"\" ]\n ( \"\"\" # ]\n ]"),
            ("x.ts", "{ ` ]\n } ` /* }\n] */ }"),
            ("x.sql", "( '-- )' -- )\n /* ) */ )"),
            ("x.cpp", "{ R\"tag(\")\n })tag\" }"),
            ("x.html", "[<!-- ]\n) -->]"),
            ("x.jsonc", "{ \"(\": \"}\" // ]\n}"),
            ("x.go", "{ `\\` // }\n}"),
        ] {
            let b = index(file, source);
            assert_eq!(b.marks.len(), 2, "{file}");
            assert_eq!(b.pair(0), Some((0, source.len() - 1)), "{file}");
        }
    }

    #[test]
    fn interpolations_have_pairs_but_template_text_and_sql_dollar_quotes_do_not() {
        let source = "let s = `text (\n${call({ a: '}' })} ]`;";
        let b = index("view.ts", source);
        let open = source.find('{').unwrap();
        assert_eq!(b.marks.len(), 6);
        assert_eq!(b.color(source.find('(').unwrap()), None);
        assert_eq!(b.pair(open), Some((open, source.rfind('}').unwrap())));
        let source = "(select $text$\n  ) [\n$text$)";
        let b = index("view.sql", source);
        assert_eq!(b.marks.len(), 2);
        assert_eq!(b.pair(0), Some((0, source.len() - 1)));
    }

    #[test]
    fn markdown_fences_cannot_match_each_others_or_prose_brackets() {
        let source = "(\n~~~js\n( /* ] */\n~~~\n~~~js\n) []\n~~~\n)";
        let b = index("view.md", source);
        assert_eq!(b.pair(0), None);
        assert_eq!(b.pair(source.find(") []").unwrap()), None);
        let square = source.find("[]").unwrap();
        assert_eq!(b.pair(square), Some((square, square + 1)));
    }

    #[test]
    fn guides_follow_active_contiguous_block_across_blanks() {
        let text = "root\n\ta\n\tif {\n\t\tb\n \n\n\t}\n}\nother\n\tc";
        let b = index("x.rs", text);
        let head = text.find("if").unwrap();
        assert_eq!(b.guides(0, head), vec![]);
        assert_eq!(b.guides(1, head), vec![(0, false)]);
        assert_eq!(b.guides(3, head), vec![(0, false), (4, true)]);
        assert_eq!(
            b.guides(4, text.find('}').unwrap()),
            vec![(0, false), (4, true)]
        );
        assert_eq!(b.guides(5, 0), vec![(0, true), (4, false)]);
        assert_eq!(b.guides(9, 0), vec![(0, false)]);
        assert!(b.guides(10, 0).is_empty());
        let py = index("x.py", "if x:\n    a\n\nb");
        assert!(py.guides(2, 0).is_empty());
        let gaps = index("x.rs", "a\n\n\t\tb\n\n");
        assert_eq!(gaps.guides(1, 0), vec![(0, true)]);
        assert!(gaps.guides(3, 0).is_empty());
    }

    #[test]
    fn edits_language_changes_and_document_switches_invalidate_the_cache() {
        let mut tabs = Tabs::default();
        let id = tabs.open("x.py".into(), "# ()".into());
        let mut b = Brackets::default();
        b.sync(tabs.current().unwrap());
        assert_eq!(b.pair(2), None);
        tabs.saved(id, "x.rs".into());
        b.sync(tabs.current().unwrap());
        assert_eq!(b.pair(2), Some((2, 3)));
        tabs.edit(
            id,
            0,
            vec![Change {
                from: 3,
                to: 4,
                insert: "]".into(),
            }],
        )
        .unwrap();
        b.sync(tabs.current().unwrap());
        assert_eq!(b.color(2), Some(usize::MAX));
        tabs.open("other.rs".into(), " [] ".into());
        b.sync(tabs.current().unwrap());
        assert_eq!(b.pair(2), Some((1, 2)));
    }

    #[test]
    fn oversized_indices_never_report_false_unmatched_prefixes() {
        let b = index("x.rs", &"()".repeat(MAX_MARKS / 2 + 1));
        assert!(b.marks.is_empty());
        assert_eq!(b.color(0), None);
        let b = index("x.rs", &format!("{}x", " ".repeat(4096)));
        assert_eq!(b.guides(0, 0).len(), MAX_LEVEL);
    }

    #[test]
    fn custom_tab_width_scales_indent_guide_columns_and_rebuilds_cache() {
        let mut tabs = Tabs::default();
        tabs.open(
            "main.go".into(),
            "func main() {\n\t\tfmt.Println()\n}\n".into(),
        );
        let doc = tabs.current().unwrap();
        let mut b = Brackets::default();
        b.sync_with_tab(doc, 8);
        assert_eq!(b.guides(1, 15), vec![(0, false), (8, true)]);
        b.sync_with_tab(doc, 2);
        assert_eq!(b.guides(1, 15), vec![(0, false), (2, true)]);
    }
}
