//! Host appearance and preferred theme settings.
use devet_config::theme::Preset;
use serde_json::{Map, Value};
use wingy::{event::WindowEvent, window::Theme};

const MANUAL: &str = "workbench.colorTheme";
const DARK: &str = "workbench.preferredDarkColorTheme";
const LIGHT: &str = "workbench.preferredLightColorTheme";
const CONTRAST: &str = "workbench.preferredHighContrastColorTheme";
const CONTRAST_LIGHT: &str = "workbench.preferredHighContrastLightColorTheme";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Host {
    pub dark: bool,
    pub high_contrast: bool,
}

impl Default for Host {
    fn default() -> Self {
        // Wingy cannot query the desktop preference on every platform.
        Self {
            dark: true,
            high_contrast: false,
        }
    }
}

impl Host {
    pub fn key(self, map: &Map<String, Value>) -> &'static str {
        let auto_contrast = map
            .get("window.autoDetectHighContrast")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let auto_scheme = map
            .get("window.autoDetectColorScheme")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if self.high_contrast && auto_contrast {
            if self.dark { CONTRAST } else { CONTRAST_LIGHT }
        } else if auto_scheme {
            if self.dark { DARK } else { LIGHT }
        } else {
            MANUAL
        }
    }

    pub fn effective(self, map: &Map<String, Value>) -> Map<String, Value> {
        let mut effective = map.clone();
        let key = self.key(map);
        let fallback = match key {
            DARK => Preset::Dark.name(),
            LIGHT => Preset::Light.name(),
            CONTRAST => Preset::Contrast.name(),
            CONTRAST_LIGHT => Preset::ContrastLight.name(),
            _ => return effective,
        };
        let name = map
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback);
        effective.insert(MANUAL.to_owned(), Value::from(name));
        effective
    }

    pub(super) fn detect(self, theme: Option<Theme>) -> Self {
        self.resolve(theme, contrast())
    }

    fn resolve(self, theme: Option<Theme>, contrast: Contrast) -> Self {
        match contrast {
            #[cfg(any(windows, test))]
            Contrast::Active { dark } => Self {
                dark,
                high_contrast: true,
            },
            // A failed native query shouldn't drop an active accessibility
            // palette. The next focus or paint will check it again.
            Contrast::Unavailable if self.high_contrast => self,
            _ => Self {
                dark: theme.map_or(self.dark, |theme| theme == Theme::Dark),
                high_contrast: false,
            },
        }
    }

    pub(super) fn event(
        self,
        event: &WindowEvent,
        system: impl FnOnce() -> Option<Theme>,
    ) -> Option<Self> {
        self.event_with(event, system, contrast)
    }

    fn event_with(
        self,
        event: &WindowEvent,
        system: impl FnOnce() -> Option<Theme>,
        contrast: impl FnOnce() -> Contrast,
    ) -> Option<Self> {
        let next = match event {
            WindowEvent::ThemeChanged(theme) => self.resolve(Some(*theme), contrast()),
            WindowEvent::Focused(true) => self.resolve(system(), contrast()),
            // Win32's ThemeChanged is sent only if dark/light changes.
            // A system-colors repaint can be the only signal that contrast
            // changed. Do not query the registry on ordinary redraws.
            #[cfg(windows)]
            WindowEvent::RedrawRequested => match contrast() {
                status @ Contrast::Active { .. } => self.resolve(None, status),
                Contrast::Normal if self.high_contrast => self.resolve(system(), Contrast::Normal),
                _ => return None,
            },
            _ => return None,
        };
        (next != self).then_some(next)
    }
}

enum Contrast {
    #[cfg(any(windows, test))]
    Normal,
    #[cfg(any(windows, test))]
    Active {
        dark: bool,
    },
    Unavailable,
}

#[cfg(any(windows, test))]
fn brightness(color: u32) -> u32 {
    // COLORREF is 0x00BBGGRR. Compare background and text instead of
    // guessing light/dark from a localized accessibility theme name.
    299 * (color & 255) + 587 * ((color >> 8) & 255) + 114 * ((color >> 16) & 255)
}

#[cfg(windows)]
fn contrast() -> Contrast {
    use windows_sys::Win32::{
        Graphics::Gdi::{COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor},
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW},
        },
    };
    let mut state = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: The synchronous read writes one sized HIGHCONTRASTW into
    // live storage. We neither dereference nor retain the scheme pointer.
    if unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            state.cbSize,
            (&raw mut state).cast(),
            0,
        )
    } == 0
    {
        return Contrast::Unavailable;
    }
    if state.dwFlags & HCF_HIGHCONTRASTON == 0 {
        return Contrast::Normal;
    }
    // SAFETY: Both arguments are valid read-only system color indices.
    let (bg, fg) = unsafe { (GetSysColor(COLOR_WINDOW), GetSysColor(COLOR_WINDOWTEXT)) };
    Contrast::Active {
        dark: brightness(bg) < brightness(fg),
    }
}

#[cfg(not(windows))]
fn contrast() -> Contrast {
    Contrast::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DARK_HOST: Host = Host {
        dark: true,
        high_contrast: false,
    };
    const LIGHT_HOST: Host = Host {
        dark: false,
        high_contrast: false,
    };
    const HC_DARK: Host = Host {
        dark: true,
        high_contrast: true,
    };
    const HC_LIGHT: Host = Host {
        dark: false,
        high_contrast: true,
    };

    #[test]
    fn manual_theme_and_customizations_are_untouched() {
        for settings in [
            json!({}),
            json!({
                "workbench.colorTheme":"Devet Light",
                "workbench.preferredLightColorTheme":"Devet Dark",
                "window.autoDetectColorScheme":"true"
            }),
            json!({"workbench.colorTheme":"Custom","window.autoDetectColorScheme":false}),
        ] {
            let map = settings.as_object().unwrap();
            for host in [DARK_HOST, LIGHT_HOST] {
                assert_eq!(host.key(map), MANUAL);
                assert_eq!(host.effective(map), *map);
            }
        }
        let settings = json!({
            "window.autoDetectHighContrast":false,
            "workbench.colorTheme":"Custom"
        });
        let map = settings.as_object().unwrap();
        assert_eq!(HC_DARK.key(map), MANUAL);
        assert_eq!(HC_LIGHT.effective(map), *map);
    }

    #[test]
    fn contrast_takes_precedence_and_preferred_names_are_independent() {
        let settings = json!({
            "workbench.colorTheme":"Selected",
            "window.autoDetectColorScheme":true,
            "workbench.preferredDarkColorTheme":"A",
            "workbench.preferredLightColorTheme":"B",
            "workbench.preferredHighContrastColorTheme":"C",
            "workbench.preferredHighContrastLightColorTheme":"D",
            "editor.tokenColorCustomizations":{"comments":"#f0f"}
        });
        let map = settings.as_object().unwrap();
        for (host, key, name) in [
            (DARK_HOST, DARK, "A"),
            (LIGHT_HOST, LIGHT, "B"),
            (HC_DARK, CONTRAST, "C"),
            (HC_LIGHT, CONTRAST_LIGHT, "D"),
        ] {
            assert_eq!(host.key(map), key);
            let mut expected = map.clone();
            expected.insert(MANUAL.into(), name.into());
            assert_eq!(host.effective(map), expected);
            assert_eq!(map[MANUAL], "Selected");
        }
        let mut ordinary = map.clone();
        ordinary.insert("window.autoDetectHighContrast".into(), false.into());
        assert_eq!(HC_DARK.effective(&ordinary)[MANUAL], "A");
        assert_eq!(HC_LIGHT.effective(&ordinary)[MANUAL], "B");
    }

    #[test]
    fn absent_blank_and_wrong_type_preferences_use_the_selected_scheme() {
        let settings = json!({
            "window.autoDetectColorScheme":true,
            "workbench.preferredLightColorTheme":"  ",
            "workbench.preferredDarkColorTheme":7
        });
        let map = settings.as_object().unwrap();
        assert_eq!(DARK_HOST.effective(map)[MANUAL], "Devet Dark");
        assert_eq!(LIGHT_HOST.effective(map)[MANUAL], "Devet Light");
        assert_eq!(
            HC_DARK.effective(&Map::new())[MANUAL],
            "Devet High Contrast"
        );
        assert_eq!(
            HC_LIGHT.effective(&Map::new())[MANUAL],
            "Devet High Contrast Light"
        );
    }

    #[test]
    fn wingy_events_recheck_contrast_without_losing_the_last_known_appearance() {
        let native = || -> Option<Theme> { panic!("unexpected preference query") };
        let no_contrast = || Contrast::Normal;
        let event = WindowEvent::ThemeChanged(Theme::Light);
        assert_eq!(
            Host::default().resolve(None, Contrast::Unavailable),
            DARK_HOST
        );
        assert_eq!(
            DARK_HOST.event_with(&event, native, no_contrast),
            Some(LIGHT_HOST)
        );
        assert_eq!(LIGHT_HOST.event_with(&event, native, no_contrast), None);
        assert_eq!(
            LIGHT_HOST.event_with(&WindowEvent::Focused(false), native, || panic!()),
            None
        );
        assert_eq!(
            LIGHT_HOST.event_with(&WindowEvent::Focused(true), || None, no_contrast),
            None
        );
        assert_eq!(
            LIGHT_HOST.event_with(&event, native, || Contrast::Active { dark: true }),
            Some(HC_DARK)
        );
        assert_eq!(
            HC_DARK.event_with(&event, native, || Contrast::Unavailable),
            None
        );
        assert_eq!(
            HC_DARK.event_with(
                &WindowEvent::Focused(true),
                || Some(Theme::Light),
                no_contrast
            ),
            Some(LIGHT_HOST)
        );
        assert!(brightness(0x0000ff) > brightness(0xff0000)); // red vs blue COLORREF
        assert!(brightness(0x151515) < brightness(0xf8f8f8));
    }

    #[cfg(windows)]
    #[test]
    fn same_wingy_theme_can_enter_switch_and_leave_contrast_on_repaint() {
        let paint = WindowEvent::RedrawRequested;
        let unused = || -> Option<Theme> { panic!("no dark-mode registry read needed") };
        assert_eq!(
            LIGHT_HOST.event_with(&paint, unused, || Contrast::Normal),
            None
        );
        assert_eq!(
            LIGHT_HOST.event_with(&paint, unused, || Contrast::Active { dark: false }),
            Some(HC_LIGHT)
        );
        assert_eq!(
            HC_LIGHT.event_with(&paint, unused, || Contrast::Active { dark: true }),
            Some(HC_DARK)
        );
        assert_eq!(
            HC_DARK.event_with(&paint, || Some(Theme::Light), || Contrast::Normal),
            Some(LIGHT_HOST)
        );
    }
}
