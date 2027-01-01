//! Decode plist data only. The Apple public identifier is inert metadata.
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Map, Value};
use std::borrow::Cow;

pub(super) fn settings(source: &str) -> Result<Vec<Value>, String> {
    let source = without_doctype(source.trim_start_matches('\u{feff}'))?;
    let xml = Document::parse_with_options(
        &source,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 200_000,
            ..ParsingOptions::default()
        },
    )
    .map_err(|e| format!("Invalid TextMate plist: {e}"))?;
    let plist = xml.root_element();
    let mut items = plist.children().filter(Node::is_element);
    let root = items.next().ok_or("Empty TextMate plist")?;
    if !plist.has_tag_name("plist") || !root.has_tag_name("dict") || items.next().is_some() {
        return Err("Expected a single TextMate plist dictionary".into());
    }
    let mut theme = value(root, 0)?;
    match theme.get_mut("settings").map(Value::take) {
        Some(Value::Array(settings)) => Ok(settings),
        _ => Err("Expected a TextMate plist settings array".into()),
    }
}

// Real .tmTheme files often include Apple's public DOCTYPE. Remove only this
// declaration, leaving the parser's DTD support disabled for all documents.
fn without_doctype(source: &str) -> Result<Cow<'_, str>, String> {
    let Some((before, tail)) = source.split_once("<!DOCTYPE") else {
        return Ok(Cow::Borrowed(source));
    };
    let (decl, after) = tail.split_once('>').ok_or("Unclosed plist DOCTYPE")?;
    if decl.len() > 1024 || before.contains("<plist") || after.contains("<!DOCTYPE") {
        return Err("Invalid plist DOCTYPE".into());
    }
    let normalized = decl
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('\'', "\"");
    if normalized != "plist" {
        let Some((public, url)) = normalized
            .strip_prefix("plist PUBLIC \"")
            .and_then(|s| s.strip_suffix('"'))
            .and_then(|s| s.split_once("\" \""))
        else {
            return Err("Unsupported plist DOCTYPE".into());
        };
        if !matches!(
            public,
            "-//Apple//DTD PLIST 1.0//EN" | "-//Apple Computer//DTD PLIST 1.0//EN"
        ) || !matches!(
            url,
            "http://www.apple.com/DTDs/PropertyList-1.0.dtd"
                | "https://www.apple.com/DTDs/PropertyList-1.0.dtd"
        ) {
            return Err("Unsupported plist DOCTYPE".into());
        }
    }
    Ok(Cow::Owned([before, after].concat()))
}

fn text(node: Node<'_, '_>) -> Result<String, String> {
    if node.children().any(|child| child.is_element()) {
        return Err("Unexpected element in plist text".into());
    }
    Ok(node
        .children()
        .filter(Node::is_text)
        .filter_map(|child| child.text())
        .collect())
}

fn value(node: Node<'_, '_>, depth: usize) -> Result<Value, String> {
    if depth >= 32 {
        return Err("TextMate plist is nested too deeply".into());
    }
    let mut children = node.children().filter(Node::is_element);
    Ok(match node.tag_name().name() {
        "dict" => {
            let mut map = Map::new();
            while let Some(key) = children.next() {
                if !key.has_tag_name("key") {
                    return Err("Expected a plist key".into());
                }
                let key = text(key)?;
                let child = children.next().ok_or("Missing plist value")?;
                map.insert(key, value(child, depth + 1)?);
            }
            Value::Object(map)
        }
        "array" => Value::Array(
            children
                .map(|n| value(n, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        "string" | "data" | "date" => Value::String(text(node)?),
        "integer" => Value::from(
            text(node)?
                .trim()
                .parse::<i64>()
                .map_err(|_| "Invalid plist integer")?,
        ),
        "real" => {
            let number = text(node)?
                .trim()
                .parse::<f64>()
                .map_err(|_| "Invalid plist real")?;
            Value::Number(serde_json::Number::from_f64(number).ok_or("Invalid plist real")?)
        }
        "true" | "false" if children.next().is_none() => Value::Bool(node.has_tag_name("true")),
        _ => return Err("Unexpected TextMate plist element".into()),
    })
}
