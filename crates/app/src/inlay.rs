//! Versioned inlay hints and their projection. Small disjoint pages allow both
//! splits to share the same document without cancelling each other's work.
use super::*;
use devet_editor::kernel::{Inlay, InlayPiece};
#[path = "inlay_actions.rs"]
mod actions;
pub(super) use actions::State;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const PAGE: usize = 128;
const MARGIN: usize = 24;
const CACHE_PAGES: usize = 12;
const LABEL_CELLS: usize = 30;

// Huge folded regions can separate the first and last visible lines by
// millions of lines. Bound the demand on each side of such a gap.
fn pages(from: usize, to: usize, count: usize) -> impl Iterator<Item = usize> {
    let first = from.saturating_sub(MARGIN) / PAGE;
    let end = to.saturating_add(MARGIN).min(count).div_ceil(PAGE);
    let left = (first + CACHE_PAGES / 4).min(end);
    let right = left.max(end.saturating_sub(CACHE_PAGES / 4));
    (first..left).chain(right..end).map(|n| n * PAGE)
}

fn range(doc: &Document, first: usize) -> Value {
    let end = first + PAGE;
    let (line, character) = if end < doc.line_count() {
        (end, 0)
    } else {
        (
            doc.line_count() - 1,
            doc.text
                .rsplit('\n')
                .next()
                .unwrap_or("")
                .encode_utf16()
                .count(),
        )
    };
    json!({"start":{"line":first,"character":0},"end":{"line":line,"character":character}})
}

struct Page {
    start: usize,
    pending: Option<u64>,
    failed: Option<Instant>,
    hints: Vec<Entry>,
}

#[derive(Default)]
pub(super) struct Cache {
    recent: VecDeque<Page>,
    // Resolved payloads can be much larger than labels. Retain the original
    // for a bounded number of successful resolves and restore it on eviction.
    originals: VecDeque<(u64, Value)>,
    pub(super) hints: Option<Arc<Vec<Inlay>>>,
}

impl Cache {
    pub(super) fn clear(&mut self, session: &Session) {
        self.originals.clear();
        for page in self.recent.drain(..) {
            if let Some(token) = page.pending {
                session.client.cancel(token);
            }
        }
        self.hints = None;
    }

    fn merge(&mut self) {
        let mut pages: Vec<_> = self.recent.iter().filter(|p| !p.hints.is_empty()).collect();
        pages.sort_unstable_by_key(|p| p.start);
        self.hints = (!pages.is_empty()).then(|| {
            Arc::new(
                pages
                    .into_iter()
                    .flat_map(|page| page.hints.iter().map(|entry| entry.display.clone()))
                    .collect(),
            )
        });
    }

    /// Return a fresh request token (if missing) and a cancellation (if evicted).
    fn touch(&mut self, start: usize) -> (Option<u64>, Option<u64>) {
        if let Some(index) = self.recent.iter().position(|p| p.start == start) {
            let mut page = self.recent.remove(index).unwrap();
            let retry = page
                .failed
                .is_some_and(|at| at.elapsed() >= Duration::from_secs(2));
            if !retry {
                self.recent.push_back(page);
                return (None, None);
            }
            page.failed = None;
            let token = semantic::background_token();
            page.pending = Some(token);
            self.recent.push_back(page);
            return (Some(token), None);
        }
        let mut cancel = None;
        if self.recent.len() == CACHE_PAGES {
            let old = self.recent.pop_front().unwrap();
            self.originals
                .retain(|(id, _)| !old.hints.iter().any(|h| h.id == *id));
            cancel = old.pending;
            if !old.hints.is_empty() {
                self.merge();
            }
        }
        let token = semantic::background_token();
        self.recent.push_back(Page {
            start,
            pending: Some(token),
            failed: None,
            hints: vec![],
        });
        (Some(token), cancel)
    }
}

fn append_tooltip(tooltip: &mut String, value: &Value) {
    let Some(detail) = value
        .as_str()
        .or_else(|| value["value"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    if tooltip.len() >= 1024 {
        return;
    }
    if !tooltip.is_empty() {
        tooltip.push('\n');
    }
    tooltip.extend(
        detail
            .chars()
            .take(1024 - tooltip.len())
            .filter(|&c| !c.is_control() || c == '\n'),
    );
}

// The ID belongs to a single page generation. Byte offsets alone cannot
// distinguish consecutive hints at the same insertion point.
struct Entry {
    id: u64,
    display: Inlay,
    raw: Value,
    parts: Vec<Part>,
    line: usize,
    column: usize,
    resolved: bool,
    error: Option<String>,
}

struct Part {
    label: String,
    tooltip: String,
    target: Option<Location>,
    command: Option<String>,
    has_arguments: bool,
}

impl Part {
    // Provider commands are data, never shell commands or arbitrary workbench
    // actions. Only location commands have a checked argument decoder.
    fn local_command(&self) -> Option<&str> {
        if self.has_arguments {
            return self.command.as_deref().filter(|id| location_command(id));
        }
        match self.command.as_deref()? {
            "editor.action.triggerParameterHints" => Some("signature"),
            "editor.action.triggerSuggest" => Some("complete"),
            "editor.action.showHover" => Some("hover"),
            "editor.action.revealDefinition" => Some("definition"),
            "editor.action.goToReferences" => Some("editor.action.goToReferences"),
            _ => None,
        }
    }
    fn actionable(&self) -> bool {
        self.target.is_some() || self.local_command().is_some()
    }
}

impl std::ops::Deref for Entry {
    type Target = Inlay;
    fn deref(&self) -> &Inlay {
        &self.display
    }
}

fn hint(item: &Value, byte: usize) -> Option<Entry> {
    let id = semantic::background_token();
    let mut tooltip = String::new();
    append_tooltip(&mut tooltip, &item["tooltip"]);
    let mut raw = String::new();
    let mut parts = vec![];
    let mut boundaries = vec![];
    let labels = match &item["label"] {
        Value::String(s) => vec![(s.as_str(), &Value::Null)],
        Value::Array(v) => v
            .iter()
            .take(128)
            .map(|p| Some((p["value"].as_str()?, p)))
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    for (label, p) in labels {
        let clean: String = label
            .chars()
            .map(|c| {
                if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        raw.push_str(&clean);
        boundaries.push(raw.len());
        let mut detail = String::new();
        append_tooltip(&mut detail, &p["tooltip"]);
        append_tooltip(&mut tooltip, &p["tooltip"]);
        let target = language::definitions(&p["location"]).into_iter().next();
        let command = p["command"]["command"].as_str().map(str::to_owned);
        parts.push(Part {
            label: clean,
            tooltip: detail,
            target,
            command,
            has_arguments: p["command"]["arguments"]
                .as_array()
                .is_some_and(|args| !args.is_empty()),
        });
    }
    if raw.trim().is_empty() {
        return None;
    }
    let left = item["paddingLeft"] == true;
    let right = item["paddingRight"] == true;
    let capacity = LABEL_CELLS - usize::from(left) - usize::from(right);
    let clipped = raw.width() > capacity;
    let mut label = String::new();
    if left {
        label.push(' ');
    }
    let mut col = usize::from(left);
    let mut pieces: Vec<InlayPiece> = vec![];
    // Walk the joined string to avoid splitting clusters straddling parts.
    for (i, g) in raw.grapheme_indices(true) {
        let end = col + g.width();
        if clipped && end >= LABEL_CELLS - usize::from(right) {
            break;
        }
        label.push_str(g);
        if end == col {
            continue;
        }
        let part = boundaries.partition_point(|&n| n <= i);
        if let Some(last) = pieces.last_mut()
            && last.part == part
        {
            last.end = end;
        } else {
            pieces.push(InlayPiece {
                id,
                part,
                start: col,
                end,
                link: parts[part].actionable(),
            });
        }
        col = end;
    }
    if clipped {
        label.push('…');
        if tooltip.is_empty() {
            tooltip = raw;
        }
    }
    if right {
        label.push(' ');
    }
    let kind = match item["kind"].as_u64() {
        Some(1) => 1,
        Some(2) => 2,
        _ => 0,
    };
    Some(Entry {
        id,
        display: Inlay {
            byte,
            label,
            kind,
            tooltip,
            pieces,
        },
        raw: item.clone(),
        parts,
        line: item["position"]["line"].as_u64()? as usize + 1,
        column: item["position"]["character"].as_u64()? as usize + 1,
        resolved: false,
        error: None,
    })
}

fn decode(text: &str, first: usize, mut byte: usize, items: &[Value]) -> Vec<Entry> {
    let mut rows: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let position = &item["position"];
            let line = usize::try_from(position["line"].as_u64()?).ok()?;
            let col = usize::try_from(position["character"].as_u64()?).ok()?;
            (first..first + PAGE)
                .contains(&line)
                .then_some((line, col, item))
        })
        .collect();
    // Stable order is significant for labels sharing an insertion point.
    rows.sort_by_key(|&(line, col, _)| (line, col));
    let mut result = Vec::new();
    let (mut line, mut col) = (first, 0);
    for (target, offset, item) in rows {
        while line < target {
            let Some(next) = text[byte..].find('\n') else {
                return result;
            };
            byte += next + 1;
            line += 1;
            col = 0;
        }
        // Scan each line once. An invalid position in a surrogate pair
        // advances past that scalar but cannot corrupt subsequent positions.
        while col < offset {
            let Some(c) = text[byte..].chars().next() else {
                break;
            };
            if c == '\n' {
                break;
            }
            col += c.len_utf16();
            byte += c.len_utf8();
        }
        if col == offset
            && let Some(hint) = hint(item, byte)
        {
            result.push(hint);
        }
    }
    result
}

impl App {
    pub(in crate::app) fn inlays_for(
        &mut self,
        id: u64,
        from: usize,
        to: usize,
    ) -> Option<Arc<Vec<Inlay>>> {
        if !self.services.enabled || from >= to {
            return None;
        }
        let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
        if from >= doc.line_count() || doc.text.is_empty() {
            return None;
        }
        let tracked = self.services.tracked.get_mut(&id)?;
        if doc.revision != tracked.revision || doc.path.as_ref() != Some(&tracked.path) {
            return None;
        }
        let session = self
            .services
            .servers
            .get(&tracked.language)
            .filter(|s| s.state == "Ready" && s.can_inlay)?;
        for first in pages(from, to, doc.line_count()) {
            let (send, cancel) = tracked.inlays.touch(first);
            if let Some(token) = cancel {
                session.client.cancel(token);
            }
            if let Some(token) = send {
                session
                    .client
                    .inlay_hints(token, &tracked.path, range(doc, first));
            }
        }
        tracked.inlays.hints.clone()
    }

    pub(super) fn invalidate_inlays(&mut self, session_id: u64) {
        for tracked in self.services.tracked.values_mut() {
            if let Some(s) = self
                .services
                .servers
                .get(&tracked.language)
                .filter(|s| s.id == session_id)
            {
                tracked.inlays.clear(s);
            }
        }
    }

    pub(super) fn inlay_reply(&mut self, session_id: u64, token: u64, data: Option<Vec<Value>>) {
        let Some((&id, tracked)) = self
            .services
            .tracked
            .iter_mut()
            .find(|(_, t)| t.inlays.recent.iter().any(|p| p.pending == Some(token)))
        else {
            return;
        };
        if !self
            .services
            .servers
            .get(&tracked.language)
            .is_some_and(|s| s.id == session_id && s.can_inlay && s.state == "Ready")
        {
            return;
        }
        let Some(doc) = self.tabs.docs.iter().find(|d| {
            d.id == id && d.revision == tracked.revision && d.path.as_ref() == Some(&tracked.path)
        }) else {
            return;
        };
        let page = tracked
            .inlays
            .recent
            .iter_mut()
            .find(|p| p.pending == Some(token))
            .unwrap();
        page.pending = None;
        let Some(data) = data else {
            page.failed = Some(Instant::now());
            self.refresh_inlay_browser();
            return;
        };
        if data.is_empty() {
            self.refresh_inlay_browser();
            return;
        }
        let first = page.start;
        let start = self
            .editors
            .get(&id)
            .and_then(|ed| ed.line_start_byte(doc, first))
            .unwrap_or_else(|| {
                if first == 0 {
                    0
                } else {
                    doc.text
                        .match_indices('\n')
                        .nth(first - 1)
                        .map_or(doc.text.len(), |(i, _)| i + 1)
                }
            });
        page.hints = decode(&doc.text, first, start, &data);
        if !page.hints.is_empty() {
            tracked.inlays.merge();
            if self.tabs.active == Some(id) || self.panes.other == Some(id) {
                self.render(false);
            }
        }
        self.refresh_inlay_browser();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_parts_and_padding_use_utf16_and_keep_same_position_order() {
        let source = "😀变量\n  f(7)";
        let items = [
            json!({"position":{"line":1,"character":4},"kind":2,"label":[
                {"value":"width","tooltip":{"kind":"markdown","value":"width in pixels"}},
                {"value":":","command":{"command":"ignored"}}],"paddingRight":true}),
            json!({"position":{"line":0,"character":1},"label":"inside surrogate"}),
            json!({"position":{"line":0,"character":4},"kind":1,"label":": i32","paddingLeft":true,
                "tooltip":"a number"}),
            json!({"position":{"line":0,"character":4},"label":"\nreview\tthis"}),
            json!({"position":{"line":0,"character":40},"label":"outside line"}),
            json!({"position":{"line":1,"character":2},"label":[]}),
            json!({"position":{"line":2,"character":0},"label":"outside source"}),
        ];
        let hints = decode(source, 0, 0, &items);
        assert_eq!(hints.len(), 3);
        assert_eq!(hints[0].byte, source.find('\n').unwrap());
        assert_eq!(hints[0].kind, 1);
        assert_eq!(hints[0].label, " : i32");
        assert_eq!(hints[0].tooltip, "a number");
        assert_eq!(hints[1].byte, hints[0].byte);
        assert_eq!(hints[1].label, " review this");
        assert_eq!(hints[2].byte, source.find('7').unwrap());
        assert_eq!(hints[2].kind, 2);
        assert_eq!(hints[2].label, "width: ");
        assert_eq!(hints[2].tooltip, "width in pixels");
    }

    #[test]
    fn clip_wide_labels_at_graphemes_and_do_not_duplicate_page_boundaries() {
        let text = "a\n".repeat(PAGE) + "😀点";
        let label = "中文👩‍💻".repeat(13);
        let items = [json!({"position":{"line":PAGE,"character":2},"label":label,
            "paddingLeft":true,"paddingRight":true})];
        assert!(decode(&text, 0, 0, &items).is_empty());
        let hints = decode(&text, PAGE, PAGE * 2, &items);
        assert_eq!(hints[0].byte, text.find('点').unwrap());
        assert!(hints[0].label.width() <= LABEL_CELLS);
        assert!(hints[0].label.ends_with("… "));
        assert_eq!(hints[0].tooltip, label);
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), text);
        assert_eq!(
            range(&tabs.docs[0], 0)["end"],
            json!({"line":PAGE,"character":0})
        );
        assert_eq!(
            range(&tabs.docs[0], PAGE)["end"],
            json!({"line":PAGE,"character":3})
        );
    }

    #[test]
    fn page_cache_bounds_split_views_and_cancels_only_evicted_requests() {
        let mut cache = Cache::default();
        let views = || pages(0, 40, 1_000_000).chain(pages(499_000, 500_000, 1_000_000));
        let expected = views().collect::<Vec<_>>();
        assert!(expected.len() <= CACHE_PAGES);
        let mut tokens = vec![];
        for first in views() {
            let (send, cancel) = cache.touch(first);
            assert!(cancel.is_none());
            tokens.push(send.unwrap());
        }
        for first in views() {
            assert_eq!(cache.touch(first), (None, None));
        }
        for i in expected.len()..CACHE_PAGES {
            assert!(cache.touch(i * PAGE).1.is_none());
        }
        let (_, cancel) = cache.touch(999_000);
        assert_eq!(cancel, Some(tokens[0]));
        assert_eq!(cache.recent.len(), CACHE_PAGES);
        assert!(cache.recent.iter().all(|p| p.pending != cancel));
    }
}
