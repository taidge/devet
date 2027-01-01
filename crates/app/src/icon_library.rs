//! Compile only icon themes in use. Keep inactive packages weak so
//! browsing a gallery cannot retain all of its fonts and image resources.
use super::*;
use crate::file_icon_ui::{Mode, Style};
use devet_config::theme::extensions::icons::{IconEntry, IconTheme};
use std::sync::{Mutex, Weak};

use crate::product_icon_ui::Style as ProductStyle;
use devet_config::theme::extensions::product::{DEFAULT, ProductEntry, ProductTheme};

pub(super) struct Cache<T> {
    entries: Mutex<HashMap<String, Result<Weak<T>, String>>>,
    // Retain at most one newly compiled result across the worker/UI handoff.
    ready: Mutex<Option<(String, Arc<T>)>>,
}
impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
            ready: Mutex::default(),
        }
    }
}

impl<T: PartialEq> Cache<T> {
    fn get(&self, id: &str, compile: impl FnOnce() -> Result<T, String>) -> Result<Arc<T>, String> {
        {
            let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, theme)) = ready.take_if(|(key, _)| key == id) {
                return Ok(theme);
            }
        }
        {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = entries.get(id)
                && let Some(theme) = entry.as_ref().map_err(Clone::clone)?.upgrade()
            {
                return Ok(theme);
            }
        }
        let result = compile().map(Arc::new);
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id.to_owned(),
                result.as_ref().map(Arc::downgrade).map_err(Clone::clone),
            );
        result
    }

    fn changed(
        &self,
        next: &Self,
        lookup: impl Fn(&str) -> Result<Option<Arc<T>>, String>,
    ) -> bool {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for (id, old) in entries {
            let active = match old {
                Ok(weak) => match weak.upgrade() {
                    Some(theme) => Ok(theme),
                    None => continue,
                },
                Err(error) => Err(error),
            };
            let latest = match lookup(&id).transpose() {
                None => return true,
                Some(item) => item,
            };
            let changed = latest != active;
            if let Ok(theme) = latest {
                *next.ready.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, theme));
            }
            if changed {
                return true;
            }
        }
        false
    }
}

impl Library {
    pub(in crate::app) fn icon_entries(&self) -> &[IconEntry] {
        &self.0.catalog.icons
    }

    pub(in crate::app) fn configured_icon<'a>(&self, map: &'a Map<String, Value>) -> &'a str {
        match map.get("workbench.iconTheme") {
            Some(Value::Null) => "",
            Some(Value::String(id)) => id,
            _ if self
                .icon_entries()
                .iter()
                .any(|entry| entry.id == "vs-seti") =>
            {
                "vs-seti"
            }
            _ => "devet-default",
        }
    }

    fn compiled_icon(&self, id: &str) -> Result<Option<Arc<IconTheme>>, String> {
        self.icon_entries()
            .iter()
            .find(|e| e.id == id)
            .map(|entry| {
                self.0
                    .icons
                    .get(id, || entry.compile_with_languages(&self.0.catalog))
            })
            .transpose()
    }

    pub(in crate::app) fn product_entries(&self) -> &[ProductEntry] {
        &self.0.catalog.products
    }

    pub(in crate::app) fn configured_product<'a>(&self, map: &'a Map<String, Value>) -> &'a str {
        map.get("workbench.productIconTheme")
            .and_then(Value::as_str)
            .filter(|id| self.product_entries().iter().any(|entry| entry.id == *id))
            .unwrap_or(DEFAULT)
    }

    pub(in crate::app) fn product(&self, id: &str) -> Result<Option<Arc<ProductTheme>>, String> {
        if id == DEFAULT && self.0.catalog.contributions.is_empty() {
            return Ok(None);
        }
        self.0
            .products
            .get(id, || ProductTheme::load(&self.0.catalog, id))
            .map(Some)
    }

    pub(in crate::app) fn validate_product(
        &self,
        id: &str,
        selected: &Option<Arc<ProductTheme>>,
    ) -> Result<(), String> {
        let fresh = Self::load(&self.0.roots, self.0.home.clone())?;
        if self.product_entries().iter().find(|e| e.id == id)
            != fresh.product_entries().iter().find(|e| e.id == id)
            || &fresh.product(id)? != selected
        {
            return Err(format!("Product icon theme {id} changed. Select it again."));
        }
        Ok(())
    }

    pub(in crate::app) fn icon_mode(&self, id: &str) -> Result<Mode, String> {
        match id {
            "devet-default" => Ok(Mode::Builtin),
            "" => Ok(Mode::None),
            _ => Ok(self.compiled_icon(id)?.map_or(Mode::Builtin, Mode::Theme)),
        }
    }

    pub(in crate::app) fn validate_icon(&self, id: &str, selected: &Mode) -> Result<(), String> {
        let Mode::Theme(existing) = selected else {
            return Ok(());
        };
        let fresh = Self::load(&self.0.roots, self.0.home.clone())?;
        if self.icon_entries().iter().find(|e| e.id == id)
            != fresh.icon_entries().iter().find(|e| e.id == id)
            || !matches!(fresh.icon_mode(id)?,Mode::Theme(theme) if &theme==existing)
        {
            return Err(format!("File icon theme {id} changed. Select it again."));
        }
        Ok(())
    }

    pub(super) fn refresh_icons(&self, next: &Self) -> bool {
        let files = self
            .0
            .icons
            .changed(&next.0.icons, |id| next.compiled_icon(id));
        let products = self
            .0
            .products
            .changed(&next.0.products, |id| next.product(id));
        files || products
    }
}

impl ProductStyle {
    pub(in crate::app) fn for_theme(product: Option<Arc<ProductTheme>>, theme: &Theme) -> Self {
        let fallback = Style::for_theme(Mode::Builtin, theme).foreground;
        let foreground = theme
            .ui("icon.foreground")
            .or_else(|| theme.ui("foreground"))
            .unwrap_or(fallback);
        let activity = theme.ui("activityBar.foreground").unwrap_or(foreground);
        let inactive = theme
            .ui("activityBar.inactiveForeground")
            .unwrap_or_else(|| {
                let mut muted = activity;
                muted[3] = (u16::from(muted[3]) * 3 / 5) as u8;
                muted
            });
        Self {
            theme: product,
            foreground,
            activity,
            inactive,
            badge: theme.ui("activityBarBadge.foreground").unwrap_or([255; 4]),
            debug: crate::debug_icon_colors::DebugColors::for_theme(theme),
        }
    }
}

impl Style {
    pub(in crate::app) fn for_theme(mode: Mode, theme: &Theme) -> Self {
        let preset = theme.preset();
        let foreground = theme
            .ui("sideBar.foreground")
            .or_else(|| theme.ui("foreground"))
            .or_else(|| theme.ui("editor.foreground"))
            .unwrap_or(match preset {
                devet_config::theme::Preset::Light | devet_config::theme::Preset::ContrastLight => {
                    [50, 50, 50, 255]
                }
                _ => [212, 212, 212, 255],
            });
        Self {
            mode,
            preset,
            foreground,
        }
    }
}
