//! Reversible selection expansion. Each original cursor owns a nested chain
//! of byte ranges. Only the visible selections are merged, never the chains.
use super::*;
use crate::brackets::Brackets;
use std::cmp::Reverse;

#[cfg(test)]
#[path = "smart_select_tests.rs"]
mod tests;

type Span = Range<usize>;

struct Chain {
    origin: Cursor,
    ranges: Vec<Span>,
}

impl Chain {
    fn at(&self, depth: usize) -> Cursor {
        let i = depth.min(self.ranges.len());
        if i == 0 {
            return self.origin;
        }
        let range = &self.ranges[i - 1];
        if self.origin.anchor > self.origin.head {
            Cursor::new(range.end, range.start)
        } else {
            Cursor::new(range.start, range.end)
        }
    }
}

pub(super) struct State {
    id: u64,
    revision: u64,
    address: usize,
    len: usize,
    language: String,
    path: Option<std::path::PathBuf>,
    subwords: bool,
    whitespace: bool,
    chains: Vec<Chain>,
    depth: usize,
    max_depth: usize,
    whole_word: bool,
    primary: Cursor,
    secondary: Vec<Cursor>,
}

impl State {
    fn new(
        ed: &Editor,
        doc: &Document,
        provided: Option<&[Vec<Span>]>,
        subwords: bool,
        whitespace: bool,
    ) -> Self {
        // Protocol answers are positional, primary first, regardless of its
        // document position. Never assign a short response to other cursors.
        let supplied = provided.filter(|p| p.len() == ed.selection_count());
        let mut chains = Vec::with_capacity(ed.selection_count());
        let mut local = Vec::new();
        for (i, origin) in std::iter::once(ed.primary())
            .chain(ed.secondary.iter().copied())
            .enumerate()
        {
            let selection = origin.range();
            let mut ranges: Vec<_> = supplied
                .into_iter()
                .flat_map(|p| &p[i])
                .filter(|r| contains(r, &selection) && valid(&doc.text, r))
                .cloned()
                .collect();
            if ranges.is_empty() {
                local.push(i);
            }
            add_word(&doc.text, origin.head, subwords, &mut ranges);
            ranges.push(0..doc.text.len());
            chains.push(Chain { origin, ranges });
        }
        if !local.is_empty() {
            brackets(doc, &ed.folds, &mut chains, local);
        }
        // All chains end at the entire document. The first one reaching
        // that range covers the others, so deeper steps are invisible.
        let mut max_depth = usize::MAX;
        for chain in &mut chains {
            nested(doc, &ed.folds, chain, whitespace);
            max_depth = max_depth.min(chain.ranges.len());
        }
        Self {
            id: doc.id,
            revision: doc.revision,
            address: doc.text.as_ptr() as usize,
            len: doc.text.len(),
            language: doc.language.clone(),
            path: doc.path.clone(),
            subwords,
            whitespace,
            chains,
            depth: 0,
            max_depth,
            whole_word: ed.whole_word,
            primary: ed.primary(),
            secondary: ed.secondary.clone(),
        }
    }

    fn current(&self, ed: &Editor, doc: &Document) -> bool {
        self.id == doc.id
            && self.revision == doc.revision
            && self.address == doc.text.as_ptr() as usize
            && self.len == doc.text.len()
            && self.language == doc.language
            && self.path == doc.path
            && self.primary == ed.primary()
            && self.secondary == ed.secondary
    }

    fn step(&mut self, ed: &mut Editor, doc: &Document, forward: bool) -> bool {
        let mut depth = self.depth;
        let limit = if forward { self.max_depth } else { 0 };
        while depth != limit {
            if forward {
                depth += 1;
            } else {
                depth -= 1;
            }
            // Traverse the same levels backwards, even after a merge.
            ed.use_primary(self.chains[0].at(depth));
            ed.secondary.clear();
            ed.secondary
                .extend(self.chains[1..].iter().map(|c| c.at(depth)));
            ed.compact();
            let same = |a: Cursor, b: Cursor| a.head == b.head && a.anchor == b.anchor;
            if same(self.primary, ed.primary())
                && self.secondary.len() == ed.secondary.len()
                && self
                    .secondary
                    .iter()
                    .zip(&ed.secondary)
                    .all(|(&a, &b)| same(a, b))
            {
                continue;
            }
            ed.whole_word = depth == 0 && self.whole_word;
            ed.check_snippet_selection();
            // Reveal hidden endpoints, preserving folded children that are
            // entirely inside the new selection.
            ed.resync(doc);
            self.depth = depth;
            self.primary = ed.primary();
            self.secondary.clone_from(&ed.secondary);
            return true;
        }
        // A fully covered chain may have advanced invisibly. Keep the
        // original affinity and column metadata on an unsuccessful move.
        ed.use_primary(self.primary);
        ed.secondary.clone_from(&self.secondary);
        false
    }
}

impl Editor {
    pub fn smart_valid(&self, doc: &Document) -> bool {
        self.smart.as_deref().is_some_and(|s| s.current(self, doc))
    }

    pub fn reset_smart(&mut self) {
        self.smart = None;
    }

    pub fn smart_select(
        &mut self,
        doc: &Document,
        forward: bool,
        provided: Option<&[Vec<Range<usize>>]>,
    ) -> bool {
        self.smart_select_with_options(doc, forward, provided, true, true)
    }

    pub fn smart_select_with_options(
        &mut self,
        doc: &Document,
        forward: bool,
        provided: Option<&[Vec<Range<usize>>]>,
        subwords: bool,
        whitespace: bool,
    ) -> bool {
        self.resync(doc);
        if !doc.text.is_char_boundary(self.head)
            || !doc.text.is_char_boundary(self.anchor)
            || snap(&doc.text, self.head) != self.head
            || snap(&doc.text, self.anchor) != self.anchor
        {
            self.reset_smart();
            return false;
        }
        let mut state = match self.smart.take() {
            Some(s)
                if s.current(self, doc) && s.subwords == subwords && s.whitespace == whitespace =>
            {
                s
            }
            _ if !forward => return false,
            _ => Box::new(State::new(self, doc, provided, subwords, whitespace)),
        };
        let changed = state.step(self, doc, forward);
        self.smart = Some(state);
        changed
    }
}

fn contains(outer: &Span, inner: &Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn valid(text: &str, range: &Span) -> bool {
    !range.is_empty()
        && text.get(range.clone()).is_some()
        && snap(text, range.start) == range.start
        && snap(text, range.end) == range.end
}

fn add_word(text: &str, head: usize, subwords: bool, out: &mut Vec<Span>) {
    let part = |glyph: &&str| {
        let ch = glyph.chars().next().unwrap();
        !ch.is_whitespace() && (!ch.is_ascii_punctuation() || matches!(ch, '_' | '-'))
    };
    // Bound work on generated files. Probe in whole graphemes, not bytes.
    let before = text[..head]
        .graphemes(true)
        .rev()
        .take_while(part)
        .take(500)
        .map(str::len)
        .sum::<usize>();
    let after = text[head..]
        .graphemes(true)
        .take_while(part)
        .take(500)
        .map(str::len)
        .sum::<usize>();
    let body = &text[head - before..head + after];
    let name = body.trim_matches('-');
    if name.is_empty() {
        return;
    }
    let start = head - before + (body.len() - body.trim_start_matches('-').len());
    if head < start || head > start + name.len() {
        return;
    }
    if subwords && let Some(piece) = subword(name, head - start) {
        out.push(start + piece.start..start + piece.end);
    }
    out.push(start..start + name.len());
}

fn subword(name: &str, at: usize) -> Option<Span> {
    let mut parts = name
        .grapheme_indices(true)
        .map(|(i, g)| (i, g.chars().next().unwrap()))
        .peekable();
    let mut previous: Option<char> = None;
    let mut start = 0;
    while let Some((i, ch)) = parts.next() {
        let separator = matches!(ch, '_' | '-');
        let hump = ch.is_uppercase()
            && previous.is_some_and(|p| {
                p.is_lowercase()
                    || (p.is_uppercase() && parts.peek().is_some_and(|(_, c)| c.is_lowercase()))
            });
        if separator || hump {
            if start < i && start <= at && (at < i || (separator && at == i)) {
                return Some(start..i);
            }
            start = if separator {
                parts.peek().map_or(name.len(), |(p, _)| *p)
            } else {
                i
            };
        }
        previous = Some(ch);
    }
    (start <= at && start < name.len()).then_some(start..name.len())
}

fn line_span(doc: &Document, folds: &Folds, line: usize) -> Span {
    let start = folds.start(line).unwrap();
    let end = folds.start(line + 1).map_or(doc.text.len(), |n| n - 1);
    start..end
}

// Sweep the lexical bracket index once for all cursors. Pairs never cross,
// so only the active ancestor stack is needed at each successive caret.
fn brackets(doc: &Document, folds: &Folds, chains: &mut [Chain], mut local: Vec<usize>) {
    // Thousands of cursors inside generated, deeply nested arrays must
    // not allocate every pair for every cursor. Prefer the closest pairs.
    let max_ancestors = (256 * 1024 / local.len()).max(8);
    local.sort_unstable_by_key(|&i| chains[i].origin.head);
    let mut index = Brackets::default();
    index.sync(doc);
    let mut stack: Vec<(usize, usize)> = vec![];
    let mut from = 0;
    for i in local {
        let chain = &mut chains[i];
        let head = chain.origin.head;
        while stack.last().is_some_and(|&(_, end)| end < head) {
            stack.pop();
        }
        for (j, &b) in doc.text.as_bytes()[from..head].iter().enumerate() {
            if matches!(b, b'(' | b'[' | b'{')
                && let Some((left, right)) = index.pair(from + j)
                && left == from + j
                && right >= head
            {
                stack.push((left, right));
            }
        }
        from = head;
        for &(left, right) in stack.iter().rev().take(max_ancestors) {
            chain.ranges.push(left + 1..right);
            chain.ranges.push(left..right + 1);
            let row = folds.line_of(left);
            if row == folds.line_of(right) {
                continue;
            }
            // Include a block's signature. When the brace sits on its own
            // line, an equally indented nonempty line above is the header.
            let mut line = line_span(doc, folds, row);
            if line.start < left && doc.text[line.start..left].trim().is_empty() {
                chain.ranges.push(line.start..right + 1);
            }
            if row > 0 && doc.text[line.start..left].trim().is_empty() {
                let above = line_span(doc, folds, row - 1);
                if doc.text[above.clone()].trim().is_empty()
                    || !doc.text[above.clone()].starts_with(&doc.text[line.start..left])
                {
                    continue;
                }
                if leading(&doc.text[above.clone()]) != left - line.start {
                    continue;
                }
                line = above;
            }
            let start = line.start + leading(&doc.text[line.clone()]);
            chain.ranges.push(start..right + 1);
            chain.ranges.push(line.start..right + 1);
        }
    }
}

fn leading(s: &str) -> usize {
    s.len() - s.trim_start_matches([' ', '\t']).len()
}

fn nested(doc: &Document, folds: &Folds, chain: &mut Chain, whitespace: bool) {
    let original = chain.origin.range();
    let mut candidates = std::mem::take(&mut chain.ranges);
    let first = line_span(doc, folds, folds.line_of(chain.origin.head));
    if doc.text[first.clone()].trim().is_empty() {
        candidates.push(first);
    }
    candidates.sort_unstable_by_key(|r| (Reverse(r.start), r.end));
    let mut inner = original;
    for range in candidates {
        if range == inner || !contains(&range, &inner) || !valid(&doc.text, &range) {
            continue;
        }
        if whitespace {
            let first = folds.line_of(inner.start);
            let last = folds.line_of(inner.end);
            if first != folds.line_of(range.start) || last != folds.line_of(range.end) {
                let a = line_span(doc, folds, first);
                let b = line_span(doc, folds, last);
                let trimmed = a.start + leading(&doc.text[a.clone()])
                    ..b.start + doc.text[b.clone()].trim_end_matches([' ', '\t']).len();
                for extra in [trimmed, a.start..b.end] {
                    if extra != inner
                        && extra != range
                        && contains(&range, &extra)
                        && contains(&extra, &inner)
                        && valid(&doc.text, &extra)
                    {
                        inner = extra;
                        chain.ranges.push(inner.clone());
                    }
                }
            }
        }
        inner = range;
        chain.ranges.push(inner.clone());
    }
}
