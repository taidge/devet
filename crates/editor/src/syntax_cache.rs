//! Physical-line lexer shared by all views of a document. Keep sparse state
//! checkpoints even when the token pages for old viewports are evicted.
use crate::{
    model::Document,
    syntax::{self, State, Token},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

const PAGE_LINES: usize = 32;
const PAGE_BYTES: usize = 8192;
const MAX_PAGES: usize = 128;
const MAX_TOKENS: usize = 65536;

#[derive(Clone, Debug)]
pub struct LineSyntax {
    pub before: State,
    pub after: State,
    pub tokens: Arc<[Token]>,
}

#[derive(Clone, Debug)]
struct Row {
    // Relative to page start so suffix pages survive byte displacements.
    offset: usize,
    syntax: LineSyntax,
}

#[derive(Clone, Debug)]
struct Page {
    rows: Vec<Row>,
    count: usize,
    used: u64,
}

// Structural passes traverse entire files. A bit per source byte (only
// through the last delimiter) and three masks for up to 32 lines let
// folding and bracket matching skip re-lexing evicted pages.
#[derive(Clone, Debug, Default)]
struct Structure {
    fence: u64,
    comment: u64,
    string: u64,
    brackets: Vec<u64>,
}

impl Structure {
    fn record(&mut self, n: usize, state: &State) {
        if state.in_fence() {
            self.fence |= 1 << n;
        }
        if state.in_block_comment() {
            self.comment |= 1 << n;
        }
        if state.in_string() {
            self.string |= 1 << n;
        }
    }

    fn build(text: &str, start: usize, end: usize, page: &Page) -> Self {
        const {
            assert!(PAGE_LINES < 64);
        }
        let mut result = Self::default();
        result.record(0, &page.rows[0].syntax.before);
        for (n, row) in page.rows.iter().enumerate() {
            result.record(n + 1, &row.syntax.after);
            let last = page.rows.get(n + 1).map_or(end, |next| start + next.offset) - 1;
            let line = &text[start + row.offset..last];
            for (local, _) in crate::brackets::delimiters(line, &row.syntax.tokens) {
                let byte = row.offset + local;
                if result.brackets.len() <= byte / 64 {
                    result.brackets.resize(byte / 64 + 1, 0);
                }
                result.brackets[byte / 64] |= 1 << (byte % 64);
            }
        }
        result
    }
}

pub(crate) struct StructuralLine<'a> {
    pub source: &'a str,
    pub offset: usize,
    base: usize,
    bit: u64,
    summary: Arc<Structure>,
}

impl StructuralLine<'_> {
    pub fn enters_fence(&self) -> bool {
        self.summary.fence & (self.bit << 1) != 0
    }
    pub fn in_fence(&self) -> bool {
        self.summary.fence & self.bit != 0
    }
    pub fn fence_boundary(&self) -> bool {
        self.enters_fence() != self.in_fence()
    }
    pub fn in_string(&self) -> bool {
        self.summary.string & self.bit != 0
    }
    pub fn in_comment(&self) -> bool {
        self.summary.comment & self.bit != 0
    }
    pub fn ends_in_comment(&self) -> bool {
        self.summary.comment & (self.bit << 1) != 0
    }

    pub fn delimiters(&self) -> impl Iterator<Item = (usize, u8)> + '_ {
        let mut pos = self.offset - self.base;
        let start = pos;
        let end = pos + self.source.len();
        std::iter::from_fn(move || {
            while pos < end {
                let word = self.summary.brackets.get(pos / 64)? & (u64::MAX << (pos % 64));
                let word_start = pos / 64 * 64;
                if word == 0 {
                    pos = word_start + 64;
                    continue;
                }
                let byte = word_start + word.trailing_zeros() as usize;
                if byte >= end {
                    return None;
                }
                pos = byte + 1;
                let local = byte - start;
                return Some((local, self.source.as_bytes()[local]));
            }
            None
        })
    }
}

#[derive(Clone, Debug)]
struct Block {
    structure: Arc<Structure>,
    id: u64,
    start: usize,
    // Includes LF or a virtual final newline (even for an empty document).
    end: usize,
    before: State,
    after: State,
}

#[derive(Clone, Debug, Default)]
struct Index {
    language: String,
    revision: u64,
    len: usize,
    previous_len: usize,
    // Number of unchanged bytes on each side across edits since last query.
    unchanged: Option<(usize, usize)>,
    blocks: Vec<Block>,
    pages: BTreeMap<u64, Page>,
    tokens: usize,
    tick: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Cache(Mutex<Index>);

impl Clone for Cache {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.0.lock().unwrap().clone()))
    }
}

impl Cache {
    // The caller has validated and normalized every edit. Bytes outside
    // this interval have exactly the same contents as before the transaction.
    pub(crate) fn edited(
        &mut self,
        revision: u64,
        old_len: usize,
        new_len: usize,
        prefix: usize,
        suffix: usize,
    ) {
        let index = self.0.get_mut().unwrap();
        if index.revision != revision || index.len != old_len {
            return;
        }
        if index.unchanged.is_none() {
            index.previous_len = old_len;
        }
        index.unchanged = Some(match index.unchanged {
            None => (prefix, suffix),
            Some((a, b)) => (a.min(prefix), b.min(suffix)),
        });
        index.revision += 1;
        index.len = new_len;
    }
}

impl Document {
    /// Lex the physical line containing this UTF-8 byte. A newline belongs to
    /// the preceding line. Tokens are relative to that line's start.
    pub fn line_syntax(&self, at: usize) -> LineSyntax {
        self.syntax_index()
            .lookup(&self.text, at.min(self.text.len()))
    }

    pub(crate) fn structural_lines(&self) -> impl Iterator<Item = StructuralLine<'_>> {
        let mut offset = 0;
        let mut current = None;
        let mut bit = 0u64;
        self.text.split('\n').map(move |source| {
            if current.as_ref().is_none_or(|&(_, end, _)| offset >= end) {
                let mut index = self.syntax_index();
                let i = index.blocks.partition_point(|b| b.end <= offset);
                if i == index.blocks.len() {
                    index.append(&self.text, self.text.len() + 1);
                }
                let block = &index.blocks[i];
                current = Some((block.start, block.end, block.structure.clone()));
                bit = 1;
            }
            let (base, _, summary) = current.as_ref().unwrap();
            let row = StructuralLine {
                offset,
                source,
                base: *base,
                bit,
                summary: summary.clone(),
            };
            offset += source.len() + 1;
            bit <<= 1;
            row
        })
    }

    fn syntax_index(&self) -> std::sync::MutexGuard<'_, Index> {
        let mut index = self.syntax_cache.0.lock().unwrap();
        if index.language != self.language
            || index.revision != self.revision
            || index.len != self.text.len()
        {
            *index = Index {
                language: self.language.clone(),
                revision: self.revision,
                len: self.text.len(),
                ..Index::default()
            };
        }
        if let Some((prefix, suffix)) = index.unchanged.take() {
            index.repair(&self.text, prefix, suffix);
        }
        index
    }
}

impl Index {
    fn frontier(&self) -> usize {
        self.blocks.last().map_or(0, |b| b.end)
    }
    fn state(&self) -> State {
        self.blocks
            .last()
            .map_or_else(State::default, |b| b.after.clone())
    }

    fn forget(&mut self, id: u64) {
        if let Some(page) = self.pages.remove(&id) {
            self.tokens -= page.count;
        }
    }

    fn retain(&mut self, id: u64, page: Page) {
        // A single pathological line can exceed the whole budget.
        if page.count > MAX_TOKENS {
            return;
        }
        while self.pages.len() >= MAX_PAGES || self.tokens + page.count > MAX_TOKENS {
            let oldest = self.pages.iter().min_by_key(|(_, p)| p.used).unwrap().0;
            self.forget(*oldest);
        }
        self.tokens += page.count;
        self.pages.insert(id, page);
    }

    fn scan(
        &mut self,
        text: &str,
        start: usize,
        limit: usize,
        mut state: State,
    ) -> (Page, usize, State) {
        self.tick += 1;
        let mut page = Page {
            rows: Vec::new(),
            count: 0,
            used: self.tick,
        };
        let mut end = start;
        while end < limit && end - start < PAGE_BYTES && page.rows.len() < PAGE_LINES {
            let offset = end - start;
            let line = text[end..]
                .split_once('\n')
                .map_or(&text[end..], |(line, _)| line);
            if offset != 0 && offset + line.len() > PAGE_BYTES {
                break;
            }
            let input = state.clone();
            let tokens = syntax::tokenize(line, &self.language, &mut state);
            page.count += tokens.len();
            page.rows.push(Row {
                offset,
                syntax: LineSyntax {
                    before: input,
                    after: state.clone(),
                    tokens: tokens.into(),
                },
            });
            end += line.len() + 1;
        }
        (page, end, state)
    }

    fn build(&mut self, text: &str, limit: usize) -> (Block, Page) {
        let start = self.frontier();
        let before = self.state();
        let (page, end, after) = self.scan(text, start, limit, before.clone());
        let structure = Arc::new(Structure::build(text, start, end, &page));
        (
            Block {
                id: self.tick,
                start,
                end,
                before,
                after,
                structure,
            },
            page,
        )
    }

    fn append(&mut self, text: &str, limit: usize) {
        let (block, page) = self.build(text, limit);
        self.retain(block.id, page);
        self.blocks.push(block);
    }

    fn repair(&mut self, text: &str, prefix: usize, suffix: usize) {
        let keep = self.blocks.partition_point(|b| b.end <= prefix);
        if keep == self.blocks.len() {
            return;
        }
        // The index may stop before EOF. The shift comes from document
        // lengths, never from the last requested row.
        let shift = self.len as isize - self.previous_len as isize;
        let mut tail = self.blocks.split_off(keep).into_iter();
        while let Some(block) = tail.next() {
            // Require the preceding LF too, so deleting a newline cannot
            // accidentally preserve a suffix starting halfway through a line.
            if block.start <= self.previous_len - suffix {
                self.forget(block.id);
                continue;
            }
            let boundary = block.start.checked_add_signed(shift).unwrap();
            while self.frontier() < boundary {
                self.append(text, boundary);
            }
            if self.state() == block.before {
                for mut next in std::iter::once(block).chain(tail) {
                    next.start = next.start.checked_add_signed(shift).unwrap();
                    next.end = next.end.checked_add_signed(shift).unwrap();
                    self.blocks.push(next);
                }
                break;
            }
            // The text matches but a delimiter upstream changed its meaning.
            self.forget(block.id);
        }
    }

    fn lookup(&mut self, text: &str, at: usize) -> LineSyntax {
        let i = self.blocks.partition_point(|b| b.end <= at);
        let row = |page: &Page, start: usize| {
            let n = page.rows.partition_point(|r| r.offset <= at - start);
            page.rows[n - 1].syntax.clone()
        };
        if let Some(block) = self.blocks.get(i) {
            let (id, start) = (block.id, block.start);
            self.tick += 1;
            if let Some(page) = self.pages.get_mut(&id) {
                page.used = self.tick;
                return row(page, start);
            }
            let (page, _, _) = self.scan(text, start, block.end, block.before.clone());
            let result = row(&page, start);
            self.retain(id, page);
            return result;
        }
        loop {
            let (block, page) = self.build(text, text.len() + 1);
            let result = (at < block.end).then(|| row(&page, block.start));
            self.retain(block.id, page);
            self.blocks.push(block);
            if let Some(result) = result {
                return result;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kernel::Editor,
        model::{Change, Tabs},
    };

    fn document(text: &str) -> Document {
        let mut tabs = Tabs::default();
        tabs.open("test.rs".into(), text.into());
        tabs.docs.pop().unwrap()
    }

    fn compare(doc: &Document) {
        let mut state = State::default();
        let mut start = 0;
        for (number, row) in doc.structural_lines().enumerate() {
            let line = row.source;
            assert_eq!(row.offset, start);
            assert_eq!(row.in_comment(), state.in_block_comment());
            assert_eq!(row.in_fence(), state.in_fence());
            assert_eq!(row.in_string(), state.in_string());
            let actual = doc.line_syntax(start + line.len());
            assert_eq!(actual.before, state, "input for line {number}");
            let expected = syntax::tokenize(line, &doc.language, &mut state);
            assert_eq!(&*actual.tokens, expected, "tokens for line {number}");
            assert!(
                row.delimiters()
                    .eq(crate::brackets::delimiters(line, &expected))
            );
            assert_eq!(row.ends_in_comment(), state.in_block_comment());
            assert_eq!(actual.after, state, "output of line {number}");
            start += line.len() + 1;
        }
    }

    #[test]
    fn suffix_reuses_tokens_only_after_lexical_convergence() {
        let mut doc = document(&format!(
            "//\n{}*/\n{}fn tail() {{}}",
            "plain\n".repeat(90),
            "line\n".repeat(45)
        ));
        let last = doc.line_syntax(doc.text.len()).tokens;
        let middle = doc.line_syntax(300).tokens;
        assert!(Arc::ptr_eq(&middle, &doc.line_syntax(300).tokens));
        doc.apply(
            0,
            vec![Change {
                from: 0,
                to: 2,
                insert: "/*\n额外的行".into(),
            }],
        )
        .unwrap();
        let inside = doc.line_syntax(300);
        assert!(inside.before.in_block_comment());
        assert_eq!(inside.tokens[0].1, "tok-comment");
        assert!(!Arc::ptr_eq(&middle, &inside.tokens));
        assert!(Arc::ptr_eq(&last, &doc.line_syntax(doc.text.len()).tokens));
        compare(&doc);
        doc.apply(
            1,
            vec![Change {
                from: 0,
                to: 7,
                insert: "//".into(),
            }],
        )
        .unwrap();
        assert!(Arc::ptr_eq(&last, &doc.line_syntax(doc.text.len()).tokens));
        compare(&doc);
    }

    #[test]
    fn undo_redo_language_change_and_whole_document_swap() {
        let mut doc = document("fn f() {}\r\ninner()\n");
        let mut ed = Editor::default();
        ed.resync(&doc);
        compare(&doc);
        ed.insert(&mut doc, "/*");
        assert!(doc.line_syntax(doc.text.len()).before.in_block_comment());
        ed.undo(&mut doc);
        assert!(!doc.line_syntax(doc.text.len()).before.in_block_comment());
        ed.redo(&mut doc);
        compare(&doc);
        doc.language = "Plain Text".into();
        compare(&doc);
        doc.language = "Rust".into();
        compare(&doc);
        let len = doc.disk_text().len();
        let (old, _) = doc
            .replace_raw_lines(vec![(0..len, "let β = 2;\n".into())])
            .unwrap();
        compare(&doc);
        doc.swap_lines(old);
        compare(&doc);
    }

    #[test]
    fn sparse_queries_do_not_pin_a_whole_file_of_tokens() {
        let mut doc = document(&format!(
            "/*\n{}*/\n",
            "abc\n".repeat(PAGE_LINES * (MAX_PAGES + 10))
        ));
        assert!(doc.line_syntax(3).before.in_block_comment());
        assert_eq!(doc.syntax_cache.0.lock().unwrap().blocks.len(), 1);
        assert!(!doc.line_syntax(usize::MAX).before.in_block_comment());
        let index = doc.syntax_cache.0.lock().unwrap();
        assert!(index.pages.len() <= MAX_PAGES);
        assert!(index.tokens <= MAX_TOKENS);
        assert!(!index.pages.contains_key(&index.blocks[0].id));
        drop(index);
        assert_eq!(doc.line_syntax(5).tokens[0].1, "tok-comment");
        doc.apply(
            0,
            vec![Change {
                from: 0,
                to: 2,
                insert: "//".into(),
            }],
        )
        .unwrap();
        compare(&doc);
    }

    #[test]
    fn structure_only_passes_do_not_revive_evicted_pages() {
        let doc = document(&format!(
            "{}{}\n{}",
            "x".repeat(63),
            "([{}])",
            "a(b[1]) /* ) */\n".repeat(5010)
        ));
        let measure = || {
            doc.structural_lines()
                .map(|l| l.delimiters().count())
                .sum::<usize>()
        };
        assert_eq!(measure(), 6 + 4 * 5010);
        let tick = doc.syntax_cache.0.lock().unwrap().tick;
        assert!(tick > MAX_PAGES as u64);
        assert_eq!(measure(), 6 + 4 * 5010);
        assert_eq!(tick, doc.syntax_cache.0.lock().unwrap().tick);
    }

    #[test]
    fn long_lines_are_isolated_and_affect_subsequent_lines() {
        let doc = document(&format!(
            "head\n{}/*\nfn suppressed() {{}}\n*/",
            "x+".repeat(MAX_TOKENS)
        ));
        let head = doc.line_syntax(0);
        let body = doc.line_syntax(doc.text.find("fn ").unwrap());
        assert!(body.before.in_block_comment());
        assert!(Arc::ptr_eq(&head.tokens, &doc.line_syntax(0).tokens));
        let index = doc.syntax_cache.0.lock().unwrap();
        assert!(index.tokens <= MAX_TOKENS);
        assert!(index.blocks.len() >= 3);
    }

    #[test]
    fn coalesced_transactions_match_full_lexing_at_utf8_and_page_boundaries() {
        let mut doc = document(&"fn a() {\n    /* 🦀 */\n    let s = r#\"字\"#;\n}\n".repeat(60));
        let mut seed = 1234567u32;
        let mut pick = |n: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as usize % n
        };
        let fragments = [
            "/*", "*/", "\r\n", "🦀", "\"#", "//", "", "r#\"", "\n\n", "{foo}",
        ];
        for i in 0..120 {
            let at = pick(doc.text.len() + 1);
            let a = doc.text.floor_char_boundary(at);
            let b = doc
                .text
                .ceil_char_boundary((at + pick(12)).min(doc.text.len()));
            let change = Change {
                from: doc.text[..a].encode_utf16().count(),
                to: doc.text[..b].encode_utf16().count(),
                insert: fragments[pick(fragments.len())].into(),
            };
            doc.apply(doc.revision, vec![change]).unwrap();
            if i % 3 == 0 {
                let _ = doc.line_syntax(pick(doc.text.len() + 1));
                compare(&doc);
            }
        }
        compare(&doc);
    }
}
