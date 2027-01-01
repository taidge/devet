//! Preview the workbench, editor and terminal palettes without editing workspace settings until commit.
use super::*;
use crate::terminal::theme::Themes;
use devet_config::theme::Preset;
use editor_options::Settings;
use serde_json::{Map, Value};
use theme_library::Library;

const KEY: &str = "workbench.colorTheme";
const MODE: &str = "editorTheme";
const ICON_MODE: &str = "fileIconTheme";
const ICON_KEY: &str = "workbench.iconTheme";
use crate::file_icon_ui::{Mode as FileIcons, Style as IconStyle};
use crate::product_icon_ui::Style as ProductStyle;
use devet_config::theme::extensions::product::{DEFAULT, ProductTheme};

const PRODUCT_KEY: &str = "workbench.productIconTheme";
const PRODUCT_MODE: &str = "productIconTheme";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ThemeKind {
    Color,
    FileIcon,
    ProductIcon,
}
impl ThemeKind {
    fn mode(self) -> &'static str {
        match self {
            Self::Color => MODE,
            Self::FileIcon => ICON_MODE,
            Self::ProductIcon => PRODUCT_MODE,
        }
    }
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Color => "Color Theme",
            Self::FileIcon => "File Icon Theme",
            Self::ProductIcon => "Product Icon Theme",
        }
    }
}

const NAMES: [&str; 4] = [
    Preset::Dark.name(),
    Preset::Light.name(),
    Preset::Contrast.name(),
    Preset::ContrastLight.name(),
];

#[derive(Clone)]
enum Palette {
    Color { options: Settings, terminal: Themes },
    Icons(FileIcons),
    Products(Option<Arc<ProductTheme>>),
}
impl Palette {
    fn read(library: &Library, map: &Map<String, Value>) -> Result<Self, String> {
        let (options, terminal) = library.resolve(map)?;
        Ok(Self::Color { options, terminal })
    }
    fn apply(self, app: &mut App) {
        match self {
            Self::Color { options, terminal } => app.install_palette(options, terminal),
            Self::Products(theme) => set(
                app.ui.product_icons,
                ProductStyle::for_theme(theme, &app.editor_options.theme),
            ),
            Self::Icons(mode) => set(
                app.ui.file_icons,
                IconStyle::for_theme(mode, &app.editor_options.theme),
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct Picker {
    serial: u64,
    active: Option<Preview>,
}
struct Preview {
    kind: ThemeKind,
    original: Palette,
    current: Option<usize>,
    library: Library,
    key: &'static str,
    appearance_key: &'static str,
    settings: Map<String, Value>,
    root: PathBuf,
    // Only resolve highlighted themes. A large catalog must not retain a
    // full copy of the workspace's language overrides per visited entry.
    cached: Option<(usize, Palette)>,
    errors: HashMap<usize, String>,
    focus: Focus,
}

// Theme rule ties depend on declaration order, including inside nested
// objects. serde_json map equality on its own ignores that order.
fn same_settings(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Object(a), Value::Object(b)) => same_settings(a, b),
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
            }
            _ => a == b,
        }
    }
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((ak, av), (bk, bv))| ak == bk && same(av, bv))
}

impl Picker {
    pub fn watching(&self, map: &Map<String, Value>, host: host_theme::Host) -> Option<bool> {
        self.active
            .as_ref()
            .map(|p| p.appearance_key == host.key(map) && same_settings(&p.settings, map))
    }
}

struct Choice<'a> {
    id: &'a str,
    label: &'a str,
    description: &'a str,
    extension: &'a str,
    root: Option<&'a Path>,
}

impl ThemeKind {
    // Rows, pointer actions and extension detail commands use one ordering.
    fn entry(self, library: &Library, index: usize) -> Option<Choice<'_>> {
        let builtin = |id: &'static str, label: &'static str| Choice {
            id,
            label,
            description: "",
            extension: "",
            root: None,
        };
        match self {
            ThemeKind::Color => {
                if let Some(&id) = NAMES.get(index) {
                    return Some(builtin(id, id));
                }
                let e = library.entries().get(index - NAMES.len())?;
                Some(Choice {
                    id: &e.id,
                    label: &e.label,
                    description: &e.description,
                    extension: &e.extension,
                    root: Some(&e.root),
                })
            }
            ThemeKind::FileIcon | ThemeKind::ProductIcon => {
                let entry = match (self, index) {
                    (ThemeKind::FileIcon, 0) => return Some(builtin("", "None")),
                    (ThemeKind::FileIcon, 1) => {
                        return Some(builtin("devet-default", "Devet File Icons"));
                    }
                    (ThemeKind::FileIcon, i) => library.icon_entries().get(i - 2)?,
                    (_, 0) => return Some(builtin(DEFAULT, DEFAULT)),
                    (_, i) => library.product_entries().get(i - 1)?,
                };
                Some(Choice {
                    id: &entry.id,
                    label: &entry.label,
                    description: &entry.description,
                    extension: &entry.extension,
                    root: Some(&entry.root),
                })
            }
        }
    }
    fn entries(self, library: &Library) -> impl Iterator<Item = Choice<'_>> {
        (0..).map_while(move |index| self.entry(library, index))
    }
    pub(super) fn owned_index(
        self,
        library: &Library,
        owner: &str,
        directory: &Path,
        id: &str,
    ) -> Option<usize> {
        self.entries(library).position(|entry| {
            entry.id == id
                && entry.extension.eq_ignore_ascii_case(owner)
                && entry.root == Some(directory)
        })
    }
}

impl Preview {
    fn id(&self, index: usize) -> Result<&str, String> {
        self.kind
            .entry(&self.library, index)
            .map(|entry| entry.id)
            .ok_or_else(|| "Theme is no longer available".to_owned())
    }

    fn theme(&mut self, index: usize) -> Result<Palette, String> {
        if let Some(error) = self.errors.get(&index) {
            return Err(error.clone());
        }
        // The original setting can be an alias with its own [alias] rules.
        if self.current == Some(index) {
            return Ok(self.original.clone());
        }
        if let Some((i, cached)) = &self.cached
            && *i == index
        {
            return Ok(cached.clone());
        }
        let id = self.id(index)?;
        let palette = match self.kind {
            ThemeKind::ProductIcon => Palette::Products(self.library.product(id)?),
            ThemeKind::FileIcon => Palette::Icons(self.library.icon_mode(id)?),
            ThemeKind::Color => {
                let mut map = self.settings.clone();
                map.insert(KEY.to_owned(), Value::from(id));
                let palette = Palette::read(&self.library, &map)?;
                if !matches!(&palette, Palette::Color{options,..} if options.theme.name()==id) {
                    return Err("Theme is no longer available".into());
                }
                palette
            }
        };
        self.cached = Some((index, palette.clone()));
        Ok(palette)
    }

    fn checked_id(&mut self, index: usize) -> Result<String, String> {
        // A pointer can accept an entry that has never been highlighted.
        let selected = self.theme(index)?;
        let id = self.id(index)?;
        match selected {
            Palette::Icons(mode) => self.library.validate_icon(id, &mode)?,
            Palette::Products(theme) => self.library.validate_product(id, &theme)?,
            Palette::Color { .. } if index >= NAMES.len() => self.library.validate(id)?,
            _ => {}
        }
        Ok(id.to_owned())
    }
}

impl App {
    pub(super) fn show_editor_theme(&mut self) -> Result<(), String> {
        self.show_theme_picker(ThemeKind::Color)
    }

    pub(super) fn show_file_icon_theme(&mut self) -> Result<(), String> {
        self.show_theme_picker(ThemeKind::FileIcon)
    }

    pub(super) fn show_product_icon_theme(&mut self) -> Result<(), String> {
        self.show_theme_picker(ThemeKind::ProductIcon)
    }

    pub(super) fn show_theme_picker(&mut self, kind: ThemeKind) -> Result<(), String> {
        self.dismiss_editor_theme();
        let settings = devet_config::settings::load(&self.root)?;
        let effective = self.host_theme.effective(&settings);
        let library = self.theme_library.clone();
        let mut errors = HashMap::new();
        let (key, configured, palette) = match kind {
            ThemeKind::FileIcon => {
                let id = library.configured_icon(&settings);
                (
                    ICON_KEY,
                    Some(id),
                    library.icon_mode(id).map(Palette::Icons),
                )
            }
            ThemeKind::ProductIcon => {
                let id = library.configured_product(&settings);
                (
                    PRODUCT_KEY,
                    Some(id),
                    library.product(id).map(Palette::Products),
                )
            }
            ThemeKind::Color => (
                self.host_theme.key(&settings),
                devet_config::theme::configured_name(&effective),
                Palette::read(&library, &effective),
            ),
        };
        let id = match &palette {
            Ok(Palette::Color { options, .. }) => Some(options.theme.name()),
            _ => configured,
        };
        let current = kind
            .entries(&library)
            .position(|entry| Some(entry.id) == id);
        let original = match palette {
            Ok(original) => {
                original.clone().apply(self);
                original
            }
            Err(error) => {
                if let Some(index) = current {
                    errors.insert(index, error);
                } else {
                    self.status(error);
                }
                // Keep the last valid rendering while a theme is being repaired.
                match kind {
                    ThemeKind::FileIcon => Palette::Icons(
                        self.ui
                            .file_icons
                            .with_untracked(|style| style.mode.clone()),
                    ),
                    ThemeKind::ProductIcon => Palette::Products(
                        self.ui
                            .product_icons
                            .with_untracked(|style| style.theme.clone()),
                    ),
                    ThemeKind::Color => Palette::Color {
                        options: self.editor_options.clone(),
                        terminal: self.current_terminal_theme(),
                    },
                }
            }
        };
        self.choice = current.unwrap_or(0);
        self.theme_picker.active = Some(Preview {
            kind,
            original,
            current,
            library,
            key,
            appearance_key: self.host_theme.key(&settings),
            settings,
            root: self.root.clone(),
            cached: None,
            errors,
            focus: if self.focus == Focus::Palette {
                Focus::Code
            } else {
                self.focus
            },
        });
        set(self.ui.palette, kind.mode().to_owned());
        set(self.ui.filter, String::new());
        self.choices();
        self.focus(Focus::Palette);
        self.reveal_choice();
        Ok(())
    }

    pub(super) fn editor_theme_choices(&mut self) -> bool {
        let Some(preview) = self.theme_picker.active.as_mut() else {
            return false;
        };
        if !self.ui.palette.with_untracked(|v| v == preview.kind.mode()) {
            return false;
        }
        let query = self.ui.filter.get_untracked().trim().to_lowercase();
        self.theme_picker.serial = self.theme_picker.serial.wrapping_add(1);
        let serial = self.theme_picker.serial;
        let mut rows: Vec<_> = preview
            .kind
            .entries(&preview.library)
            .enumerate()
            .filter(
                |(
                    _,
                    Choice {
                        id,
                        label,
                        extension,
                        description,
                        ..
                    },
                )| {
                    query.is_empty()
                        || label.to_lowercase().contains(&query)
                        || id.to_lowercase().contains(&query)
                        || extension.to_lowercase().contains(&query)
                        || description.to_lowercase().contains(&query)
                },
            )
            .map(
                |(
                    index,
                    Choice {
                        id,
                        label,
                        extension,
                        description,
                        ..
                    },
                )| {
                    let current = preview.current == Some(index);
                    let mut detail = if extension.is_empty() {
                        if current {
                            "Current".to_owned()
                        } else {
                            "Workspace".to_owned()
                        }
                    } else {
                        let prefix = if current { "Current · " } else { "" };
                        format!("{prefix}{extension} · {id}")
                    };
                    if !description.is_empty() {
                        detail.push_str(" · ");
                        detail.push_str(description);
                    }
                    if let Some(error) = preview.errors.get(&index) {
                        detail = format!("Error · {error} · {detail}");
                    }
                    Item {
                        label: label.to_owned(),
                        detail,
                        icon: "command".into(),
                        action: Action::EditorTheme(serial, index),
                        depth: 0,
                        active: false,
                    }
                },
            )
            .collect();
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        let theme = if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
            let Action::EditorTheme(_, index) = row.action else {
                unreachable!()
            };
            match preview.theme(index) {
                Ok(theme) => theme,
                Err(error) => {
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        preview.errors.entry(index)
                    {
                        row.detail = format!("Error · {error} · {}", row.detail);
                        slot.insert(error);
                    }
                    preview.original.clone()
                }
            }
        } else {
            preview.original.clone()
        };
        set(self.ui.choices, rows);
        theme.apply(self);
        true
    }

    fn close_theme_picker(&mut self) -> Option<Preview> {
        let previous = self.theme_picker.active.take()?;
        if self
            .ui
            .palette
            .with_untracked(|v| v == previous.kind.mode())
        {
            set(self.ui.palette, String::new());
            set(self.ui.choices, vec![]);
            set(self.ui.filter, String::new());
            self.choice = 0;
            self.focus(previous.focus);
        }
        Some(previous)
    }

    pub(super) fn dismiss_editor_theme(&mut self) -> bool {
        let Some(preview) = self.close_theme_picker() else {
            return false;
        };
        if preview.root == self.root {
            preview.original.apply(self);
        } else {
            self.reload_editor_settings();
        }
        true
    }

    pub(super) fn apply_editor_theme(&mut self, serial: u64, index: usize) -> Result<(), String> {
        if serial != self.theme_picker.serial
            || !self
                .theme_picker
                .active
                .as_ref()
                .is_some_and(|preview| self.ui.palette.with_untracked(|v| v == preview.kind.mode()))
        {
            return Ok(());
        }
        let Some(row) = self.ui.choices.with_untracked(|rows| {
            rows.iter()
                .position(|r| r.action == Action::EditorTheme(serial, index))
        }) else {
            return Ok(());
        };
        let Some(preview) = self.theme_picker.active.as_mut() else {
            return Ok(());
        };
        if preview.root != self.root || !preview.library.same(&self.theme_library) {
            let _ = self.close_theme_picker();
            self.reload_editor_settings();
            return Ok(());
        }
        let id = match preview.checked_id(index) {
            Ok(id) => id,
            Err(error) => {
                preview.errors.insert(index, error.clone());
                self.choice = row;
                self.editor_theme_choices();
                self.reveal_choice();
                return Err(error);
            }
        };
        let Some(previous) = self.close_theme_picker() else {
            return Ok(());
        };
        let host = self.host_theme;
        let key = previous.key;
        let value = if key == ICON_KEY && id.is_empty() {
            Value::Null
        } else {
            Value::from(id.as_str())
        };
        let result = self.persist_workspace_setting(key, value, |map| {
            (previous.kind != ThemeKind::Color || host.key(map) == key)
                && same_settings(map, &previous.settings)
        });
        if let Err(error) = result {
            previous.original.apply(self);
            self.reload_editor_settings();
            return Err(error);
        }
        self.render(false);
        self.status(format!(
            "{} · {}",
            previous.kind.title(),
            if id.is_empty() { "None" } else { &id }
        ));
        Ok(())
    }
}

#[cfg(test)]
#[path = "product_theme_tests.rs"]
mod product_tests;
#[cfg(test)]
#[path = "editor_theme_tests.rs"]
mod tests;
