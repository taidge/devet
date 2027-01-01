use super::{MAX_METADATA, Manifest, error, paths};
use semver::Version;
use serde_json::Value;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

/// The store checks the managed root before calling this. Never follow a
/// substituted manifest or translation symlink when listing installed entries.
pub(crate) fn manifest(root: &Path) -> Result<Manifest, String> {
    let read = |name: &str| -> Result<Option<String>, String> {
        let path = root.join(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(error(e)),
        };
        if paths::linked(&meta) || !meta.is_file() || meta.len() > MAX_METADATA {
            return Err(format!("Invalid or oversized {name}"));
        }
        let mut source = String::new();
        File::open(path)
            .map_err(error)?
            .take(MAX_METADATA + 1)
            .read_to_string(&mut source)
            .map_err(error)?;
        if source.len() as u64 > MAX_METADATA {
            return Err(format!("Oversized {name}"));
        }
        Ok(Some(source))
    };
    let package = read("package.json")?.ok_or("Missing package.json")?;
    parse(&package, read("package.nls.json")?.as_deref())
}

fn identifier<'a>(package: &'a Value, key: &str) -> Result<&'a str, String> {
    package[key]
        .as_str()
        .filter(|s| {
            s.len() <= 128
                && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
        .ok_or_else(|| format!("Invalid extension {key}"))
}

fn localized<'a>(value: &'a Value, messages: &'a Value) -> Option<&'a str> {
    let raw = value.as_str()?;
    let message = raw
        .strip_prefix('%')
        .and_then(|s| s.strip_suffix('%'))
        .and_then(|k| messages.get(k))
        .and_then(|v| v.as_str().or_else(|| v["message"].as_str()));
    Some(message.unwrap_or(raw))
}

fn unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn label(text: &str, limit: usize) -> String {
    let mut result = String::new();
    for c in text.trim().chars() {
        let c = if unsafe_char(c) { ' ' } else { c };
        if result.len() + c.len_utf8() > limit {
            break;
        }
        result.push(c);
    }
    result.truncate(result.trim_end().len());
    result
}

pub(super) fn parse(source: &str, nls: Option<&str>) -> Result<Manifest, String> {
    let package = devet_config::jsonc(source).map_err(|e| format!("Invalid package.json: {e}"))?;
    let messages = nls
        .map(devet_config::jsonc)
        .transpose()
        .map_err(|e| format!("Invalid package.nls.json: {e}"))?
        .unwrap_or_default();
    if nls.is_some() && !messages.is_object() {
        return Err("Expected a package.nls.json object".into());
    }
    let publisher = identifier(&package, "publisher")?;
    let name = identifier(&package, "name")?;
    let version = package["version"]
        .as_str()
        .filter(|s| s.len() <= 128 && Version::parse(s).is_ok())
        .ok_or("Expected a SemVer extension version")?;
    let display = label(
        localized(&package["displayName"], &messages).unwrap_or(name),
        512,
    );
    let description = label(
        localized(&package["description"], &messages).unwrap_or(""),
        8192,
    );
    let resource = |path: &str| -> Result<(), String> {
        if path.is_empty()
            || path.len() > 2048
            || path.starts_with(['/', '\\'])
            || path.contains(':')
            || path.contains(unsafe_char)
            || path.split(['/', '\\']).any(|part| part == "..")
        {
            return Err("Theme paths must be relative to the extension".into());
        }
        Ok(())
    };
    let contributions = |key: &str| -> Result<Vec<String>, String> {
        let mut themes = Vec::new();
        let mut ids = HashSet::new();
        let Some(items) = package["contributes"].get(key) else {
            return Ok(themes);
        };
        let items = items
            .as_array()
            .filter(|t| t.len() <= 256)
            .ok_or_else(|| format!("Expected an array of at most 256 contributed {key}"))?;
        for item in items {
            if ["id", "label"]
                .iter()
                .any(|key| item.get(*key).is_some_and(|v| !v.is_string()))
            {
                return Err("Theme identifiers and labels must be strings".into());
            }
            let field = |key: &str| localized(&item[key], &messages);
            let path = field("path")
                .filter(|p| !p.is_empty() && p.len() <= 2048)
                .ok_or("Missing or invalid theme path")?;
            resource(path)?;
            if key == "iconThemes"
                && field("id").is_none_or(|id| id.trim().eq_ignore_ascii_case("devet-default"))
            {
                return Err("Missing or reserved file icon theme id".into());
            }
            if key == "productIconThemes"
                && field("id").is_none_or(|id| id.trim().eq_ignore_ascii_case("Default"))
            {
                return Err("Missing or reserved product icon theme id".into());
            }
            let fallback = path
                .rsplit(['/', '\\'])
                .find(|s| !s.is_empty() && *s != ".")
                .ok_or("Missing theme file name")?;
            let text = field("label").unwrap_or(fallback).trim();
            let id = field("id").unwrap_or(text).trim();
            if [text, id]
                .iter()
                .any(|s| s.is_empty() || s.len() > 512 || s.contains(unsafe_char))
                || !ids.insert(id.to_lowercase())
            {
                return Err("Invalid or duplicate theme identifier".into());
            }
            themes.push(id.to_owned());
        }
        Ok(themes)
    };
    let themes = contributions("themes")?;
    let icon_themes = contributions("iconThemes")?;
    let product_icon_themes = contributions("productIconThemes")?;
    if let Some(items) = package["contributes"].get("icons") {
        let items = items
            .as_object()
            .filter(|v| v.len() <= 16_384)
            .ok_or("Expected up to 16384 contributed icons")?;
        // Even ignored defaults (e.g. a built-in icon) must not declare a
        // font outside the package. No path is inferred from a string alias.
        for item in items.values() {
            if let Some(path) = item["default"].get("fontPath") {
                let raw = localized(path, &messages).ok_or("Missing product icon font path")?;
                if raw.contains('\\') {
                    return Err("Product icon font paths must use forward slashes".into());
                }
                resource(raw)?;
            }
        }
    }
    for language in package["contributes"]["languages"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if language["icon"].is_object() {
            for variant in ["dark", "light"] {
                resource(
                    localized(&language["icon"][variant], &messages)
                        .ok_or("Missing language icon path")?,
                )?;
            }
        }
    }
    let has_code = ["main", "browser"].iter().any(|key| {
        let value = &package[*key];
        !value.is_null() && value.as_str().is_none_or(|s| !s.trim().is_empty())
    });
    Ok(Manifest {
        id: format!("{publisher}.{name}").to_ascii_lowercase(),
        version: version.to_owned(),
        display_name: if display.is_empty() {
            name.to_owned()
        } else {
            display
        },
        description,
        themes,
        icon_themes,
        product_icon_themes,
        has_code,
    })
}
