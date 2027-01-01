//! One occurrence query belongs to the active editor. Mirrors of the same
//! document reuse the resulting byte ranges, with their own screen geometry.
use super::*;
use crate::{
    lsp::navigation::{self, Highlight, Usage},
    viewport::occurrences::{Highlights, Source, Span, word},
};
use serde_json::Value;
use std::{ops::Range, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;

#[cfg(test)]
#[path = "highlight_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct State {
    query: Option<Query>,
    pending: Option<(u64, u64)>, // session, request
    shown: Option<Arc<Highlights>>,
}

#[cfg(test)]
impl State {
    pub(super) fn provider_count(&self) -> Option<usize> {
        match &self.shown.as_ref()?.source {
            Source::Provider(rows) => Some(rows.len()),
            Source::Word(_) => None,
        }
    }
}

#[derive(PartialEq, Eq)]
struct Query {
    doc: u64,
    path: Option<PathBuf>,
    revision: u64,
    session: Option<u64>,
    head: usize,
    anchor: usize,
    word: Range<usize>,
}

impl Query {
    fn same_model(&self, other: &Self) -> bool {
        self.doc == other.doc
            && self.path == other.path
            && self.revision == other.revision
            && self.session == other.session
    }

    fn displayed(&self, source: Source) -> Arc<Highlights> {
        Arc::new(Highlights {
            id: self.doc,
            revision: self.revision,
            source,
        })
    }

    fn fallback(&self, doc: &Document) -> Arc<Highlights> {
        self.displayed(Source::Word(doc.text[self.word.clone()].to_owned()))
    }
}

// Decode sorted, unique endpoints with one forward scan per affected line.
// A split surrogate, partial grapheme or out-of-bounds endpoint is discarded
// without moving any of the other highlights.
pub(super) fn byte_ranges<'a>(
    doc: &Document,
    ed: &Editor,
    ranges: impl Iterator<Item = &'a navigation::Range>,
) -> impl Fn(&navigation::Range) -> Option<Range<usize>> {
    let mut points = BTreeMap::new();
    for range in ranges {
        points.insert(range.start, None);
        points.insert(range.end, None);
    }
    let mut row = None;
    let (mut column, mut byte) = (0, 0);
    for (&(line, target), decoded) in &mut points {
        if row != Some(line) {
            let Some(start) = ed.folds().start(line) else {
                break;
            };
            row = Some(line);
            byte = start;
            column = 0;
        }
        if target < column {
            continue;
        }
        if target > column {
            for glyph in doc.text[byte..].graphemes(true) {
                if glyph == "\n" {
                    break;
                }
                byte += glyph.len();
                column += glyph.encode_utf16().count();
                if column >= target {
                    break;
                }
            }
        }
        if column == target {
            *decoded = Some(byte);
        }
    }
    move |range| {
        let start = (*points.get(&range.start)?)?;
        let end = (*points.get(&range.end)?)?;
        Some(start..end)
    }
}

fn decode(doc: &Document, ed: &Editor, entries: Vec<Highlight>) -> Vec<Span> {
    let decode = byte_ranges(doc, ed, entries.iter().map(|e| &e.range));
    let mut spans: Vec<_> = entries
        .iter()
        .filter_map(|entry| {
            let bytes = decode(&entry.range)?;
            (!bytes.is_empty()).then_some(Span {
                bytes,
                usage: entry.usage,
            })
        })
        .collect();
    // Prefer writes when a provider returns the same range several times.
    spans.sort_unstable_by_key(|s| {
        (
            s.bytes.start,
            match s.usage {
                Usage::Write => 0,
                Usage::Read => 1,
                Usage::Text => 2,
            },
            s.bytes.end,
        )
    });
    let mut end = 0;
    spans.retain(|s| {
        if s.bytes.start < end {
            return false;
        }
        end = s.bytes.end;
        true
    });
    spans
}

impl App {
    fn highlight_query(&mut self) -> Option<Query> {
        if self.focus != Focus::Code || self.diff_open() {
            return None;
        }
        let doc = self.tabs.current()?;
        let ed = self.editors.entry(doc.id).or_default();
        if !ed.folds().current(doc) {
            ed.resync(doc);
        }
        if ed.selection_count() != 1 || !ed.linked_ranges(doc).is_empty() {
            return None;
        }
        let word = word(&doc.text, ed.head)?;
        if ed.anchor != ed.head
            && (ed.anchor.min(ed.head) != word.start || ed.anchor.max(ed.head) != word.end)
        {
            return None;
        }
        let session = self
            .services
            .tracked
            .get(&doc.id)
            .filter(|file| file.revision == doc.revision && doc.path.as_ref() == Some(&file.path))
            .and_then(|file| self.services.servers.get(&file.language))
            .filter(|s| s.navigation.highlights && s.state == "Ready")
            .map(|s| s.id);
        Some(Query {
            doc: doc.id,
            revision: doc.revision,
            path: doc.path.clone(),
            session,
            head: ed.head,
            anchor: ed.anchor,
            word,
        })
    }

    pub(in crate::app) fn update_highlights(&mut self) {
        let next = self.highlight_query();
        if self.services.highlights.query != next {
            let previous = std::mem::take(&mut self.services.highlights);
            if let Some((id, token)) = previous.pending
                && let Some(s) = self.services.servers.values().find(|s| s.id == id)
            {
                s.client.cancel(token);
            }
            if let Some(query) = next
                && let Some(doc) = self.tabs.current()
            {
                let reuse = previous
                    .query
                    .as_ref()
                    .is_some_and(|q| q.same_model(&query))
                    && previous.shown.as_ref().is_some_and(|h| {
                        // A failed provider falls back at the current word
                        // only. Give it another chance at a new location.
                        (query.session.is_none() || matches!(h.source, Source::Provider(_)))
                            && h.source.covers(&doc.text, &query.word)
                    });
                if reuse {
                    self.services.highlights.shown = previous.shown;
                } else if let (Some(session), Some(path)) = (query.session, query.path.as_deref()) {
                    let token = semantic::background_token();
                    let (line, column) = self.editors[&doc.id].cursor(doc);
                    let server = self
                        .services
                        .session(doc.id)
                        .expect("tracked highlight session");
                    server.client.highlights(token, path, line - 1, column - 1);
                    self.services.highlights.pending = Some((session, token));
                } else {
                    self.services.highlights.shown = Some(query.fallback(doc));
                }
                self.services.highlights.query = Some(query);
            }
        }
        let shown = &self.services.highlights.shown;
        self.ui.viewport.highlights(shown.clone());
        self.ui.peer.highlights(
            shown
                .as_ref()
                .filter(|h| self.panes.other == Some(h.id))
                .cloned(),
        );
    }

    pub(super) fn highlight_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        let key = Some((session, token));
        if self.services.highlights.pending != key {
            return false;
        }
        // Check the actual caret and active file again, even if a tab change
        // or edit hasn't reached its next render yet.
        self.update_highlights();
        if self.services.highlights.pending != key {
            return true;
        }
        let state = &mut self.services.highlights;
        state.pending = None;
        if let (Some(query), Some(doc)) = (&state.query, self.tabs.current()) {
            state.shown = Some(match result {
                Ok(value) if value.is_array() => {
                    let entries = navigation::highlights(value);
                    query.displayed(Source::Provider(decode(
                        doc,
                        &self.editors[&doc.id],
                        entries,
                    )))
                }
                _ => query.fallback(doc),
            });
        }
        self.render(false);
        true
    }

    pub(in crate::app) fn jump_highlight(&mut self, backwards: bool) -> Result<(), String> {
        self.update_highlights();
        let state = &self.services.highlights;
        if state.pending.is_some() {
            return Err("Waiting for document highlights".into());
        }
        let query = state
            .query
            .as_ref()
            .ok_or("Place the cursor on a single word")?;
        let doc = self.tabs.current().ok_or("No active document")?;
        let next = state
            .shown
            .as_ref()
            .and_then(|shown| shown.source.next(&doc.text, &query.word, backwards))
            .filter(|byte| !query.word.contains(byte))
            .ok_or("No other occurrences in this document")?;
        let ed = self.editors.get_mut(&doc.id).unwrap();
        ed.set_head(next, false);
        ed.resync(doc);
        self.hide_suggestions();
        self.render(true);
        Ok(())
    }
}
