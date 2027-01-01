//! Convert LSP results to native workbench data. Protocol positions use
//! zero-based UTF-16. Public locations use one-based UTF-16 and edits use bytes.
use crate::{kernel::Editor, model::Document};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
}

pub(crate) struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub container: String,
    pub depth: usize,
    pub location: Location,
    pub search: String,
}

// SymbolKind uses a different numbering scheme from CompletionItemKind.
fn symbol_kind(v: &Value) -> &'static str {
    const KINDS: [&str; 27] = [
        "Symbol",
        "File",
        "Module",
        "Namespace",
        "Package",
        "Class",
        "Method",
        "Property",
        "Field",
        "Constructor",
        "Enum",
        "Interface",
        "Function",
        "Variable",
        "Constant",
        "String",
        "Number",
        "Boolean",
        "Array",
        "Object",
        "Key",
        "Null",
        "Enum Member",
        "Struct",
        "Event",
        "Operator",
        "Type Parameter",
    ];
    v.as_u64()
        .and_then(|k| KINDS.get(k as usize))
        .copied()
        .unwrap_or("Symbol")
}

/// We do not advertise workspace/symbol resolve support. Both SymbolInformation
/// and WorkspaceSymbol must therefore include a concrete, navigable range.
pub(crate) fn workspace_symbols(result: &Value, root: &Path) -> Vec<Symbol> {
    let mut seen = HashSet::new();
    result
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = item["name"].as_str()?.trim();
            if name.is_empty() || name.len() > 1024 || name.chars().any(char::is_control) {
                return None;
            }
            let loc = &item["location"];
            let url = Url::parse(loc["uri"].as_str()?).ok()?;
            if url.scheme() != "file"
                || url.host_str().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return None;
            }
            let path = url.to_file_path().ok()?;
            let prefix = path
                .components()
                .take(root.components().count())
                .collect::<PathBuf>();
            if prefix != root
                && !(cfg!(windows) && prefix.as_os_str().eq_ignore_ascii_case(root.as_os_str()))
            {
                return None;
            }
            let relative = path.strip_prefix(&prefix).ok()?;
            if relative.as_os_str().is_empty()
                || !relative
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return None;
            }
            let start = point(&loc["range"]["start"])?;
            let end = point(&loc["range"]["end"])?;
            if end < start {
                return None;
            }
            let location = Location {
                path: root.join(relative),
                line: start.0 + 1,
                column: start.1 + 1,
            };
            let kind = symbol_kind(&item["kind"]);
            if !seen.insert((location.clone(), name, kind)) {
                return None;
            }
            let container = item["containerName"]
                .as_str()
                .filter(|s| s.len() <= 1024 && !s.chars().any(char::is_control))
                .unwrap_or_default();
            Some(Symbol {
                name: name.into(),
                kind,
                container: container.into(),
                depth: 0,
                location,
                search: format!("{name} {kind} {container} {}", relative.display()).to_lowercase(),
            })
        })
        .take(1024)
        .collect()
}

/// Flatten hierarchical DocumentSymbol trees in declaration order. Older
/// servers return SymbolInformation with a file URI and a container hint.
pub(crate) fn document_symbols(result: &Value, doc: &Document) -> Vec<Symbol> {
    let Some(path) = doc.path.as_ref() else {
        return vec![];
    };
    let Some(items) = result.as_array() else {
        return vec![];
    };
    let mut offsets = Offsets::new(&doc.text);
    let mut seen = HashSet::new();
    let mut symbols = Vec::new();
    let mut stack: Vec<_> = items
        .iter()
        .rev()
        .map(|item| (item, 0usize, String::new()))
        .collect();
    while let Some((item, depth, parent)) = stack.pop() {
        let Some(name) = item["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let (span, container) = if let Some(location) = item.get("location") {
            // This picker is scoped to the requested buffer. Never let an
            // unrelated URI redirect a symbol jump or reuse its offsets.
            let Some(url) = location["uri"].as_str().and_then(|s| Url::parse(s).ok()) else {
                continue;
            };
            if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
                continue;
            }
            let Ok(file) = url.to_file_path() else {
                continue;
            };
            if file != *path
                && !(cfg!(windows) && file.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
            {
                continue;
            }
            (
                &location["range"],
                item["containerName"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        } else {
            if let Some(children) = item["children"].as_array() {
                let qualified = if parent.is_empty() {
                    name.to_owned()
                } else {
                    format!("{parent} › {name}")
                };
                stack.extend(
                    children
                        .iter()
                        .rev()
                        .map(|child| (child, depth + 1, qualified.clone())),
                );
            }
            (item.get("selectionRange").unwrap_or(&item["range"]), parent)
        };
        if offsets.range(span).is_none() {
            continue;
        }
        let Some((line, column)) = point(&span["start"]) else {
            continue;
        };
        let kind = symbol_kind(&item["kind"]);
        if !seen.insert((line, column, name, kind)) {
            continue;
        }
        let detail = item["detail"].as_str().unwrap_or_default();
        symbols.push(Symbol {
            name: name.to_owned(),
            kind,
            search: format!("{name} {container} {kind} {detail}").to_lowercase(),
            container,
            depth,
            location: Location {
                path: path.clone(),
                line: line + 1,
                column: column + 1,
            },
        });
    }
    if items.iter().all(|item| item.get("location").is_some()) {
        symbols.sort_by_key(|symbol| (symbol.location.line, symbol.location.column));
    }
    symbols
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub severity: u8,
    pub message: String,
    pub source: String,
}

#[derive(Clone, Debug)]
pub struct Completion {
    pub label: String,
    pub detail: String,
    pub kind: String,
    doc_id: u64,
    revision: u64,
    head: usize,
    edits: Vec<Edit>,
}

#[derive(Clone, Debug)]
struct Edit {
    range: Range<usize>,
    text: String,
    kind: EditKind,
}

#[derive(Clone, Copy, Debug)]
enum EditKind {
    Literal,
    Snippet { adjust_indent: bool },
    Additional,
}

type Point = (usize, usize);

fn point(position: &Value) -> Option<Point> {
    let value = |v: &Value| {
        v.as_u64()
            .filter(|n| *n <= i32::MAX as u64)
            .map(|n| n as usize)
    };
    Some((value(&position["line"])?, value(&position["character"])?))
}

pub(crate) fn action_context(
    doc: &Document,
    ed: &Editor,
    diagnostics: Option<&Value>,
) -> (Value, Value) {
    use serde_json::json;
    let position = |index: usize| {
        let prefix = &doc.text[..index];
        (
            prefix.matches('\n').count(),
            prefix
                .rsplit('\n')
                .next()
                .unwrap_or("")
                .encode_utf16()
                .count(),
        )
    };
    let (line, column) = ed.cursor(doc);
    let head = (line - 1, column - 1);
    let anchor = if ed.anchor == ed.head {
        head
    } else {
        position(ed.anchor)
    };
    let (start, end) = (head.min(anchor), head.max(anchor));
    let nearby: Vec<_> = diagnostics
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|diagnostic| {
            let r = &diagnostic["range"];
            let (Some(a), Some(b)) = (point(&r["start"]), point(&r["end"])) else {
                return false;
            };
            a <= b
                && diagnostic["message"].is_string()
                && if start == end || a == b {
                    a <= end && start <= b
                } else {
                    a < end && start < b
                }
        })
        .take(128)
        .collect();
    let loc = |(line, character): Point| json!({"line":line,"character":character});
    (
        json!({"start":loc(start),"end":loc(end)}),
        json!({"diagnostics":nearby,"triggerKind":1}),
    )
}

pub(crate) fn diagnostic(item: &Value) -> Option<Diagnostic> {
    let (line, column) = point(&item["range"]["start"])?;
    let (end_line, end_column) = point(&item["range"]["end"])?;
    if (end_line, end_column) < (line, column) {
        return None;
    }
    Some(Diagnostic {
        line: line + 1,
        column: column + 1,
        end_line: end_line + 1,
        end_column: end_column + 1,
        severity: item["severity"]
            .as_u64()
            .filter(|n| (1..=4).contains(n))
            .unwrap_or(3) as u8,
        message: item["message"].as_str()?.to_owned(),
        source: item["source"].as_str().unwrap_or_default().to_owned(),
    })
}
#[cfg(test)]
fn diagnostics(items: &Value) -> Vec<Diagnostic> {
    let mut results: Vec<_> = items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(diagnostic)
        .collect();
    results.sort_by_key(|d| (d.line, d.column, d.severity));
    results
}

pub fn definitions(result: &Value) -> Vec<Location> {
    let mut seen = HashSet::new();
    let items = result
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(result));
    items
        .iter()
        .filter_map(|item| {
            let (uri, range) = if let Some(uri) = item["targetUri"].as_str() {
                (
                    uri,
                    item.get("targetSelectionRange")
                        .unwrap_or(&item["targetRange"]),
                )
            } else {
                (item["uri"].as_str()?, &item["range"])
            };
            let url = Url::parse(uri).ok()?;
            if url.scheme() != "file" {
                return None;
            }
            let path = url.to_file_path().ok()?;
            let (line, column) = point(&range["start"])?;
            let location = Location {
                path,
                line: line + 1,
                column: column + 1,
            };
            seen.insert(location.clone()).then_some(location)
        })
        .collect()
}

// A completion list typically repeats one range thousands of times. Index only
// the lines reached by its edits and decode each distinct position once.
pub(crate) struct Offsets<'a> {
    text: &'a str,
    lines: Vec<usize>,
    bytes: HashMap<Point, usize>,
}

impl<'a> Offsets<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            text,
            lines: vec![0],
            bytes: HashMap::new(),
        }
    }
    fn byte(&mut self, position: &Value) -> Option<usize> {
        let key @ (line, character) = point(position)?;
        if let Some(&byte) = self.bytes.get(&key) {
            return Some(byte);
        }
        while self.lines.len() <= line {
            let last = *self.lines.last()?;
            self.lines.push(last + self.text[last..].find('\n')? + 1);
        }
        let mut byte = self.lines[line];
        let mut left = character;
        for ch in self.text[byte..].chars() {
            if left == 0 || ch == '\n' {
                break;
            }
            left = left.checked_sub(ch.len_utf16())?;
            byte += ch.len_utf8();
        }
        if left != 0 {
            return None;
        }
        self.bytes.insert(key, byte);
        Some(byte)
    }

    pub(crate) fn range(&mut self, range: &Value) -> Option<Range<usize>> {
        let start = self.byte(&range["start"])?;
        let end = self.byte(&range["end"])?;
        (start <= end).then_some(start..end)
    }
}

fn kind(item: &Value) -> &'static str {
    const KINDS: [&str; 26] = [
        "",
        "Text",
        "Method",
        "Function",
        "Constructor",
        "Field",
        "Variable",
        "Class",
        "Interface",
        "Module",
        "Property",
        "Unit",
        "Value",
        "Enum",
        "Keyword",
        "Snippet",
        "Color",
        "File",
        "Reference",
        "Folder",
        "Enum Member",
        "Constant",
        "Struct",
        "Event",
        "Operator",
        "Type Parameter",
    ];
    KINDS
        .get(item["kind"].as_u64().unwrap_or(0) as usize)
        .copied()
        .unwrap_or("")
}

pub(crate) fn normalize(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_owned()
    }
}

fn edits(
    item: &Value,
    defaults: &Value,
    offsets: &mut Offsets<'_>,
    fallback: Range<usize>,
) -> Option<Vec<Edit>> {
    let head = fallback.end;
    let edit = &item["textEdit"];
    let range = if !edit.is_null() {
        Some(edit.get("range").unwrap_or(edit))
    } else {
        defaults.get("editRange")
    };
    let range = if let Some(range) = range {
        // Prefer the server's full replacement span when completing mid-word.
        let target = range
            .get("replace")
            .or_else(|| range.get("insert"))
            .unwrap_or(range);
        let span = offsets.range(target)?;
        if span.start > head || span.end < head || offsets.text[span.clone()].contains('\n') {
            return None;
        }
        span
    } else {
        fallback
    };
    let value = if edit.is_null() {
        item["textEditText"]
            .as_str()
            .or_else(|| item["insertText"].as_str())
            .or_else(|| item["label"].as_str())?
    } else {
        edit["newText"].as_str()?
    };
    let text = normalize(value);
    let kind = if item
        .get("insertTextFormat")
        .unwrap_or(&defaults["insertTextFormat"])
        .as_u64()
        == Some(2)
    {
        let mode = item
            .get("insertTextMode")
            .unwrap_or(&defaults["insertTextMode"]);
        EditKind::Snippet {
            adjust_indent: mode.as_u64() != Some(1),
        }
    } else {
        EditKind::Literal
    };
    let mut edits = vec![Edit { range, text, kind }];
    if let Some(extra) = item["additionalTextEdits"].as_array() {
        for edit in extra {
            edits.push(Edit {
                range: offsets.range(&edit["range"])?,
                text: normalize(edit["newText"].as_str()?),
                kind: EditKind::Additional,
            });
        }
    }
    edits.sort_by_key(|e| (e.range.start, e.range.end));
    if edits.windows(2).any(|pair| {
        let (a, b) = (&pair[0].range, &pair[1].range);
        a.end > b.start || a == b
    }) {
        return None;
    }
    Some(edits)
}

pub fn completions(result: &Value, doc: &Document, head: usize) -> Vec<Completion> {
    let Some(before) = doc.text.get(..head) else {
        return vec![];
    };
    let Some(items) = result.as_array().or_else(|| result["items"].as_array()) else {
        return vec![];
    };
    let defaults = &result["itemDefaults"];
    let start = before
        .trim_end_matches(|ch: char| ch.is_alphanumeric() || ch == '_')
        .len();
    let prefix = &before[start..];
    let folded = prefix.to_lowercase();
    let mut offsets = Offsets::new(&doc.text);
    let mut ranked: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let label = item["label"].as_str()?;
            if label.is_empty() {
                return None;
            }
            let filter = item["filterText"].as_str().unwrap_or(label);
            let exact_case = filter.starts_with(prefix);
            if !exact_case && !filter.to_lowercase().starts_with(&folded) {
                return None;
            }
            let edits = edits(item, defaults, &mut offsets, start..head)?;
            let detail = item["detail"]
                .as_str()
                .or_else(|| item["labelDetails"]["detail"].as_str())
                .or_else(|| item["labelDetails"]["description"].as_str())
                .unwrap_or_default();
            let completion = Completion {
                label: label.to_owned(),
                detail: detail.to_owned(),
                kind: kind(item).to_owned(),
                doc_id: doc.id,
                revision: doc.revision,
                head,
                edits,
            };
            let key = (
                item["preselect"].as_bool() != Some(true),
                !exact_case,
                item["sortText"].as_str().unwrap_or(label),
                label,
            );
            Some((key, completion))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    ranked.into_iter().map(|(_, item)| item).collect()
}

pub fn accept(item: &Completion, doc: &mut Document, ed: &mut Editor) -> Result<(), String> {
    if (item.doc_id, item.revision, item.head) != (doc.id, doc.revision, ed.head) {
        return Err("Completion is out of date".into());
    }
    let main = item
        .edits
        .iter()
        .find(|edit| !matches!(edit.kind, EditKind::Additional))
        .ok_or("Missing completion edit")?;
    if item
        .edits
        .iter()
        .any(|edit| doc.text.get(edit.range.clone()).is_none())
    {
        return Err("Invalid completion range".into());
    }
    if let EditKind::Snippet { adjust_indent } = main.kind {
        let extra = item
            .edits
            .iter()
            .filter(|edit| matches!(edit.kind, EditKind::Additional))
            .map(|edit| (edit.range.clone(), edit.text.as_str()));
        return ed.insert_snippet_edit(doc, main.range.clone(), &main.text, adjust_indent, extra);
    }
    // Merge all spans against the same snapshot. History receives one patch
    // and the caret follows the main edit, even when imports precede it.
    let start = item.edits[0].range.start;
    let mut end = start;
    let mut replacement = String::new();
    let mut selection = None;
    for edit in &item.edits {
        replacement.push_str(&doc.text[end..edit.range.start]);
        replacement.push_str(&edit.text);
        if matches!(edit.kind, EditKind::Literal) {
            let caret = start + replacement.len();
            selection = Some(caret..caret);
        }
        end = edit.range.end;
    }
    ed.replace_and_select(
        doc,
        start..end,
        replacement,
        selection.ok_or("Missing completion edit")?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use serde_json::json;

    fn fixture(raw: &str) -> (Editor, Document) {
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), raw.into());
        let doc = tabs.docs.pop().unwrap();
        let mut ed = Editor::default();
        ed.set_head(doc.text.len(), false);
        (ed, doc)
    }

    fn span(line: usize, start: usize, end: usize) -> Value {
        json!({"start":{"line":line, "character":start},"end":{"line":line,"character":end}})
    }

    #[test]
    fn action_context_orders_reversed_utf16_selection_and_preserves_diagnostic_data() {
        let (mut ed, doc) = fixture("a😀b\n文c");
        ed.set_head("a😀b\n文".len(), false);
        ed.set_head("a😀".len(), true);
        let items = json!([
            {"range":span(0,0,3),"message":"outside"},
            {"range":span(0,3,4),"message":"inside","code":"E1","data":{"fix":7}},
            {"range":span(1,1,2),"message":"outside"}
        ]);
        let (range, context) = action_context(&doc, &ed, Some(&items));
        assert_eq!(
            range,
            json!({"start":{"line":0,"character":3},"end":{"line":1,"character":1}})
        );
        assert_eq!(context, json!({"diagnostics":[items[1]],"triggerKind":1}));
    }

    #[test]
    fn nested_document_symbols_use_selection_ranges_in_utf16() {
        let (_, doc) = fixture("mod outer {\n    🦀 fn inner(){}\n}");
        let input = json!([{
            "name":"outer","kind":2,"range":span(0,0,11),"selectionRange":span(0,4,9),
            "children":[
                {"name":"inner","kind":12,"detail":"fn()","range":span(1,7,19),"selectionRange":span(1,10,15)},
                {"name":"invalid","kind":13,"selectionRange":span(1,5,6)}
            ]
        }]);
        let symbols = document_symbols(&input, &doc);
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].location.column, 5);
        assert_eq!(symbols[1].depth, 1);
        assert_eq!(symbols[1].container, "outer");
        assert_eq!(symbols[1].kind, "Function");
        assert_eq!(symbols[1].location.line, 2);
        assert_eq!(symbols[1].location.column, 11);
        assert!(symbols[1].search.contains("fn()"));
    }

    #[test]
    fn flat_symbols_are_local_deduplicated_and_sorted() {
        let (_, mut doc) = fixture("first\nsecond");
        let path = std::env::current_dir().unwrap().join("文 件.rs");
        doc.path = Some(path.clone());
        let uri = Url::from_file_path(&path).unwrap().to_string();
        let other = Url::from_file_path(path.with_file_name("else.rs"))
            .unwrap()
            .to_string();
        let first = json!({"name":"first","kind":23,"location":{"uri":uri,"range":span(0,0,5)}});
        let symbols = document_symbols(
            &json!([
                {"name":"second","kind":6,"containerName":"first","location":{"uri":uri,"range":span(1,0,6)}},
                first, first,
                {"name":"other","kind":2,"location":{"uri":other,"range":span(0,1,3)}},
                {"name":"invalid","kind":2,"location":{"uri":uri,"range":span(1,5,4)}}
            ]),
            &doc,
        );
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].kind, "Struct");
        assert_eq!(symbols[1].kind, "Method");
        assert_eq!(symbols[1].container, "first");
        assert_eq!(
            symbols[1].location,
            Location {
                path,
                line: 2,
                column: 1
            }
        );
    }

    #[test]
    fn diagnostics_preserve_utf16_and_exclusive_end() {
        let results = diagnostics(&json!([
            {"message":"warning", "range":span(7,2,3), "severity":2},
            {"message":"bad type", "range":span(0,3,6), "severity":1, "source":"test"},
            {"message":"invalid", "range":span(0,7,4)},
            {"message":"missing range"}
        ]));
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[0],
            Diagnostic {
                line: 1,
                column: 4,
                end_line: 1,
                end_column: 7,
                severity: 1,
                message: "bad type".into(),
                source: "test".into()
            }
        );
        assert_eq!(results[1].line, 8);
        assert_eq!(results[1].severity, 2);
    }

    #[test]
    fn locations_and_links_decode_paths_and_prefer_selection() {
        let path = std::env::current_dir()
            .unwrap()
            .join("src")
            .join("some #文字.rs");
        let uri = Url::from_file_path(&path).unwrap().to_string();
        let location = json!({"uri":uri, "range":span(0,3,4)});
        let first = Location {
            path: path.clone(),
            line: 1,
            column: 4,
        };
        assert_eq!(definitions(&location), vec![first.clone()]);
        assert_eq!(
            definitions(&json!([
                location, location, {"uri":"https://example.com", "range":span(0,0,0)},
                {"targetUri":uri, "targetRange":span(1,0,10), "targetSelectionRange":span(1,4,5)}
            ])),
            vec![
                first,
                Location {
                    path,
                    line: 2,
                    column: 5
                }
            ]
        );
        assert!(definitions(&Value::Null).is_empty());
    }

    #[test]
    fn plain_items_filter_rank_and_fall_back_to_label() {
        let (mut ed, mut doc) = fixture("mod::pr");
        let items = completions(
            &json!([
                {"label":"property","sortText":"2"},
                {"label":"println!","sortText":"1","insertText":"println!()","kind":3},
                {"label":"run", "filterText":"process","preselect":true},
                {"label":"Print"},
                {"label":"unrelated"}
            ]),
            &doc,
            ed.head,
        );
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["run", "println!", "property", "Print"]);
        assert_eq!(items[1].kind, "Function");
        accept(&items[1], &mut doc, &mut ed).unwrap();
        assert_eq!(doc.text, "mod::println!()");
        ed.undo(&mut doc);
        let items = completions(&json!([{"label":"print"}]), &doc, ed.head);
        accept(&items[0], &mut doc, &mut ed).unwrap();
        assert_eq!(doc.text, "mod::print");
    }

    #[test]
    fn additional_edits_and_main_edit_undo_and_redo_together() {
        let (mut ed, mut doc) = fixture("fn f() {\r\n    🦀.deX\r\n}");
        ed.jump(&doc, 2, 10, false);
        let original = ed.head;
        let items = completions(
            &json!({"items":[{
                "label":"debug", "insertText":"ignored",
                "textEdit":{"insert":span(1,7,9),"replace":span(1,7,10),"newText":"debug()"},
                "additionalTextEdits":[
                    {"range":span(2,1,1),"newText":" // end"},
                    {"range":span(0,0,0),"newText":"use foo;\r\n"}
                ]
            }]}),
            &doc,
            ed.head,
        );
        assert_eq!(items.len(), 1);
        accept(&items[0], &mut doc, &mut ed).unwrap();
        assert_eq!(
            doc.disk_text(),
            "use foo;\r\nfn f() {\r\n    🦀.debug()\r\n} // end"
        );
        assert_eq!(ed.cursor(&doc), (3, 15));
        assert_eq!(doc.revision, 1);
        ed.undo(&mut doc);
        assert!(!doc.dirty());
        assert_eq!(ed.head, original);
        assert!(accept(&items[0], &mut doc, &mut ed).is_err());
        ed.redo(&mut doc);
        assert_eq!(ed.cursor(&doc), (3, 15));
    }

    #[test]
    fn simple_snippet_with_list_defaults_selects_first_placeholder() {
        let (mut ed, mut doc) = fixture("x.fo");
        let items = completions(
            &json!({
                "itemDefaults":{"editRange":span(0,2,4),"insertTextFormat":2},
                "items":[{"label":"foo","textEditText":"foo(${1:arg}, ${2|a,b|})$0"}]
            }),
            &doc,
            ed.head,
        );
        accept(&items[0], &mut doc, &mut ed).unwrap();
        assert_eq!(doc.text, "x.foo(arg, a)");
        assert_eq!(ed.selected(&doc), "arg");
        ed.undo(&mut doc);
        assert_eq!(doc.text, "x.fo");
    }

    #[test]
    fn snippet_imports_shift_all_stops_and_literal_additions_undo_together() {
        let (mut ed, mut doc) = fixture("  🦀.fo\r\nend");
        ed.jump(&doc, 1, 8, false);
        let at = ed.head;
        let items = completions(
            &json!({
                "itemDefaults":{"insertTextFormat":2,"insertTextMode":2,"editRange":span(0,5,7)},
                "items":[{"label":"foo","textEditText":"foo(${1:val}, $1)\n${2|yes,no|}$0",
                    "additionalTextEdits":[{"range":span(0,0,0),"newText":"use 🦀;\r\n"},
                        {"range":span(1,3,3),"newText":" // $1"}]}]
            }),
            &doc,
            at,
        );
        accept(&items[0], &mut doc, &mut ed).unwrap();
        assert_eq!(
            doc.disk_text(),
            "use 🦀;\r\n  🦀.foo(val, val)\r\n  yes\r\nend // $1"
        );
        assert_eq!(ed.selected(&doc), "val");
        assert_eq!(doc.revision, 1);
        ed.type_text(&mut doc, "项");
        assert!(doc.text.contains("foo(项, 项)"));
        assert!(ed.snippet_step(&doc, false));
        assert_eq!(ed.selected(&doc), "yes");
        assert!(ed.snippet_cycle(&mut doc, false));
        assert_eq!(ed.selected(&doc), "no");
        assert!(ed.snippet_step(&doc, false));
        assert_eq!(&doc.text[ed.head..], "\nend // $1");
        for _ in 0..3 {
            ed.undo(&mut doc);
        }
        assert!(!doc.dirty());
        assert_eq!(ed.head, at);
        assert!(accept(&items[0], &mut doc, &mut ed).is_err());
        ed.redo(&mut doc);
        assert_eq!(ed.selected(&doc), "val");
    }

    #[test]
    fn malformed_snippet_is_atomic_and_as_is_indentation_is_respected() {
        let (mut ed, mut doc) = fixture("  f");
        let items = completions(
            &json!([
                {"label":"foo","insertTextFormat":2,"insertText":"${1:bad",
                    "additionalTextEdits":[{"range":span(0,0,0),"newText":"extra\n"}]},
                {"label":"fun","insertTextFormat":2,"insertTextMode":1,"insertText":"fun\n${1:body}"}
            ]),
            &doc,
            ed.head,
        );
        assert!(accept(&items[0], &mut doc, &mut ed).is_err());
        assert!(!doc.dirty());
        accept(&items[1], &mut doc, &mut ed).unwrap();
        assert_eq!(doc.text, "  fun\nbody");
        assert_eq!(ed.selected(&doc), "body");
    }

    #[test]
    fn invalid_or_overlapping_edits_are_never_applied() {
        let (mut ed, mut doc) = fixture("🐈.abc");
        let items = completions(
            &json!([
                {"label":"abcd","textEdit":{"range":span(0,1,6),"newText":"bad"}},
                {"label":"abcd","textEdit":{"range":span(0,3,8),"newText":"bad"}},
                {"label":"abcd","textEdit":{"range":span(0,3,6),"newText":"bad"},
                 "additionalTextEdits":[{"range":span(0,4,5),"newText":"bad"}]},
                {"label":"abcd","textEdit":{"range":span(0,3,6),"newText":"good"}}
            ]),
            &doc,
            ed.head,
        );
        assert_eq!(items.len(), 1);
        ed.set_head(0, false);
        assert!(accept(&items[0], &mut doc, &mut ed).is_err());
        assert!(!doc.dirty());
    }
}
