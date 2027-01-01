//! Declarative extension data. No extension host or executable modules.
use super::{Preset, Rgba};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
mod catalog;
mod document;
pub mod icons;
pub mod product;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub id: String,
    pub label: String,
    pub description: String,
    pub extension: String,
    pub preset: Preset,
    pub root: PathBuf,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub icons: Vec<icons::IconEntry>,
    pub products: Vec<product::ProductEntry>,
    pub contributions: Vec<product::Contribution>,
    pub language_icons: Vec<icons::LanguageIcon>,
    // Dark, light, high contrast dark, high contrast light. Values may reference other roles.
    pub defaults: BTreeMap<String, [Option<String>; 4]>,
    pub warnings: Vec<String>,
    pub files: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Document {
    pub colors: BTreeMap<String, Rgba>,
    pub tokens: Vec<Value>,
    // Each object contains the raw entries from semanticTokenColors, in include order.
    pub semantic: Vec<Value>,
    pub highlighting: Option<bool>,
    pub files: Vec<PathBuf>,
}

use super::{Theme, color, scopes, semantic};
use std::sync::Arc;

/// Parse token selectors once per file version, independent of workspace settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub files: Vec<PathBuf>,
    pub(super) id: Arc<str>,
    pub(super) preset: Preset,
    pub(super) colors: BTreeMap<String, Rgba>,
    pub(super) lexical: scopes::Rules,
    pub(super) semantic: semantic::Rules,
    pub(super) highlighting: bool,
}

impl Entry {
    pub fn compile(&self) -> Result<Source, String> {
        let mut doc = self.load()?;
        // Unscoped TextMate defaults also supply editor surface colors.
        for rule in &mut doc.tokens {
            if (rule.get("scope").is_none()
                || rule.get("scope").and_then(Value::as_str) == Some(""))
                && let Some(settings) = rule.get_mut("settings").and_then(Value::as_object_mut)
            {
                for (key, role) in [
                    ("background", "editor.background"),
                    ("foreground", "editor.foreground"),
                ] {
                    if let Some(c) = settings
                        .remove(key)
                        .as_ref()
                        .and_then(Value::as_str)
                        .and_then(color)
                    {
                        doc.colors.entry(role.to_owned()).or_insert(c);
                    }
                }
            }
        }
        let mut tokens = Value::Object(Default::default());
        tokens["textMateRules"] = Value::Array(doc.tokens);
        let mut semantic = semantic::Rules::default();
        for section in doc.semantic {
            let mut rules = Value::Object(Default::default());
            rules["rules"] = section;
            semantic.append(&[&rules]);
        }
        Ok(Source {
            files: doc.files,
            id: Arc::from(self.id.as_str()),
            preset: self.preset,
            colors: doc.colors,
            lexical: scopes::Rules::read(&[&tokens]),
            semantic,
            highlighting: doc.highlighting.unwrap_or(false),
        })
    }
}

impl Theme {
    // A default can reference another role, whose value may itself
    // come from a workspace override. Follow short chains, never recurse.
    pub(super) fn apply_defaults(&mut self, catalog: &Catalog) {
        let index = match self.preset {
            Preset::Dark => 0,
            Preset::Light => 1,
            Preset::Contrast => 2,
            Preset::ContrastLight => 3,
        };
        for key in catalog.defaults.keys() {
            if self.ui(key).is_some() {
                continue;
            }
            let mut current = key;
            for _ in 0..32 {
                let Some(variants) = catalog.defaults.get(current) else {
                    break;
                };
                let Some(value) = variants[index].as_ref().or_else(|| {
                    if index == 3 {
                        variants[1].as_ref()
                    } else {
                        None
                    }
                }) else {
                    break;
                };
                if let Some(rgba) = color(value).or_else(|| self.ui(value)) {
                    Arc::make_mut(&mut self.colors).insert(key.to_owned(), rgba);
                    break;
                }
                if value == current {
                    break;
                }
                current = value;
            }
        }
    }
}

#[cfg(test)]
mod integration;
