//! Product icon theme documents and extension-contributed defaults.
use super::{
    Catalog,
    document::paths,
    icons::{Loader, within},
};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

#[cfg(test)]
mod tests;

pub(super) const MAX_ICONS: usize = 16_384;

pub type ProductEntry = super::icons::IconEntry;
pub const DEFAULT: &str = "Default";
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Contribution {
    pub root: PathBuf,
    pub extension: String,
    pub(super) aliases: BTreeMap<String, String>,
    pub(super) fonts: BTreeMap<PathBuf, Vec<(String, char)>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Glyph {
    pub font: usize,
    pub character: char,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProductTheme {
    /// Each font lists local sources in fallback order.
    pub fonts: Vec<Vec<Arc<[u8]>>>,
    pub definitions: BTreeMap<String, Glyph>,
    pub aliases: BTreeMap<String, String>,
    pub contributed: BTreeMap<String, Glyph>,
    pub files: Vec<PathBuf>,
}

static REGISTRY: LazyLock<BTreeMap<String, Option<String>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("product/registry.json"))
        .expect("bundled product icon alias registry")
});
pub fn registered(id: &str) -> bool {
    REGISTRY.contains_key(id)
}
pub fn builtin_alias(id: &str) -> Option<&'static str> {
    REGISTRY.get(id)?.as_deref()
}
impl ProductTheme {
    pub fn load(catalog: &Catalog, id: &str) -> Result<Self, String> {
        let mut theme = Self::default();
        let mut loader = Loader::default();
        if id != DEFAULT {
            let entry = catalog
                .products
                .iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| format!("Unknown product icon theme '{id}'"))?;
            theme
                .document(&mut loader, entry)
                .map_err(|e| format!("{}: {e}", entry.path.display()))?;
        }
        theme.defaults(&mut loader, catalog, false)?;
        theme.files = loader.assets.into_keys().collect();
        Ok(theme)
    }

    /// Installation checks every theme in the staging extension and all
    /// independent glyphs, even if the selected theme would shadow them.
    pub fn validate_package(catalog: &Catalog) -> Result<usize, String> {
        let mut loader = Loader::default();
        Self::default().defaults(&mut loader, catalog, true)?;
        let mut documents = HashSet::new();
        for entry in &catalog.products {
            if !documents.insert((&entry.root, &entry.path)) {
                continue;
            }
            Self::default()
                .document(&mut loader, entry)
                .map_err(|e| format!("Invalid product icon theme '{}': {e}", entry.id))?;
        }
        Ok(loader.bytes)
    }

    fn document(&mut self, loader: &mut Loader, entry: &ProductEntry) -> Result<(), String> {
        let root = paths::root(&entry.root)?;
        let document = within(&root, &entry.root, &entry.path)?;
        let base = document
            .parent()
            .ok_or("Missing product icon theme directory")?;
        let bytes = loader.read(document.clone())?;
        let json = crate::jsonc(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)?;
        let fonts = json["fonts"]
            .as_array()
            .filter(|items| !items.is_empty() && items.len() <= 64)
            .ok_or("Expected 1 to 64 product icon fonts")?;
        let primary = fonts[0]["id"].as_str().ok_or("Missing primary font id")?;
        let mut ids = BTreeMap::new();
        for item in fonts {
            let id = item["id"].as_str().filter(|id| font_id(id));
            let Some(sources) = item["src"].as_array() else {
                continue;
            };
            if sources.len() > 16 {
                return Err("Too many product icon font sources".into());
            }
            let mut face = Vec::new();
            let mut seen = HashSet::new();
            for source in sources {
                let Some(raw) = source["path"].as_str() else {
                    continue;
                };
                if raw.is_empty()
                    || raw.len() > 4096
                    || raw.contains(':')
                    || raw.split(['/', '\\']).count() > 64
                {
                    return Err("Invalid relative product font path".into());
                }
                // Validate even unused sources, including malformed font ids
                // and unknown formats, before selecting any fallback.
                let relative = raw.replace('\\', "/");
                let Some(path) = paths::probe(&root, base, Path::new(&relative))? else {
                    continue;
                };
                let supported = match source["format"].as_str() {
                    Some(format) => matches!(format, "woff" | "woff2" | "truetype" | "opentype"),
                    None => font_file(&path),
                };
                if id.is_none() || !supported || !seen.insert(path.clone()) {
                    continue;
                }
                // Decoders choose the first usable face. Preserve declaration
                // order and only store one allocation per canonical file.
                if path.metadata().is_ok_and(|meta| meta.len() == 0) {
                    continue;
                }
                face.push(loader.read(path)?);
            }
            if let Some(id) = id
                && !face.is_empty()
            {
                ids.insert(id, self.fonts.len());
                self.fonts.push(face);
            }
        }
        if ids.is_empty() {
            return Err("Product icon theme has no available font sources".into());
        }
        let definitions = json["iconDefinitions"]
            .as_object()
            .filter(|d| d.len() <= MAX_ICONS)
            .ok_or("Expected up to 16384 product icon definitions")?;
        for (name, item) in definitions {
            if name.is_empty() || name.len() > 512 || name.contains(char::is_control) {
                continue;
            }
            let Some(character) = item["fontCharacter"].as_str().and_then(character) else {
                continue;
            };
            let Some(&font) = ids.get(item["fontId"].as_str().unwrap_or(primary)) else {
                continue;
            };
            self.definitions
                .insert(name.clone(), Glyph { font, character });
        }
        Ok(())
    }

    fn defaults(
        &mut self,
        loader: &mut Loader,
        catalog: &Catalog,
        strict: bool,
    ) -> Result<(), String> {
        let mut taken = HashSet::<&str>::new();
        for contribution in &catalog.contributions {
            let root = match paths::root(&contribution.root) {
                Ok(root) => root,
                Err(e) if strict => return Err(e),
                Err(_) => continue,
            };
            for (id, target) in &contribution.aliases {
                if taken.insert(id) {
                    self.aliases.insert(id.clone(), target.clone());
                }
            }
            for (path, glyphs) in &contribution.fonts {
                if !strict && glyphs.iter().all(|(id, _)| taken.contains(id.as_str())) {
                    continue;
                }
                let source = within(&root, &contribution.root, path).and_then(|p| loader.read(p));
                let data = match source {
                    Ok(data) => data,
                    Err(e) if strict => {
                        return Err(format!("Invalid contributed font {}: {e}", path.display()));
                    }
                    Err(_) => continue,
                };
                let font = self.fonts.len();
                self.fonts.push(vec![data]);
                for (id, character) in glyphs {
                    if taken.insert(id) {
                        self.contributed.insert(
                            id.clone(),
                            Glyph {
                                font,
                                character: *character,
                            },
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

pub(super) fn icon_id(id: &str) -> bool {
    id.len() <= 512
        && id.contains('-')
        && id
            .split('-')
            .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn font_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn font_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("woff" | "woff2" | "ttf" | "otf")
    )
}

pub(super) fn character(value: &str) -> Option<char> {
    match value.strip_prefix('\\') {
        Some(hex) => char::from_u32(u32::from_str_radix(hex.trim_end(), 16).ok()?),
        None => value.chars().next(),
    }
}
