//! Linked editing is local to one view and one document revision. A failed
//! mirror plan leaves the original edit to the ordinary commit path.
use super::{Document, Editor, Patch, Range, next, prev, snap};
use regex::{Regex, RegexBuilder};
use std::sync::OnceLock;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_WORD: usize = 16 * 1024;
const MAX_RANGES: usize = 256;
const MAX_PATTERN: usize = 4096;
const TAG_WORD: &str = r"[\p{L}_:$][\p{L}\p{M}\p{N}_.:$-]*";

pub(super) struct Session {
    stamp: (u64, u64, usize, usize),
    language: String,
    ranges: Vec<Range<usize>>,
    word: String,
    pattern: Regex,
}

fn stamp(doc: &Document) -> (u64, u64, usize, usize) {
    (
        doc.id,
        doc.revision,
        doc.text.as_ptr() as usize,
        doc.text.len(),
    )
}

fn markup(language: &str) -> bool {
    matches!(language, "HTML" | "XML" | "JSX" | "TSX")
}

fn contains(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn boundary(text: &str, byte: usize) -> bool {
    text.is_char_boundary(byte) && snap(text, byte) == byte
}

fn valid_word(pattern: &Regex, text: &str) -> bool {
    text.len() <= MAX_WORD
        && !text.contains(['\n', '\r', '\0'])
        && pattern
            .find(text)
            .is_some_and(|m| m.range() == (0..text.len()))
}

fn word_pattern(language: &str, supplied: Option<&str>) -> Result<Regex, String> {
    // Automatic activation frequently revisits the same markup document.
    // Only cache the two built-in patterns, never provider-controlled input.
    static TAG: OnceLock<Regex> = OnceLock::new();
    static WORD: OnceLock<Regex> = OnceLock::new();
    let Some(source) = supplied else {
        let (cache, source) = if markup(language) {
            (&TAG, TAG_WORD)
        } else {
            (&WORD, r"[\w$]+")
        };
        return Ok(cache
            .get_or_init(|| Regex::new(&format!(r"\A(?:{source})\z")).unwrap())
            .clone());
    };
    if source.len() > MAX_PATTERN {
        return Err("Linked editing word pattern is too large".into());
    }
    RegexBuilder::new(&format!(r"\A(?:{source})\z"))
        .size_limit(1024 * 1024)
        .dfa_size_limit(1024 * 1024)
        .nest_limit(64)
        .build()
        .map_err(|_| "Unsupported linked editing word pattern".into())
}

impl Session {
    fn active(&self, selection: Range<usize>) -> Option<usize> {
        let mut matches = self
            .ranges
            .iter()
            .enumerate()
            .filter(|(_, r)| contains(r, &selection));
        let (index, _) = matches.next()?;
        // An insertion at the shared edge of adjacent ranges is ambiguous.
        matches.next().is_none().then_some(index)
    }

    fn plan(
        &mut self,
        doc: &Document,
        selection: Range<usize>,
        patch: &Patch,
    ) -> Option<(Patch, crate::model::EditParts)> {
        let index = self.active(selection)?;
        let source = &self.ranges[index];
        if !contains(source, &patch.range)
            || patch.insert.len() > MAX_WORD
            || !boundary(&doc.text, patch.range.start)
            || !boundary(&doc.text, patch.range.end)
            || self
                .ranges
                .iter()
                .any(|r| doc.text.get(r.clone()) != Some(self.word.as_str()))
        {
            return None;
        }
        let local = patch.range.start - source.start..patch.range.end - source.start;
        let old_len = self.word.len();
        self.word.replace_range(local.clone(), &patch.insert);
        // Keep empty mirrors live while a user deletes and retypes the word.
        if !self.word.is_empty() && !valid_word(&self.pattern, &self.word) {
            return None;
        }
        let head = patch.head.checked_sub(source.start)?;
        let anchor = patch.anchor.checked_sub(source.start)?;
        if !self.word.is_char_boundary(head) || !self.word.is_char_boundary(anchor) {
            return None;
        }
        let count = self.ranges.len();
        let size = doc.text.len() - old_len * count + self.word.len() * count;
        if size > MAX_BYTES {
            return None;
        }

        // Preserve every gap verbatim. Include one cluster of context on
        // either side for boundary checks, then exclude it from history.
        let start = self.ranges.first()?.start;
        let end = self.ranges.last()?.end;
        let base = prev(&doc.text, start);
        let limit = next(&doc.text, end);
        let mut replacement =
            String::with_capacity(limit - base - old_len * count + self.word.len() * count);
        let mut cursor = base;
        let mut parts = Vec::with_capacity(count);
        for span in &mut self.ranges {
            replacement.push_str(&doc.text[cursor..span.start]);
            cursor = span.end;
            let new_start = base + replacement.len();
            parts.push((
                span.start + local.start,
                span.start + local.end,
                new_start + local.start + patch.insert.len(),
            ));
            replacement.push_str(&self.word);
            *span = new_start..base + replacement.len();
        }
        let length = replacement.len();
        replacement.push_str(&doc.text[cursor..limit]);
        if self.ranges.iter().any(|r| {
            !boundary(&replacement, r.start - base) || !boundary(&replacement, r.end - base)
        }) {
            return None;
        }
        replacement.truncate(length);
        replacement.replace_range(..start - base, "");
        let active = self.ranges[index].start;
        Some((
            Patch {
                range: start..end,
                insert: replacement,
                head: active + head,
                anchor: active + anchor,
            },
            parts,
        ))
    }
}

impl Editor {
    pub fn begin_linked(
        &mut self,
        doc: &Document,
        mut ranges: Vec<Range<usize>>,
        pattern: Option<String>,
    ) -> Result<(), String> {
        self.cancel_linked();
        if !self.secondary.is_empty() || self.snippet_active(doc) {
            return Err("Linked editing needs one cursor outside a snippet".into());
        }
        if doc.text.len() > MAX_BYTES || !(2..=MAX_RANGES).contains(&ranges.len()) {
            return Err("Linked editing needs 2 to 256 ranges in a document up to 2 MiB".into());
        }
        ranges.sort_unstable_by_key(|r| (r.start, r.end));
        if ranges.iter().any(|r| {
            r.is_empty()
                || r.len() > MAX_WORD
                || !boundary(&doc.text, r.start)
                || !boundary(&doc.text, r.end)
        }) || ranges.windows(2).any(|w| w[0].end > w[1].start)
        {
            return Err("Invalid or overlapping linked editing ranges".into());
        }
        let word = &doc.text[ranges[0].clone()];
        if ranges.iter().any(|r| &doc.text[r.clone()] != word) {
            return Err("Linked editing ranges must contain the same text".into());
        }
        let pattern = word_pattern(&doc.language, pattern.as_deref())?;
        if !valid_word(&pattern, word) {
            return Err("Linked text does not match the word pattern".into());
        }
        let session = Session {
            stamp: stamp(doc),
            language: doc.language.clone(),
            ranges,
            word: word.to_owned(),
            pattern,
        };
        if session.active(self.range()).is_none()
            || !boundary(&doc.text, self.head)
            || !boundary(&doc.text, self.anchor)
        {
            return Err("Place the cursor inside one linked range".into());
        }
        self.snippet_cancel();
        self.linked = Some(Box::new(session));
        Ok(())
    }

    pub fn begin_linked_tags(&mut self, doc: &Document) -> Result<(), String> {
        self.cancel_linked();
        if !markup(&doc.language) || doc.text.len() > MAX_BYTES {
            return Err("Local linked editing requires HTML, XML, JSX or TSX up to 2 MiB".into());
        }
        let ranges = tag_pair(doc, self.range()).ok_or("Place the cursor on a paired tag name")?;
        self.begin_linked(doc, ranges, None)
    }

    pub fn linked_ranges(&self, doc: &Document) -> &[Range<usize>] {
        self.linked
            .as_ref()
            .filter(|session| {
                self.secondary.is_empty()
                    && self.snippet.is_none()
                    && session.stamp == stamp(doc)
                    && session.language == doc.language
                    && session.active(self.range()).is_some()
            })
            .map_or(&[], |session| session.ranges.as_slice())
    }

    pub fn cancel_linked(&mut self) {
        self.linked = None;
    }

    pub(super) fn check_linked_selection(&mut self) {
        if self
            .linked
            .as_ref()
            .is_some_and(|s| !self.secondary.is_empty() || s.active(self.range()).is_none())
        {
            self.cancel_linked();
        }
    }

    pub(super) fn edit_linked(&mut self, doc: &mut Document, patch: &Patch) -> bool {
        if self.linked_ranges(doc).is_empty() {
            return false;
        }
        // Remove the session before committing so the combined edit cannot
        // be mirrored recursively. The undo record keeps the original cursor.
        let mut session = self.linked.take().unwrap();
        let Some((combined, parts)) = session.plan(doc, self.range(), patch) else {
            return false;
        };
        self.commit_parts(doc, combined, vec![], parts);
        session.stamp = stamp(doc);
        self.linked = Some(session);
        self.check_linked_selection();
        true
    }
}

// Local fallback for documents without a provider. Walk the markup once,
// keeping the actual nesting order. Never guess a pair across a mismatched
// closing tag or an unterminated quote/comment.
fn through(bytes: &[u8], end: &[u8]) -> Option<usize> {
    bytes
        .windows(end.len())
        .position(|w| w == end)
        .map(|n| n + end.len())
}

fn quoted(bytes: &[u8], escaped: bool) -> Option<usize> {
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == bytes[0] {
            return Some(i + 1);
        }
        i += if escaped && bytes[i] == b'\\' { 2 } else { 1 };
    }
    None
}

fn js_literal(bytes: &[u8]) -> Option<usize> {
    match bytes[0] {
        b'\'' | b'"' | b'`' => quoted(bytes, true),
        b'/' if bytes.starts_with(b"//") => Some(
            bytes
                .iter()
                .position(|&c| c == b'\n')
                .unwrap_or(bytes.len()),
        ),
        b'/' if bytes.starts_with(b"/*") => Some(2 + through(&bytes[2..], b"*/")?),
        _ => Some(0),
    }
}

// Brace expressions can contain comparisons, arrow functions, and literals
// with tag-like text. Treat them as opaque rather than parsing JavaScript.
fn expression(bytes: &[u8]) -> Option<usize> {
    let mut depth = 1;
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {
                i += js_literal(&bytes[i..])?.max(1);
                continue;
            }
        }
        i += 1;
    }
    None
}

fn tag_end(bytes: &[u8], mut i: usize, jsx: bool) -> Option<usize> {
    while i < bytes.len() {
        match bytes[i] {
            b'>' => return Some(i),
            b'<' => return None,
            b'\'' | b'"' => i += quoted(&bytes[i..], jsx)?,
            b'{' if jsx => i += expression(&bytes[i..])?,
            _ => i += 1,
        }
    }
    None
}

fn void_html(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn tag_pair(doc: &Document, selection: Range<usize>) -> Option<Vec<Range<usize>>> {
    let html = doc.language == "HTML";
    let jsx = matches!(doc.language.as_str(), "JSX" | "TSX");
    let text = doc.text.as_str();
    // Most automatic requests are outside any tag name. Rule them out
    // locally before walking the nesting stack from the document start.
    let left = text.ceil_char_boundary(selection.start.saturating_sub(MAX_WORD + 2));
    let (_, prefix) = text.get(left..selection.start)?.rsplit_once('<')?;
    if prefix
        .strip_prefix('/')
        .unwrap_or(prefix)
        .contains(|c: char| {
            c.is_ascii() && !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | ':' | '.' | '-'))
        })
    {
        return None;
    }
    let bytes = text.as_bytes();
    let mut stack: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest[0] != b'<' {
            i += if jsx && stack.is_empty() {
                js_literal(rest)?.max(1)
            } else if jsx && rest[0] == b'{' {
                expression(rest)?
            } else {
                1
            };
            continue;
        }
        if let Some(body) = rest.strip_prefix(b"<!--") {
            i += 4 + through(body, b"-->")?;
            continue;
        }
        if let Some(body) = rest.strip_prefix(b"<![CDATA[") {
            i += 9 + through(body, b"]]>")?;
            continue;
        }
        if let Some(body) = rest.strip_prefix(b"<?") {
            i += 2 + through(body, b"?>")?;
            continue;
        }
        if rest.starts_with(b"<!") {
            i = tag_end(bytes, i + 2, false)? + 1;
            continue;
        }
        let close = rest.starts_with(b"</");
        let start = i + 1 + usize::from(close);
        let mut end = start;
        while let Some(&b) = bytes.get(end) {
            if b.is_ascii_alphabetic()
                || b >= 128
                || matches!(b, b'_' | b'$' | b':')
                || end > start && (b.is_ascii_digit() || matches!(b, b'.' | b'-'))
            {
                end += 1;
            } else {
                break;
            }
        }
        let name = start..end;
        let delimiter = *bytes.get(end)?;
        if name.is_empty() && !(jsx && delimiter == b'>') {
            // A comparison in the host language, not an opening tag.
            if jsx && !close && stack.is_empty() {
                i += 1;
                continue;
            }
            return None;
        }
        if name.len() > MAX_WORD
            || !delimiter.is_ascii_whitespace() && !matches!(delimiter, b'/' | b'>')
        {
            return None;
        }
        let stop = tag_end(bytes, end, jsx)?;
        i = stop + 1;
        let suffix = text[end..stop].trim();
        if close {
            let open = stack.pop()?;
            if !suffix.is_empty() || text[open.clone()] != text[name.clone()] {
                return None;
            }
            if !name.is_empty() && (contains(&open, &selection) || contains(&name, &selection)) {
                return Some(vec![open, name]);
            }
        } else if !suffix.ends_with('/') {
            if stack.len() >= 256 {
                return None;
            }
            if html {
                let lower = text[name.clone()].to_ascii_lowercase();
                if void_html(&lower) {
                    continue;
                }
                if matches!(lower.as_str(), "script" | "style" | "title" | "textarea") {
                    let tail = &text[i..];
                    let (offset, _) = tail.match_indices("</").find(|&(at, _)| {
                        let close = &tail.as_bytes()[at + 2..];
                        close
                            .get(..lower.len())
                            .is_some_and(|s| s.eq_ignore_ascii_case(lower.as_bytes()))
                            && close
                                .get(lower.len())
                                .is_some_and(|b| *b == b'>' || b.is_ascii_whitespace())
                    })?;
                    i += offset;
                }
            }
            stack.push(name);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;

    fn fixture(file: &str, raw: &str) -> (Editor, Document) {
        let mut tabs = Tabs::default();
        tabs.open(file.into(), raw.into());
        let doc = tabs.docs.pop().unwrap();
        let mut ed = Editor::default();
        ed.resync(&doc);
        (ed, doc)
    }

    fn occurrences(doc: &Document, name: &str) -> Vec<Range<usize>> {
        doc.text
            .match_indices(name)
            .map(|(start, s)| start..start + s.len())
            .collect()
    }

    #[test]
    fn editing_last_word_rebases_utf8_selection_and_undo_restores_mixed_endings() {
        let raw = "\u{feff}🦀 猫\r\n<猫>\n猫\r";
        let (mut ed, mut doc) = fixture("x.rs", raw);
        let mut ranges = occurrences(&doc, "猫");
        ranges.reverse();
        let active = ranges[0].clone();
        ed.set_head(active.end, false);
        ed.set_head(active.start, true);
        ed.begin_linked(&doc, ranges, None).unwrap();
        ed.insert(&mut doc, "工具");
        assert_eq!(doc.disk_text(), "\u{feff}🦀 工具\r\n<工具>\n工具\r");
        assert_eq!(ed.linked_ranges(&doc), occurrences(&doc, "工具"));
        assert_eq!(ed.head, doc.text.rfind("工具").unwrap() + "工具".len());
        assert_eq!(ed.anchor, ed.head);
        assert_eq!(doc.revision, 1);
        ed.undo(&mut doc);
        assert_eq!(doc.disk_text(), raw);
        assert_eq!((ed.head, ed.anchor), (active.start, active.end));
        assert!(ed.linked_ranges(&doc).is_empty());
        ed.redo(&mut doc);
        assert_eq!(doc.disk_text(), "\u{feff}🦀 工具\r\n<工具>\n工具\r");
    }

    #[test]
    fn empty_mirrors_can_be_retyped_and_editing_either_end_updates_both() {
        let (mut ed, mut doc) = fixture("tag.html", "<div>text</div>");
        let close = doc.text.rfind("div").unwrap();
        ed.set_head(close, false);
        ed.set_head(close + 3, true);
        ed.begin_linked_tags(&doc).unwrap();
        ed.delete(&mut doc);
        assert_eq!(doc.text, "<>text</>");
        assert_eq!(ed.linked_ranges(&doc), &[1..1, 8..8]);
        ed.type_text(&mut doc, "x-widget");
        assert_eq!(doc.text, "<x-widget>text</x-widget>");
        ed.set_head(1, false);
        ed.insert(&mut doc, "ui:");
        assert_eq!(doc.text, "<ui:x-widget>text</ui:x-widget>");
        ed.set_head(1, false);
        ed.backspace(&mut doc);
        assert_eq!(doc.text, "ui:x-widget>text</ui:x-widget>");
        assert!(ed.linked_ranges(&doc).is_empty());
    }

    #[test]
    fn whole_pattern_and_single_line_guard_preserve_only_the_user_edit_on_exit() {
        let (mut ed, mut doc) = fixture("id.rs", "id id");
        ed.set_head(2, false);
        ed.begin_linked(&doc, vec![0..2, 3..5], Some("[a-z]+|[a-z]+-[a-z]+".into()))
            .unwrap();
        ed.insert(&mut doc, "-name");
        assert_eq!(doc.text, "id-name id-name");
        ed.type_text(&mut doc, "9");
        assert_eq!(doc.text, "id-name9 id-name");
        assert!(ed.linked_ranges(&doc).is_empty());
        ed.undo(&mut doc);
        assert_eq!(doc.text, "id-name id-name");
        ed.begin_linked(&doc, occurrences(&doc, "id-name"), Some("(?s).+".into()))
            .unwrap();
        ed.insert(&mut doc, "\r\n");
        assert_eq!(doc.text, "id-name\n id-name");
        assert!(ed.linked_ranges(&doc).is_empty());
    }

    #[test]
    fn invalid_graphemes_overlaps_mismatches_and_unsupported_patterns_are_rejected() {
        let (mut ed, doc) = fixture("x.rs", "aaa abc\ne\u{301} e\u{301} 猫猫");
        for bad in [
            vec![0..2, 1..3],
            vec![0..1, 0..1],
            vec![0..0, 1..1],
            vec![0..3, 4..7],
            vec![0..3, 12..usize::MAX],
            vec![0..7, 7..8],
        ] {
            assert!(ed.begin_linked(&doc, bad, None).is_err());
        }
        ed.set_head(8, false);
        assert!(ed.begin_linked(&doc, vec![8..9, 12..13], None).is_err());
        let cats = occurrences(&doc, "猫");
        ed.set_head(cats[0].start, false);
        assert!(ed.begin_linked(&doc, vec![16..17, 19..20], None).is_err());
        assert!(
            ed.begin_linked(&doc, cats.clone(), Some("(?=猫)".into()))
                .is_err()
        );
        ed.set_head(0, false);
        assert!(ed.begin_linked(&doc, cats, None).is_err());
        assert!(ed.linked_ranges(&doc).is_empty());
    }

    #[test]
    fn leaving_a_word_another_view_and_multiple_cursors_end_the_session() {
        let (mut ed, mut doc) = fixture("x.rs", "name + name");
        let ranges = occurrences(&doc, "name");
        ed.begin_linked(&doc, ranges.clone(), None).unwrap();
        ed.set_head(5, false);
        ed.set_head(0, false);
        assert!(ed.linked_ranges(&doc).is_empty());
        ed.begin_linked(&doc, ranges.clone(), None).unwrap();
        ed.toggle_cursor(&doc, 7);
        assert!(ed.linked_ranges(&doc).is_empty());
        assert!(ed.begin_linked(&doc, ranges.clone(), None).is_err());
        ed.set_head(0, false);
        ed.begin_linked(&doc, ranges, None).unwrap();
        let mut peer = Editor::default();
        peer.set_head(doc.text.len(), false);
        peer.insert(&mut doc, "!");
        assert!(ed.linked_ranges(&doc).is_empty());
        ed.insert(&mut doc, "X");
        assert_eq!(doc.text, "Xname + name!");
    }

    #[test]
    fn html_nested_matching_skips_void_self_closing_and_raw_text_tags() {
        let source = r#"<div a="> </div>"><!-- <div></div> --><div/><div>x</div><br><script>"<div></div>"</script></div>"#;
        let (mut ed, mut doc) = fixture("test.htm", source);
        for needle in ["</div>\"", "<div></div> --", "<div/>", "<div></div>\""] {
            ed.set_head(source.find(needle).unwrap() + 3, false);
            assert!(ed.begin_linked_tags(&doc).is_err(), "{needle}");
        }
        let inner = source.find("<div>x").unwrap();
        ed.set_head(inner + 4, false);
        ed.begin_linked_tags(&doc).unwrap();
        ed.insert(&mut doc, "-item");
        assert_eq!(
            doc.text,
            source.replace("<div>x</div>", "<div-item>x</div-item>")
        );
        ed.set_head(doc.text.rfind("div").unwrap() + 3, false);
        ed.begin_linked_tags(&doc).unwrap();
        assert_eq!(ed.linked_ranges(&doc)[0], 1..4);
    }

    #[test]
    fn xml_cdata_and_jsx_expressions_do_not_create_phantom_tags() {
        let xml = r#"<?xml version="1.0"?><svg:g><![CDATA[<svg:g>]]><path/></svg:g>"#;
        let (mut ed, doc) = fixture("x.svg", xml);
        ed.set_head(xml.find("svg:g").unwrap() + 2, false);
        ed.begin_linked_tags(&doc).unwrap();
        assert_eq!(ed.linked_ranges(&doc)[1].start, xml.rfind("svg:g").unwrap());
        let jsx = r#"const s = "<Fake></Fake>"; /* <UI.Card> */ const v = <><UI.Card f={() => ">"}>{/* </UI.Card> */}<UI.Card /></UI.Card></>;"#;
        let (mut ed, mut doc) = fixture("x.tsx", jsx);
        ed.set_head(jsx.find("Fake").unwrap(), false);
        assert!(ed.begin_linked_tags(&doc).is_err());
        ed.set_head(jsx.rfind("Card").unwrap() + 4, false);
        ed.begin_linked_tags(&doc).unwrap();
        ed.insert(&mut doc, "View");
        assert_eq!(doc.text.matches("UI.CardView").count(), 2);
        assert!(doc.text.contains("<UI.Card />"));
    }

    #[test]
    fn local_fallback_rejects_crossed_missing_or_ambiguous_pairs() {
        for (file, source) in [
            ("x.html", "<a><b></a></b>"),
            ("x.html", "<a title='></a>"),
            ("x.xml", "<a></A>"),
            ("x.jsx", "<a />"),
            ("x.rs", "<a></a>"),
        ] {
            let (mut ed, doc) = fixture(file, source);
            ed.set_head(1, false);
            assert!(ed.begin_linked_tags(&doc).is_err(), "{source}");
        }
    }
}
