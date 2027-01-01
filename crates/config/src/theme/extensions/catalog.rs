use super::*;
use semver::Version;
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    io::{self, Read},
};

const META_BYTES: usize = 2 * 1024 * 1024;
const SCAN_BYTES: usize = 64 * 1024 * 1024;
const MAX_ROOTS: usize = 64;
const MAX_DIRS: usize = 4096;
const MAX_THEMES: usize = 2048;
const MAX_COLORS: usize = 8192;
const MAX_WARNINGS: usize = 64;

#[derive(Default)]
struct Scan {
    catalog: Catalog,
    extensions: HashSet<String>,
    theme_ids: HashSet<String>,
    icon_ids: HashSet<String>,
    product_ids: HashSet<String>,
    language_ids: HashSet<String>,
    dirs: usize,
    bytes: usize,
    themes: usize,
    icons: usize,
    products: usize,
    defaults: usize,
    languages: usize,
    colors: usize,
}

struct Package {
    version: Version,
    entries: Vec<Entry>,
    icons: Vec<icons::IconEntry>,
    products: Vec<product::ProductEntry>,
    contribution: Option<product::Contribution>,
    languages: Vec<icons::LanguageIcon>,
    colors: Vec<(String, [Option<String>; 4])>,
}

impl Catalog {
    /// Use the scanner's local-only policy before probing roots for changes.
    pub fn available_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
        directories(roots, |_, _| {})
    }

    /// The first root wins. Within one root pick the newest version of each
    /// extension, then process extension ids and their declared themes in order.
    pub fn scan(roots: &[PathBuf]) -> Self {
        Self::scan_with_managed(roots, std::iter::empty())
    }

    /// The profile owns the selected version of each managed extension.
    /// None masks a disabled package even when another editor has a copy.
    /// Only manifest roots explicitly present in the registry are candidates.
    pub fn scan_with_managed<'a>(
        roots: &[PathBuf],
        managed: impl IntoIterator<Item = (&'a str, Option<&'a Path>)>,
    ) -> Self {
        let mut scan = Scan::default();
        for (id, location) in managed.into_iter().take(MAX_DIRS) {
            if let Some(dir) = location {
                match local_directory(dir) {
                    Ok(Some(path)) => scan.package(&path, id),
                    Ok(None) => scan.warn(dir, "Managed extension is missing"),
                    Err(e) => scan.warn(dir, &e.to_string()),
                }
            }
            scan.extensions.insert(id.to_ascii_lowercase());
        }
        let available = directories(roots, |path, message| scan.warn(path, message));
        for root in available {
            scan.root(&root);
        }
        scan.catalog.files.sort();
        scan.catalog.files.dedup();
        scan.catalog
    }
}

fn directories(roots: &[PathBuf], mut warn: impl FnMut(&Path, &str)) -> Vec<PathBuf> {
    let mut visited = BTreeSet::new();
    let mut result = Vec::new();
    for path in roots.iter().take(MAX_ROOTS) {
        match local_directory(path) {
            Ok(Some(root)) if visited.insert(root.clone()) => result.push(root),
            Ok(_) => {}
            Err(error) => warn(path, &error.to_string()),
        }
    }
    if roots.len() > MAX_ROOTS {
        warn(
            &roots[MAX_ROOTS],
            "Only the first 64 extension roots were scanned",
        );
    }
    result
}

impl Scan {
    fn warn(&mut self, path: &Path, message: &str) {
        match self.catalog.warnings.len() {
            MAX_WARNINGS => self
                .catalog
                .warnings
                .push("Further theme warnings omitted".into()),
            n if n < MAX_WARNINGS => {
                let text = format!("{}: {message}", path.display());
                self.catalog.warnings.push(
                    text.chars()
                        .filter(|ch| !unsafe_char(*ch))
                        .take(1024)
                        .collect(),
                );
            }
            _ => {}
        }
    }

    fn metadata_file(&mut self, path: PathBuf) -> Option<Value> {
        let mut read = || -> Result<Option<Value>, String> {
            let Some(meta) = checked(&path).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            if !meta.is_file() {
                return Err("Expected a regular file".into());
            }
            let limit = META_BYTES.min(SCAN_BYTES - self.bytes);
            if meta.len() > limit as u64 {
                return Err(
                    "Extension metadata exceeds the 2 MiB file or 64 MiB scan limit".into(),
                );
            }
            let mut bytes = Vec::new();
            fs::File::open(&path)
                .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
                .map_err(|e| e.to_string())?;
            self.bytes += bytes.len().min(limit);
            if bytes.len() > limit {
                return Err("Extension metadata grew past the size limit".into());
            }
            let source = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
            let value = crate::jsonc(source)?;
            if !value.is_object() {
                return Err("Expected a JSON object".into());
            }
            Ok(Some(value))
        };
        // Watch missing metadata as well, e.g. translations added after startup.
        match read() {
            Ok(value) => {
                self.catalog.files.push(path);
                value
            }
            Err(error) => {
                self.warn(&path, &error);
                if checked(&path).is_ok_and(|v| v.is_some_and(|m| m.is_file())) {
                    self.catalog.files.push(path);
                }
                None
            }
        }
    }

    fn package(&mut self, dir: &Path, expected: &str) {
        if self.dirs >= MAX_DIRS || self.bytes >= SCAN_BYTES {
            return;
        }
        self.dirs += 1;
        let Some(value) = self.metadata_file(dir.join("package.json")) else {
            return;
        };
        let Ok((id, version)) = identity(&value) else {
            self.warn(dir, "Invalid managed package identity");
            return;
        };
        if !id.eq_ignore_ascii_case(expected) {
            self.warn(dir, "Managed package identity changed");
            return;
        }
        let mut package = Package {
            version,
            entries: vec![],
            icons: vec![],
            products: vec![],
            contribution: None,
            languages: vec![],
            colors: vec![],
        };
        self.contributions(&mut package, dir, &id, &value["contributes"]);
        self.add_package(expected.to_ascii_lowercase(), package);
    }
    fn root(&mut self, root: &Path) {
        self.catalog.files.push(root.to_owned());
        let obsolete: HashSet<_> = self
            .metadata_file(root.join(".obsolete"))
            .as_ref()
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(_, removed)| removed.as_bool() == Some(true))
            .map(|(key, _)| key.to_ascii_lowercase())
            .collect();
        let manifest = root.join("package.json");
        let dirs = match checked(&manifest) {
            Ok(Some(_)) => vec![root.to_owned()],
            Ok(None) => {
                let mut dirs = Vec::new();
                let entries = match fs::read_dir(root) {
                    Ok(entries) => entries,
                    Err(error) => return self.warn(root, &error.to_string()),
                };
                for (index, item) in entries.enumerate() {
                    if index >= MAX_DIRS {
                        return self.warn(root, "Extension directory exceeds 4096 items");
                    }
                    match item {
                        Ok(entry) if !entry.file_name().to_string_lossy().starts_with('.') => {
                            dirs.push(entry.path())
                        }
                        Ok(_) => {}
                        Err(error) => self.warn(root, &error.to_string()),
                    }
                }
                dirs.sort();
                dirs
            }
            Err(error) => return self.warn(&manifest, &error.to_string()),
        };
        let mut packages = BTreeMap::<String, Package>::new();
        for dir in dirs {
            if self.dirs >= MAX_DIRS || self.bytes >= SCAN_BYTES {
                self.warn(
                    root,
                    "Reached the extension scan limit (4096 entries or 64 MiB)",
                );
                break;
            }
            self.dirs += 1;
            if dir
                .file_name()
                .is_some_and(|name| obsolete.contains(&name.to_string_lossy().to_ascii_lowercase()))
            {
                continue;
            }
            match checked(&dir) {
                Ok(Some(metadata)) if metadata.is_dir() => {}
                Ok(_) => continue,
                Err(error) => {
                    self.warn(&dir, &error.to_string());
                    continue;
                }
            }
            let Some(value) = self.metadata_file(dir.join("package.json")) else {
                continue;
            };
            let (extension, version) = match identity(&value) {
                Ok(pair) => pair,
                Err(message) => {
                    self.warn(&dir.join("package.json"), message);
                    continue;
                }
            };
            let key = extension.to_ascii_lowercase();
            let version_key = format!("{key}-{version}").to_ascii_lowercase();
            let target = value["__metadata"]["targetPlatform"]
                .as_str()
                .filter(|s| role(s));
            if self.extensions.contains(&key)
                || obsolete.contains(&version_key)
                || target.is_some_and(|t| {
                    obsolete.contains(&format!("{version_key}-{}", t.to_ascii_lowercase()))
                })
                || packages
                    .get(&key)
                    .is_some_and(|old| old.version.cmp_precedence(&version).is_ge())
            {
                continue;
            }
            let mut package = Package {
                version,
                entries: Vec::new(),
                icons: Vec::new(),
                products: Vec::new(),
                contribution: None,
                languages: Vec::new(),
                colors: Vec::new(),
            };
            self.contributions(&mut package, &dir, &extension, &value["contributes"]);
            packages.insert(key, package);
        }
        for (id, package) in packages {
            self.add_package(id, package);
        }
    }
    fn add_package(&mut self, id: String, package: Package) {
        self.extensions.insert(id);
        for entry in package.entries {
            let reserved = [
                Preset::Dark,
                Preset::Light,
                Preset::Contrast,
                Preset::ContrastLight,
            ]
            .iter()
            .any(|preset| preset.name().eq_ignore_ascii_case(&entry.id));
            if reserved || !self.theme_ids.insert(entry.id.to_lowercase()) {
                self.warn(
                    &entry.path,
                    &format!("Reserved or duplicate theme id '{}'", entry.id),
                );
            } else {
                self.catalog.entries.push(entry);
            }
        }
        for entry in package.icons {
            if entry.id.eq_ignore_ascii_case("devet-default")
                || !self.icon_ids.insert(entry.id.to_lowercase())
            {
                self.warn(
                    &entry.path,
                    &format!("Reserved or duplicate file icon theme id '{}'", entry.id),
                );
            } else {
                self.catalog.icons.push(entry);
            }
        }
        for entry in package.products {
            if entry.id.eq_ignore_ascii_case(product::DEFAULT)
                || !self.product_ids.insert(entry.id.to_lowercase())
            {
                self.warn(
                    &entry.path,
                    &format!("Reserved or duplicate product icon theme id '{}'", entry.id),
                );
            } else {
                self.catalog.products.push(entry);
            }
        }
        if let Some(defaults) = package.contribution {
            self.catalog.contributions.push(defaults);
        }
        for language in package.languages {
            if self.language_ids.insert(language.id.clone()) {
                self.catalog.language_icons.push(language);
            }
        }
        for (id, values) in package.colors {
            self.catalog.defaults.entry(id).or_insert(values);
        }
    }

    fn contributions(&mut self, package: &mut Package, dir: &Path, extension: &str, data: &Value) {
        if !data["themes"].is_null() && !data["themes"].is_array() {
            self.warn(dir, "contributes.themes must be an array");
        }
        if !data["colors"].is_null() && !data["colors"].is_array() {
            self.warn(dir, "contributes.colors must be an array");
        }
        if !data["iconThemes"].is_null() && !data["iconThemes"].is_array() {
            self.warn(dir, "contributes.iconThemes must be an array");
        }
        if !data["productIconThemes"].is_null() && !data["productIconThemes"].is_array() {
            self.warn(dir, "contributes.productIconThemes must be an array");
        }
        if !data["icons"].is_null() && !data["icons"].is_object() {
            self.warn(dir, "contributes.icons must be an object");
        }
        let themes = data["themes"].as_array().map_or(&[][..], Vec::as_slice);
        let colors = data["colors"].as_array().map_or(&[][..], Vec::as_slice);
        let icons = data["iconThemes"].as_array().map_or(&[][..], Vec::as_slice);
        let products = data["productIconThemes"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let defaults = data["icons"].as_object();
        let languages = data["languages"].as_array().map_or(&[][..], Vec::as_slice);
        if themes.is_empty()
            && colors.is_empty()
            && icons.is_empty()
            && products.is_empty()
            && defaults.is_none()
            && !languages.iter().any(|item| item["icon"].is_object())
        {
            return;
        }
        let messages = self
            .metadata_file(dir.join("package.nls.json"))
            .unwrap_or_default();
        for item in themes {
            if self.themes == MAX_THEMES {
                self.warn(dir, "Reached the 2048 theme contribution limit");
                break;
            }
            self.themes += 1;
            match entry(dir, extension, item, &messages) {
                Ok(theme) => package.entries.push(theme),
                Err(error) => self.warn(dir, &error),
            }
        }
        for item in icons {
            if self.icons == MAX_THEMES {
                self.warn(dir, "Reached the 2048 file icon theme limit");
                break;
            }
            self.icons += 1;
            match icon_entry(dir, extension, item, &messages, false) {
                Ok(entry) => package.icons.push(entry),
                Err(error) => self.warn(dir, &error),
            }
        }
        for item in products {
            if self.products == MAX_THEMES {
                self.warn(dir, "Reached the 2048 product icon theme limit");
                break;
            }
            self.products += 1;
            match icon_entry(dir, extension, item, &messages, true) {
                Ok(entry) => package.products.push(entry),
                Err(error) => self.warn(dir, &error),
            }
        }
        if let Some(items) = defaults {
            let mut group = product::Contribution {
                root: dir.to_owned(),
                extension: extension.to_owned(),
                ..Default::default()
            };
            let mut resolved = BTreeMap::new();
            for (id, item) in items {
                if self.defaults >= product::MAX_ICONS {
                    self.warn(dir, "Reached the 16384 contributed product icon limit");
                    break;
                }
                self.defaults += 1;
                if !product::icon_id(id)
                    || product::registered(id)
                    || localized(&item["description"], &messages)
                        .is_none_or(|s| s.trim().is_empty())
                {
                    continue;
                }
                let default = &item["default"];
                if let Some(target) = localized(default, &messages) {
                    if !target.is_empty() && target.len() <= 512 && !target.contains(unsafe_char) {
                        group.aliases.insert(id.clone(), target.to_owned());
                    }
                    continue;
                }
                let Some(ch) =
                    localized(&default["fontCharacter"], &messages).and_then(product::character)
                else {
                    continue;
                };
                let Some(raw) = localized(&default["fontPath"], &messages) else {
                    continue;
                };
                if raw.contains('\\') || !product::font_file(Path::new(raw)) {
                    continue;
                }
                match resolved.entry(raw).or_insert_with(|| theme_path(dir, raw)) {
                    Ok(path) => group
                        .fonts
                        .entry(path.clone())
                        .or_default()
                        .push((id.clone(), ch)),
                    Err(e) => self.warn(dir, &format!("Invalid font for '{id}': {e}")),
                }
            }
            if !group.aliases.is_empty() || !group.fonts.is_empty() {
                package.contribution = Some(group);
            }
        }
        for item in languages.iter().filter(|item| item["icon"].is_object()) {
            if self.languages == MAX_DIRS {
                self.warn(dir, "Reached the 4096 language icon limit");
                break;
            }
            self.languages += 1;
            match language_entry(dir, extension, item, &messages) {
                Ok(entry) => package.languages.push(entry),
                Err(error) => self.warn(dir, &error),
            }
        }
        for item in colors {
            if self.colors == MAX_COLORS {
                self.warn(dir, "Reached the 8192 color contribution limit");
                break;
            }
            self.colors += 1;
            let Some(id) = localized(&item["id"], &messages).filter(|s| role(s)) else {
                self.warn(dir, "Invalid contributed color id");
                continue;
            };
            let value = |key: &str| {
                let text = localized(&item["defaults"][key], &messages)?.trim();
                (role(text) || super::super::color(text).is_some()).then(|| text.to_owned())
            };
            let values = [
                value("dark"),
                value("light"),
                value("highContrast"),
                value("highContrastLight").or_else(|| value("light")),
            ];
            if values.iter().all(Option::is_none) {
                self.warn(dir, &format!("No valid defaults for color '{id}'"));
            } else {
                package.colors.push((id.to_owned(), values));
            }
        }
    }
}

fn identity(data: &Value) -> Result<(String, Version), &'static str> {
    let name = data["name"].as_str().ok_or("Missing extension name")?;
    let publisher = data["publisher"].as_str().unwrap_or("undefined_publisher");
    if !role(name) || !role(publisher) {
        return Err("Invalid extension name or publisher");
    }
    let version = match data.get("version") {
        None => Version::new(0, 0, 0),
        Some(value) => value
            .as_str()
            .filter(|s| s.len() <= 128)
            .and_then(|s| Version::parse(s).ok())
            .ok_or("Invalid extension version")?,
    };
    Ok((format!("{publisher}.{name}"), version))
}

fn role(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn unsafe_char(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn localized<'a>(value: &'a Value, messages: &'a Value) -> Option<&'a str> {
    let raw = value.as_str()?;
    let message = raw
        .strip_prefix('%')
        .and_then(|s| s.strip_suffix('%'))
        .and_then(|k| messages.get(k))
        .and_then(|v| v.as_str().or_else(|| v["message"].as_str()));
    // A single translated message can be referenced many times by small keys.
    Some(message.unwrap_or(raw)).filter(|s| s.len() <= 8192)
}

fn entry(dir: &Path, extension: &str, item: &Value, messages: &Value) -> Result<Entry, String> {
    let field = |key: &str| localized(&item[key], messages);
    let raw = field("path").ok_or("No path in theme contribution")?;
    let path = theme_path(dir, raw).map_err(|e| {
        format!(
            "Invalid theme path '{}': {e}",
            raw.chars().take(180).collect::<String>()
        )
    })?;
    let label = field("label")
        .unwrap_or_else(|| path.file_name().and_then(|p| p.to_str()).unwrap_or(""))
        .trim();
    let id = field("id").unwrap_or(label).trim();
    if [label, id]
        .iter()
        .any(|s| s.is_empty() || s.len() > 512 || s.contains(unsafe_char))
    {
        return Err("Invalid or overlong theme label or id".into());
    }
    let description = field("description")
        .unwrap_or("")
        .chars()
        .take(2048)
        .map(|ch| if unsafe_char(ch) { ' ' } else { ch })
        .collect();
    let preset = match field("uiTheme") {
        Some("vs") => Preset::Light,
        Some("hc-black") => Preset::Contrast,
        Some("hc-light") => Preset::ContrastLight,
        _ => Preset::Dark,
    };
    Ok(Entry {
        id: id.to_owned(),
        label: label.to_owned(),
        description,
        extension: extension.to_owned(),
        preset,
        root: dir.to_owned(),
        path,
    })
}

fn icon_entry(
    dir: &Path,
    extension: &str,
    item: &Value,
    messages: &Value,
    product: bool,
) -> Result<icons::IconEntry, String> {
    let id = localized(&item["id"], messages).ok_or("Missing icon theme id")?;
    let mut entry = entry(dir, extension, item, messages)?;
    if !product && item["label"].as_str().is_none() {
        entry.label = id.trim().to_owned();
    }
    Ok(icons::IconEntry {
        id: entry.id,
        label: entry.label,
        description: entry.description,
        extension: entry.extension,
        root: entry.root,
        path: entry.path,
    })
}

fn language_entry(
    dir: &Path,
    extension: &str,
    item: &Value,
    messages: &Value,
) -> Result<icons::LanguageIcon, String> {
    let id = localized(&item["id"], messages)
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains(unsafe_char))
        .ok_or("Invalid language icon id")?;
    let path = |variant: &str| {
        let raw =
            localized(&item["icon"][variant], messages).ok_or("Missing language icon path")?;
        theme_path(dir, raw).map_err(|e| format!("Invalid language icon for '{id}': {e}"))
    };
    Ok(icons::LanguageIcon {
        id: id.to_owned(),
        extension: extension.to_owned(),
        root: dir.to_owned(),
        dark: path("dark")?,
        light: path("light")?,
    })
}

fn checked(path: &Path) -> io::Result<Option<fs::Metadata>> {
    #[cfg(windows)]
    if let Some(name) = path.file_name() {
        super::document::paths::validate(name).map_err(io::Error::other)?;
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Reparse points are not allowed"));
        }
    }
    if meta.is_symlink() {
        return Err(io::Error::other("Symbolic links are not allowed"));
    }
    Ok(Some(meta))
}

fn local_directory(path: &Path) -> io::Result<Option<PathBuf>> {
    let path = dunce::simplified(path);
    let text = path.to_string_lossy();
    if text.is_empty()
        || text.starts_with("//")
        || text.starts_with("\\\\")
        || text.contains(unsafe_char)
    {
        return Err(io::Error::other("Expected a local extension directory"));
    }
    let absolute = std::path::absolute(path)?;
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(absolute.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        {
            return Err(io::Error::other("Expected a local drive"));
        }
        for parent in absolute
            .ancestors()
            .skip(1)
            .filter(|p| p.has_root())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if checked(parent)?.is_none() {
                return Ok(None);
            }
        }
    }
    match checked(&absolute)? {
        None => Ok(None),
        Some(meta) if meta.is_dir() => dunce::canonicalize(absolute).map(Some),
        Some(_) => Err(io::Error::other("Expected an extension directory")),
    }
}

fn theme_path(root: &Path, value: &str) -> io::Result<PathBuf> {
    if value.len() > 2048
        || value.starts_with(['/', '\\'])
        || value.contains(':')
        || value.contains(unsafe_char)
        || value.split(['/', '\\']).count() > 64
    {
        return Err(io::Error::other("Expected a local relative path"));
    }
    let mut path = root.to_owned();
    let mut parts = value
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
        .peekable();
    while let Some(part) = parts.next() {
        if part == ".." || part.ends_with([' ', '.']) {
            return Err(io::Error::other(
                "Path is outside the extension or ambiguous",
            ));
        }
        path.push(part);
        if let Some(meta) = checked(&path)? {
            if (parts.peek().is_some() && !meta.is_dir())
                || (parts.peek().is_none() && !meta.is_file())
            {
                return Err(io::Error::other("Expected a regular theme file"));
            }
        }
    }
    if path == root {
        return Err(io::Error::other("Missing file name"));
    }
    Ok(path)
}

#[cfg(test)]
mod tests;
