//! Built-in workbench and editor colors. Dark keeps its original CSS defaults.
use super::Rgba;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Preset {
    #[default]
    Dark,
    Light,
    Contrast,
    ContrastLight,
}

impl Preset {
    pub fn read(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "devet light"
            | "default light"
            | "light 2026"
            | "2026 light"
            | "light"
            | "light+"
            | "default light+"
            | "light modern"
            | "default light modern"
            | "visual studio light"
            | "light (visual studio)"
            | "light+ (default light)"
            | "vs" => Self::Light,
            "devet high contrast"
            | "high contrast"
            | "default high contrast"
            | "hc-black"
            | "high contrast dark"
            | "dark high contrast"
            | "default high contrast dark" => Self::Contrast,
            "devet high contrast light"
            | "high contrast light"
            | "light high contrast"
            | "default high contrast light"
            | "hc-light" => Self::ContrastLight,
            _ => Self::Dark,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Dark => "Devet Dark",
            Self::Light => "Devet Light",
            Self::Contrast => "Devet High Contrast",
            Self::ContrastLight => "Devet High Contrast Light",
        }
    }

    pub(super) fn pair(self, (light, contrast): (u32, u32)) -> Option<Rgba> {
        match self {
            Self::Dark => None,
            Self::Light => Some(light.to_be_bytes()),
            Self::Contrast => Some(contrast.to_be_bytes()),
            Self::ContrastLight => {
                // Expand the light palette toward black/white without
                // losing hues or changing overlay opacity.
                let [r, g, b, a] = light.to_be_bytes();
                let y = (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000;
                let adjust = |v: u8| {
                    if y >= 210 {
                        v.saturating_add(10)
                    } else if y < 156 {
                        v.saturating_sub(38)
                    } else {
                        v
                    }
                };
                Some([adjust(r), adjust(g), adjust(b), a])
            }
        }
    }

    pub(super) fn token(self, class: &str) -> Option<Rgba> {
        self.pair(match class {
            "tok-keyword" => (0x7033A5FF, 0xE8A5FFFF),
            "tok-comment" => (0x526757FF, 0x9FEA9FFF),
            "tok-string" => (0x246338FF, 0xFFCF8BFF),
            "tok-number" => (0xA23F00FF, 0xB6F4FFFF),
            "tok-type" => (0x006D70FF, 0x70FFE2FF),
            "tok-fn" => (0x124EA4FF, 0x80CBFFFF),
            "tok-meta" => (0x855400FF, 0xFFDD66FF),
            "tok-op" => (0x3C495CFF, 0xFFFFFFFF),
            "tok-parameter" => (0x893E18FF, 0xFFCDADFF),
            "tok-property" => (0x005D84FF, 0xB6DFFFFF),
            "tok-constant" => (0x944500FF, 0xFFD99CFF),
            "tok-variable" => (0x293F62FF, 0xDEE9FFFF),
            "tok-macro" => (0x8F2776FF, 0xFFB6F7FF),
            _ => return None,
        })
    }

    pub(super) fn ui(self, key: &str) -> Option<Rgba> {
        if self == Self::ContrastLight {
            let value: u32 = match key {
                "editor.foreground"
                | "foreground"
                | "editorCursor.foreground"
                | "contrastBorder"
                | "panel.border"
                | "sideBar.border"
                | "editorWidget.border"
                | "input.border"
                | "editorLineNumber.activeForeground" => 0x000000ff,
                "focusBorder" | "contrastActiveBorder" | "panelTitle.activeBorder" => 0x00388fff,
                "editor.selectionForeground" => 0xffffffff,
                "editor.selectionBackground" => 0x0f4a85ff,
                "editor.inactiveSelectionBackground" => 0x404e65ff,
                "editor.lineHighlightBackground" => 0xf0f3f8ff,
                "editorIndentGuide.background1" => 0x82878fff,
                "editorIndentGuide.activeBackground1" => 0x151515ff,
                _ => return self.standard_ui(key),
            };
            return Some(value.to_be_bytes());
        }
        self.standard_ui(key)
    }

    fn standard_ui(self, key: &str) -> Option<Rgba> {
        self.pair(match key {
            "editor.background" | "editorStickyScroll.background" | "minimap.background" => {
                (0xFFFFFFFF, 0x000000FF)
            }
            "editor.foreground" => (0x202633FF, 0xFFFFFFFF),
            "editor.lineHighlightBackground" => (0xF2F6FCFF, 0x171F2CFF),
            "editor.selectionBackground" => (0xB9D9FFFF, 0x064D94FF),
            "editor.inactiveSelectionBackground" => (0xDFE8F2FF, 0x3B4253FF),
            "editor.selectionForeground" => (0x141F33FF, 0xFFFFFFFF),
            "editor.findMatchBackground" => (0xFFC165FF, 0x8E4100FF),
            "editor.findMatchHighlightBackground" => (0xFFE3ADFF, 0x5A3C00FF),
            "editor.findRangeHighlightBackground" => (0xEEF5FFFF, 0x102439FF),
            "editor.wordHighlightBackground" => (0xC8EBFAFF, 0x004550FF),
            "editor.wordHighlightStrongBackground" => (0xFFDAA6FF, 0x5B3500FF),
            "editor.wordHighlightTextBackground" => (0xDEE7F4FF, 0x353955FF),
            "editor.linkedEditingBackground" => (0xF2D7FAFF, 0x51245FFF),
            "editor.foldBackground" => (0xEAF2FEFF, 0x102D49FF),
            "editor.snippetTabstopHighlightBackground" => (0xDCE5FFFF, 0x29366CFF),
            "editor.stackFrameHighlightBackground" => (0xFFF2BAFF, 0x413800FF),
            "editorLineNumber.foreground" => (0x637086FF, 0xB5C1D1FF),
            "editorLineNumber.activeForeground" => (0x152E54FF, 0xFFFFFFFF),
            "editorCursor.foreground" => (0x103B82FF, 0xFFFF00FF),
            "editorMultiCursor.secondary.foreground" => (0x455FA8FF, 0x73FFFFFF),
            "editorIndentGuide.background1" => (0xD8DEE9FF, 0x697284FF),
            "editorIndentGuide.activeBackground1" => (0x647890FF, 0xFFFFFFFF),
            "editorBracketMatch.background" => (0xCDF3DAFF, 0x115324FF),
            "editorBracketHighlight.foreground1" => (0x173B8CFF, 0xFFD700FF),
            "editorBracketHighlight.foreground2" => (0xA30075FF, 0xFF85FFFF),
            "editorBracketHighlight.foreground3" => (0x006A6AFF, 0x75F0FFFF),
            "editorBracketHighlight.foreground4" => (0x914500FF, 0xFFB88CFF),
            "editorBracketHighlight.foreground5" => (0x6524A9FF, 0xBBA6FFFF),
            "editorBracketHighlight.foreground6" => (0x216419FF, 0x93FF82FF),
            "editorBracketHighlight.unexpectedBracket.foreground"
            | "editorError.foreground"
            | "editorGutter.deletedBackground" => (0xB42329FF, 0xFF7581FF),
            "editorWarning.foreground" => (0x966000FF, 0xFFDA47FF),
            "editorInfo.foreground" | "editorGutter.modifiedBackground" => (0x1558B9FF, 0x63CAFFFF),
            "editorMarkerNavigation.background" => (0xFBFCFFFF, 0x000000FF),
            "editorMarkerNavigationError.background" => (0xB42329FF, 0xFF7581FF),
            "editorMarkerNavigationError.headerBackground" => (0xFFE8EBFF, 0x380C19FF),
            "editorMarkerNavigationWarning.background" => (0x946000FF, 0xFFDA47FF),
            "editorMarkerNavigationWarning.headerBackground" => (0xFFF0D0FF, 0x352700FF),
            "editorMarkerNavigationInfo.background" => (0x1558B9FF, 0x63CAFFFF),
            "editorMarkerNavigationInfo.headerBackground" => (0xE0EBF9FF, 0x0E213BFF),
            "editorGutter.addedBackground" => (0x18733AFF, 0x88F088FF),
            "editorLink.activeForeground" => (0x0058BDFF, 0x58DAFFFF),
            "editorInlayHint.background" => (0xE6EEF9FF, 0x1E3550FF),
            "editorInlayHint.foreground" => (0x314E7AFF, 0xEAF4FFFF),
            "editorWhitespace.foreground" => (0xA2ADC0FF, 0xAAB6CBFF),
            "scrollbarSlider.background" | "minimapSlider.background" => (0x53678565, 0xFFFFFF66),
            _ => return None,
        })
    }
}
