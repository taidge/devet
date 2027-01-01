//! File icon theme resources loaded from local extensions.
use super::{Catalog, document::paths};
use crate::theme::{Preset, Rgba};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::{fs::File, io::Read};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
mod associations;
use associations::Associations;
#[cfg(test)]
mod tests;

const MIB: usize = 1024 * 1024;
const MAX_ASSET: usize = 8 * MIB;
const MAX_BYTES: usize = 64 * MIB;
const MAX_ASSETS: usize = 8192;
const MAX_DEFINITIONS: usize = 16_384;
const MAX_ASSOCIATIONS: usize = 131_072;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguageIcon {
    pub id: String,
    pub extension: String,
    pub root: PathBuf,
    pub dark: PathBuf,
    pub light: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IconEntry {
    pub id: String,
    pub label: String,
    pub description: String,
    pub extension: String,
    pub root: PathBuf,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Icon {
    pub image: Option<Arc<[u8]>>,
    pub mask: Option<Arc<[u8]>>,
    pub font: Option<Arc<[u8]>>,
    pub character: Option<char>,
    pub color: Option<Rgba>,
    pub use_current_color: bool,
    /// Percentage of label font size, zero means default 150%.
    pub font_size: u16,
}

#[derive(Clone, Debug, Default)]
pub struct IconTheme {
    pub hides_explorer_arrows: bool,
    pub files: Vec<PathBuf>,
    assets: BTreeMap<PathBuf, Arc<[u8]>>,
    definitions: Vec<Icon>,
    sections: [Associations; 3],
    languages: HashMap<String, [usize; 2]>,
    language_paths: Vec<[PathBuf; 2]>,
}

// Compare unique files, not a potentially large font once per glyph. The
// original JSON is one of the files and determines all local associations.
impl PartialEq for IconTheme {
    fn eq(&self, other: &Self) -> bool {
        self.hides_explorer_arrows == other.hides_explorer_arrows
            && self.files == other.files
            && self.assets == other.assets
            && self.languages == other.languages
            && self.language_paths == other.language_paths
    }
}
impl Eq for IconTheme {}

impl IconTheme {
    pub fn resource_bytes(&self) -> usize {
        self.assets.values().map(|bytes| bytes.len()).sum()
    }
}

impl IconEntry {
    pub fn compile(&self) -> Result<IconTheme, String> {
        self.compile_with_languages(&Catalog::default())
    }

    pub fn compile_with_languages(&self, catalog: &Catalog) -> Result<IconTheme, String> {
        self.load(catalog)
            .map_err(|error| format!("{}: {error}", self.path.display()))
    }

    fn load(&self, catalog: &Catalog) -> Result<IconTheme, String> {
        let root = paths::root(&self.root)?;
        let document = within(&root, &self.root, &self.path)?;
        let mut loader = Loader::default();
        let source = loader.read(document.clone())?;
        let json = crate::jsonc(std::str::from_utf8(&source).map_err(|e| e.to_string())?)?;
        let folder = document.parent().ok_or("Missing icon theme directory")?;
        let empty = serde_json::Map::new();
        let definitions = match json.get("iconDefinitions") {
            None if json["showLanguageModeIcons"] == true => &empty,
            Some(Value::Object(map)) if map.len() <= MAX_DEFINITIONS => map,
            _ => return Err("Expected up to 16384 icon definitions".into()),
        };
        let mut fonts = Vec::new();
        if let Some(items) = json.get("fonts") {
            for item in items
                .as_array()
                .filter(|items| items.len() <= 64)
                .ok_or("Expected up to 64 icon fonts")?
            {
                let font = loader.font(&root, folder, item)?;
                if fonts.iter().any(|other: &Font| other.id == font.id) {
                    return Err("Duplicate icon font id".into());
                }
                fonts.push(font);
            }
        }
        let current = json["usesCurrentColor"] == true;
        let mut theme = IconTheme {
            hides_explorer_arrows: json["hidesExplorerArrows"] == true,
            ..IconTheme::default()
        };
        let mut ids = HashMap::with_capacity(definitions.len());
        for (name, item) in definitions {
            if name.len() > 1024 || !item.is_object() {
                return Err("Invalid icon definition".into());
            }
            let icon = loader
                .icon(&root, folder, &fonts, item, current)
                .map_err(|e| format!("Icon '{name}': {e}"))?;
            ids.insert(name.as_str(), theme.definitions.len());
            theme.definitions.push(icon);
        }
        let mut budget = MAX_ASSOCIATIONS;
        for (section, raw) in
            theme
                .sections
                .iter_mut()
                .zip([&json, &json["light"], &json["highContrast"]])
        {
            *section = Associations::read(raw, &ids, &mut budget)?;
        }
        let languages = json["showLanguageModeIcons"]
            .as_bool()
            .unwrap_or_else(|| theme.sections.iter().any(Associations::specific_files));
        if languages {
            for item in &catalog.language_icons {
                if theme.languages.contains_key(&item.id)
                    || theme
                        .sections
                        .iter()
                        .any(|s| s.language_ids.contains_key(&item.id))
                {
                    continue;
                }
                // A broken language extension cannot invalidate an unrelated
                // icon theme. Its assets always resolve under its own root.
                let Ok(pair) = loader.language(item, current) else {
                    continue;
                };
                let index = theme.definitions.len();
                theme.languages.insert(item.id.clone(), [index, index + 1]);
                theme
                    .language_paths
                    .push([item.dark.clone(), item.light.clone()]);
                theme.definitions.extend(pair);
            }
        }
        theme.files = loader.assets.keys().cloned().collect();
        theme.assets = loader.assets;
        Ok(theme)
    }
}

pub(super) fn within(root: &Path, original: &Path, path: &Path) -> Result<PathBuf, String> {
    let relative = path
        .strip_prefix(original)
        .or_else(|_| path.strip_prefix(root))
        .map_err(|_| "Icon is outside the extension")?;
    paths::resolve(root, root, relative)
}

#[derive(Default)]
pub(super) struct Loader {
    pub(super) bytes: usize,
    pub(super) assets: BTreeMap<PathBuf, Arc<[u8]>>,
    resolved: HashMap<String, Arc<[u8]>>,
}

struct Font {
    id: String,
    size: u16,
    data: Arc<[u8]>,
}

impl Loader {
    pub(super) fn read(&mut self, path: PathBuf) -> Result<Arc<[u8]>, String> {
        if let Some(data) = self.assets.get(&path) {
            return Ok(data.clone());
        }
        let limit = MAX_ASSET.min(MAX_BYTES - self.bytes);
        let file = File::open(&path).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || self.assets.len() >= MAX_ASSETS || meta.len() > limit as u64 {
            return Err(
                "Icon resources exceed 8192 files, 8 MiB per file or 64 MiB in total".into(),
            );
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.is_empty() || bytes.len() > limit {
            return Err(format!(
                "Empty or oversized icon resource {}",
                path.display()
            ));
        }
        self.bytes += bytes.len();
        let data = Arc::<[u8]>::from(bytes);
        self.assets.insert(path, data.clone());
        Ok(data)
    }

    // All local definitions and fonts share one JSON file and base path.
    fn local(&mut self, root: &Path, base: &Path, raw: &Value) -> Result<Arc<[u8]>, String> {
        let name = raw
            .as_str()
            .filter(|s| s.split(['/', '\\']).take(65).count() <= 64)
            .ok_or("Invalid icon resource path")?;
        if let Some(data) = self.resolved.get(name) {
            return Ok(data.clone());
        }
        let path = paths::import(root, base, name)?;
        let data = self.read(path)?;
        self.resolved.insert(name.to_owned(), data.clone());
        Ok(data)
    }

    fn font(&mut self, root: &Path, folder: &Path, item: &Value) -> Result<Font, String> {
        let sources = item["src"]
            .as_array()
            .filter(|s| !s.is_empty() && s.len() <= 16)
            .ok_or("Invalid icon font sources")?;
        let mut first = None;
        for source in sources {
            let bytes = self.local(root, folder, &source["path"])?;
            first.get_or_insert(bytes);
        }
        let id = item["id"].as_str().unwrap_or_default();
        if id.len() > 1024 {
            return Err("Invalid icon font id".into());
        }
        Ok(Font {
            id: id.to_owned(),
            size: percentage(&item["size"]).unwrap_or_default(),
            data: first.ok_or("Missing icon font")?,
        })
    }

    fn icon(
        &mut self,
        root: &Path,
        folder: &Path,
        fonts: &[Font],
        raw: &Value,
        current: bool,
    ) -> Result<Icon, String> {
        let mut icon = Icon {
            image: raw
                .get("iconPath")
                .map(|v| self.local(root, folder, v))
                .transpose()?,
            mask: raw
                .get("iconMaskPath")
                .map(|v| self.local(root, folder, v))
                .transpose()?,
            color: raw["fontColor"].as_str().and_then(crate::theme::color),
            use_current_color: current,
            ..Icon::default()
        };
        if let Some(value) = raw.get("fontCharacter") {
            let character = value
                .as_str()
                .and_then(|s| match s.strip_prefix('\\') {
                    Some(hex) => char::from_u32(u32::from_str_radix(hex.trim_end(), 16).ok()?),
                    None => s.chars().next(),
                })
                .ok_or("Invalid icon font character")?;
            let font = match raw["fontId"].as_str() {
                Some(id) => fonts.iter().find(|f| f.id == id),
                None => fonts.first(),
            }
            .ok_or("Missing icon font")?;
            icon.font = Some(font.data.clone());
            icon.font_size = percentage(&raw["fontSize"]).unwrap_or(font.size);
            icon.character = Some(character);
        }
        Ok(icon)
    }

    fn language(&mut self, item: &LanguageIcon, current: bool) -> Result<[Icon; 2], String> {
        let root = paths::root(&item.root)?;
        let mut load = |path: &Path| -> Result<Icon, String> {
            let image = self.read(within(&root, &item.root, path)?)?;
            Ok(Icon {
                image: Some(image),
                use_current_color: current,
                ..Icon::default()
            })
        };
        Ok([load(&item.dark)?, load(&item.light)?])
    }
}

fn percentage(value: &Value) -> Option<u16> {
    let n = value
        .as_str()?
        .trim()
        .strip_suffix('%')?
        .parse::<f64>()
        .ok()?;
    (n.is_finite() && n > 0.).then(|| n.round().clamp(1., 1000.) as u16)
}
