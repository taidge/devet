//! Typed, zero-based UTF-16 coordinates shared by the LSP dispatcher and
//! workbench. Preserve the entire hierarchy item when expanding children.
use super::{Event, Op, Session, UriFlavor, json_size};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use url::Url;

pub(super) const PREPARE_CALLS: &str = "textDocument/prepareCallHierarchy";
pub(super) const PREPARE_TYPES: &str = "textDocument/prepareTypeHierarchy";
pub(super) const INCOMING: &str = "callHierarchy/incomingCalls";
pub(super) const OUTGOING: &str = "callHierarchy/outgoingCalls";
pub(super) const SUPERTYPES: &str = "typeHierarchy/supertypes";
pub(super) const SUBTYPES: &str = "typeHierarchy/subtypes";
pub(super) const HIGHLIGHTS: &str = "textDocument/documentHighlight";
pub(super) const SELECTION: &str = "textDocument/selectionRange";
pub(super) const LINKED: &str = "textDocument/linkedEditingRange";

pub const MAX_SELECTION_POSITIONS: usize = 256;
pub const MAX_LINKED_RANGES: usize = 256;
const MAX_SELECTION_DEPTH: usize = 64;
const MAX_WORD_PATTERN: usize = 4096;
const MAX_ITEMS: usize = 512;
const MAX_SITES: usize = 128;
const MAX_HIGHLIGHTS: usize = 8192;
const MAX_RAW_ITEM: usize = 64 * 1024;
const MAX_RAW_TOTAL: usize = 2 * 1024 * 1024;
const MAX_POSITION: usize = i32::MAX as usize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub definition: bool,
    pub calls: bool,
    pub types: bool,
    pub highlights: bool,
    pub selection: bool,
    pub linked: bool,
}

impl Capabilities {
    pub(super) fn from_server(caps: &Value) -> Self {
        let enabled = |key: &str| caps[key] == true || caps[key].is_object();
        Self {
            definition: enabled("definitionProvider"),
            calls: enabled("callHierarchyProvider"),
            types: enabled("typeHierarchyProvider"),
            highlights: enabled("documentHighlightProvider"),
            selection: enabled("selectionRangeProvider"),
            linked: enabled("linkedEditingRangeProvider"),
        }
    }

    pub(super) fn unsupported(self, method: &str) -> Option<&'static str> {
        match method {
            PREPARE_CALLS | INCOMING | OUTGOING if !self.calls => Some("call hierarchy"),
            PREPARE_TYPES | SUPERTYPES | SUBTYPES if !self.types => Some("type hierarchy"),
            HIGHLIGHTS if !self.highlights => Some("document highlights"),
            SELECTION if !self.selection => Some("selection ranges"),
            LINKED if !self.linked => Some("linked editing"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Incoming,
    Outgoing,
    Supertypes,
    Subtypes,
}

impl Direction {
    pub fn prepare(self) -> &'static str {
        match self {
            Self::Incoming | Self::Outgoing => PREPARE_CALLS,
            Self::Supertypes | Self::Subtypes => PREPARE_TYPES,
        }
    }

    pub fn method(self) -> &'static str {
        match self {
            Self::Incoming => INCOMING,
            Self::Outgoing => OUTGOING,
            Self::Supertypes => SUPERTYPES,
            Self::Subtypes => SUBTYPES,
        }
    }

    pub fn supported(self, caps: Capabilities) -> bool {
        caps.unsupported(self.method()).is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Range {
    pub start: (usize, usize),
    pub end: (usize, usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    pub ranges: Vec<Range>,
    pub pattern: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub detail: String,
    pub kind: u32,
    pub deprecated: bool,
    pub path: PathBuf,
    pub range: Range,
    pub selection: Range,
    pub raw: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub item: Item,
    /// For either call direction the ranges belong to the caller's file.
    pub sites: Vec<Range>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Usage {
    Text,
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Highlight {
    pub range: Range,
    pub usage: Usage,
}

pub(super) fn point(value: &Value) -> Option<(usize, usize)> {
    let index = |n: &Value| {
        n.as_u64()
            .filter(|&n| n <= MAX_POSITION as u64)
            .map(|n| n as usize)
    };
    Some((index(&value["line"])?, index(&value["character"])?))
}

impl Range {
    // Bounds within a particular line and UTF-16 scalar boundaries are
    // checked by the workbench against the corresponding document version.
    pub fn parse(value: &Value) -> Option<Self> {
        let start = point(&value["start"])?;
        let end = point(&value["end"])?;
        (start <= end).then_some(Self { start, end })
    }
}

pub(super) fn validate_ranges_request_for(
    method: &str,
    params: &Value,
    flavor: UriFlavor,
) -> Result<(), String> {
    match method {
        SELECTION => {
            let positions = params["positions"]
                .as_array()
                .ok_or("Missing selection positions")?;
            if !(1..=MAX_SELECTION_POSITIONS).contains(&positions.len())
                || positions.iter().any(|p| point(p).is_none())
            {
                return Err("Invalid selection positions".into());
            }
        }
        LINKED => {
            point(&params["position"]).ok_or("Invalid linked editing position")?;
        }
        _ => return Ok(()),
    }
    params["textDocument"]["uri"]
        .as_str()
        .and_then(|uri| flavor.decode_uri(uri))
        .ok_or("Range requests require a local document URI")?;
    Ok(())
}

/// Preserve cursor order. Each chain runs from the smallest useful selection
/// outwards. A null response leaves one empty chain per cursor for local fallback.
pub fn selection_ranges(
    value: &Value,
    positions: &[(usize, usize)],
) -> Result<Vec<Vec<Range>>, String> {
    if !(1..=MAX_SELECTION_POSITIONS).contains(&positions.len())
        || positions
            .iter()
            .any(|&(l, c)| l > MAX_POSITION || c > MAX_POSITION)
    {
        return Err("Invalid selection positions".into());
    }
    if value.is_null() {
        return Ok(vec![Vec::new(); positions.len()]);
    }
    let entries = value
        .as_array()
        .filter(|items| items.len() == positions.len())
        .ok_or("Expected one selection range per cursor")?;
    let mut chains = Vec::with_capacity(entries.len());
    for (mut entry, &cursor) in entries.iter().zip(positions) {
        let mut chain = Vec::new();
        // A caret at the end of an identifier still belongs to it.
        let mut inner = Range {
            start: cursor,
            end: cursor,
        };
        let mut depth = 0;
        loop {
            depth += 1;
            if depth > MAX_SELECTION_DEPTH {
                return Err("Selection range chain too deep".into());
            }
            let range = Range::parse(&entry["range"]).ok_or("Invalid selection range")?;
            if range.start > inner.start || range.end < inner.end {
                return Err("Selection range does not contain its child or cursor".into());
            }
            if range != inner {
                chain.push(range);
                inner = range;
            }
            entry = &entry["parent"];
            if entry.is_null() {
                break;
            }
        }
        chains.push(chain);
    }
    Ok(chains)
}

/// Linked edits must never partially apply. Check the group before returning
/// any of it. The editor checks actual text, scalar boundaries and the caret
/// against the requesting document snapshot.
pub fn linked_ranges(value: &Value) -> Result<Option<Linked>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let entries = value["ranges"].as_array().ok_or("Missing linked ranges")?;
    if entries.len() > MAX_LINKED_RANGES {
        return Err("Too many linked ranges".into());
    }
    let pattern = match &value["wordPattern"] {
        Value::Null => None,
        Value::String(s) if !s.is_empty() && s.len() <= MAX_WORD_PATTERN && !s.contains('\0') => {
            Some(s.clone())
        }
        _ => return Err("Invalid linked editing word pattern".into()),
    };
    let mut ranges = Vec::with_capacity(entries.len());
    for entry in entries {
        let range = Range::parse(entry).ok_or("Invalid linked editing range")?;
        if range.start.0 != range.end.0 || range.start == range.end {
            return Err("Linked ranges must be nonempty and on one line each".into());
        }
        ranges.push(range);
    }
    if ranges.len() < 2 {
        return Ok(None);
    }
    ranges.sort_unstable_by_key(|r| r.start);
    let width = ranges[0].end.1 - ranges[0].start.1;
    if ranges
        .windows(2)
        .any(|pair| pair[0].end > pair[1].start || pair[1].end.1 - pair[1].start.1 != width)
    {
        return Err("Linked ranges must be disjoint and have equal UTF-16 lengths".into());
    }
    Ok(Some(Linked { ranges, pattern }))
}

// A server can return unsaved files. Avoid filesystem I/O, including network
// paths on Windows. Decode URI escapes only once, in Url::to_file_path.
pub fn local_path(input: &str) -> Option<PathBuf> {
    if input.len() > 16384
        || input.trim() != input
        || input.contains('\\')
        || input.chars().any(char::is_control)
    {
        return None;
    }
    let raw = input.split_once(':')?.1;
    // URL normalization can collapse a host-like //server/share path to
    // /server/share on Unix. Reject it before platform-specific conversion.
    if !raw.starts_with('/') || raw.starts_with("////") {
        return None;
    }
    let bytes = raw.as_bytes();
    for (i, c) in bytes.iter().enumerate() {
        if *c == b'%' {
            let pair = bytes.get(i + 1..i + 3)?;
            if !pair.iter().all(u8::is_ascii_hexdigit)
                || pair.eq_ignore_ascii_case(b"2f")
                || pair.eq_ignore_ascii_case(b"5c")
            {
                return None;
            }
        }
    }
    let url = Url::parse(input).ok()?;
    if url.scheme() != "file"
        || url.host_str().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path().starts_with("//")
        || url.path().ends_with('/')
    {
        return None;
    }
    #[cfg(windows)]
    if !url.path().get(1..)?.contains('/') {
        return None;
    }
    let path = url.to_file_path().ok()?;
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.to_str()?.chars().any(char::is_control)
    {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut pieces = path.components();
        let Component::Prefix(prefix) = pieces.next()? else {
            return None;
        };
        if !matches!(prefix.kind(), Prefix::Disk(_)) || pieces.next() != Some(Component::RootDir) {
            return None;
        }
        for part in pieces {
            let Component::Normal(name) = part else {
                return None;
            };
            let name = name.to_str()?;
            if name.contains([':', '*', '?', '"', '<', '>', '|']) || name.ends_with([' ', '.']) {
                return None;
            }
            let stem = name.split('.').next()?.to_ascii_uppercase();
            if matches!(
                stem.as_str(),
                "NUL" | "CON" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
            ) || matches!(
                stem.as_bytes(),
                [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
            ) {
                return None;
            }
        }
        let mut normalized = path.into_os_string().into_string().ok()?;
        normalized.get_mut(..1)?.make_ascii_uppercase();
        Some(PathBuf::from(normalized))
    }
    #[cfg(not(windows))]
    Some(path)
}

impl Item {
    fn parse(raw: &Value, budget: &mut usize, flavor: UriFlavor) -> Option<Self> {
        let name = raw["name"].as_str()?;
        if name.len() > 1024 || name.trim().is_empty() || name.chars().any(char::is_control) {
            return None;
        }
        let kind = u32::try_from(raw["kind"].as_u64()?).ok()?;
        let range = Range::parse(&raw["range"])?;
        let selection = Range::parse(&raw["selectionRange"])?;
        if selection.start < range.start || selection.end > range.end {
            return None;
        }
        let path = flavor.decode_uri(raw["uri"].as_str()?)?;
        let limit = (*budget).min(MAX_RAW_ITEM);
        *budget -= json_size(raw, limit)?;
        let detail = raw["detail"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(1024)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let deprecated = raw["deprecated"] == true
            || raw["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|t| t == 1));
        Some(Self {
            name: name.to_owned(),
            detail,
            kind,
            deprecated,
            path,
            range,
            selection,
            raw: raw.clone(),
        })
    }

    /// Send exactly the provider's original item, including data, extension
    /// fields and its original URI spelling.
    pub fn params(&self) -> Value {
        json!({"item":self.raw})
    }
}

fn sites(value: &Value) -> Vec<Range> {
    let mut ranges: Vec<_> = value
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_SITES * 8)
        .filter_map(Range::parse)
        .filter(|r| r.start < r.end)
        .collect();
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    ranges.dedup();
    ranges.truncate(MAX_SITES);
    ranges
}

fn parse(
    direction: Option<Direction>,
    value: &Value,
    flavor: UriFlavor,
) -> Result<Vec<Edge>, String> {
    if value.is_null() {
        return Ok(vec![]);
    }
    let values = value
        .as_array()
        .ok_or("Expected an array of hierarchy items")?;
    let mut result = Vec::new();
    let mut budget = MAX_RAW_TOTAL;
    for entry in values.iter().take(MAX_ITEMS * 4) {
        let raw = match direction {
            Some(Direction::Incoming) => &entry["from"],
            Some(Direction::Outgoing) => &entry["to"],
            _ => entry,
        };
        let Some(item) = Item::parse(raw, &mut budget, flavor) else {
            continue;
        };
        let sites = match direction {
            // Outgoing ranges refer to the parent file. They need not be
            // within the callee's declaration or even in that same file.
            Some(Direction::Incoming | Direction::Outgoing) => sites(&entry["fromRanges"]),
            _ => Vec::new(),
        };
        result.push(Edge { item, sites });
        if result.len() == MAX_ITEMS || budget == 0 {
            break;
        }
    }
    result.sort_by(|a, b| {
        let a = &a.item;
        let b = &b.item;
        (&a.path, a.range.start, a.range.end).cmp(&(&b.path, b.range.start, b.range.end))
    });
    Ok(result)
}

pub fn roots(value: &Value) -> Result<Vec<Item>, String> {
    roots_for(value, UriFlavor::Host)
}

pub fn roots_for(value: &Value, flavor: UriFlavor) -> Result<Vec<Item>, String> {
    Ok(parse(None, value, flavor)?
        .into_iter()
        .map(|edge| edge.item)
        .collect())
}

pub fn children(direction: Direction, value: &Value) -> Result<Vec<Edge>, String> {
    children_for(direction, value, UriFlavor::Host)
}

pub fn children_for(
    direction: Direction,
    value: &Value,
    flavor: UriFlavor,
) -> Result<Vec<Edge>, String> {
    parse(Some(direction), value, flavor)
}

pub fn highlights(value: &Value) -> Vec<Highlight> {
    let mut result: Vec<_> = value
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_HIGHLIGHTS * 2)
        .filter_map(|item| {
            let range = Range::parse(&item["range"])?;
            let usage = match item["kind"].as_u64() {
                Some(2) => Usage::Read,
                Some(3) => Usage::Write,
                _ => Usage::Text,
            };
            (range.start < range.end).then_some(Highlight { range, usage })
        })
        .collect();
    result.sort_unstable_by_key(|h| {
        (
            h.range.start,
            h.range.end,
            match h.usage {
                Usage::Write => 0,
                Usage::Read => 1,
                Usage::Text => 2,
            },
        )
    });
    result.dedup_by_key(|h| h.range);
    result.truncate(MAX_HIGHLIGHTS);
    result
}

pub(super) struct Request {
    pub(super) token: u64,
    line: usize,
    character: usize,
    due: Instant,
}

impl Request {
    pub(super) fn new(token: u64, line: usize, character: usize) -> Self {
        Self {
            token,
            line,
            character,
            due: Instant::now() + Duration::from_millis(210),
        }
    }
}

impl Session<'_> {
    // A new highlight request supersedes highlights alone. A document
    // replacement, edit or close invalidates requests tied to that URI.
    pub(super) fn cancel_navigation(
        &mut self,
        path: &Path,
        document_changed: bool,
    ) -> Result<(), String> {
        self.highlights.remove(path);
        let stale = |packet: &Value| match packet["method"].as_str() {
            Some(HIGHLIGHTS) => true,
            Some(
                SELECTION
                | LINKED
                | super::lens::METHOD
                | super::links::METHOD
                | super::diagnostics::METHOD,
            ) => document_changed,
            _ => false,
        };
        if !self.pending.values().any(|p| stale(&p.packet)) {
            return Ok(());
        }
        let Ok(uri) = self.encode_uri(path) else {
            return Ok(());
        };
        let normalized = std::cell::LazyCell::new(|| self.decode_uri(&uri));
        let cancelled: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&id, request)| {
                let packet = &request.packet;
                if !stale(packet) {
                    return None;
                }
                let requested = packet["params"]["textDocument"]["uri"].as_str()?;
                (requested == uri
                    || self
                        .decode_uri(requested)
                        .is_some_and(|p| normalized.as_ref() == Some(&p)))
                .then_some(id)
            })
            .collect();
        for id in cancelled {
            let request = self.pending.remove(&id).unwrap();
            self.notice("$/cancelRequest", json!({"id":id}))?;
            if request.packet["method"] != HIGHLIGHTS {
                self.publish(request, Err("Content modified".into()));
            }
        }
        Ok(())
    }

    fn highlight_slots(&self) -> usize {
        if self.highlights.is_empty() || self.sync.is_none() {
            return 0;
        }
        4usize.saturating_sub(
            self.pending
                .values()
                .filter(|p| p.packet["method"] == HIGHLIGHTS)
                .count(),
        )
    }

    pub(super) fn highlight_wait(&self, default: Duration) -> Duration {
        if self.highlight_slots() == 0 {
            return default;
        }
        self.highlights
            .values()
            .map(|r| r.due)
            .min()
            .map_or(default, |due| {
                default.min(due.saturating_duration_since(Instant::now()))
            })
    }

    pub(super) fn dispatch_highlights(&mut self, now: Instant) -> Result<(), String> {
        for _ in 0..self.highlight_slots() {
            let Some(path) = self
                .highlights
                .iter()
                .filter(|(_, r)| r.due <= now)
                .min_by_key(|(_, r)| r.due)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            let Request {
                token,
                line,
                character,
                ..
            } = self.highlights.remove(&path).unwrap();
            let params = self.encode_uri(&path).and_then(|uri| {
                if line > MAX_POSITION || character > MAX_POSITION {
                    return Err("Invalid highlight position".into());
                }
                if self.decode_uri(&uri).is_none() {
                    return Err("Document highlights require a local file".into());
                }
                Ok(json!({
                    "textDocument":{"uri":uri},
                    "position":{"line":line,"character":character}
                }))
            });
            match params {
                Ok(params) => self.work(Op::Request(token, HIGHLIGHTS.into(), params))?,
                Err(error) => (self.notify)(Event::Reply {
                    token,
                    result: Err(error),
                }),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::{INIT, SyncOptions, file_uri};
    use std::{cell::RefCell, sync::mpsc};

    fn path(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
    }

    fn span(line: usize, a: usize, b: usize) -> Value {
        json!({"start":{"line":line,"character":a},"end":{"line":line,"character":b}})
    }

    fn entry(name: &str, line: usize) -> Value {
        json!({"name":name,"kind":12,"uri":file_uri(&path("演示 test.rs")).unwrap(),
            "range":span(line,0,20),"selectionRange":span(line,2,8),
            "detail":"module\nname","tags":[1],"data":{"key":[1,2,null,true]},
            "other":{"private":"opaque"}})
    }

    #[test]
    fn call_ranges_belong_to_the_caller_and_raw_items_round_trip() {
        let first = entry("first", 1);
        let late = entry("later", 9);
        let items = roots(&json!([late, null, first])).unwrap();
        assert_eq!(items.len(), 2);
        assert!(items[0].deprecated);
        assert_eq!(items[0].detail, "module name");
        assert_eq!(items[0].selection.start, (1, 2));
        assert_eq!(items[0].path.file_name().unwrap(), "演示 test.rs");
        assert_eq!(items[0].params(), json!({"item":first}));
        let calls = json!([{"from":first,"to":late,"fromRanges":[
            span(1,15,17),span(1,11,13),span(1,15,17),span(1,8,4),null
        ]}]);
        let callers = children(Direction::Incoming, &calls).unwrap();
        let callees = children(Direction::Outgoing, &calls).unwrap();
        assert_eq!(callers[0].item.raw, first);
        assert_eq!(callees[0].item.raw, late);
        assert_eq!(callers[0].sites, callees[0].sites);
        assert_eq!(callees[0].sites.len(), 2);
        assert_eq!(callees[0].sites[0].start, (1, 11));
        for dir in [Direction::Supertypes, Direction::Subtypes] {
            let types = children(dir, &json!([late, first])).unwrap();
            assert_eq!(types[0].item.raw, first);
            assert!(types.iter().all(|e| e.sites.is_empty()));
        }
    }

    #[test]
    fn item_and_site_limits_preserve_complete_provider_payloads() {
        let mut big = entry("large", 0);
        big["data"] = json!({"key":"a".repeat(50_000)});
        let size = serde_json::to_vec(&big).unwrap().len();
        let result = roots(&Value::Array(vec![big.clone(); 50])).unwrap();
        assert_eq!(result.len(), MAX_RAW_TOTAL / size);
        assert!(result.iter().all(|r| r.raw == big));
        let calls: Vec<_> = (0..MAX_SITES + 8).rev().map(|n| span(n, 1, 4)).collect();
        let edges = children(
            Direction::Incoming,
            &json!([{"from":big,"fromRanges":calls}]),
        )
        .unwrap();
        assert_eq!(edges[0].sites.len(), MAX_SITES);
        assert_eq!(edges[0].sites[0].start, (0, 1));
        assert_eq!(edges[0].sites[MAX_SITES - 1].start, (MAX_SITES - 1, 1));
    }

    #[test]
    fn reject_foreign_or_malformed_items_without_discarding_other_entries() {
        let mut invalid = Vec::new();
        for uri in [
            "https://example.org/a.rs",
            "file://server/share/a.rs",
            "file:////server/share/a.rs",
            "file://///server/share/a.rs",
            "file:relative.rs",
            "file:///C:/a%00.rs",
            "file:///C:/test.rs#x",
            "file:///C:/test.rs?x",
            "file:///C:/bad%ZZ",
            "file:///C:/x%2f..%2fother.rs",
            "file:///C:/x%5cfile.rs",
        ] {
            assert!(local_path(uri).is_none(), "unexpected local URI {uri}");
            let mut item = entry("bad", 1);
            item["uri"] = json!(uri);
            invalid.push(item);
        }
        for bad in [
            span(1, 9, 3),
            span(1, 4, 21),
            span(0, 3, 4),
            span(1, 2, MAX_POSITION + 1),
            json!({"start":{"line":0,"character":-1},"end":{"line":1,"character":4}}),
        ] {
            let mut item = entry("bad", 1);
            item["selectionRange"] = bad;
            invalid.push(item);
        }
        let mut large = entry("huge", 0);
        large["data"] = json!("z".repeat(MAX_RAW_ITEM));
        invalid.push(large);
        invalid.push(entry("valid", 2));
        let parsed = roots(&Value::Array(invalid)).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "valid");
        assert!(roots(&json!({})).is_err());
        assert!(
            children(Direction::Outgoing, &Value::Null)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            roots(&Value::Array(vec![entry("test", 0); MAX_ITEMS + 1]))
                .unwrap()
                .len(),
            MAX_ITEMS
        );
    }

    #[cfg(windows)]
    #[test]
    fn normalize_lowercase_and_encoded_drives_without_touching_the_filesystem() {
        for uri in ["file:///d%3A/dir/a%20b.rs", "file:///d:/dir/a%20b.rs"] {
            assert_eq!(local_path(uri).unwrap(), Path::new(r"D:\dir\a b.rs"));
        }
        for uri in [
            "file:///d:",
            "file:///d%3a",
            "file:///d:/x.rs:stream",
            "file:///d:/con.txt",
            "file:///d:/a./b",
            "file:///foo.rs",
        ] {
            assert!(local_path(uri).is_none());
        }
    }

    #[test]
    fn highlights_sort_deduplicate_and_prefer_more_specific_kinds() {
        let result = highlights(&json!([
            {"range":span(8,5,9)},{"range":span(1,2,4),"kind":2},
            {"range":span(1,2,4),"kind":3},{"range":span(4,0,3),"kind":2},
            {"range":span(4,0,3),"kind":1},{"range":span(2,4,4)},{"range":span(0,4,1)},
            {"range":span(1,4,usize::MAX)},null
        ]));
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].range.start, (1, 2));
        assert_eq!(
            result.iter().map(|r| r.usage).collect::<Vec<_>>(),
            [Usage::Write, Usage::Read, Usage::Text]
        );
        assert!(highlights(&Value::Null).is_empty());
    }

    #[test]
    fn selection_chains_keep_cursor_order_skip_empty_and_repeated_steps() {
        let positions = [(5, 6), (0, 2), (0, 0)];
        let result = json!([
            {"range":span(5,6,6),"parent":{"range":span(5,2,6),
                "parent":{"range":span(5,2,6),"parent":{"range":{
                    "start":{"line":3,"character":1},"end":{"line":7,"character":0}
                }}}}},
            {"range":span(0,0,2),"parent":null},
            {"range":span(0,0,0)}
        ]);
        let parsed = selection_ranges(&result, &positions).unwrap();
        assert_eq!(parsed.len(), positions.len());
        assert_eq!(
            parsed[0],
            [
                Range {
                    start: (5, 2),
                    end: (5, 6)
                },
                Range {
                    start: (3, 1),
                    end: (7, 0)
                }
            ]
        );
        assert_eq!(
            parsed[1],
            [Range {
                start: (0, 0),
                end: (0, 2)
            }]
        );
        assert!(parsed[2].is_empty());
        let fallback = selection_ranges(&Value::Null, &positions).unwrap();
        assert_eq!(fallback.len(), positions.len());
        assert!(fallback.iter().all(Vec::is_empty));
    }

    #[test]
    fn selection_rejects_mismatched_counts_invalid_ancestors_and_extreme_depth() {
        for bad in [
            json!({}),
            json!([]),
            json!([null]),
            json!([{"range":span(0,1,4)},{"range":span(0,1,4)}]),
            json!([{"range":span(0,3,4)}]),
            json!([{"range":span(0,1,4),"parent":{"range":span(0,2,6)}}]),
            json!([{"range":span(0,0,4),"parent":false}]),
            json!([{"range":span(0,0,MAX_POSITION + 1)}]),
        ] {
            assert!(selection_ranges(&bad, &[(0, 2)]).is_err());
        }
        assert!(selection_ranges(&Value::Null, &[(0, MAX_POSITION + 1)]).is_err());
        assert!(selection_ranges(&Value::Null, &[(0, 0); MAX_SELECTION_POSITIONS + 1]).is_err());
        let mut parent = Value::Null;
        for _ in 0..MAX_SELECTION_DEPTH {
            parent = json!({"range":span(0,0,4),"parent":parent});
        }
        assert!(selection_ranges(&json!([parent]), &[(0, 1)]).is_ok());
        let overflow = json!([{"range":span(0,0,4),"parent":parent}]);
        assert!(selection_ranges(&overflow, &[(0, 1)]).is_err());
    }

    #[test]
    fn linked_ranges_are_sorted_and_preserve_provider_pattern() {
        let pattern = r"[\w:-]+";
        let parsed = linked_ranges(&json!({
            "ranges":[span(8,3,7),span(0,1,5)],"wordPattern":pattern
        }))
        .unwrap()
        .unwrap();
        assert_eq!(parsed.pattern.as_deref(), Some(pattern));
        assert_eq!(
            parsed.ranges,
            [
                Range {
                    start: (0, 1),
                    end: (0, 5)
                },
                Range {
                    start: (8, 3),
                    end: (8, 7)
                }
            ]
        );
        for none in [
            Value::Null,
            json!({"ranges":[]}),
            json!({"ranges":[span(0,1,2)]}),
        ] {
            assert_eq!(linked_ranges(&none).unwrap(), None);
        }
    }

    #[test]
    fn invalid_linked_group_never_returns_a_subset() {
        let valid = span(0, 1, 4);
        for invalid in [
            Value::Null,
            span(0, 4, 1),
            span(0, 1, 4),
            span(0, 2, 5),
            span(1, 0, 0),
            span(1, 0, 4),
            span(1, MAX_POSITION - 1, MAX_POSITION + 2),
            json!({"start":{"line":1,"character":0},"end":{"line":2,"character":3}}),
        ] {
            assert!(linked_ranges(&json!({"ranges":[valid,span(4,0,3),invalid]})).is_err());
        }
        for pattern in [
            json!(false),
            json!(""),
            json!("x".repeat(MAX_WORD_PATTERN + 1)),
        ] {
            assert!(
                linked_ranges(&json!({"ranges":[valid,span(4,0,3)],"wordPattern":pattern}))
                    .is_err()
            );
        }
        let mut many: Vec<_> = (0..MAX_LINKED_RANGES).map(|n| span(n, 0, 2)).collect();
        assert!(linked_ranges(&json!({"ranges":many})).unwrap().is_some());
        many.push(span(MAX_LINKED_RANGES, 0, 2));
        assert!(linked_ranges(&json!({"ranges":many})).is_err());
    }

    #[test]
    fn initialize_and_dispatch_use_the_same_provider_capabilities() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(vec![]);
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        s.initialize(false).unwrap();
        let init = rx.try_recv().unwrap();
        let text = &init["params"]["capabilities"]["textDocument"];
        for key in [
            "callHierarchy",
            "typeHierarchy",
            "documentHighlight",
            "selectionRange",
            "linkedEditingRange",
        ] {
            assert_eq!(text[key]["dynamicRegistration"], false);
        }
        s.receive(json!({"id":INIT,"result":{"capabilities":{
            "definitionProvider":{},"callHierarchyProvider":true,"typeHierarchyProvider":{},"documentHighlightProvider":{"id":"v"},
            "selectionRangeProvider":{},"linkedEditingRangeProvider":true
        }}})).unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        let caps = match &events.borrow()[0] {
            Event::Features { navigation, .. } => *navigation,
            _ => panic!("Expected navigation capabilities"),
        };
        assert!(caps.definition && caps.calls && caps.types && caps.highlights);
        assert!(!Capabilities::from_server(&json!({"definitionProvider":false})).definition);
        assert!(Capabilities::from_server(&json!({"definitionProvider":true})).definition);
        assert!(caps.selection && caps.linked);
        let missing = SyncOptions::from_server(&json!({"callHierarchyProvider":false,
            "typeHierarchyProvider":[],"documentHighlightProvider":null}))
        .unwrap();
        assert!(missing.unsupported(HIGHLIGHTS).is_some());
        assert!(missing.unsupported(SELECTION).is_some());
        assert!(missing.unsupported(LINKED).is_some());
        for d in [
            Direction::Incoming,
            Direction::Outgoing,
            Direction::Supertypes,
            Direction::Subtypes,
        ] {
            assert!(d.supported(caps));
            assert!(!d.supported(missing.navigation));
            assert!(missing.unsupported(d.prepare()).is_some());
            assert!(missing.unsupported(d.method()).is_some());
            let params = json!({"item":entry("example",3)});
            s.work(Op::Request(42, d.method().into(), params.clone()))
                .unwrap();
            let packet = rx.try_recv().unwrap();
            assert_eq!(packet["method"], d.method());
            assert_eq!(packet["params"], params);
            s.receive(json!({"id":packet["id"],"result":[]})).unwrap();
            assert!(matches!(
                events.borrow().last(),
                Some(Event::Reply {
                    token: 42,
                    result: Ok(_)
                })
            ));
        }
    }

    #[test]
    fn malformed_range_requests_and_missing_providers_return_errors_locally() {
        let (tx, rx) = mpsc::sync_channel(8);
        let events = RefCell::new(vec![]);
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        let doc = json!({"uri":file_uri(&path("example.html")).unwrap()});
        let pos = json!({"line":1,"character":0});
        let too_many = vec![pos.clone(); MAX_SELECTION_POSITIONS + 1];
        for (method, params) in [
            (SELECTION, json!({"textDocument":doc,"positions":[]})),
            (SELECTION, json!({"textDocument":doc,"positions":too_many})),
            (
                SELECTION,
                json!({"textDocument":doc,"positions":[pos,{"line":1,"character":-2}]}),
            ),
            (
                LINKED,
                json!({"textDocument":{"uri":"https://example.org/a"},"position":pos}),
            ),
            (
                LINKED,
                json!({"textDocument":doc,"position":{"line":0,"character":MAX_POSITION+1}}),
            ),
        ] {
            s.work(Op::Request(2, method.into(), params)).unwrap();
            assert!(s.queue.is_empty());
            assert!(matches!(
                events.borrow_mut().pop(),
                Some(Event::Reply {
                    token: 2,
                    result: Err(_)
                })
            ));
        }
        s.sync = Some(SyncOptions::from_server(&json!({})).unwrap());
        for (method, params) in [
            (SELECTION, json!({"textDocument":doc,"positions":[pos]})),
            (LINKED, json!({"textDocument":doc,"position":pos})),
        ] {
            s.work(Op::Request(3, method.into(), params)).unwrap();
            assert!(
                matches!(events.borrow_mut().pop(),Some(Event::Reply{token:3,result:Err(msg)}) if msg.contains("does not support"))
            );
        }
        assert!(rx.try_recv().is_err());
        assert!(s.pending.is_empty());
    }

    #[test]
    fn ranges_cancel_by_token_or_document_without_late_replies() {
        let (tx, rx) = mpsc::sync_channel(16);
        let events = RefCell::new(vec![]);
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        let file = path("示例 file.html");
        let other = path("other.html");
        let selection = |token| {
            Op::Request(
                token,
                SELECTION.into(),
                json!({
                    "textDocument":{"uri":file_uri(&file).unwrap()},"positions":[{"line":2,"character":7}]
                }),
            )
        };
        let linked = |token, path: &Path| {
            Op::Request(
                token,
                LINKED.into(),
                json!({
                    "textDocument":{"uri":file_uri(path).unwrap()},"position":{"line":2,"character":7}
                }),
            )
        };
        s.work(selection(1)).unwrap();
        s.work(Op::Cancel(1)).unwrap();
        s.receive(json!({"id":INIT,"result":{"capabilities":{
            "selectionRangeProvider":true,"linkedEditingRangeProvider":{}
        }}}))
        .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        assert!(rx.try_recv().is_err());
        events.borrow_mut().clear();

        s.work(linked(2, &file)).unwrap();
        let old = rx.try_recv().unwrap();
        s.work(Op::Cancel(2)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], old["id"]);
        s.receive(json!({"id":old["id"],"result":null})).unwrap();
        assert!(events.borrow().is_empty());

        s.work(selection(3)).unwrap();
        let pending = rx.try_recv().unwrap();
        assert_eq!(pending["params"]["positions"][0]["character"], 7);
        s.receive(json!({"id":pending["id"],"error":{"code":-32801,"message":"busy"}}))
            .unwrap();
        s.retry_due(Instant::now() + Duration::from_secs(1))
            .unwrap();
        let retried = rx.try_recv().unwrap();
        assert_ne!(pending["id"], retried["id"]);
        assert_eq!(pending["params"], retried["params"]);
        s.work(linked(4, &other)).unwrap();
        let different = rx.try_recv().unwrap();
        s.work(Op::Highlights(5, file.clone(), 2, 7)).unwrap();
        assert!(rx.try_recv().is_err());
        s.work(Op::Change(file.clone(), 2, "changed".into()))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], retried["id"]);
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 3,
                result: Err(_)
            })
        ));
        s.receive(json!({"id":retried["id"],"result":[]})).unwrap();
        s.work(linked(6, &file)).unwrap();
        let closing = rx.try_recv().unwrap();
        s.work(Op::Close(file.clone())).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], closing["id"]);
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 6,
                result: Err(_)
            })
        ));
        s.receive(json!({"id":closing["id"],"result":null}))
            .unwrap();
        s.receive(json!({"id":different["id"],"result":null}))
            .unwrap();
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(Event::Reply {
                token: 4,
                result: Ok(Value::Null)
            })
        ));
        assert!(events.borrow().is_empty());
        assert!(s.pending.is_empty());
    }

    #[test]
    fn highlights_cancel_before_and_after_dispatch_without_touching_completion() {
        let (tx, rx) = mpsc::sync_channel(24);
        let events = RefCell::new(vec![]);
        let notify = |event| events.borrow_mut().push(event);
        let mut s = Session::new(tx, &notify, Value::Null);
        let file = path("example.rs");
        let request = |t| Op::Highlights(t, file.clone(), 2, t as usize);
        s.work(request(1)).unwrap();
        s.work(Op::Cancel(1)).unwrap();
        s.receive(json!({"id":INIT,"result":{"capabilities":{"documentHighlightProvider":true,"textDocumentSync":1}}})).unwrap();
        rx.try_recv().unwrap();
        let before = Instant::now();
        s.work(request(2)).unwrap();
        s.work(request(3)).unwrap();
        s.dispatch_highlights(before).unwrap();
        assert!(rx.try_recv().is_err());
        s.work(Op::Request(10, "textDocument/completion".into(), json!({})))
            .unwrap();
        let completion = rx.try_recv().unwrap();
        let future = || Instant::now() + Duration::from_secs(1);
        s.dispatch_highlights(future()).unwrap();
        let old = rx.try_recv().unwrap();
        assert_eq!(old["method"], HIGHLIGHTS);
        assert_eq!(old["params"]["position"], json!({"line":2,"character":3}));
        s.work(request(4)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], old["id"]);
        s.receive(json!({"id":old["id"],"result":[{}]})).unwrap();
        s.work(Op::Cancel(4)).unwrap();
        s.dispatch_highlights(future()).unwrap();
        assert!(rx.try_recv().is_err());
        s.work(request(5)).unwrap();
        s.dispatch_highlights(future()).unwrap();
        let edited = rx.try_recv().unwrap();
        s.work(Op::Change(file.clone(), 2, "changed".into()))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], edited["id"]);
        assert_eq!(rx.try_recv().unwrap()["method"], "textDocument/didChange");
        s.receive(json!({"id":edited["id"],"result":[]})).unwrap();
        s.receive(json!({"id":completion["id"],"result":[]}))
            .unwrap();
        s.work(request(6)).unwrap();
        s.dispatch_highlights(future()).unwrap();
        let current = rx.try_recv().unwrap();
        s.receive(json!({"id":current["id"],"result":[]})).unwrap();
        let replies: Vec<_> = events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                Event::Reply { token, .. } => Some(*token),
                _ => None,
            })
            .collect();
        assert_eq!(replies, [10, 6]);
    }
}
