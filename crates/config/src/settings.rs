//! Shared limits for synchronous workspace settings reads.
use serde_json::Value;
use std::io::Read;
use std::path::Path;

pub(crate) const MAX_BYTES: usize = 1024 * 1024;

pub(crate) fn load_settings<T: Default>(
    root: &Path,
    parse: fn(&str) -> Result<T, String>,
) -> Result<T, String> {
    parse_file(&root.join(".vscode").join("settings.json"), parse)
}

fn parse_file<T: Default>(path: &Path, parse: fn(&str) -> Result<T, String>) -> Result<T, String> {
    // Skip special files (in particular a FIFO) before a synchronous read
    // on the workbench thread. Still cap the read if the file grows.
    match std::fs::metadata(path) {
        Ok(info) if !info.is_file() => {
            return Err(format!("{} must be a file", path.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut input = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut input)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if input.len() > MAX_BYTES {
        return Err(format!("{} exceeds 1 MiB", path.display()));
    }
    let text = std::str::from_utf8(&input).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(text).map_err(|e| format!("{}: {e}", path.display()))
}

/// A missing settings file has no overrides. Each feature interprets its
/// own keys without failing on unrelated or unknown settings.
pub fn load(root: &Path) -> Result<serde_json::Map<String, Value>, String> {
    load_file(&root.join(".vscode").join("settings.json"))
}

/// Read exactly one settings file, without mixing workspace and user scopes.
pub fn load_file(path: &Path) -> Result<serde_json::Map<String, Value>, String> {
    parse_file(path, |text| match crate::jsonc(text)? {
        Value::Object(settings) => Ok(settings),
        _ => Err("Expected a settings object".into()),
    })
}

/// Change one top-level setting without reformatting the user's JSONC.
/// Work on a validated, comment-masked copy and splice only the value token
/// in the original. A nested key with the same spelling is a separate setting.
pub fn edit(source: &str, key: &str, value: Value) -> Result<String, String> {
    if source.len() > MAX_BYTES {
        return Err("Settings exceed 1 MiB".into());
    }
    let bytes = crate::jsonc_bytes(source)?;
    let bom = source.len() - bytes.len();
    let mut expected = serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes)
        .map_err(|e| e.to_string())?;
    let skip = |start: usize| {
        (start..bytes.len())
            .find(|&i| !bytes[i].is_ascii_whitespace())
            .unwrap_or(bytes.len())
    };
    let token = |index: usize| -> Result<(Value, usize), String> {
        let mut stream = serde_json::Deserializer::from_slice(&bytes[index..]).into_iter::<Value>();
        let parsed = stream
            .next()
            .ok_or("Expected a JSON value")?
            .map_err(|e| e.to_string())?;
        Ok((parsed, index + stream.byte_offset()))
    };
    let open = skip(0);
    let first = skip(open + 1);
    let mut pos = first;
    let mut range = None;
    while bytes.get(pos) == Some(&b'"') {
        let (name, end) = token(pos)?;
        let start = skip(skip(end) + 1);
        let (_, end) = token(start)?;
        if name.as_str() == Some(key) && range.replace(bom + start..bom + end).is_some() {
            return Err(format!("Duplicate workspace setting: {key}"));
        }
        pos = skip(end);
        if bytes.get(pos) != Some(&b',') {
            break;
        }
        pos = skip(pos + 1);
    }

    let mut result = source.to_owned();
    if let Some(range) = range {
        result.replace_range(range, &value.to_string());
    } else {
        let key_text = Value::String(key.to_owned());
        let prefix = &source[bom + open + 1..bom + first];
        let eol = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let indent = prefix
            .rsplit_once('\n')
            .map(|(_, tail)| tail)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b == b' ' || b == b'\t'))
            .unwrap_or("    ");
        let comma = if expected.is_empty() { "" } else { "," };
        let after = if prefix.starts_with(['\n', '\r']) {
            ""
        } else {
            eol
        };
        result.insert_str(
            bom + open + 1,
            &format!("{eol}{indent}{key_text}: {value}{comma}{after}"),
        );
    }
    if result.len() > MAX_BYTES {
        return Err("Settings would exceed 1 MiB".into());
    }
    expected.insert(key.to_owned(), value);
    if crate::jsonc(&result)? != Value::Object(expected) {
        return Err("Unable to preserve unrelated settings".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn setting_edit_preserves_comments_escaped_keys_bom_and_trailing_comma() {
        let source = concat!(
            "\u{feff}{\r\n",
            "\t// \"flag\":true,\r\n",
            "\t\"other\": [ {\"flag\": 2}, \"}\\\"//\", ],\r\n",
            "\t\"fl\\u0061g\" : /* ok */ \"old\", // 尾注\r\n}\r\n"
        );
        assert_eq!(
            edit(source, "flag", json!("both")).unwrap(),
            source.replace("\"old\"", "\"both\"")
        );
        let inserted = edit(source, "enabled", json!(false)).unwrap();
        assert_eq!(
            inserted.replacen("\r\n\t\"enabled\": false,", "", 1),
            source
        );
        assert_eq!(
            edit(&inserted, "enabled", json!(true)).unwrap(),
            inserted.replace("false", "true")
        );
    }

    #[test]
    fn setting_edit_accepts_empty_objects_and_rejects_ambiguous_or_invalid_input() {
        for text in ["{}", "{ // comments\n}", "{/*note*/}", "{ \"a\":3,}"] {
            assert_eq!(
                crate::jsonc(&edit(text, "x", json!("never")).unwrap()).unwrap()["x"],
                "never"
            );
        }
        for text in ["", "[]", "{", r#"{"x":1,"x":2}"#, r#"{"x":false /*"#] {
            assert!(edit(text, "x", json!("never")).is_err());
        }
        assert!(edit("{}", "x", json!("x".repeat(MAX_BYTES))).is_err());
    }
}
