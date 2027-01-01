//! Source ranges are independent of layout. Each visible screen row gets
//! a small forward-only cursor, so text fallback never indexes a whole file.
use crate::lsp::navigation::Usage;
use regex::Regex;
use std::{ops::Range, sync::LazyLock};
use unicode_segmentation::GraphemeCursor;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Span {
    pub bytes: Range<usize>,
    pub usage: Usage,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Word(String),
    Provider(Vec<Span>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Highlights {
    pub id: u64,
    pub revision: u64,
    pub source: Source,
}

fn word_char(ch: char) -> bool {
    if ch.is_ascii() {
        return ch == '_' || ch.is_ascii_alphanumeric();
    }
    // Unicode letters, combining marks, numbers, connector punctuation and
    // join controls, using the same word definition as regex searches.
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w").unwrap());
    WORD.is_match(ch.encode_utf8(&mut [0; 4]))
}

fn exact(text: &str, start: usize, len: usize) -> bool {
    !text[..start].chars().next_back().is_some_and(word_char)
        && !text[start + len..].chars().next().is_some_and(word_char)
        && boundary(text, start)
        && boundary(text, start + len)
}

fn boundary(text: &str, byte: usize) -> bool {
    GraphemeCursor::new(byte, text.len(), true)
        .is_boundary(text, 0)
        .unwrap_or(false)
}

/// At either edge of a word, keep the same symbol. Bound the probe around a
/// caret in generated data (e.g. a single multi-megabyte base64 literal).
pub(crate) fn word(text: &str, head: usize) -> Option<Range<usize>> {
    const MAX_BYTES: usize = 1024;
    let (mut start, mut end) = (head, head);
    for ch in text
        .get(..head)?
        .chars()
        .rev()
        .take_while(|c| word_char(*c))
    {
        start -= ch.len_utf8();
        if end - start > MAX_BYTES {
            return None;
        }
    }
    for ch in text[head..].chars().take_while(|c| word_char(*c)) {
        end += ch.len_utf8();
        if end - start > MAX_BYTES {
            return None;
        }
    }
    (start < end && boundary(text, start) && boundary(text, end)).then_some(start..end)
}

impl Source {
    pub(crate) fn covers(&self, text: &str, bytes: &Range<usize>) -> bool {
        match self {
            Self::Word(needle) => &text[bytes.clone()] == needle.as_str(),
            Self::Provider(spans) => {
                let index = spans.partition_point(|s| s.bytes.end <= bytes.start);
                spans
                    .get(index)
                    .is_some_and(|s| s.bytes.start <= bytes.start && bytes.end <= s.bytes.end)
            }
        }
    }

    pub(crate) fn next(
        &self,
        text: &str,
        current: &Range<usize>,
        backwards: bool,
    ) -> Option<usize> {
        match self {
            Self::Provider(spans) => {
                let n = spans.len();
                if n == 0 {
                    return None;
                }
                let index = if backwards {
                    spans
                        .partition_point(|s| s.bytes.end <= current.start)
                        .checked_sub(1)
                        .unwrap_or(n - 1)
                } else {
                    spans.partition_point(|s| s.bytes.start < current.end) % n
                };
                Some(spans[index].bytes.start)
            }
            Self::Word(needle) => {
                let find = |range: Range<usize>| {
                    let base = range.start;
                    let body = &text[range];
                    let matches = |&(i, _): &(usize, &str)| exact(text, base + i, needle.len());
                    if backwards {
                        body.rmatch_indices(needle.as_str()).find(matches)
                    } else {
                        body.match_indices(needle.as_str()).find(matches)
                    }
                    .map(|(i, _)| base + i)
                };
                let before = 0..current.start;
                let after = current.end..text.len();
                if backwards {
                    find(before).or_else(|| find(after))
                } else {
                    find(after).or_else(|| find(before))
                }
            }
        }
    }

    pub(super) fn row<'a>(&'a self, text: &'a str, start: usize) -> Row<'a> {
        match self {
            Self::Word(needle) => Row::Word {
                text,
                needle,
                first: true,
                end: 0,
            },
            Self::Provider(spans) => {
                Row::Provider(&spans[spans.partition_point(|s| s.bytes.end <= start)..])
            }
        }
    }
}

pub(super) enum Row<'a> {
    Word {
        text: &'a str,
        needle: &'a str,
        first: bool,
        end: usize,
    },
    Provider(&'a [Span]),
}

impl Row<'_> {
    pub(super) fn at(&mut self, byte: usize) -> Option<Usage> {
        match self {
            Self::Provider(spans) => {
                while spans.first().is_some_and(|s| s.bytes.end <= byte) {
                    *spans = &spans[1..];
                }
                spans
                    .first()
                    .filter(|s| s.bytes.start <= byte)
                    .map(|s| s.usage)
            }
            Self::Word {
                text,
                needle,
                first,
                end,
            } => {
                if *first {
                    // A soft wrap or horizontal scroll may begin inside the
                    // occurrence. This is the only backward probe per row.
                    *first = false;
                    if let Some(range) = word(text, byte)
                        && &text[range.clone()] == *needle
                    {
                        *end = range.end;
                    }
                }
                if byte >= *end
                    && text[byte..].starts_with(*needle)
                    && exact(text, byte, needle.len())
                {
                    *end = byte + needle.len();
                }
                (byte < *end).then_some(Usage::Text)
            }
        }
    }
}
