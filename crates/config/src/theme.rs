//! Workbench and editor theme rules. Color components are straight RGBA.
use serde_json::{Map, Value};
use std::{collections::BTreeMap, sync::Arc};
pub mod extensions;
mod palette;
mod panels;
mod scopes;
pub mod semantic;
#[cfg(test)]
mod tests;
mod tools;
mod workbench;
pub use palette::Preset;
pub type Rgba = [u8; 4];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Ink {
    pub fg: Option<Rgba>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Theme {
    pub semantic: semantic::Rules,
    id: Option<Arc<str>>,
    preset: Preset,
    inherited: scopes::Rules,
    colors: Arc<BTreeMap<String, Rgba>>,
    lexical: scopes::Rules,
    semantic_disabled: bool,
}

/// Only the four hexadecimal forms supported by color customizations.
pub fn color(text: &str) -> Option<Rgba> {
    fn hex(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let digits = text.trim().strip_prefix('#')?.as_bytes();
    let mut rgba = [255; 4];
    match digits.len() {
        3 | 4 => {
            for (v, &c) in rgba.iter_mut().zip(digits) {
                *v = hex(c)? * 17;
            }
        }
        6 | 8 => {
            for (v, pair) in rgba.iter_mut().zip(digits.chunks_exact(2)) {
                *v = hex(pair[0])? * 16 + hex(pair[1])?;
            }
        }
        _ => return None,
    }
    Some(rgba)
}

// Match successive literal pieces without recursive backtracking. A leading
// or trailing '*' relaxes only the corresponding end of the selector.
fn wildcard(pattern: &str, value: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == value;
    };
    let Some(mut value) = value.strip_prefix(first) else {
        return false;
    };
    let mut pieces = rest.split('*');
    let tail = pieces.next_back().unwrap_or("");
    for piece in pieces.filter(|p| !p.is_empty()) {
        let Some((_, after)) = value.split_once(piece) else {
            return false;
        };
        value = after;
    }
    value.ends_with(tail)
}

// A theme ID accepts a wildcard at either edge. Unlike a TextMate
// selector, an interior '*' is literal and the settings ID is case-sensitive.
fn theme_pattern(pattern: &str, name: &str) -> bool {
    if let Some(tail) = pattern.strip_prefix('*') {
        match tail.strip_suffix('*') {
            Some(part) => name.contains(part),
            None => name.ends_with(tail),
        }
    } else {
        pattern
            .strip_suffix('*')
            .is_some_and(|prefix| name.starts_with(prefix))
    }
}

// Each matching object contributes once, even for [a][b] where both match.
// Preserve source order within the wildcard and exact-name layers.
fn sections<'a>(value: Option<&'a Value>, name: &str, canonical: &str) -> Vec<&'a Value> {
    let mut result = Vec::new();
    let mut exact = Vec::new();
    if let Some(root) = value
        && let Some(map) = root.as_object()
    {
        result.push(root);
        for (key, section) in map {
            let Some(ids) = key.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
                continue;
            };
            if !section.is_object() {
                continue;
            }
            let mut matched = false;
            let mut precise = false;
            for id in ids.split("][").map(str::trim).filter(|s| !s.is_empty()) {
                if id == name || id == canonical {
                    precise = true;
                    break;
                }
                matched |= theme_pattern(id, name) || theme_pattern(id, canonical);
            }
            if precise {
                exact.push(section);
            } else if matched {
                result.push(section);
            }
        }
    }
    result.extend(exact);
    result
}

/// Shared selector precedence for the editor, workbench and terminal.
/// "Devet" was the original terminal name for the default dark scheme.
pub fn color_overrides(map: &Map<String, Value>) -> BTreeMap<&str, Rgba> {
    let name = configured_name(map).unwrap_or("Devet");
    custom_colors(map, name, Preset::read(name).name())
}
fn custom_colors<'a>(
    map: &'a Map<String, Value>,
    name: &str,
    canonical: &str,
) -> BTreeMap<&'a str, Rgba> {
    let mut colors = BTreeMap::new();
    for section in sections(map.get("workbench.colorCustomizations"), name, canonical) {
        for (key, value) in section.as_object().into_iter().flatten() {
            let Some(text) = value.as_str() else { continue };
            if text == "default" {
                colors.remove(key.as_str());
            } else if let Some(rgba) = color(text) {
                colors.insert(key.as_str(), rgba);
            }
        }
    }
    colors
}

pub fn configured_name(map: &Map<String, Value>) -> Option<&str> {
    map.get("workbench.colorTheme")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

impl Theme {
    pub fn read(map: &Map<String, Value>) -> Self {
        Self::compose(map, None, None)
    }

    /// Apply a workspace overlay to a compiled, immutable extension theme.
    /// Keep file rules separate so a workspace "default" exposes the file.
    pub fn compose(
        map: &Map<String, Value>,
        catalog: Option<&extensions::Catalog>,
        source: Option<&extensions::Source>,
    ) -> Self {
        let name = configured_name(map).unwrap_or("Devet Dark");
        let preset = source.map_or_else(|| Preset::read(name), |s| s.preset);
        let canonical = source.map_or_else(|| preset.name(), |s| s.id.as_ref());
        let read = |key: &str| sections(map.get(key), name, canonical);
        let mut colors = source.map_or_else(BTreeMap::new, |s| s.colors.clone());
        let custom = if source.is_some() {
            custom_colors(map, name, canonical)
        } else {
            color_overrides(map)
        };
        colors.extend(custom.into_iter().map(|(k, v)| (k.to_owned(), v)));
        let lexical = read("editor.tokenColorCustomizations");
        let semantic = read("editor.semanticTokenColorCustomizations");
        let enabled = semantic
            .iter()
            .rev()
            .find_map(|v| v["enabled"].as_bool())
            .or_else(|| {
                lexical
                    .iter()
                    .rev()
                    .find_map(|v| v["semanticHighlighting"].as_bool())
            })
            .unwrap_or_else(|| source.is_none_or(|s| s.highlighting));
        let mut rules = source.map(|s| s.semantic.clone()).unwrap_or_default();
        rules.append(&semantic);
        let mut theme = Self {
            id: source.map(|s| s.id.clone()),
            semantic: rules,
            preset,
            colors: Arc::new(colors),
            inherited: source.map(|s| s.lexical.clone()).unwrap_or_default(),
            lexical: scopes::Rules::read(&lexical),
            semantic_disabled: !enabled,
        };
        if let Some(catalog) = catalog {
            theme.apply_defaults(catalog);
        }
        theme
    }

    pub fn name(&self) -> &str {
        self.id.as_deref().unwrap_or(self.preset.name())
    }
    pub fn preset(&self) -> Preset {
        self.preset
    }
    pub fn is_external(&self) -> bool {
        self.id.is_some()
    }
    /// File colors, registry contributions and workspace overrides, without
    /// the editor's fallback palette. Terminal cells have their own defaults.
    pub fn colors(&self) -> impl Iterator<Item = (&str, Rgba)> {
        self.colors.iter().map(|(k, c)| (k.as_str(), *c))
    }

    pub fn token(&self, language: &str, class: &str) -> Ink {
        let fg = if class == "tok-plain" || self.is_external() {
            self.ui("editor.foreground")
        } else {
            self.preset.token(class)
        };
        let base = self.inherited.resolve(
            language,
            class,
            Ink {
                fg,
                ..Ink::default()
            },
        );
        self.lexical.resolve(language, class, base)
    }

    pub fn ui(&self, key: &str) -> Option<Rgba> {
        if key == "editorHoverWidget.highlightForeground" {
            return self
                .colors
                .get(key)
                .copied()
                .or_else(|| self.ui("list.highlightForeground"));
        }
        self.colors
            .get(key)
            .copied()
            .or_else(|| self.preset.ui(key))
            .or_else(|| workbench::lookup(self.preset, key))
            .or_else(|| tools::lookup(self.preset, key))
            .or_else(|| panels::lookup(self.preset, key))
    }

    pub fn semantic_enabled(&self) -> bool {
        !self.semantic_disabled
    }
}
