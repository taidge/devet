use super::*;

type Id = usize;
type Map = HashMap<String, Id>;
const MISSING: Id = usize::MAX;

// A name or suffix qualified by its immediate parent has one additional
// selector. Keep the maps separate to avoid allocating "parent/name" per hit.
#[derive(Default, Debug, Clone)]
struct Names {
    plain: Map,
    parents: HashMap<String, Map>,
}

#[derive(Default, Debug, Clone)]
pub(super) struct Associations {
    file: Option<Id>,
    folders: [Option<Id>; 2],
    roots: [Option<Id>; 2],
    folder_names: [Names; 2],
    root_names: [Names; 2],
    extensions: Names,
    file_names: Names,
    pub(super) language_ids: Map,
}

impl Associations {
    pub(super) fn read(
        raw: &Value,
        ids: &HashMap<&str, Id>,
        remaining: &mut usize,
    ) -> Result<Self, String> {
        // Unknown targets do not win, but an explicit reference still blocks
        // an implicit fallback such as the generic folder or json language.
        let id = |v: &Value| {
            v.as_str()
                .map(|name| ids.get(name).copied().unwrap_or(MISSING))
        };
        let mut charge = |name: &str| -> Result<(), String> {
            if *remaining == 0 || name.len() > 2048 {
                return Err("Too many or overlong file icon associations".into());
            }
            *remaining -= 1;
            Ok(())
        };
        let mut language_ids = Map::new();
        for (name, value) in raw["languageIds"].as_object().into_iter().flatten() {
            charge(name)?;
            if let Some(index) = id(value) {
                language_ids.insert(name.clone(), index);
            }
        }
        if let Some(&json) = language_ids.get("json") {
            language_ids.entry("jsonc".to_owned()).or_insert(json);
        }
        let mut names = |key: &str| -> Result<Names, String> {
            let mut result = Names::default();
            for (name, value) in raw[key].as_object().into_iter().flatten() {
                charge(name)?;
                let Some(index) = id(value) else { continue };
                let lower = name.to_lowercase();
                if let Some((parent, key)) = lower.split_once('/') {
                    result
                        .parents
                        .entry(parent.to_owned())
                        .or_default()
                        .insert(key.to_owned(), index);
                } else {
                    result.plain.insert(lower, index);
                }
            }
            Ok(result)
        };
        Ok(Self {
            file: id(&raw["file"]),
            folders: [id(&raw["folder"]), id(&raw["folderExpanded"])],
            roots: [id(&raw["rootFolder"]), id(&raw["rootFolderExpanded"])],
            folder_names: [names("folderNames")?, names("folderNamesExpanded")?],
            root_names: [names("rootFolderNames")?, names("rootFolderNamesExpanded")?],
            extensions: names("fileExtensions")?,
            file_names: names("fileNames")?,
            language_ids,
        })
    }

    pub(super) fn specific_files(&self) -> bool {
        !self.language_ids.is_empty()
            || [&self.extensions, &self.file_names]
                .iter()
                .any(|names| !names.plain.is_empty() || !names.parents.is_empty())
    }
}

#[derive(Default)]
struct Best {
    score: usize,
    index: Option<Id>,
}

impl Best {
    fn offer(&mut self, score: usize, id: Option<Id>) {
        if score >= self.score && id.is_some_and(|i| i != MISSING) {
            self.score = score;
            self.index = id;
        }
    }

    fn named(&mut self, score: usize, names: &Names, key: &str, parent: Option<&str>) {
        self.offer(score, names.plain.get(key).copied());
        if let Some(map) = parent.and_then(|p| names.parents.get(p)) {
            self.offer(score + 1, map.get(key).copied());
        }
    }
}

fn parent(path: &Path) -> Option<String> {
    Some(path.parent()?.file_name()?.to_string_lossy().to_lowercase())
}

impl IconTheme {
    // Later selectors win equal scores. A light or high-contrast section
    // adds one selector, not an unconditional override of named icons.
    fn matching(&self, preset: Preset) -> impl Iterator<Item = (usize, &Associations)> {
        let extra = match preset {
            Preset::Dark => None,
            Preset::Light => Some(&self.sections[1]),
            Preset::Contrast | Preset::ContrastLight => Some(&self.sections[2]),
        };
        std::iter::once(&self.sections[0]).chain(extra).enumerate()
    }

    pub fn file(&self, path: &Path, language: &str, preset: Preset) -> Option<&Icon> {
        let name = path.file_name()?.to_string_lossy().to_lowercase();
        let parent = parent(path);
        let dots = name.matches('.').count();
        let mut best = Best::default();
        for (q, section) in self.matching(preset) {
            best.offer(2 + q, section.file);
            best.offer(3 + q, section.language_ids.get(language).copied());
            for (i, (dot, _)) in name.match_indices('.').enumerate() {
                let suffix = &name[dot + 1..];
                best.named(
                    4 + dots - i - 1 + q,
                    &section.extensions,
                    suffix,
                    parent.as_deref(),
                );
            }
            best.named(5 + dots + q, &section.file_names, &name, parent.as_deref());
        }
        if let Some(pair) = self.languages.get(language) {
            let light = usize::from(preset == Preset::Light);
            best.offer(3 + light, Some(pair[light]));
        }
        self.definitions.get(best.index?)
    }

    pub fn folder(&self, path: &Path, root: bool, expanded: bool, preset: Preset) -> Option<&Icon> {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let parent = if root { None } else { parent(path) };
        let mut best = Best::default();
        for (q, section) in self.matching(preset) {
            for i in 0..=usize::from(expanded) {
                let score = 2 + q + i * 4;
                let generic = section.folders[i];
                let (id, names) = if root {
                    (section.roots[i].or(generic), &section.root_names[i])
                } else {
                    (generic, &section.folder_names[i])
                };
                best.offer(score, id);
                best.named(score + 1, names, &name, parent.as_deref());
            }
        }
        self.definitions.get(best.index?)
    }
}
