use super::{Document, Entry, Rgba, color};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) mod paths;
mod plist;
#[cfg(test)]
mod tests;

// The byte and rule budgets include repeated imports. Loading is all-or-nothing.
const MAX_DEPTH: usize = 16;
const MAX_FILES: usize = 64;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const TOTAL_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RULES: usize = 65_536;

#[derive(Default)]
struct Loader {
    root: PathBuf,
    document: Document,
    active: Vec<PathBuf>,
    reads: usize,
    bytes: u64,
    rules: usize,
}

impl Entry {
    /// Read only local theme data. Recheck the paths even for previously catalogued entries.
    pub fn load(&self) -> Result<Document, String> {
        let root = paths::root(&self.root)?;
        let relative = self
            .path
            .strip_prefix(&self.root)
            .or_else(|_| self.path.strip_prefix(&root))
            .map_err(|_| "Theme path is outside its extension")?;
        let path = paths::resolve(&root, &root, relative)?;
        let mut loader = Loader {
            root,
            ..Loader::default()
        };
        loader.load(path, false)?;
        Ok(loader.document)
    }
}

impl Loader {
    fn load(&mut self, path: PathBuf, syntax_only: bool) -> Result<(), String> {
        if self.active.contains(&path) {
            return Err(format!("Circular theme reference to {}", path.display()));
        }
        if self.active.len() >= MAX_DEPTH || self.reads >= MAX_FILES {
            return Err("Too many theme imports".into());
        }
        self.reads += 1;
        if !self.document.files.contains(&path) {
            self.document.files.push(path.clone());
        }
        self.active.push(path.clone());
        let result = self.read(&path, syntax_only);
        self.active.pop();
        result.map_err(|e| format!("{}: {e}", path.display()))
    }

    fn charge(&mut self, count: usize) -> Result<(), String> {
        if count > MAX_RULES - self.rules {
            return Err("Too many theme rules".into());
        }
        self.rules += count;
        Ok(())
    }

    fn read(&mut self, path: &Path, syntax_only: bool) -> Result<(), String> {
        let file = fs::File::open(path).map_err(|e| e.to_string())?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        let limit = MAX_BYTES.min(TOTAL_BYTES - self.bytes);
        if !metadata.is_file() || metadata.len() > limit {
            return Err("Theme input is not a regular file within the size limit".into());
        }
        let mut text = String::new();
        file.take(limit + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() as u64 > limit {
            return Err("Theme size limit exceeded".into());
        }
        self.bytes += text.len() as u64;
        let json = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("jsonc")
            });
        // A tokenColors path always points to a TextMate theme, never to another
        // workbench theme that could overwrite the including file's semantic rules.
        if syntax_only || !json {
            return self.settings(plist::settings(&text)?);
        }
        let Value::Object(mut theme) = crate::jsonc(&text)? else {
            return Err("Expected a JSON theme object".into());
        };
        let base = path.parent().ok_or("Missing theme directory")?;
        match theme.remove("include") {
            Some(Value::String(name)) => {
                self.load(paths::import(&self.root, base, &name)?, false)?
            }
            None | Some(Value::Null) => {}
            _ => return Err("Expected a relative include path".into()),
        }
        match theme.remove("settings") {
            Some(Value::Array(rules)) => return self.settings(rules),
            None | Some(Value::Null) => {}
            _ => return Err("Expected a TextMate settings array".into()),
        }
        if let Some(flag) = theme.get("semanticHighlighting").and_then(Value::as_bool) {
            self.document.highlighting = Some(flag || self.document.highlighting == Some(true));
        }
        if let Some(Value::Object(entries)) = theme.remove("semanticTokenColors") {
            self.charge(entries.len())?;
            self.document.semantic.push(Value::Object(entries));
        }
        if let Some(Value::Object(entries)) = theme.remove("colors") {
            self.charge(entries.len())?;
            for (key, value) in entries {
                if let Some(rgba) = value.as_str().and_then(color) {
                    self.document.colors.insert(key, rgba);
                }
            }
        }
        match theme.remove("tokenColors") {
            Some(Value::Array(rules)) => {
                self.charge(rules.len())?;
                self.document.tokens.extend(rules);
            }
            Some(Value::String(name)) => {
                self.load(paths::import(&self.root, base, &name)?, true)?
            }
            None | Some(Value::Null) => {}
            _ => return Err("Expected tokenColors to be an array or a TextMate theme path".into()),
        }
        Ok(())
    }

    fn settings(&mut self, rules: Vec<Value>) -> Result<(), String> {
        self.charge(rules.len())?;
        for mut rule in rules {
            let scoped =
                rule["scope"].is_array() || rule["scope"].as_str().is_some_and(|s| !s.is_empty());
            if !scoped && let Some(object) = rule.as_object_mut() {
                let settings = object.entry("settings").or_insert(Value::Null);
                if settings.is_null() {
                    *settings = Value::Object(Default::default());
                }
                if let Some(map) = settings.as_object_mut() {
                    for (name, value) in map.iter() {
                        if let Some(rgba) = value.as_str().and_then(color) {
                            legacy_color(&mut self.document.colors, name, rgba);
                        }
                    }
                    map.retain(|key, _| {
                        matches!(key.as_str(), "foreground" | "background" | "fontStyle")
                    });
                }
            }
            self.document.tokens.push(rule);
        }
        Ok(())
    }
}

fn legacy_color(colors: &mut BTreeMap<String, Rgba>, name: &str, rgba: Rgba) {
    let key = match name {
        "background" => "editor.background",
        "foreground" => "editor.foreground",
        "selection" => "editor.selectionBackground",
        "inactiveSelection" => "editor.inactiveSelectionBackground",
        "selectionHighlightColor" => "editor.selectionHighlightBackground",
        "findMatchHighlight" => {
            colors.insert("peekViewResult.matchHighlightBackground".into(), rgba);
            "editor.findMatchHighlightBackground"
        }
        "currentFindMatchHighlight" => "editor.findMatchBackground",
        "hoverHighlight" => "editor.hoverHighlightBackground",
        "wordHighlight" => "editor.wordHighlightBackground",
        "wordHighlightStrong" => "editor.wordHighlightStrongBackground",
        "findRangeHighlight" => "editor.findRangeHighlightBackground",
        "referenceHighlight" => "peekViewEditor.matchHighlightBackground",
        "lineHighlight" => "editor.lineHighlightBackground",
        "rangeHighlight" => "editor.rangeHighlightBackground",
        "caret" => "editorCursor.foreground",
        "invisibles" => "editorWhitespace.foreground",
        "guide" => "editorIndentGuide.background1",
        "activeGuide" => "editorIndentGuide.activeBackground1",
        _ => {
            if let Some(suffix) = name.strip_prefix("ansi") {
                let base = suffix.strip_prefix("Bright").unwrap_or(suffix);
                if matches!(
                    base,
                    "Black" | "Red" | "Green" | "Yellow" | "Blue" | "Magenta" | "Cyan" | "White"
                ) {
                    colors.insert(format!("terminal.{name}"), rgba);
                }
            }
            return;
        }
    };
    colors.insert(key.into(), rgba);
}
