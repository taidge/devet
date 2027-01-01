//! Automatic document symbols for breadcrumbs and sticky headers. This
//! channel never owns the keyboard focus or the interactive result list.
use super::*;
use devet_editor::outline::Symbol;
use serde_json::Value;
use std::{
    cmp::Reverse,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_SYMBOLS: usize = 4096;
const MAX_DEPTH: usize = 48;
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Cache {
    pending: Option<u64>,
    pub(super) symbols: Option<Arc<Vec<Symbol>>>,
    retry: Option<Instant>,
    rechecks: usize,
}

impl Cache {
    pub(super) fn clear(&mut self, session: &Session) {
        if let Some(token) = self.pending.take() {
            session.client.cancel(token);
        }
        *self = Self::default();
    }

    fn request(&mut self) -> Option<u64> {
        if self.symbols.is_some()
            || self.pending.is_some()
            || self.retry.is_some_and(|when| when > Instant::now())
        {
            return None;
        }
        let token = semantic::background_token();
        self.pending = Some(token);
        Some(token)
    }

    // Adapters can report null or an empty tree before their initial
    // workspace scan completes. Recheck without requiring a user edit.
    fn warmup(&mut self) -> Option<(u64, Duration)> {
        let wait = *[650, 2200].get(self.rechecks)?;
        let token = self.request()?;
        self.rechecks += 1;
        Some((token, Duration::from_millis(wait)))
    }
}

impl App {
    pub(in crate::app) fn outline_for(&mut self, id: u64) -> Option<Arc<Vec<Symbol>>> {
        if !self.services.enabled {
            return None;
        }
        let file = self.services.tracked.get_mut(&id)?;
        let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
        if file.revision != doc.revision
            || doc.path.as_ref() != Some(&file.path)
            || doc.text.is_empty()
            || doc.text.len() > MAX_BYTES
            || doc.line_count() > 1_000_000
        {
            return None;
        }
        let session = self
            .services
            .servers
            .get(&file.language)
            .filter(|s| s.can_outline && s.state == "Ready")?;
        if let Some(token) = file.outline.request() {
            session.client.outline(token, &file.path);
        }
        file.outline.symbols.clone()
    }

    // The LSP method is also used by the interactive symbol picker. Only
    // intercept replies to tokens owned by the per-document background cache.
    pub(super) fn outline_reply(
        &mut self,
        session_id: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        let Some((&id, file)) = self
            .services
            .tracked
            .iter_mut()
            .find(|(_, f)| f.outline.pending == Some(token))
        else {
            return false;
        };
        let Some(session) = self
            .services
            .servers
            .get(&file.language)
            .filter(|s| s.id == session_id && s.state == "Ready" && s.can_outline)
        else {
            return true;
        };
        file.outline.pending = None;
        let Some(doc) = self.tabs.docs.iter().find(|d| {
            d.id == id && d.revision == file.revision && d.path.as_ref() == Some(&file.path)
        }) else {
            return true;
        };
        let items = match result {
            Ok(Value::Array(items)) => items.as_slice(),
            Ok(Value::Null) => &[],
            _ => {
                if let Some((retry, delay)) = file.outline.warmup() {
                    session.client.outline_after(retry, &file.path, delay);
                } else {
                    file.outline.retry = Some(Instant::now() + Duration::from_secs(3));
                }
                return true;
            }
        };
        if items.is_empty()
            && !doc.text.trim().is_empty()
            && let Some((retry, delay)) = file.outline.warmup()
        {
            session.client.outline_after(retry, &file.path, delay);
            return true;
        }
        file.outline.symbols = Some(Arc::new(decode(doc, items)));
        if self.tabs.active == Some(id) || self.panes.other == Some(id) {
            self.render(false);
        }
        true
    }
}

struct Decoder<'a> {
    file: &'a Path,
    offsets: language::Offsets<'a>,
    lines: usize,
    remaining: usize,
    units: usize,
    entries: Vec<(Symbol, bool)>,
}

impl Decoder<'_> {
    fn range(&mut self, value: &Value) -> Option<Range<usize>> {
        // Offsets caches positions, but many distinct columns of a minified
        // line would still cause repeated long scans. Bound that work too.
        for p in [&value["start"], &value["end"]] {
            if p["line"].as_u64()? >= self.lines as u64 {
                return None;
            }
            let units = usize::try_from(p["character"].as_u64()?).ok()?;
            self.units = self.units.checked_sub(units)?;
        }
        self.offsets.range(value)
    }

    fn symbol(&mut self, item: &Value) -> Option<Symbol> {
        let name = item["name"].as_str()?;
        if name.len() > 512 || name.trim().is_empty() || name.chars().any(char::is_control) {
            return None;
        }
        let kind = u32::try_from(item["kind"].as_u64()?).ok()?;
        let (range, target) = if let Some(loc) = item.get("location") {
            // Legacy SymbolInformation may include a foreign URI. It must
            // never supply an offset for the requesting buffer.
            let uri = Url::parse(loc["uri"].as_str()?).ok()?;
            if uri.scheme() != "file" || uri.query().is_some() || uri.fragment().is_some() {
                return None;
            }
            let path = uri.to_file_path().ok()?;
            if path != self.file
                && !(cfg!(windows) && path.as_os_str().eq_ignore_ascii_case(self.file.as_os_str()))
            {
                return None;
            }
            let range = self.range(&loc["range"])?;
            let target = range.start;
            (range, target)
        } else {
            let range = self.range(&item["range"])?;
            let target = if let Some(selection) = item.get("selectionRange") {
                let selected = self.range(selection)?;
                if selected.end > range.end {
                    return None;
                }
                selected.start
            } else {
                range.start
            };
            (range, target)
        };
        if !range.contains(&target) {
            return None;
        }
        Some(Symbol {
            name: name.trim().to_owned(),
            detail: item["detail"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(256)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .to_owned(),
            kind,
            range,
            target,
            parent: None,
        })
    }

    fn visit(&mut self, items: &[Value], parent: Option<&Range<usize>>, depth: usize) {
        if depth >= MAX_DEPTH {
            return;
        }
        for item in items {
            if self.remaining == 0 {
                return;
            }
            self.remaining -= 1;
            let Some(entry) = self.symbol(item) else {
                continue;
            };
            if parent.is_some_and(|r| entry.range.start < r.start || entry.range.end > r.end) {
                continue;
            }
            let range = entry.range.clone();
            let equal_parent = parent == Some(&range);
            self.entries.push((entry, equal_parent));
            if let Some(children) = item["children"].as_array() {
                self.visit(children, Some(&range), depth + 1);
            }
        }
    }
}

fn decode(doc: &Document, items: &[Value]) -> Vec<Symbol> {
    let Some(file) = doc.path.as_deref() else {
        return Vec::new();
    };
    let mut decoder = Decoder {
        file,
        offsets: language::Offsets::new(&doc.text),
        lines: doc.line_count(),
        remaining: MAX_SYMBOLS,
        units: MAX_BYTES,
        entries: Vec::new(),
    };
    decoder.visit(items, None, 0);
    // Stable ordering retains explicit parent/child ordering for identical
    // ranges. Infer nesting by containment for flat SymbolInformation too.
    decoder
        .entries
        .sort_by_key(|(s, _)| (s.range.start, Reverse(s.range.end)));
    let mut result: Vec<Symbol> = Vec::with_capacity(decoder.entries.len());
    let mut ancestors: Vec<usize> = Vec::new();
    for (mut entry, equal_parent) in decoder.entries {
        while ancestors
            .last()
            .is_some_and(|&i| result[i].range.end <= entry.range.start)
        {
            ancestors.pop();
        }
        if ancestors.len() >= MAX_DEPTH {
            continue;
        }
        if let Some(&i) = ancestors.last() {
            let outer = &result[i].range;
            if entry.range.end > outer.end || (!equal_parent && entry.range == *outer) {
                continue; // Crossing or repeated siblings cannot form a tree.
            }
            entry.parent = Some(i);
        }
        ancestors.push(result.len());
        result.push(entry);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use devet_editor::outline::path;

    fn document(text: &str) -> Document {
        let mut tabs = Tabs::default();
        tabs.open(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("测试.rs"),
            text.to_owned(),
        );
        tabs.docs.pop().unwrap()
    }
    fn span(a: usize, b: usize) -> Value {
        json!({"start":{"line":0,"character":a},"end":{"line":0,"character":b}})
    }

    #[test]
    fn document_tree_has_absolute_utf8_targets_and_contiguous_ancestry() {
        let doc = document("😀mod 甲 {fn x() {}}");
        let entries = [
            json!({"name":"甲","kind":2,"range":span(2,19),
            "selectionRange":span(6,7),"children":[
                {"name":"x","kind":12,"detail":" fn()\n→ 中文 ","range":span(9,18),"selectionRange":span(12,13)},
                {"name":"outside","kind":12,"range":span(0,2)},
                {"name":"wrong selection","kind":6,"range":span(3,6),"selectionRange":span(8,9)}
            ]}),
            json!({"name":"surrogate","kind":13,"range":span(1,2)}),
        ];
        let symbols = decode(&doc, &entries);
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].target, doc.text.find('甲').unwrap());
        assert_eq!(symbols[1].target, doc.text.find('x').unwrap());
        assert_eq!(symbols[1].detail, "fn() → 中文");
        assert_eq!(&doc.text[symbols[1].range.clone()], "fn x() {}");
        assert_eq!(path(&symbols, symbols[1].target), [0, 1]);
        assert_eq!(path(&symbols, symbols[1].range.end), [0]);
    }

    #[test]
    fn legacy_locations_are_local_sorted_and_nested_without_crossing_scopes() {
        let doc = document("0123456789\nnext");
        let file = doc.path.as_ref().unwrap();
        let entry = |name: &str, range: Value, file: &Path| {
            json!({
                "name":name,"kind":5,
                "location":{"uri":Url::from_file_path(file).unwrap().as_str(),"range":range}
            })
        };
        let entries = [
            entry("child", span(0, 4), file),
            entry("duplicate", span(0, 4), file),
            entry("sibling", span(7, 9), file),
            entry("crossing", span(3, 6), file),
            entry("foreign", span(4, 5), &file.with_file_name("other.rs")),
            entry("outer", span(0, 10), file),
        ];
        let symbols = decode(&doc, &entries);
        assert_eq!(
            symbols.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["outer", "child", "sibling"]
        );
        assert_eq!(path(&symbols, 8), [0, 2]);
        assert_eq!(path(&symbols, 4), [0]);
    }

    #[test]
    fn warmup_has_two_cancellable_backoffs_then_accepts_an_empty_tree() {
        let mut cache = Cache::default();
        let (a, first) = cache.warmup().unwrap();
        assert_eq!(cache.pending.take(), Some(a));
        let (b, second) = cache.warmup().unwrap();
        assert_ne!(a, b);
        assert!(second > first);
        assert!(cache.request().is_none());
        assert_eq!(cache.pending.take(), Some(b));
        assert!(cache.warmup().is_none());
        cache.symbols = Some(Arc::default());
        assert!(cache.request().is_none());
    }

    #[test]
    fn the_symbol_budget_and_one_request_per_version_are_enforced() {
        let doc = document(&"x".repeat(MAX_SYMBOLS + 1));
        let items: Vec<_> = (0..=MAX_SYMBOLS)
            .map(|i| json!({"name":"x","kind":12,"range":span(i,i+1)}))
            .collect();
        assert_eq!(decode(&doc, &items).len(), MAX_SYMBOLS);
        let mut cache = Cache::default();
        let request = cache.request().unwrap();
        assert!(cache.request().is_none());
        cache.pending = None;
        cache.symbols = Some(Arc::new(vec![]));
        assert!(cache.request().is_none());
        let mut fresh = Cache::default();
        assert_ne!(fresh.request(), Some(request));
    }
}
