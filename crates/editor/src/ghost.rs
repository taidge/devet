//! Per-view AI editing primitives: transient ghost-text inline completion
//! predictions and multi-hunk streaming inline diff review sessions.
//! Both primitives pin to `(doc.id, doc.revision)` so concurrent buffer edits
//! never render or apply stale offsets.
use crate::{
    kernel::{Editor, ViewZone},
    model::Document,
};
use std::{collections::HashSet, ops::Range};

pub const MAX_GHOST_BYTES: usize = 64 * 1024;
pub const MAX_INLINE_DIFF_BYTES: usize = 512 * 1024;
pub const MAX_INLINE_DIFF_HUNKS: usize = 256;

/// Projected ghost-text prediction anchored at the active single caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhostView<'a> {
    /// UTF-8 byte offset of the caret where the suggestion starts.
    pub byte: usize,
    /// Inline suffix rendered on the caret's current physical line.
    pub inline: &'a str,
    /// Additional lines rendered below the caret line (e.g. via a `ViewZone`).
    pub trailing_lines: Vec<&'a str>,
}

#[derive(Clone, Debug)]
struct GhostPrediction {
    doc_id: u64,
    revision: u64,
    byte: usize,
    text: String,
}

/// One proposed replacement hunk in an inline AI diff review session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineDiffHunk {
    pub id: u64,
    /// UTF-8 byte range in the pinned document revision (`start <= end`).
    pub range: Range<usize>,
    /// Proposed LF-normalized replacement text.
    pub replacement: String,
}

impl InlineDiffHunk {
    pub fn new(id: u64, range: Range<usize>, replacement: impl Into<String>) -> Self {
        Self {
            id,
            range,
            replacement: replacement.into(),
        }
    }

    /// Number of removed lines in `doc` covered by `self.range`.
    pub fn deleted_lines<'a>(&self, doc: &'a Document) -> Vec<&'a str> {
        let slice = &doc.text[self.range.clone()];
        if slice.is_empty() {
            Vec::new()
        } else {
            slice.split('\n').collect()
        }
    }

    /// Proposed replacement lines for inline preview rendering.
    pub fn added_lines(&self) -> Vec<&str> {
        if self.replacement.is_empty() {
            Vec::new()
        } else {
            self.replacement.split('\n').collect()
        }
    }
}

#[derive(Clone, Debug)]
struct InlineDiffSession {
    doc_id: u64,
    revision: u64,
    hunks: Vec<InlineDiffHunk>,
}

#[derive(Default)]
pub(crate) struct State {
    ghost: Option<GhostPrediction>,
    diffs: Option<InlineDiffSession>,
}

fn normalize_lf(input: &str) -> String {
    if !input.contains('\r') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Find the UTF-8 byte length of the next partial acceptance step (leading
/// horizontal whitespace plus one identifier/punctuation run, or a single newline).
fn next_accept_chunk(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    if text.starts_with('\n') {
        let after_nl = text[1..]
            .bytes()
            .take_while(|&b| matches!(b, b' ' | b'\t'))
            .count();
        return 1 + after_nl;
    }
    let mut idx = text
        .bytes()
        .take_while(|&b| matches!(b, b' ' | b'\t'))
        .count();
    let rest = &text[idx..];
    let Some(first) = rest.chars().next() else {
        return idx;
    };
    if first == '\n' {
        return idx.max(1);
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let word_mode = is_word(first);
    for ch in rest.chars() {
        if ch == '\n' || matches!(ch, ' ' | '\t') {
            break;
        }
        if is_word(ch) != word_mode {
            break;
        }
        idx += ch.len_utf8();
    }
    idx
}

impl Editor {
    fn valid_ghost<'a>(&'a self, doc: &Document) -> Option<&'a GhostPrediction> {
        if self.head != self.anchor || self.selection_count() != 1 {
            return None;
        }
        let g = self.ghost.as_ref()?.ghost.as_ref()?;
        (g.doc_id == doc.id
            && g.revision == doc.revision
            && g.byte == self.head
            && !g.text.is_empty())
        .then_some(g)
    }

    /// Attach a ghost-text inline completion at the active single caret.
    /// Requires a collapsed single selection and non-empty text without NUL bytes.
    pub fn set_ghost_text(&mut self, doc: &Document, suggestion: &str) -> Result<(), String> {
        if self.head != self.anchor || self.selection_count() != 1 {
            return Err("Ghost text requires a single collapsed caret".into());
        }
        if suggestion.contains('\0') {
            return Err("Ghost text cannot contain NUL bytes".into());
        }
        let normalized = normalize_lf(suggestion);
        if normalized.is_empty() {
            self.dismiss_ghost_text();
            return Ok(());
        }
        if normalized.len() > MAX_GHOST_BYTES {
            return Err("Ghost text exceeds 64 KiB".into());
        }
        self.ghost.get_or_insert_with(Box::default).ghost = Some(GhostPrediction {
            doc_id: doc.id,
            revision: doc.revision,
            byte: self.head,
            text: normalized,
        });
        self.cleanup_ghost_box();
        Ok(())
    }

    /// Return the active ghost-text projection if it still matches `(doc.id, doc.revision, self.head)`.
    pub fn ghost_text<'a>(&'a self, doc: &Document) -> Option<GhostView<'a>> {
        let g = self.valid_ghost(doc)?;
        let mut lines = g.text.split('\n');
        let inline = lines.next().unwrap_or("");
        let trailing_lines: Vec<&str> = lines.collect();
        Some(GhostView {
            byte: g.byte,
            inline,
            trailing_lines,
        })
    }

    /// Clear any active ghost-text prediction on this view.
    pub fn dismiss_ghost_text(&mut self) {
        if let Some(state) = self.ghost.as_mut() {
            state.ghost = None;
        }
        self.cleanup_ghost_box();
    }

    /// Commit the entire active ghost-text prediction as one undoable insertion.
    /// Any active linked-editing or snippet mirror session is exited first so
    /// accepting a completion never mutates paired mirror ranges elsewhere.
    pub fn accept_ghost_text(&mut self, doc: &mut Document) -> bool {
        let Some(text) = self.valid_ghost(doc).map(|g| g.text.clone()) else {
            self.dismiss_ghost_text();
            return false;
        };
        self.dismiss_ghost_text();
        self.isolate_ai_edit_sessions();
        self.insert(doc, &text);
        true
    }

    /// Commit the next word (or newline + indentation) of the active ghost-text
    /// prediction and re-pin the remaining suffix to the updated caret and revision.
    pub fn accept_ghost_word(&mut self, doc: &mut Document) -> bool {
        let Some(full) = self.valid_ghost(doc).map(|g| g.text.clone()) else {
            self.dismiss_ghost_text();
            return false;
        };
        let split = next_accept_chunk(&full);
        if split == 0 {
            self.dismiss_ghost_text();
            return false;
        }
        let accepted = &full[..split];
        let remainder = full[split..].to_owned();
        self.dismiss_ghost_text();
        self.isolate_ai_edit_sessions();
        let expected_caret = self.head + accepted.len();
        self.insert(doc, accepted);
        if !remainder.is_empty()
            && self.head == expected_caret
            && self.head == self.anchor
            && self.selection_count() == 1
        {
            self.ghost.get_or_insert_with(Box::default).ghost = Some(GhostPrediction {
                doc_id: doc.id,
                revision: doc.revision,
                byte: self.head,
                text: remainder,
            });
        }
        true
    }

    /// Install or update a streaming multi-hunk inline diff review session
    /// pinned to `(doc.id, doc.revision)`.
    pub fn set_inline_diff(
        &mut self,
        doc: &Document,
        hunks: Vec<InlineDiffHunk>,
    ) -> Result<(), String> {
        if hunks.is_empty() {
            self.clear_inline_diff();
            return Ok(());
        }
        if hunks.len() > MAX_INLINE_DIFF_HUNKS {
            return Err("Too many inline diff hunks".into());
        }
        let mut ids = HashSet::with_capacity(hunks.len());
        let mut normalized = Vec::with_capacity(hunks.len());
        let mut prev_end = 0usize;
        let mut total_bytes = 0usize;
        for (idx, hunk) in hunks.into_iter().enumerate() {
            if !ids.insert(hunk.id) {
                return Err(format!("Duplicate inline diff hunk id {}", hunk.id));
            }
            if hunk.range.start > hunk.range.end
                || hunk.range.end > doc.text.len()
                || !doc.text.is_char_boundary(hunk.range.start)
                || !doc.text.is_char_boundary(hunk.range.end)
            {
                return Err("Invalid UTF-8 range in inline diff hunk".into());
            }
            if idx > 0 && hunk.range.start < prev_end {
                return Err("Overlapping or unsorted inline diff hunks".into());
            }
            if hunk.replacement.contains('\0') {
                return Err("Inline diff replacement cannot contain NUL bytes".into());
            }
            let replacement = normalize_lf(&hunk.replacement);
            total_bytes = total_bytes.saturating_add(replacement.len());
            if total_bytes > MAX_INLINE_DIFF_BYTES {
                return Err("Inline diff payload exceeds 512 KiB".into());
            }
            prev_end = hunk.range.end;
            normalized.push(InlineDiffHunk {
                id: hunk.id,
                range: hunk.range,
                replacement,
            });
        }
        self.ghost.get_or_insert_with(Box::default).diffs = Some(InlineDiffSession {
            doc_id: doc.id,
            revision: doc.revision,
            hunks: normalized,
        });
        Ok(())
    }

    /// Return the active inline diff hunks if `(doc.id, doc.revision)` still matches.
    pub fn inline_diff_hunks(&self, doc: &Document) -> &[InlineDiffHunk] {
        match self.ghost.as_ref().and_then(|s| s.diffs.as_ref()) {
            Some(session) if session.doc_id == doc.id && session.revision == doc.revision => {
                &session.hunks
            }
            _ => &[],
        }
    }

    /// Project active inline diff hunks into `ViewZone` reservations anchored
    /// before each hunk's starting physical line so host viewports can render
    /// added/deleted preview blocks without mutating the underlying buffer.
    pub fn inline_diff_zones(&self, doc: &Document) -> Vec<ViewZone> {
        self.inline_diff_hunks(doc)
            .iter()
            .filter_map(|hunk| {
                let rows = hunk.added_lines().len().max(1);
                let line = doc.coordinates(hunk.range.start).0;
                Some(ViewZone {
                    id: hunk.id,
                    line,
                    before: true,
                    rows,
                })
            })
            .collect()
    }

    /// Discard all pending inline diff review hunks without modifying `doc`.
    pub fn clear_inline_diff(&mut self) {
        if let Some(state) = self.ghost.as_mut() {
            state.diffs = None;
        }
        self.cleanup_ghost_box();
    }

    /// Reject a single inline diff hunk by `id`, keeping remaining hunks active.
    pub fn reject_inline_diff_hunk(&mut self, doc: &Document, id: u64) -> bool {
        let Some(session) = self
            .ghost
            .as_mut()
            .and_then(|s| s.diffs.as_mut())
            .filter(|s| s.doc_id == doc.id && s.revision == doc.revision)
        else {
            self.clear_inline_diff();
            return false;
        };
        let Some(pos) = session.hunks.iter().position(|h| h.id == id) else {
            return false;
        };
        session.hunks.remove(pos);
        if session.hunks.is_empty() {
            self.clear_inline_diff();
        }
        true
    }

    /// Accept one inline diff hunk by `id` as an undoable edit, rebasing all
    /// subsequent pending hunks to the new document revision and byte offsets.
    pub fn accept_inline_diff_hunk(&mut self, doc: &mut Document, id: u64) -> bool {
        let Some(mut session) = self
            .ghost
            .as_mut()
            .and_then(|s| s.diffs.take())
            .filter(|s| s.doc_id == doc.id && s.revision == doc.revision)
        else {
            self.clear_inline_diff();
            return false;
        };
        let Some(pos) = session.hunks.iter().position(|h| h.id == id) else {
            self.ghost.get_or_insert_with(Box::default).diffs = Some(session);
            return false;
        };
        let accepted = session.hunks.remove(pos);
        let expected_delta = accepted.replacement.len() as isize - accepted.range.len() as isize;
        let before_len = doc.text.len();
        self.apply_single_inline_hunk(doc, accepted);
        let actual_delta = doc.text.len() as isize - before_len as isize;
        if actual_delta != expected_delta {
            self.cleanup_ghost_box();
            return true;
        }
        if !session.hunks.is_empty() {
            let mut valid = true;
            for later in &mut session.hunks[pos..] {
                let (Some(start), Some(end)) = (
                    later.range.start.checked_add_signed(actual_delta),
                    later.range.end.checked_add_signed(actual_delta),
                ) else {
                    valid = false;
                    break;
                };
                if start > end
                    || end > doc.text.len()
                    || !doc.text.is_char_boundary(start)
                    || !doc.text.is_char_boundary(end)
                {
                    valid = false;
                    break;
                }
                later.range = start..end;
            }
            if valid {
                session.revision = doc.revision;
                self.ghost.get_or_insert_with(Box::default).diffs = Some(session);
            } else {
                self.cleanup_ghost_box();
            }
        } else {
            self.cleanup_ghost_box();
        }
        true
    }

    /// Accept all remaining inline diff hunks in one atomic undoable transaction,
    /// preserving tracked range decorations in untouched spans between hunks.
    pub fn accept_all_inline_diffs(&mut self, doc: &mut Document) -> bool {
        let Some(session) = self
            .ghost
            .as_mut()
            .and_then(|s| s.diffs.take())
            .filter(|s| s.doc_id == doc.id && s.revision == doc.revision)
        else {
            self.clear_inline_diff();
            return false;
        };
        self.cleanup_ghost_box();
        if session.hunks.is_empty() {
            return false;
        }
        self.apply_batch_inline_hunks(doc, &session.hunks);
        true
    }

    fn cleanup_ghost_box(&mut self) {
        if self
            .ghost
            .as_ref()
            .is_some_and(|s| s.ghost.is_none() && s.diffs.is_none())
        {
            self.ghost = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::RangeTracker;

    #[test]
    fn ghost_text_accepts_word_by_word_and_auto_invalidates_on_caret_move_or_edit() {
        let mut doc = Document::open(1, "main.rs", "fn main() {\n    \n}");
        let mut ed = Editor::default();
        ed.set_head(16, false);
        ed.set_ghost_text(&doc, "let port = 8080;\n    serve(port);")
            .unwrap();

        let view = ed.ghost_text(&doc).unwrap();
        assert_eq!(view.byte, 16);
        assert_eq!(view.inline, "let port = 8080;");
        assert_eq!(view.trailing_lines, ["    serve(port);"]);

        // Word-by-word partial acceptance re-pins the remaining suffix.
        assert!(ed.accept_ghost_word(&mut doc));
        assert_eq!(&doc.text[..19], "fn main() {\n    let");
        assert_eq!(ed.ghost_text(&doc).unwrap().inline, " port = 8080;");

        // Full acceptance commits the rest; two Ctrl+Z steps undo cleanly.
        assert!(ed.accept_ghost_text(&mut doc));
        assert!(ed.ghost_text(&doc).is_none());
        assert_eq!(
            doc.text,
            "fn main() {\n    let port = 8080;\n    serve(port);\n}"
        );
        ed.undo(&mut doc);
        assert_eq!(doc.text, "fn main() {\n    let\n}");
        ed.undo(&mut doc);
        assert_eq!(doc.text, "fn main() {\n    \n}");

        // Moving the caret or mutating the buffer invalidates stale ghost text.
        ed.set_head(16, false);
        ed.set_ghost_text(&doc, "println!(\"ok\");").unwrap();
        ed.set_head(0, false);
        assert!(ed.ghost_text(&doc).is_none());
        ed.set_head(16, false);
        ed.set_ghost_text(&doc, "println!(\"ok\");").unwrap();
        ed.insert(&mut doc, "// ");
        assert!(ed.ghost_text(&doc).is_none());
    }

    #[test]
    fn inline_diff_hunks_rebase_on_selective_accept_and_batch_accept_as_one_undo_step() {
        let mut doc = Document::open(
            2,
            "nginx.conf",
            "listen 80;\nkeepalive 15;\nproxy_pass http://old:3000;\n",
        );
        let mut ed = Editor::default();
        let keep_start = doc.text.find("keepalive 15;").unwrap();
        let keep_end = keep_start + "keepalive 15;".len();
        let tracker = RangeTracker::new(&mut ed, &doc, vec![0..6, keep_start..keep_end]).unwrap();

        let h1_start = doc.text.find("80").unwrap();
        let h2_start = doc.text.find("old:3000").unwrap();
        ed.set_inline_diff(
            &doc,
            vec![
                InlineDiffHunk::new(10, h1_start..h1_start + 2, "443 ssl"),
                InlineDiffHunk::new(20, keep_start..keep_end, "keepalive 60;"),
                InlineDiffHunk::new(30, h2_start..h2_start + 8, "127.0.0.1:8080"),
            ],
        )
        .unwrap();
        assert_eq!(ed.inline_diff_zones(&doc).len(), 3);

        // Reject middle hunk #20 so `keepalive 15;` remains untouched.
        assert!(ed.reject_inline_diff_hunk(&doc, 20));
        assert_eq!(ed.inline_diff_hunks(&doc).len(), 2);

        // Accept first hunk #10 (+5 bytes) and verify hunk #30 rebases automatically.
        assert!(ed.accept_inline_diff_hunk(&mut doc, 10));
        let remaining = ed.inline_diff_hunks(&doc);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, 30);
        assert_eq!(&doc.text[remaining[0].range.clone()], "old:3000");

        // Undo returns to original; now test batch `accept_all_inline_diffs` as a single undo unit!
        ed.undo(&mut doc);
        assert!(ed.inline_diff_hunks(&doc).is_empty());
        ed.set_inline_diff(
            &doc,
            vec![
                InlineDiffHunk::new(1, h1_start..h1_start + 2, "443 ssl"),
                InlineDiffHunk::new(2, h2_start..h2_start + 8, "127.0.0.1:8080"),
            ],
        )
        .unwrap();
        assert!(ed.accept_all_inline_diffs(&mut doc));
        assert_eq!(
            doc.text,
            "listen 443 ssl;\nkeepalive 15;\nproxy_pass http://127.0.0.1:8080;\n"
        );
        // Untouched middle range tracked across multi-hunk atomic commit!
        let tracked = tracker.get(&ed, &doc).unwrap();
        assert_eq!(&doc.text[tracked[1].clone()], "keepalive 15;");
        // One single undo reverts both hunks together!
        ed.undo(&mut doc);
        assert_eq!(
            doc.text,
            "listen 80;\nkeepalive 15;\nproxy_pass http://old:3000;\n"
        );
    }

    #[test]
    fn active_linked_tags_and_snippets_do_not_mirror_edits_or_skew_remaining_hunks() {
        // 1. Active HTML linked-editing session (`<div>...</div>`) must not mirror
        // hunk #1 into `</div>` and skew hunk #2's byte offset.
        let mut html = Document::open(3, "page.html", "<div>body</div>\n<p>target</p>\n");
        let mut ed = Editor::default();
        ed.set_head(2, false); // inside opening `<div>`
        ed.begin_linked_tags(&html).unwrap();
        assert_eq!(ed.linked_ranges(&html).len(), 2);

        let target_start = html.text.find("target").unwrap();
        ed.set_inline_diff(
            &html,
            vec![
                InlineDiffHunk::new(1, 1..4, "section"),
                InlineDiffHunk::new(2, 11..14, "section"),
                InlineDiffHunk::new(3, target_start..target_start + 6, "updated"),
            ],
        )
        .unwrap();

        assert!(ed.accept_inline_diff_hunk(&mut html, 1));
        assert!(ed.linked_ranges(&html).is_empty());
        assert_eq!(html.text, "<section>body</div>\n<p>target</p>\n");
        assert!(ed.accept_inline_diff_hunk(&mut html, 2));
        assert!(ed.accept_inline_diff_hunk(&mut html, 3));
        assert_eq!(html.text, "<section>body</section>\n<p>updated</p>\n");

        // 2. Active snippet mirror placeholders (`${1:item} ... $1`) must also be isolated
        // when accepting ghost text or inline diff hunks.
        let mut code = Document::open(4, "lib.rs", "");
        let mut ed2 = Editor::default();
        ed2.insert_snippet(&mut code, "let ${1:x} = ${1:x} + 1;")
            .unwrap();
        assert!(ed2.snippet_active(&code));
        let plus_pos = code.text.find("+ 1").unwrap();
        ed2.set_inline_diff(
            &code,
            vec![
                InlineDiffHunk::new(10, 4..5, "counter"),
                InlineDiffHunk::new(11, plus_pos..plus_pos + 3, "+ 2"),
            ],
        )
        .unwrap();
        assert!(ed2.accept_inline_diff_hunk(&mut code, 10));
        assert!(!ed2.snippet_active(&code));
        assert!(ed2.accept_inline_diff_hunk(&mut code, 11));
        assert_eq!(code.text, "let counter = x + 2;");

        // 3. Accepting ghost text word-by-word on a closing linked tag does not mirror
        // into the opening tag before the caret.
        let mut html2 = Document::open(5, "card.html", "<div>hi</div>");
        let mut ed3 = Editor::default();
        ed3.set_head(12, false); // end of closing `</div|>`
        ed3.begin_linked_tags(&html2).unwrap();
        ed3.set_ghost_text(&html2, "span").unwrap();
        assert!(ed3.accept_ghost_word(&mut html2));
        assert_eq!(html2.text, "<div>hi</divspan>");
    }
}
